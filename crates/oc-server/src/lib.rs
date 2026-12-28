//! The authoritative OpenCraft server.
//!
//! Runs a fixed-rate tick loop on its own thread. Single-player embeds it
//! in-process; clients connect through `oc_protocol` endpoints, so the same
//! server will accept remote players once a network transport exists.

mod commands;
mod jobs;
pub mod storage;
mod world;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender};
use glam::{DVec3, IVec3};
use oc_core::physics::{self, InputCmd, PlayerState};
use oc_core::{BlockId, ChunkPos, ColumnPos, ViewDistance};
use oc_protocol::{
    ChatKind, ClientEndpoint, ClientMsg, Connection, PROTOCOL_VERSION, PlayerId, ServerEndpoint, ServerMsg, WorldTime,
    local_pair,
};
use oc_worldgen::{GENERATOR_VERSION, Generator};
use rustc_hash::{FxHashMap, FxHashSet};
use storage::{LEVEL_FORMAT, LevelMeta, SavedPlayer, WorldStorage};
use world::ServerWorld;

pub const TICK_RATE: u32 = 20;
pub const DAY_LENGTH_TICKS: u64 = 24_000;
/// Max distance from the eye to the centre of an edited block.
const REACH: f64 = 6.0;
/// Chunks sent to one client per tick.
const SEND_BUDGET: usize = 192;
/// How long finished chunk jobs are batched before streaming between ticks.
const STREAM_BATCH: Duration = Duration::from_millis(2);
/// Input commands a client may bank (half a second of burst).
const INPUT_BUDGET_MAX: f64 = physics::TICK_HZ as f64 * 0.5;

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub world_dir: PathBuf,
    /// Used only when creating a new world.
    pub seed: Option<u64>,
    pub worker_threads: usize,
    pub autosave_interval: Duration,
}

/// Live counters for debug overlays.
#[derive(Default)]
pub struct ServerStats {
    mspt_bits: AtomicU32,
    pub ticks: AtomicU64,
    pub loaded_chunks: AtomicUsize,
    pub loaded_columns: AtomicUsize,
    pub jobs_in_flight: AtomicUsize,
    pub players: AtomicUsize,
}

impl ServerStats {
    pub fn mspt(&self) -> f32 {
        f32::from_bits(self.mspt_bits.load(Ordering::Relaxed))
    }
}

pub struct ServerHandle {
    thread: Option<JoinHandle<()>>,
    incoming: Sender<ServerEndpoint>,
    stop: Arc<AtomicBool>,
    pub stats: Arc<ServerStats>,
    pub seed: u64,
}

impl ServerHandle {
    /// Opens a new in-process connection.
    pub fn connect(&self) -> ClientEndpoint {
        let (client, server) = local_pair();
        let _ = self.incoming.send(server);
        client
    }

    /// Saves the world and stops the server thread.
    pub fn shutdown(mut self) {
        self.stop_and_join();
    }

    fn stop_and_join(&mut self) {
        self.stop.store(true, Ordering::Release);
        if let Some(t) = self.thread.take()
            && t.join().is_err() {
                tracing::error!("server thread panicked");
            }
    }
}

impl Drop for ServerHandle {
    fn drop(&mut self) {
        self.stop_and_join();
    }
}

