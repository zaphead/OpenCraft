//! Client game state: the replicated world, chunk pipeline, player
//! prediction/reconciliation, predicted block edits and HUD.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use glam::{DVec3, IVec3, Vec3};
use oc_core::blocks::*;
use oc_core::light::{Channel, LightChanges};
use oc_core::physics::{self, InputCmd, PlayerState, buttons};
use oc_core::raycast::{RayHit, raycast};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, ChunkPos, ColumnPos, FACE_DIRS, ViewDistance, codec, light, split_block};
use oc_protocol::commands::SuggestContext;
use oc_protocol::{ClientEndpoint, ClientMsg, Connection, PROTOCOL_VERSION, ServerMsg, WorldTime};
use oc_server::ServerStats;
use rustc_hash::{FxHashMap, FxHashSet};
use winit::keyboard::KeyCode;

use crate::console::{Console, ConsoleLayout, Submit};
use crate::gui::{self, Clipboard};
use crate::input::Input;
use crate::settings::{Action, Settings};
use crate::mesher::{MeshInput, neighbor_slot};
use crate::render::ui::UiBatch;
use crate::mesher::MeshData;
use crate::render::{Camera, FrameInput, RenderStats, Renderer, SkyParams};

/// Where finished chunk meshes go (the GPU renderer, or nothing in tests).
pub trait MeshSink {
    fn upload_mesh(&mut self, pos: ChunkPos, mesh: &MeshData);
    fn remove_mesh(&mut self, pos: ChunkPos);
}

impl MeshSink for Renderer {
    fn upload_mesh(&mut self, pos: ChunkPos, mesh: &MeshData) {
        Renderer::upload_mesh(self, pos, mesh);
    }
    fn remove_mesh(&mut self, pos: ChunkPos) {
        Renderer::remove_mesh(self, pos);
    }
}

/// Static GPU facts shown in the debug overlay.
pub struct GpuInfo {
    pub present_mode: String,
    pub adapter: String,
}
use crate::workers::{WorkResult, Workers};

const REACH: f64 = 5.0;
const EDIT_REPEAT: Duration = Duration::from_millis(220);
/// Main-thread time per frame for integrating newly lit chunks.
const INTEGRATE_BUDGET: Duration = Duration::from_millis(4);
/// Main-thread time per frame for network messages.
const MESSAGE_BUDGET: Duration = Duration::from_millis(3);
const MAX_PREDICTION_HISTORY: usize = 240;

/// Radians of turn per pixel of mouse motion at 100% sensitivity.
const BASE_SENSITIVITY: f32 = 0.0025;
const TOAST_TIME: Duration = Duration::from_millis(2200);

struct PendingChunk {
    id: u64,
    queued: Vec<(IVec3, BlockId)>,
}

struct Prepared {
    id: u64,
    pos: ChunkPos,
    blocks: Arc<oc_core::BlockStorage>,
    light: Arc<oc_core::LightStorage>,
    heights_version: u64,
}

#[derive(Default)]
struct FrameTimes {
    samples: VecDeque<(Instant, f32)>,
}

impl FrameTimes {
    fn push(&mut self, ms: f32) {
        let now = Instant::now();
        self.samples.push_back((now, ms));
        while self.samples.front().is_some_and(|(t, _)| now - *t > Duration::from_secs(1)) {
            self.samples.pop_front();
        }
    }
    fn summary(&self) -> (f32, f32, f32) {
        let n = self.samples.len().max(1) as f32;
        let avg = self.samples.iter().map(|s| s.1).sum::<f32>() / n;
        let max = self.samples.iter().map(|s| s.1).fold(0.0, f32::max);
        (self.samples.len() as f32, avg, max)
    }
}

pub struct Game {
    conn: ClientEndpoint,
    server_stats: Arc<ServerStats>,
    settings: Settings,
    /// View distance as confirmed by the server.
    view: ViewDistance,
    pub disconnected: Option<String>,

    world: VoxelWorld,
    pending: FxHashMap<ChunkPos, PendingChunk>,
    column_refs: FxHashMap<ColumnPos, u32>,
    prepared: VecDeque<Prepared>,
    next_job: u64,
    workers: Workers,

    dirty: FxHashSet<ChunkPos>,
    urgent: FxHashSet<ChunkPos>,
    meshing: FxHashSet<ChunkPos>,
    mesh_micros: f32,

    joined: bool,
    state: PlayerState,
    prev_state: PlayerState,
    yaw: f32,
    pitch: f32,
    history: VecDeque<(InputCmd, PlayerState)>,
    next_seq: u32,
    accumulator: f64,
    pending_fly_toggle: bool,
    corrections: u32,
    spectator_level: u8,
    ever_ready: bool,

    edit_seq: u32,
    pending_edits: VecDeque<(u32, IVec3)>,
    server_blocks: FxHashMap<IVec3, BlockId>,
    hotbar: [BlockId; 9],
    selected: usize,
    target: Option<RayHit>,
    last_break: Option<Instant>,
    last_place: Option<Instant>,

    time: WorldTime,
    time_at: Instant,
    started: Instant,

    pub console: Console,
    players: Vec<String>,
    toasts: VecDeque<(String, Instant)>,
    pub show_debug: bool,
    hud_hidden: bool,
    show_players: bool,
    frame_times: FrameTimes,
    last_render: RenderStats,
    screenshot_requested: bool,
    icons: Vec<u16>,
}

