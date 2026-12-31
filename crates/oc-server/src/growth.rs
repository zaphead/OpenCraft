//! Things that grow: crops, saplings and grass. And leaves, which wither
//! once their tree is gone.

use std::collections::VecDeque;

use glam::IVec3;
use oc_core::blocks::*;
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ColumnPos, FACE_DIRS, item};
use oc_worldgen::boughs;
use oc_worldgen::trees::Tree;
use rustc_hash::FxHashSet;

use crate::sim::Edit;
use crate::{SIDES, Server, TICK_RATE};

const SECOND: u64 = TICK_RATE as u64;
/// Between one stage of a crop and the next, on damp soil and on dry.
const CROP: u64 = 110 * SECOND;
const DRY_CROP: u64 = 275 * SECOND;
/// How often a crop that's ready for its next stage looks for light.
const IN_THE_DARK: u64 = 10 * SECOND;
const SAPLING_GROWS: u64 = 300 * SECOND;
const GRASS_SPREADS: u64 = 70 * SECOND;
/// Tilled soil with nothing in it goes back to dirt.
const SOIL_KEEPS: u64 = 400 * SECOND;
/// Resin gathers again in a trunk that's been tapped.
const RESIN_GATHERS: u64 = 600 * SECOND;
/// How far water soaks sideways into tilled soil.
const SOAKS: i32 = 4;
/// How long leaves without a tree last, and those of a felled one.
const LEAVES_LAST: (u64, u64) = (6 * SECOND, 60 * SECOND);
const FALLEN_LAST: (u64, u64) = (40 * SECOND, 200 * SECOND);
/// Steps from leaf to leaf within which there has to be wood.
const LEAF_REACH: u8 = 7;

impl Server {
    /// A span of time give or take a third.
    fn about(&mut self, ticks: u64) -> u64 {
        (ticks as f64 * (0.67 + self.items.random() * 0.66)) as u64
    }

    fn within(&mut self, (least, most): (u64, u64)) -> u64 {
        least + (self.items.random() * (most - least) as f64) as u64
    }

    fn grows_in(&mut self, p: IVec3, ticks: u64) {
        let due = self.meta.time_ticks + self.about(ticks);
        self.sim.growing.insert(p, due);
    }

    /// Starts and stops what an edit has to do with.
    pub(crate) fn note_growth(&mut self, e: &Edit) {
        let below = e.pos - IVec3::Y;
        if self.world.block(below).is_some_and(|b| b == DIRT || b.is_turf()) {
            self.grows_in(below, GRASS_SPREADS);
        }
        match e.new {
            b if b.crop_stage().is_some_and(|s| s < 3) => {
                if e.old.family() != b.family() {
                    let wait = self.crop_time(below);
                    self.grows_in(e.pos, wait);
                }
            }
            b if b.is_sapling() => self.grows_in(e.pos, SAPLING_GROWS),
            b if b.is_foliage() && self.sim.fallen.contains(&e.pos) => {
                let wait = self.within(FALLEN_LAST);
                self.sim.growing.insert(e.pos, self.meta.time_ticks + wait);
            }
            DIRT => self.grows_in(e.pos, GRASS_SPREADS),
            RESIN_LOG_DRY => self.grows_in(e.pos, RESIN_GATHERS),
            // Soil is looked at often, to see whether it's damp.
            b if b.is_tilled() => {
                if !e.old.is_tilled() {
                    self.sim.growing.insert(e.pos, self.meta.time_ticks + 10);
                }
            }
            _ => {
                self.sim.growing.remove(&e.pos);
            }
        }
        if !e.new.is_foliage() && !self.sim.fallen.is_empty() {
            self.sim.fallen.remove(&e.pos);
        }
        let wood = |b: BlockId| b.is_trunk() || b.grows_from().is_some();
        if wood(e.old) && !wood(e.new) {
            let r = if e.old.is_log() { LEAF_REACH as i32 } else { 4 };
            for y in -r..=r {
                for z in -r..=r {
                    for x in -r..=r {
                        let p = e.pos + IVec3::new(x, y, z);
                        if self.withers(p) {
                            let wait = self.within(LEAVES_LAST);
                            self.sim.growing.entry(p).or_insert(self.meta.time_ticks + wait);
                        }
                    }
                }
            }
        }
    }

