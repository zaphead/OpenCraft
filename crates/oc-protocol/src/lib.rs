//! The client/server protocol.
//!
//! Single-player runs the authoritative server in-process and talks to it
//! over [`local_pair`], which moves messages through channels without
//! serialising. For players elsewhere, `oc-net` stands between such a pair
//! and a socket, and moves the same messages with the [`wire`] codec.

pub mod commands;

use std::sync::Arc;

use glam::{DVec3, IVec2, IVec3, Vec3};
use oc_core::cannon::Aim;
use oc_core::entity::Animal;
use oc_core::water::Surface;
use oc_core::physics::{InputCmd, PlayerState};
use oc_core::power::Reading;
use oc_core::{BlockId, ChunkPos, ColumnPos, InvAction, Inventory, ItemId, ItemStack, RideKind, Seat, Slot, Terrain, ViewDistance};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 27;

pub type PlayerId = u32;
pub type EntityId = u64;

/// What somebody may do on a shared world.
#[derive(Copy, Clone, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Role {
    /// Plays: no commands beyond asking who's on.
    #[default]
    Player,
    /// May use the commands for building and getting about.
    Trusted,
    /// May do everything, including who else may.
    Owner,
}

impl Role {
    pub const ALL: [Role; 3] = [Role::Player, Role::Trusted, Role::Owner];