/// Opens the world and starts the server thread.
pub fn start(config: ServerConfig) -> Result<ServerHandle> {
    let seed = config.seed.unwrap_or_else(random_seed);
    let (storage, mut meta) = WorldStorage::open(&config.world_dir, || LevelMeta {
        format: LEVEL_FORMAT,
        seed,
        generator_version: GENERATOR_VERSION,
        time_ticks: DAY_LENGTH_TICKS / 20,
        spawn: [f64::NAN; 3],
        block_names: oc_core::block::registry_names(),
        players: Default::default(),
    })
    .with_context(|| format!("opening world at {}", config.world_dir.display()))?;
    if meta.generator_version != GENERATOR_VERSION {
        tracing::warn!(
            saved = meta.generator_version,
            current = GENERATOR_VERSION,
            "world was created by a different generator version; unedited terrain will differ"
        );
    }
    let generator = Arc::new(Generator::new(meta.seed));
    if meta.spawn.iter().any(|v| v.is_nan()) {
        let s = generator.find_spawn();
        meta.spawn = [s.x, s.y, s.z];
        storage.save_level(&meta);
    }
    tracing::info!(seed = meta.seed, dir = %config.world_dir.display(), "world opened");

    let stats = Arc::new(ServerStats::default());
    let stop = Arc::new(AtomicBool::new(false));
    let (incoming_tx, incoming_rx) = crossbeam_channel::unbounded();
    let world_seed = meta.seed;
    let storage = Arc::new(storage);
    let threads = config.worker_threads.max(1);
    let server = Server {
        world: ServerWorld::new(Arc::clone(&generator), Arc::clone(&storage), threads),
        storage,
        meta,
        clients: Vec::new(),
        handshaking: Vec::new(),
        incoming: incoming_rx,
        next_player: 1,
        stats: Arc::clone(&stats),
        tick: 0,
        autosave_interval: config.autosave_interval,
        last_save: Instant::now(),
    };
    let stop2 = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("server".into())
        .spawn(move || server.run(stop2))
        .context("spawning server thread")?;
    Ok(ServerHandle { thread: Some(thread), incoming: incoming_tx, stop, stats, seed: world_seed })
}

fn random_seed() -> u64 {
    let t = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default();
    oc_worldgen::noise::splitmix64(t.as_nanos() as u64 ^ std::process::id() as u64)
}

struct Client {
    id: PlayerId,
    name: String,
    conn: ServerEndpoint,
    state: PlayerState,
    yaw: f32,
    pitch: f32,
    last_input: u32,
    input_budget: f64,
    state_changed: bool,
    teleport: bool,
    view: ViewDistance,
    center: Option<ChunkPos>,
    view_dirty: bool,
    /// Chunks still to send, nearest first.
    pending: Vec<ChunkPos>,
    sent: FxHashSet<ChunkPos>,
    /// Sent columns with the number of sent chunks in each.
    sent_columns: FxHashMap<ColumnPos, u32>,
    disconnected: bool,
}

impl Client {
    fn send(&mut self, msg: ServerMsg) {
        if !self.conn.send(msg) {
            self.disconnected = true;
        }
    }

    fn chunk_center(&self) -> ChunkPos {
        ChunkPos::from_block(self.state.pos.floor().as_ivec3())
    }

    fn saved(&self) -> SavedPlayer {
        SavedPlayer {
            pos: self.state.pos.to_array(),
            yaw: self.yaw,
            pitch: self.pitch,
            flying: self.state.flying,
            spectator: self.state.spectator,
        }
    }
}

struct Server {
    world: ServerWorld,
    storage: Arc<WorldStorage>,
    meta: LevelMeta,
    clients: Vec<Client>,
    handshaking: Vec<(ServerEndpoint, Instant)>,
    incoming: Receiver<ServerEndpoint>,
    next_player: PlayerId,
    stats: Arc<ServerStats>,
    tick: u64,
    autosave_interval: Duration,
    last_save: Instant,
}

impl Server {
    fn run(mut self, stop: Arc<AtomicBool>) {
        let tick_len = Duration::from_secs(1) / TICK_RATE;
        let mut next = Instant::now();
        let mut mspt_avg = 0.0f32;
        while !stop.load(Ordering::Acquire) {
            let start = Instant::now();
            self.tick_once();
            let ms = start.elapsed().as_secs_f32() * 1000.0;
            mspt_avg = mspt_avg * 0.9 + ms * 0.1;
            self.stats.mspt_bits.store(mspt_avg.to_bits(), Ordering::Relaxed);

            next += tick_len;
            // Between ticks, stream chunks as soon as the generators finish
            // them: chunk throughput must not be bound to the tick rate.
            while self.world.wait_for_jobs(next) {
                let batch_until = (Instant::now() + STREAM_BATCH).min(next);
                std::thread::sleep(batch_until.saturating_duration_since(Instant::now()));
                self.stream_between_ticks();
                if stop.load(Ordering::Acquire) {
                    break;
                }
            }
            let now = Instant::now();
            if now > next && now - next > tick_len * 10 {
                // Far behind (debugger, sleep): don't try to catch up.
                next = now;
            }
        }
        self.shutdown();
    }

