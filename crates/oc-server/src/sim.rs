//! What a world knows beyond its blocks: what people built, what is growing,
//! what is falling, and the things kept in chests, furnaces and bags.
//!
//! Block edits are queued by `Server::set_blocks` and worked through once per
//! tick, so one change can lead to the next without recursion.

use std::collections::VecDeque;

use anyhow::{Context, Result, bail};
use glam::{DVec3, IVec3};
use oc_core::blocks::*;
use oc_core::entity::Animal;
use oc_core::world::BlockAccess;
use oc_core::{BlockId, FACE_DIRS, ItemId, ItemStack, Slot};
use oc_protocol::{ServerMsg, cell_runs, unpack_runs};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::animals::Beast;
use crate::cannon::More;
use crate::furnace::Furnace;
use crate::power::{Power, SavedPower};
use crate::rides::{Ride, SavedRide};
use crate::water::{Shores, Waters};
use crate::weather::Sky;
use crate::{SIDES, Server};

const SIM_FILE: &str = "world.bin";
/// Begins the file, with a byte for its version. Worlds of format 3 have
/// neither: they start right away with what is now version 1.
const SIM_MAGIC: &[u8] = b"OCW\0";
const SIM_VERSION: u8 = 14;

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
    /// So have these, in fallen towers of the stony world.
    pub emptied: FxHashSet<IVec3>,
    /// Lights that burn down, and the seconds each has left.
    pub fires: FxHashMap<IVec3, u32>,
    pub power: Power,
    pub beacons: FxHashSet<IVec3>,
    /// Trees on their way down, and leaves of those that are.
    pub toppling: Vec<crate::felling::Toppling>,
    pub fallen: FxHashSet<IVec3>,
    pub seasons: crate::seasons::Seasons,
}

/// Saved form, written next to `level.json`. Blocks and items follow the
/// names they were saved with, so either list can grow.
///
/// Its layout is fixed: postcard writes no names, so any change to a field
/// here, or in a type it holds, makes older files unreadable. To change one,
/// keep a copy of the old types, read them for the old version in `read`, and
/// raise `SIM_VERSION`. Something new is easier: it goes after everything
/// else, in [`Later`].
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

/// What later versions added, in the order it follows [`Saved`] in the file.
#[derive(Default, Serialize)]
struct Later {
    /// Version 2: lights that burn down.
    fires: Vec<(IVec3, u32)>,
    /// Version 3: whose bags those are, in the same order, and things to
    /// ride in.
    owners: Vec<Option<String>>,
    rides: Vec<SavedRide>,
    /// Version 4: chests in fallen towers that have been opened.
    emptied: Vec<IVec3>,
    /// Version 5: everything electric. From version 8, sources keep the watts
    /// they made.
    power: SavedPower,
    /// Version 6: what else there is to know of each ride, in the same order,
    /// and where beacons are. Version 7 has lifts among them, and from
    /// version 9 cannons are set in finer notches, and from version 10 their
    /// power is in percent, and from version 12 they may point down.
    /// Version 13 has shots that fall as fast as anybody.
    more: Vec<More>,
    beacons: Vec<IVec3>,
    /// Version 8: fuel in generators, and tools in chargers.
    holds: Vec<(IVec3, ItemStack)>,
    /// Version 11: whether each ride is locked, in the same order.
    locked: Vec<bool>,
    /// Version 14: snow that isn't as it fell: where, how many eighths, and
    /// since when.
    moved: Vec<((i32, i32), (i32, u64))>,
    /// And snow that people built with.
    placed: Vec<IVec3>,
}

#[derive(Serialize, Deserialize)]
pub(crate) struct SavedAnimal {
    pub kind: Animal,
    pub pos: DVec3,
    pub health: f32,
    /// Ticks until it's grown, can breed again, and has its fleece back.
    pub waits: [u32; 3],
}

/// Reads the next thing in the file, if the version that wrote it had one.
fn next<T: DeserializeOwned + Default>(body: &mut &[u8], had: bool) -> Result<T> {
    if !had {
        return Ok(T::default());
    }
    let (v, rest) = postcard::take_from_bytes(body)?;
    *body = rest;
    Ok(v)
}

/// Reads the file, whichever version wrote it.
fn read(bytes: &[u8]) -> Result<(Saved, Later)> {
    let (version, body) = match bytes.strip_prefix(SIM_MAGIC) {
        Some(rest) => rest.split_first().map(|(v, body)| (*v, body)).context("it's incomplete")?,
        None => (1, bytes),
    };
    if !(1..=SIM_VERSION).contains(&version) {
        bail!("it's version {version}, which this version of the game can't read");
    }
    let (saved, mut rest) = postcard::take_from_bytes(body)?;
    let mut later = Later {
        fires: next(&mut rest, version >= 2)?,
        owners: next(&mut rest, version >= 3)?,
        rides: next(&mut rest, version >= 3)?,
        emptied: next(&mut rest, version >= 4)?,
        power: next(&mut rest, version >= 5)?,
        more: next(&mut rest, version >= 6)?,
        beacons: next(&mut rest, version >= 6)?,
        holds: next(&mut rest, version >= 8)?,
        locked: next(&mut rest, version >= 11)?,
        moved: next(&mut rest, version >= 14)?,
        placed: next(&mut rest, version >= 14)?,
    };
    if version < 8 {
        later.power.in_watts();
    }
    if version < 12 {
        later.more.iter_mut().for_each(More::signed);
    }
    if version < 9 {
        later.more.iter_mut().for_each(More::finer);
    }
    if version < 10 {
        later.more.iter_mut().for_each(More::in_percent);
    }
    if version < 13 {
        later.more.iter_mut().for_each(More::by_gravity);
    }
    if !rest.is_empty() {
        bail!("it has extra data at the end");
    }
    Ok((saved, later))
}