    pub fn name(self) -> &'static str {
        match self {
            Role::Player => "player",
            Role::Trusted => "trusted",
            Role::Owner => "owner",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ClientMsg {
    Hello { protocol: u32, name: String, view: ViewDistance },
    /// One fixed physics tick of player intent.
    Input(InputCmd),
    /// Started mining a block (survival). The server times the dig from
    /// here and shows the progress to other players.
    StartDig { pos: IVec3 },
    /// Stopped mining without breaking the block.
    AbortDig,
    /// Block edits and inventory actions share one sequence: edits are
    /// acknowledged with [`ServerMsg::EditAck`] and inventory snapshots name
    /// the last sequence they include, so predictions can be reconciled.
    BreakBlock { seq: u32, pos: IVec3 },
    /// Uses the held block on a face of the one at `hit`, looking towards a
    /// side. Both ends work out where it goes with `oc_core::place`.
    /// A bucket is filled from the water at `hit`, or poured out against it,
    /// and a ride is set down.
    PlaceBlock { seq: u32, hit: IVec3, normal: IVec3, look: u8 },
    /// `item` is what the action is for, where slots sort themselves: see
    /// [`Inventory::aim`].
    Inventory { seq: u32, action: InvAction, item: Option<ItemId> },
    /// Works a door, gate, switch, bellows or lift, or tills the ground with a
    /// hoe.
    Use { seq: u32, pos: IVec3 },
    /// Hangs wire from one insulator to another, or takes down what hangs
    /// there.
    Hang { seq: u32, from: IVec3, to: IVec3 },
    /// Pointing at something electric, or no longer.
    Watch(Option<IVec3>),
    /// Hits an animal with whatever is held, or takes a ride apart.
    Strike { id: EntityId },
    /// Offers an animal what's held: food, or the shears. Climbs into a ride,
    /// or sends a lift off.
    Tend { id: EntityId },
    /// Gets out of the ride you're in.
    GetOut,
    /// Sets the cannon you're at.
    Aim(Aim),
    /// Lock it that way, or let it be aimed again.
    LockAim(bool),
    /// Lights a cannon from beside it, with a bag in it, or puts it out.
    Light { id: EntityId },
    SetViewDistance(ViewDistance),
    /// A chat line, broadcast to everyone.
    Chat(String),
    /// A command line without the leading `/` (see [`commands`]).
    Command(String),
    Disconnect,
}

/// Land from before the terrain generator last changed. The generator leaves
/// it out, and can't say what's there.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct OldLand {
    /// Columns of chunks among the islands that it covers.
    pub columns: Vec<IVec2>,
    pub isles: Vec<OldIsle>,
    /// The mill, the orchard and the lighthouse, if home is part of it.
    pub home: Option<[IVec3; 3]>,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct OldIsle {
    pub middle: DVec3,
    pub radius: f64,
    /// The word for its kind.
    pub kind: String,
    pub great: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome {
        player: PlayerId,
        seed: u64,
        terrain: Terrain,
        state: PlayerState,
        yaw: f32,
        pitch: f32,
        view: ViewDistance,
        time: WorldTime,
        role: Role,
        /// `None` if the generator can tell all there is.
        old: Option<Box<OldLand>>,
    },
    /// What a part of the old land looks like from afar: a chunk of cells two
    /// blocks wide, encoded as any other. `left` more are to come.
    OldLook { at: IVec3, data: Arc<[u8]>, left: u32 },
    /// The same of a part somebody has changed: everything that's there now.
    Look { at: IVec3, data: Arc<[u8]> },
    /// Sky heightmap for a column; always sent before the column's first chunk.
    Column { pos: ColumnPos, heights: Arc<[u8]> },
    /// Encoded chunk blocks (see `oc_core::codec`). Shared so one encoding
    /// can be broadcast to many clients.
    Chunk { pos: ChunkPos, data: Arc<[u8]> },
    /// The chunk left the client's view. When a column's last chunk is
    /// unloaded the client drops the column too.
    UnloadChunk { pos: ChunkPos },
    BlockUpdates(Vec<(IVec3, BlockId)>),
    /// Where water now stands and how it runs; dry when its top is its bed.
    Water(Vec<Surface>),
    /// Heightmap cells that changed: index, new top, new bottom.
    HeightUpdates { pos: ColumnPos, cells: Vec<(u16, i32, i32)> },
    /// An edit was carried out, or refused: then whatever was predicted for it
    /// must be put back.
    EditAck { seq: u32, ok: bool },
    /// Authoritative player state after processing input `ack`.
    PlayerState { ack: u32, state: PlayerState, teleport: bool },
    Time(WorldTime),
    /// A line for the chat log: player chat or command feedback.
    Chat { kind: ChatKind, text: String },
    /// Names of everyone connected, for completion and the player list.
    PlayerList(Vec<String>),
    /// The player's whole inventory after processing every action up to
    /// sequence `ack`.
    Inventory { ack: u32, inv: Box<Inventory> },
    /// An entity came into view.
    EntitySpawn { id: EntityId, kind: EntityKind, pos: DVec3, vel: DVec3 },
    /// Positions of entities that moved this tick.
    EntityMoves(Vec<(EntityId, DVec3)>),
    /// Where rides are now, at a tick of the server's. Everyone in them goes
    /// along.
    RideMoves { tick: u64, moves: Vec<(EntityId, RidePose)> },
    /// What a lift has on it besides people, and where from its middle. None
    /// of that moves by itself till the lift is there.
    Loads { ride: EntityId, loads: Vec<(EntityId, DVec3)> },
    /// What's in the hold of a lift, which lies on it for all to see.
    Cargo { ride: EntityId, cargo: Vec<Slot> },
    /// What keeps the lift you wanted from running.
    InTheWay(IVec3),
    /// How the ride you're in is doing.
    Riding(RideReport),
    /// A cannon went off: where its barrel ends, and which way it points.
    Bang { pos: DVec3, along: Vec3, electric: bool },
    /// What the ground is like around the beacons near a cannon you're at.
    Beacons(Vec<Survey>),
    /// Where your things are lying, for the compass.
    Lost(Vec<DVec3>),
    /// An entity left view or was removed; `collector` picked it up.
    EntityRemove { id: EntityId, collector: Option<PlayerId> },
    /// Another player's mining progress on a block (0..=9), or `None` when
    /// they stop.
    DigProgress { player: PlayerId, pos: IVec3, stage: Option<u8> },
    /// Another player broke a block here (for particles and sound).
    BlockBroken { pos: IVec3, block: BlockId },
    /// An animal was hit; the last blow has it fall over.
    EntityHurt { id: EntityId, died: bool },
    /// How hard it rains and the wind blows, each 0 to 1.
    Weather(Weather),
    /// The furnace you have open.
    Furnace(FurnaceState),
    /// Wires hung between insulators, and those taken down.
    Spans { hung: Vec<(IVec3, IVec3)>, cut: Vec<(IVec3, IVec3)> },
    /// How whatever you point at is doing.
    Power(Box<Reading>),
    Vitals(Vitals),
    /// You died.
    Died { reason: String },
    /// Things you've held for the first time, for the field guide: all there
    /// have been as you join, then each as it comes.
    Found(Vec<ItemId>),
    /// Blocks are about to give way.
    Creak(Vec<IVec3>),
    /// Blocks on their way down. They are gone from `from` already.
    Falling(Vec<Fall>),
    /// Loose ground breaks up and tumbles.
    Rubble(Vec<Piece>),
    /// A tree goes over. It's gone from where it stood already.
    Topple(Box<Topple>),
    /// What you may do here has changed.
    Role(Role),
    /// How far you'll be shown, which may be less than you asked for.
    View(ViewDistance),
    /// Another player came near enough to see.
    BodySpawn { id: PlayerId, name: String, held: Option<ItemId>, pose: BodyPose },
    /// Other players that moved or looked round this tick.
    BodyMoves(Vec<(PlayerId, BodyPose)>),
    BodyHeld { id: PlayerId, held: Option<ItemId> },
    /// Another player swung their arm.
    BodySwing { id: PlayerId },
    /// Another player was hurt.
    BodyHurt { id: PlayerId },
    BodyGone { id: PlayerId },
    Disconnect { reason: String },
}

/// Where a ride is, which way it's turned, and how far up it points.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct RidePose {
    pub pos: DVec3,
    pub yaw: f32,
    pub pitch: f32,
}

/// What whoever is in a ride should know about it.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum RideReport {
    Balloon {
        /// Seconds of burning it has fuel for.
        fuel: f32,
        /// Standing on something, so it's safe to get out.
        landed: bool,
    },
    Cannon {
        aim: Aim,
        load: Load,
        /// It has a bag to fire, rather than you.
        bag: bool,
        /// Nobody can aim it till it's unlocked.
        locked: bool,
    },
    /// Flying through the air, and whether it's time for a parachute.
    Shot { over: bool },
    Lift {
        /// How high it's going.
        to: i32,
        /// How much of the power it needs its grid gives it, 0 to 1.
        level: f32,
        held: Option<LiftHeld>,
    },
    Skiff {
        /// Watt-hours in it, and the watts it draws.
        has: f32,
        draws: f32,
        /// Set down, and whether there's something right under it.
        down: bool,
        over: bool,
        /// The last dock it stood on, and how well the grid of the one it's on
        /// now runs.
        dock: Option<IVec3>,
        level: Option<f32>,
    },
}

