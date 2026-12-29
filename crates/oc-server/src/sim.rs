//! What a world knows beyond its blocks: what people built, what is growing,
//! what is falling, and the things kept in chests, furnaces and bags.
//!
//! Block edits are queued by `Server::set_blocks` and worked through once per
//! tick, so one change can lead to the next without recursion.

use std::collections::VecDeque;

use glam::{DVec3, IVec3};
use oc_core::blocks::*;
use oc_core::entity::Animal;
use oc_core::world::BlockAccess;
use oc_core::{BlockId, FACE_DIRS, ItemId, ItemStack, Slot};
use oc_protocol::{ServerMsg, cell_runs, unpack_runs};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::animals::Beast;
use crate::furnace::Furnace;
use crate::water::{Shores, Waters};
use crate::weather::Sky;
use crate::{SIDES, Server};

const SIM_FILE: &str = "world.bin";

#[derive(Clone, Copy, Debug)]
pub(crate) struct Edit {
    pub pos: IVec3,
    pub old: BlockId,
    pub new: BlockId,
}

/// A block in the air.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Airborne {
    pub block: BlockId,
    pub lands: u64,
}

#[derive(Default)]
pub(crate) struct Sim {
    /// Blocks people put there, which need holding up.
    pub built: FxHashSet<IVec3>,
    pub edits: Vec<Edit>,
    /// Built blocks that can't hold, and when they'll go.
    pub failing: FxHashMap<IVec3, u64>,
    pub support: FxHashSet<IVec3>,
    /// Ground that may give way, and to which side if only one has changed.
    pub loose: VecDeque<(IVec3, Option<IVec3>)>,
    pub water: Waters,
    pub shores: Shores,
    /// Blocks in the air, by where they'll land.
    pub airborne: FxHashMap<IVec3, Airborne>,
    /// Pieces of loose ground on their way, by the cell they'll rest in.
    pub pieces: FxHashMap<IVec3, crate::rubble::Coming>,
    /// Living blocks, and the world time they next change at.
    pub growing: FxHashMap<IVec3, u64>,
    pub furnaces: FxHashMap<IVec3, Furnace>,
    /// Squeezed bellows, and the tick they spring back.
    pub bellows: FxHashMap<IVec3, u64>,
    pub sky: Sky,
    /// Regions whose animals have been put there.
    pub settled: FxHashSet<(i32, i32)>,
    /// The miller's chest has been opened.
    pub looted: bool,
}

/// Saved form, written next to `level.json`. Blocks and items follow the
/// names they were saved with, so either list can grow.
#[derive(Serialize, Deserialize)]
struct Saved {
    items: Vec<String>,
    built: Vec<(IVec3, u16)>,
    growing: Vec<(IVec3, u64)>,
    furnaces: Vec<(IVec3, Furnace)>,
    chests: Vec<(IVec3, Vec<Slot>)>,
    bags: Vec<(DVec3, bool, Vec<ItemStack>)>,
    animals: Vec<SavedAnimal>,
    settled: Vec<(i32, i32)>,
    sky: Sky,
    looted: bool,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedAnimal {
    pub kind: Animal,
    pub pos: DVec3,
    pub health: f32,
    /// Ticks until it's grown, can breed again, and has its fleece back.
    pub waits: [u32; 3],
}

/// Turns a stack saved under other item ids into today's.
fn renamed(map: &[Option<ItemId>], s: ItemStack) -> Option<ItemStack> {
    let item = map.get(s.item.0 as usize).copied().flatten()?;
    let count = s.count.min(item.def().max_stack);
    (count > 0).then_some(ItemStack { item, count, ..s })
}

impl Server {
    pub(crate) fn load_sim(&mut self) {
        let Some(bytes) = self.storage.load_side(SIM_FILE) else { return };
        let s: Saved = match postcard::from_bytes(&bytes) {
            Ok(s) => s,
            Err(e) => {
                tracing::error!("reading {SIM_FILE}: {e}; chests and animals start afresh");
                return;
            }
        };
        let map: Vec<Option<ItemId>> = s.items.iter().map(|n| ItemId::by_name(n)).collect();
        let slot = |s: Slot| s.and_then(|s| renamed(&map, s));
        self.sim = Sim {
            built: unpack_runs(&s.built).collect(),
            growing: s.growing.into_iter().collect(),
            furnaces: s.furnaces.into_iter().map(|(p, f)| (p, Furnace { slots: f.slots.map(slot), ..f })).collect(),
            settled: s.settled.into_iter().collect(),
            sky: s.sky,
            looted: s.looted,
            ..Default::default()
        };
        self.chests = s.chests.into_iter().map(|(p, c)| (p, c.into_iter().map(slot).collect())).collect();
        for (pos, chest, items) in s.bags {
            self.add_bag(pos, items.into_iter().filter_map(|s| renamed(&map, s)).collect(), chest);
        }
        for a in s.animals {
            let id = self.items.new_id();
            self.animals.insert(id, Beast::load(a));
        }
    }