    fn stream_between_ticks(&mut self) {
        self.world.apply_job_results();
        for ci in 0..self.clients.len() {
            if !self.clients[ci].disconnected {
                self.stream_chunks(ci);
            }
        }
    }

    fn time(&self) -> WorldTime {
        WorldTime { ticks: self.meta.time_ticks, day_length: DAY_LENGTH_TICKS, tick_rate: TICK_RATE }
    }

    fn tick_once(&mut self) {
        self.tick += 1;
        self.meta.time_ticks += 1;

        while let Ok(conn) = self.incoming.try_recv() {
            self.handshaking.push((conn, Instant::now()));
        }
        self.process_handshakes();

        for ci in 0..self.clients.len() {
            self.clients[ci].input_budget = (self.clients[ci].input_budget + (physics::TICK_HZ / TICK_RATE) as f64)
                .min(INPUT_BUDGET_MAX);
            loop {
                let msg = match self.clients[ci].conn.try_recv() {
                    Ok(Some(m)) => m,
                    Ok(None) => break,
                    Err(_) => {
                        self.clients[ci].disconnected = true;
                        break;
                    }
                };
                self.handle_message(ci, msg);
            }
        }

        self.world.apply_job_results();
        for ci in 0..self.clients.len() {
            self.stream_chunks(ci);
        }

        if self.tick.is_multiple_of(TICK_RATE as u64) {
            let time = self.time();
            for c in &mut self.clients {
                c.send(ServerMsg::Time(time));
            }
            self.sweep();
        }
        for c in &mut self.clients {
            if c.state_changed || c.teleport {
                let msg = ServerMsg::PlayerState { ack: c.last_input, state: c.state, teleport: c.teleport };
                c.state_changed = false;
                c.teleport = false;
                c.send(msg);
            }
        }
        self.drop_disconnected();

        if self.last_save.elapsed() >= self.autosave_interval {
            self.save(false);
        }

        let (chunks, columns) = self.world.loaded_counts();
        self.stats.ticks.store(self.tick, Ordering::Relaxed);
        self.stats.loaded_chunks.store(chunks, Ordering::Relaxed);
        self.stats.loaded_columns.store(columns, Ordering::Relaxed);
        self.stats.jobs_in_flight.store(self.world.jobs_in_flight(), Ordering::Relaxed);
        self.stats.players.store(self.clients.len(), Ordering::Relaxed);
    }

    fn process_handshakes(&mut self) {
        let mut i = 0;
        while i < self.handshaking.len() {
            let (conn, since) = &self.handshaking[i];
            match conn.try_recv() {
                Ok(Some(ClientMsg::Hello { protocol, name, view })) => {
                    let (conn, _) = self.handshaking.swap_remove(i);
                    if protocol != PROTOCOL_VERSION {
                        conn.send(ServerMsg::Disconnect {
                            reason: format!("protocol mismatch: server {PROTOCOL_VERSION}, client {protocol}"),
                        });
                        continue;
                    }
                    self.join(conn, name, view);
                }
                Ok(Some(_)) | Err(_) => {
                    self.handshaking.swap_remove(i);
                }
                Ok(None) if since.elapsed() > Duration::from_secs(10) => {
                    self.handshaking.swap_remove(i);
                }
                Ok(None) => i += 1,
            }
        }
    }

    fn join(&mut self, conn: ServerEndpoint, name: String, view: ViewDistance) {
        let name: String = name.chars().filter(|c| !c.is_control()).take(32).collect();
        if self.clients.iter().any(|c| c.name == name) {
            conn.send(ServerMsg::Disconnect { reason: format!("{name} is already connected") });
            return;
        }
        let id = self.next_player;
        self.next_player += 1;
        let (state, yaw, pitch) = match self.meta.players.get(&name) {
            Some(p) => (
                PlayerState { pos: DVec3::from_array(p.pos), flying: p.flying, spectator: p.spectator, ..Default::default() },
                p.yaw,
                p.pitch,
            ),
            None => (PlayerState { pos: DVec3::from_array(self.meta.spawn), ..Default::default() }, 0.0, 0.0),
        };
        let view = view.clamped();
        let mut client = Client {
            id,
            name: name.clone(),
            conn,
            state,
            yaw,
            pitch,
            last_input: 0,
            input_budget: 0.0,
            state_changed: false,
            teleport: false,
            view,
            center: None,
            view_dirty: true,
            pending: Vec::new(),
            sent: FxHashSet::default(),
            sent_columns: FxHashMap::default(),
            disconnected: false,
        };
        client.send(ServerMsg::Welcome { player: id, seed: self.meta.seed, state, yaw, pitch, view, time: self.time() });
        tracing::info!(player = id, %name, "player joined");
        self.clients.push(client);
        self.broadcast_chat(ChatKind::Info, format!("{name} joined the game"));
        self.broadcast_player_list();
    }