/// What a cannon has to fire with.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum Load {
    /// Pieces of powder.
    Powder(u8),
    /// Watt-hours, and how well the grid it's wired to runs, if it's wired to
    /// any.
    Charge { has: f32, level: Option<f32> },
}

/// Why a lift hangs where it is.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum LiftHeld {
    NoPower,
    Blocked,
}

/// The ground around a beacon: the highest block of each column, row by row
/// from its corner, [`SURVEY`] wide.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Survey {
    pub beacon: IVec3,
    pub corner: IVec2,
    pub tops: Vec<(i16, BlockId)>,
}

pub const SURVEY: i32 = 64;
/// The height there of nothing at all.
pub const NOTHING: i16 = i16::MIN;

/// How another player stands.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct BodyPose {
    pub pos: DVec3,
    pub yaw: f32,
    pub pitch: f32,
    pub flags: u8,
    /// What they're in, if anything. `pos` is where that has them.
    pub ride: Option<Seat>,
}

impl BodyPose {
    pub const ON_GROUND: u8 = 1;
    pub const FLYING: u8 = 2;
    pub const SNEAKING: u8 = 4;
    pub const PARACHUTE: u8 = 8;
    pub const IN_WATER: u8 = 16;

    pub fn new(s: &PlayerState, yaw: f32, pitch: f32) -> Self {
        let flags = [(s.on_ground, Self::ON_GROUND), (s.flying, Self::FLYING), (s.sneaking, Self::SNEAKING), (s.parachuting, Self::PARACHUTE), (s.in_water, Self::IN_WATER)];
        Self { pos: s.pos, yaw, pitch, flags: flags.iter().filter(|f| f.0).map(|f| f.1).sum(), ride: s.ride }
    }