impl Game {
    /// `icons` maps block ids to the texture layer shown in the hotbar.
    pub fn new(conn: ClientEndpoint, server_stats: Arc<ServerStats>, settings: &Settings, workers: Workers, icons: Vec<u16>) -> Self {
        let view = view_of(settings);
        conn.send(ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: settings.player_name.clone(), view });
        Self {
            conn,
            server_stats,
            settings: settings.clone(),
            view,
            disconnected: None,
            world: VoxelWorld::new(),
            pending: FxHashMap::default(),
            column_refs: FxHashMap::default(),
            prepared: VecDeque::new(),
            next_job: 1,
            workers,
            dirty: FxHashSet::default(),
            urgent: FxHashSet::default(),
            meshing: FxHashSet::default(),
            mesh_micros: 0.0,
            joined: false,
            state: PlayerState::default(),
            prev_state: PlayerState::default(),
            yaw: 0.0,
            pitch: 0.0,
            history: VecDeque::new(),
            next_seq: 1,
            accumulator: 0.0,
            pending_fly_toggle: false,
            corrections: 0,
            spectator_level: physics::SPECTATOR_DEFAULT_LEVEL,
            ever_ready: false,
            edit_seq: 0,
            pending_edits: VecDeque::new(),
            server_blocks: FxHashMap::default(),
            hotbar: [STONE, DIRT, GRASS, COBBLESTONE, PLANKS, LOG, GLASS, BRICKS, LAMP],
            selected: 0,
            target: None,
            last_break: None,
            last_place: None,
            time: WorldTime { ticks: 0, day_length: 24_000, tick_rate: 20 },
            time_at: Instant::now(),
            started: Instant::now(),
            console: Console::default(),
            players: Vec::new(),
            toasts: VecDeque::new(),
            show_debug: false,
            hud_hidden: false,
            show_players: false,
            frame_times: FrameTimes::default(),
            last_render: RenderStats::default(),
            screenshot_requested: false,
            icons,
        }
    }

    pub fn disconnect(&mut self) {
        self.conn.send(ClientMsg::Disconnect);
    }

    /// Takes new settings; view distance changes go to the server.
    pub fn apply_settings(&mut self, settings: &Settings) {
        let view = view_of(settings);
        if view != view_of(&self.settings) {
            self.conn.send(ClientMsg::SetViewDistance(view));
            self.view = view;
        }
        self.settings = settings.clone();
    }

    pub fn look(&mut self, dx: f64, dy: f64) {
        let s = BASE_SENSITIVITY * self.settings.mouse_sensitivity;
        let dy = if self.settings.invert_y { -dy } else { dy };
        self.yaw = (self.yaw - dx as f32 * s).rem_euclid(std::f32::consts::TAU);
        let limit = std::f32::consts::FRAC_PI_2 - 0.001;
        self.pitch = (self.pitch - dy as f32 * s).clamp(-limit, limit);
    }

    /// The console wants a visible mouse cursor.
    pub fn wants_cursor(&self) -> bool {
        self.console.open
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push_back((text.into(), Instant::now()));
        while self.toasts.len() > 3 {
            self.toasts.pop_front();
        }
    }

    fn suggest_context(&self) -> SuggestContext {
        SuggestContext { players: self.players.clone(), target: self.target.map(|t| t.block) }
    }

    /// Sends a command (without the leading '/') to the server.
    pub fn run_command(&mut self, line: &str) {
        self.send_command(line);
    }

    fn send_command(&mut self, line: &str) {
        self.conn.send(ClientMsg::Command(line.to_string()));
    }

    fn player_chunk(&self) -> ChunkPos {
        ChunkPos::from_block(self.state.pos.floor().as_ivec3())
    }

    /// True once the area around the player is loaded and simulation can run.
    fn terrain_ready(&self) -> bool {
        if !self.joined {
            return false;
        }
        let p = self.state.pos.floor().as_ivec3();
        [p + IVec3::new(0, -1, 0), p, p + IVec3::new(0, 2, 0)]
            .iter()
            .all(|q| self.world.has_chunk(ChunkPos::from_block(*q)))
    }

    /// Everything in view is loaded, lit and meshed.
    pub fn is_idle(&self) -> bool {
        self.terrain_ready()
            && self.pending.is_empty()
            && self.prepared.is_empty()
            && self.dirty.is_empty()
            && self.meshing.is_empty()
            && self.world.chunks.len() >= self.view.positions_by_distance(ChunkPos::default()).len() * 9 / 10
    }

    // ------------------------------------------------------------------------
    // Frame update
    // ------------------------------------------------------------------------

    /// Advances one frame. `controls` is false while a menu or the console
    /// has the keyboard; `ui` is the GUI scale and framebuffer size.
    pub fn update(
        &mut self,
        dt: f32,
        input: &Input,
        controls: bool,
        clipboard: &mut Clipboard,
        ui: (f32, f32, f32),
        renderer: &mut impl MeshSink,
    ) {
        self.frame_times.push(dt * 1000.0);
        let mut changes = LightChanges::default();

        self.handle_messages(&mut changes, renderer);
        self.drain_workers(renderer);
        self.integrate_prepared(&mut changes);
        if self.terrain_ready() {
            self.ever_ready = true;
        }

        let console_was_open = self.console.open;
        if console_was_open {
            let layout = ConsoleLayout::new(ui.0, ui.1, ui.2);
            let ctx = self.suggest_context();
            match self.console.update(input, clipboard, &ctx, &layout) {
                Some(Submit::Chat(text)) => {
                    self.conn.send(ClientMsg::Chat(text));
                }
                Some(Submit::Command(line)) => self.send_command(&line),
                None => {}
            }
        }
        let controls = controls && !console_was_open;
        self.show_players = controls && input.action_held(&self.settings, Action::PlayerList);
        if controls {
            self.handle_actions(input);
        }

        self.simulate(dt as f64, input, controls);
        self.update_target();
        if controls && !self.state.spectator {
            self.handle_edits(input, &mut changes);
        }

        for c in changes.chunks {
            if self.world.has_chunk(c) {
                self.dirty.insert(c);
            }
        }
        self.schedule_meshes(renderer);
        let now = Instant::now();
        while self.toasts.front().is_some_and(|(_, t)| now - *t > TOAST_TIME) {
            self.toasts.pop_front();
        }
    }

    /// Bound one-shot actions and the hotbar.
    fn handle_actions(&mut self, input: &Input) {
        let st = &self.settings;
        if input.action_pressed(st, Action::Chat) {
            let ctx = self.suggest_context();
            self.console.open("", &ctx);
            return;
        }
        if input.action_pressed(st, Action::Command) {
            let ctx = self.suggest_context();
            self.console.open("/", &ctx);
            return;
        }
        if input.action_pressed(st, Action::ToggleDebug) {
            self.show_debug = !self.show_debug;
        }
        if input.action_pressed(st, Action::ToggleHud) {
            self.hud_hidden = !self.hud_hidden;
        }
        if input.action_pressed(st, Action::Screenshot) {
            self.screenshot_requested = true;
        }
        let toggle_fly = input.action_double_tapped(st, Action::Jump) || input.action_pressed(st, Action::ToggleFly);
        if input.action_pressed(st, Action::ToggleSpectator) {
            self.send_command("spectator");
        }
        if !self.state.spectator && toggle_fly {
            self.pending_fly_toggle = true;
        }
        if self.state.spectator {
            // The wheel sets spectator speed instead of the hotbar slot.
            if input.scroll != 0.0 {
                let max = physics::SPECTATOR_SPEEDS.len() as i32 - 1;
                let step = if input.scroll > 0.0 { 1 } else { -1 };
                let level = (self.spectator_level as i32 + step).clamp(0, max) as u8;
                if level != self.spectator_level {
                    self.spectator_level = level;
                    let mult = physics::SPECTATOR_SPEEDS[level as usize];
                    self.toast(format!("Spectator speed {mult}x"));
                }
            }
        } else {
            self.handle_hotbar(input);
        }
    }

    pub fn frame<'a>(&self, ui: &'a UiBatch) -> FrameInput<'a> {
        let alpha = (self.accumulator / physics::DT).clamp(0.0, 1.0);
        let pos = self.prev_state.pos.lerp(self.state.pos, alpha);
        let eye = pos + DVec3::Y * self.state.eye_height();
        let underwater = self.world.block(eye.floor().as_ivec3()) == Some(WATER);
        let day = self.time.day_fraction(self.time_at.elapsed().as_secs_f64()) as f32;
        FrameInput {
            camera: Camera { pos: eye, yaw: self.yaw, pitch: self.pitch, fov_y: self.settings.fov.to_radians() },
            sky: sky_params(day, self.view, underwater, self.started.elapsed().as_secs_f32(), self.settings.brightness),
            selection: if self.state.spectator || self.hud_hidden { None } else { self.target.map(|t| t.block) },
            ui,
        }
    }

    pub fn set_render_stats(&mut self, s: RenderStats) {
        self.last_render = s;
    }

    pub fn take_screenshot_request(&mut self) -> bool {
        std::mem::take(&mut self.screenshot_requested)
    }

    // ------------------------------------------------------------------------
    // Networking
    // ------------------------------------------------------------------------

    fn handle_messages(&mut self, changes: &mut LightChanges, renderer: &mut impl MeshSink) {
        let start = Instant::now();
        loop {
            if start.elapsed() > MESSAGE_BUDGET {
                break;
            }
            let msg = match self.conn.try_recv() {
                Ok(Some(m)) => m,
                Ok(None) => break,
                Err(_) => {
                    self.disconnected.get_or_insert_with(|| "connection to server lost".into());
                    break;
                }
            };
            match msg {
                ServerMsg::Welcome { state, yaw, pitch, view, time, .. } => {
                    self.joined = true;
                    self.state = state;
                    self.prev_state = state;
                    self.yaw = yaw;
                    self.pitch = pitch;
                    self.view = view;
                    self.set_time(time);
                }
                ServerMsg::Column { pos, heights } => match codec::decode_heights(&heights) {
                    Ok(h) => self.world.set_column(pos, h, changes),
                    Err(e) => tracing::error!(?pos, "bad column payload: {e}"),
                },
                ServerMsg::Chunk { pos, data } => self.receive_chunk(pos, data),
                ServerMsg::UnloadChunk { pos } => self.unload_chunk(pos, renderer),
                ServerMsg::BlockUpdates(updates) => {
                    for (p, b) in updates {
                        self.server_block(p, b, changes);
                    }
                }
                ServerMsg::HeightUpdates { pos, cells } => {
                    for (cell, top) in cells {
                        let (x, z) = ((cell as i32) & 31, (cell as i32) >> 5);
                        self.world.set_column_top(pos.0.x * 32 + x, pos.0.y * 32 + z, top, changes);
                    }
                }
                ServerMsg::EditAck { seq } => self.edit_ack(seq, changes),
                ServerMsg::PlayerState { ack, state, teleport } => self.reconcile(ack, state, teleport),
                ServerMsg::Time(t) => self.set_time(t),
                ServerMsg::Chat { kind, text } => self.console.push(kind, text),
                ServerMsg::PlayerList(names) => self.players = names,
                ServerMsg::Disconnect { reason } => {
                    self.disconnected = Some(reason);
                }
            }
        }
    }

    fn set_time(&mut self, t: WorldTime) {
        self.time = t;
        self.time_at = Instant::now();
    }

    fn receive_chunk(&mut self, pos: ChunkPos, data: Arc<[u8]>) {
        let col = pos.column();
        let Some(column) = self.world.columns.get(&col) else {
            tracing::error!(?pos, "chunk arrived before its column");
            return;
        };
        let known = self.pending.contains_key(&pos) || self.world.has_chunk(pos);
        if !known {
            *self.column_refs.entry(col).or_default() += 1;
        }
        let id = self.next_job;
        self.next_job += 1;
        let queued = self.pending.remove(&pos).map(|p| p.queued).unwrap_or_default();
        self.pending.insert(pos, PendingChunk { id, queued });
        self.workers.prepare(id, pos, data, column.heights.clone(), column.version);
    }

    fn unload_chunk(&mut self, pos: ChunkPos, renderer: &mut impl MeshSink) {
        let was_pending = self.pending.remove(&pos).is_some();
        let was_loaded = self.world.remove_chunk(pos);
        if !(was_pending || was_loaded) {
            return;
        }
        renderer.remove_mesh(pos);
        self.dirty.remove(&pos);
        self.urgent.remove(&pos);
        let col = pos.column();
        if let Some(n) = self.column_refs.get_mut(&col) {
            *n -= 1;
            if *n == 0 {
                self.column_refs.remove(&col);
                self.world.remove_column(col);
            }
        }
        // Neighbours lose a face neighbour; their border faces must be rebuilt.
        for d in FACE_DIRS {
            let n = pos.offset(d);
            if self.world.has_chunk(n) {
                self.dirty.insert(n);
            }
        }
    }

    fn drain_workers(&mut self, renderer: &mut impl MeshSink) {
        while let Some(r) = self.workers.try_recv() {
            match r {
                WorkResult::Prepared { id, pos, blocks, light, heights_version } => {
                    if self.pending.get(&pos).is_some_and(|p| p.id == id) {
                        self.prepared.push_back(Prepared { id, pos, blocks, light, heights_version });
                    }
                }
                WorkResult::PrepareFailed { id, pos, error } => {
                    if self.pending.get(&pos).is_some_and(|p| p.id == id) {
                        tracing::error!(?pos, "dropping undecodable chunk: {error}");
                        self.pending.remove(&pos);
                    }
                }
                WorkResult::Meshed { pos, mesh, micros } => {
                    self.meshing.remove(&pos);
                    self.mesh_micros = self.mesh_micros * 0.95 + micros as f32 * 0.05;
                    if self.world.has_chunk(pos) {
                        renderer.upload_mesh(pos, &mesh);
                    }
                }
            }
        }
    }

    fn integrate_prepared(&mut self, changes: &mut LightChanges) {
        let start = Instant::now();
        while let Some(p) = self.prepared.pop_front() {
            let Some(pending) = self.pending.get(&p.pos) else { continue };
            if pending.id != p.id {
                continue;
            }
            let pending = self.pending.remove(&p.pos).unwrap();
            let column = &self.world.columns[&p.pos.column()];
            let light = if column.version != p.heights_version {
                // Heightmap changed while the job ran; relight with current data.
                Arc::new(light::compute_internal(p.pos, &p.blocks, &column.heights))
            } else {
                p.light
            };
            self.world.insert_chunk(p.pos, p.blocks, light, changes);
            for (b, id) in pending.queued {
                self.world.set_block(b, id, changes);
            }
            if start.elapsed() > INTEGRATE_BUDGET {
                break;
            }
        }
    }

    // ------------------------------------------------------------------------
    // Player
    // ------------------------------------------------------------------------

    fn sample_input(&mut self, input: &Input, controls: bool) -> InputCmd {
        let mut cmd = InputCmd {
            seq: self.next_seq,
            yaw: self.yaw,
            pitch: self.pitch,
            speed_level: self.spectator_level,
            ..Default::default()
        };
        self.next_seq = self.next_seq.wrapping_add(1);
        if controls {
            let st = &self.settings;
            let held = |a: Action| input.action_held(st, a);
            cmd.forward = held(Action::Forward) as i8 - held(Action::Back) as i8;
            cmd.strafe = held(Action::Right) as i8 - held(Action::Left) as i8;
            let mut b = 0;
            if held(Action::Jump) {
                b |= buttons::JUMP;
            }
            if held(Action::Sneak) {
                b |= buttons::SNEAK;
            }
            if held(Action::Sprint) {
                b |= buttons::SPRINT;
            }
            cmd.buttons = b;
        }
        if std::mem::take(&mut self.pending_fly_toggle) {
            cmd.buttons |= buttons::TOGGLE_FLY;
        }
        cmd
    }

    fn simulate(&mut self, dt: f64, input: &Input, controls: bool) {
        if !self.terrain_ready() {
            self.accumulator = 0.0;
            self.prev_state = self.state;
            return;
        }
        self.accumulator += dt.min(0.25);
        while self.accumulator >= physics::DT {
            self.accumulator -= physics::DT;
            let cmd = self.sample_input(input, controls);
            self.prev_state = self.state;
            physics::step(&mut self.state, &cmd, &self.world);
            self.history.push_back((cmd, self.state));
            if self.history.len() > MAX_PREDICTION_HISTORY {
                self.history.pop_front();
            }
            self.conn.send(ClientMsg::Input(cmd));
        }
    }

    /// Server-authoritative correction: rewind to the server's state for the
    /// acknowledged input and replay everything sent since.
    fn reconcile(&mut self, ack: u32, server: PlayerState, teleport: bool) {
        if teleport {
            if server.spectator != self.state.spectator && self.joined {
                self.toast(if server.spectator { "Spectator mode" } else { "Creative mode" });
            }
            self.state = server;
            self.prev_state = server;
            self.history.clear();
            return;
        }
        while self.history.front().is_some_and(|(c, _)| c.seq < ack) {
            self.history.pop_front();
        }
        let Some((cmd, predicted)) = self.history.front().copied() else { return };
        if cmd.seq != ack {
            return;
        }
        self.history.pop_front();
        if predicted.approx_eq(&server) {
            return;
        }
        self.corrections += 1;
        let mut s = server;
        for (c, after) in self.history.iter_mut() {
            physics::step(&mut s, c, &self.world);
            *after = s;
        }
        // Keep interpolation smooth: shift the previous state by the same correction.
        let delta = s.pos - self.state.pos;
        self.prev_state.pos += delta;
        self.state = s;
    }

    // ------------------------------------------------------------------------
    // Block edits
    // ------------------------------------------------------------------------

    fn update_target(&mut self) {
        if !self.terrain_ready() || self.state.spectator {
            self.target = None;
            return;
        }
        let eye = self.state.eye();
        let dir = Camera { pos: eye, yaw: self.yaw, pitch: self.pitch, fov_y: 1.0 }.forward().as_dvec3();
        self.target = raycast(&self.world, eye, dir, REACH, |b| b.def().selectable);
    }

    fn handle_hotbar(&mut self, input: &Input) {
        let keys = [
            KeyCode::Digit1,
            KeyCode::Digit2,
            KeyCode::Digit3,
            KeyCode::Digit4,
            KeyCode::Digit5,
            KeyCode::Digit6,
            KeyCode::Digit7,
            KeyCode::Digit8,
            KeyCode::Digit9,
        ];
        for (i, k) in keys.iter().enumerate() {
            if input.pressed(*k) {
                self.selected = i;
            }
        }
        if input.scroll != 0.0 {
            let n = self.hotbar.len() as i32;
            let step = if input.scroll > 0.0 { -1 } else { 1 };
            self.selected = (self.selected as i32 + step).rem_euclid(n) as usize;
        }
    }

    fn handle_edits(&mut self, input: &Input, changes: &mut LightChanges) {
        let now = Instant::now();
        let ready = |last: Option<Instant>, pressed: bool, held: bool| {
            pressed || (held && last.is_some_and(|t| now - t >= EDIT_REPEAT))
        };
        let Some(hit) = self.target else { return };

        let st = &self.settings;
        let (attack, attack_held) = (input.action_pressed(st, Action::Attack), input.action_held(st, Action::Attack));
        let (use_, use_held) = (input.action_pressed(st, Action::Use), input.action_held(st, Action::Use));
        let pick = input.action_pressed(st, Action::PickBlock);
        if ready(self.last_break, attack, attack_held) {
            self.last_break = Some(now);
            self.edit_seq += 1;
            let seq = self.edit_seq;
            self.predict_edit(seq, hit.block, AIR, changes);
            self.conn.send(ClientMsg::BreakBlock { seq, pos: hit.block });
        } else if ready(self.last_place, use_, use_held) {
            self.last_place = Some(now);
            let pos = hit.block + hit.normal;
            let block = self.hotbar[self.selected];
            let replaceable = self.world.block(pos).is_some_and(|b| b.def().replaceable);
            let blocked = block.def().solid && physics::block_intersects_player(&self.state, pos);
            if hit.normal != IVec3::ZERO && replaceable && !blocked {
                self.edit_seq += 1;
                let seq = self.edit_seq;
                self.predict_edit(seq, pos, block, changes);
                self.conn.send(ClientMsg::PlaceBlock { seq, pos, block });
            }
        } else if pick {
            if let Some(i) = self.hotbar.iter().position(|&b| b == hit.id) {
                self.selected = i;
            } else {
                self.hotbar[self.selected] = hit.id;
            }
        }
    }

    fn predict_edit(&mut self, seq: u32, pos: IVec3, block: BlockId, changes: &mut LightChanges) {
        self.world.set_block(pos, block, changes);
        self.pending_edits.push_back((seq, pos));
        self.mark_urgent(pos);
    }

    fn mark_urgent(&mut self, pos: IVec3) {
        let (c, _) = split_block(pos);
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    self.urgent.insert(c.offset(IVec3::new(dx, dy, dz)));
                }
            }
        }
    }

    /// An authoritative block value. Positions with unacknowledged local
    /// edits keep the prediction until the ack arrives.
    fn server_block(&mut self, pos: IVec3, block: BlockId, changes: &mut LightChanges) {
        let (c, _) = split_block(pos);
        if let Some(p) = self.pending.get_mut(&c) {
            p.queued.push((pos, block));
            return;
        }
        if self.pending_edits.iter().any(|(_, p)| *p == pos) {
            self.server_blocks.insert(pos, block);
        } else if self.world.set_block(pos, block, changes).is_some() {
            self.mark_urgent(pos);
        }
    }

    fn edit_ack(&mut self, seq: u32, changes: &mut LightChanges) {
        let mut settled = Vec::new();
        while self.pending_edits.front().is_some_and(|(s, _)| *s <= seq) {
            settled.push(self.pending_edits.pop_front().unwrap().1);
        }
        for pos in settled {
            if self.pending_edits.iter().any(|(_, p)| *p == pos) {
                continue;
            }
            if let Some(b) = self.server_blocks.remove(&pos)
                && self.world.block(pos) != Some(b) {
                    self.world.set_block(pos, b, changes);
                    self.mark_urgent(pos);
                }
        }
    }

    // ------------------------------------------------------------------------
    // Meshing
    // ------------------------------------------------------------------------

    fn meshable(&self, pos: ChunkPos, center: ChunkPos) -> bool {
        FACE_DIRS.iter().all(|d| {
            let n = pos.offset(*d);
            self.world.has_chunk(n) || (!self.pending.contains_key(&n) && !self.view.contains(center, n))
        })
    }

    fn schedule_meshes(&mut self, renderer: &mut impl MeshSink) {
        let max_in_flight = self.workers.threads() * 3;
        if self.meshing.len() >= max_in_flight {
            return;
        }
        let center = self.player_chunk();
        let mut candidates: Vec<(bool, i32, ChunkPos)> = Vec::new();
        let mut empty = Vec::new();
        for &pos in &self.dirty {
            if self.meshing.contains(&pos) {
                continue;
            }
            let Some(chunk) = self.world.chunks.get(&pos) else { continue };
            if chunk.blocks.uniform() == Some(AIR) {
                empty.push(pos);
                continue;
            }
            let urgent = self.urgent.contains(&pos);
            if !urgent && !self.meshable(pos, center) {
                continue;
            }
            candidates.push((!urgent, pos.dist2(center), pos));
        }
        for pos in empty {
            self.dirty.remove(&pos);
            renderer.remove_mesh(pos);
        }
        candidates.sort_unstable_by_key(|c| (c.0, c.1));
        for (_, _, pos) in candidates.into_iter().take(max_in_flight - self.meshing.len()) {
            let mut blocks: [Option<Arc<oc_core::BlockStorage>>; 27] = Default::default();
            let mut light: [Option<Arc<oc_core::LightStorage>>; 27] = Default::default();
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if let Some(c) = self.world.chunks.get(&pos.offset(IVec3::new(dx, dy, dz))) {
                            let s = neighbor_slot(dx, dy, dz);
                            blocks[s] = Some(Arc::clone(&c.blocks));
                            light[s] = Some(Arc::clone(&c.light));
                        }
                    }
                }
            }
            self.workers.mesh(MeshInput { pos, blocks, light });
            self.dirty.remove(&pos);
            self.urgent.remove(&pos);
            self.meshing.insert(pos);
        }
        // Urgent entries for chunks that don't exist can be dropped.
        self.urgent.retain(|p| self.dirty.contains(p));
    }

    // ------------------------------------------------------------------------
    // HUD
    // ------------------------------------------------------------------------

    /// Loading progress for the join screen: (received, expected).
    pub fn loading_progress(&self) -> (usize, usize) {
        let expected = self.view.positions_by_distance(ChunkPos::default()).len();
        (self.world.chunks.len().min(expected), expected)
    }

    /// The HUD for a `w`×`h` framebuffer at GUI scale `s`.
    pub fn build_hud(&self, ui: &mut UiBatch, s: f32, w: f32, h: f32, gpu: &GpuInfo, cursor: (f32, f32)) {
        if !self.ever_ready {
            self.draw_loading(ui, s, w, h);
            return;
        }
        let layout = ConsoleLayout::new(s, w, h);
        if self.hud_hidden {
            self.console.draw(ui, &layout, cursor);
            return;
        }

        if !self.state.spectator && !self.console.open {
            // Crosshair.
            let (cx, cy) = ((w / 2.0).round(), (h / 2.0).round());
            let len = 5.0 * s;
            let t = s.max(2.0);
            ui.rect(cx - len - 1.0, cy - t / 2.0 - 1.0, 2.0 * len + 2.0, t + 2.0, [0, 0, 0, 90]);
            ui.rect(cx - t / 2.0 - 1.0, cy - len - 1.0, t + 2.0, 2.0 * len + 2.0, [0, 0, 0, 90]);
            ui.rect(cx - len, cy - t / 2.0, 2.0 * len, t, [240, 240, 240, 230]);
            ui.rect(cx - t / 2.0, cy - len, t, 2.0 * len, [240, 240, 240, 230]);

            // Hotbar.
            let slot = 20.0 * s;
            let pad = 2.0 * s;
            let total = slot * self.hotbar.len() as f32;
            let x0 = ((w - total) / 2.0).round();
            let y0 = h - slot - 4.0 * s;
            ui.rect(x0 - pad, y0 - pad, total + 2.0 * pad, slot + 2.0 * pad, [0, 0, 0, 130]);
            for (i, b) in self.hotbar.iter().enumerate() {
                let x = x0 + i as f32 * slot;
                ui.outline(x, y0, slot, slot, s.max(1.0), [255, 255, 255, 24]);
                let layer = self.icons.get(b.0 as usize).copied().unwrap_or(0);
                ui.icon(x + 3.0 * s, y0 + 3.0 * s, slot - 6.0 * s, layer, [255, 255, 255, 255]);
                ui.label(x + 2.0 * s, y0 + s, s * 0.75, [255, 255, 255, 140], &(i + 1).to_string());
                if i == self.selected {
                    ui.outline(x - s, y0 - s, slot + 2.0 * s, slot + 2.0 * s, s.max(2.0), [255, 255, 255, 255]);
                }
            }
            let name = self.hotbar[self.selected].def().name;
            let nw = UiBatch::text_width(name, s);
            ui.label((w - nw) / 2.0, y0 - 12.0 * s, s, [255, 255, 255, 230], name);
        } else if self.state.spectator && !self.console.open {
            let mult = physics::SPECTATOR_SPEEDS[self.spectator_level as usize];
            let text = format!("SPECTATOR  -  speed {mult}x (scroll)");
            let tw = UiBatch::text_width(&text, s);
            ui.label((w - tw) / 2.0, h - 16.0 * s, s, [200, 220, 255, 220], &text);
        }

        if !self.terrain_ready() {
            let text = "Loading terrain...";
            let tw = UiBatch::text_width(text, s);
            ui.label((w - tw) / 2.0, h / 2.0 + 16.0 * s, s, gui::MUTED, text);
        }

        if self.show_debug {
            let lines = self.debug_lines(gpu);
            ui.panel(4.0 * s, 4.0 * s, s, &lines);
        } else if self.settings.show_fps {
            let (frames, avg, _) = self.frame_times.summary();
            let text = format!("{frames:.0} fps  {avg:.1} ms");
            ui.panel(4.0 * s, 4.0 * s, s, &[text]);
        }

        // Toasts, newest lowest.
        for (i, (text, at)) in self.toasts.iter().rev().enumerate() {
            let age = at.elapsed().as_secs_f32();
            let alpha = (1.0 - ((age - TOAST_TIME.as_secs_f32() + 0.4) / 0.4).max(0.0)).clamp(0.0, 1.0);
            let a = (alpha * 255.0) as u8;
            let tw = UiBatch::text_width(text, s);
            let y = h * 0.22 + i as f32 * 14.0 * s;
            ui.rect((w - tw) / 2.0 - 4.0 * s, y - 2.0 * s, tw + 8.0 * s, 12.0 * s, [0, 0, 0, a / 2]);
            ui.label((w - tw) / 2.0, y, s, [255, 255, 255, a], text);
        }

        if self.show_players {
            let names: Vec<String> = if self.players.is_empty() { vec![self.settings.player_name.clone()] } else { self.players.clone() };
            let title = format!("Players online: {}", names.len());
            let width = names.iter().chain(std::iter::once(&title)).map(|n| UiBatch::text_width(n, s)).fold(0.0, f32::max) + 16.0 * s;
            let x = (w - width) / 2.0;
            let y = 12.0 * s;
            ui.rect(x, y, width, (names.len() as f32 + 1.5) * 11.0 * s, [0, 0, 0, 150]);
            ui.label(x + 8.0 * s, y + 3.0 * s, s, gui::ACCENT, &title);
            for (i, n) in names.iter().enumerate() {
                ui.label(x + 8.0 * s, y + (i as f32 + 1.3) * 11.0 * s, s, gui::TEXT, n);
            }
        }

        self.console.draw(ui, &layout, cursor);
    }

    fn draw_loading(&self, ui: &mut UiBatch, s: f32, w: f32, h: f32) {
        ui.gradient(0.0, 0.0, w, h, [16, 22, 36, 255], [6, 8, 12, 255]);
        let msg = if self.joined { "Loading terrain" } else { "Joining world" };
        let tw = UiBatch::text_width(msg, s * 2.0);
        ui.label((w - tw) / 2.0, h / 2.0 - 20.0 * s, s * 2.0, [236, 238, 242, 255], msg);
        let (got, expected) = self.loading_progress();
        let t = if self.joined { got as f32 / expected.max(1) as f32 } else { 0.0 };
        let bw = 160.0 * s;
        let (bx, by) = ((w - bw) / 2.0, h / 2.0 + 4.0 * s);
        ui.rect(bx, by, bw, 4.0 * s, [40, 44, 54, 255]);
        ui.rect(bx, by, bw * t.clamp(0.0, 1.0), 4.0 * s, gui::ACCENT);
        let sub = format!("{got} / {expected} chunks");
        let sw = UiBatch::text_width(&sub, s);
        ui.label((w - sw) / 2.0, by + 10.0 * s, s, gui::MUTED, &sub);
    }

    fn debug_lines(&self, gpu: &GpuInfo) -> Vec<String> {
        let (frames, avg, max) = self.frame_times.summary();
        let p = self.state.pos;
        let b = p.floor().as_ivec3();
        let c = self.player_chunk();
        let facing = {
            let d = Camera { pos: DVec3::ZERO, yaw: self.yaw, pitch: 0.0, fov_y: 1.0 }.forward();
            if d.x.abs() > d.z.abs() {
                if d.x > 0.0 { "east (+X)" } else { "west (-X)" }
            } else if d.z > 0.0 {
                "south (+Z)"
            } else {
                "north (-Z)"
            }
        };
        let light = self.world.light(b + IVec3::Y).unwrap_or(0);
        let ss = &self.server_stats;
        let r = &self.last_render;
        let mut lines = vec![
            format!("OpenCraft {}", env!("CARGO_PKG_VERSION")),
            format!("{frames:.0} fps  frame {avg:.2} ms avg / {max:.2} ms max  ({})", gpu.present_mode),
            format!("XYZ {:.2} / {:.2} / {:.2}", p.x, p.y, p.z),
            format!("Block {} {} {}   Chunk {} {} {}", b.x, b.y, b.z, c.0.x, c.0.y, c.0.z),
            format!(
                "Facing {facing}  yaw {:.0} pitch {:.0}",
                self.yaw.to_degrees(),
                self.pitch.to_degrees()
            ),
            format!(
                "Light sky {} block {}   {}{}{}",
                Channel::Sky.get(light),
                Channel::Block.get(light),
                if self.state.flying { "flying " } else { "" },
                if self.state.on_ground { "grounded " } else { "" },
                if self.state.in_water { "swimming" } else { "" }
            ),
            String::new(),
            format!(
                "Chunks {} loaded, {} decoding, {} lighting   world mem {:.1} MB",
                self.world.chunks.len(),
                self.pending.len(),
                self.prepared.len(),
                self.world.heap_bytes() as f64 / 1e6
            ),
            format!(
                "Meshing {} dirty, {} in flight, {:.0} us/chunk on {} threads",
                self.dirty.len(),
                self.meshing.len(),
                self.mesh_micros,
                self.workers.threads()
            ),
            format!(
                "Render {} visible / {} meshes, {} draws, {:.2}M quads",
                r.visible_chunks,
                r.meshes,
                r.draws,
                r.quads as f64 / 1e6
            ),
            format!(
                "GPU mesh mem {:.1} / {:.0} MB   {}",
                r.mesh_bytes as f64 / 1e6,
                r.mesh_capacity as f64 / 1e6,
                gpu.adapter
            ),
            format!(
                "Server {:.2} mspt  {} chunks  {} columns  {} jobs  {} players",
                ss.mspt(),
                ss.loaded_chunks.load(Ordering::Relaxed),
                ss.loaded_columns.load(Ordering::Relaxed),
                ss.jobs_in_flight.load(Ordering::Relaxed),
                ss.players.load(Ordering::Relaxed)
            ),
            format!(
                "Net: {} unacked inputs, {} corrections, {} pending edits",
                self.history.len(),
                self.corrections,
                self.pending_edits.len()
            ),
            format!(
                "Mode {}   spectator speed {}x",
                if self.state.spectator { "spectator" } else { "creative" },
                physics::SPECTATOR_SPEEDS[self.spectator_level as usize]
            ),
            format!(
                "View {}h x {}v chunks   day {:.2}",
                self.view.horizontal,
                self.view.vertical,
                self.time.day_fraction(self.time_at.elapsed().as_secs_f64())
            ),
        ];
        if let Some(t) = self.target {
            lines.push(format!(
                "Target {} {} {} ({}) face {:?}",
                t.block.x,
                t.block.y,
                t.block.z,
                t.id.def().name,
                t.normal.to_array()
            ));
        }
        lines
    }
}

