//! The client/server protocol.
//!
//! Single-player runs the authoritative server in-process and talks to it
//! over [`local_pair`], which moves messages through channels without
//! serialising. Every message is nonetheless serde-serialisable and covered
//! by the [`wire`] codec, so a socket transport can be added without touching
//! game code.

pub mod commands;

use std::sync::Arc;

use glam::{DVec3, IVec3};
use oc_core::physics::{InputCmd, PlayerState};
use oc_core::sea::{PocketId, SeaState};
use oc_core::structure::{Kind, StructureId};
use oc_core::{BlockId, ChunkPos, ColumnPos, InvAction, Inventory, ItemStack, ViewDistance};
use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 5;

pub type PlayerId = u32;
pub type EntityId = u64;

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
    /// Places the held item's block.
    PlaceBlock { seq: u32, pos: IVec3, block: BlockId },
    Inventory { seq: u32, action: InvAction },
    /// Breaks a block of a raft or platform, by its cell in the structure.
    BreakOn { seq: u32, structure: StructureId, cell: IVec3 },
    /// Adds the held block to a raft or platform.
    PlaceOn { seq: u32, structure: StructureId, cell: IVec3, block: BlockId },
    /// Works a machine part: turns a crank, throws a switch, calls the lift.
    Use { pos: IVec3 },
    SetViewDistance(ViewDistance),
    /// A chat line, broadcast to everyone.
    Chat(String),
    /// A command line without the leading `/` (see [`commands`]).
    Command(String),
    Disconnect,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum ServerMsg {
    Welcome {
        player: PlayerId,
        seed: u64,
        state: PlayerState,
        yaw: f32,
        pitch: f32,
        view: ViewDistance,
        time: WorldTime,
        /// A meadow above a sea, rather than classic terrain.
        two_places: bool,
    },
    /// Sky heightmap for a column; always sent before the column's first chunk.
    Column { pos: ColumnPos, heights: Arc<[u8]> },
    /// Encoded chunk blocks (see `oc_core::codec`). Shared so one encoding
    /// can be broadcast to many clients.
    Chunk { pos: ChunkPos, data: Arc<[u8]> },
    /// The chunk left the client's view. When a column's last chunk is
    /// unloaded the client drops the column too.
    UnloadChunk { pos: ChunkPos },
    BlockUpdates(Vec<(IVec3, BlockId)>),
    HeightUpdates { pos: ColumnPos, cells: Vec<(u16, i32)> },
    EditAck { seq: u32 },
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
    /// An entity left view or was removed; `collector` picked it up.
    EntityRemove { id: EntityId, collector: Option<PlayerId> },
    /// Another player's mining progress on a block (0..=9), or `None` when
    /// they stop.
    DigProgress { player: PlayerId, pos: IVec3, stage: Option<u8> },
    /// Another player broke a block here (for particles and sound).
    BlockBroken { pos: IVec3, block: BlockId },
    /// The sea's level and weather. Between these the client carries the
    /// level on at `rate`.
    Sea(SeaState),
    /// An enclosed space with its own water, as runs of cells along x.
    Pocket { id: PocketId, level: f64, lip: i32, runs: Vec<(IVec3, u16)> },
    PocketLevels(Vec<(PocketId, f64)>),
    PocketGone(PocketId),
    /// A raft or platform appeared, or its blocks changed.
    Structure { id: StructureId, kind: Kind, pos: DVec3, vel: f64, blocks: Vec<(IVec3, BlockId)> },
    /// New height and vertical speed of structures that moved.
    StructureMoves(Vec<(StructureId, f64, f64)>),
    StructureGone(StructureId),
    Vitals(Vitals),
    /// You died; the bag with your things is where it happened.
    Died { reason: String },
    /// Blocks are about to give way.
    Creak(Vec<IVec3>),
    /// Blocks on their way down. They are gone from `from` already.
    Falling(Vec<Fall>),
    /// Machine parts that turn, in revolutions per second. Parts not named
    /// stand still.
    Turning(Vec<(IVec3, f32)>),
    /// What there is to do next.
    Goal(Goal),
    Disconnect { reason: String },
}

/// The next thing to do, going by where a player is and what still works.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Goal {
    Explore,
    Dive,
    PumpRoom,
    Winch,
    Drain,
    Free,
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
}

impl WorldTime {
    /// Fraction of the day in [0, 1): 0 = sunrise, 0.25 = noon, 0.5 = sunset.
    pub fn day_fraction(&self, extra_seconds: f64) -> f64 {
        let t = self.ticks as f64 + extra_seconds * self.tick_rate as f64;
        (t / self.day_length.max(1) as f64).fract()
    }