    /// Enough of a player's state to draw them by.
    pub fn state(&self) -> PlayerState {
        let has = |f| self.flags & f != 0;
        PlayerState {
            pos: self.pos,
            on_ground: has(Self::ON_GROUND),
            flying: has(Self::FLYING),
            sneaking: has(Self::SNEAKING),
            parachuting: has(Self::PARACHUTE),
            in_water: has(Self::IN_WATER),
            ride: self.ride,
            ..Default::default()
        }
    }
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Weather {
    /// Rain, or snow when it's cold.
    pub rain: f32,
    pub wind: f32,
    /// How overcast it is besides.
    pub cloud: f32,
}

/// What a furnace is up to.
#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct FurnaceState {
    /// Fuel left of the piece that's burning, and how far along the smelting
    /// is: each 0 to 1.
    pub fire: f32,
    pub done: f32,
    /// Blown hot enough for steel.
    pub hot: bool,
    /// There's iron in it, waiting for coal and the bellows.
    pub wants_heat: bool,
}

/// A block between two places.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Fall {
    pub from: IVec3,
    pub to: IVec3,
    pub block: BlockId,
    /// How long it takes, in ticks.
    pub ticks: u16,
}

/// A tree on its way down (see [`oc_core::felling`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Topple {
    /// The edge of its stump, and which of the four sides it goes to.
    pub hinge: DVec3,
    pub side: u8,
    /// How far it comes down onto that first.
    pub gap: f32,
    /// How far over it goes, in radians, in how many seconds, and how many
    /// blocks it drops after that.
    pub end: f32,
    pub swing: f32,
    pub drop: f32,
    /// All of it, as it stood.
    pub blocks: Vec<(IVec3, BlockId)>,
}

/// Half-size piece of loose ground on its way to rest (see
/// [`oc_core::rubble`]).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Piece {
    pub block: BlockId,
    /// Ticks before it lets go.
    pub delay: u16,
    /// Every place it touches, in half blocks, from where it was.
    pub path: Vec<IVec3>,
}

/// How a player is doing. Each runs from 0 to 20.
#[derive(Copy, Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Vitals {
    pub health: f32,
    pub food: f32,
    pub air: f32,
}

impl Vitals {
    pub const MAX: f32 = 20.0;
    pub const FULL: Vitals = Vitals { health: Self::MAX, food: Self::MAX, air: Self::MAX };
}

impl Default for Vitals {
    fn default() -> Self {
        Self::FULL
    }
}

/// Packs cells into runs along x.
pub fn cell_runs(cells: impl IntoIterator<Item = IVec3>) -> Vec<(IVec3, u16)> {
    let mut all: Vec<IVec3> = cells.into_iter().collect();
    all.sort_unstable_by_key(|c| (c.y, c.z, c.x));
    let mut runs: Vec<(IVec3, u16)> = Vec::new();
    for c in all {
        match runs.last_mut() {
            Some((s, n)) if s.y == c.y && s.z == c.z && s.x + *n as i32 == c.x && *n < u16::MAX => *n += 1,
            _ => runs.push((c, 1)),
        }
    }
    runs
}

pub fn unpack_runs(runs: &[(IVec3, u16)]) -> impl Iterator<Item = IVec3> + '_ {
    runs.iter().flat_map(|(s, n)| (0..*n as i32).map(move |i| *s + IVec3::X * i))
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum EntityKind {
    Item(ItemStack),
    /// Somebody's things, or a chest that lost its footing.
    Bag { chest: bool },
    Animal { kind: Animal, young: bool, shorn: bool },
    /// Something to ride in, with its fire lit or out. A cannon's fire is its
    /// fuse, a bag's is its parachute, and a lift's is that it's on its way.
    /// A cannon may have a bag in it. A lift hangs from its winch, at a height.
    Ride { kind: RideKind, yaw: f32, pitch: f32, lit: bool, bag: bool, winch: Option<i32> },
}