fn view_of(s: &Settings) -> ViewDistance {
    ViewDistance { horizontal: s.view_distance, vertical: s.view_vertical }.clamped()
}

/// Sky colours, sun and fog for a time of day (0 = sunrise, 0.25 = noon).
pub fn sky_params(day: f32, view: ViewDistance, underwater: bool, secs: f32, brightness: f32) -> SkyParams {
    let angle = day * std::f32::consts::TAU;
    let sun_dir = Vec3::new(angle.cos(), angle.sin(), 0.25).normalize();
    let daylight = 0.12 + 0.88 * smoothstep(-0.15, 0.3, sun_dir.y);
    let dusk = (1.0 - (sun_dir.y.abs() / 0.35).min(1.0)) * smoothstep(-0.3, 0.0, sun_dir.y);
    let day_zenith = Vec3::new(0.16, 0.34, 0.80);
    let night_zenith = Vec3::new(0.004, 0.006, 0.018);
    let day_horizon = Vec3::new(0.52, 0.68, 0.92);
    let night_horizon = Vec3::new(0.012, 0.016, 0.035);
    let dusk_horizon = Vec3::new(0.85, 0.42, 0.18);
    let t = smoothstep(0.12, 1.0, daylight);
    let zenith = night_zenith.lerp(day_zenith, t);
    let horizon = night_horizon.lerp(day_horizon, t).lerp(dusk_horizon, dusk * 0.6);
    let (fog_start, fog_end) = if underwater {
        (0.0, 28.0)
    } else {
        let end = view.horizontal as f32 * 32.0 - 12.0;
        (end * 0.6, end)
    };
    SkyParams { sun_dir, daylight, zenith, horizon, fog_start, fog_end, time: secs, underwater, brightness }
}