    /// Where the moon is in its cycle, in [0, 1): 0 = full, 0.5 = new. It
    /// moves on at sunrise, so a night never changes phase partway through.
    pub fn moon_phase(&self, extra_seconds: f64) -> f64 {
        let t = self.ticks as f64 + extra_seconds * self.tick_rate as f64;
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

/// Message endpoints. Implemented by the in-process transport today and by a
/// network transport later.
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
        let client = vec![
            ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: "p".into(), view: ViewDistance::default() },
            ClientMsg::Input(InputCmd { seq: 9, yaw: 1.5, pitch: -0.2, forward: 1, strafe: -1, buttons: 5, speed_level: 4 }),
            ClientMsg::BreakBlock { seq: 1, pos: IVec3::new(-5, 70, 1_000_000) },
            ClientMsg::PlaceBlock { seq: 2, pos: IVec3::new(1, 2, 3), block: BlockId(4) },
            ClientMsg::StartDig { pos: IVec3::new(4, 5, 6) },
            ClientMsg::BreakOn { seq: 4, structure: 2, cell: IVec3::new(-1, 0, 2) },
            ClientMsg::PlaceOn { seq: 5, structure: 2, cell: IVec3::new(1, 1, 2), block: BlockId(9) },
            ClientMsg::Use { pos: IVec3::new(1, -8, 0) },
            ClientMsg::AbortDig,
            ClientMsg::Inventory {
                seq: 3,
                action: InvAction::Spread { slots: vec![oc_core::SlotRef::Inv(3), oc_core::SlotRef::Grid(1)], one_each: true },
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
                state: PlayerState { pos: DVec3::new(0.5, 64.0, -3.25), ..Default::default() },
                yaw: 1.0,
                pitch: -0.5,
                view: ViewDistance::default(),
                time: WorldTime { ticks: 5, day_length: 24000, tick_rate: 20 },
                two_places: true,
            },
            ServerMsg::Column { pos: ColumnPos::new(-1, 2), heights: Arc::from(vec![1u8, 2, 3]) },
            ServerMsg::Chunk { pos: ChunkPos::new(1, -2, 3), data: Arc::from(vec![9u8; 100]) },
            ServerMsg::UnloadChunk { pos: ChunkPos::new(0, 0, 0) },
            ServerMsg::BlockUpdates(vec![(IVec3::new(1, 2, 3), BlockId(1))]),
            ServerMsg::HeightUpdates { pos: ColumnPos::new(3, 4), cells: vec![(5, -100)] },
            ServerMsg::EditAck { seq: 77 },
            ServerMsg::PlayerState { ack: 3, state: PlayerState { mode: oc_core::GameMode::Creative, ..Default::default() }, teleport: true },
            ServerMsg::Chat { kind: ChatKind::Error, text: "nope".into() },
            ServerMsg::PlayerList(vec!["a".into(), "b".into()]),
            ServerMsg::Inventory { ack: 9, inv: Box::new(inv) },
            ServerMsg::EntitySpawn { id: 7, kind: EntityKind::Item(stack), pos: DVec3::ONE, vel: DVec3::Y },
            ServerMsg::EntityMoves(vec![(7, DVec3::new(1.0, 2.0, 3.0))]),
            ServerMsg::EntityRemove { id: 7, collector: Some(1) },
            ServerMsg::DigProgress { player: 2, pos: IVec3::ONE, stage: Some(4) },
            ServerMsg::BlockBroken { pos: IVec3::ONE, block: BlockId(2) },
            ServerMsg::Time(WorldTime { ticks: 1, day_length: 2, tick_rate: 20 }),
            ServerMsg::Sea(SeaState { enabled: true, level: -1.5, rate: 0.03, storm: 0.5, ..Default::default() }),
            ServerMsg::Pocket { id: 3, level: -8.0, lip: 4, runs: cell_runs([IVec3::ZERO, IVec3::X, IVec3::Y]) },
            ServerMsg::PocketLevels(vec![(3, -7.5)]),
            ServerMsg::PocketGone(3),
            ServerMsg::Structure { id: 1, kind: Kind::Raft, pos: DVec3::ONE, vel: 0.1, blocks: vec![(IVec3::X, BlockId(9))] },
            ServerMsg::StructureMoves(vec![(1, 2.5, -0.1)]),
            ServerMsg::StructureGone(1),
            ServerMsg::Vitals(Vitals { health: 12.5, ..Vitals::FULL }),
            ServerMsg::Died { reason: "fell".into() },
            ServerMsg::Creak(vec![IVec3::ONE]),
            ServerMsg::EntitySpawn { id: 8, kind: EntityKind::Bag { chest: false }, pos: DVec3::ONE, vel: DVec3::ZERO },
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
