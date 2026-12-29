//! State of a world with two places that isn't blocks: the sea's clock, dry
//! spaces, what players built, moving structures and machines.
//!
//! Block edits are queued by `Server::set_blocks` and worked through once per
//! tick, so one change can lead to the next without recursion.

use std::collections::VecDeque;

use glam::{DVec3, IVec3};
use oc_core::sea::{Pocket, PocketId};
use oc_core::structure::{Kind, Structure, StructureId};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ItemId, ItemStack, Slot, blocks};
use oc_protocol::{ServerMsg, cell_runs, unpack_runs};
use oc_worldgen::places::{Places, TOWER_ROOF};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::waters::PocketInfo;
use crate::Server;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Edit {
    pub pos: IVec3,
    pub old: BlockId,
    pub new: BlockId,
}

/// How far along the great work is.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) enum Drain {
    Shut,
    /// Gates open, for this many ticks so far.
    Opening(u32),
    /// The sea stands where its people want it.
    Tamed(f64),
}

/// A block in the air.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Airborne {
    pub block: BlockId,
    pub lands: u64,
    /// It breaks into its item instead of coming to rest.
    pub shatters: bool,
}

pub(crate) struct Lift {
    pub id: StructureId,
    pub up: bool,
    /// Heights of the deck at the two stations.
    pub bottom: f64,
    pub top: f64,
}

pub(crate) struct Sim {
    /// Ticks the sea has lived through; stands still while nobody is down there.
    pub clock: u64,
    /// When the next storm begins to rise.
    pub storm_at: u64,
    /// Set by command: hold the sea here.
    pub held: Option<f64>,
    pub drain: Drain,
    pub gates: Vec<IVec3>,
    pub gates_open: bool,
    /// Blocks people put there, which need holding up.
    pub built: FxHashSet<IVec3>,
    /// Machine parts, loaded or not.
    pub parts: FxHashMap<IVec3, BlockId>,
    /// Cranks being turned, with ticks left.
    pub cranks: FxHashMap<IVec3, u32>,
    pub pockets: FxHashMap<PocketId, PocketInfo>,
    pub next_id: u32,
    pub edits: Vec<Edit>,
    /// Built blocks that can't hold, and when they'll go.
    pub failing: FxHashMap<IVec3, u64>,
    pub support: FxHashSet<IVec3>,
    pub loose: VecDeque<IVec3>,
    /// Cells whose running water has to be looked at again.
    pub flow: FxHashSet<IVec3>,
    /// Blocks in the air, by where they'll land.
    pub airborne: FxHashMap<IVec3, Airborne>,
    /// What clients were last told about turning parts.
    pub turning: FxHashMap<IVec3, f32>,
    pub lift: Lift,
    /// Share of the asked-for power the lift and drain got.
    pub lift_power: f64,
    pub drain_power: f64,
    /// The drain was opened by command and needs no generators.
    pub free_power: bool,
    pub moved: FxHashMap<StructureId, (f64, f64)>,
    pub storm_was_high: bool,
}

/// Saved form, written next to `level.json`.
#[derive(Serialize, Deserialize)]
struct Saved {
    names: Vec<String>,
    clock: u64,
    storm_at: u64,
    held: Option<f64>,
    level: f64,
    drain: Drain,
    built: Vec<(IVec3, u16)>,
    parts: Vec<(IVec3, u16)>,
    pockets: Vec<SavedPocket>,
    structures: Vec<SavedStructure>,
    lift: (StructureId, bool),
    next_id: u32,
}

#[derive(Serialize, Deserialize)]
struct SavedPocket {
    level: f64,
    lip: i32,
    runs: Vec<(IVec3, u16)>,
    breaches: Vec<IVec3>,
}

#[derive(Serialize, Deserialize)]
struct SavedStructure {
    id: StructureId,
    kind: Kind,
    pos: DVec3,
    blocks: Vec<(IVec3, u16)>,
}

/// Chests and bags, in every kind of world.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct SavedThings {
    pub items: Vec<String>,
    pub chests: Vec<(IVec3, Vec<Slot>)>,
    pub bags: Vec<(DVec3, bool, Vec<ItemStack>)>,
}