    fn handle_message(&mut self, ci: usize, msg: ClientMsg) {
        match msg {
            ClientMsg::Hello { .. } => {}
            ClientMsg::Input(cmd) => self.handle_input(ci, cmd),
            ClientMsg::BreakBlock { seq, pos } => {
                self.handle_edit(ci, seq, pos, oc_core::blocks::AIR);
            }
            ClientMsg::PlaceBlock { seq, pos, block } => {
                if block.is_valid() && !block.is_air() {
                    self.handle_edit(ci, seq, pos, block);
                } else {
                    self.reject_edit(ci, seq, pos);
                }
            }
            ClientMsg::SetViewDistance(v) => {
                let c = &mut self.clients[ci];
                c.view = v.clamped();
                c.view_dirty = true;
            }
            ClientMsg::Chat(text) => self.handle_chat(ci, text),
            ClientMsg::Command(line) => self.handle_command(ci, line),
            ClientMsg::Disconnect => self.clients[ci].disconnected = true,
        }
    }

    fn handle_input(&mut self, ci: usize, cmd: InputCmd) {
        let c = &mut self.clients[ci];
        if cmd.seq <= c.last_input && c.last_input != 0 {
            return; // duplicate or reordered
        }
        if c.input_budget < 1.0 {
            // Client is sending faster than real time; drop and let it reconcile.
            c.last_input = cmd.seq;
            c.state_changed = true;
            return;
        }
        c.input_budget -= 1.0;
        c.yaw = cmd.yaw;
        c.pitch = cmd.pitch;
        c.last_input = cmd.seq;
        let mut state = c.state;
        physics::step(&mut state, &cmd, &self.world);
        let c = &mut self.clients[ci];
        c.state = state;
        c.state_changed = true;
    }

    fn reject_edit(&mut self, ci: usize, seq: u32, pos: IVec3) {
        let actual = oc_core::world::BlockAccess::block(&self.world, pos);
        let c = &mut self.clients[ci];
        if let Some(b) = actual
            && c.sent.contains(&ChunkPos::from_block(pos)) {
                c.send(ServerMsg::BlockUpdates(vec![(pos, b)]));
            }
        c.send(ServerMsg::EditAck { seq });
    }

    fn handle_edit(&mut self, ci: usize, seq: u32, pos: IVec3, block: BlockId) {
        use oc_core::world::BlockAccess;
        let c = &self.clients[ci];
        let center = pos.as_dvec3() + DVec3::splat(0.5);
        let in_reach = c.state.eye().distance(center) <= REACH + 0.87;
        let visible = c.sent.contains(&ChunkPos::from_block(pos));
        let current = self.world.block(pos);
        let valid = in_reach
            && visible
            && !c.state.spectator
            && match current {
                None => false,
                Some(cur) if block.is_air() => cur.def().selectable,
                Some(cur) => {
                    cur.def().replaceable
                        && !(block.def().solid
                            && self.clients.iter().any(|o| physics::block_intersects_player(&o.state, pos)))
                }
            };
        if !valid {
            self.reject_edit(ci, seq, pos);
            return;
        }
        if self.set_blocks(&[(pos, block)]) == 1 {
            self.clients[ci].send(ServerMsg::EditAck { seq });
        } else {
            self.reject_edit(ci, seq, pos);
        }
    }

