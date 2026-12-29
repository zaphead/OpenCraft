//! Client game state: the replicated world, chunk pipeline, player
//! prediction/reconciliation, predicted block edits and HUD.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use glam::{DVec3, IVec3, Vec3};
use oc_core::blocks::*;
use oc_core::light::LightChanges;
use oc_core::physics::{self, InputCmd, PlayerState, buttons};
use oc_core::raycast::{RayHit, raycast};
use oc_core::sea::Pocket;
use oc_core::structure::{Structure, StructureId};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{
    BlockId, ChunkPos, ColumnPos, FACE_DIRS, GameMode, InvAction, Inventory, ItemId, ViewDistance, Window, codec, item,
    light, split_block,
};
use oc_protocol::commands::SuggestContext;
use oc_protocol::{ClientEndpoint, ClientMsg, Connection, EntityKind, PROTOCOL_VERSION, PlayerId, ServerMsg, WorldTime};
use oc_server::ServerStats;
use rustc_hash::{FxHashMap, FxHashSet};
use winit::keyboard::KeyCode;

use crate::console::{Console, ConsoleLayout, Submit};
use crate::gui::{self, Clipboard};
use crate::input::Input;
use crate::settings::{Action, Settings};
use crate::mesher::{MeshInput, neighbor_slot, unpack_emitter};
use crate::render::ui::UiBatch;
use crate::mesher::MeshData;
use crate::body::{self, Animator, Held};
use crate::camera::{self, CameraMode, CameraRig};
use crate::render::{Camera, FrameInput, HeldLight, ModelBatch, RenderStats, Renderer, Selection, SkyParams};
use crate::fx::{DroppedItems, ItemArt, Particles, push_crack};
use crate::far::FarIsland;
use crate::inv_screen::{InvScreen, ScreenKind, ScreenOut};
use crate::moving::Moving;
use crate::shore::Shore;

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
/// Pause between breaking one block and starting on the next (survival).
const BREAK_COOLDOWN: f32 = 0.25;
/// How long the held item's name shows after switching.
const HELD_NAME_TIME: Duration = Duration::from_millis(2000);
/// Main-thread time per frame for integrating newly lit chunks and for
/// network messages: generous while the world loads, and small in play, where
/// a frame at 120 Hz has 8 ms in all.
const INTEGRATE_BUDGET: (Duration, Duration) = (Duration::from_millis(6), Duration::from_micros(1500));
const MESSAGE_BUDGET: (Duration, Duration) = (Duration::from_millis(4), Duration::from_micros(1500));
const MAX_PREDICTION_HISTORY: usize = 240;

/// Radians of turn per pixel of mouse motion at 100% sensitivity.
const BASE_SENSITIVITY: f32 = 0.0025;
const TOAST_TIME: Duration = Duration::from_millis(2200);

/// An inventory change predicted locally until the server confirms it.
#[derive(Clone, Debug)]
enum InvOp {
    Action(InvAction),
    /// A block placed from the held stack.
    Consume,
    /// A block broken with the held tool.
    Damage,
}

/// The block being mined (survival).
#[derive(Clone, Copy, Debug)]
struct Dig {
    pos: IVec3,
    /// The raft or platform `pos` is a cell of.
    on: Option<StructureId>,
    /// 0..1 of the time needed.
    progress: f32,
}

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

    /// Sequence shared by block edits and inventory actions.
    edit_seq: u32,
    pending_edits: VecDeque<(u32, IVec3)>,
    server_blocks: FxHashMap<IVec3, BlockId>,
    target: Option<RayHit>,
    /// The target is a block of this raft or platform; its position is then
    /// a cell of the structure.
    deck: Option<StructureId>,
    /// When each moving structure was last heard of.
    structures_at: FxHashMap<StructureId, Instant>,
    shore: Shore,
    moving: Moving,
    guide: crate::guide::Guide,
    /// Height still to be made up after stepping onto a ledge, so the view
    /// glides up instead of jumping.
    step_lag: f64,
    /// The island from afar, once a worker thread has built it.
    far: Option<Arc<FarIsland>>,
    far_job: Option<std::sync::mpsc::Receiver<FarIsland>>,
    last_break: Option<Instant>,
    last_place: Option<Instant>,

    my_id: PlayerId,
    /// Predicted inventory: the server's snapshot plus pending actions.
    inv: Inventory,
    server_inv: Inventory,
    pending_inv: VecDeque<(u32, InvOp)>,
    dig: Option<Dig>,
    break_cooldown: f32,
    chip_timer: f32,
    /// Other players' mining progress.
    others_digs: FxHashMap<PlayerId, (IVec3, u8)>,
    items: DroppedItems,
    particles: Particles,
    models: ModelBatch,
    art: Arc<ItemArt>,
    screen: Option<InvScreen>,
    held_changed: Option<Instant>,
    queued_commands: Vec<String>,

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

    rig: CameraRig,
    anim: Animator,
    last_frame: Instant,
    /// Last frame's camera position and direction, for aiming over the shoulder.
    view_cam: Option<(DVec3, DVec3)>,
}