    /// Leaves that nobody put there.
    fn withers(&self, p: IVec3) -> bool {
        self.world.block(p).is_some_and(|b| b.is_foliage()) && !self.sim.built.contains(&p)
    }

    /// Whether leaves at `p` still hang on a tree. What isn't loaded might
    /// hold one.
    fn on_a_tree(&self, p: IVec3) -> bool {
        let mut seen: FxHashSet<IVec3> = FxHashSet::from_iter([p]);
        let mut queue = VecDeque::from([(p, 0)]);
        while let Some((q, n)) = queue.pop_front() {
            for d in FACE_DIRS {
                match self.world.block(q + d) {
                    None => return true,
                    Some(b) if b.is_trunk() || b.grows_from().is_some() => return true,
                    Some(b) if b.is_foliage() && n + 1 < LEAF_REACH && seen.insert(q + d) => queue.push_back((q + d, n + 1)),
                    _ => {}
                }
            }
        }
        false
    }

    /// Whether nothing is over a cell but sky.
    pub(crate) fn under_sky(&self, p: IVec3) -> bool {
        let col = ColumnPos::from_block(p.x, p.y, p.z);
        let i = oc_core::column_index(p.x & 31, p.z & 31);
        self.world.columns.get(&col).and_then(|c| c.ready()).is_some_and(|c| c.heights.top[i] <= p.y)
    }

    fn damp(&self, p: IVec3) -> bool {
        if self.sim.sky.now.rain > 0.2 && self.under_sky(p) {
            return true;
        }
        (0..=1).any(|y| {
            (-SOAKS..=SOAKS).any(|z| (-SOAKS..=SOAKS).any(|x| self.world.block(p + IVec3::new(x, y, z)).is_some_and(|b| b.thawed().is_water())))
        })
    }

    fn crop_time(&self, soil: IVec3) -> u64 {
        if self.world.block(soil) == Some(WET_SOIL) || self.damp(soil) { CROP } else { DRY_CROP }
    }

    pub(crate) fn tick_growth(&mut self) {
        if !self.tick.is_multiple_of(5) {
            return;
        }
        let now = self.meta.time_ticks;
        let due: Vec<IVec3> = self.sim.growing.iter().filter(|(_, t)| **t <= now).map(|(p, _)| *p).take(400).collect();
        for p in due {
            // Out of sight, things wait; they catch up when somebody comes.
            let Some(b) = self.world.block(p) else {
                self.sim.growing.insert(p, now + 10 * SECOND);
                continue;
            };
            self.sim.growing.remove(&p);
            match b {
                _ if (b.crop_stage().is_some_and(|s| s < 3) || b.is_sapling()) && self.too_cold(p) => {
                    self.sim.growing.insert(p, now + IN_THE_DARK);
                }
                _ if b.crop_stage().is_some_and(|s| s < 3) && !self.lit_for_crops(p) => {
                    self.sim.growing.insert(p, now + IN_THE_DARK);
                }
                _ if b.crop_stage().is_some_and(|s| s < 3) => {
                    self.set_blocks(&[(p, b.with_variant(b.def().variant + 1))]);
                    let wait = self.crop_time(p - IVec3::Y);
                    self.grows_in(p, wait);
                }
                _ if b.is_sapling() => self.grow_tree(p, b),
                _ if b.is_tilled() => self.tend_soil(p, b),
                RESIN_LOG_DRY => {
                    self.set_blocks(&[(p, RESIN_LOG)]);
                }
                DIRT => {
                    let open = |s: &Self, q: IVec3| s.world.block(q + IVec3::Y).is_some_and(|a| (!a.is_opaque() || a.family() == SNOW) && !a.is_water());
                    let near = (-1..=1).find_map(|y| SIDES.iter().find_map(|d| self.world.block(p + *d + IVec3::Y * y).filter(|b| b.is_turf())));
                    if let Some(turf) = near.filter(|_| open(self, p)) {
                        self.set_blocks(&[(p, turf)]);
                        // And on from here.
                        for d in SIDES {
                            for y in -1..=1 {
                                let q = p + d + IVec3::Y * y;
                                if self.world.block(q) == Some(DIRT) && open(self, q) {
                                    self.grows_in(q, GRASS_SPREADS);
                                }
                            }
                        }
                    }
                }
                _ if b.is_turf() => {
                    if self.world.block(p + IVec3::Y).is_some_and(|a| a.is_opaque() && a.family() != SNOW) {
                        self.set_blocks(&[(p, DIRT)]);
                    }
                }
                _ if self.withers(p) && (self.sim.fallen.contains(&p) || !self.on_a_tree(p)) => {
                    self.set_blocks(&[(p, AIR)]);
                    self.drop_from(p, b, None);
                }
                _ => {}
            }
        }
    }