    /// Applies block changes and sends them, batched, to every client that
    /// has the affected chunks. Returns how many changes were applied.
    fn set_blocks(&mut self, changes: &[(IVec3, BlockId)]) -> usize {
        let mut blocks: FxHashMap<ChunkPos, Vec<(IVec3, BlockId)>> = FxHashMap::default();
        let mut heights: FxHashMap<ColumnPos, Vec<(u16, i32)>> = FxHashMap::default();
        let mut applied = 0;
        for &(pos, block) in changes {
            if let Ok(outcome) = self.world.set_block(pos, block) {
                applied += 1;
                blocks.entry(ChunkPos::from_block(pos)).or_default().push((pos, block));
                if let Some((col, cell, top)) = outcome.height {
                    heights.entry(col).or_default().push((cell, top));
                }
            }
        }
        for c in &mut self.clients {
            let mut mine: Vec<(IVec3, BlockId)> = Vec::new();
            for (cpos, list) in &blocks {
                if c.sent.contains(cpos) {
                    mine.extend_from_slice(list);
                }
            }
            for (col, cells) in &heights {
                if c.sent_columns.contains_key(col) {
                    c.send(ServerMsg::HeightUpdates { pos: *col, cells: cells.clone() });
                }
            }
            if !mine.is_empty() {
                c.send(ServerMsg::BlockUpdates(mine));
            }
        }
        applied
    }

    fn broadcast_chat(&mut self, kind: ChatKind, text: String) {
        for c in &mut self.clients {
            c.send(ServerMsg::Chat { kind, text: text.clone() });
        }
    }

    fn broadcast_player_list(&mut self) {
        let names: Vec<String> = self.clients.iter().filter(|c| !c.disconnected).map(|c| c.name.clone()).collect();
        for c in &mut self.clients {
            c.send(ServerMsg::PlayerList(names.clone()));
        }
    }

    fn reply(&mut self, ci: usize, kind: ChatKind, text: impl Into<String>) {
        self.clients[ci].send(ServerMsg::Chat { kind, text: text.into() });
    }

    /// Moves a player; the client snaps to the new state.
    fn teleport(&mut self, ci: usize, pos: DVec3) {
        let c = &mut self.clients[ci];
        c.state.pos = pos;
        c.state.vel = DVec3::ZERO;
        c.state.on_ground = false;
        c.teleport = true;
        c.state_changed = true;
    }

    fn stream_chunks(&mut self, ci: usize) {
        let c = &mut self.clients[ci];
        let center = c.chunk_center();
        if c.view_dirty || c.center != Some(center) {
            c.center = Some(center);
            c.view_dirty = false;
            let keep = c.view.expanded(1);
            let gone: Vec<ChunkPos> = c.sent.iter().filter(|p| !keep.contains(center, **p)).copied().collect();
            for p in gone {
                c.sent.remove(&p);
                let col = p.column();
                if let Some(n) = c.sent_columns.get_mut(&col) {
                    *n -= 1;
                    if *n == 0 {
                        c.sent_columns.remove(&col);
                    }
                }
                c.send(ServerMsg::UnloadChunk { pos: p });
            }
            let sent = &c.sent;
            c.pending = c.view.positions_by_distance(center).into_iter().filter(|p| !sent.contains(p)).collect();
        }

        let mut budget = SEND_BUDGET;
        let mut can_request = true;
        let mut pending = std::mem::take(&mut self.clients[ci].pending);
        pending.retain(|&p| {
            let c = &self.clients[ci];
            if c.sent.contains(&p) {
                return false;
            }
            if budget > 0 && self.world.is_ready(p) {
                budget -= 1;
                let col = p.column();
                let c = &mut self.clients[ci];
                if !c.sent_columns.contains_key(&col) {
                    let heights = self.world.column_mut(col).unwrap().encoded();
                    c.send(ServerMsg::Column { pos: col, heights });
                    c.sent_columns.insert(col, 0);
                }
                let data = self.world.chunk_mut(p).unwrap().encoded();
                c.send(ServerMsg::Chunk { pos: p, data });
                c.sent.insert(p);
                *c.sent_columns.get_mut(&col).unwrap() += 1;
                return false;
            }
            if can_request && !self.world.request(p) {
                can_request = false;
            }
            true
        });
        self.clients[ci].pending = pending;
    }