impl Game {
    /// `art` holds the texture layers for items, particles and cracks.
    pub fn new(conn: ClientEndpoint, server_stats: Arc<ServerStats>, settings: &Settings, workers: Workers, art: Arc<ItemArt>) -> Self {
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
            target: None,
            deck: None,
            structures_at: FxHashMap::default(),
            shore: Shore::default(),
            moving: Moving::default(),
            guide: Default::default(),
            step_lag: 0.0,
            far: None,
            far_job: None,
            last_break: None,
            last_place: None,
            my_id: 0,
            inv: Inventory::default(),
            server_inv: Inventory::default(),
            pending_inv: VecDeque::new(),
            dig: None,
            break_cooldown: 0.0,
            chip_timer: 0.0,
            others_digs: FxHashMap::default(),
            items: DroppedItems::default(),
            particles: Particles::default(),
            models: ModelBatch::default(),
            art,
            screen: None,
            held_changed: None,
            queued_commands: Vec::new(),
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
            rig: CameraRig::default(),
            anim: Animator::default(),
            last_frame: Instant::now(),
            view_cam: None,
        }
    }

    /// For `--camera`: start in this mode.
    pub fn set_camera_mode(&mut self, mode: CameraMode) {
        while self.rig.mode != mode {
            self.rig.cycle();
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

    /// Points the view (radians; yaw 0 faces -Z).
    /// Throws one of the held item, as the drop key does.
    pub fn drop_held(&mut self) {
        self.inv_do(InvAction::DropHeld { all: false });
    }

    pub fn set_look(&mut self, yaw: f32, pitch: f32) {
        let limit = std::f32::consts::FRAC_PI_2 - 0.001;
        self.yaw = yaw.rem_euclid(std::f32::consts::TAU);
        self.pitch = pitch.clamp(-limit, limit);
    }

    pub fn look(&mut self, dx: f64, dy: f64) {
        let s = BASE_SENSITIVITY * self.settings.mouse_sensitivity;
        let dy = if self.settings.invert_y { -dy } else { dy };
        self.yaw = (self.yaw - dx as f32 * s).rem_euclid(std::f32::consts::TAU);
        let limit = std::f32::consts::FRAC_PI_2 - 0.001;
        self.pitch = (self.pitch - dy as f32 * s).clamp(-limit, limit);
    }

    /// The console or an inventory screen wants a visible mouse cursor.
    pub fn wants_cursor(&self) -> bool {
        self.console.open || self.screen.is_some()
    }

    pub fn screen_open(&self) -> bool {
        self.screen.is_some()
    }

    // ------------------------------------------------------------------------
    // Inventory
    // ------------------------------------------------------------------------

    fn next_seq(&mut self) -> u32 {
        self.edit_seq += 1;
        self.edit_seq
    }

    /// Applies an inventory action locally and sends it to the server.
    pub fn inv_do(&mut self, action: InvAction) {
        let seq = self.next_seq();
        let before = self.inv.selected;
        self.inv.apply(&action, self.state.mode);
        if self.inv.selected != before {
            self.held_changed = Some(Instant::now());
            self.anim.equip();
        }
        self.pending_inv.push_back((seq, InvOp::Action(action.clone())));
        self.conn.send(ClientMsg::Inventory { seq, action });
    }

    fn predict_inv(&mut self, seq: u32, op: InvOp) {
        Self::apply_op(&mut self.inv, &op, self.state.mode);
        self.pending_inv.push_back((seq, op));
    }

    fn apply_op(inv: &mut Inventory, op: &InvOp, mode: GameMode) {
        match op {
            InvOp::Action(a) => {
                inv.apply(a, mode);
            }
            InvOp::Consume => inv.consume_held(mode),
            InvOp::Damage => inv.damage_held(mode),
        }
    }

    /// The server's inventory after sequence `ack`: rebase the predictions
    /// it hasn't seen yet on top of it.
    fn receive_inventory(&mut self, ack: u32, inv: Inventory) {
        self.server_inv = inv;
        while self.pending_inv.front().is_some_and(|(s, _)| *s <= ack) {
            self.pending_inv.pop_front();
        }
        let selected = self.inv.selected;
        let mut predicted = self.server_inv.clone();
        for (_, op) in &self.pending_inv {
            Self::apply_op(&mut predicted, op, self.state.mode);
        }
        self.inv = predicted;
        if self.inv.selected != selected {
            self.held_changed = Some(Instant::now());
            self.anim.equip();
        }
        // The server closed our window (walked away, table broken).
        if self.inv.window == Window::None
            && self.pending_inv.iter().all(|(_, op)| !matches!(op, InvOp::Action(InvAction::Open(_))))
            && let Some(sc) = &self.screen
            && sc.kind != ScreenKind::Creative
        {
            self.screen = None;
        }
    }

    fn open_screen(&mut self, kind: ScreenKind) {
        match kind {
            ScreenKind::Inventory => self.inv_do(InvAction::Open(Window::Inventory)),
            ScreenKind::Table(pos) => self.inv_do(InvAction::Open(Window::CraftingTable(pos))),
            ScreenKind::Chest(pos) => self.inv_do(InvAction::Open(Window::Chest(pos))),
            ScreenKind::Creative => {
                if self.inv.window != Window::None {
                    self.inv_do(InvAction::Close);
                }
            }
        }
        self.screen = Some(InvScreen::new(kind));
    }

    /// Opens a screen by name (for captures): inventory, creative, or
    /// table (the crafting table in view). False while it can't open yet.
    pub fn open_named_screen(&mut self, name: &str) -> bool {
        match name {
            "inventory" => self.open_screen(ScreenKind::Inventory),
            "creative" => self.open_screen(ScreenKind::Creative),
            "table" => match self.target {
                Some(hit) if self.world.block(hit.block) == Some(CRAFTING_TABLE) => {
                    self.open_screen(ScreenKind::Table(hit.block))
                }
                _ => return false,
            },
            "chest" => match self.target {
                Some(hit) if self.world.block(hit.block) == Some(CHEST) => self.open_screen(ScreenKind::Chest(hit.block)),
                _ => return false,
            },
            other => tracing::warn!("unknown screen '{other}' (inventory, creative, table, chest)"),
        }
        true
    }

    /// Closes the open inventory screen, returning crafting grids and the
    /// carried stack to the inventory.
    pub fn close_screen(&mut self) {
        if self.screen.take().is_some() && (self.inv.window != Window::None || self.inv.cursor.is_some()) {
            self.inv_do(InvAction::Close);
        }
    }

    pub fn toast(&mut self, text: impl Into<String>) {
        self.toasts.push_back((text.into(), Instant::now()));
        while self.toasts.len() > 3 {
            self.toasts.pop_front();
        }
    }

    fn suggest_context(&self) -> SuggestContext {
        SuggestContext { players: self.players.clone(), target: self.target.filter(|_| self.deck.is_none()).map(|t| t.block) }
    }

    /// Sends a command (without the leading '/') to the server once the
    /// terrain around the player has loaded, so positions resolve.
    pub fn run_command(&mut self, line: &str) {
        if self.ever_ready {
            self.send_command(line);
        } else {
            self.queued_commands.push(line.to_string());
        }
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
        screen_input: bool,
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
            for line in std::mem::take(&mut self.queued_commands) {
                self.send_command(&line);
            }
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
        if screen_input
            && !console_was_open
            && let Some(screen) = &mut self.screen
        {
            let outs = screen.handle(input, &self.settings, &self.inv, self.state.mode, ui.0, ui.1, ui.2);
            for o in outs {
                match o {
                    ScreenOut::Inv(a) => self.inv_do(a),
                    ScreenOut::Close => self.close_screen(),
                    ScreenOut::Switch(kind) => self.open_screen(kind),
                }
            }
        }
        let controls = controls && !console_was_open && self.screen.is_none();
        self.show_players = controls && input.action_held(&self.settings, Action::PlayerList);
        if controls {
            self.handle_actions(input);
        }

        self.shore.advance_sea(&mut self.world, dt as f64);
        self.simulate(dt as f64, input, controls);
        self.update_target();
        self.break_cooldown = (self.break_cooldown - dt).max(0.0);
        if controls && !self.state.is_spectator() {
            self.handle_edits(dt, input, &mut changes);
        } else {
            self.stop_digging();
        }
        self.items.update(dt);
        self.shore.update(dt);
        self.moving.update(dt, &self.world);
        self.step_lag *= (-dt as f64 * 13.0).exp();
        if let Some(Ok(far)) = self.far_job.as_ref().map(|j| j.try_recv()) {
            self.far = Some(Arc::new(far));
            self.far_job = None;
        }
        self.spray();
        self.particles.update(dt, &self.world);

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

    /// Spray where the falls strike the sea.
    fn spray(&mut self) {
        let Some(far) = self.far.clone() else { return };
        let level = self.world.sea.state.level;
        for f in &far.falls {
            let foot = DVec3::new(f.top.x as f64, level, f.top.z as f64);
            if foot.distance_squared(self.state.pos) < 90.0 * 90.0 {
                self.particles.spray(foot, f.half_width as f64 + 1.5, &self.art);
            }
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
        if input.action_pressed(st, Action::CycleCamera) {
            self.rig.cycle();
        }
        if input.action_pressed(st, Action::SwapShoulder) && self.rig.mode == CameraMode::Shoulder {
            self.rig.swap_shoulder();
        }
        let toggle_fly = input.action_double_tapped(st, Action::Jump) || input.action_pressed(st, Action::ToggleFly);
        let toggle_spectator = input.action_pressed(st, Action::ToggleSpectator);
        let open_inventory = input.action_pressed(st, Action::Inventory);
        let drop = input.action_pressed(st, Action::Drop);
        if toggle_spectator {
            self.send_command("spectator");
        }
        if self.state.mode == GameMode::Creative && toggle_fly {
            self.pending_fly_toggle = true;
        }
        if open_inventory {
            match self.state.mode {
                GameMode::Survival => self.open_screen(ScreenKind::Inventory),
                GameMode::Creative => self.open_screen(ScreenKind::Creative),
                GameMode::Spectator => {}
            }
            return;
        }
        if drop && !self.state.is_spectator() {
            let all = input.modifiers.ctrl || input.modifiers.logo;
            self.inv_do(InvAction::DropHeld { all });
        }
        if self.state.is_spectator() {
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

    pub fn frame<'a>(&'a mut self, ui: &'a UiBatch) -> FrameInput<'a> {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().clamp(1e-4, 0.1);
        self.last_frame = now;
        let alpha = (self.accumulator / physics::DT).clamp(0.0, 1.0);
        let pos = self.prev_state.pos.lerp(self.state.pos, alpha) - DVec3::Y * self.step_lag;
        let eye = pos + DVec3::Y * self.state.eye_height();
        let spectator = self.state.is_spectator();
        let fov = self.settings.fov.to_radians();
        let view = self.rig.update(dt as f64, eye, self.yaw, self.pitch, fov, &self.world, !spectator);
        let cam = view.camera;
        self.view_cam = Some((cam.pos, cam.forward().as_dvec3()));
        // The body faces where you aim whenever you act, and over the
        // shoulder whenever you move (handled by the animator's speed check).
        let busy = self.dig.is_some() || self.anim.swinging() || (self.rig.mode == CameraMode::Shoulder && self.target.is_some());
        self.anim.update(dt, pos, &self.state, self.yaw, busy);
        let underwater = self.world.water_top(cam.pos.floor().as_ivec3()) > cam.pos.y;
        let day = self.time.day_fraction(self.time_at.elapsed().as_secs_f64()) as f32;

        self.models.clear();
        let collector = pos + DVec3::Y * (self.state.eye_height() * 0.6);
        self.items.draw(&mut self.models, &self.art, &self.world, cam.pos, collector);
        self.particles.draw(&mut self.models, &self.world, cam.pos);
        self.moving.draw(&mut self.models, &self.art, &self.world, cam.pos);
        self.shore.draw(&mut self.models, &self.art, &self.world, cam.pos, self.started.elapsed().as_secs_f32());
        if let Some(d) = self.dig {
            let at = d.on.and_then(|id| self.world.structures.get(&id)).map_or(DVec3::ZERO, |s| s.pos) + d.pos.as_dvec3();
            push_crack(&mut self.models, &self.art, at, (d.progress * 10.0).clamp(0.0, 9.0) as u8, cam.pos);
        }
        for &(p, stage) in self.others_digs.values() {
            if self.dig.is_none_or(|d| d.pos != p || d.on.is_some()) {
                push_crack(&mut self.models, &self.art, p.as_dvec3(), stage, cam.pos);
            }
        }

        // The body (or, in first person, just its shadow) and the arm.
        let held_stack = self.inv.held();
        let held = Held::of(held_stack.as_ref(), &self.art);
        let pose = self.anim.pose(self.yaw, self.pitch);
        let mut hand = eye;
        if !spectator {
            let light = crate::fx::light_at(&self.world, pos + DVec3::Y * 1.2);
            let feet_rel = (pos - cam.pos).as_vec3();
            let body_hand = body::push_body(&mut self.models, &self.art, &pose, feet_rel, light, self.art.skin, held, view.body_visible);
            hand = cam.pos + body_hand.as_dvec3();
            if self.rig.mode == CameraMode::FirstPerson && !self.hud_hidden {
                let light = crate::fx::light_at(&self.world, eye);
                let vm_hand = body::push_viewmodel(&mut self.models, &self.art, &pose, cam.forward(), cam.fov_y, light, self.art.skin, held);
                hand = cam.pos + vm_hand.as_dvec3();
            }
        }
        let held_light = held_stack
            .and_then(|s| s.item.block())
            .map(|b| b.def().emission)
            .filter(|e| e.iter().any(|&c| c > 0))
            .map(|emission| HeldLight { emission, pos: camera::open_point(&self.world, eye, hand) });
        let mut sky = sky_params(
            day,
            self.time.moon_phase(self.time_at.elapsed().as_secs_f64()) as f32,
            self.view,
            underwater,
            self.started.elapsed().as_secs_f32(),
            self.settings.brightness,
        );
        let sea = self.shore.sea_frame(&self.world, cam.pos);
        let far = self.far.as_deref();
        if let Some(sea) = &sea {
            places_sky(&mut sky, cam.pos.y, sea.storm);
        }
        let deck = self.deck.and_then(|id| self.world.structures.get(&id)).map_or(DVec3::ZERO, |s| s.pos);
        FrameInput {
            sea,
            far,
            loaded: Vec3::new((self.view.horizontal as f32 - 1.0) * 32.0, (self.view.vertical as f32 - 0.5) * 32.0, 0.0),
            camera: cam,
            sky,
            selection: if self.state.is_spectator() || self.hud_hidden {
                None
            } else {
                self.target.map(|t| {
                    let (min, max) = t.id.def().shape.bounds();
                    Selection { origin: deck + t.block.as_dvec3(), min, max }
                })
            },
            world: Some(&self.world),
            held_light,
            models: &self.models,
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
            if start.elapsed() > self.budget(MESSAGE_BUDGET) {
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
                ServerMsg::Welcome { player, seed, state, yaw, pitch, view, time, two_places } => {
                    if two_places {
                        self.shore.seed = Some(seed);
                        let (tx, rx) = std::sync::mpsc::channel();
                        self.far_job = Some(rx);
                        std::thread::spawn(move || tx.send(crate::far::build(seed)).ok());
                    }
                    self.my_id = player;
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
                        self.world.set_column_top(pos, pos.0.x * 32 + x, pos.0.y * 32 + z, top, changes);
                    }
                }
                ServerMsg::EditAck { seq } => self.edit_ack(seq, changes),
                ServerMsg::PlayerState { ack, state, teleport } => self.reconcile(ack, state, teleport),
                ServerMsg::Time(t) => self.set_time(t),
                ServerMsg::Chat { kind, text } => self.console.push(kind, text),
                ServerMsg::PlayerList(names) => self.players = names,
                ServerMsg::Inventory { ack, inv } => self.receive_inventory(ack, *inv),
                ServerMsg::EntitySpawn { id, kind: EntityKind::Item(stack), pos, .. } => self.items.spawn(id, stack, pos),
                ServerMsg::EntitySpawn { id, kind: EntityKind::Bag { chest }, pos, .. } => self.shore.spawn_bag(id, pos, chest),
                ServerMsg::EntityMoves(moves) => {
                    for (id, pos) in moves {
                        self.items.moved(id, pos);
                        self.shore.move_bag(id, pos);
                    }
                }
                ServerMsg::EntityRemove { id, collector } => {
                    self.shore.remove_bag(id);
                    self.items.remove(id, collector.is_some() && collector == Some(self.my_id));
                }
                ServerMsg::DigProgress { player, pos, stage } => match stage {
                    Some(stage) => {
                        self.others_digs.insert(player, (pos, stage));
                    }
                    None => {
                        self.others_digs.remove(&player);
                    }
                },
                ServerMsg::BlockBroken { pos, block } => self.particles.burst(pos, block, &self.art),
                ServerMsg::Sea(s) => self.shore.set_sea(&mut self.world, s),
                ServerMsg::Pocket { id, level, lip, runs } => {
                    let mut p = Pocket::new(oc_protocol::unpack_runs(&runs).collect(), lip);
                    p.level = level;
                    self.shore.put_pocket(&mut self.world, id, p);
                }
                ServerMsg::PocketLevels(levels) => {
                    for (id, level) in levels {
                        if let Some(p) = self.world.sea.pockets.get_mut(&id) {
                            p.level = level;
                        }
                    }
                }
                ServerMsg::PocketGone(id) => {
                    self.world.sea.remove(id);
                }
                ServerMsg::Structure { id, kind, pos, vel, blocks } => {
                    let s = Structure { kind, pos, vel, blocks: blocks.into_iter().collect() };
                    self.world.structures.insert(id, s);
                    self.structures_at.insert(id, Instant::now());
                }
                ServerMsg::StructureMoves(moves) => {
                    for (id, y, vel) in moves {
                        if let Some(s) = self.world.structures.get_mut(&id) {
                            // Take up small differences gradually, so decks don't jitter.
                            let off = y - s.pos.y;
                            s.pos.y += if off.abs() > 0.3 || vel == 0.0 { off } else { off * 0.35 };
                            s.vel = vel;
                            self.structures_at.insert(id, Instant::now());
                        }
                    }
                }
                ServerMsg::StructureGone(id) => {
                    self.world.structures.remove(&id);
                    self.structures_at.remove(&id);
                }
                ServerMsg::Vitals(v) => self.shore.set_vitals(v),
                ServerMsg::Died { reason } => {
                    self.screen = None;
                    self.shore.died = Some((Instant::now(), reason));
                }
                ServerMsg::Falling(falls) => self.moving.fall(falls),
                ServerMsg::Goal(g) => self.guide.set_goal(g),
                ServerMsg::Turning(parts) => self.moving.set_speeds(parts),
                ServerMsg::Creak(cells) => {
                    for p in cells.into_iter().take(12) {
                        if let Some(b) = self.world.block(p).filter(|b| !b.is_air()) {
                            self.particles.chips(p, IVec3::NEG_Y, b, &self.art);
                        }
                    }
                }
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
        self.moving.forget(pos);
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
                        let base = pos.origin();
                        let parts = mesh.turners.iter().map(|&t| unpack_emitter(t)).map(|(p, b)| (base + p, b));
                        self.moving.set_parts(pos, parts.collect());
                    }
                }
            }
        }
    }

    /// The loading or in-play half of a per-frame budget.
    fn budget(&self, (loading, playing): (Duration, Duration)) -> Duration {
        if self.ever_ready { playing } else { loading }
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
            if start.elapsed() > self.budget(INTEGRATE_BUDGET) {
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
            if st.auto_step {
                b |= buttons::STEP;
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
            Shore::advance_structures(&mut self.world, &self.structures_at, physics::DT);
            physics::step(&mut self.state, &cmd, &self.world);
            let rise = self.state.pos.y - self.prev_state.pos.y;
            if self.state.on_ground && self.prev_state.on_ground && (0.3..1.2).contains(&rise) {
                self.step_lag += rise;
                self.prev_state.pos.y += rise;
            }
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
            if server.mode != self.state.mode && self.joined {
                let name = match server.mode {
                    GameMode::Survival => "Survival mode",
                    GameMode::Creative => "Creative mode",
                    GameMode::Spectator => "Spectator mode",
                };
                self.toast(name);
                // Re-predict the inventory under the new mode's rules.
                self.state.mode = server.mode;
                let inv = self.server_inv.clone();
                self.receive_inventory(0, inv);
                if server.mode == GameMode::Spectator || (server.mode == GameMode::Survival && matches!(self.screen.as_ref().map(|s| s.kind), Some(ScreenKind::Creative))) {
                    self.screen = None;
                }
            }
            self.state = server;
            self.prev_state = server;
            self.step_lag = 0.0;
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
        // The two sides see a moving deck or sea at slightly different
        // moments; only a real difference is worth a correction.
        let afloat = server.in_water || predicted.in_water || self.near_structure(server.pos);
        if afloat && predicted.close_enough(&server) {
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

    fn near_structure(&self, p: DVec3) -> bool {
        self.world.structures.values().any(|s| {
            let b = s.bounds();
            p.cmpge(b.min - 2.0).all() && p.cmple(b.max + 2.0).all()
        })
    }

    /// Direction from the eyes to what the crosshair is on.
    fn aim(&self) -> DVec3 {
        match (self.rig.mode, self.view_cam) {
            (CameraMode::Shoulder, Some((cam, fwd))) => {
                camera::aim_dir(&self.world, self.state.eye(), cam, fwd, |b| b.def().selectable)
            }
            _ => camera::look_dir(self.yaw, self.pitch),
        }
    }

    fn update_target(&mut self) {
        self.deck = None;
        if !self.terrain_ready() || self.state.is_spectator() {
            self.target = None;
            return;
        }
        let eye = self.state.eye();
        let dir = self.aim();
        // Lily pads are set down on water.
        let pad = self.inv.held().and_then(|s| s.item.block()) == Some(LILY_PAD);
        self.target = raycast(&self.world, eye, dir, REACH, |b| b.def().selectable || pad && matches!(b, WATER | RIVER));
        // A raft or platform in the way takes over.
        for (id, s) in &self.world.structures {
            let reach = self.target.map_or(REACH, |t| t.distance);
            if let Some((distance, cell, normal)) = s.raycast(eye, dir, reach) {
                self.target = Some(RayHit { block: cell, id: s.blocks[&cell], normal, distance });
                self.deck = Some(*id);
            }
        }
    }

    /// The cell at the sea's surface under the crosshair, for setting
    /// something afloat.
    fn surface_target(&self) -> Option<IVec3> {
        let (eye, dir) = (self.state.eye(), self.aim());
        let level = self.world.sea.state.level;
        if !self.world.sea.state.enabled || dir.y >= -0.02 || eye.y <= level {
            return None;
        }
        let t = (level - eye.y) / dir.y;
        let reach = self.target.map_or(REACH, |h| h.distance.min(REACH));
        let p = eye + dir * t;
        let cell = DVec3::new(p.x, level - 1e-3, p.z).floor().as_ivec3();
        (t <= reach && self.world.water_top(cell) > cell.y as f64).then_some(cell)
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
        let mut selected = self.inv.selected as i32;
        for (i, k) in keys.iter().enumerate() {
            if input.pressed(*k) {
                selected = i as i32;
            }
        }
        if input.scroll != 0.0 {
            let n = oc_core::inventory::HOTBAR as i32;
            let step = if input.scroll > 0.0 { -1 } else { 1 };
            selected = (selected + step).rem_euclid(n);
        }
        if selected != self.inv.selected as i32 {
            self.stop_digging();
            self.inv_do(InvAction::Select(selected as u8));
        }
    }

    fn stop_digging(&mut self) {
        if self.dig.take().is_some() {
            self.conn.send(ClientMsg::AbortDig);
        }
    }

    /// Breaks a block: predicts it, tells the server, and shatters it.
    fn break_block(&mut self, hit: RayHit, changes: &mut LightChanges) {
        let seq = self.next_seq();
        let mut at = hit.block;
        if let Some(id) = self.deck {
            if let Some(s) = self.world.structures.get_mut(&id) {
                s.blocks.remove(&hit.block);
                at = (s.pos + hit.block.as_dvec3() + 0.5).floor().as_ivec3();
            }
            self.conn.send(ClientMsg::BreakOn { seq, structure: id, cell: hit.block });
        } else {
            self.predict_edit(seq, hit.block, AIR, changes);
            self.conn.send(ClientMsg::BreakBlock { seq, pos: hit.block });
        }
        if self.state.mode == GameMode::Survival && hit.id.def().hardness > 0.0 && self.inv.held_tool().is_some() {
            self.predict_inv(seq, InvOp::Damage);
        }
        self.particles.burst(at, hit.id, &self.art);
    }

    fn handle_edits(&mut self, dt: f32, input: &Input, changes: &mut LightChanges) {
        let now = Instant::now();
        let ready = |last: Option<Instant>, pressed: bool, held: bool| {
            pressed || (held && last.is_some_and(|t| now - t >= EDIT_REPEAT))
        };
        let st = &self.settings;
        let (attack, attack_held) = (input.action_pressed(st, Action::Attack), input.action_held(st, Action::Attack));
        let (use_, use_held) = (input.action_pressed(st, Action::Use), input.action_held(st, Action::Use));
        let pick = input.action_pressed(st, Action::PickBlock);
        let sneaking = input.action_held(st, Action::Sneak);
        if attack && !self.state.is_spectator() {
            self.anim.swing();
        }
        if use_ && !sneaking && self.state.mode == GameMode::Survival && self.inv.held().is_some_and(|s| s.item.food().is_some()) {
            if self.shore.vitals.food < oc_protocol::Vitals::MAX {
                self.inv_do(InvAction::Eat);
                self.anim.swing();
            } else {
                self.toast("You're full");
            }
            return;
        }
        // Setting something afloat needs nothing to build against.
        if ready(self.last_place, use_, use_held)
            && let Some(block) = self.inv.held().and_then(|s| s.item.block()).filter(|b| b.floats())
            && let Some(pos) = self.surface_target()
        {
            self.last_place = Some(now);
            let seq = self.next_seq();
            self.predict_inv(seq, InvOp::Consume);
            self.conn.send(ClientMsg::PlaceBlock { seq, pos, block });
            self.anim.swing();
            return;
        }
        let Some(hit) = self.target else {
            self.stop_digging();
            return;
        };

        // Mining.
        match self.state.mode {
            GameMode::Survival => {
                if !attack_held {
                    self.stop_digging();
                } else if self.break_cooldown <= 0.0 {
                    if self.dig.is_none_or(|d| d.pos != hit.block || d.on != self.deck) {
                        self.stop_digging();
                        self.dig = Some(Dig { pos: hit.block, on: self.deck, progress: 0.0 });
                        self.chip_timer = 0.0;
                        if self.deck.is_none() {
                            self.conn.send(ClientMsg::StartDig { pos: hit.block });
                        }
                    }
                    let need = item::break_time(hit.id, self.inv.held_tool()).unwrap_or(f32::INFINITY);
                    self.anim.swing();
                    let dig = self.dig.as_mut().unwrap();
                    dig.progress += dt / need.max(1e-3);
                    self.chip_timer -= dt;
                    if self.chip_timer <= 0.0 {
                        self.chip_timer = 0.16;
                        let base = self.deck.and_then(|id| self.world.structures.get(&id)).map_or(IVec3::ZERO, |s| s.pos.round().as_ivec3());
                        self.particles.chips(base + hit.block, hit.normal, hit.id, &self.art);
                    }
                    if self.dig.is_some_and(|d| d.progress >= 1.0) {
                        self.dig = None;
                        self.break_cooldown = BREAK_COOLDOWN;
                        self.break_block(hit, changes);
                        return;
                    }
                }
            }
            GameMode::Creative => {
                if ready(self.last_break, attack, attack_held) {
                    self.last_break = Some(now);
                    self.break_block(hit, changes);
                    return;
                }
            }
            GameMode::Spectator => return,
        }
        if self.dig.is_some() {
            return; // no placing mid-dig
        }

        if ready(self.last_place, use_, use_held) {
            self.last_place = Some(now);
            if let Some(id) = self.deck {
                self.place_on(id, hit);
                return;
            }
            // Using a block beats placing against it.
            if use_ && !sneaking {
                match hit.id {
                    CRAFTING_TABLE => return self.open_screen(ScreenKind::Table(hit.block)),
                    CHEST => return self.open_screen(ScreenKind::Chest(hit.block)),
                    b if b.usable() => {
                        self.conn.send(ClientMsg::Use { pos: hit.block });
                        self.anim.swing();
                        return;
                    }
                    _ => {}
                }
            }
            let Some(item_block) = self.inv.held().and_then(|s| s.item.block()) else { return };
            // Building into long grass replaces it.
            let (pos, normal) = if hit.id.def().replaceable { (hit.block, IVec3::Y) } else { (hit.block + hit.normal, hit.normal) };
            // Torches become wall torches on walls; nothing hangs from ceilings.
            let Some(block) = item_block.placed_variant(normal) else { return };
            let supported = block.is_supported(|d| self.world.block(pos + d).unwrap_or(AIR));
            let replaceable = supported && self.world.block(pos).is_some_and(|b| b.def().replaceable);
            let blocked = block.def().solid && physics::block_intersects_player(&self.state, pos);
            if hit.normal != IVec3::ZERO && replaceable && !blocked {
                let seq = self.next_seq();
                self.predict_edit(seq, pos, block, changes);
                self.predict_inv(seq, InvOp::Consume);
                self.conn.send(ClientMsg::PlaceBlock { seq, pos, block });
                self.anim.swing();
            }
        } else if pick && let Some(item) = ItemId::for_block(hit.id) {
            match self.state.mode {
                GameMode::Creative => self.inv_do(InvAction::CreativePick { item }),
                _ => self.inv_do(InvAction::Pick { item }),
            }
        }
    }

    /// Builds onto a raft or platform.
    fn place_on(&mut self, id: StructureId, hit: RayHit) {
        let Some(block) = self.inv.held().and_then(|s| s.item.block()) else { return };
        let cell = hit.block + hit.normal;
        let Some(s) = self.world.structures.get_mut(&id) else { return };
        let on_player = block.def().solid && self.state.aabb().intersects(&s.cell_box(cell));
        if hit.normal == IVec3::ZERO || s.blocks.contains_key(&cell) || on_player {
            return;
        }
        // The server sends the structure back whole if it disagrees.
        s.blocks.insert(cell, block);
        let seq = self.next_seq();
        self.predict_inv(seq, InvOp::Consume);
        self.conn.send(ClientMsg::PlaceOn { seq, structure: id, cell, block });
        self.anim.swing();
    }

    fn predict_edit(&mut self, seq: u32, pos: IVec3, block: BlockId, changes: &mut LightChanges) {
        self.set_block(pos, block, changes);
        self.pending_edits.push_back((seq, pos));
        self.mark_urgent(pos);
    }

    /// Changes a block, and guesses what the sea does about it until the
    /// server says.
    fn set_block(&mut self, pos: IVec3, block: BlockId, changes: &mut LightChanges) -> bool {
        let Some(old) = self.world.set_block(pos, block, changes) else { return false };
        if self.world.sea.state.enabled {
            if block.holds_water() {
                self.world.sea.fill_cell(pos);
            } else if old.holds_water() {
                let VoxelWorld { chunks, sea, .. } = &mut self.world;
                sea.open_cell(pos, |p| {
                    let (c, i) = split_block(p);
                    chunks.get(&c).is_some_and(|ch| !ch.blocks.get(i).holds_water())
                });
            }
        }
        true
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
        } else if self.set_block(pos, block, changes) {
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
                    self.set_block(pos, b, changes);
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

        let spectator = self.state.is_spectator();
        if !spectator && !self.console.open {
            // The front view looks back at you: there's nothing to aim at.
            if self.screen.is_none() && self.rig.mode != CameraMode::Front {
                // Crosshair.
                let (cx, cy) = ((w / 2.0).round(), (h / 2.0).round());
                let len = 5.0 * s;
                let t = s.max(2.0);
                ui.rect(cx - len - 1.0, cy - t / 2.0 - 1.0, 2.0 * len + 2.0, t + 2.0, [0, 0, 0, 90]);
                ui.rect(cx - t / 2.0 - 1.0, cy - len - 1.0, t + 2.0, 2.0 * len + 2.0, [0, 0, 0, 90]);
                ui.rect(cx - len, cy - t / 2.0, 2.0 * len, t, [240, 240, 240, 230]);
                ui.rect(cx - t / 2.0, cy - len, t, 2.0 * len, [240, 240, 240, 230]);
            }

            // Hotbar.
            let slot = 20.0 * s;
            let pad = 2.0 * s;
            let n = oc_core::inventory::HOTBAR;
            let total = slot * n as f32;
            let x0 = ((w - total) / 2.0).round();
            let y0 = h - slot - 4.0 * s;
            ui.rect(x0 - pad, y0 - pad, total + 2.0 * pad, slot + 2.0 * pad, [0, 0, 0, 130]);
            let selected = self.inv.selected as usize;
            for i in 0..n {
                let x = x0 + i as f32 * slot;
                ui.outline(x, y0, slot, slot, s.max(1.0), [255, 255, 255, 24]);
                if let Some(stack) = &self.inv.slots[i] {
                    self.art.stack(ui, x + 2.0 * s, y0 + 2.0 * s, slot - 4.0 * s, s, stack);
                }
                if i == selected {
                    ui.outline(x - s, y0 - s, slot + 2.0 * s, slot + 2.0 * s, s.max(2.0), [255, 255, 255, 255]);
                }
            }
            if self.state.mode == GameMode::Survival {
                crate::vitals_hud::bars(ui, &self.shore.vitals, x0, y0 - pad, total, s, self.started.elapsed().as_secs_f32());
            }
            // The held item's name, briefly, after switching.
            if self.screen.is_none()
                && let (Some(at), Some(held)) = (self.held_changed, self.inv.held())
            {
                let age = at.elapsed();
                if age < HELD_NAME_TIME {
                    let fade = ((HELD_NAME_TIME - age).as_secs_f32() / 0.5).min(1.0);
                    let name = held.item.def().display;
                    let nw = UiBatch::text_width(name, s);
                    ui.label((w - nw) / 2.0, y0 - 24.0 * s, s, [255, 255, 255, (fade * 230.0) as u8], name);
                }
            }
            if self.state.mode == GameMode::Creative && self.screen.is_none() {
                ui.label(x0, y0 - 11.0 * s, s * 0.75, [200, 220, 255, 150], "CREATIVE");
            }
        } else if spectator && !self.console.open {
            let mult = physics::SPECTATOR_SPEEDS[self.spectator_level as usize];
            let text = format!("SPECTATOR  -  speed {mult}x (scroll)");
            let tw = UiBatch::text_width(&text, s);
            ui.label((w - tw) / 2.0, h - 16.0 * s, s, [200, 220, 255, 220], &text);
        }
        if self.settings.show_guide
            && self.screen.is_none()
            && let Some(far) = &self.far
        {
            self.guide.draw(ui, &far.marks, self.state.pos, self.yaw, s, w);
            if self.state.pos.y < oc_core::UPPER_LAYER_Y as f64 {
                crate::guide::sea_gauge(ui, &self.world.sea.state, self.state.pos.y, s, w, h, self.started.elapsed().as_secs_f32());
            }
        }
        crate::vitals_hud::overlays(ui, &self.shore, s, w, h);
        if let Some(screen) = &self.screen {
            screen.draw(ui, &self.inv, self.state.mode, &self.art, cursor, s, w, h);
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
                "Facing {facing}  yaw {:.0} pitch {:.0}   Camera: {}",
                self.yaw.to_degrees(),
                self.pitch.to_degrees(),
                self.rig.mode.label()
            ),
            format!(
                "Light sky {} block {:?}   {}{}{}",
                oc_core::light_sky(light),
                oc_core::light_rgb(light),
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
                "Lighting {}  {} point lights ({} emitters)  voxel uploads pending {}",
                r.preset, r.point_lights, r.emitters, r.voxel_pending
            ),
            {
                let passes = &r.gpu[..r.gpu_passes];
                let total: f32 = passes.iter().map(|p| p.1).sum();
                let list: Vec<String> = passes.iter().map(|(n, ms)| format!("{n} {ms:.2}")).collect();
                if passes.is_empty() { "GPU timings unavailable".to_string() } else { format!("GPU {total:.2} ms: {}", list.join(", ")) }
            },
            format!(
                "Server {:.2} mspt  {} chunks  {} columns  {} jobs  {} players",
                ss.mspt(),
                ss.loaded_chunks.load(Ordering::Relaxed),
                ss.loaded_columns.load(Ordering::Relaxed),
                ss.jobs_in_flight.load(Ordering::Relaxed),
                ss.players.load(Ordering::Relaxed)
            ),
            format!(
                "Net: {} unacked inputs, {} corrections, {} pending edits, {} pending inventory",
                self.history.len(),
                self.corrections,
                self.pending_edits.len(),
                self.pending_inv.len()
            ),
            format!(
                "Mode {}   spectator speed {}x   {} items  {} particles",
                self.state.mode.name(),
                physics::SPECTATOR_SPEEDS[self.spectator_level as usize],
                self.items.len(),
                self.particles.len()
            ),
            format!(
                "View {}h x {}v chunks   day {:.2}",
                self.view.horizontal,
                self.view.vertical,
                self.time.day_fraction(self.time_at.elapsed().as_secs_f64())
            ),
        ];
        if self.world.sea.state.enabled {
            let sea = &self.world.sea.state;
            lines.push(format!(
                "Sea {:.2} ({:+.3}/s)  storm {:.2}  warning {:.2}  {} pockets  {} structures",
                sea.level,
                sea.rate,
                sea.storm,
                sea.warning,
                self.world.sea.pockets.len(),
                self.world.structures.len()
            ));
        }
        if let Some(d) = self.dig {
            lines.push(format!("Mining {:.0}%", d.progress * 100.0));
        }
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

/// Sky colours, sun and fog for a time of day (0 = sunrise, 0.25 = noon) and
/// moon phase (0 = full, 0.5 = new).
pub fn sky_params(day: f32, moon_phase: f32, view: ViewDistance, underwater: bool, secs: f32, brightness: f32) -> SkyParams {
    let angle = day * std::f32::consts::TAU;
    let sun_dir = Vec3::new(angle.cos(), angle.sin(), 0.25).normalize();
    let daylight = 0.12 + 0.88 * smoothstep(-0.15, 0.3, sun_dir.y);
    let dusk = (1.0 - (sun_dir.y.abs() / 0.35).min(1.0)) * smoothstep(-0.3, 0.0, sun_dir.y);
    let day_zenith = Vec3::new(0.16, 0.34, 0.80);
    // Night is close to black: a faint grey-blue under a full moon, and
    // barely anything but stars under a new one.
    let moonlight = oc_protocol::moonlight(moon_phase as f64);
    let night_zenith = Vec3::new(0.0002, 0.00025, 0.0004) + Vec3::new(0.0011, 0.0014, 0.0026) * moonlight;
    let day_horizon = Vec3::new(0.52, 0.68, 0.92);
    let night_horizon = Vec3::new(0.0004, 0.00045, 0.0006) + Vec3::new(0.002, 0.0024, 0.0036) * moonlight;
    let dusk_horizon = Vec3::new(0.85, 0.42, 0.18);
    let t = smoothstep(0.12, 1.0, daylight);
    let zenith = night_zenith.lerp(day_zenith, t);
    let horizon = night_horizon.lerp(day_horizon, t).lerp(dusk_horizon, dusk * 0.6);
    let (fog_start, fog_end) = if underwater {
        // Clear for a few blocks, gone by about 64: you can see across a lake.
        (6.0, 64.0)
    } else {
        let end = view.horizontal as f32 * 32.0 - 12.0;
        (end * 0.6, end)
    };
    SkyParams { sun_dir, daylight, zenith, horizon, fog_start, fog_end, time: secs, underwater, brightness, moon_phase, moonlight, golden: 0.0, overcast: 0.0 }
}

/// Adjusts the sky for the two places: clear, hazy distances around the
/// meadow, and storms over the sea.
fn places_sky(sky: &mut SkyParams, cam_y: f64, storm: f32) {
    let up = smoothstep(500.0, 900.0, cam_y as f32);
    if !sky.underwater {
        // The far island stands in for whatever isn't loaded, so the haze
        // can stretch over all of it.
        sky.fog_start += (150.0 - sky.fog_start) * up;
        sky.fog_end += (1400.0 - sky.fog_end) * up;
    }
    sky.golden = up;
    sky.horizon = sky.horizon.lerp(Vec3::new(1.14, 1.0, 0.78) * sky.horizon.dot(Vec3::new(0.3, 0.5, 0.2)), up * 0.12);
    let storm = storm * (1.0 - up);
    let grey = |c: Vec3, k: f32| {
        let l = c.dot(Vec3::new(0.3, 0.5, 0.2));
        c.lerp(Vec3::new(0.86, 0.95, 1.0) * l * k, storm * 0.92)
    };
    sky.zenith = grey(sky.zenith, 0.45);
    sky.horizon = grey(sky.horizon, 0.42);
    sky.overcast = storm;
    if !sky.underwater {
        let near = 1.0 - 0.35 * storm;
        sky.fog_start *= near * near;
        sky.fog_end *= near;
    }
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
    use oc_core::{GameMode, InvAction, ItemId};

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
            Self::with_mode(GameMode::Creative)
        }

        fn with_mode(mode: GameMode) -> Self {
            Self::of_kind(mode, oc_server::WorldKind::Classic)
        }

        fn of_kind(mode: GameMode, kind: oc_server::WorldKind) -> Self {
            let dir = tempfile::tempdir().unwrap();
            let server = oc_server::start(oc_server::ServerConfig {
                world_dir: dir.path().join("world"),
                seed: Some(1234),
                worker_threads: 2,
                autosave_interval: Duration::from_secs(600),
                game_mode: mode,
                kind,
            })
            .unwrap();
            let settings =
                Settings { player_name: "tester".into(), view_distance: 3, view_vertical: 2, ..Default::default() };
            let game = Game::new(
                server.connect(),
                Arc::clone(&server.stats),
                &settings,
                Workers::new(2, BlockTable::new(|_| 0)),
                Arc::new(ItemArt::default()),
            );
            Self { game, input: Input::default(), last: Instant::now(), _server: server, _dir: dir }
        }

        /// One real-time frame (the server rate-limits inputs to real time).
        fn frame(&mut self) {
            std::thread::sleep(Duration::from_millis(8));
            let dt = self.last.elapsed().as_secs_f32();
            self.last = Instant::now();
            self.game.update(dt, &self.input, true, true, &mut Clipboard::default(), (2.0, 1600.0, 900.0), &mut NullSink);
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
    fn rafts_are_launched_built_on_and_ridden() {
        let mut h = Harness::of_kind(GameMode::Creative, oc_server::WorldKind::TwoPlaces);
        h.run_until("terrain", 40.0, |g| g.is_idle());
        assert!(h.game.shore.seed.is_some());
        h.game.run_command("goto tower");
        h.game.run_command("sea level 4");
        h.run_until("the tower", 40.0, |g| g.state.pos.y < 100.0 && g.is_idle() && g.world.sea.state.level == 4.0);
        // Float beside the tower and look down at the water.
        let p = h.game.state.pos.floor();
        h.game.run_command(&format!("tp {} 6 {}", p.x - 14.0, p.z));
        h.game.run_command(&format!("fill {} 5 {} {} 5 {} planks", p.x - 14.0, p.z, p.x - 14.0, p.z));
        h.run_until("a perch", 20.0, |g| g.state.pos.y < 7.0 && g.state.on_ground);
        h.game.inv_do(InvAction::CreativePick { item: ItemId::for_block(PLANKS).unwrap() });
        h.game.yaw = 0.0;
        h.game.pitch = (-56f32).to_radians();
        h.frame();
        assert!(h.game.surface_target().is_some(), "not aiming at the sea");
        h.input.mouse(1, true);
        h.frame();
        h.input.mouse(1, false);
        let raft = |g: &Game| g.world.structures.values().find(|s| s.kind == oc_core::structure::Kind::Raft).map_or(0, |s| s.blocks.len());
        h.run_until("a raft", 5.0, |g| raft(g) == 1);

        // Build onto it.
        h.run_for(0.4);
        h.run_until("aim at the raft", 3.0, |g| g.deck.is_some());
        h.input.mouse(1, true);
        h.frame();
        h.input.mouse(1, false);
        h.run_for(0.5);
        assert_eq!(raft(&h.game), 2, "building on the raft was refused");

        // Stand on a bigger one while the sea rises.
        h.game.run_command("sea raft");
        h.run_until("a big raft", 5.0, |g| g.world.structures.values().any(|s| s.blocks.len() == 25));
        let deck = h.game.world.structures.values().find(|s| s.blocks.len() == 25).unwrap().bounds();
        h.game.run_command(&format!("tp {} {} {}", deck.min.x + 2.5, deck.max.y + 0.5, deck.min.z + 2.5));
        h.run_until("aboard", 5.0, |g| (g.state.pos.x - deck.min.x - 2.5).abs() < 0.1 && g.state.on_ground);
        let y = h.game.state.pos.y;
        h.game.run_command("sea level 8");
        h.run_for(4.0);
        assert!(h.game.state.pos.y - y > 3.0, "left behind at {:.2} (from {y:.2})", h.game.state.pos.y);
        assert!(h.game.state.on_ground, "not standing on the deck");
        assert!(!h.game.state.in_water, "awash");
        assert!(h.game.corrections < 12, "{} corrections riding a raft", h.game.corrections);
    }

    #[test]
    fn eating_dying_and_chests() {
        let mut h = Harness::of_kind(GameMode::Survival, oc_server::WorldKind::TwoPlaces);
        h.run_until("terrain", 40.0, |g| g.is_idle());
        h.run_until("landing", 10.0, |g| g.state.on_ground || g.state.in_water);
        h.run_until("vitals", 5.0, |g| g.shore.vitals.health > 0.0);

        // A chest in front: using it opens it, and it takes items.
        let chest = h.game.state.pos.floor().as_ivec3() + IVec3::new(0, 1, -2);
        h.game.run_command(&format!("setblock {} {} {} chest", chest.x, chest.y, chest.z));
        h.game.run_command("give stone 5");
        h.game.yaw = 0.0;
        h.game.pitch = -0.1;
        h.run_until("a chest", 5.0, |g| g.target.is_some_and(|t| t.id == CHEST) && g.inv.held().is_some());
        h.input.mouse(1, true);
        h.frame();
        h.input.mouse(1, false);
        assert!(h.game.screen.is_some(), "using a chest opens it");
        h.game.inv_do(InvAction::Click { slot: oc_core::SlotRef::Inv(0), button: oc_core::inventory::Button::Left, shift: true });
        h.run_for(0.4);
        assert!(h.game.inv.chest.iter().flatten().any(|s| s.count == 5), "nothing in the chest");
        h.game.close_screen();
        h.run_for(0.3);
        h.input.mouse(1, true);
        h.frame();
        h.input.mouse(1, false);
        h.run_until("the stone again", 3.0, |g| g.inv.chest.iter().flatten().any(|s| s.count == 5));
        h.game.close_screen();

        // A fall far too long.
        let p = h.game.state.pos;
        h.game.run_command(&format!("tp {} {} {}", p.x, p.y + 60.0, p.z));
        h.run_until("death", 20.0, |g| g.shore.died.is_some());
        h.run_until("waking up", 10.0, |g| g.shore.vitals.health > 15.0);
        assert!(h.game.inv.slots.iter().all(|s| s.is_none()), "kept something");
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
        h.game.inv_do(InvAction::CreativePick { item: ItemId::for_block(STONE).unwrap() });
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
        h.run_until("spectator", 5.0, |g| g.state.is_spectator());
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
        h.run_until("creative", 5.0, |g| g.state.mode == GameMode::Creative);
    }

    #[test]
    fn survival_mining_takes_time_drops_and_collects() {
        let mut h = Harness::with_mode(GameMode::Survival);
        h.run_until("terrain", 30.0, |g| g.is_idle());
        h.run_until("landing", 10.0, |g| g.state.on_ground || g.state.in_water);
        assert_eq!(h.game.state.mode, GameMode::Survival);

        // Put a dirt block at head height in front and look at it.
        let feet = h.game.state.pos.floor().as_ivec3();
        let target = feet + IVec3::new(0, 1, -2);
        h.game.run_command(&format!("setblock {} {} {} dirt", target.x, target.y, target.z));
        h.game.yaw = 0.0;
        h.game.pitch = -0.2;
        h.run_until("dirt placed", 5.0, |g| g.world.block(target) == Some(DIRT));
        h.frame();
        assert_eq!(h.game.target.map(|t| t.block), Some(target), "should be looking at the dirt");

        // Hold the attack button: it takes about the block's break time.
        let need = item::break_time(DIRT, None).unwrap();
        let start = Instant::now();
        h.input.mouse(0, true);
        h.run_until("mined", 5.0, |g| g.world.block(target) == Some(AIR));
        let took = start.elapsed().as_secs_f32();
        h.input.mouse(0, false);
        assert!(took >= need * 0.9, "broke too fast: {took:.2}s < {need:.2}s");
        assert!(h.game.particles.len() > 0, "breaking makes particles");

        // The server agrees, drops the dirt, and it's collected when we walk over.
        h.run_until("ack", 5.0, |g| g.pending_edits.is_empty());
        h.run_for(0.2);
        assert_eq!(h.game.world.block(target), Some(AIR), "server rejected the timed break");
        let dirt = ItemId::by_name("dirt").unwrap();
        h.input.key(KeyCode::KeyW, true, false);
        h.run_until("pickup", 5.0, |g| g.inv.count(dirt) == 1);
        h.input.key(KeyCode::KeyW, false, false);

        // Place it back from the inventory: it's consumed.
        h.game.inv_do(InvAction::Select(h.game.inv.slots.iter().position(|s| s.is_some()).unwrap() as u8));
        // Far enough ahead that the new block won't overlap the player.
        h.game.pitch = (-45f32).to_radians();
        h.run_for(0.3);
        h.frame();
        assert!(h.game.target.is_some(), "should be looking at the ground");
        h.input.mouse(1, true);
        h.run_until("placed", 5.0, |g| g.inv.count(dirt) == 0);
        h.input.mouse(1, false);
        h.run_until("acked", 5.0, |g| g.pending_edits.is_empty() && g.pending_inv.is_empty());
        assert_eq!(h.game.inv.count(dirt), 0, "placing consumes the block");
        assert_eq!(h.game.corrections, 0);
    }
}