fn smoothstep(e0: f32, e1: f32, x: f32) -> f32 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[cfg(test)]
mod tests {
    //! Drives the real client logic against an in-process server, headless.
    use super::*;
    use crate::mesher::BlockTable;

    struct NullSink;
    impl MeshSink for NullSink {
        fn upload_mesh(&mut self, _: ChunkPos, _: &MeshData) {}
        fn remove_mesh(&mut self, _: ChunkPos) {}
    }

    struct Harness {
        game: Game,
        input: Input,
        last: Instant,
        _server: oc_server::ServerHandle,
        _dir: tempfile::TempDir,
    }

    impl Harness {
        fn new() -> Self {
            let dir = tempfile::tempdir().unwrap();
            let server = oc_server::start(oc_server::ServerConfig {
                world_dir: dir.path().join("world"),
                seed: Some(1234),
                worker_threads: 2,
                autosave_interval: Duration::from_secs(600),
            })
            .unwrap();
            let settings =
                Settings { player_name: "tester".into(), view_distance: 3, view_vertical: 2, ..Default::default() };
            let game = Game::new(
                server.connect(),
                Arc::clone(&server.stats),
                &settings,
                Workers::new(2, BlockTable::new(|_| 0)),
                Vec::new(),
            );
            Self { game, input: Input::default(), last: Instant::now(), _server: server, _dir: dir }
        }