#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChatKind {
    Chat,
    Info,
    Error,
}

#[derive(Copy, Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct WorldTime {
    /// Server ticks since world creation.
    pub ticks: u64,
    /// Ticks in a full day/night cycle.
    pub day_length: u64,
    pub tick_rate: u32,
    /// The land goes through the seasons, and the days get longer and shorter.
    pub seasons: bool,
    /// How many times faster than usual it passes.
    pub speed: u32,
}

impl WorldTime {
    /// Ticks since the world began, some time after this was sent.
    pub fn after(&self, extra_seconds: f64) -> f64 {
        self.ticks as f64 + extra_seconds * (self.tick_rate * self.speed.max(1)) as f64
    }

    /// How far into the year it is, in days, if there is one.
    pub fn day_of_year(&self, extra_seconds: f64) -> Option<f64> {
        self.seasons.then(|| oc_core::season::day_of_year(self.after(extra_seconds)))
    }

    /// Fraction of the day in [0, 1): 0 = sunrise, 0.25 = noon, 0.5 = sunset.
    pub fn day_fraction(&self, extra_seconds: f64) -> f64 {
        let t = self.after(extra_seconds);
        if self.seasons {
            return oc_core::season::sun(t);
        }
        (t / self.day_length.max(1) as f64).fract()
    }

    /// Where the moon is in its cycle, in [0, 1): 0 = full, 0.5 = new. It
    /// moves on at sunrise, so a night never changes phase partway through.
    pub fn moon_phase(&self, extra_seconds: f64) -> f64 {
        let t = self.after(extra_seconds);
        let day = (t / self.day_length.max(1) as f64).floor();
        (day / LUNAR_CYCLE_DAYS as f64).fract()
    }
}

/// Days from one full moon to the next.
pub const LUNAR_CYCLE_DAYS: u64 = 8;

/// How much light the moon gives at `phase` (0 = full, 0.5 = new), 0..1.
/// The lit fraction of the disc, and steeper than that: a half moon is far
/// less than half as bright as a full one.
pub fn moonlight(phase: f64) -> f32 {
    let lit = (1.0 + (phase * std::f64::consts::TAU).cos()) * 0.5;
    lit.powf(1.7) as f32
}

/// Message endpoints.
pub trait Connection: Send {
    type Out;
    type In;
    /// Returns false if the peer is gone.
    fn send(&self, msg: Self::Out) -> bool;
    fn try_recv(&self) -> Result<Option<Self::In>, Disconnected>;
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
#[error("peer disconnected")]
pub struct Disconnected;

pub struct LocalEndpoint<O, I> {
    tx: crossbeam_channel::Sender<O>,
    rx: crossbeam_channel::Receiver<I>,
}

impl<O: Send, I: Send> Connection for LocalEndpoint<O, I> {
    type Out = O;
    type In = I;

    fn send(&self, msg: O) -> bool {
        self.tx.send(msg).is_ok()
    }

    fn try_recv(&self) -> Result<Option<I>, Disconnected> {
        match self.rx.try_recv() {
            Ok(m) => Ok(Some(m)),
            Err(crossbeam_channel::TryRecvError::Empty) => Ok(None),
            Err(crossbeam_channel::TryRecvError::Disconnected) => Err(Disconnected),
        }
    }
}

impl<O, I> LocalEndpoint<O, I> {
    /// Blocks until a message arrives or the timeout elapses.
    pub fn recv_timeout(&self, t: std::time::Duration) -> Result<Option<I>, Disconnected> {
        match self.rx.recv_timeout(t) {
            Ok(m) => Ok(Some(m)),
            Err(crossbeam_channel::RecvTimeoutError::Timeout) => Ok(None),
            Err(crossbeam_channel::RecvTimeoutError::Disconnected) => Err(Disconnected),
        }
    }

