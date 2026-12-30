//! Client game state: the replicated world, chunk pipeline, player
//! prediction/reconciliation, predicted block edits and HUD.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use glam::{DVec3, IVec2, IVec3, Vec3};
use oc_core::block::{Shape, side_from_yaw};
use oc_core::blocks::*;
use oc_core::cannon::{Aim, FULL, Path, takes_charge, takes_powder};
use oc_core::entity::Animal;
use oc_core::light::LightChanges;
use oc_core::physics::{self, InputCmd, PlayerState, buttons};
use oc_core::raycast::{RayHit, raycast};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{
    BlockId, Burn, ChunkPos, ColumnPos, FACE_DIRS, GameMode, InvAction, Inventory, ItemId, RideKind, ToolKind, ViewDistance, Window, codec, item, light,
    place, power, split_block,
};
use oc_protocol::commands::SuggestContext;
use oc_protocol::{
    ClientEndpoint, ClientMsg, Connection, EntityId, EntityKind, FurnaceState, Load, PROTOCOL_VERSION, PlayerId, RidePose, RideReport, Role, ServerMsg, Weather, WorldTime,
};
use oc_server::ServerStats;
use oc_worldgen::stony::Stony;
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
use crate::fx::{DroppedItems, Flames, ItemArt, Particles, push_crack};
use crate::far::{FarChunk, FarNews, FarWatch};
use crate::field_guide::FieldGuide;
use crate::inv_screen::{InvScreen, ScreenKind, ScreenOut};
use crate::moving::Moving;
use crate::others::Others;
use crate::rides::Rides;
use crate::gunner::{Gunner, Work, closer};
use crate::sight::Sight;
use crate::creatures::Creatures;
use crate::waters::Waters;
use crate::wires::Wires;
use crate::vitals_hud::Condition;

/// Where finished chunk meshes go (the GPU renderer, or nothing in tests).
pub trait MeshSink {
    fn upload_mesh(&mut self, pos: ChunkPos, mesh: &MeshData);
    fn remove_mesh(&mut self, pos: ChunkPos);
    fn upload_far(&mut self, chunk: FarChunk, mesh: &MeshData);
    fn remove_far(&mut self, chunk: FarChunk);
}

impl MeshSink for Renderer {
    fn upload_mesh(&mut self, pos: ChunkPos, mesh: &MeshData) {
        Renderer::upload_mesh(self, pos, mesh);
    }
    fn remove_mesh(&mut self, pos: ChunkPos) {
        Renderer::remove_mesh(self, pos);
    }
    fn upload_far(&mut self, chunk: FarChunk, mesh: &MeshData) {
        Renderer::upload_far(self, chunk, mesh);
    }
    fn remove_far(&mut self, chunk: FarChunk) {
        Renderer::remove_far(self, chunk);
    }
}

/// Static GPU facts shown in the debug overlay.
pub struct GpuInfo {
    pub present_mode: String,
    pub adapter: String,
}
use crate::workers::{WorkResult, Workers};

/// How far to swipe, in pixels, for a percent of a cannon's power.
const SWIPE: f64 = 12.0;
/// The keys for the nine places at hand, or tenths of a cannon's power.
const DIGITS: [KeyCode; 9] = [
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

const REACH: f64 = 5.0;
/// How far off you can touch an animal.
const ARM: f64 = 4.0;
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

/// How much nearer things look with the zoom key held.
const ZOOM: f64 = 4.0;
/// Radians of turn per pixel of mouse motion at 100% sensitivity.
const BASE_SENSITIVITY: f32 = 0.0025;
/// How long you're reminded how to work what you've got into.
const LEARNING: Duration = Duration::from_secs(20);
/// How long what stops a lift is marked.
const IN_THE_WAY: Duration = Duration::from_secs(30);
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
    /// 0..1 of the time needed.
    progress: f32,
}

/// A block changed before the server has agreed to it.
struct PendingEdit {
    seq: u32,
    pos: IVec3,
    /// What to put back if it doesn't.
    old: BlockId,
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

/// Where a frame is seen from, and where that puts you.
#[derive(Clone, Copy)]
struct Shot {
    view: camera::View,
    /// Seconds since the one before.
    dt: f32,
    pos: DVec3,
    eye: DVec3,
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
    /// Jump was pressed and nobody has been told yet.
    pending_jump: bool,
    corrections: u32,
    spectator_level: u8,
    ever_ready: bool,

    /// Sequence shared by block edits and inventory actions.
    edit_seq: u32,
    pending_edits: VecDeque<PendingEdit>,
    server_blocks: FxHashMap<IVec3, BlockId>,
    target: Option<RayHit>,
    /// The animal under the crosshair, nearer than any block.
    beast: Option<EntityId>,
    creatures: Creatures,
    others: Others,
    you: Condition,
    /// The weather as last told, and as shown: it comes and goes gradually.
    weather_told: Weather,
    weather: Weather,
    /// The furnace that's open.
    furnace: FurnaceState,
    moving: Moving,
    guide: crate::guide::Guide,
    book: FieldGuide,
    ambience: crate::ambience::Ambience,
    /// The lie of the stony world, to know what part of it you're in.
    stony: Option<Stony>,
    /// Height still to be made up after stepping onto a ledge, so the view
    /// glides up instead of jumping.
    step_lag: f64,
    rides: Rides,
    /// What keeps a lift from running, and since when that's been shown.
    in_the_way: Option<(IVec3, Instant)>,
    wires: Wires,
    /// The ride under the crosshair.
    craft: Option<EntityId>,
    /// When you got into the ride you're in, and when you last asked to get
    /// out of it in mid-air.
    aboard: Option<Instant>,
    leaving: Option<Instant>,
    /// A cannon's sight, once you've been at one, and what it needs to know
    /// of the world. And how you work the cannon you're at.
    sight: Option<Sight>,
    seed: u64,
    old_columns: Vec<glam::IVec2>,
    old_looks: Vec<(IVec3, Arc<[u8]>)>,
    gunner: Option<Gunner>,
    /// How far you have zoomed in, 0 to 1.
    zoom: f64,
    /// Where your things lie.
    lost: Vec<DVec3>,
    /// The land beyond the loaded chunks.
    far: Option<FarWatch>,
    /// How much of the view has been meshed, for far land to stand in for the
    /// rest.
    ready: Ready,
    last_break: Option<Instant>,
    last_place: Option<Instant>,
    /// The last go with a bucket the server hasn't answered, and whether it
    /// was full.
    pending_bucket: Option<(u32, bool)>,