impl SavedThings {
    /// Item ids follow the names they were saved with.
    pub fn remap(&mut self) {
        let map: Vec<Option<ItemId>> = self.items.iter().map(|n| ItemId::by_name(n)).collect();
        let fix = |s: &mut ItemStack| match map.get(s.item.0 as usize).copied().flatten() {
            Some(i) => {
                s.item = i;
                s.count = s.count.min(i.def().max_stack);
                s.count > 0
            }
            None => false,
        };
        for (_, slots) in &mut self.chests {
            slots.iter_mut().for_each(|s| *s = s.take().filter_map_mut(fix));
        }
        for (_, _, stacks) in &mut self.bags {
            stacks.retain_mut(fix);
        }
    }
}

trait FilterMapMut<T> {
    fn filter_map_mut(self, f: impl FnMut(&mut T) -> bool) -> Option<T>;
}

impl<T> FilterMapMut<T> for Option<T> {
    fn filter_map_mut(self, mut f: impl FnMut(&mut T) -> bool) -> Option<T> {
        let mut v = self?;
        f(&mut v).then_some(v)
    }
}

/// First storm after this long at sea, and then this far apart.
pub(crate) const FIRST_STORM: u64 = 54_000;

impl Sim {
    fn blank(places: &Places) -> Self {
        let l = &places.layout;
        Self {
            clock: 0,
            storm_at: FIRST_STORM,
            held: None,
            drain: Drain::Shut,
            gates: places.drain_gates(),
            gates_open: false,
            built: FxHashSet::default(),
            parts: FxHashMap::default(),
            cranks: FxHashMap::default(),
            pockets: FxHashMap::default(),
            next_id: 1,
            edits: Vec::new(),
            failing: FxHashMap::default(),
            support: FxHashSet::default(),
            loose: VecDeque::new(),
            flow: FxHashSet::default(),
            airborne: FxHashMap::default(),
            turning: FxHashMap::default(),
            lift: Lift { id: 0, up: false, bottom: TOWER_ROOF as f64 + 1.0, top: l.shaft_top as f64 },
            lift_power: 0.0,
            drain_power: 0.0,
            free_power: false,
            moved: FxHashMap::default(),
            storm_was_high: false,
        }
    }

    pub fn new_id(&mut self) -> u32 {
        self.next_id += 1;
        self.next_id
    }

    pub fn winch_has_motor(&self) -> bool {
        self.parts.iter().any(|(p, b)| {
            *b == blocks::WINCH && oc_core::FACE_DIRS.iter().any(|d| self.parts.get(&(*p + *d)) == Some(&blocks::MOTOR_GENERATOR))
        })
    }

    pub fn tamed(&self) -> bool {
        matches!(self.drain, Drain::Tamed(_))
    }
}