    pub fn pending(&self) -> usize {
        self.rx.len()
    }
}

pub type ClientEndpoint = LocalEndpoint<ClientMsg, ServerMsg>;
pub type ServerEndpoint = LocalEndpoint<ServerMsg, ClientMsg>;

/// Creates a connected in-process client/server endpoint pair.
pub fn local_pair() -> (ClientEndpoint, ServerEndpoint) {
    let (c2s_tx, c2s_rx) = crossbeam_channel::unbounded();
    let (s2c_tx, s2c_rx) = crossbeam_channel::unbounded();
    (LocalEndpoint { tx: c2s_tx, rx: s2c_rx }, LocalEndpoint { tx: s2c_tx, rx: c2s_rx })
}

/// Length-prefixed binary framing for byte-stream transports.
pub mod wire {
    use serde::{Serialize, de::DeserializeOwned};

    pub const MAX_FRAME: usize = 8 * 1024 * 1024;

    #[derive(Debug, thiserror::Error)]
    pub enum WireError {
        #[error("frame too large: {0} bytes")]
        TooLarge(usize),
        #[error("malformed message: {0}")]
        Malformed(#[from] postcard::Error),
    }

    /// Appends one framed message to `out`.
    pub fn encode<T: Serialize>(msg: &T, out: &mut Vec<u8>) -> Result<(), WireError> {
        let body = postcard::to_allocvec(msg)?;
        if body.len() > MAX_FRAME {
            return Err(WireError::TooLarge(body.len()));
        }
        out.extend_from_slice(&(body.len() as u32).to_le_bytes());
        out.extend_from_slice(&body);
        Ok(())
    }