        /// One real-time frame (the server rate-limits inputs to real time).
        fn frame(&mut self) {
            std::thread::sleep(Duration::from_millis(8));
            let dt = self.last.elapsed().as_secs_f32();
            self.last = Instant::now();
            self.game.update(dt, &self.input, true, &mut Clipboard::default(), (2.0, 1600.0, 900.0), &mut NullSink);
            self.input.end_frame();
            assert!(self.game.disconnected.is_none(), "{:?}", self.game.disconnected);
        }

        fn run_until(&mut self, what: &str, secs: f32, mut cond: impl FnMut(&Game) -> bool) {
            let start = Instant::now();
            while !cond(&self.game) {
                assert!(start.elapsed().as_secs_f32() < secs, "timed out waiting for {what}");
                self.frame();
            }
        }

        fn run_for(&mut self, secs: f32) {
            let start = Instant::now();
            while start.elapsed().as_secs_f32() < secs {
                self.frame();
            }
        }
    }

    #[test]
    fn walk_and_edit_against_server() {
        let mut h = Harness::new();
        h.run_until("terrain", 30.0, |g| g.is_idle());
        // Settle onto the ground.
        h.run_until("landing", 10.0, |g| g.state.on_ground || g.state.in_water);

        // Walk forward for a second: prediction must move us and agree with the server.
        let start = h.game.state.pos;
        h.input.key(KeyCode::KeyW, true, false);
        h.run_for(1.0);
        h.input.key(KeyCode::KeyW, false, false);
        h.run_for(0.3);
        let moved = (h.game.state.pos - start).with_y(0.0).length();
        assert!(moved > 1.5, "only moved {moved:.2} blocks");
        assert_eq!(h.game.corrections, 0, "client prediction diverged from server");

        // Look down ahead and place a block, then break it.
        h.game.pitch = (-50f32).to_radians();
        h.frame();
        let hit = h.game.target.expect("no block targeted");
        let place = hit.block + hit.normal;
        assert!(!physics::block_intersects_player(&h.game.state, place));
        h.input.mouse(1, true);
        h.frame();
        h.input.mouse(1, false);
        assert_eq!(h.game.world.block(place), Some(STONE), "placement not predicted");
        h.run_until("place ack", 5.0, |g| g.pending_edits.is_empty());
        h.run_for(0.2);
        assert_eq!(h.game.world.block(place), Some(STONE), "server rejected placement");

        h.frame();
        assert_eq!(h.game.target.map(|t| t.block), Some(place));
        h.input.mouse(0, true);
        h.frame();
        h.input.mouse(0, false);
        h.run_until("break ack", 5.0, |g| g.pending_edits.is_empty());
        h.run_for(0.2);
        assert_eq!(h.game.world.block(place), Some(AIR));
        assert_eq!(h.game.corrections, 0);
    }