/// Turns a stack saved under other item ids into today's.
fn renamed(map: &[Option<ItemId>], s: ItemStack) -> Option<ItemStack> {
    let item = map.get(s.item.0 as usize).copied().flatten()?;
    let count = s.count.min(item.def().max_stack);
    (count > 0).then_some(ItemStack { item, count, ..s })
}

impl Server {
    /// Fails rather than go on without it: the next save would write over
    /// everybody's chests.
    pub(crate) fn load_sim(&mut self) -> Result<()> {
        let Some(bytes) = self.storage.load_side(SIM_FILE)? else { return Ok(()) };
        let (s, later) = read(&bytes).with_context(|| format!("reading {SIM_FILE}"))?;
        let map: Vec<Option<ItemId>> = s.items.iter().map(|n| ItemId::saved(n)).collect();
        if let Some(i) = map.iter().position(Option::is_none) {
            bail!("this world has things this version of the game doesn't support ({})", s.items[i]);
        }
        let slot = |s: Slot| s.and_then(|s| renamed(&map, s));
        self.sim = Sim {
            built: unpack_runs(&s.built).collect(),
            growing: s.growing.into_iter().collect(),
            furnaces: s.furnaces.into_iter().map(|(p, f)| (p, Furnace { slots: f.slots.map(slot), ..f })).collect(),
            settled: s.settled.into_iter().collect(),
            sky: s.sky,
            looted: s.looted,
            emptied: later.emptied.into_iter().collect(),
            fires: later.fires.into_iter().collect(),
            power: Power::load(later.power, later.holds.into_iter().filter_map(|(p, s)| Some((p, renamed(&map, s)?)))).context("this world has electric parts this version of the game doesn't support")?,
            beacons: later.beacons.into_iter().collect(),
            seasons: crate::seasons::Seasons::new(later.moved),
            ..Default::default()
        };
        self.world.placed = later.placed.into_iter().collect();
        self.chests = s.chests.into_iter().map(|(p, c)| (p, c.into_iter().map(slot).collect())).collect();
        let owners = later.owners.into_iter().chain(std::iter::repeat(None));
        for ((pos, chest, items), owner) in s.bags.into_iter().zip(owners) {
            self.add_bag(pos, items.into_iter().filter_map(|s| renamed(&map, s)).collect(), chest, owner);
        }
        let locked = later.locked.into_iter().chain(std::iter::repeat(false));
        let more = later.more.into_iter().chain(std::iter::repeat(More::Nothing));
        for ((r, more), locked) in later.rides.into_iter().zip(more).zip(locked) {
            let what = r.kind.clone();
            let Some(mut ride) = Ride::load(SavedRide { hold: r.hold.into_iter().map(slot).collect(), ..r }, more) else {
                bail!("this world has things this version of the game doesn't support ({what})");
            };
            ride.locked = locked;
            self.add_ride(ride);
        }
        for a in s.animals {
            let id = self.items.new_id();
            self.animals.insert(id, Beast::load(a));
        }
        Ok(())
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
        let later = Later {
            fires: sim.fires.iter().map(|(p, s)| (*p, *s)).collect(),
            owners: self.bags.values().map(|b| b.owner.clone()).collect(),
            rides: self.rides.values().map(Ride::save).collect(),
            emptied: sim.emptied.iter().copied().collect(),
            power: sim.power.save(),
            more: self.rides.values().map(|r| r.more.clone()).collect(),
            beacons: sim.beacons.iter().copied().collect(),
            holds: sim.power.holds(),
            locked: self.rides.values().map(|r| r.locked).collect(),
            moved: sim.seasons.moved.iter().map(|(p, n)| (*p, *n)).collect(),
            placed: self.world.placed.iter().copied().collect(),
        };
        let head = [SIM_MAGIC, &[SIM_VERSION]].concat();
        // A struct is its fields one after another, so this can be read back
        // one at a time.
        match postcard::to_extend(&saved, head).and_then(|b| postcard::to_extend(&later, b)) {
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
            self.note_wood(&edits);
            self.note_snow(&edits);
            self.note_air(&edits);
            self.note_power(&edits);
        }
        self.tick_weather();
        self.tick_seasons();
        self.tick_water();
        self.tick_ground();
        self.tick_support();
        self.tick_felling();
        self.tick_growth();
        self.tick_furnaces();
        self.tick_fires();
        self.tick_power();
    }

    /// Keeps the records of what's built, and queues what an edit disturbs.
    fn note_edits(&mut self, edits: &[Edit]) {
        let mut halves = Vec::new();
        for e in edits {
            if e.old == BEACON || e.new == BEACON {
                self.note_beacon(e.pos, self.world.block(e.pos).unwrap_or(e.new));
            }
            // Half a door is no door.
            if let Some((off, _)) = e.old.other_half()
                && !e.new.is_door()
                && self.world.block(e.pos + off).is_some_and(|b| b.is_half_of(e.old))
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
            // Snow coming and going moves nothing but other snow.
            let snow = |b: BlockId| b.is_air() || oc_core::season::snow_in(b).is_some();
            let (only, world) = (snow(e.old) && snow(e.new), &self.world);
            let may = |p: IVec3| !only || world.block(p).is_some_and(|b| b.family() == SNOW);
            if e.old.def().solid || e.new.def().solid {
                for dy in (-1..=1).filter(|dy| may(e.pos + IVec3::Y * *dy)) {
                    sim.loose.push_back((e.pos + IVec3::Y * dy, None));
                }
                if !e.new.is_full() {
                    for d in SIDES {
                        for dy in (0..=5).filter(|dy| may(e.pos + d + IVec3::Y * *dy)) {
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