    fn tend_soil(&mut self, p: IVec3, b: BlockId) {
        let above = self.world.block(p + IVec3::Y).unwrap_or(AIR);
        if above.is_opaque() && above.family() != SNOW {
            self.set_blocks(&[(p, DIRT)]);
            return;
        }
        let want = if self.damp(p) { WET_SOIL } else { TILLED_SOIL };
        if want == TILLED_SOIL && above.crop_stage().is_none() && self.items.random() < (5 * SECOND) as f64 / SOIL_KEEPS as f64 {
            self.set_blocks(&[(p, DIRT)]);
            return;
        }
        if want != b {
            self.set_blocks(&[(p, want)]);
        }
        self.sim.growing.insert(p, self.meta.time_ticks + 5 * SECOND);
    }

    /// Puts a tree where a sapling stands, or waits for room and light.
    fn grow_tree(&mut self, p: IVec3, sapling: BlockId) {
        let shape = (self.items.random() * u32::MAX as f64) as u64;
        let root = p - IVec3::Y;
        let Some(tree) = Tree::from_sapling(sapling, root, shape) else { return };
        let clear = (1..=tree.height + 1).all(|y| {
            self.world.block(p + IVec3::Y * y).is_some_and(|b| b.is_air() || b.is_leaves() || b.def().replaceable)
        });
        let people = self.clients.iter().any(|c| {
            let d = c.state.pos - p.as_dvec3();
            d.x.abs() < 1.8 && d.z.abs() < 1.8 && (-2.0..boughs::HIGH as f64).contains(&d.y)
        });
        if !clear || people {
            self.grows_in(p, SAPLING_GROWS / 4);
            return;
        }
        let mut cells = Vec::new();
        boughs::raise(&tree, |off, b, wood| {
            let q = root + off;
            let Some(old) = self.world.block(q) else { return };
            let fits = old.is_air() || q == p || wood && (old.is_leaves() || old.def().replaceable && !old.is_water());
            if fits && !self.sim.built.contains(&q) {
                cells.push((q, b));
            }
        });
        self.set_blocks(&cells);
        if self.world.block(root).is_some_and(|b| b.is_turf()) {
            self.set_blocks(&[(root, DIRT)]);
        }
    }

    /// Takes the resin out of a trunk at `p`, on the side somebody is at.
    pub(crate) fn tap_resin(&mut self, ci: usize, p: IVec3, b: BlockId) {
        let Some(tapped) = b.tapped() else { return };
        self.set_blocks(&[(p, tapped)]);
        let to = self.clients[ci].state.eye() - (p.as_dvec3() + 0.5);
        let side = SIDES.into_iter().max_by(|a, b| a.as_dvec3().dot(to).total_cmp(&b.as_dvec3().dot(to))).expect("four sides");
        let list = item::drops(b, None, || self.items.random() as f32);
        for s in list.into_iter().filter(|s| s.item.def().name == "resin") {
            self.drop_block_item(p + side, s);
        }
    }

    /// Drops whatever a block yields.
    pub(crate) fn drop_from(&mut self, p: IVec3, b: BlockId, tool: Option<oc_core::item::ToolSpec>) {
        // One door, not one for each half.
        if b.is_door_top() {
            return;
        }
        let list = item::drops(b, tool, || self.items.random() as f32);
        for s in list {
            self.drop_block_item(p, s);
        }
    }
}