    /// One frame with `key` pressed, then released.
    fn tap(h: &mut Harness, key: KeyCode, text: &str) {
        h.input.key(key, true, false);
        h.input.typed(text);
        h.frame();
        h.input.key(key, false, false);
    }

    #[test]
    fn spectator_toggle_and_console_commands() {
        let mut h = Harness::new();
        h.run_until("terrain", 30.0, |g| g.is_idle());
        h.run_until("landing", 10.0, |g| g.state.on_ground || g.state.in_water);

        // The default spectator key goes through the server's command.
        tap(&mut h, KeyCode::KeyV, "v");
        h.run_until("spectator", 5.0, |g| g.state.spectator);
        assert!(h.game.target.is_none(), "spectators don't target blocks");

        // Type a relative teleport into the command bar.
        let y0 = h.game.state.pos.y;
        tap(&mut h, KeyCode::Slash, "/");
        assert!(h.game.console.open);
        h.input.typed("tp ~ ~12 ~");
        h.frame();
        tap(&mut h, KeyCode::Enter, "\r");
        assert!(!h.game.console.open);
        h.run_until("teleport", 5.0, |g| (g.state.pos.y - y0 - 12.0).abs() < 0.6);

        // And back to creative.
        tap(&mut h, KeyCode::KeyV, "v");
        h.run_until("creative", 5.0, |g| !g.state.spectator);
    }
}