    fn sweep(&mut self) {
        let views: Vec<(ChunkPos, ViewDistance)> =
            self.clients.iter().filter_map(|c| c.center.map(|ctr| (ctr, c.view.expanded(2)))).collect();
        let pinned: FxHashSet<ColumnPos> =
            self.clients.iter().flat_map(|c| c.sent_columns.keys().copied()).collect();
        self.world.sweep(|p| views.iter().any(|(ctr, v)| v.contains(*ctr, p)), |c| pinned.contains(&c));
    }

    fn drop_disconnected(&mut self) {
        let mut i = 0;
        while i < self.clients.len() {
            if self.clients[i].disconnected {
                let c = self.clients.swap_remove(i);
                tracing::info!(player = c.id, name = %c.name, "player left");
                self.meta.players.insert(c.name.clone(), c.saved());
                self.storage.save_level(&self.meta);
                self.broadcast_chat(ChatKind::Info, format!("{} left the game", c.name));
                self.broadcast_player_list();
            } else {
                i += 1;
            }
        }
    }

    fn save(&mut self, flush: bool) {
        let (chunks, columns) = self.world.save_all();
        for c in &self.clients {
            self.meta.players.insert(c.name.clone(), c.saved());
        }
        self.storage.save_level(&self.meta);
        if flush {
            self.storage.flush();
        }
        self.last_save = Instant::now();
        tracing::debug!(chunks, columns, "autosave queued");
    }

    fn shutdown(&mut self) {
        tracing::info!("server stopping; saving world");
        for c in &mut self.clients {
            c.send(ServerMsg::Disconnect { reason: "server stopped".into() });
        }
        self.save(true);
        tracing::info!("world saved");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;

    fn config(dir: &std::path::Path) -> ServerConfig {
        ServerConfig {
            world_dir: dir.to_path_buf(),
            seed: Some(12345),
            worker_threads: 4,
            autosave_interval: Duration::from_secs(3600),
        }
    }

    struct TestClient {
        conn: ClientEndpoint,
        chunks: FxHashSet<ChunkPos>,
        columns: FxHashSet<ColumnPos>,
        welcome: Option<PlayerState>,
        updates: Vec<(IVec3, BlockId)>,
        acks: Vec<u32>,
        chat: Vec<(ChatKind, String)>,
        teleports: Vec<PlayerState>,
        time: Option<WorldTime>,
    }

    impl TestClient {
        fn new(handle: &ServerHandle, view: ViewDistance) -> Self {
            let conn = handle.connect();
            conn.send(ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: "tester".into(), view });
            Self {
                conn,
                chunks: Default::default(),
                columns: Default::default(),
                welcome: None,
                updates: vec![],
                acks: vec![],
                chat: vec![],
                teleports: vec![],
                time: None,
            }
        }

        fn pump_until(&mut self, timeout: Duration, mut done: impl FnMut(&Self) -> bool) {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline && !done(self) {
                if let Ok(Some(msg)) = self.conn.recv_timeout(Duration::from_millis(20)) {
                    match msg {
                        ServerMsg::Welcome { state, .. } => self.welcome = Some(state),
                        ServerMsg::Column { pos, .. } => {
                            assert!(self.columns.insert(pos), "column sent twice");
                        }
                        ServerMsg::Chunk { pos, data } => {
                            assert!(self.columns.contains(&pos.column()), "chunk before its column");
                            oc_core::codec::decode_blocks(&data, None).expect("valid chunk payload");
                            assert!(self.chunks.insert(pos), "chunk sent twice");
                        }
                        ServerMsg::BlockUpdates(u) => self.updates.extend(u),
                        ServerMsg::EditAck { seq } => self.acks.push(seq),
                        ServerMsg::Chat { kind, text } => self.chat.push((kind, text)),
                        ServerMsg::PlayerState { state, teleport: true, .. } => self.teleports.push(state),
                        ServerMsg::Time(t) => self.time = Some(t),
                        _ => {}
                    }
                }
            }
            assert!(done(self), "timed out");
        }
    }

