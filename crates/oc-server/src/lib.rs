//! The authoritative OpenCraft server.
//!
//! Runs a fixed-rate tick loop on its own thread. Single-player embeds it
//! in-process; clients connect through `oc_protocol` endpoints. For a shared
//! world, `oc-net` lets players elsewhere in through its [`Door`].

pub mod access;
mod animals;
mod bodies;
mod cannon;
mod commands;
mod entities;
mod felling;
#[cfg(test)]
mod felling_tests;
mod fires;
mod furnace;
mod growth;
mod interact;
mod jobs;
mod land;
mod lift;
#[cfg(test)]
mod lift_tests;
mod looks;
mod old_look;
mod power;
#[cfg(test)]
mod cannon_tests;
#[cfg(test)]
mod power_tests;
#[cfg(test)]
mod big_power_tests;
mod seasons;
#[cfg(test)]
mod seasons_tests;
#[cfg(test)]
mod skiff_tests;
#[cfg(test)]
mod land_tests;
#[cfg(test)]
mod play_tests;
mod rides;
mod rubble;
mod share;
#[cfg(test)]
mod share_tests;
mod sim;
mod skiff;
pub mod storage;
mod vitals;
mod water;
mod weather;
mod works;
mod world;

use std::collections::BTreeSet;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use anyhow::{Context, Result};
use crossbeam_channel::{Receiver, Sender};
use glam::{DVec3, IVec3};
use oc_core::physics::{self, InputCmd, PlayerState};
use oc_core::{BlockId, ChunkPos, ColumnPos, GameMode, InvAction, Inventory, ItemId, Terrain, ViewDistance, Window};
use oc_protocol::{
    ChatKind, ClientEndpoint, ClientMsg, Connection, EntityId, OldIsle, OldLand, PROTOCOL_VERSION, PlayerId, Role, ServerEndpoint, ServerMsg, Vitals,
    WorldTime, local_pair,
};
use oc_worldgen::GENERATOR_VERSION;
use rustc_hash::{FxHashMap, FxHashSet};
use access::Access;
use land::Land;
pub use share::{Board, Door, Flow, Guest, Order, Present};
use share::{Arrival, Shared};
use storage::{LEVEL_FORMAT, LevelMeta, SavedPlayer, WorldStorage};
use world::ServerWorld;

pub const TICK_RATE: u32 = 20;
pub const DAY_LENGTH_TICKS: u64 = 24_000;
/// The four ways across the ground.
const SIDES: [IVec3; 4] = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z];
/// Chunks sent to one client per tick.
const SEND_BUDGET: usize = 192;
/// How long finished chunk jobs are batched before streaming between ticks.
const STREAM_BATCH: Duration = Duration::from_millis(2);
/// Input commands a client may bank (half a second of burst).
const INPUT_BUDGET_MAX: f64 = physics::TICK_HZ as f64 * 0.5;

/// The longest closing a world waits for land that's still being saved. What
/// is left then is saved the next time it's open.
const FINISH_LAND: Duration = Duration::from_secs(20);

#[derive(Clone, Debug)]
pub struct ServerConfig {
    pub world_dir: PathBuf,
    /// Used only when creating a new world.
    pub seed: Option<u64>,
    /// What the land is like; used only when creating a new world.
    pub terrain: Terrain,
    pub worker_threads: usize,
    pub autosave_interval: Duration,
    /// Mode for new players; used only when creating a new world.
    pub game_mode: GameMode,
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
    incoming: Sender<Arrival>,
    stop: Arc<AtomicBool>,
    /// For a shared world.
    door: Option<Door>,
    pub stats: Arc<ServerStats>,
    pub seed: u64,
}

impl ServerHandle {
    /// Opens a new in-process connection.
    pub fn connect(&self) -> ClientEndpoint {
        let (client, server) = local_pair();
        let _ = self.incoming.send(Arrival { conn: server, guest: None });
        client
    }