impl Server {
    /// Sets up a world with two places, new or from its save.
    pub(crate) fn load_sim(&mut self, bytes: Option<Vec<u8>>) {
        let generator = self.world.generator();
        let Some(places) = generator.places() else { return };
        let mut sim = Sim::blank(places);
        self.world.sea.state.enabled = true;
        self.world.sea.state.drain = places.layout.drain.as_dvec3() + DVec3::splat(0.5);
        let saved = bytes.and_then(|b| match postcard::from_bytes::<Saved>(&b) {
            Ok(s) => Some(s),
            Err(e) => {
                tracing::error!("reading the sea's save: {e}; starting it afresh");
                None
            }
        });
        if let Some(s) = saved {
            let map = oc_core::block::build_remap(&s.names);
            let block = |id: u16| map.get(id as usize).copied().unwrap_or(blocks::AIR);
            sim.clock = s.clock;
            sim.storm_at = s.storm_at;
            sim.held = s.held;
            sim.drain = if let Drain::Opening(_) = s.drain { Drain::Shut } else { s.drain };
            sim.gates_open = sim.drain != s.drain;
            sim.built = unpack_runs(&s.built).collect();
            sim.parts = s.parts.iter().map(|(p, b)| (*p, block(*b))).filter(|(_, b)| b.is_machine()).collect();
            sim.next_id = s.next_id;
            self.world.sea.state.level = s.level;
            for k in s.pockets {
                let mut pocket = Pocket::new(unpack_runs(&k.runs).collect(), k.lip);
                pocket.level = k.level;
                let id = sim.new_id();
                self.world.sea.put(id, pocket);
                sim.pockets.insert(id, PocketInfo { breaches: k.breaches, ..Default::default() });
            }
            for st in s.structures {
                let mut structure = Structure::new(st.kind, st.pos);
                structure.blocks = st.blocks.iter().map(|(c, b)| (*c, block(*b))).filter(|(_, b)| !b.is_air()).collect();
                self.world.structures.insert(st.id, structure);
            }
            sim.lift.id = s.lift.0;
            sim.lift.up = s.lift.1;
        } else {
            sim.parts = places.relics().into_iter().collect();
            self.world.sea.state.level = crate::waters::calm_level(&sim);
            // The tower's rooms are flooded, but walled off.
            let cache = std::cell::RefCell::new(FxHashMap::default());
            let look = |p: IVec3| {
                let (c, i) = oc_core::split_block(p);
                let b = cache.borrow_mut().entry(c).or_insert_with(|| generator.generate(c)).get(i);
                Some(!b.holds_water())
            };
            if let Some(b) = oc_core::sea::find_basin(&look, places.pump_room(), oc_core::sea::MAX_BASIN) {
                let mut k = Pocket::new(b.cells, b.lip);
                k.level = self.world.sea.state.level;
                let id = sim.new_id();
                self.world.sea.put(id, k);
                sim.pockets.insert(id, PocketInfo::default());
            }
            let t = places.layout.tower;
            let mut lift = Structure::new(Kind::Lift, DVec3::new(t.x as f64, sim.lift.bottom, t.z as f64));
            for z in -2..=2 {
                for x in -2..=2 {
                    if (x, z) != (0, 0) {
                        lift.blocks.insert(IVec3::new(x, 0, z), blocks::HARDWOOD_PLANKS);
                    }
                }
            }
            sim.lift.id = sim.new_id();
            self.world.structures.insert(sim.lift.id, lift);
        }
        self.sim = Some(sim);
    }

    pub(crate) fn save_sim(&self) -> Option<Vec<u8>> {
        let sim = self.sim.as_ref()?;
        let saved = Saved {
            names: oc_core::block::registry_names(),
            clock: sim.clock,
            storm_at: sim.storm_at,
            held: sim.held,
            level: self.world.sea.state.level,
            drain: sim.drain,
            built: cell_runs(sim.built.iter().copied()),
            parts: sim.parts.iter().map(|(p, b)| (*p, b.0)).collect(),
            pockets: self
                .world
                .sea
                .pockets
                .iter()
                .map(|(id, k)| SavedPocket {
                    level: k.level,
                    lip: k.lip,
                    runs: cell_runs(k.cells.iter().copied()),
                    breaches: sim.pockets.get(id).map(|i| i.breaches.clone()).unwrap_or_default(),
                })
                .collect(),
            structures: self
                .world
                .structures
                .iter()
                .map(|(id, s)| SavedStructure {
                    id: *id,
                    kind: s.kind,
                    pos: s.pos,
                    blocks: s.blocks.iter().map(|(c, b)| (*c, b.0)).collect(),
                })
                .collect(),
            lift: (sim.lift.id, sim.lift.up),
            next_id: sim.next_id,
        };
        match postcard::to_allocvec(&saved) {
            Ok(b) => Some(b),
            Err(e) => {
                tracing::error!("saving the sea: {e}");
                None
            }
        }
    }

    /// Everything a joining client needs to know about the sea.
    pub(crate) fn send_sim(&mut self, ci: usize) {
        if self.sim.is_none() {
            return;
        }
        let mut msgs = vec![ServerMsg::Sea(self.world.sea.state)];
        msgs.extend(self.world.sea.pockets.iter().map(|(id, k)| pocket_msg(*id, k)));
        msgs.extend(self.world.structures.iter().map(|(id, s)| structure_msg(*id, s)));
        let turning = &self.sim.as_ref().unwrap().turning;
        msgs.push(ServerMsg::Turning(turning.iter().map(|(p, v)| (*p, *v)).collect()));
        for m in msgs {
            self.clients[ci].send(m);
        }
    }