    #[test]
    fn streams_view_and_persists_edits() {
        let dir = tempfile::tempdir().unwrap();
        let view = ViewDistance { horizontal: 3, vertical: 2 };
        let expected = view.positions_by_distance(ChunkPos::new(0, 0, 0)).len();
        let edit_pos;
        {
            let handle = start(config(dir.path())).unwrap();
            let mut c = TestClient::new(&handle, view);
            c.pump_until(Duration::from_secs(30), |c| c.chunks.len() >= expected);
            let spawn = c.welcome.unwrap();
            // Place a block next to the player's head and expect an update + ack.
            edit_pos = spawn.pos.floor().as_ivec3() + IVec3::new(2, 1, 0);
            c.conn.send(ClientMsg::PlaceBlock { seq: 1, pos: edit_pos, block: LAMP });
            c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&1));
            assert!(c.updates.contains(&(edit_pos, LAMP)), "edit was not applied: {:?}", c.updates);
            // Out-of-reach edits are rejected.
            c.conn.send(ClientMsg::BreakBlock { seq: 2, pos: edit_pos + IVec3::new(50, 0, 0) });
            c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&2));
            c.conn.send(ClientMsg::Disconnect);
            handle.shutdown();
        }
        // Reopen: the edit survived and the player rejoins where they left.
        let handle = start(config(dir.path())).unwrap();
        let mut c = TestClient::new(&handle, view);
        c.pump_until(Duration::from_secs(30), |c| {
            let (cp, _) = oc_core::split_block(edit_pos);
            c.chunks.contains(&cp)
        });
        c.conn.send(ClientMsg::BreakBlock { seq: 3, pos: edit_pos });
        c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&3));
        assert!(c.updates.contains(&(edit_pos, AIR)), "persisted lamp should be breakable");
        handle.shutdown();
    }

    #[test]
    fn commands_teleport_spectate_time_and_fill() {
        let dir = tempfile::tempdir().unwrap();
        let handle = start(config(dir.path())).unwrap();
        let view = ViewDistance { horizontal: 2, vertical: 1 };
        let mut c = TestClient::new(&handle, view);
        let expected = view.positions_by_distance(ChunkPos::new(0, 0, 0)).len();
        c.pump_until(Duration::from_secs(30), |c| c.welcome.is_some() && c.chunks.len() >= expected);
        let spawn = c.welcome.unwrap().pos;

        let run = |c: &mut TestClient, line: &str| {
            let before = c.chat.len();
            c.conn.send(ClientMsg::Command(line.into()));
            c.pump_until(Duration::from_secs(5), |c| c.chat.len() > before);
            c.chat.last().unwrap().clone()
        };
        // State changes go out at the end of the tick, after the reply.
        let run_teleport = |c: &mut TestClient, line: &str| {
            let before = c.teleports.len();
            run(c, line);
            c.pump_until(Duration::from_secs(5), |c| c.teleports.len() > before);
            *c.teleports.last().unwrap()
        };

        let (kind, text) = run(&mut c, "frobnicate");
        assert_eq!(kind, ChatKind::Error, "{text}");

        let (kind, _) = run(&mut c, "time set midnight");
        assert_eq!(kind, ChatKind::Info);
        let t = c.time.unwrap();
        assert_eq!(t.ticks % DAY_LENGTH_TICKS, DAY_LENGTH_TICKS * 3 / 4);

        let s = run_teleport(&mut c, "/tp ~ ~20 ~");
        assert!((s.pos.y - (spawn.y + 20.0)).abs() < 1.0, "{} vs {}", s.pos.y, spawn.y);

        assert!(run_teleport(&mut c, "gamemode spectator").spectator);
        // Spectators can't edit.
        let target = spawn.floor().as_ivec3() - IVec3::Y;
        c.conn.send(ClientMsg::BreakBlock { seq: 1, pos: target });
        c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&1));
        assert!(!run_teleport(&mut c, "spectator").spectator);

        // Fill a 3x3x3 box of glass next to spawn and see every update arrive.
        let before = c.updates.len();
        let (kind, text) = run(&mut c, "fill ~2 ~ ~2 ~4 ~2 ~4 glass");
        assert_eq!(kind, ChatKind::Info, "{text}");
        c.pump_until(Duration::from_secs(5), |c| c.updates.len() >= before + 27);
        assert!(c.updates[before..].iter().all(|(_, b)| *b == GLASS));
        let (kind, _) = run(&mut c, "fill 0 0 0 100 100 100 stone");
        assert_eq!(kind, ChatKind::Error);

        let (_, text) = run(&mut c, "seed");
        assert!(text.contains("12345"));
        handle.shutdown();
    }
}