    my_id: PlayerId,
    role: Role,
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
    flames: Flames,
    models: ModelBatch,
    waters: Waters,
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
    /// Where this frame is seen from.
    shot: Option<Shot>,
}

/// Water, standing or falling, or the air that takes its place: the chunk's
/// mesh has none of it.
fn loose_water(b: BlockId) -> bool {
    b.is_air() || b == oc_core::blocks::BAD_AIR || b.is_water() || b == oc_core::blocks::WATERFALL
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
            pending_jump: false,
            corrections: 0,
            spectator_level: physics::SPECTATOR_DEFAULT_LEVEL,
            ever_ready: false,
            edit_seq: 0,
            pending_edits: VecDeque::new(),
            server_blocks: FxHashMap::default(),
            target: None,
            beast: None,
            creatures: Creatures::default(),
            others: Others::default(),
            you: Condition::default(),
            weather_told: Weather::default(),
            weather: Weather::default(),
            furnace: FurnaceState::default(),
            moving: Moving::default(),
            guide: Default::default(),
            book: Default::default(),
            ambience: Default::default(),
            stony: None,
            step_lag: 0.0,
            rides: Rides::default(),
            in_the_way: None,
            sight: None,
            seed: 0,
            old_columns: Vec::new(),
            old_looks: Vec::new(),
            gunner: None,
            zoom: 0.0,
            wires: Wires::default(),
            craft: None,
            aboard: None,
            leaving: None,
            lost: Vec::new(),
            far: None,
            ready: Ready::default(),
            last_break: None,
            last_place: None,
            pending_bucket: None,
            my_id: 0,
            role: Role::Player,
            inv: Inventory::default(),
            server_inv: Inventory::default(),
            pending_inv: VecDeque::new(),
            dig: None,
            break_cooldown: 0.0,
            chip_timer: 0.0,
            others_digs: FxHashMap::default(),
            items: DroppedItems::default(),
            particles: Particles::default(),
            flames: Flames::default(),
            models: ModelBatch::default(),
            waters: Waters::default(),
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
            shot: None,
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
            // It takes effect once the server says how much of that there'll be.
            self.conn.send(ClientMsg::SetViewDistance(view));
        }
        self.settings = settings.clone();
    }

    /// Points the view (radians; yaw 0 faces -Z).
    /// Throws one of the held item, as the drop key does.
    /// Puts down the ride in hand (for captures).
    pub fn put_down_held(&mut self) {
        if let Some(kind) = self.inv.held().and_then(|s| RideKind::of(s.item)) {
            self.put_down(kind);
        }
    }

    pub fn drop_held(&mut self) {
        self.inv_do(InvAction::DropHeld { all: false });
    }

    pub fn set_look(&mut self, yaw: f32, pitch: f32) {
        let limit = std::f32::consts::FRAC_PI_2 - 0.001;
        self.yaw = yaw.rem_euclid(std::f32::consts::TAU);
        self.pitch = pitch.clamp(-limit, limit);
        if let Some(g) = &mut self.gunner {
            g.glance(yaw, pitch);
        }
    }

    /// How many times nearer things look.
    fn nearer(&self) -> f64 {
        ZOOM.powf(self.zoom)
    }

    pub fn look(&mut self, dx: f64, dy: f64) {
        // Zoomed in, what you look at goes by no faster.
        let s = BASE_SENSITIVITY * self.settings.mouse_sensitivity / self.nearer() as f32;
        let dy = if self.settings.invert_y { -dy } else { dy };
        if let Some(g) = &mut self.gunner {
            g.look(-dx * s as f64, -dy * s as f64);
            return;
        }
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
            && sc.kind.is_window()
        {
            self.screen = None;
        }
    }

    fn open_screen(&mut self, kind: ScreenKind) {
        match kind {
            ScreenKind::Inventory => self.inv_do(InvAction::Open(Window::Inventory)),
            ScreenKind::Table(pos) => self.inv_do(InvAction::Open(Window::CraftingTable(pos))),
            ScreenKind::Chest(pos) => self.inv_do(InvAction::Open(Window::Chest(pos))),
            ScreenKind::Hold(id, kind) => self.inv_do(InvAction::Open(Window::Hold(id, kind))),
            ScreenKind::Furnace(pos) => {
                self.furnace = FurnaceState::default();
                self.inv_do(InvAction::Open(Window::Furnace(pos)));
            }
            ScreenKind::ElectricFurnace(pos) => {
                self.furnace = FurnaceState::default();
                self.inv_do(InvAction::Open(Window::ElectricFurnace(pos)));
            }
            ScreenKind::Creative | ScreenKind::Guide => {
                if self.inv.window != Window::None {
                    self.inv_do(InvAction::Close);
                }
            }
        }
        self.screen = Some(InvScreen::new(kind));
    }

    /// Opens a screen by name (for captures): inventory, creative, guide (or
    /// guide:item for its page), hold (of the nearest ride), or table, chest
    /// or furnace (the one in view). False while it can't open yet.
    pub fn open_named_screen(&mut self, name: &str) -> bool {
        match name {
            "inventory" => self.open_screen(ScreenKind::Inventory),
            "creative" => self.open_screen(ScreenKind::Creative),
            name if name == "guide" || name.starts_with("guide:") => {
                if let Some(i) = name.strip_prefix("guide:").and_then(ItemId::by_name) {
                    self.book.open(i);
                }
                self.open_screen(ScreenKind::Guide);
            }
            "hold" => {
                let Some(id) = self.rides.nearest(self.state.pos) else { return false };
                return self.open_hold(id);
            }
            "table" | "chest" | "furnace" => {
                let Some(kind) = self.target.and_then(|t| screen_of(t.id, t.block)) else { return false };
                self.open_screen(kind);
            }
            other => tracing::warn!("unknown screen '{other}' (inventory, creative, guide, hold, table, chest, furnace)"),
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
        SuggestContext { players: self.players.clone(), target: self.target.map(|t| t.block), role: self.role }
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
            let (st, mode) = (&self.settings, self.state.mode);
            let outs = if screen.kind == ScreenKind::Guide {
                self.book.handle(input, st, mode, self.started.elapsed().as_secs_f32(), ui.0, ui.1, ui.2)
            } else {
                screen.handle(input, st, &self.inv, mode, ui.0, ui.1, ui.2)
            };
            for o in outs {
                match o {
                    ScreenOut::Inv(a) => self.inv_do(a),
                    ScreenOut::Close => self.close_screen(),
                    ScreenOut::Switch(kind) => self.open_screen(kind),
                    ScreenOut::LookUp(item) => {
                        if let Some(i) = item {
                            self.book.open(i);
                        }
                        self.open_screen(ScreenKind::Guide);
                    }
                }
            }
        }
        let controls = controls && !console_was_open && self.screen.is_none();
        self.show_players = controls && input.action_held(&self.settings, Action::PlayerList);
        if controls {
            self.handle_actions(input);
        }

        // Before the key that fires it is told of, or it would fire as it was.
        self.work_cannon(dt, input, controls);
        // A cannon has a zoom of its own.
        let zoom = controls && self.gunner.is_none() && input.action_held(&self.settings, Action::Zoom);
        self.zoom += (zoom as u8 as f64 - self.zoom) * (1.0 - (-dt as f64 * 14.0).exp());
        self.simulate(dt as f64, input, controls);
        self.rides.update(dt);
        if let Some(g) = &self.gunner {
            self.rides.point(g.id, g.barrel());
        }
        // Whoever sits in something goes where it's shown to go.
        if let Some(at) = self.state.ride.and_then(|s| self.rides.seat(s)) {
            (self.state.pos, self.prev_state.pos) = (at, at);
        }
        self.work_sight(dt);
        self.rides.smoke(dt, &mut self.particles, &self.art);
        self.rides.spray(dt, &self.world, &mut self.particles, &self.art);
        self.update_target();
        self.wires.update(&self.world, self.state.pos, self.inv.held().map(|s| s.item));
        if self.wires.point(self.electric()) {
            self.conn.send(ClientMsg::Watch(self.wires.watched()));
        }
        self.break_cooldown = (self.break_cooldown - dt).max(0.0);
        if controls && !self.state.is_spectator() && self.gunner.is_none() {
            self.handle_edits(dt, input, &mut changes);
        } else {
            self.stop_digging();
        }
        self.items.update(dt);
        self.creatures.update(dt);
        for (id, at) in self.rides.carried() {
            self.items.put(id, at);
            self.creatures.put(id, at);
        }
        let ease = 1.0 - (-dt * 0.5).exp();
        self.weather.rain += (self.weather_told.rain - self.weather.rain) * ease;
        self.weather.wind += (self.weather_told.wind - self.weather.wind) * ease;
        for c in &changes.chunks {
            self.waters.relight(IVec2::new(c.0.x, c.0.z));
        }
        self.waters.update(dt, &self.world);
        self.moving.update(dt, &self.world, self.state.pos, self.weather.wind, &mut self.particles, &self.art);
        let splashes = self.waters.splashes(self.state.pos, 40.0);
        // Wide falls share out what a narrow one makes.
        let share = (60.0 / splashes.len().max(1) as f32).min(1.0);
        for s in splashes {
            self.particles.splash(s.at, s.drop, dt, share, &self.art);
        }
        self.step_lag *= (-dt as f64 * 13.0).exp();
        if let Some(far) = &mut self.far {
            far.update(self.state.pos, reach_of(self.view), |news| match news {
                FarNews::Made(c, mesh) => renderer.upload_far(c, &mesh),
                FarNews::Gone(c) => renderer.remove_far(c),
                FarNews::Land(_) => {}
            });
        }
        let land = self.far.as_ref().and_then(|f| f.land()).map(|l| &**l);
        if let Some(land) = land.filter(|_| !self.state.is_spectator()) {
            self.guide.update(land, self.state.pos);
        }
        let turn = self.time.day_fraction(self.time_at.elapsed().as_secs_f64()) as f32 * std::f32::consts::TAU;
        let night = 1.0 - smoothstep(-0.15, 0.15, turn.sin());
        self.ambience.update(dt, self.state.pos + DVec3::Y * 1.6, land, self.stony.as_ref(), night, self.weather.rain, &self.world, &mut self.particles, &self.art);
        self.flames.burn(dt, self.state.pos, &mut self.particles, &self.art);
        self.particles.update(dt, &self.world);

        for c in changes.chunks {
            if self.world.has_chunk(c) {
                self.dirty.insert(c);
            }
        }
        self.schedule_meshes(renderer);
        self.ready.update(dt, self.view, self.player_chunk());
        let now = Instant::now();
        while self.toasts.front().is_some_and(|(_, t)| now - *t > TOAST_TIME) {
            self.toasts.pop_front();
        }
        let digs = &self.others_digs;
        self.others.update(dt, |id| digs.contains_key(&id), |seat| self.rides.seat(seat));
        self.place_camera();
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
        let open_guide = input.action_pressed(st, Action::Guide);
        let drop = input.action_pressed(st, Action::Drop);
        if input.action_pressed(st, Action::GetOut) {
            self.get_out();
        }
        if input.action_pressed(&self.settings, Action::Jump) {
            self.check_fuel();
        }
        if toggle_spectator {
            self.send_command("spectator");
        }
        if self.state.mode == GameMode::Creative && toggle_fly {
            self.pending_fly_toggle = true;
        }
        if open_inventory {
            if let Some(seat) = self.state.ride {
                self.open_hold(seat.ride);
                return;
            }
            match self.state.mode {
                GameMode::Survival => self.open_screen(ScreenKind::Inventory),
                GameMode::Creative => self.open_screen(ScreenKind::Creative),
                GameMode::Spectator => {}
            }
            return;
        }
        if open_guide {
            self.open_screen(ScreenKind::Guide);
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

    /// What there is to say about the ride you're in, from the top down.
    /// `new`: how to work it, too.
    fn ride_lines(&self, id: EntityId, new: bool) -> Vec<(gui::Color, String)> {
        let keys = [Action::Jump, Action::Sneak, Action::Inventory, Action::GetOut].map(|a| self.settings.binding(a).label());
        let endless = self.state.mode == GameMode::Creative;
        let [jump, _, load, out] = &keys;
        // Falls don't hurt whoever can fly.
        let safe = endless || self.state.has_parachute;
        match self.rides.report {
            Some(RideReport::Cannon { aim, load: has, bag, locked }) => {
                let lit = self.rides.lit(id);
                let aim = self.gun().map_or(aim, |g| g.1);
                let on = if self.gunner.as_ref().is_some_and(|g| g.locked().is_some()) { "   On the beacon" } else { "" };
                let mut lines = vec![(gui::ACCENT, crate::sight::settings(aim) + on)];
                // This stays, for it isn't only of use at first.
                let lock = self.settings.binding(Action::LockCannon).label();
                lines.push(if locked { (gui::ACCENT, format!("Locked   {lock}: unlock")) } else { (gui::TEXT, format!("{lock}: lock it like this")) });
                if let (Some((.., path)), Some(sight)) = (self.gun(), &self.sight) {
                    lines.push(sight.say(path, if bag { "a bag" } else { "you" }));
                }
                let dir = Camera { pos: DVec3::ZERO, yaw: self.yaw, pitch: self.pitch, fov_y: 1.0 }.forward();
                if on.is_empty() && self.sight.as_ref().is_some_and(|s| s.shut(dir)) {
                    lines.push((gui::WARN, "Something is in the way of that beacon, or it's too far off".into()));
                }
                match has {
                    _ if endless => {}
                    Load::Powder(n) if n < takes_powder(aim.power) => lines.push((gui::WARN, format!("Needs {} powder, and has {n}", takes_powder(aim.power)))),
                    Load::Powder(_) => {}
                    Load::Charge { has, level } => {
                        let (needs, holds) = (takes_charge(aim.power), oc_core::cannon::holds());
                        let enough = has >= needs;
                        let goes_in = power::rating("electric_cannon").map_or(0.0, |r| r.watts) * level.unwrap_or(0.0);
                        let more = match level {
                            _ if has >= holds => String::new(),
                            None => ". Run a wire up to it".into(),
                            Some(_) if goes_in < 0.5 => ". There's no power on its wire".into(),
                            Some(_) => format!(", {} going in", power::watts(goes_in)),
                        };
                        let what = if enough { format!("Has {:.0} of {holds:.0} Wh", has.floor()) } else { format!("Needs {:.0} Wh, and has {:.0}", needs.ceil(), has.floor()) };
                        lines.push((if enough { gui::MUTED } else { gui::WARN }, what + &more));
                    }
                }
                if !bag && !safe {
                    lines.push((gui::WARN, "You have no parachute".into()));
                }
                if new {
                    let aims = [Action::Forward, Action::Left, Action::Back, Action::Right].map(|a| self.settings.binding(a).label()).join(" ");
                    let fuse = if lit { "stop" } else { "fire" };
                    let [zoom, round] = [Action::Zoom, Action::Sneak].map(|a| self.settings.binding(a).label());
                    lines.push((gui::MUTED, format!("Mouse: aim   Wheel or 0-9: power   {aims}: move the ring   {zoom}: zoom")));
                    lines.push((gui::MUTED, format!("{round}: look round   {jump}: {fuse}   {load}: load   {out}: get out")));
                }
                lines
            }
            Some(RideReport::Shot { over }) => match over {
                _ if self.state.has_parachute => vec![(gui::ACCENT, format!("{jump}: open your parachute"))],
                _ if !safe => vec![(gui::WARN, "You have no parachute".into())],
                true => vec![(gui::TEXT, "On your way down".into())],
                false => vec![(gui::TEXT, "On your way up".into())],
            },
            Some(RideReport::Lift { .. }) => self.rides.say_lift(id, &keys).unwrap_or_default(),
            Some(RideReport::Skiff { .. }) => {
                let steer = [Action::Forward, Action::Left, Action::Back, Action::Right].map(|a| self.settings.binding(a).label()).join(" ");
                let [up, down, _, out] = keys;
                let helm = self.state.ride.is_some_and(|s| s.place == 0);
                let mut lines = self.rides.say_skiff(id, endless, self.yaw, helm, &[steer, up, down, out]).unwrap_or_default();
                if !new {
                    lines.pop();
                }
                lines
            }
            _ => self.rides.say(id, endless, &keys).into_iter().flatten().take(1 + new as usize).collect(),
        }
    }

    /// Draws how much power the cannon you're at is set to, over its other
    /// lines: a bar, red as far as it hasn't got that much in it.
    fn draw_power(&self, ui: &mut UiBatch, (x, y): (f32, f32), s: f32) {
        let (Some((_, aim, _)), Some(RideReport::Cannon { load, .. })) = (self.gun(), self.rides.report) else { return };
        let enough = |p: u8| match load {
            _ if self.state.mode == GameMode::Creative => true,
            Load::Powder(n) => takes_powder(p) <= n,
            Load::Charge { has, .. } => takes_charge(p) <= has,
        };
        let has = (0..=FULL).rev().find(|p| enough(*p)).unwrap_or(0);
        let word = format!("Power {:>3}%", aim.power);
        let (long, gap) = ((FULL as f32 * s).round(), 6.0 * s);
        let tw = UiBatch::text_width(&word, s) + gap;
        let x = (x - (tw + long) / 2.0).round();
        ui.rect(x - 4.0 * s, y - 2.0 * s, tw + long + 8.0 * s, 12.0 * s, [0, 0, 0, 100]);
        ui.label(x, y, s, if aim.power > has { gui::WARN } else { gui::ACCENT }, &word);
        let (x, high) = (x + tw, (5.0 * s).round());
        let y = (y + 1.5 * s).round();
        let mut bar = |from: u8, to: u8, c: gui::Color| {
            if to > from {
                let (a, b) = ((from as f32 * s).round(), (to as f32 * s).round());
                ui.rect(x + a, y, b - a, high, c);
            }
        };
        bar(0, FULL, [255, 255, 255, 28]);
        bar(0, has, [255, 255, 255, 50]);
        bar(0, aim.power.min(has), gui::ACCENT);
        bar(has, aim.power, gui::ERROR);
        // A notch for each number key.
        for tenth in 1..10 {
            ui.rect((x + tenth as f32 * 10.0 * s).round(), y, (s * 0.5).round().max(1.0), high, [0, 0, 0, 120]);
        }
    }

    /// Gets out of what you're in. In mid-air that takes asking twice.
    fn get_out(&mut self) {
        if self.state.ride.is_none() {
            return;
        }
        if matches!(self.rides.report, Some(RideReport::Shot { .. })) {
            return;
        }
        if !self.rides.landed() && self.leaving.is_none_or(|t| t.elapsed() > TOAST_TIME) {
            self.leaving = Some(Instant::now());
            let key = self.settings.binding(Action::GetOut).label();
            self.toast(format!("You're in the air! Press {key} again to jump out"));
            return;
        }
        self.leaving = None;
        self.conn.send(ClientMsg::GetOut);
    }

    /// What to read the power of: the block pointed at, or the dock that a
    /// skiff pointed at stands on, which it hides.
    fn electric(&self) -> Option<(IVec3, BlockId)> {
        let dock = || {
            let id = self.craft.filter(|id| self.rides.kind(*id) == Some(RideKind::Skiff))?;
            let p = oc_core::skiff::docks(&self.world, self.rides.pose(id)?.pos).next()?;
            Some((p, self.world.block(p)?))
        };
        self.target.map(|t| (t.block, t.id)).or_else(dock)
    }

    /// Says why the fire won't light.
    fn check_fuel(&mut self) {
        if self.state.ride.is_some() && self.state.mode == GameMode::Survival && self.rides.spent() {
            let key = self.settings.binding(Action::Inventory).label();
            self.toast(format!("There's nothing to burn: press {key} and put in some coal"));
        }
    }

    /// Opens what goes along in a ride. False if there's nothing like that.
    fn open_hold(&mut self, id: EntityId) -> bool {
        let Some(kind) = self.rides.kind(id).filter(|k| k.def().hold > 0) else { return false };
        self.open_screen(ScreenKind::Hold(id, kind));
        true
    }

    /// The cannon you're at: which, how it's set, and where its shot goes.
    fn gun(&self) -> Option<(EntityId, Aim, Path)> {
        let id = self.state.ride?.ride;
        let Some(RideReport::Cannon { aim, .. }) = self.rides.report else { return None };
        self.rides.kind(id)?.is_cannon().then_some(())?;
        // As you have it, which the server may not know of yet.
        let aim = self.gunner.as_ref().filter(|g| g.id == id).map_or(aim, Gunner::aim);
        Some((id, aim, aim.path(self.rides.pose(id)?.pos)))
    }

    /// Aims the cannon you're at.
    fn work_cannon(&mut self, dt: f32, input: &Input, controls: bool) {
        let (Some((id, _, _)), Some(RideReport::Cannon { aim: told, locked, .. })) = (self.gun(), self.rides.report) else {
            self.gunner = None;
            return;
        };
        let st = &self.settings;
        let mut work = Work::default();
        if controls {
            let held = |a: Action| input.action_held(st, a);
            let way = |a, b| held(a) as i8 as f64 - held(b) as i8 as f64;
            work = Work {
                push: [way(Action::Right, Action::Left), way(Action::Forward, Action::Back)],
                wheel: input.clicks as f64,
                swipe: input.swipe as f64 / SWIPE,
                // 1 to 9 are tenths, and 0 comes after those.
                power: DIGITS.iter().chain(&[KeyCode::Digit0]).position(|k| input.pressed(*k)).map(|i| (i as u8 + 1) * 10),
                look_round: held(Action::Sneak),
                zoom: held(Action::Use) || held(Action::Zoom),
                settle: input.action_pressed(st, Action::Jump) || input.action_pressed(st, Action::LockCannon),
                over: None,
            };
            for (key, out) in [(Action::ZoomIn, false), (Action::ZoomOut, true)] {
                if input.action_pressed(st, key)
                    && let Some(sight) = &mut self.sight
                {
                    sight.zoom(out);
                }
            }
        }
        let foot = self.rides.pose(id).map_or(0.0, |p| p.pos.y);
        let up = self.sight.as_ref().and_then(Sight::ends_at).map_or(0.0, |y| y - foot);
        work.over = self.sight.as_ref().and_then(Sight::over);
        let still = locked || self.rides.lit(id);
        let g = match &mut self.gunner {
            Some(g) if g.id == id => g,
            g => g.insert(Gunner::new(id, told)),
        };
        if let Some(aim) = g.update(dt as f64, work, told, still, up, self.sight.as_ref().map_or(&[], Sight::locks)) {
            self.conn.send(ClientMsg::Aim(aim));
        }
        if controls && input.action_pressed(&self.settings, Action::LockCannon) {
            self.conn.send(ClientMsg::LockAim(!locked));
        }
        (self.yaw, self.pitch) = g.view();
    }

    /// Follows the shot of the cannon you're at.
    fn work_sight(&mut self, dt: f32) {
        let Some((id, _, path)) = self.gun() else { return };
        let Some(foot) = self.rides.pose(id).map(|p| p.pos) else { return };
        self.open_sight();
        if let Some(sight) = &mut self.sight {
            sight.update(dt, foot, path, &self.world, view_of(&self.settings));
        }
    }

    fn open_sight(&mut self) -> &mut Sight {
        self.sight.get_or_insert_with(|| {
            let mut sight = Sight::new(self.seed, self.old_columns.clone(), &self.art);
            for (at, data) in &self.old_looks {
                sight.learn(*at, Arc::clone(data));
            }
            sight
        })
    }

    /// Gets into the nearest ride (for captures). True once you're in it.
    pub fn board_nearest(&mut self) -> bool {
        if self.state.ride.is_none()
            && let Some(id) = self.rides.nearest(self.state.pos)
        {
            self.conn.send(ClientMsg::Tend { id });
        }
        self.state.ride.is_some()
    }

    /// Whether the ride you're in has its fire lit.
    pub fn fire_lit(&self) -> bool {
        self.state.ride.is_some_and(|s| self.rides.fire(s.ride).is_some())
    }

    /// Settles where this frame is seen from.
    fn place_camera(&mut self) -> Shot {
        let now = Instant::now();
        let dt = (now - self.last_frame).as_secs_f32().clamp(1e-4, 0.1);
        self.last_frame = now;
        let alpha = (self.accumulator / physics::DT).clamp(0.0, 1.0);
        let pos = self.prev_state.pos.lerp(self.state.pos, alpha) - DVec3::Y * self.step_lag;
        let eye = pos + DVec3::Y * self.state.eye_height();
        let spectator = self.state.is_spectator();
        let fov = self.settings.fov.to_radians();
        let fov = closer(self.gunner.as_ref().map_or(fov, |g| g.fov(fov)), self.nearer());
        let mut view = self.rig.update(dt as f64, eye, self.yaw, self.pitch, fov, &self.world, !spectator);
        // At a cannon you look over its barrel, if there's room.
        if self.rig.mode == CameraMode::FirstPerson
            && let Some(at) = self.gunner.as_ref().and_then(|g| Some(g.eye(self.rides.pose(g.id)?.pos)))
            && self.world.block(at.floor().as_ivec3()).is_none_or(|b| !b.def().solid)
        {
            view.camera.pos = at;
        }
        let shot = Shot { view, dt, pos, eye };
        self.shot = Some(shot);
        shot
    }

    pub fn frame<'a>(&'a mut self, ui: &'a UiBatch) -> FrameInput<'a> {
        let Shot { view, dt, pos, eye } = match self.shot {
            Some(s) => s,
            None => self.place_camera(),
        };
        let cam = view.camera;
        let spectator = self.state.is_spectator();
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
        self.ambience.draw(&mut self.models, &self.art, &self.world, cam.pos);
        self.creatures.draw(&mut self.models, &self.art, &self.world, cam.pos, self.started.elapsed().as_secs_f32());
        if let Some(d) = self.dig {
            push_crack(&mut self.models, &self.art, d.pos.as_dvec3(), (d.progress * 10.0).clamp(0.0, 9.0) as u8, cam.pos);
        }
        for &(p, stage) in self.others_digs.values() {
            if self.dig.is_none_or(|d| d.pos != p) {
                push_crack(&mut self.models, &self.art, p.as_dvec3(), stage, cam.pos);
            }
        }

        // The body (or, in first person, just its shadow) and the arm.
        let held_stack = self.inv.held();
        // Both hands are on the lines under a parachute.
        let held = if self.state.parachuting { Held::Empty } else { Held::of(held_stack.as_ref(), &self.art) };
        let pose = self.anim.pose(self.yaw, self.pitch);
        let mut hand = eye;
        if !spectator {
            let light = crate::fx::light_at(&self.world, pos + DVec3::Y * 1.2);
            let feet_rel = (pos - cam.pos).as_vec3();
            let body_hand = body::push_body(&mut self.models, &self.art, &pose, feet_rel, light, self.art.skin as u32, held, view.body_visible);
            hand = cam.pos + body_hand.as_dvec3();
            let near = self.rig.mode == CameraMode::FirstPerson;
            // In first person it hangs the way you look.
            let yaw = if near { self.yaw } else { pose.body_yaw };
            body::push_parachute(&mut self.models, &self.art, yaw, feet_rel, pose.lines, near, light, pose.chute, pose.time);
            if self.rig.mode == CameraMode::FirstPerson && !self.hud_hidden && !self.state.parachuting && self.gunner.is_none() {
                let light = crate::fx::light_at(&self.world, eye);
                let vm_hand = body::push_viewmodel(&mut self.models, &self.art, &pose, cam.forward(), cam.fov_y, light, self.art.skin as u32, held);
                hand = cam.pos + vm_hand.as_dvec3();
            }
        }
        let torch = held_stack.and_then(|s| s.item.shown_block()) == Some(oc_core::blocks::TORCH);
        self.flames.held.clear();
        // Nothing burns in bad air.
        let foul = oc_core::place::foul_air(&self.world, eye.floor().as_ivec3());
        if torch && !foul && view.body_visible && !spectator && !self.state.parachuting {
            self.flames.held.push(hand);
        }
        self.others.draw(&mut self.models, &self.art, &self.world, cam.pos, &mut self.flames.held);
        let mine = self.gunner.as_ref().filter(|_| !view.body_visible).map(|g| g.id);
        self.rides.draw(&mut self.models, &self.art, &self.world, cam.pos, mine, self.started.elapsed().as_secs_f32(), &mut self.flames.held);
        if let Some((p, _)) = self.in_the_way.filter(|(_, since)| since.elapsed() < IN_THE_WAY) {
            crate::rides::push_mark(&mut self.models, &self.art, (p.as_dvec3() - cam.pos).as_vec3());
        }
        self.wires.draw(&mut self.models, &self.art, &self.world, cam.pos, hand);
        self.creatures.cast(&mut self.models, cam.pos);
        let fire = self.state.ride.and_then(|s| self.rides.fire(s.ride));
        let held_light = held_stack
            .and_then(|s| s.item.shown_block())
            .filter(|b| !(foul && b.burn().is_some()))
            .map(|b| b.def().emission)
            .filter(|e| e.iter().any(|&c| c > 0))
            .map(|emission| HeldLight { emission, pos: camera::open_point(&self.world, eye, hand) })
            // Or else the fire over your head.
            .or(fire.map(|pos| HeldLight { emission: oc_core::blocks::TORCH.def().emission, pos }));
        let mut sky = sky_params(
            day,
            self.time.moon_phase(self.time_at.elapsed().as_secs_f64()) as f32,
            self.view,
            underwater,
            self.started.elapsed().as_secs_f32(),
            self.settings.brightness,
        );
        place_sky(&mut sky, cam.pos.y, self.weather);
        if !underwater {
            let crate::ambience::Air { tint, clear, dull, open } = self.ambience.air();
            sky.horizon *= tint;
            sky.zenith *= tint.lerp(Vec3::ONE, 0.5 * (1.0 - dull));
            sky.fog_end *= clear;
            sky.fog_start *= clear.min(1.0);
            sky.fog_low *= open;
            sky.overcast = sky.overcast.max(dull);
            if self.world.block(cam.pos.floor().as_ivec3()) == Some(oc_core::blocks::BAD_AIR) {
                // You see that you're in it.
                sky.horizon = sky.horizon * Vec3::new(0.26, 0.20, 0.10) + Vec3::new(0.012, 0.008, 0.003);
                sky.zenith = sky.horizon;
                (sky.fog_start, sky.fog_end, sky.fog_low) = (3.0, 46.0, 0.0);
            }
        }
        FrameInput {
            far: self.far.as_ref().and_then(|f| f.land()).map(|l| &**l),
            loaded: self.ready.reach(self.view),
            chart: self.gunner.as_ref().and(self.sight.as_ref()).map(Sight::picture),
            camera: cam,
            sky,
            selection: if self.state.is_spectator() || self.hud_hidden {
                None
            } else {
                self.target.map(|t| {
                    let boxes = t.id.boxes_at(|d| self.world.block(t.block + d).unwrap_or(AIR));
                    let (min, max) = match t.id.def().shape {
                        s @ oc_core::block::Shape::WallTorch(_) => s.bounds(),
                        _ => oc_core::block::bounds_of(&boxes),
                    };
                    Selection { origin: t.block.as_dvec3(), min, max }
                })
            },
            world: Some(&self.world),
            water: Some(&self.waters),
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
                ServerMsg::Welcome { player, seed, state, yaw, pitch, view, time, role, old } => {
                    self.role = role;
                    self.stony = Some(Stony::new(seed));
                    self.seed = seed;
                    self.old_columns = old.as_ref().map(|o| o.columns.clone()).unwrap_or_default();
                    self.far = Some(FarWatch::new(seed, old.map(|o| *o).unwrap_or_default(), self.workers.table()));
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
                ServerMsg::OldLook { at, data, left } => {
                    if let Some(far) = &self.far {
                        far.old_look(at, Arc::clone(&data), left);
                    }
                    if let Some(sight) = &mut self.sight {
                        sight.learn(at, Arc::clone(&data));
                    }
                    self.old_looks.push((at, data));
                }
                ServerMsg::UnloadChunk { pos } => self.unload_chunk(pos, renderer),
                ServerMsg::BlockUpdates(updates) => {
                    for (p, b) in updates {
                        self.server_block(p, b, changes);
                    }
                }
                ServerMsg::Water(surfaces) => {
                    for s in surfaces {
                        self.waters.touch(IVec3::new(s.x, s.bed, s.z));
                        self.world.water.set(s);
                    }
                }
                ServerMsg::HeightUpdates { pos, cells } => {
                    for (cell, top, bottom) in cells {
                        let (x, z) = ((cell as i32) & 31, (cell as i32) >> 5);
                        self.world.set_column_span(pos, pos.0.x * 32 + x, pos.0.y * 32 + z, (top, bottom), changes);
                    }
                }
                ServerMsg::EditAck { seq, ok } => {
                    self.wires.answered(seq, ok);
                    self.edit_ack(seq, ok, changes);
                }
                ServerMsg::Spans { hung, cut } => self.wires.changed(hung, &cut),
                ServerMsg::Power(reading) => self.wires.told(*reading),
                ServerMsg::PlayerState { ack, state, teleport } => self.reconcile(ack, state, teleport),
                ServerMsg::Time(t) => self.set_time(t),
                ServerMsg::Chat { kind, text } => self.console.push(kind, text),
                ServerMsg::PlayerList(names) => self.players = names,
                ServerMsg::Inventory { ack, inv } => self.receive_inventory(ack, *inv),
                ServerMsg::EntitySpawn { id, kind: EntityKind::Item(stack), pos, .. } => self.items.spawn(id, stack, pos),
                ServerMsg::EntitySpawn { id, kind: EntityKind::Bag { chest }, pos, .. } => self.creatures.spawn_bag(id, pos, chest),
                ServerMsg::EntitySpawn { id, kind: EntityKind::Animal { kind, young, shorn }, pos, .. } => {
                    self.creatures.spawn_animal(id, pos, kind, young, shorn)
                }
                ServerMsg::EntitySpawn { id, kind: EntityKind::Ride { kind, yaw, pitch, lit, bag, winch }, pos, .. } => self.rides.spawn(id, kind, RidePose { pos, yaw, pitch }, lit, bag, winch),
                ServerMsg::Loads { ride, loads } => self.rides.load(ride, loads),
                ServerMsg::InTheWay(p) => self.in_the_way = Some((p, Instant::now())),
                ServerMsg::RideMoves { tick, moves } => self.rides.moved(tick, moves),
                ServerMsg::Riding(now) => {
                    let had = self.rides.report.replace(now);
                    if let (Some(RideReport::Balloon { fuel: had, .. }), RideReport::Balloon { fuel, landed: false }) = (had, now)
                        && had > 0.0
                        && fuel <= 0.0
                        && self.state.mode == GameMode::Survival
                    {
                        self.toast("That was the last of the fuel");
                    }
                    if let (Some(RideReport::Skiff { has: had, .. }), RideReport::Skiff { has, down: false, .. }) = (had, now)
                        && had > 0.0
                        && has <= 0.0
                        && self.state.mode == GameMode::Survival
                    {
                        self.toast("The battery is flat");
                    }
                }
                ServerMsg::Bang { pos, along, electric } => self.particles.bang(pos, along, electric, &self.art),
                ServerMsg::Beacons(surveys) => self.open_sight().told(surveys),
                ServerMsg::Lost(places) => self.lost = places,
                ServerMsg::EntityMoves(moves) => {
                    for (id, pos) in moves {
                        self.items.moved(id, pos);
                        self.creatures.moved(id, pos);
                    }
                }
                ServerMsg::EntityRemove { id, collector } => {
                    self.creatures.remove(id);
                    self.rides.remove(id);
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
                ServerMsg::EntityHurt { id, died } => self.creatures.hurt(id, died),
                ServerMsg::Weather(w) => {
                    // Whatever it's doing when you arrive, it's doing already.
                    if !self.ever_ready {
                        self.weather = w;
                    }
                    self.weather_told = w;
                }
                ServerMsg::Furnace(f) => self.furnace = f,
                ServerMsg::Found(items) => {
                    if self.book.learn(items) {
                        self.toast(format!("Press {} to read about what you find", self.settings.binding(Action::Guide).label()));
                    }
                }
                ServerMsg::Vitals(v) => self.you.set_vitals(v),
                ServerMsg::Died { reason } => {
                    self.screen = None;
                    self.you.died = Some((Instant::now(), reason));
                }
                ServerMsg::Falling(falls) => self.moving.fall(falls),
                ServerMsg::Rubble(pieces) => self.moving.tumble(pieces),
                ServerMsg::Creak(cells) => {
                    for p in cells.into_iter().take(12) {
                        if let Some(b) = self.world.block(p).filter(|b| !b.is_air()) {
                            self.particles.chips(p, IVec3::NEG_Y, b, &self.art);
                        }
                    }
                }
                ServerMsg::Role(role) => {
                    if self.joined && role != self.role {
                        self.toast(match role {
                            Role::Player => "You can no longer use most commands",
                            Role::Trusted => "You can use commands now",
                            Role::Owner => "You're an owner of this server now",
                        });
                    }
                    self.role = role;
                }
                ServerMsg::View(view) => self.view = view,
                ServerMsg::BodySpawn { id, name, held, pose } => self.others.spawn(id, name, held, pose),
                ServerMsg::BodyMoves(moves) => moves.into_iter().for_each(|(id, pose)| self.others.moved(id, pose)),
                ServerMsg::BodyHeld { id, held } => self.others.holds(id, held),
                ServerMsg::BodySwing { id } => self.others.swing(id),
                ServerMsg::BodyHurt { id } => self.others.hurt(id),
                ServerMsg::BodyGone { id } => self.others.gone(id),
                ServerMsg::Disconnect { reason } => {
                    // The first one says why; others only say that it happened.
                    self.disconnected.get_or_insert(reason);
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
        self.ready.meshed.remove(&pos);
        self.waters.look(IVec2::new(pos.0.x, pos.0.z));
        self.moving.forget(pos);
        self.flames.forget(pos);
        self.dirty.remove(&pos);
        self.urgent.remove(&pos);
        let col = pos.column();
        if let Some(n) = self.column_refs.get_mut(&col) {
            *n -= 1;
            if *n == 0 {
                self.column_refs.remove(&col);
                self.world.remove_column(col);
                let over = col.0;
                if (0..2).all(|layer| !self.world.columns.contains_key(&ColumnPos(over, layer))) {
                    self.world.water.forget(over);
                }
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
                        self.ready.meshed.insert(pos);
                        renderer.upload_mesh(pos, &mesh);
                        self.flames.set(pos, &mesh.emitters);
                        let base = pos.origin();
                        self.moving.set_wheels(pos, mesh.turners.iter().map(|&t| base + unpack_emitter(t).0).collect());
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
        // What's right around you goes first. Whoever flies fast is far ahead
        // of the rest, and stays where they are till there's land there.
        let here = ChunkPos::from_block(self.state.pos.floor().as_ivec3());
        let mut first = 0;
        for i in 0..self.prepared.len() {
            if (self.prepared[i].pos.0 - here.0).abs().max_element() <= 1 {
                self.prepared.swap(first, i);
                first += 1;
            }
        }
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
            self.waters.look(IVec2::new(p.pos.0.x, p.pos.0.z));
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
            if held(Action::Jump) || self.pending_jump {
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
        self.pending_jump = false;
        if std::mem::take(&mut self.pending_fly_toggle) {
            cmd.buttons |= buttons::TOGGLE_FLY;
        }
        cmd
    }

    fn simulate(&mut self, dt: f64, input: &Input, controls: bool) {
        // However short a tap, and however long a frame, it counts: it may be
        // for a parachute.
        self.pending_jump = controls && (self.pending_jump || input.action_pressed(&self.settings, Action::Jump));
        // Whoever rides can do without the ground. A shot flies faster than
        // that loads.
        if !self.terrain_ready() && (self.state.ride.is_none() || !self.joined) {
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
        if server.ride != self.state.ride {
            (self.aboard, self.leaving) = (server.ride.map(|_| Instant::now()), None);
            // News of the one you're in may well come before you're in it.
            if server.ride.is_none() {
                self.rides.report = None;
            }
        }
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
        // Whoever rides moves nothing by themselves: there's nothing to replay.
        if server.ride.is_some() {
            let at = self.state.pos;
            self.state = PlayerState { pos: at, ..server };
            self.history.clear();
            return;
        }
        // What you carry and the wind are only the server's to say.
        (self.state.has_parachute, self.state.wind, self.state.heavy) = (server.has_parachute, server.wind, server.heavy);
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
        // The two sides see running water and gusts of wind at slightly
        // different moments; only a real difference is worth a correction.
        let adrift = server.in_water || predicted.in_water || server.parachuting || predicted.parachuting;
        if adrift && predicted.close_enough(&server) {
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

    /// Direction from the eyes to what the crosshair is on.
    fn aim(&self) -> DVec3 {
        match (self.rig.mode, &self.shot) {
            (CameraMode::Shoulder, Some(Shot { view: camera::View { camera: cam, .. }, .. })) => {
                camera::aim_dir(&self.world, self.state.eye(), cam.pos, cam.forward().as_dvec3(), |b| b.def().selectable)
            }
            _ => camera::look_dir(self.yaw, self.pitch),
        }
    }

    /// Falling with nothing to slow it (for captures).
    pub fn falling(&self) -> bool {
        !self.state.on_ground && !self.state.parachuting && self.state.vel.y < -4.0
    }

    fn update_target(&mut self) {
        self.beast = None;
        self.craft = None;
        if !self.terrain_ready() || self.state.is_spectator() {
            self.target = None;
            return;
        }
        let eye = self.state.eye();
        let dir = self.aim();
        // Lily pads are set down on water.
        let pad = self.inv.held().and_then(|s| s.item.block()) == Some(LILY_PAD);
        self.target = raycast(&self.world, eye, dir, REACH, |b| b.def().selectable || pad && b.holds_water() && b.is_water());
        // An animal in the way takes over.
        let reach = self.target.map_or(ARM, |t| t.distance.min(ARM));
        let beast = self.creatures.aimed_at(eye, dir, reach);
        let craft = self.rides.aimed_at(eye, dir, reach, self.state.ride.map(|s| s.ride));
        match (beast, craft) {
            (Some((id, d)), c) if c.is_none_or(|(_, far)| d <= far) => self.beast = Some(id),
            (_, Some((id, _))) => self.craft = Some(id),
            _ => return,
        }
        self.target = None;
    }

    fn handle_hotbar(&mut self, input: &Input) {
        // At a cannon they set its power.
        if self.gun().is_some() {
            return;
        }
        let mut selected = self.inv.selected as i32;
        for (i, k) in DIGITS.iter().enumerate() {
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
        let half = place::broken_with(&self.world, hit.block);
        for p in std::iter::once(hit.block).chain(half) {
            self.predict_edit(seq, p, AIR, changes);
        }
        self.conn.send(ClientMsg::BreakBlock { seq, pos: hit.block });
        if self.state.mode == GameMode::Survival && hit.id.def().hardness > 0.0 && self.inv.held_tool().is_some() {
            self.predict_inv(seq, InvOp::Damage);
            if let Some(s) = self.inv.held().filter(|s| s.is_flat()) {
                self.toast(format!("Your {} is flat", s.item.def().display.to_lowercase()));
            }
        }
        self.particles.burst(hit.block, hit.id, &self.art);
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
        let fire = input.action_pressed(st, Action::FireBag);
        let sneaking = input.action_held(st, Action::Sneak);
        if attack && !self.state.is_spectator() {
            self.anim.swing();
        }
        if let Some(id) = self.beast {
            self.stop_digging();
            if attack {
                self.conn.send(ClientMsg::Strike { id });
            } else if use_ && self.offers(id) {
                self.conn.send(ClientMsg::Tend { id });
                self.anim.swing();
            }
            return;
        }
        if let Some(id) = self.craft {
            self.stop_digging();
            if fire && self.rides.has_bag(id) {
                self.conn.send(ClientMsg::Light { id });
            } else if attack {
                self.conn.send(ClientMsg::Strike { id });
            } else if use_ && (sneaking || self.rides.kind(id).is_some_and(|k| k.def().seats.is_empty())) {
                self.open_hold(id);
            } else if use_ {
                self.conn.send(ClientMsg::Tend { id });
            }
            return;
        }
        if use_ && !sneaking && self.hang_wire() {
            self.last_place = Some(now);
            return;
        }
        if use_ && !sneaking && self.use_target(changes) {
            self.last_place = Some(now);
            return;
        }
        if use_ && let Some(full) = self.inv.held().and_then(|s| s.item.bucket()) {
            self.use_bucket(full);
            return;
        }
        if use_ && let Some(kind) = self.inv.held().and_then(|s| RideKind::of(s.item)) {
            self.put_down(kind);
            return;
        }
        // Eating, unless what you hold can be planted here.
        if use_
            && self.state.mode == GameMode::Survival
            && self.inv.held().is_some_and(|s| s.item.food().is_some())
            && self.placement().is_none()
        {
            if self.you.vitals.food < oc_protocol::Vitals::MAX {
                self.inv_do(InvAction::Eat);
                self.anim.swing();
            } else {
                self.toast("You're full");
            }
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
                    if self.dig.is_none_or(|d| d.pos != hit.block) {
                        self.stop_digging();
                        self.dig = Some(Dig { pos: hit.block, progress: 0.0 });
                        self.chip_timer = 0.0;
                        self.conn.send(ClientMsg::StartDig { pos: hit.block });
                    }
                    let need = item::break_time(hit.id, self.inv.held_tool()).unwrap_or(f32::INFINITY);
                    self.anim.swing();
                    let dig = self.dig.as_mut().unwrap();
                    dig.progress += dt / need.max(1e-3);
                    self.chip_timer -= dt;
                    if self.chip_timer <= 0.0 {
                        self.chip_timer = 0.16;
                        self.particles.chips(hit.block, hit.normal, hit.id, &self.art);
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
            if let Some(cells) = self.placement() {
                let seq = self.next_seq();
                for (p, b) in cells {
                    self.predict_edit(seq, p, b, changes);
                }
                self.predict_inv(seq, InvOp::Consume);
                self.conn.send(ClientMsg::PlaceBlock { seq, hit: hit.block, normal: hit.normal, look: side_from_yaw(self.yaw) });
                self.anim.swing();
            }
        } else if pick && let Some(item) = ItemId::for_block(hit.id.family()) {
            match self.state.mode {
                GameMode::Creative => self.inv_do(InvAction::CreativePick { item }),
                _ => self.inv_do(InvAction::Pick { item }),
            }
        }
    }

    /// Ties the wire you hold to the insulator in view. The server hangs it
    /// once it has both ends.
    fn hang_wire(&mut self) -> bool {
        let Some(hit) = self.target.filter(|h| h.id.family() == INSULATOR) else { return false };
        if self.inv.held().map(|s| s.item) != ItemId::by_name("wire") {
            return false;
        }
        let seq = self.next_seq();
        match self.wires.use_on(hit.block, seq) {
            Some((from, to)) => drop(self.conn.send(ClientMsg::Hang { seq, from, to })),
            None if self.wires.hanging.is_some() => self.toast("Now use it on another insulator"),
            None => {}
        }
        self.anim.swing();
        true
    }

    /// The blocks that using what's held on the target would set down.
    fn placement(&self) -> Option<Vec<(IVec3, BlockId)>> {
        let hit = self.target?;
        let held = self.inv.held()?.item.block()?;
        place::plan(&self.world, held, hit.block, hit.normal, side_from_yaw(self.yaw))
            .filter(|cells| !cells.iter().any(|(p, b)| place::overlaps(&self.state, *p, *b)))
    }

    /// Dips the bucket into the water in view, or pours it out against a
    /// block. The server says how that went: it knows how much there is.
    fn use_bucket(&mut self, full: bool) {
        if self.state.is_spectator() || self.pending_bucket.is_some() {
            return;
        }
        let wet = |b: BlockId| b.is_water() && b != WATERFALL;
        let hit = if full {
            self.target
        } else {
            // Past the reeds and grass on the bank.
            let stops = |b: BlockId| wet(b) || b.def().selectable && b.def().shape != Shape::Cross;
            raycast(&self.world, self.state.eye(), self.aim(), REACH, stops).filter(|h| wet(h.id))
        };
        let Some(hit) = hit else { return };
        let seq = self.next_seq();
        self.pending_bucket = Some((seq, full));
        self.conn.send(ClientMsg::PlaceBlock { seq, hit: hit.block, normal: hit.normal, look: side_from_yaw(self.yaw) });
        self.anim.swing();
    }

    /// Puts down the ride you hold, where you look. The server does it, if
    /// there's room.
    fn put_down(&mut self, kind: RideKind) {
        let Some(hit) = self.target else { return };
        if kind.spot(&self.world, hit.block, hit.normal).is_none() {
            if kind == RideKind::Lift {
                self.toast(match hit.id {
                    LIFT_WINCH => "No room: it needs 3 by 3 blocks under the winch, and 4 down",
                    _ => "It hangs from a lift winch: use it on one",
                });
                return;
            }
            let (lo, hi) = kind.around(DVec3::ZERO);
            let (wide, high) = ((hi.x - lo.x).ceil(), hi.y.ceil());
            self.toast(format!("No room: {} needs {wide:.0} blocks each way and {high:.0} up", kind.a()));
            return;
        }
        let seq = self.next_seq();
        self.conn.send(ClientMsg::PlaceBlock { seq, hit: hit.block, normal: hit.normal, look: side_from_yaw(self.yaw) });
        self.anim.swing();
    }

    /// Whether what's held is anything to this animal.
    fn offers(&self, id: EntityId) -> bool {
        let (Some(held), Some((kind, young, shorn))) = (self.inv.held(), self.creatures.kind(id)) else { return false };
        let shears = held.item.tool().is_some_and(|t| t.kind == ToolKind::Shears);
        kind.eats(held.item) || shears && kind == Animal::Sheep && !young && !shorn
    }

    /// Uses the block in view, which beats placing against it. False when
    /// it's nothing to use.
    fn use_target(&mut self, changes: &mut LightChanges) -> bool {
        let Some(hit) = self.target else { return false };
        if let Some(kind) = screen_of(hit.id, hit.block) {
            self.open_screen(kind);
            return true;
        }
        let held = self.inv.held_tool().map(|t| t.kind);
        let tilled = if held == Some(ToolKind::Hoe) { place::tilled(&self.world, hit.block) } else { None };
        let relit = if held == Some(ToolKind::Lighter) { hit.id.relit() } else { None };
        let fills = place::fills(hit.id, self.inv.held().map(|s| s.item));
        if tilled.is_none() && relit.is_none() && !fills && !hit.id.usable() {
            return false;
        }
        let seq = self.next_seq();
        if let Some(soil) = tilled {
            self.predict_edit(seq, hit.block, soil, changes);
            self.predict_inv(seq, InvOp::Damage);
            self.particles.chips(hit.block, IVec3::Y, hit.id, &self.art);
        } else if let Some(lit) = relit {
            self.predict_edit(seq, hit.block, lit, changes);
            self.predict_inv(seq, InvOp::Damage);
            self.particles.kindle(light_of(hit.block, lit), true, &self.art);
        } else if let Some(tapped) = hit.id.tapped() {
            self.predict_edit(seq, hit.block, tapped, changes);
            self.particles.chips(hit.block, hit.normal, oc_core::blocks::AMBER_LEAVES, &self.art);
        } else if let Some(turned) = hit.id.toggled() {
            self.predict_edit(seq, hit.block, turned, changes);
            // Both halves of a door go together.
            if let Some((off, other)) = turned.other_half()
                && self.world.block(hit.block + off).is_some_and(|b| b.is_half_of(hit.id))
            {
                self.predict_edit(seq, hit.block + off, other, changes);
            }
        }
        self.conn.send(ClientMsg::Use { seq, pos: hit.block });
        self.anim.swing();
        true
    }

    fn predict_edit(&mut self, seq: u32, pos: IVec3, block: BlockId, changes: &mut LightChanges) {
        let old = self.world.block(pos).unwrap_or(AIR);
        self.world.set_block(pos, block, changes);
        self.waters.touch(pos);
        self.pending_edits.push_back(PendingEdit { seq, pos, old });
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
        if self.pending_edits.iter().any(|e| e.pos == pos) {
            self.server_blocks.insert(pos, block);
        } else if loose_water(block) && self.world.block(pos).is_some_and(|b| b != block && loose_water(b)) {
            // Nothing in the chunk's mesh looks any different.
            self.world.set_block(pos, block, &mut LightChanges::default());
            self.waters.touch(pos);
        } else if let Some(old) = self.world.set_block(pos, block, changes) {
            self.mark_urgent(pos);
            self.waters.touch(pos);
            // A light went out, or somebody else lit it.
            if let (Some(was), Some(now)) = (old.burn(), block.burn())
                && was != now
                && now != Burn::Low
                && old.family() == block.family()
            {
                self.particles.kindle(light_of(pos, block), now == Burn::Bright, &self.art);
            }
        }
    }

    fn edit_ack(&mut self, seq: u32, ok: bool, changes: &mut LightChanges) {
        if let Some((_, full)) = self.pending_bucket.take_if(|b| b.0 <= seq)
            && !ok
        {
            self.toast(if full { "There's no room for it here" } else { "Not enough water to fill it" });
        }
        while self.pending_edits.front().is_some_and(|e| e.seq <= seq) {
            let e = self.pending_edits.pop_front().unwrap();
            if self.pending_edits.iter().any(|later| later.pos == e.pos) {
                continue;
            }
            let refused = (!ok && e.seq == seq).then_some(e.old);
            if let Some(b) = self.server_blocks.remove(&e.pos).or(refused)
                && self.world.block(e.pos) != Some(b)
            {
                self.world.set_block(e.pos, b, changes);
                self.waters.touch(e.pos);
                self.mark_urgent(e.pos);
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
            self.ready.meshed.insert(pos);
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

        if let Some(shot) = &self.shot {
            self.others.names(ui, &shot.view.camera, &self.world, (s, w, h));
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

            // What can be done with the ride in view.
            let mut below = 0;
            if self.screen.is_none()
                && let Some(kind) = self.craft.and_then(|id| self.rides.kind(id))
            {
                let key = |a: Action| self.settings.binding(a).label();
                let use_ = key(Action::Use);
                let sneak = key(Action::Sneak);
                let mut lines = match kind {
                    RideKind::Bag => vec![format!("{use_}: open the bag")],
                    RideKind::Cannon | RideKind::ElectricCannon => {
                        let id = self.craft.unwrap_or_default();
                        let fire = match self.rides.lit(id) {
                            true => format!("{}: put it out", key(Action::FireBag)),
                            false => format!("{}: fire the bag in it", key(Action::FireBag)),
                        };
                        let fire = self.rides.has_bag(id).then_some(fire);
                        [Some(format!("{use_}: work the cannon")), fire, Some(format!("{sneak} + {use_}: load it"))].into_iter().flatten().collect()
                    }
                    RideKind::Lift => {
                        let way = if self.craft.is_some_and(|id| self.rides.sends_up(id)) { "up" } else { "down" };
                        vec![format!("{use_}: send it {way}"), format!("{sneak} + {use_}: cargo")]
                    }
                    RideKind::Skiff => vec![format!("{use_}: get on")],
                    _ => vec![format!("{use_}: get into the {}", kind.def().name), format!("{sneak} + {use_}: cargo")],
                };
                lines.push(match kind {
                    RideKind::Skiff => format!("{}: take it apart, and lose its charge", key(Action::Attack)),
                    _ => format!("{}: take it apart", key(Action::Attack)),
                });
                below = lines.len() - 1;
                for (i, text) in lines.iter().enumerate() {
                    let tw = UiBatch::text_width(text, s);
                    ui.label(((w - tw) / 2.0).round(), h / 2.0 + (14.0 + 11.0 * i as f32) * s, s, if i == 0 { gui::TEXT } else { gui::MUTED }, text);
                }
            }

            // And how anything electric in view is doing.
            if self.screen.is_none()
                && self.rig.mode != CameraMode::Front
                && let Some(lines) = self.electric().and_then(|(_, id)| self.wires.say(id))
            {
                crate::wires::panel(ui, &lines, self.wires.level(), below, s, w, h);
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
                crate::vitals_hud::bars(ui, &self.you.vitals, x0, y0 - pad, total, s, self.started.elapsed().as_secs_f32());
            }
            // How the ride you're in is doing, and for a while how to work it.
            if let (None, Some(seat)) = (&self.screen, self.state.ride) {
                let gunner = self.gunner.as_ref();
                let new = self.rides.report.is_none() || (self.rides.landed() && gunner.is_none()) || gunner.is_some_and(Gunner::looks_round) || self.aboard.is_some_and(|t| t.elapsed() < LEARNING);
                let mut lines = self.ride_lines(seat.ride, new);
                self.draw_power(ui, (w / 2.0, y0 - (36.0 + 12.0 * lines.len() as f32) * s), s);
                // From the bottom up, so that they stay where they are.
                lines.reverse();
                for (i, (colour, text)) in lines.iter().enumerate() {
                    let tw = UiBatch::text_width(text, s);
                    let y = y0 - (36.0 + 12.0 * i as f32) * s;
                    ui.rect((w - tw) / 2.0 - 4.0 * s, y - 2.0 * s, tw + 8.0 * s, 12.0 * s, [0, 0, 0, 100]);
                    ui.label((w - tw) / 2.0, y, s, *colour, text);
                }
                if let (Some((_, _, path)), Some(sight), Some(shot)) = (self.gun(), &self.sight, &self.shot) {
                    let locked = self.gunner.as_ref().and_then(Gunner::locked);
                    sight.draw(ui, path, locked, &shot.view.camera, (s, w, h));
                    sight.draw_map(ui, path, locked, &[Action::ZoomIn, Action::ZoomOut].map(|a| self.settings.binding(a).label()), (s, w, h));
                }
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
        if self.settings.show_guide && self.screen.is_none() {
            let land = self.far.as_ref().and_then(|f| f.land()).map(|l| &**l);
            self.guide.draw(ui, land, &self.lost, self.state.pos, self.yaw, s, w);
        }
        crate::vitals_hud::overlays(ui, &self.you, s, w, h);
        if let Some(screen) = &self.screen {
            if screen.kind == ScreenKind::Guide {
                self.book.draw(ui, self.state.mode, &self.art, cursor, self.started.elapsed().as_secs_f32(), s, w, h);
            } else {
                screen.draw(ui, &self.inv, &self.furnace, self.state.mode, &self.art, cursor, s, w, h);
            }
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
                match (self.state.in_water, self.state.parachuting) {
                    (true, _) => "swimming",
                    (_, true) => "parachuting",
                    _ => "",
                }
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
        lines.push(format!(
            "Weather: rain {:.2} wind {:.2}   {} animals   far land {}",
            self.weather.rain,
            self.weather.wind,
            self.creatures.len(),
            format_args!("{} chunks from {:.0}% of view", self.last_render.far_meshes, self.ready.share * 100.0)
        ));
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

/// Where the flame of the light at `pos` is.
fn light_of(pos: IVec3, b: BlockId) -> DVec3 {
    pos.as_dvec3() + b.def().shape.light_origin().as_dvec3()
}

/// The screen that using a block opens.
fn screen_of(b: BlockId, pos: IVec3) -> Option<ScreenKind> {
    match b {
        CRAFTING_TABLE => Some(ScreenKind::Table(pos)),
        b if b.is_chest() => Some(ScreenKind::Chest(pos)),
        b if b.is_furnace() => Some(ScreenKind::Furnace(pos)),
        b if b.is_electric_furnace() => Some(ScreenKind::ElectricFurnace(pos)),
        _ => None,
    }
}

fn view_of(s: &Settings) -> ViewDistance {
    ViewDistance { horizontal: s.view_distance, vertical: s.view_vertical }.clamped()
}

/// Radius and half height of what a view surely takes in, wherever in its
/// chunk you are.
fn reach_of(view: ViewDistance) -> (f32, f32) {
    ((view.horizontal as f32 - 1.0) * 32.0, (view.vertical as f32 - 0.5) * 32.0)
}

/// Keeps track of how far out everything around you has been meshed.
#[derive(Default)]
struct Ready {
    meshed: FxHashSet<ChunkPos>,
    /// The chunks in view as offsets, those that hold the reach back soonest
    /// first, each with the share of it that's left without that chunk.
    order: Vec<(f32, IVec3)>,
    of: Option<(ViewDistance, ChunkPos)>,
    /// How many of those are there.
    done: usize,
    /// The share of the view that's drawn. It grows gently and shrinks at once.
    share: f32,
}

impl Ready {
    /// Below this share it's better to see things appear than nothing: far
    /// land doesn't go any further in (`far::INNER`).
    const LEAST: f32 = crate::far::INNER + 0.05;

    fn update(&mut self, dt: f32, view: ViewDistance, center: ChunkPos) {
        if self.of.is_none_or(|(v, _)| v != view) {
            let (across, up) = reach_of(view);
            let share = |d: IVec3| {
                let flat = Vec3::new(d.x as f32, 0.0, d.z as f32).abs() - Vec3::new(1.0, 0.0, 1.0);
                (flat.max(Vec3::ZERO).length() * 32.0 / across).max((d.y.abs() as f32 - 1.0) * 32.0 / up)
            };
            self.order = view.positions_by_distance(ChunkPos::default()).into_iter().map(|p| (share(p.0), p.0)).filter(|(s, _)| *s < 1.0).collect();
            self.order.sort_by(|a, b| a.0.total_cmp(&b.0));
        }
        if self.of != Some((view, center)) {
            self.of = Some((view, center));
            self.done = 0;
        }
        while self.order.get(self.done).is_some_and(|(_, d)| self.meshed.contains(&center.offset(*d))) {
            self.done += 1;
        }
        let there = self.order.get(self.done).map_or(1.0, |(s, _)| *s).max(Self::LEAST);
        self.share = (self.share.max(Self::LEAST) + dt * 0.8).min(there);
    }

    fn reach(&self, view: ViewDistance) -> (f32, f32) {
        let (across, up) = reach_of(view);
        (across * self.share, up * self.share)
    }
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
    let night_zenith = Vec3::new(0.0002, 0.00025, 0.0004) + Vec3::new(0.0004, 0.0005, 0.0008) * moonlight;
    let day_horizon = Vec3::new(0.52, 0.68, 0.92);
    let night_horizon = Vec3::new(0.0004, 0.00045, 0.0006) + Vec3::new(0.0009, 0.00105, 0.0015) * moonlight;
    let dusk_horizon = Vec3::new(0.85, 0.42, 0.18);
    let t = smoothstep(0.12, 1.0, daylight);
    let zenith = night_zenith.lerp(day_zenith, t);
    let horizon = night_horizon.lerp(day_horizon, t).lerp(dusk_horizon, dusk * 0.75);
    let (fog_start, fog_end) = if underwater {
        // Clear for a few blocks, gone by about 64: you can see across a lake.
        (6.0, 64.0)
    } else {
        let end = view.horizontal as f32 * 32.0 - 12.0;
        (end * 0.6, end)
    };
    SkyParams { sun_dir, daylight, zenith, horizon, fog_start, fog_end, fog_low: 0.0, time: secs, underwater, brightness, moon_phase, moonlight, golden: 0.0, overcast: 0.0, rain: 0.0, wind: 0.0 }
}

/// Adjusts the sky for where you are: clear, hazy distances between the
/// islands, dust over the stony ground, and the weather.
fn place_sky(sky: &mut SkyParams, cam_y: f64, weather: Weather) {
    let up = smoothstep(300.0, 800.0, cam_y as f32);
    if !sky.underwater {
        // Far land stands in for whatever isn't loaded, so the haze can
        // stretch over all of it.
        (sky.fog_start, sky.fog_end) = (90.0 + 60.0 * up, 800.0 + 600.0 * up);
        // Dust lies on the ground: the islands show overhead.
        sky.fog_low = 1.0 - up;
    }
    sky.golden = up;
    let bright = |c: Vec3| c.dot(Vec3::new(0.3, 0.5, 0.2));
    sky.horizon = sky.horizon.lerp(Vec3::new(1.14, 1.0, 0.78) * bright(sky.horizon), 0.12 * up + 0.55 * (1.0 - up));
    let cloud = (weather.rain * 1.7).max(weather.wind * 0.6).min(1.0) * up;
    let grey = |c: Vec3, k: f32| c.lerp(Vec3::new(0.86, 0.95, 1.0) * bright(c) * k, cloud * 0.92);
    sky.zenith = grey(sky.zenith, 0.45);
    sky.horizon = grey(sky.horizon, 0.42);
    sky.overcast = cloud;
    // No rain gets down to the stony ground.
    sky.rain = weather.rain * up;
    sky.wind = weather.wind;
    if !sky.underwater {
        let near = 1.0 - 0.45 * weather.rain * up;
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
        fn upload_far(&mut self, _: FarChunk, _: &MeshData) {}
        fn remove_far(&mut self, _: FarChunk) {}
    }

    struct Harness {
        game: Game,
        input: Input,
        last: Instant,
        _server: Option<oc_server::ServerHandle>,
        _dir: Option<tempfile::TempDir>,
        _turn: Option<Turn>,
    }

    /// These run in real time, and go wrong if there's too little of it to go
    /// round, so only a few of them do at once.
    struct Turn;
    static PLAYING: (std::sync::Mutex<usize>, std::sync::Condvar) = (std::sync::Mutex::new(0), std::sync::Condvar::new());

    impl Turn {
        fn wait() -> Self {
            let most = std::thread::available_parallelism().map_or(1, |n| n.get() / 3).max(1);
            let playing = PLAYING.0.lock().unwrap_or_else(|e| e.into_inner());
            *PLAYING.1.wait_while(playing, |n| *n >= most).unwrap_or_else(|e| e.into_inner()) += 1;
            Turn
        }
    }

    impl Drop for Turn {
        fn drop(&mut self) {
            *PLAYING.0.lock().unwrap_or_else(|e| e.into_inner()) -= 1;
            PLAYING.1.notify_one();
        }
    }

    impl Harness {
        fn new() -> Self {
            Self::with_mode(GameMode::Creative)
        }

        fn with_mode(mode: GameMode) -> Self {
            let turn = Turn::wait();
            let dir = tempfile::tempdir().unwrap();
            let server = oc_server::start(oc_server::ServerConfig {
                world_dir: dir.path().join("world"),
                seed: Some(1234),
                worker_threads: 2,
                autosave_interval: Duration::from_secs(600),
                game_mode: mode,
            })
            .unwrap();
            let conn = server.connect();
            Self { _server: Some(server), _dir: Some(dir), _turn: Some(turn), ..Self::joined(conn, "tester") }
        }

        /// In a world that somebody else looks after.
        fn joined(conn: ClientEndpoint, name: &str) -> Self {
            let settings = Settings { player_name: name.into(), view_distance: 3, view_vertical: 2, ..Default::default() };
            let game = Game::new(conn, Arc::default(), &settings, Workers::new(2, BlockTable::new(|_| 0)), Arc::new(ItemArt::default()));
            Self { game, input: Input::default(), last: Instant::now(), _server: None, _dir: None, _turn: None }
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

    impl Harness {
        /// A stone room, open to the sky and lit, with you in the middle
        /// facing along -Z.
        fn on_a_platform(mode: GameMode) -> (Self, IVec3) {
            Self::with_mode(mode).lifted()
        }

        fn lifted(self) -> (Self, IVec3) {
            let mut h = self;
            h.run_until("terrain", 40.0, |g| g.is_idle());
            h.run_until("landing", 10.0, |g| g.state.on_ground || g.state.in_water);
            let p = h.game.state.pos.floor().as_ivec3() + IVec3::Y * 30;
            let (a, b) = (p - IVec3::new(5, 2, 5), p + IVec3::new(5, -1, 5));
            h.game.run_command(&format!("fill {} {} {} {} {} {} stone", a.x, a.y, a.z, b.x, b.y, b.z));
            h.run_until("a floor", 5.0, |g| g.world.block(p - IVec3::Y) == Some(STONE));
            h.game.run_command(&format!("tp {} {} {}", p.x as f64 + 0.5, p.y, p.z as f64 + 0.5));
            h.run_until("standing on it", 5.0, |g| g.state.on_ground && g.state.pos.y as i32 == p.y);
            h.game.yaw = 0.0;
            h.run_for(0.2);
            h.game.corrections = 0;
            (h, p)
        }

        fn click(&mut self, button: usize) {
            self.input.mouse(button, true);
            self.frame();
            self.input.mouse(button, false);
            self.frame();
        }

        fn settle(&mut self) {
            self.run_until("acks", 5.0, |g| g.pending_edits.is_empty() && g.pending_inv.is_empty());
            self.run_for(0.3);
        }
    }

    /// Runs two games side by side.
    fn both(a: &mut Harness, b: &mut Harness, what: &str, mut cond: impl FnMut(&Game, &Game) -> bool) {
        let start = Instant::now();
        while !cond(&a.game, &b.game) {
            assert!(start.elapsed().as_secs_f32() < 30.0, "timed out waiting for {what}");
            a.frame();
            b.frame();
        }
    }

    #[test]
    fn two_play_together_over_the_network() {
        let _turn = Turn::wait();
        let dir = tempfile::tempdir().unwrap();
        let req = crate::menu::PlayRequest { name: "Home".into(), dir: dir.path().join("Home"), seed: Some(1234), mode: GameMode::Creative, serve: true };
        oc_server::access::Access::open(&req.dir).unwrap().change(|r| (r.port, r.new_mode) = (0, GameMode::Creative));
        let hosting = crate::hosting::Hosting::open(&req, 2).unwrap();
        hosting.door.access.set_password(Some("sesame")).unwrap();
        let (mut owner, p) = Harness::joined(hosting.play().unwrap(), "Owner").lifted();

        let invite = oc_net::Invite { host: "127.0.0.1".into(), ..hosting.invite().0 };
        let me = oc_net::KeyPair::new().unwrap();
        let visit = |password| oc_net::visit(&invite, &me, "Guest", oc_update::VERSION, password);
        assert!(matches!(visit(None), Err(oc_net::NoEntry::Refused(oc_server::access::Refusal::Password { .. }))));
        let joined = visit(Some("sesame")).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(joined.world, "Home");
        let mut guest = Harness::joined(joined.conn, "Guest");
        both(&mut owner, &mut guest, "the guest's world", |_, g| g.is_idle());
        assert_eq!((owner.game.role, guest.game.role), (Role::Owner, Role::Player));

        // Going to the owner takes a role.
        hosting.command("role trusted Guest");
        both(&mut owner, &mut guest, "the role", |_, g| g.role == Role::Trusted);
        guest.game.run_command("tp Owner");
        let sees = |a: &Game, name: &str, b: &Game| a.others.seen().iter().any(|(n, at, _)| n == name && at.distance(b.state.pos) < 0.3);
        both(&mut owner, &mut guest, "each to see the other", |o, g| {
            g.state.on_ground && g.state.pos.y as i32 == p.y && sees(o, "Guest", g) && sees(g, "Owner", o)
        });

        // One walks off, and is seen to.
        let from = guest.game.state.pos;
        guest.game.yaw = 0.0;
        guest.input.key(KeyCode::KeyD, true, false);
        both(&mut owner, &mut guest, "a walk", |_, g| g.state.pos.distance(from) > 2.0);
        guest.input.key(KeyCode::KeyD, false, false);
        both(&mut owner, &mut guest, "the walk to be seen", |o, g| g.state.vel.length() < 0.1 && sees(o, "Guest", g));

        // What one builds the other has too, and sees in their hand.
        let door = ItemId::by_name("door").unwrap();
        guest.game.inv_do(InvAction::CreativePick { item: door });
        guest.game.pitch = -0.75;
        both(&mut owner, &mut guest, "the thing in their hand", |o, _| o.others.seen().iter().any(|s| s.2 == Some(door)));
        let spot = guest.game.state.pos.floor().as_ivec3() - IVec3::Z * 2;
        guest.click(1);
        assert!(guest.game.world.block(spot).unwrap().is_door(), "it's predicted");
        both(&mut owner, &mut guest, "the door", |o, _| o.world.block(spot).unwrap().is_door());

        hosting.command("kick Guest");
        let start = Instant::now();
        while guest.game.disconnected.is_none() || !owner.game.others.seen().is_empty() {
            assert!(start.elapsed().as_secs() < 10, "the guest is still there");
            owner.frame();
            guest.game.update(0.01, &guest.input, true, true, &mut Clipboard::default(), (2.0, 1600.0, 900.0), &mut NullSink);
        }
        assert!(guest.game.disconnected.unwrap().contains("sent away"));
    }

    #[test]
    fn doors_go_up_open_and_come_down_whole() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Creative);
        let at = p + IVec3::new(0, 0, -2);
        h.game.inv_do(InvAction::CreativePick { item: ItemId::by_name("door").unwrap() });
        h.game.pitch = -0.75;
        h.frame();
        h.click(1);
        let halves = |g: &Game| [g.world.block(at).unwrap(), g.world.block(at + IVec3::Y).unwrap()];
        assert!(halves(&h.game).iter().all(|b| b.is_door()), "both halves are predicted");
        h.settle();
        let shut = halves(&h.game);
        assert!(shut.iter().all(|b| b.is_door()), "and stay");
        h.game.pitch = -0.2;
        h.run_for(0.4);
        h.click(1);
        assert_eq!(halves(&h.game), shut.map(|b| b.toggled().unwrap()), "it opens at once");
        h.settle();
        assert_eq!(halves(&h.game), shut.map(|b| b.toggled().unwrap()));
        // Open, it stands at the side; aim there.
        h.run_until("the door in view", 2.0, |g| g.target.is_some_and(|t| t.id.is_door()) || g.target.is_none());
        h.game.world.block(at).unwrap();
        for yaw in [0.0, 0.2, -0.2, 0.3, -0.3] {
            h.game.yaw = yaw;
            h.frame();
            if h.game.target.is_some_and(|t| t.id.is_door()) {
                break;
            }
        }
        h.click(0);
        h.settle();
        assert_eq!(halves(&h.game), [AIR, AIR], "it breaks whole");
    }

    #[test]
    fn buckets_pour_out_and_fill_up() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Survival);
        // A hole in the floor to pour into.
        let at = p + IVec3::new(0, -1, -2);
        for (q, b) in [(at - IVec3::Y, "stone"), (at, "air")] {
            h.game.run_command(&format!("setblock {} {} {} {b}", q.x, q.y, q.z));
        }
        h.game.run_command("give water_bucket 1");
        let bucket = |g: &Game| g.inv.held().and_then(|s| s.item.bucket());
        h.run_until("a full bucket", 5.0, |g| bucket(g) == Some(true));
        h.run_for(0.5);
        let to = at.as_dvec3() + DVec3::new(0.5, 0.5, 0.0) - h.game.state.eye();
        h.game.pitch = (to.y / to.with_y(0.0).length()).atan() as f32;
        h.frame();
        assert!(h.game.target.is_some(), "something to pour against");
        h.click(1);
        h.run_until("the bucket empty", 3.0, |g| bucket(g) == Some(false));
        h.run_until("water", 3.0, |g| g.world.block(at) == Some(WATER));
        h.run_for(0.5);
        h.click(1);
        h.run_until("the bucket full", 3.0, |g| bucket(g) == Some(true));
        h.run_until("no water", 3.0, |g| g.world.block(at) == Some(AIR));
        assert!(h.game.pending_bucket.is_none());
    }

    #[test]
    fn wire_is_hung_by_hand_and_the_readout_follows() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Creative);
        let [a, b, battery] = [IVec3::new(-2, 0, -2), IVec3::new(2, 0, -2), IVec3::new(-3, 0, -2)].map(|d| p + d);
        for (q, name) in [(a, "insulator_03"), (b, "insulator_03"), (battery, "small_battery"), (b + IVec3::X, "electric_lamp_03")] {
            h.game.run_command(&format!("setblock {} {} {} {name}", q.x, q.y, q.z));
        }
        h.run_until("the lamp", 5.0, |g| g.world.block(b + IVec3::X).is_some_and(|b| b.lamp_step() == Some(0)));
        let look = |h: &mut Harness, at: IVec3| {
            let to = at.as_dvec3() + DVec3::new(0.5, 0.2, 0.5) - h.game.state.eye();
            (h.game.yaw, h.game.pitch) = ((-to.x).atan2(-to.z) as f32, (to.y / to.with_y(0.0).length()).atan() as f32);
            h.frame();
            assert_eq!(h.game.target.map(|t| t.block), Some(at));
        };
        h.game.inv_do(InvAction::CreativePick { item: ItemId::by_name("wire").unwrap() });
        look(&mut h, a);
        h.click(1);
        assert_eq!(h.game.wires.hanging, Some(a));
        h.run_for(0.3);
        look(&mut h, b);
        h.click(1);
        assert_eq!(h.game.wires.hanging, Some(b), "it goes on from there");
        h.settle();
        h.run_until("what the lamp's on", 3.0, |g| g.wires.say(INSULATOR).is_some_and(|l| l.iter().any(|l| l.1.starts_with("Batteries: flat"))));
        // With something else in hand you let go of it.
        h.game.inv_do(InvAction::CreativePick { item: ItemId::by_name("stone").unwrap() });
        h.run_until("letting go", 1.0, |g| g.wires.hanging.is_none());
    }

    #[test]
    fn a_drill_is_charged_and_an_electric_cannon_tells_what_it_has() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Creative);
        let [fire, charger, wire] = [IVec3::new(-1, 0, -2), IVec3::new(1, 0, -2), IVec3::new(0, 0, -2)].map(|d| p + d);
        for (q, name) in [(fire, "emberstone_generator_02"), (charger, "tool_charger_02"), (wire, "wire_07")] {
            h.game.run_command(&format!("setblock {} {} {} {name}", q.x, q.y, q.z));
        }
        h.run_until("the wire", 5.0, |g| g.world.block(wire).is_some_and(|b| b.family() == oc_core::blocks::WIRE));
        h.game.run_command("give drill");
        h.game.run_command("give emberstone 2");
        h.run_until("the drill", 3.0, |g| g.inv.slots[1].is_some());
        let look = |h: &mut Harness, at: IVec3| {
            let to = at.as_dvec3() + DVec3::new(0.5, 0.4, 0.5) - h.game.state.eye();
            (h.game.yaw, h.game.pitch) = ((-to.x).atan2(-to.z) as f32, (to.y / to.with_y(0.0).length()).atan() as f32);
            h.frame();
            assert_eq!(h.game.target.map(|t| t.block), Some(at));
        };
        let says = |g: &Game, what: &str| g.target.and_then(|t| g.wires.say(t.id)).is_some_and(|l| l.iter().any(|l| l.1.contains(what)));
        look(&mut h, fire);
        h.run_until("what it wants", 3.0, |g| says(g, "use emberstone on it"));
        h.game.inv_do(InvAction::Swap { slot: oc_core::SlotRef::Inv(1), hotbar: 0 });
        h.click(1);
        h.run_until("the fuel", 3.0, |g| says(g, "10 kWh left"));
        h.game.run_command("gamemode survival");
        h.game.inv_do(InvAction::Swap { slot: oc_core::SlotRef::Inv(1), hotbar: 0 });
        h.run_until("the drill in hand", 3.0, |g| g.state.mode == GameMode::Survival && g.inv.held_tool().is_some_and(|t| t.kind == ToolKind::Drill));
        look(&mut h, charger);
        h.click(1);
        h.run_until("the drill laid in", 3.0, |g| g.inv.count(ItemId::by_name("drill").unwrap()) == 0 && g.world.block(charger).is_some_and(|b| b.charging().is_some()));
        h.run_until("what's in it", 3.0, |g| says(g, "Drill: full"));
        h.click(1);
        h.run_until("the drill again", 3.0, |g| g.inv.count(ItemId::by_name("drill").unwrap()) == 1);

        // Nothing but a wire up to it, and it fills.
        h.game.run_command(&format!("tp {} {} {}", p.x as f64 + 0.5, p.y, p.z as f64 + 3.5));
        (h.game.yaw, h.game.pitch) = (0.0, 0.0);
        h.game.run_command("gamemode creative");
        h.run_until("the way back", 3.0, |g| g.state.pos.z > p.z as f64 + 3.0 && g.state.mode == GameMode::Creative);
        h.game.run_command("summon electric_cannon");
        h.game.run_command("gamemode survival");
        h.run_until("the cannon", 5.0, |g| g.rides.nearest(g.state.pos).is_some());
        let id = h.game.rides.nearest(h.game.state.pos).unwrap();
        h.run_until("getting in", 10.0, |g| g.gun().is_some() || { g.conn.send(ClientMsg::Tend { id }); false });
        let lines = |g: &Game| g.ride_lines(id, false).into_iter().map(|l| l.1).collect::<Vec<_>>();
        h.run_until("how full it is", 3.0, |g| lines(g).contains(&"Has 200 of 200 Wh".to_string()));
    }

    #[test]
    fn a_skiff_is_flown_off_its_dock_and_tells_the_way_back() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Creative);
        let [bat, wire, dock] = [IVec3::new(-2, 0, -3), IVec3::new(-1, 0, -3), IVec3::new(0, 0, -3)].map(|d| p + d);
        for (q, name) in [(bat, "big_battery"), (wire, "wire_07"), (dock, "skiff_dock")] {
            h.game.run_command(&format!("setblock {} {} {} {name}", q.x, q.y, q.z));
        }
        let at = dock.as_dvec3() + DVec3::new(0.5, 0.25, 0.5);
        h.run_until("the dock", 5.0, |g| g.world.block(dock) == Some(oc_core::blocks::SKIFF_DOCK));
        h.game.run_command("summon hover_skiff");
        h.run_until("the skiff", 5.0, |g| g.rides.nearest(at).is_some());
        let id = h.game.rides.nearest(at).unwrap();
        // Looked at, it tells of the dock under it, which can't be seen.
        let to = at + DVec3::Y * 0.3 - h.game.state.eye();
        (h.game.yaw, h.game.pitch) = ((-to.x).atan2(-to.z) as f32, (to.y / to.with_y(0.0).length()).atan() as f32);
        h.run_until("how full it is", 5.0, |g| g.craft == Some(id) && g.electric().and_then(|(_, b)| g.wires.say(b)).is_some_and(|l| l[0].1 == "Hover Skiff: full"));
        h.click(1);
        h.run_until("getting on", 5.0, |g| g.state.ride.is_some());
        h.game.run_command("gamemode survival");
        let says = |g: &Game| g.ride_lines(id, false).into_iter().map(|l| l.1).collect::<Vec<_>>().join("|");
        h.run_until("what it has", 5.0, |g| says(g) == "1000 of 1000 Wh, for 2000 blocks: full");
        // Up and away from it, looking back at where it was.
        (h.game.yaw, h.game.pitch) = (0.0, 0.0);
        h.input.key(KeyCode::Space, true, false);
        h.run_for(3.0);
        h.input.key(KeyCode::Space, false, false);
        assert!(h.game.state.pos.y > at.y + 8.0 && !h.game.rides.landed(), "at {}", h.game.state.pos);
        h.input.key(KeyCode::KeyW, true, false);
        h.run_until("some way off", 10.0, |g| g.state.pos.z < at.z - 40.0);
        let now = says(&h.game);
        assert!(now.contains(" Wh, for 19") && now.contains("|Its dock is ") && now.contains(" blocks behind you"), "{now}");
        // Getting off up here takes asking twice.
        h.game.get_out();
        assert!(h.game.state.ride.is_some() && h.game.leaving.is_some());
    }

    #[test]
    fn what_the_server_refuses_is_put_back() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Creative);
        let at = p + IVec3::new(0, 0, -2);
        let mut changes = LightChanges::default();
        let seq = h.game.next_seq();
        let door = ItemId::by_name("door").unwrap().block().unwrap();
        h.game.predict_edit(seq, at, door, &mut changes);
        h.game.predict_edit(seq, at + IVec3::Y, door.other_half().unwrap().1, &mut changes);
        // Nothing is held, so the server won't have it.
        h.game.conn.send(ClientMsg::PlaceBlock { seq, hit: at - IVec3::Y, normal: IVec3::Y, look: 0 });
        h.settle();
        assert_eq!((h.game.world.block(at), h.game.world.block(at + IVec3::Y)), (Some(AIR), Some(AIR)));
    }

    #[test]
    fn animals_arrive_and_can_be_struck() {
        let (mut h, _) = Harness::on_a_platform(GameMode::Creative);
        h.game.pitch = -0.35;
        h.game.run_command("summon cow");
        h.run_until("a cow", 5.0, |g| g.creatures.first().is_some());
        let (id, _) = h.game.creatures.first().unwrap();
        // Keep looking at it, and close in if it wanders.
        let start = Instant::now();
        while h.game.beast != Some(id) {
            assert!(start.elapsed().as_secs_f32() < 10.0, "never came into view");
            let (_, at) = h.game.creatures.first().unwrap();
            let to = at + DVec3::Y * 0.7 - h.game.state.eye();
            h.game.yaw = (-to.x).atan2(-to.z) as f32;
            h.game.pitch = (to.y / to.with_y(0.0).length()).atan() as f32;
            let far = to.length() > 3.0;
            h.input.key(KeyCode::KeyW, far, false);
            h.frame();
        }
        h.input.key(KeyCode::KeyW, false, false);
        h.click(0);
        h.run_until("it to fall", 5.0, |g| g.creatures.first().is_none());
    }

    #[test]
    fn furnaces_open_burn_and_smelt() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Survival);
        let at = p + IVec3::new(0, 1, -2);
        h.game.run_command(&format!("setblock {} {} {} furnace", at.x, at.y, at.z));
        h.game.run_command("give raw_iron 2");
        h.game.run_command("give coal 4");
        h.game.pitch = -0.1;
        h.run_until("a furnace", 5.0, |g| g.target.is_some_and(|t| t.id.is_furnace()));
        let coal = ItemId::by_name("coal").unwrap();
        h.run_until("the coal", 5.0, |g| g.inv.count(coal) == 4);
        h.click(1);
        assert!(matches!(h.game.screen.as_ref().map(|s| s.kind), Some(ScreenKind::Furnace(_))));
        for i in 0..2 {
            h.game.inv_do(InvAction::Click { slot: oc_core::SlotRef::Inv(i), button: oc_core::inventory::Button::Left, shift: true });
        }
        h.run_until("a fire", 5.0, |g| g.furnace.fire > 0.0 && g.furnace.done > 0.05);
        let iron = ItemId::by_name("iron").unwrap();
        h.run_until("iron", 20.0, |g| g.inv.chest.iter().flatten().any(|s| s.item == iron));
    }

    #[test]
    fn a_parachute_opens_and_lets_you_down_gently() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Survival);
        h.game.run_command("give parachute");
        h.run_until("the parachute", 5.0, |g| g.state.has_parachute);
        h.game.run_command(&format!("tp {} {} {}", p.x as f64 + 0.5, p.y + 40, p.z as f64 + 0.5));
        h.run_until("falling", 5.0, |g| g.state.pos.y > p.y as f64 + 20.0 && g.state.vel.y < -3.0);
        h.input.key(KeyCode::Space, true, false);
        h.frame();
        h.frame();
        h.frame();
        h.input.key(KeyCode::Space, false, false);
        h.run_until("the canopy", 2.0, |g| g.state.parachuting);
        h.run_for(1.5);
        assert!(h.game.state.parachuting, "it stays open");
        assert!((-5.0..-3.0).contains(&h.game.state.vel.y), "falls at {}", h.game.state.vel);
        assert!(h.game.corrections < 4, "{} corrections", h.game.corrections);
    }

    #[test]
    fn a_parachute_opens_out_of_the_fastest_shot_with_no_land_loaded() {
        let mut h = Harness::new();
        h.run_until("terrain", 40.0, |g| g.is_idle());
        h.game.run_command("gamemode survival");
        h.game.run_command("give parachute");
        h.game.run_command("give powder 64");
        h.game.run_command("summon cannon");
        h.run_until("getting in", 10.0, |g| g.gun().is_some() || { g.conn.send(ClientMsg::Tend { id: g.rides.nearest(g.state.pos).unwrap_or_default() }); false });
        h.game.run_command("gamemode creative");
        h.game.run_command("aim 0 60 100");
        h.run_until("the aim", 3.0, |g| g.gun().is_some_and(|g| g.1.power == 100));
        let cannon = h.game.state.ride.unwrap().ride;
        let tap = |h: &mut Harness| {
            // Down and up again within a frame.
            h.input.key(KeyCode::Space, true, false);
            h.input.key(KeyCode::Space, false, false);
            h.frame();
        };
        tap(&mut h);
        h.run_until("a shot", 20.0, |g| g.state.ride.is_some_and(|s| s.ride != cannon));
        h.run_for(1.0);
        // Nothing of what's around it gets here in time.
        h.game.world.chunks.clear();
        assert!(!h.game.terrain_ready() && h.game.state.ride.is_some());
        tap(&mut h);
        let start = Instant::now();
        while h.game.state.ride.is_some() {
            assert!(start.elapsed().as_secs_f32() < 1.0, "it never opened");
            h.game.world.chunks.clear();
            h.frame();
        }
        assert!(h.game.state.parachuting);
    }

    #[test]
    fn the_land_around_you_comes_first_however_fast_you_fly() {
        let mut h = Harness::new();
        h.game.conn.send(ClientMsg::SetViewDistance(ViewDistance { horizontal: 12, vertical: 6 }));
        h.run_until("terrain", 40.0, |g| g.terrain_ready());
        h.run_until("the ground", 10.0, |g| g.state.on_ground || g.state.in_water);
        h.game.run_command("give parachute");
        h.game.run_command("summon cannon");
        h.run_until("getting in", 10.0, |g| g.gun().is_some() || { g.conn.send(ClientMsg::Tend { id: g.rides.nearest(g.state.pos).unwrap_or_default() }); false });
        h.game.run_command("aim 270 84 100");
        h.run_until("the aim", 3.0, |g| g.gun().is_some_and(|g| g.1.power == 100));
        let cannon = h.game.state.ride.unwrap().ride;
        h.input.key(KeyCode::Space, true, false);
        h.frame();
        h.input.key(KeyCode::Space, false, false);
        h.run_until("a shot", 20.0, |g| g.state.ride.is_some_and(|s| s.ride != cannon));
        h.run_for(3.0);
        h.input.key(KeyCode::Space, true, false);
        h.input.key(KeyCode::Space, false, false);
        h.run_until("the parachute", 1.0, |g| g.state.parachuting);
        // Or you'd hang there and wait for it.
        h.run_until("land around it", 2.0, |g| g.terrain_ready());
        let from = h.game.state.pos;
        h.run_until("going on", 2.0, |g| g.state.pos.distance(from) > 4.0);
    }

    #[test]
    fn a_bag_is_fired_with_a_key_from_beside_the_cannon() {
        let (mut h, _) = Harness::on_a_platform(GameMode::Creative);
        h.game.run_command("summon cannon");
        h.run_until("a cannon", 5.0, |g| g.rides.nearest(g.state.pos).is_some());
        h.game.pitch = -0.3;
        h.run_until("aiming at it", 5.0, |g| g.craft.is_some());
        let id = h.game.craft.unwrap();
        let tap = |h: &mut Harness| {
            h.input.key(KeyCode::KeyB, true, false);
            h.frame();
            h.input.key(KeyCode::KeyB, false, false);
            h.run_for(0.3);
        };
        h.game.run_command("give cargo_bag");
        h.run_until("a bag in hand", 5.0, |g| g.inv.slots.iter().flatten().any(|s| s.item.def().name == "cargo_bag"));
        // It has no bag, so there's nothing for the key to do.
        assert!(!h.game.rides.has_bag(id));
        tap(&mut h);
        assert!(!h.game.rides.lit(id));
        h.input.key(KeyCode::ControlLeft, true, false);
        h.click(1);
        h.input.key(KeyCode::ControlLeft, false, false);
        h.run_until("its hold", 5.0, |g| matches!(g.screen.as_ref().map(|s| s.kind), Some(ScreenKind::Hold(..))));
        let slot = h.game.inv.slots.iter().position(|s| s.is_some_and(|s| s.item.def().name == "cargo_bag")).expect("a bag") as u8;
        h.game.inv_do(InvAction::Click { slot: oc_core::SlotRef::Inv(slot), button: oc_core::inventory::Button::Left, shift: true });
        h.run_until("a bag in it", 5.0, |g| g.rides.has_bag(id));
        h.game.close_screen();
        h.run_until("aiming at it again", 5.0, |g| g.craft == Some(id));
        tap(&mut h);
        h.run_until("the fuse", 2.0, |g| g.rides.lit(id));
        h.run_until("the shot", 20.0, |g| !g.rides.has_bag(id) && !g.rides.lit(id));
        assert!(h.game.state.ride.is_none());
    }

    #[test]
    fn a_balloon_is_boarded_climbs_smoothly_and_lets_you_out() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Survival);
        h.game.run_command("summon balloon");
        h.run_until("a balloon", 5.0, |g| g.rides.nearest(g.state.pos).is_some());
        h.game.pitch = -0.3;
        h.run_until("aiming at it", 5.0, |g| g.craft.is_some());
        // It brings 64 pieces of coal along.
        h.input.key(KeyCode::ControlLeft, true, false);
        h.click(1);
        h.input.key(KeyCode::ControlLeft, false, false);
        h.run_until("its hold", 5.0, |g| g.inv.chest.first().copied().flatten().is_some_and(|s| s.count == 64));
        assert!(matches!(h.game.screen.as_ref().map(|s| s.kind), Some(ScreenKind::Hold(..))));
        h.game.close_screen();
        h.run_for(0.2);
        h.click(1);
        h.run_until("getting in", 5.0, |g| g.state.ride.is_some());
        let id = h.game.state.ride.unwrap().ride;
        assert!(!h.game.fire_lit());

        // It takes hold and rises, no frame going back or leaping.
        h.run_for(0.2);
        h.input.key(KeyCode::Space, true, false);
        h.run_for(0.2);
        h.input.key(KeyCode::Space, false, false);
        h.run_until("the fire", 3.0, |g| g.fire_lit());
        h.run_until("rising", 5.0, |g| g.state.pos.y > p.y as f64 + 4.0);
        let start = Instant::now();
        let mut last = h.game.state.pos.y;
        while start.elapsed().as_secs_f32() < 2.0 {
            let dt = Instant::now();
            h.frame();
            let (y, dt) = (h.game.state.pos.y, dt.elapsed().as_secs_f64());
            assert!((0.0..dt * 5.0 * 1.6 + 0.12).contains(&(y - last)), "from {last} to {y} in {dt} s");
            last = y;
        }
        assert!(h.game.state.pos.y > p.y as f64 + 10.0);

        // Out in mid-air takes two goes.
        let key = |h: &mut Harness| {
            h.input.key(KeyCode::KeyR, true, false);
            h.frame();
            h.input.key(KeyCode::KeyR, false, false);
            h.run_for(0.3);
        };
        key(&mut h);
        assert!(h.game.state.ride.is_some());
        key(&mut h);
        h.run_until("getting out", 3.0, |g| g.state.ride.is_none());
        h.run_until("falling", 3.0, |g| g.state.vel.y < -3.0);
        assert!(h.game.rides.fire(id).is_none(), "nobody's left to keep it burning");
    }

    #[test]
    fn a_lift_takes_you_down_smoothly_and_sets_you_on_your_feet() {
        let (mut h, p) = Harness::on_a_platform(GameMode::Creative);
        // A winch 60 blocks up, out over the edge, with a floor round its
        // platform, a landing below, and four full batteries on top.
        let c = p + IVec3::new(0, -1, -8);
        let w = c + IVec3::Y * 60;
        let run = |h: &mut Harness, line: String| h.game.run_command(&line);
        let put = |h: &mut Harness, at: IVec3, b: &str| run(h, format!("setblock {} {} {} {b}", at.x, at.y, at.z));
        let fill = |h: &mut Harness, at: IVec3, r: i32, b: &str| {
            run(h, format!("fill {} {} {} {} {} {} {b}", at.x - r, at.y, at.z - r, at.x + r, at.y, at.z + r));
        };
        put(&mut h, c, "lift_landing");
        fill(&mut h, w - IVec3::Y * 5, 4, "stone");
        fill(&mut h, w - IVec3::Y * 5, 1, "air");
        put(&mut h, w, "lift_winch");
        put(&mut h, w + IVec3::Y, "wire_07");
        for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
            put(&mut h, w + IVec3::Y + d, "small_battery_18");
        }
        run(&mut h, format!("tp {} {} {}", w.x as f64 + 3.5, w.y - 4, w.z as f64 + 0.5));
        h.run_until("the top", 10.0, |g| g.state.on_ground && g.state.pos.y as i32 == w.y - 4 && g.world.block(w) == Some(LIFT_WINCH));
        for (i, name) in ["lift_platform", "cable"].iter().enumerate() {
            run(&mut h, format!("give {name}"));
            h.run_until("it in hand", 5.0, |g| g.inv.slots[i].is_some_and(|s| s.item.def().name == *name));
            h.game.inv_do(InvAction::Select(i as u8));
            let seq = h.game.next_seq();
            h.game.conn.send(match i {
                0 => ClientMsg::PlaceBlock { seq, hit: w, normal: IVec3::X, look: 0 },
                _ => ClientMsg::Use { seq, pos: w },
            });
            h.run_until("the platform", 5.0, |g| g.rides.nearest(g.state.pos).is_some());
        }
        run(&mut h, format!("tp {} {} {}", w.x as f64 + 0.9, w.y as f64 - 3.75, w.z as f64 + 1.1));
        h.run_until("standing on it", 5.0, |g| g.state.on_ground && g.state.pos.x < w.x as f64 + 1.0);
        h.run_for(0.3);
        let from = h.game.state.pos;
        assert!((from.y - (w.y as f64 - 3.75)).abs() < 1e-6, "on a quarter of a block: {from}");
        h.game.pitch = -1.2;
        h.run_until("aiming at it", 3.0, |g| g.craft.is_some());
        h.game.corrections = 0;
        h.click(1);
        let (mut last, mut fastest, mut still) = (from, 0.0f64, 0);
        let start = Instant::now();
        while still < 40 {
            assert!(start.elapsed().as_secs_f32() < 20.0, "it's at {last}");
            let t = Instant::now();
            h.frame();
            let (now, dt) = (h.game.state.pos, t.elapsed().as_secs_f64());
            let fell = last.y - now.y;
            // No frame goes back up, or leaps.
            assert!((-0.01..dt * 28.0 * 1.6 + 0.12).contains(&fell), "from {last} to {now} in {dt} s");
            assert!((now - last).with_y(0.0).length() < 0.15, "nobody is shoved about");
            fastest = fastest.max(fell / dt);
            still = if now.y < from.y - 1.0 && fell.abs() < 1e-9 { still + 1 } else { 0 };
            last = now;
        }
        assert!(fastest > 14.0, "{fastest}");
        let g = &h.game;
        assert!(g.state.ride.is_none() && g.state.on_ground && (last.y - (c.y as f64 + 1.25)).abs() < 1e-6, "{last} {:?}", g.state.ride);
        assert!((last - from).with_y(0.0).length() < 0.15 && g.corrections < 3, "{} corrections", g.corrections);
    }

    #[test]
    fn a_cannon_hung_over_a_hole_snaps_to_a_beacon_far_below() {
        let mut h = Harness::new();
        h.run_until("terrain", 40.0, |g| g.is_idle());
        // A beacon on the stony ground, and home right over it, with a hole
        // dug through and a beam across that.
        let ground = Stony::new(1234).height(8, 8);
        h.game.run_command(&format!("tp 8 {} 8", ground + 3));
        h.run_until("the ground below", 40.0, |g| g.is_idle() && g.state.pos.y < 400.0);
        let beacon = IVec3::new(8, ground + 2, 8);
        h.game.run_command(&format!("fill 6 {} 6 10 {} 10 stone", ground - 2, ground + 1));
        h.game.run_command(&format!("fill 0 {} 0 16 {} 16 air", ground + 2, ground + 12));
        h.game.run_command(&format!("setblock 8 {} 8 beacon", beacon.y));
        h.run_until("the beacon", 10.0, |g| g.world.block(beacon) == Some(oc_core::blocks::BEACON));
        let beam = IVec3::new(8, 960, 8);
        h.game.run_command("tp 11.5 958 8.5");
        h.run_until("the island", 40.0, |g| g.is_idle() && g.state.pos.y > 900.0);
        for y in (860..970).step_by(30) {
            h.game.run_command(&format!("fill 5 {y} 5 11 {} 11 air", y + 29));
        }
        h.game.run_command("fill 5 950 5 13 964 11 air");
        h.game.run_command("fill 11 956 7 13 956 9 stone");
        h.game.run_command("setblock 8 960 8 stone");
        h.game.run_command("tp 11.5 957 8.5");
        h.game.run_command("give cannon");
        h.run_until("the beam", 10.0, |g| g.world.block(beam) == Some(oc_core::blocks::STONE) && g.state.pos.y < 957.5 && g.state.on_ground && g.inv.held().is_some());
        // Looking up at the beam's underside.
        let to = (beam.as_dvec3() + DVec3::new(0.7, 0.02, 0.5) - h.game.state.eye()).normalize();
        h.game.set_look((-to.x).atan2(-to.z) as f32, to.y.asin() as f32);
        h.run_for(0.2);
        h.game.put_down_held();
        h.run_until("a cannon", 5.0, |g| g.rides.nearest(g.state.pos).is_some());
        h.run_until("getting in", 10.0, |g| g.gun().is_some() || { g.conn.send(ClientMsg::Tend { id: g.rides.nearest(g.state.pos).unwrap_or_default() }); false });
        assert!(h.game.gun().unwrap().1.hangs());
        h.run_until("a way down to the beacon", 20.0, |g| g.sight.as_ref().is_some_and(|s| s.locks().iter().any(|l| l.beacon == beacon)));
        let lock = *h.game.sight.as_ref().unwrap().locks().iter().find(|l| l.beacon == beacon).unwrap();
        h.game.conn.send(ClientMsg::Aim(Aim { power: 40, ..lock.aim }));
        h.run_until("the barrel on the beacon", 8.0, |g| g.gunner.as_ref().is_some_and(|g| g.locked() == Some(beacon) && g.aim() == lock.aim));
        // And it lands there.
        let cannon = h.game.state.ride.unwrap().ride;
        h.input.key(KeyCode::Space, true, false);
        h.run_for(0.1);
        h.input.key(KeyCode::Space, false, false);
        h.run_until("a shot", 20.0, |g| g.state.ride.is_some_and(|s| s.ride != cannon));
        h.run_until("the landing", 60.0, |g| g.state.ride.is_none());
        h.run_for(0.5);
        let off = h.game.state.pos.distance(beacon.as_dvec3() + DVec3::new(0.5, 1.0, 0.5));
        assert!(off < 6.0, "{off} blocks off, at {}", h.game.state.pos);
    }

    #[test]
    fn the_zoom_key_brings_things_nearer_while_it_is_held() {
        let mut h = Harness::new();
        h.run_for(0.2);
        let turned = |h: &mut Harness| {
            let was = h.game.yaw;
            h.game.look(-10.0, 0.0);
            crate::rides::turn(h.game.yaw - was).abs()
        };
        let (wide, quick) = (h.game.place_camera().view.camera.fov_y, turned(&mut h));
        h.input.key(KeyCode::KeyC, true, false);
        h.run_for(0.8);
        let (narrow, slow) = (h.game.place_camera().view.camera.fov_y, turned(&mut h));
        let by = (wide * 0.5).tan() / (narrow * 0.5).tan();
        assert!((by - ZOOM as f32).abs() < 0.05 && (quick / slow - ZOOM as f32).abs() < 0.05, "{by} times nearer, and {} times slower", quick / slow);
        h.input.key(KeyCode::KeyC, false, false);
        h.run_for(0.8);
        assert!((h.game.place_camera().view.camera.fov_y - wide).abs() < 0.01);
    }

    #[test]
    fn a_cannon_puts_you_where_its_sight_says() {
        let mut h = Harness::new();
        h.run_until("terrain", 40.0, |g| g.is_idle());
        // Down on the stony world, east of home.
        let ground = Stony::new(1234).height(420, 0);
        let settle = |h: &mut Harness| {
            h.game.run_command(&format!("tp 420 {} 0", ground + 2));
            h.run_until("the ground below", 40.0, |g| g.is_idle() && g.state.pos.x > 400.0 && g.state.pos.y < 400.0);
        };
        settle(&mut h);
        h.game.run_command("summon cannon");
        h.run_until("getting in", 10.0, |g| g.rides.nearest(g.state.pos).is_some_and(|_| g.gun().is_some()) || { g.conn.send(ClientMsg::Tend { id: g.rides.nearest(g.state.pos).unwrap_or_default() }); false });
        // The number keys set its power, not what's in hand.
        h.input.key(KeyCode::Digit8, true, false);
        h.frame();
        h.input.key(KeyCode::Digit8, false, false);
        h.run_until("the power", 3.0, |g| g.gun().is_some_and(|g| g.1.power == 80));
        assert_eq!(h.game.inv.selected, 0);
        let seen = |g: &Game| g.gun().and_then(|(.., path)| g.sight.as_ref()?.settled(path));
        // The first way that comes down on an island, and not up against one.
        let ways = [270, 275, 265, 280, 260].into_iter().flat_map(|turn| [84, 85, 83].map(|tilt| (turn, tilt)));
        let shown = ways.into_iter().find_map(|(turn, tilt)| {
            h.game.run_command(&format!("aim {turn} {tilt} 100"));
            h.run_until("the aim", 3.0, |g| g.gun().is_some_and(|g| g.1.turn_degrees() == turn as f64 && g.1.tilt_degrees() == tilt as f64));
            h.run_for(0.1);
            h.run_until("the sight", 20.0, |g| seen(g).is_some());
            h.run_for(0.1);
            seen(&h.game).filter(|(_, lands)| *lands)
        });
        let (shown, _) = shown.expect("nowhere to land");

        // Up it goes, no frame going back or leaping.
        let cannon = h.game.state.ride.unwrap().ride;
        h.input.key(KeyCode::Space, true, false);
        h.run_for(0.1);
        h.input.key(KeyCode::Space, false, false);
        h.run_until("a shot", 20.0, |g| g.state.ride.is_some_and(|s| s.ride != cannon));
        let shot = h.game.state.ride.unwrap().ride;
        let mut last = h.game.rides.pose(shot).unwrap().pos;
        let start = Instant::now();
        while h.game.state.ride.is_some() {
            assert!(start.elapsed().as_secs_f32() < 60.0, "still flying at {last}");
            let frame = Instant::now();
            h.frame();
            let dt = frame.elapsed().as_secs_f64();
            let Some(now) = h.game.rides.pose(shot) else { break };
            assert!(now.pos.distance(last) < dt * oc_core::cannon::FASTEST * 1.8 + 2.0, "from {last} to {} in {dt} s", now.pos);
            last = now.pos;
        }
        assert!((last - shown).with_y(0.0).length() < 6.0 && (last.y - shown.y).abs() < 14.0, "it ended at {last}, not {shown}");
        println!("the sight said {shown}, and it ended at {last}");

        // A beacon there, and it sees what somebody has built.
        let at = last.floor().as_ivec3();
        h.run_until("the land there", 40.0, |g| g.is_idle());
        let top = at.y + 24;
        h.game.run_command(&format!("fill {} {} {} {} {top} {} stone", at.x - 5, top, at.z - 5, at.x + 5, at.z + 5));
        h.game.run_command(&format!("fill {} {y} {} {} {y} {} stone", at.x - 2, at.z - 2, at.x + 2, at.z + 2, y = at.y + 19));
        h.game.run_command(&format!("setblock {} {} {} beacon", at.x, at.y + 20, at.z));
        h.run_until("the roof", 10.0, |g| g.world.block(at.with_y(top)) == Some(STONE) && g.world.block(at + IVec3::Y * 20) == Some(BEACON));
        settle(&mut h);
        h.run_until("getting in again", 10.0, |g| g.gun().is_some() || { g.conn.send(ClientMsg::Tend { id: cannon }); false });
        h.run_until("the roof in its sight", 20.0, |g| seen(g).is_some_and(|(p, _)| (p.y - top as f64 - 1.0).abs() < 1.0));

        // Without the roof the beacon draws the barrel to it.
        let locks = |g: &Game| g.sight.as_ref().map(|s| s.locks().to_vec()).unwrap_or_default();
        assert!(locks(&h.game).is_empty(), "there's a roof over it");
        h.game.run_command(&format!("fill {} {} {} {} {top} {} air", at.x - 5, top, at.z - 5, at.x + 5, at.z + 5));
        h.run_until("a way to the beacon", 20.0, |g| !locks(g).is_empty());
        let lock = locks(&h.game)[0];
        let near = [lock.aim.turn_degrees(), lock.aim.tilt_degrees()].map(|d| d.floor() as u16);
        h.game.run_command(&format!("aim {} {} 40", near[0], near[1]));
        h.run_until("the barrel on the beacon", 5.0, |g| g.gunner.as_ref().is_some_and(|g| g.locked() == Some(lock.beacon)));
        h.run_until("the server to know", 5.0, |g| matches!(g.rides.report, Some(RideReport::Cannon { aim, .. }) if aim == lock.aim));
        let beacon = lock.beacon.as_dvec3() + DVec3::new(0.5, 1.0, 0.5);
        h.run_until("the ring on the beacon", 5.0, |g| seen(g).is_some_and(|(p, _)| (p - beacon).with_y(0.0).length() < 2.0));

        // Locked, it stays there whatever you do, and you can look round.
        let press = |h: &mut Harness, key| {
            h.input.key(key, true, false);
            h.frame();
            h.input.key(key, false, false);
        };
        let locked = |g: &Game| matches!(g.rides.report, Some(RideReport::Cannon { locked: true, .. }));
        press(&mut h, KeyCode::KeyL);
        h.run_until("the lock", 5.0, locked);
        let view = h.game.yaw;
        h.game.look(300.0, 0.0);
        press(&mut h, KeyCode::Digit3);
        press(&mut h, KeyCode::KeyW);
        h.run_for(0.3);
        assert_eq!(h.game.gun().unwrap().1, lock.aim);
        assert!((h.game.yaw - view).abs() > 0.05, "you can't look round");
        press(&mut h, KeyCode::KeyL);
        h.run_until("no lock", 5.0, |g| !locked(g));
        press(&mut h, KeyCode::Digit3);
        h.run_until("its power", 5.0, |g| matches!(g.rides.report, Some(RideReport::Cannon { aim, .. }) if aim.power == 30));

        // One nearby and not as high, shot at some quite other way: the ring over
        // it on the map is enough to be drawn to the best way there.
        let foot = h.game.rides.pose(cannon).unwrap().pos;
        let at = foot.floor().as_ivec3() + IVec3::new(86, 57, 10);
        h.game.run_command(&format!("setblock {} {} {} beacon", at.x, at.y, at.z));
        let there = |g: &Game| locks(g).into_iter().find(|l| l.beacon == at);
        h.run_until("a way to the second beacon", 20.0, |g| there(g).is_some());
        let lock = there(&h.game).unwrap();
        let other = |a: &Aim| a.along().angle_between(lock.aim.along()).min(a.along().angle_between(lock.dir)) > 0.15;
        let aim = oc_core::cannon::aims_at(foot, at.as_dvec3() + DVec3::new(0.5, 1.0, 0.5), false).into_iter().find(other).expect("another way");
        h.game.conn.send(ClientMsg::Aim(aim));
        h.run_until("the barrel on the second beacon", 8.0, |g| g.gunner.as_ref().is_some_and(|g| g.locked() == Some(at) && g.aim() == lock.aim));
    }

    #[test]
    fn eating_dying_and_chests() {
        let mut h = Harness::with_mode(GameMode::Survival);
        h.run_until("terrain", 40.0, |g| g.is_idle());
        h.run_until("landing", 10.0, |g| g.state.on_ground || g.state.in_water);
        h.run_until("vitals", 5.0, |g| g.you.vitals.health > 0.0);

        // A chest in front: using it opens it, and it takes items.
        let chest = h.game.state.pos.floor().as_ivec3() + IVec3::new(0, 1, -2);
        h.game.run_command(&format!("setblock {} {} {} chest", chest.x, chest.y, chest.z));
        h.game.run_command("give stone 5");
        h.game.yaw = 0.0;
        h.game.pitch = -0.1;
        h.run_until("a chest", 5.0, |g| g.target.is_some_and(|t| t.id.is_chest()) && g.inv.held().is_some());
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
        h.run_until("death", 20.0, |g| g.you.died.is_some());
        h.run_until("waking up", 10.0, |g| g.you.vitals.health > 15.0);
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
        let at = hit.block + hit.normal;
        assert!(!place::overlaps(&h.game.state, at, STONE));
        h.input.mouse(1, true);
        h.frame();
        h.input.mouse(1, false);
        assert_eq!(h.game.world.block(at), Some(STONE), "placement not predicted");
        h.run_until("place ack", 5.0, |g| g.pending_edits.is_empty());
        h.run_for(0.2);
        assert_eq!(h.game.world.block(at), Some(STONE), "server rejected placement");

        h.frame();
        assert_eq!(h.game.target.map(|t| t.block), Some(at));
        h.input.mouse(0, true);
        h.frame();
        h.input.mouse(0, false);
        h.run_until("break ack", 5.0, |g| g.pending_edits.is_empty());
        h.run_for(0.2);
        assert_eq!(h.game.world.block(at), Some(AIR));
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
        let (mut h, feet) = Harness::on_a_platform(GameMode::Survival);
        assert_eq!(h.game.state.mode, GameMode::Survival);

        // Put a dirt block at head height in front, on something so it
        // doesn't fall, and look at it.
        let target = feet + IVec3::new(0, 1, -2);
        h.game.run_command(&format!("setblock {} {} {} glass", target.x, target.y - 1, target.z));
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
        h.game.run_command(&format!("setblock {} {} {} air", target.x, target.y - 1, target.z));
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