    pub(crate) fn broadcast(&mut self, msg: ServerMsg) {
        for c in &mut self.clients {
            c.send(msg.clone());
        }
    }

    /// Works out what each player could do next, and says so when it changes.
    fn tick_goals(&mut self) {
        use oc_protocol::Goal;
        let generator = self.world.generator();
        let Some(places) = generator.places() else { return };
        let sim = self.sim.as_ref().unwrap();
        let sea = &self.world.sea;
        let room = places.pump_room();
        let dry = sea.owner.get(&room).and_then(|id| sea.pockets.get(id)).is_some_and(|k| k.level < room.y as f64 + 0.6);
        let (motor, tamed) = (sim.winch_has_motor(), sim.tamed());
        let t = places.layout.tower.as_dvec3();
        for c in &mut self.clients {
            let p = c.state.pos;
            let goal = match p.y < oc_core::UPPER_LAYER_Y as f64 {
                _ if motor && tamed => Goal::Free,
                _ if motor => Goal::Drain,
                false if (p.x - t.x).hypot(p.z - t.z) > 60.0 => Goal::Explore,
                false => Goal::Dive,
                true if dry => Goal::Winch,
                true => Goal::PumpRoom,
            };
            if c.goal != Some(goal) {
                c.goal = Some(goal);
                c.send(ServerMsg::Goal(goal));
            }
        }
    }

    pub(crate) fn tick_sim(&mut self) {
        if self.tick.is_multiple_of(20) {
            self.tick_goals();
        }
        if self.sim.is_none() {
            return;
        }
        self.tick_sea();
        // A change may bring about others; what's left waits for the next tick.
        for _ in 0..4 {
            let edits = std::mem::take(&mut self.sim.as_mut().unwrap().edits);
            if edits.is_empty() {
                break;
            }
            self.note_edits(&edits);
            self.water_edits(&edits);
        }
        self.tick_pockets();
        self.tick_ground();
        self.tick_support();
        self.tick_structures();
        self.tick_machines();
    }

    /// Keeps the records of what's built, and queues what an edit disturbs.
    fn note_edits(&mut self, edits: &[Edit]) {
        let sim = self.sim.as_mut().unwrap();
        for e in edits {
            if e.new.is_machine() {
                sim.parts.insert(e.pos, e.new);
            } else {
                sim.parts.remove(&e.pos);
                sim.cranks.remove(&e.pos);
            }
            if !e.new.def().solid && !e.new.is_machine() && e.new != blocks::ROPE {
                sim.built.remove(&e.pos);
                sim.failing.remove(&e.pos);
            }
            sim.support.insert(e.pos);
            for d in oc_core::FACE_DIRS {
                sim.support.insert(e.pos + d);
            }
            // Ground that may now slide: beside the change, and up the face.
            for dy in 0..=5 {
                sim.loose.push_back(e.pos + IVec3::Y * dy);
                for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
                    sim.loose.push_back(e.pos + d + IVec3::Y * dy);
                }
            }
            if e.pos.y >= oc_core::UPPER_LAYER_Y {
                sim.flow.insert(e.pos);
                sim.flow.extend(oc_core::FACE_DIRS.iter().map(|d| e.pos + *d));
                // What stands beside the cell above may now spill or not.
                sim.flow.extend([IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z].iter().map(|d| e.pos + *d + IVec3::Y));
            }
        }
    }

    /// Whether water can pass through a cell.
    pub(crate) fn is_open(&self, p: IVec3) -> bool {
        self.world.block(p).is_some_and(|b| !b.holds_water())
    }
}

pub(crate) fn pocket_msg(id: PocketId, k: &Pocket) -> ServerMsg {
    ServerMsg::Pocket { id, level: k.level, lip: k.lip, runs: cell_runs(k.cells.iter().copied()) }
}

pub(crate) fn structure_msg(id: StructureId, s: &Structure) -> ServerMsg {
    let blocks = s.blocks.iter().map(|(c, b)| (*c, *b)).collect();
    ServerMsg::Structure { id, kind: s.kind, pos: s.pos, vel: s.vel, blocks }
}