    /// Decodes one frame from the front of `buf`. Returns the message and the
    /// number of bytes consumed, or `None` if more data is needed.
    pub fn decode<T: DeserializeOwned>(buf: &[u8]) -> Result<Option<(T, usize)>, WireError> {
        if buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_le_bytes(buf[..4].try_into().unwrap()) as usize;
        if len > MAX_FRAME {
            return Err(WireError::TooLarge(len));
        }
        if buf.len() < 4 + len {
            return Ok(None);
        }
        let msg = postcard::from_bytes(&buf[4..4 + len])?;
        Ok(Some((msg, 4 + len)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_pack_into_runs_and_back() {
        let cells = [IVec3::new(3, 0, 0), IVec3::new(1, 0, 0), IVec3::new(2, 0, 0), IVec3::new(2, 1, 0), IVec3::new(5, 0, 0)];
        let runs = cell_runs(cells);
        assert_eq!(runs.len(), 3);
        let mut back: Vec<IVec3> = unpack_runs(&runs).collect();
        let mut want = cells.to_vec();
        back.sort_by_key(|c| c.to_array());
        want.sort_by_key(|c| c.to_array());
        assert_eq!(back, want);
    }

    #[test]
    fn every_message_roundtrips_through_wire_codec() {
        use oc_core::power::{GridReading, Hours, PartReading};
        let client = vec![
            ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: "p".into(), view: ViewDistance::default() },
            ClientMsg::Input(InputCmd { seq: 9, yaw: 1.5, pitch: -0.2, forward: 1, strafe: -1, buttons: 5, speed_level: 4 }),
            ClientMsg::BreakBlock { seq: 1, pos: IVec3::new(-5, 70, 1_000_000) },
            ClientMsg::PlaceBlock { seq: 2, hit: IVec3::new(1, 2, 3), normal: IVec3::Y, look: 3 },
            ClientMsg::StartDig { pos: IVec3::new(4, 5, 6) },
            ClientMsg::Use { seq: 4, pos: IVec3::new(1, -8, 0) },
            ClientMsg::Strike { id: 8 },
            ClientMsg::Tend { id: 9 },
            ClientMsg::GetOut,
            ClientMsg::Aim(Aim { turn: 35999, tilt: 8412, power: 77 }),
            ClientMsg::LockAim(true),
            ClientMsg::Light { id: 7 },
            ClientMsg::Hang { seq: 5, from: IVec3::ONE, to: IVec3::X * 9 },
            ClientMsg::Watch(Some(IVec3::NEG_ONE)),
            ClientMsg::AbortDig,
            ClientMsg::Inventory {
                seq: 3,
                action: InvAction::Spread { slots: vec![oc_core::SlotRef::Inv(3), oc_core::SlotRef::Grid(1)], one_each: true },
                item: Some(ItemId(3)),
            },
            ClientMsg::SetViewDistance(ViewDistance { horizontal: 20, vertical: 6 }),
            ClientMsg::Chat("hi".into()),
            ClientMsg::Command("tp ~ ~10 ~".into()),
            ClientMsg::Disconnect,
        ];
        let stack = ItemStack::new(oc_core::ItemId::by_name("stone_axe").unwrap(), 1);
        let mut inv = Inventory::default();
        inv.slots[4] = Some(stack);
        inv.cursor = Some(ItemStack { damage: 3, ..stack });
        let server = vec![
            ServerMsg::Welcome {
                player: 1,
                seed: 42,
                terrain: Terrain::Torn,
                state: PlayerState { pos: DVec3::new(0.5, 64.0, -3.25), ..Default::default() },
                yaw: 1.0,
                pitch: -0.5,
                view: ViewDistance::default(),
                time: WorldTime { ticks: 5, day_length: 24000, tick_rate: 20, seasons: true, speed: 1 },
                role: Role::Trusted,
                old: Some(Box::new(OldLand {
                    columns: vec![IVec2::new(-3, 9)],
                    isles: vec![OldIsle { middle: DVec3::ONE, radius: 80.0, kind: "mesa".into(), great: true }],
                    home: Some([IVec3::ONE; 3]),
                })),
            },
            ServerMsg::Column { pos: ColumnPos::new(-1, 2), heights: Arc::from(vec![1u8, 2, 3]) },
            ServerMsg::Chunk { pos: ChunkPos::new(1, -2, 3), data: Arc::from(vec![9u8; 100]) },
            ServerMsg::OldLook { at: IVec3::new(-1, 16, 2), data: vec![1, 2].into(), left: 3 },
            ServerMsg::Look { at: IVec3::new(-1, 16, 2), data: vec![1, 2].into() },
            ServerMsg::UnloadChunk { pos: ChunkPos::new(0, 0, 0) },
            ServerMsg::BlockUpdates(vec![(IVec3::new(1, 2, 3), BlockId(1))]),
            ServerMsg::HeightUpdates { pos: ColumnPos::new(3, 4), cells: vec![(5, -100, i32::MIN)] },
            ServerMsg::EditAck { seq: 77, ok: false },
            ServerMsg::PlayerState { ack: 3, state: PlayerState { mode: oc_core::GameMode::Creative, ..Default::default() }, teleport: true },
            ServerMsg::Chat { kind: ChatKind::Error, text: "nope".into() },
            ServerMsg::PlayerList(vec!["a".into(), "b".into()]),
            ServerMsg::Inventory { ack: 9, inv: Box::new(inv) },
            ServerMsg::EntitySpawn { id: 7, kind: EntityKind::Item(stack), pos: DVec3::ONE, vel: DVec3::Y },
            ServerMsg::EntityMoves(vec![(7, DVec3::new(1.0, 2.0, 3.0))]),
            ServerMsg::EntitySpawn { id: 5, kind: EntityKind::Ride { kind: RideKind::Balloon, yaw: 0.5, pitch: 0.1, lit: true, bag: true, winch: Some(-7) }, pos: DVec3::ONE, vel: DVec3::ZERO },
            ServerMsg::RideMoves { tick: 900, moves: vec![(5, RidePose { pos: DVec3::ONE, yaw: 0.25, pitch: 1.0 })] },
            ServerMsg::Riding(RideReport::Balloon { fuel: 40.0, landed: true }),
            ServerMsg::Riding(RideReport::Cannon { aim: Aim::default(), load: Load::Powder(9), bag: true, locked: true }),
            ServerMsg::Riding(RideReport::Cannon { aim: Aim::default(), load: Load::Charge { has: 90.5, level: Some(0.4) }, bag: false, locked: false }),
            ServerMsg::Riding(RideReport::Shot { over: true }),
            ServerMsg::Riding(RideReport::Skiff { has: 640.5, draws: 400.0, down: false, over: true, dock: Some(IVec3::new(4, 1001, -9)), level: None }),
            ServerMsg::Riding(RideReport::Lift { to: -40, level: 0.5, held: Some(LiftHeld::NoPower) }),
            ServerMsg::Loads { ride: 5, loads: vec![(9, DVec3::Y)] },
            ServerMsg::Cargo { ride: 5, cargo: vec![Some(stack), None] },
            ServerMsg::InTheWay(IVec3::NEG_ONE),
            ServerMsg::Bang { pos: DVec3::ONE, along: Vec3::Y, electric: true },
            ServerMsg::Beacons(vec![Survey { beacon: IVec3::ONE, corner: IVec2::ZERO, tops: vec![(1000, BlockId(3)), (NOTHING, BlockId(0))] }]),
            ServerMsg::Lost(vec![DVec3::ONE]),
            ServerMsg::Spans { hung: vec![(IVec3::ONE, IVec3::X)], cut: vec![(IVec3::ZERO, IVec3::Z)] },
            ServerMsg::Power(Box::new(Reading {
                pos: IVec3::ONE,
                part: PartReading::Timer(true, Hours::Evening),
                grid: Some(GridReading { supply: 60.0, demand: 100.0, level: 0.6, ..Default::default() }),
            })),
            ServerMsg::EntityRemove { id: 7, collector: Some(1) },
            ServerMsg::DigProgress { player: 2, pos: IVec3::ONE, stage: Some(4) },
            ServerMsg::BlockBroken { pos: IVec3::ONE, block: BlockId(2) },
            ServerMsg::Time(WorldTime { ticks: 1, day_length: 2, tick_rate: 20, seasons: false, speed: 3 }),
            ServerMsg::EntityHurt { id: 9, died: true },
            ServerMsg::Weather(Weather { rain: 0.5, wind: 0.25, cloud: 0.75 }),
            ServerMsg::Furnace(FurnaceState { fire: 0.5, done: 0.1, hot: true, wants_heat: false }),
            ServerMsg::EntitySpawn { id: 9, kind: EntityKind::Animal { kind: Animal::Cow, young: true, shorn: false }, pos: DVec3::ONE, vel: DVec3::ZERO },
            ServerMsg::Vitals(Vitals { health: 12.5, ..Vitals::FULL }),
            ServerMsg::Died { reason: "fell".into() },
            ServerMsg::Found(vec![stack.item]),
            ServerMsg::Creak(vec![IVec3::ONE]),
            ServerMsg::EntitySpawn { id: 8, kind: EntityKind::Bag { chest: false }, pos: DVec3::ONE, vel: DVec3::ZERO },
            ServerMsg::Role(Role::Owner),
            ServerMsg::View(ViewDistance { horizontal: 8, vertical: 3 }),
            ServerMsg::BodySpawn { id: 3, name: "b".into(), held: Some(stack.item), pose: BodyPose { pos: DVec3::ONE, yaw: 1.0, pitch: 0.5, flags: 9, ride: Some(Seat { ride: 5, place: 0 }) } },
            ServerMsg::BodyMoves(vec![(3, BodyPose::default())]),
            ServerMsg::BodyHeld { id: 3, held: None },
            ServerMsg::BodySwing { id: 3 },
            ServerMsg::BodyHurt { id: 3 },
            ServerMsg::BodyGone { id: 3 },
            ServerMsg::Disconnect { reason: "bye".into() },
        ];
        let mut buf = Vec::new();
        for m in &client {
            wire::encode(m, &mut buf).unwrap();
        }
        let mut at = 0;
        for m in &client {
            let (d, n): (ClientMsg, usize) = wire::decode(&buf[at..]).unwrap().unwrap();
            assert_eq!(&d, m);
            at += n;
        }
        buf.clear();
        for m in &server {
            wire::encode(m, &mut buf).unwrap();
        }
        let mut at = 0;
        for m in &server {
            let (d, n): (ServerMsg, usize) = wire::decode(&buf[at..]).unwrap().unwrap();
            assert_eq!(&d, m);
            at += n;
        }
        // Partial frames ask for more data.
        assert!(wire::decode::<ServerMsg>(&buf[..3]).unwrap().is_none());
    }
}