    pub(crate) fn save_sim(&self) {
        let sim = &self.sim;
        let saved = Saved {
            items: ItemId::all().map(|i| i.def().name.to_string()).collect(),
            built: cell_runs(sim.built.iter().copied()),
            growing: sim.growing.iter().map(|(p, t)| (*p, *t)).collect(),
            furnaces: sim.furnaces.iter().map(|(p, f)| (*p, f.clone())).collect(),
            chests: self.chests.iter().map(|(p, s)| (*p, s.clone())).collect(),
            bags: self.bags.values().map(|b| (b.pos, b.chest, b.items.clone())).collect(),
            animals: self.animals.values().map(Beast::save).collect(),
            settled: sim.settled.iter().copied().collect(),
            sky: sim.sky,
            looted: sim.looted,
        };
        match postcard::to_allocvec(&saved) {
            Ok(b) => self.storage.save_side(SIM_FILE, b),
            Err(e) => tracing::error!("saving {SIM_FILE}: {e}"),
        }
    }

    pub(crate) fn broadcast(&mut self, msg: ServerMsg) {
        for c in &mut self.clients {
            c.send(msg.clone());
        }
    }

    pub(crate) fn tick_sim(&mut self) {
        // A change may bring about others; what's left waits for the next tick.
        for _ in 0..4 {
            let edits = std::mem::take(&mut self.sim.edits);
            if edits.is_empty() {
                break;
            }
            self.disturb_water(&edits);
            self.note_edits(&edits);
        }
        self.tick_weather();
        self.tick_water();
        self.tick_ground();
        self.tick_support();
        self.tick_growth();
        self.tick_furnaces();
    }

    /// Keeps the records of what's built, and queues what an edit disturbs.
    fn note_edits(&mut self, edits: &[Edit]) {
        let mut halves = Vec::new();
        for e in edits {
            // Half a door is no door.
            if let Some((off, other)) = e.old.other_half()
                && !e.new.is_door()
                && self.world.block(e.pos + off).is_some_and(|b| b.is_door() && (b.def().variant ^ other.def().variant) & 8 == 0)
            {
                halves.push((e.pos + off, AIR));
            }
            self.note_growth(e);
            let sim = &mut self.sim;
            if !e.new.def().solid && e.new != ROPE {
                sim.built.remove(&e.pos);
                sim.failing.remove(&e.pos);
            }
            sim.support.insert(e.pos);
            for d in FACE_DIRS {
                sim.support.insert(e.pos + d);
            }
            // Ground that may now slide: what it held up or down, and what
            // stood against it. Faces turned another way stay as they were,
            // or one slip would run along a whole shore.
            if e.old.def().solid || e.new.def().solid {
                for dy in -1..=1 {
                    sim.loose.push_back((e.pos + IVec3::Y * dy, None));
                }
                if !e.new.is_full() {
                    for d in SIDES {
                        for dy in 0..=5 {
                            sim.loose.push_back((e.pos + d + IVec3::Y * dy, Some(-d)));
                        }
                    }
                }
            }
        }
        if !halves.is_empty() {
            self.set_blocks(&halves);
        }
    }
}