    /// The way in for others, if the world is shared.
    pub fn door(&self) -> Option<&Door> {
        self.door.as_ref()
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

/// Whether the places in a message are any the game itself could mean. The
/// rest of the server needn't mind sums that overflow, then.
fn makes_sense(msg: &ClientMsg) -> bool {
    const EDGE: i32 = 1 << 28;
    let near = |p: &IVec3| p.cmpge(IVec3::splat(-EDGE)).all() && p.cmple(IVec3::splat(EDGE)).all();
    match msg {
        ClientMsg::StartDig { pos } | ClientMsg::BreakBlock { pos, .. } | ClientMsg::Use { pos, .. } => near(pos),
        ClientMsg::PlaceBlock { hit, normal, .. } => near(hit) && near(normal) && normal.abs().element_sum() == 1,
        ClientMsg::Inventory { action: InvAction::Open(Window::CraftingTable(p) | Window::Chest(p) | Window::Furnace(p) | Window::ElectricFurnace(p)), .. } => near(p),
        ClientMsg::Hang { from, to, .. } => near(from) && near(to),
        ClientMsg::Watch(Some(p)) => near(p),
        _ => true,
    }
}

/// Opens the world, ready to tick.
fn open(config: ServerConfig, incoming: Receiver<Arrival>) -> Result<Server> {
    open_with(config, incoming, GENERATOR_VERSION, 0)
}

/// Tests stand in for a later generator with another version and a `twist` to
/// the seed, which makes all of its land different.
fn open_with(config: ServerConfig, incoming: Receiver<Arrival>, generator_version: u32, twist: u64) -> Result<Server> {
    let seed = config.seed.unwrap_or_else(random_seed);
    let (storage, mut meta) = WorldStorage::open(&config.world_dir, || LevelMeta {
        format: LEVEL_FORMAT,
        seed,
        generator_version,
        terrain: config.terrain,
        time_ticks: DAY_LENGTH_TICKS / 20,
        spawn: [f64::NAN; 3],
        block_names: oc_core::block::registry_names(),
        players: Default::default(),
        default_mode: config.game_mode,
        items: Vec::new(),
    })
    .with_context(|| format!("opening world at {}", config.world_dir.display()))?;
    let (mut land, generator) = Land::open(&storage, meta.seed ^ twist, meta.terrain, meta.generator_version, generator_version)?;
    let generator = Arc::new(generator);
    if meta.generator_version != generator_version {
        land.save(&storage);
        meta.generator_version = generator_version;
        storage.save_level(&meta);
        storage.flush();
    }
    let items = entities::Items::load(&meta.items);
    if meta.spawn.iter().any(|v| v.is_nan()) {
        let s = generator.find_spawn();
        meta.spawn = [s.x, s.y, s.z];
        storage.save_level(&meta);
    }
    tracing::info!(seed = meta.seed, dir = %config.world_dir.display(), "world opened");

    let stats = Arc::new(ServerStats::default());
    let storage = Arc::new(storage);
    let threads = config.worker_threads.max(1);
    let old_look = old_look::OldLooks::start(&storage, land.old_columns());
    let looks = looks::Looks::start(&storage, &generator);
    let mut server = Server {
        world: ServerWorld::new(Arc::clone(&generator), Arc::clone(&storage), land, threads),
        storage,
        meta,
        clients: Vec::new(),
        handshaking: Vec::new(),
        incoming,
        shared: None,
        next_player: 1,
        stats,
        tick: 0,
        autosave_interval: config.autosave_interval,
        last_save: Instant::now(),
        items,
        dirty_cells: FxHashSet::default(),
        sim: Default::default(),
        animals: FxHashMap::default(),
        chests: FxHashMap::default(),
        bags: FxHashMap::default(),
        rides: FxHashMap::default(),
        aloft: FxHashMap::default(),
        old_look,
        looks,
    };
    server.load_sim()?;
    server.world.seasons = server.meta.terrain == Terrain::Torn;
    if server.world.seasons {
        server.world.set_clock(server.meta.time_ticks);
    }
    Ok(server)
}

/// Opens the world and starts the server thread.
pub fn start(config: ServerConfig) -> Result<ServerHandle> {
    start_with(config, false)
}

/// The same, for a world that others may join.
pub fn start_shared(config: ServerConfig) -> Result<ServerHandle> {
    start_with(config, true)
}

fn start_with(config: ServerConfig, shared: bool) -> Result<ServerHandle> {
    let access = if shared { Some(Arc::new(Access::open(&config.world_dir)?)) } else { None };
    let stop = Arc::new(AtomicBool::new(false));
    let (incoming_tx, incoming_rx) = crossbeam_channel::unbounded();
    let mut server = open(config, incoming_rx)?;
    let door = access.map(|a| server.share(a, incoming_tx.clone()));
    let (stats, world_seed) = (Arc::clone(&server.stats), server.meta.seed);
    let stop2 = Arc::clone(&stop);
    let thread = std::thread::Builder::new()
        .name("server".into())
        .spawn(move || server.run(stop2))
        .context("spawning server thread")?;
    Ok(ServerHandle { thread: Some(thread), incoming: incoming_tx, stop, door, stats, seed: world_seed })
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
    inv: Inventory,
    /// The inventory changed (or a predicted action was processed) since
    /// the last snapshot.
    inv_dirty: bool,
    /// Highest interaction sequence processed.
    last_seq: u32,
    dig: Option<interact::Dig>,
    /// What `/spectator` toggles back to.
    mode_before_spectator: GameMode,
    known_entities: FxHashSet<EntityId>,
    vitals: Vitals,
    /// Everything they've ever held.
    found: BTreeSet<ItemId>,
    vitals_dirty: bool,
    /// Height the current fall began at.
    fall_from: f64,
    role: Role,
    /// For players elsewhere, who they are and how much land they can take.
    key: Option<access::Key>,
    flow: Option<Arc<Flow>>,
    /// Other players they've been shown, and how they were last shown to them.
    known_bodies: FxHashSet<PlayerId>,
    /// What they don't have yet of `Server::old_look`, once they've begun.
    old_looks_left: Option<Vec<u32>>,
    /// The parts of `Server::looks` they're still to be sent.
    looks_left: Vec<IVec3>,
    shown: bodies::Shown,
    /// Their latest input, and the buttons newly pressed since a ride last
    /// looked.
    last_cmd: InputCmd,
    taps: u8,
    /// Buttons pressed in inputs that were dropped.
    missed: u8,
    /// Something electric they're pointing at.
    watch: Option<IVec3>,
    /// What they've been told of the ground around beacons.
    surveys: Option<Vec<oc_protocol::Survey>>,
}

impl Client {
    fn send(&mut self, msg: ServerMsg) {
        if !self.conn.send(msg) {
            self.disconnected = true;
        }
    }

    /// Whether something at a place is in sight. What stands on a lift is if
    /// the lift is.
    fn sees(&self, aloft: &FxHashMap<EntityId, EntityId>, id: EntityId, at: DVec3) -> bool {
        match aloft.get(&id) {
            Some(lift) => self.known_entities.contains(lift),
            None => self.sent.contains(&ChunkPos::from_block(at.floor().as_ivec3())),
        }
    }

    fn chunk_center(&self) -> ChunkPos {
        ChunkPos::from_block(self.state.pos.floor().as_ivec3())
    }

    fn saved(&self) -> SavedPlayer {
        let mut inv = self.inv.clone();
        // Whatever sits in a crafting grid or on the cursor goes back into
        // the inventory, so quitting with a window open loses nothing.
        let leftovers = inv.close();
        if !leftovers.is_empty() {
            tracing::warn!(player = %self.name, n = leftovers.len(), "inventory full on save; dropping overflow");
        }
        let mut saved = SavedPlayer {
            pos: self.state.pos.to_array(),
            yaw: self.yaw,
            pitch: self.pitch,
            flying: self.state.flying,
            mode: self.state.mode,
            inventory: Vec::new(),
            selected: 0,
            vitals: [self.vitals.health, self.vitals.food, self.vitals.air],
            found: self.found.iter().map(|i| i.def().name.to_string()).collect(),
        };
        saved.store_inventory(&inv);
        saved
    }
}

struct Server {
    world: ServerWorld,
    storage: Arc<WorldStorage>,
    meta: LevelMeta,
    clients: Vec<Client>,
    handshaking: Vec<(Arrival, Instant)>,
    incoming: Receiver<Arrival>,
    shared: Option<Shared>,
    next_player: PlayerId,
    stats: Arc<ServerStats>,
    tick: u64,
    autosave_interval: Duration,
    last_save: Instant,
    items: entities::Items,
    /// Blocks changed this tick (wakes resting items nearby).
    dirty_cells: FxHashSet<glam::IVec3>,
    sim: sim::Sim,
    animals: FxHashMap<EntityId, animals::Beast>,
    /// Contents of chests, by position.
    chests: FxHashMap<IVec3, Vec<oc_core::Slot>>,
    bags: FxHashMap<EntityId, vitals::Bag>,
    rides: FxHashMap<EntityId, rides::Ride>,
    /// What stands on a lift that's on its way, and on which.
    aloft: FxHashMap<EntityId, EntityId>,
    old_look: Option<old_look::OldLooks>,
    looks: looks::Looks,
}

impl Server {
    /// Opens the world to others.
    fn share(&mut self, access: Arc<Access>, incoming: Sender<Arrival>) -> Door {
        for name in self.meta.players.keys() {
            access.has_things(name);
        }
        let (tx, orders) = crossbeam_channel::unbounded();
        let door = Door {
            incoming,
            orders: tx,
            access,
            board: Default::default(),
            stats: Arc::clone(&self.stats),
            farewell: Arc::new("The server was stopped.".to_string().into()),
        };
        self.shared = Some(Shared { door: door.clone(), orders, last_backup: Instant::now(), played: false });
        door
    }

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
        self.dress_arrivals();
        for ci in 0..self.clients.len() {
            if !self.clients[ci].disconnected {
                self.stream_chunks(ci);
            }
        }
    }

    fn time(&self) -> WorldTime {
        WorldTime { ticks: self.meta.time_ticks, day_length: DAY_LENGTH_TICKS, tick_rate: TICK_RATE, seasons: self.world.seasons, speed: self.sim.seasons.speed }
    }

    fn tick_once(&mut self) {
        self.tick += 1;
        self.meta.time_ticks += self.sim.seasons.speed as u64;

        while let Ok(conn) = self.incoming.try_recv() {
            self.handshaking.push((conn, Instant::now()));
        }
        self.process_handshakes();
        self.take_orders();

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
        self.dress_arrivals();
        for ci in 0..self.clients.len() {
            self.stream_chunks(ci);
        }
        self.tick_digging();
        self.check_windows();
        self.tick_sim();
        self.tick_rides();
        self.tick_beacons();
        self.tick_vitals();
        self.tick_items();
        self.sync_items();
        self.tick_bags();
        self.tick_animals();
        self.sync_bodies();
        self.tend_sharing();
        self.tick_looks();

        if self.tick.is_multiple_of(TICK_RATE as u64) {
            let time = self.time();
            for c in &mut self.clients {
                c.send(ServerMsg::Time(time));
            }
            self.sweep();
            for c in &self.clients {
                self.world.visit(c.state.pos);
            }
        }
        for ci in 0..self.clients.len() {
            if self.clients[ci].inv_dirty {
                self.note_pack(ci);
            }
        }
        for c in &mut self.clients {
            if c.state_changed || c.teleport {
                let msg = ServerMsg::PlayerState { ack: c.last_input, state: c.state, teleport: c.teleport };
                c.state_changed = false;
                c.teleport = false;
                c.send(msg);
            }
            if c.inv_dirty {
                c.inv_dirty = false;
                c.inv.tidy();
                let msg = ServerMsg::Inventory { ack: c.last_seq, inv: Box::new(c.inv.clone()) };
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
            let (arrival, since) = &self.handshaking[i];
            match arrival.conn.try_recv() {
                Ok(Some(ClientMsg::Hello { protocol, name, view })) => {
                    let (Arrival { conn, guest }, _) = self.handshaking.swap_remove(i);
                    if protocol != PROTOCOL_VERSION {
                        conn.send(ServerMsg::Disconnect {
                            reason: format!("protocol mismatch: server {PROTOCOL_VERSION}, client {protocol}"),
                        });
                        continue;
                    }
                    self.join(conn, guest, name, view);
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

    fn join(&mut self, conn: ServerEndpoint, guest: Option<Guest>, name: String, view: ViewDistance) {
        // Guests go by the name they were let in under.
        let name = guest.as_ref().map_or(name, |g| g.name.clone());
        let name: String = name.chars().filter(|c| !c.is_control()).take(32).collect();
        let name = match name.trim() {
            "" => "Player".to_string(),
            n => n.to_string(),
        };
        // Back again before it was noticed that their old connection is gone.
        if let Some(g) = &guest
            && let Some(old) = self.clients.iter_mut().find(|c| c.name == name && c.key == Some(g.key))
        {
            old.send(ServerMsg::Disconnect { reason: "You joined from another device.".into() });
            old.disconnected = true;
            self.drop_disconnected();
        }
        if self.clients.iter().any(|c| c.name == name) {
            conn.send(ServerMsg::Disconnect { reason: format!("{name} is already connected") });
            return;
        }
        let id = self.next_player;
        self.next_player += 1;
        let default_mode = match (&guest, &self.shared) {
            (Some(_), Some(s)) => s.door.access.rules().new_mode,
            _ => self.meta.default_mode,
        };
        let (state, yaw, pitch, inv) = match self.meta.players.get(&name) {
            Some(p) => {
                let mode = p.mode;
                let flying = p.flying && mode.can_fly();
                let state = PlayerState { pos: DVec3::from_array(p.pos), flying, mode, ..Default::default() };
                (state, p.yaw, p.pitch, p.load_inventory())
            }
            None => {
                let state = PlayerState {
                    pos: DVec3::from_array(self.meta.spawn),
                    mode: default_mode,
                    flying: default_mode == GameMode::Spectator,
                    ..Default::default()
                };
                // Wake looking down the river, towards the mill.
                let d = self.world.land.places.mill.as_dvec3() - state.pos;
                let yaw = (-d.x).atan2(-d.z) as f32;
                (state, yaw, 0.0, Inventory::default())
            }
        };
        let mut state = state;
        if let Some((seat, at)) = self.kept_seat(&name) {
            (state.ride, state.pos) = (Some(seat), at);
        }
        let saved = self.meta.players.get(&name);
        let vitals = match saved.map(|p| p.vitals) {
            Some([health, food, air]) if health > 0.0 => Vitals { health, food, air },
            _ => Vitals::FULL,
        };
        let view = self.view_for(guest.is_some(), view);
        let (role, key, flow) = guest.map_or((Role::Owner, None, None), |g| (g.role, Some(g.key), Some(g.flow)));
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
            inv,
            inv_dirty: true,
            last_seq: 0,
            dig: None,
            mode_before_spectator: if default_mode == GameMode::Spectator { GameMode::Creative } else { default_mode },
            known_entities: FxHashSet::default(),
            vitals,
            vitals_dirty: true,
            fall_from: state.pos.y,
            role,
            key,
            flow,
            known_bodies: FxHashSet::default(),
            old_looks_left: None,
            looks_left: self.looks_from(state.pos),
            shown: Default::default(),
            last_cmd: InputCmd::default(),
            taps: 0,
            missed: 0,
            watch: None,
            surveys: None,
            found: saved.iter().flat_map(|p| &p.found).filter_map(|n| ItemId::saved(n)).collect(),
        };
        client.send(ServerMsg::Welcome { player: id, seed: self.meta.seed, terrain: self.meta.terrain, state, yaw, pitch, view, time: self.time(), role, old: self.old_land() });
        client.state.wind = (self.sim.sky.now.wind * 255.0) as u8;
        client.send(ServerMsg::Weather(self.sim.sky.now));
        client.send(ServerMsg::Found(client.found.iter().copied().collect()));
        client.send(ServerMsg::Spans { hung: self.sim.power.spans(), cut: Vec::new() });
        tracing::info!(player = id, %name, "player joined");
        self.clients.push(client);
        self.tell_lost(self.clients.len() - 1);
        if let Some(s) = &self.shared {
            s.door.access.has_things(&name);
        }
        self.broadcast_chat(ChatKind::Info, format!("{name} joined the game"));
        self.broadcast_player_list();
    }

    /// How far somebody is shown, of how far they'd like to be.
    fn view_for(&self, guest: bool, wish: ViewDistance) -> ViewDistance {
        let mut v = wish.clamped();
        if let Some(s) = self.shared.as_ref().filter(|_| guest) {
            let most = s.door.access.rules().most_view;
            v = ViewDistance { horizontal: v.horizontal.min(most.horizontal), vertical: v.vertical.min(most.vertical) }.clamped();
        }
        v
    }

    /// What a client can't work out from the seed.
    fn old_land(&self) -> Option<Box<OldLand>> {
        let land = &self.world.land;
        if land.old_columns().is_empty() {
            return None;
        }
        let p = &land.places;
        Some(Box::new(OldLand {
            columns: land.old_columns().iter().copied().collect(),
            isles: land
                .old_isles()
                .map(|i| OldIsle { middle: DVec3::new(i.center.x, i.base as f64, i.center.y), radius: i.radius, kind: i.kind.clone(), great: i.great })
                .collect(),
            home: (!self.world.generator().islands().has_home()).then_some([p.mill, p.orchard, p.lighthouse]),
        }))
    }

    fn handle_message(&mut self, ci: usize, msg: ClientMsg) {
        if !makes_sense(&msg) {
            return;
        }
        match msg {
            ClientMsg::Hello { .. } => {}
            ClientMsg::Input(cmd) => self.handle_input(ci, cmd),
            ClientMsg::StartDig { pos } => self.start_dig(ci, pos),
            ClientMsg::AbortDig => self.abort_dig(ci),
            ClientMsg::BreakBlock { seq, pos } => self.handle_break(ci, seq, pos),
            ClientMsg::PlaceBlock { seq, hit, normal, look } => self.handle_place(ci, seq, hit, normal, look),
            ClientMsg::Inventory { seq, action, item } => self.handle_inventory(ci, seq, action, item),
            ClientMsg::Use { seq, pos } => self.handle_use(ci, seq, pos),
            ClientMsg::Hang { seq, from, to } => self.handle_hang(ci, seq, from, to),
            ClientMsg::Watch(p) => self.watch(ci, p),
            ClientMsg::Strike { id } if self.rides.contains_key(&id) => self.strike_ride(ci, id),
            ClientMsg::Strike { id } => self.strike_animal(ci, id),
            ClientMsg::Tend { id } if self.rides.get(&id).is_some_and(|r| r.lift().is_some()) => self.send_lift(ci, id),
            ClientMsg::Tend { id } if self.rides.contains_key(&id) => self.board(ci, id),
            ClientMsg::Tend { id } => self.tend_animal(ci, id),
            ClientMsg::GetOut => self.get_out(ci),
            ClientMsg::Aim(aim) => drop(self.set_aim(ci, aim)),
            ClientMsg::LockAim(locked) => self.lock_aim(ci, locked),
            ClientMsg::Light { id } => self.light_cannon(ci, id),
            ClientMsg::SetViewDistance(v) => {
                let v = self.view_for(self.clients[ci].flow.is_some(), v);
                let c = &mut self.clients[ci];
                c.view = v;
                c.view_dirty = true;
                c.send(ServerMsg::View(v));
            }
            ClientMsg::Chat(text) => self.handle_chat(ci, text),
            ClientMsg::Command(line) => self.handle_command(ci, line),
            ClientMsg::Disconnect => self.clients[ci].disconnected = true,
        }
    }

    fn handle_input(&mut self, ci: usize, mut cmd: InputCmd) {
        cmd.sanitize();
        let c = &mut self.clients[ci];
        if cmd.seq <= c.last_input && c.last_input != 0 {
            return; // duplicate or reordered
        }
        let tapped = cmd.buttons & !c.last_cmd.buttons;
        c.taps |= tapped;
        if c.input_budget < 1.0 {
            // Client is sending faster than real time; drop and let it reconcile.
            // But a tap isn't lost: after a stutter it may be a parachute.
            c.missed |= tapped & physics::buttons::JUMP;
            c.last_cmd = cmd;
            c.last_input = cmd.seq;
            c.state_changed = true;
            return;
        }
        c.input_budget -= 1.0;
        c.last_cmd = cmd;
        cmd.buttons |= std::mem::take(&mut c.missed);
        c.yaw = cmd.yaw;
        c.pitch = cmd.pitch;
        c.last_input = cmd.seq;
        let before = c.state;
        let mut state = before;
        physics::step(&mut state, &cmd, &self.world);
        let c = &mut self.clients[ci];
        c.state = state;
        c.state_changed = true;
        self.track_fall(ci, &before);
    }

    /// Applies block changes and sends them, batched, to every client that
    /// has the affected chunks. Returns how many changes were applied.
    fn set_blocks(&mut self, changes: &[(IVec3, BlockId)]) -> usize {
        let mut blocks: FxHashMap<ChunkPos, Vec<(IVec3, BlockId)>> = FxHashMap::default();
        let mut heights: FxHashMap<ColumnPos, Vec<(u16, i32, i32)>> = FxHashMap::default();
        let mut applied = 0;
        for &(pos, block) in changes {
            if let Ok(outcome) = self.world.set_block(pos, block) {
                applied += 1;
                self.dirty_cells.insert(pos);
                if outcome.old != block {
                    self.sim.edits.push(sim::Edit { pos, old: outcome.old, new: block });
                }
                blocks.entry(ChunkPos::from_block(pos)).or_default().push((pos, block));
                if let Some((col, cell, top, bottom)) = outcome.height {
                    heights.entry(col).or_default().push((cell, top, bottom));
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
        if let Some(s) = &self.shared {
            s.door.board.tell(kind, &text);
        }
        for c in &mut self.clients {
            c.send(ServerMsg::Chat { kind, text: text.clone() });
        }
    }

    fn broadcast_player_list(&mut self) {
        let names: Vec<String> = self.clients.iter().filter(|c| !c.disconnected).map(|c| c.name.clone()).collect();
        for c in &mut self.clients {
            c.send(ServerMsg::PlayerList(names.clone()));
        }
        self.show_who_is_on();
    }

    fn reply(&mut self, ci: usize, kind: ChatKind, text: impl Into<String>) {
        self.clients[ci].send(ServerMsg::Chat { kind, text: text.into() });
    }

    /// Moves a player; the client snaps to the new state.
    fn teleport(&mut self, ci: usize, pos: DVec3) {
        self.unseat(ci);
        let c = &mut self.clients[ci];
        c.state.pos = pos;
        c.fall_from = pos.y;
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
        let flow = self.clients[ci].flow.clone();
        let mut can_send = flow.as_ref().is_none_or(|f| f.room() > 0);
        let spend = |n: usize| {
            flow.as_ref().is_none_or(|f| {
                f.wait(n);
                f.room() > 0
            })
        };
        let mut can_request = true;
        let mut pending = std::mem::take(&mut self.clients[ci].pending);
        pending.retain(|&p| {
            let c = &self.clients[ci];
            if c.sent.contains(&p) {
                return false;
            }
            if budget > 0 && can_send && self.world.is_ready(p) {
                budget -= 1;
                let col = p.column();
                let c = &mut self.clients[ci];
                if !c.sent_columns.contains_key(&col) {
                    let heights = self.world.column_mut(col).unwrap().encoded();
                    spend(heights.len());
                    c.send(ServerMsg::Column { pos: col, heights });
                    c.sent_columns.insert(col, 0);
                    let water: Vec<_> = self.world.water.in_chunk(glam::IVec2::new(p.0.x, p.0.z)).filter(|s| water::water_column(s) == col).copied().collect();
                    if !water.is_empty() {
                        c.send(ServerMsg::Water(water));
                    }
                }
                let data = self.world.chunk_mut(p).unwrap().encoded();
                can_send = spend(data.len());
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
        if budget > 0 && can_send {
            self.send_looks(ci);
            self.send_old_look(ci);
        }
    }

    fn sweep(&mut self) {
        let views: Vec<(ChunkPos, ViewDistance)> =
            self.clients.iter().filter_map(|c| c.center.map(|ctr| (ctr, c.view.expanded(2)))).collect();
        let pinned: FxHashSet<ColumnPos> =
            self.clients.iter().flat_map(|c| c.sent_columns.keys().copied()).collect();
        let flights = self.pinned();
        self.world.sweep(|p| flights.contains(&p) || views.iter().any(|(ctr, v)| v.contains(*ctr, p)), |c| pinned.contains(&c));
        self.sweep_water();
    }

    fn drop_disconnected(&mut self) {
        let mut i = 0;
        while i < self.clients.len() {
            if self.clients[i].disconnected {
                // Anything in a crafting grid or on the cursor goes back to
                // the inventory, or onto the ground if it's full.
                let leftovers = self.clients[i].inv.close();
                self.throw_items(i, leftovers);
                self.leave_ride(i);
                let c = self.clients.swap_remove(i);
                tracing::info!(player = c.id, name = %c.name, "player left");
                if let Some(d) = c.dig {
                    let id = c.id;
                    for o in &mut self.clients {
                        o.send(ServerMsg::DigProgress { player: id, pos: d.pos, stage: None });
                    }
                }
                self.meta.players.insert(c.name.clone(), c.saved());
                self.storage.save_level(&self.meta);
                self.body_gone(c.id);
                self.broadcast_chat(ChatKind::Info, format!("{} left the game", c.name));
                self.broadcast_player_list();
            } else {
                i += 1;
            }
        }
    }

    fn save(&mut self, flush: bool) {
        self.lay_all_down();
        self.land_all();
        let (chunks, columns) = self.world.save_all();
        for c in &self.clients {
            self.meta.players.insert(c.name.clone(), c.saved());
        }
        self.meta.items = self.items.save();
        self.save_sim();
        self.world.land.save(&self.storage);
        self.storage.save_level(&self.meta);
        if flush {
            self.storage.flush();
        }
        self.last_save = Instant::now();
        tracing::debug!(chunks, columns, "autosave queued");
    }

    fn shutdown(&mut self) {
        tracing::info!("server stopping; saving world");
        let farewell = self.shared.as_ref().map_or("server stopped".into(), |s| s.door.farewell.lock().clone());
        for c in &mut self.clients {
            c.send(ServerMsg::Disconnect { reason: farewell.clone() });
        }
        self.world.finish_land(Instant::now() + FINISH_LAND);
        self.save(true);
        tracing::info!("world saved");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;
    use oc_core::{InvAction, ItemId, SlotRef, Window};

    fn config(dir: &std::path::Path) -> ServerConfig {
        ServerConfig {
            world_dir: dir.to_path_buf(),
            seed: Some(12345),
            terrain: Terrain::Cells,
            worker_threads: 4,
            autosave_interval: Duration::from_secs(3600),
            game_mode: GameMode::Creative,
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
        player: PlayerId,
        inv: Option<(u32, Inventory)>,
        entities: FxHashMap<EntityId, oc_protocol::EntityKind>,
        collected: Vec<(EntityId, Option<PlayerId>)>,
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
                player: 0,
                inv: None,
                entities: Default::default(),
                collected: vec![],
            }
        }

        /// What a block was last said to be.
        fn told(&self, p: IVec3) -> Option<BlockId> {
            self.updates.iter().rev().find(|(at, _)| *at == p).map(|(_, b)| *b)
        }

        #[track_caller]
        fn pump_until(&mut self, timeout: Duration, mut done: impl FnMut(&Self) -> bool) {
            let deadline = Instant::now() + timeout;
            while Instant::now() < deadline && !done(self) {
                if let Ok(Some(msg)) = self.conn.recv_timeout(Duration::from_millis(20)) {
                    match msg {
                        ServerMsg::Welcome { state, player, .. } => {
                            self.welcome = Some(state);
                            self.player = player;
                        }
                        ServerMsg::Inventory { ack, inv } => self.inv = Some((ack, *inv)),
                        ServerMsg::EntitySpawn { id, kind, .. } => {
                            self.entities.insert(id, kind);
                        }
                        ServerMsg::EntityRemove { id, collector } => {
                            self.entities.remove(&id);
                            self.collected.push((id, collector));
                        }
                        ServerMsg::Column { pos, .. } => {
                            assert!(self.columns.insert(pos), "column sent twice");
                        }
                        ServerMsg::Chunk { pos, data } => {
                            assert!(self.columns.contains(&pos.column()), "chunk before its column");
                            oc_core::codec::decode_blocks(&data, None).expect("valid chunk payload");
                            assert!(self.chunks.insert(pos), "chunk sent twice");
                        }
                        ServerMsg::BlockUpdates(u) => self.updates.extend(u),
                        ServerMsg::EditAck { seq, .. } => self.acks.push(seq),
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
            let lamp = oc_core::ItemId::for_block(LANTERN).unwrap();
            c.conn.send(ClientMsg::Inventory { seq: 1, action: InvAction::CreativePick { item: lamp }, item: None });
            let below = edit_pos - IVec3::Y;
            c.conn.send(ClientMsg::Command(format!("setblock {} {} {} stone", below.x, below.y, below.z)));
            c.conn.send(ClientMsg::PlaceBlock { seq: 1, hit: below, normal: IVec3::Y, look: 0 });
            c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&1));
            assert!(c.updates.contains(&(edit_pos, LANTERN)), "edit was not applied: {:?}", c.updates);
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

        assert_eq!(run_teleport(&mut c, "gamemode spectator").mode, GameMode::Spectator);
        // Spectators can't edit.
        let target = spawn.floor().as_ivec3() - IVec3::Y;
        c.conn.send(ClientMsg::BreakBlock { seq: 1, pos: target });
        c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&1));
        assert_eq!(run_teleport(&mut c, "spectator").mode, GameMode::Creative, "toggles back");
        // Every mode by name, including the alias.
        assert_eq!(run_teleport(&mut c, "gamemode survival").mode, GameMode::Survival);
        assert_eq!(run_teleport(&mut c, "gm creative").mode, GameMode::Creative);
        assert_eq!(run_teleport(&mut c, "gm spectator").mode, GameMode::Spectator);
        assert_eq!(run_teleport(&mut c, "gamemode creative").mode, GameMode::Creative);

        // Fill a 3x3x3 box of glass next to spawn and see every update arrive.
        let before = c.updates.len();
        let (kind, text) = run(&mut c, "fill ~2 ~ ~2 ~4 ~2 ~4 glass");
        assert_eq!(kind, ChatKind::Info, "{text}");
        // The river nearby sends changes of its own.
        c.pump_until(Duration::from_secs(5), |c| c.updates[before..].iter().filter(|(_, b)| *b == GLASS).count() == 27);
        let (kind, _) = run(&mut c, "fill 0 0 0 100 100 100 stone");
        assert_eq!(kind, ChatKind::Error);

        // A torch on a block falls when /setblock or /fill clears the block.
        run(&mut c, "fill ~6 ~5 ~6 ~6 ~5 ~6 stone");
        run(&mut c, "setblock ~6 ~6 ~6 torch");
        let before = c.updates.len();
        run(&mut c, "setblock ~6 ~5 ~6 air");
        // The cleared block, and the torch that stood on it.
        let stone = c.updates[..before].iter().rev().find(|(_, b)| *b == TORCH).expect("a torch went up").0 - IVec3::Y;
        let torch_pos = stone + IVec3::Y;
        c.pump_until(Duration::from_secs(5), |c| [stone, torch_pos].iter().all(|p| c.updates[before..].contains(&(*p, AIR))));
        run(&mut c, "fill ~6 ~5 ~6 ~6 ~5 ~6 stone");
        run(&mut c, "setblock ~6 ~6 ~6 torch");
        let before = c.updates.len();
        run(&mut c, "fill ~5 ~4 ~5 ~7 ~5 ~7 air");
        c.pump_until(Duration::from_secs(5), |c| c.updates[before..].contains(&(torch_pos, AIR)));

        let (_, text) = run(&mut c, "seed");
        assert!(text.contains("12345"));
        handle.shutdown();
    }

    #[test]
    fn survival_mining_drops_pickup_and_crafting() {
        let dir = tempfile::tempdir().unwrap();
        let handle = start(ServerConfig { game_mode: GameMode::Survival, ..config(dir.path()) }).unwrap();
        let view = ViewDistance { horizontal: 2, vertical: 1 };
        let mut c = TestClient::new(&handle, view);
        let expected = view.positions_by_distance(ChunkPos::new(0, 0, 0)).len();
        c.pump_until(Duration::from_secs(30), |c| c.welcome.is_some() && c.chunks.len() >= expected);
        assert_eq!(c.welcome.unwrap().mode, GameMode::Survival, "new players use the world's mode");
        let feet = c.welcome.unwrap().pos.floor().as_ivec3();
        let head = feet + IVec3::Y;
        let run = |c: &mut TestClient, line: &str| {
            let before = c.chat.len();
            c.conn.send(ClientMsg::Command(line.into()));
            c.pump_until(Duration::from_secs(5), |c| c.chat.len() > before);
            c.chat.last().unwrap().clone()
        };
        let glass = ItemId::by_name("glass").unwrap();

        // Breaking too soon is rejected: the block comes back.
        run(&mut c, "setblock ~ ~1 ~ glass");
        c.conn.send(ClientMsg::StartDig { pos: head });
        c.conn.send(ClientMsg::BreakBlock { seq: 1, pos: head });
        c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&1));
        c.pump_until(Duration::from_secs(5), |c| c.told(head) == Some(GLASS));

        // Mining for the full time breaks it and drops an item, which falls
        // onto the player and is collected.
        c.conn.send(ClientMsg::StartDig { pos: head });
        let need = oc_core::item::break_time(GLASS, None).unwrap();
        std::thread::sleep(Duration::from_secs_f32(need + 0.1));
        c.conn.send(ClientMsg::BreakBlock { seq: 2, pos: head });
        c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&2));
        c.pump_until(Duration::from_secs(5), |c| c.told(head) == Some(AIR));
        let me = c.player;
        c.pump_until(Duration::from_secs(5), |c| c.collected.iter().any(|(_, who)| *who == Some(me)));
        c.pump_until(Duration::from_secs(5), |c| c.inv.as_ref().is_some_and(|(_, inv)| inv.count(glass) == 1));

        // Craft planks from a log in the 2×2 grid.
        run(&mut c, "give log 2");
        let log = ItemId::by_name("log").unwrap();
        let planks = ItemId::by_name("planks").unwrap();
        c.pump_until(Duration::from_secs(5), |c| c.inv.as_ref().is_some_and(|(_, inv)| inv.count(log) == 2));
        let slot = c.inv.as_ref().unwrap().1.slots.iter().position(|s| s.is_some_and(|s| s.item == log)).unwrap();
        let actions = [
            InvAction::Open(Window::Inventory),
            InvAction::Click { slot: SlotRef::Inv(slot as u8), button: oc_core::inventory::Button::Left, shift: false },
            InvAction::Click { slot: SlotRef::Grid(3), button: oc_core::inventory::Button::Left, shift: false },
            InvAction::Click { slot: SlotRef::Output, button: oc_core::inventory::Button::Left, shift: true },
            InvAction::Close,
        ];
        for (i, a) in actions.into_iter().enumerate() {
            c.conn.send(ClientMsg::Inventory { seq: 10 + i as u32, action: a, item: None });
        }
        c.pump_until(Duration::from_secs(5), |c| c.inv.as_ref().is_some_and(|(ack, _)| *ack >= 14));
        let inv = &c.inv.as_ref().unwrap().1;
        assert_eq!((inv.count(planks), inv.count(log), inv.window), (8, 0, Window::None));

        // A crafting table can only be opened where one stands.
        c.conn.send(ClientMsg::Inventory { seq: 20, action: InvAction::Open(Window::CraftingTable(head)), item: None });
        c.pump_until(Duration::from_secs(5), |c| c.inv.as_ref().is_some_and(|(ack, _)| *ack >= 20));
        assert_eq!(c.inv.as_ref().unwrap().1.window, Window::None);

        // Throwing items spawns an entity the thrower can't immediately re-collect.
        let planks_slot = c.inv.as_ref().unwrap().1.slots.iter().position(|s| s.is_some_and(|s| s.item == planks));
        c.conn.send(ClientMsg::Inventory { seq: 21, action: InvAction::Select(planks_slot.unwrap() as u8), item: None });
        c.conn.send(ClientMsg::Inventory { seq: 22, action: InvAction::DropHeld { all: false }, item: None });
        c.pump_until(Duration::from_secs(5), |c| !c.entities.is_empty());
        c.pump_until(Duration::from_secs(5), |c| c.inv.as_ref().is_some_and(|(_, inv)| inv.count(planks) == 7));

        // Survival can't place what it doesn't hold.
        c.conn.send(ClientMsg::Inventory { seq: 22, action: InvAction::Select(8), item: None });
        let before = c.updates.len();
        c.conn.send(ClientMsg::PlaceBlock { seq: 23, hit: feet - IVec3::Y, normal: IVec3::Y, look: 0 });
        c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&23));
        // The river nearby sends changes of its own.
        let placed: Vec<_> = c.updates[before..].iter().filter(|(p, b)| *p != feet - IVec3::Y && !b.is_water()).collect();
        assert!(placed.is_empty(), "{placed:?}");

        // Torches: a wall torch needs its wall, and falls when it's broken.
        let wall = head + IVec3::X * 2;
        let spot = head + IVec3::X;
        run(&mut c, &format!("setblock {} {} {} stone", wall.x, wall.y, wall.z));
        run(&mut c, &format!("setblock {} {} {} air", spot.x, spot.y, spot.z));
        run(&mut c, "give torch 3");
        let torch = ItemId::by_name("torch").unwrap();
        c.pump_until(Duration::from_secs(5), |c| c.inv.as_ref().is_some_and(|(_, inv)| inv.count(torch) == 3));
        let slot = c.inv.as_ref().unwrap().1.slots.iter().position(|s| s.is_some_and(|s| s.item == torch)).unwrap();
        c.conn.send(ClientMsg::Inventory { seq: 30, action: InvAction::Select(slot as u8), item: None });
        // Hanging from the underside of something: rejected.
        c.conn.send(ClientMsg::PlaceBlock { seq: 31, hit: wall, normal: IVec3::NEG_Y, look: 0 });
        c.pump_until(Duration::from_secs(5), |c| c.acks.contains(&31));
        // On the wall: accepted, and it lights up.
        c.conn.send(ClientMsg::PlaceBlock { seq: 32, hit: wall, normal: IVec3::NEG_X, look: 0 });
        c.pump_until(Duration::from_secs(5), |c| c.told(spot) == Some(WALL_TORCH_PX));
        assert!(!c.updates.iter().any(|(_, b)| *b == TORCH));
        c.pump_until(Duration::from_secs(5), |c| c.inv.as_ref().is_some_and(|(_, inv)| inv.count(torch) == 2));
        run(&mut c, "gamemode creative");
        c.conn.send(ClientMsg::BreakBlock { seq: 33, pos: wall });
        c.pump_until(Duration::from_secs(5), |c| c.updates.contains(&(wall, AIR)) && c.told(spot) == Some(AIR));
        run(&mut c, "gamemode survival");
        handle.shutdown();

        // The inventory and the thrown item survive a restart.
        let handle = start(config(dir.path())).unwrap();
        let mut c = TestClient::new(&handle, view);
        c.pump_until(Duration::from_secs(30), |c| c.inv.is_some() && c.welcome.is_some() && !c.entities.is_empty());
        assert_eq!(c.welcome.unwrap().mode, GameMode::Survival);
        assert_eq!(c.inv.as_ref().unwrap().1.count(planks), 7);
        handle.shutdown();
    }
}
