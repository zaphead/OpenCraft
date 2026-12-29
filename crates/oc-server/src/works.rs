//! What holds buildings up, and what brings them down.
//!
//! Untouched ground is solid. Blocks people place must reach it: straight up
//! costs nothing, each step sideways uses some of the material's reach, and
//! a sideways step taken from the top of another block (an arch) uses less.
//! Blocks that can't reach creak, then fall.

use std::cmp::Reverse;
use std::collections::BinaryHeap;

use glam::{DVec3, IVec3};
use oc_core::structure::{Kind, Structure};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ChunkPos, FACE_DIRS, ItemStack, blocks, item, physics};
use oc_protocol::{Fall, ServerMsg};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::sim::Airborne;
use crate::{Server, TICK_RATE};

/// Cost of the longest reach, divisible by every material's.
const FULL: u32 = 27_720;
/// Largest building checked in one go.
const MAX_WORK: usize = 6_000;
/// Time between the creak and the fall.
const CREAK_TICKS: u64 = TICK_RATE as u64 * 3 / 2;
const SIDES: [IVec3; 4] = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z];

/// Whether a placed block has to be held up. Loose ground just falls.
pub(crate) fn needs_support(b: BlockId) -> bool {
    (b.def().solid || b.is_machine() || b == blocks::ROPE) && b.material().loose.is_none() && b.def().hardness >= 0.0
}

/// Finds which of the connected `cells` can't stand. `ground` says whether
/// a cell outside them holds things up.
fn unsupported(cells: &FxHashMap<IVec3, BlockId>, ground: impl Fn(IVec3) -> bool) -> Vec<IVec3> {
    let side = |b: BlockId| FULL / b.material().reach.max(1) as u32;
    let hang = |b: BlockId| if b == blocks::ROPE { FULL / 100 } else { side(b) / 2 };
    let mut cost: FxHashMap<IVec3, u32> = FxHashMap::default();
    let mut heap = BinaryHeap::new();
    let offer = |heap: &mut BinaryHeap<_>, cost: &mut FxHashMap<IVec3, u32>, p: IVec3, c: u32| {
        if c <= FULL && cost.get(&p).is_none_or(|old| c < *old) {
            cost.insert(p, c);
            heap.push(Reverse((c, p.to_array())));
        }
    };
    for (&p, &b) in cells {
        let start = if ground(p - IVec3::Y) {
            Some(0)
        } else if SIDES.iter().any(|d| ground(p + *d)) {
            Some(side(b))
        } else if ground(p + IVec3::Y) {
            Some(hang(b))
        } else {
            None
        };
        if let Some(c) = start {
            offer(&mut heap, &mut cost, p, c);
        }
    }
    while let Some(Reverse((c, p))) = heap.pop() {
        let p = IVec3::from_array(p);
        if cost[&p] < c {
            continue;
        }
        let from = cells[&p];
        // Small parts carry only other small parts.
        let carries = |b: BlockId| from.def().solid || !b.def().solid;
        if let Some(&b) = cells.get(&(p + IVec3::Y))
            && carries(b)
        {
            offer(&mut heap, &mut cost, p + IVec3::Y, c);
        }
        let below = p - IVec3::Y;
        let stands = ground(below) || cells.get(&below).is_some_and(|b| b.def().solid);
        for d in SIDES {
            if let Some(&b) = cells.get(&(p + d))
                && carries(b)
            {
                let step = if stands { FULL / b.material().arch.max(1) as u32 } else { side(b) };
                offer(&mut heap, &mut cost, p + d, c + step);
            }
        }
        if let Some(&b) = cells.get(&below)
            && (carries(b) || b == blocks::ROPE)
        {
            offer(&mut heap, &mut cost, below, c + hang(b));
        }
    }
    let mut bad: Vec<IVec3> = cells.keys().filter(|p| !cost.contains_key(p)).copied().collect();
    // Stacked too high, the bottom gets crushed.
    let mut tops: Vec<IVec3> = cells.keys().copied().collect();
    tops.sort_unstable_by_key(|p| (p.x, p.z, -p.y));
    let mut load: Option<(IVec3, f32)> = None;
    for p in tops {
        let m = cells[&p].material();
        let above = match load {
            Some((q, w)) if q == p + IVec3::Y => w,
            _ => 0.0,
        };
        if above > m.strength && cost.contains_key(&p) {
            bad.push(p);
        }
        load = Some((p, above + m.weight));
    }
    bad
}

impl Server {
    /// The placed blocks connected to `start`.
    fn building(&self, start: IVec3) -> FxHashMap<IVec3, BlockId> {
        let built = &self.sim.as_ref().unwrap().built;
        let mut cells = FxHashMap::default();
        let mut queue = vec![start];
        while let Some(p) = queue.pop() {
            if cells.len() >= MAX_WORK || cells.contains_key(&p) || !built.contains(&p) {
                continue;
            }
            let Some(b) = self.world.block(p) else { continue };
            cells.insert(p, b);
            queue.extend(FACE_DIRS.iter().map(|d| p + *d));
        }
        cells
    }

    fn check(&self, cells: &FxHashMap<IVec3, BlockId>) -> Vec<IVec3> {
        let built = &self.sim.as_ref().unwrap().built;
        let whole = cells.len() < MAX_WORK;
        unsupported(cells, |p| {
            // Past the edge of what's loaded, or of a huge building, trust it.
            match self.world.block(p) {
                None => true,
                Some(b) => b.def().solid && (!built.contains(&p) || !whole && !cells.contains_key(&p)),
            }
        })
    }

    pub(crate) fn tick_support(&mut self) {
        let sim = self.sim.as_mut().unwrap();
        let seeds = std::mem::take(&mut sim.support);
        let mut done: FxHashSet<IVec3> = FxHashSet::default();
        let mut creaking = Vec::new();
        for s in seeds {
            if done.contains(&s) || !self.sim.as_ref().unwrap().built.contains(&s) {
                continue;
            }
            let cells = self.building(s);
            let bad: FxHashSet<IVec3> = self.check(&cells).into_iter().collect();
            done.extend(cells.keys().copied());
            let afloat = !bad.is_empty() && self.launch(&cells, &bad);
            if afloat {
                continue;
            }
            let sim = self.sim.as_mut().unwrap();
            for p in cells.keys() {
                if bad.contains(p) {
                    if let std::collections::hash_map::Entry::Vacant(e) = sim.failing.entry(*p) {
                        e.insert(self.tick + CREAK_TICKS);
                        creaking.push(*p);
                    }
                } else {
                    sim.failing.remove(p);
                }
            }
        }
        if !creaking.is_empty() {
            creaking.truncate(128);
            self.broadcast(ServerMsg::Creak(creaking));
        }
        let tick = self.tick;
        let sim = self.sim.as_mut().unwrap();
        let due: Vec<IVec3> = sim.failing.iter().filter(|(_, t)| **t <= tick).map(|(p, _)| *p).collect();
        for p in &due {
            sim.failing.remove(p);
        }
        // Things may have been propped up, or the water may have dropped.
        let mut falling = Vec::new();
        let mut checked: FxHashSet<IVec3> = FxHashSet::default();
        for p in due {
            if self.overpressed(p) {
                falling.push(p);
                continue;
            }
            if !checked.insert(p) || !self.sim.as_ref().unwrap().built.contains(&p) {
                continue;
            }
            let cells = self.building(p);
            let bad = self.check(&cells);
            checked.extend(cells.keys().copied());
            falling.extend(bad);
        }
        if !falling.is_empty() {
            self.collapse(&falling);
        }
    }

    /// If the part of a building that lost its hold lies in the water and
    /// floats, it becomes a raft.
    fn launch(&mut self, cells: &FxHashMap<IVec3, BlockId>, bad: &FxHashSet<IVec3>) -> bool {
        let wet = bad.iter().any(|p| {
            let s = self.world.sea.surface(*p);
            s.is_finite() && s >= p.y as f64 - 0.5 && FACE_DIRS.iter().any(|d| self.is_open(*p + *d))
        });
        if !wet || bad.len() > oc_core::structure::MAX_BLOCKS {
            return false;
        }
        let origin = bad.iter().fold(IVec3::MAX, |a, b| a.min(*b));
        let mut raft = Structure::new(Kind::Raft, origin.as_dvec3());
        for p in bad {
            raft.blocks.insert(*p - origin, cells[p]);
        }
        if raft.draft().is_none() || raft.blocks.values().any(|b| *b == blocks::CHEST || b.is_machine()) {
            return false;
        }
        let gone: Vec<(IVec3, BlockId)> = bad.iter().map(|p| (*p, blocks::AIR)).collect();
        self.set_blocks(&gone);
        self.add_structure(raft);
        true
    }

    /// Brings blocks down: they fall and break into their items, and chests
    /// float away whole.
    pub(crate) fn collapse(&mut self, cells: &[IVec3]) {
        let mut all: Vec<(IVec3, BlockId)> = Vec::new();
        for p in cells {
            if let Some(b) = self.world.block(*p)
                && !b.is_air()
                && self.sim.as_ref().unwrap().built.contains(p)
            {
                all.push((*p, b));
            }
        }
        let gone: Vec<(IVec3, BlockId)> = all.iter().map(|(p, _)| (*p, blocks::AIR)).collect();
        self.set_blocks(&gone);
        // The lowest land first, and each on top of the one before.
        all.sort_unstable_by_key(|(p, _)| p.y);
        let mut falls = Vec::new();
        for (p, b) in all {
            if b == blocks::CHEST {
                self.break_effect(p, b);
                let items = self.chests.remove(&p).unwrap_or_default().into_iter().flatten().collect();
                self.add_bag(p.as_dvec3() + DVec3::new(0.5, 0.1, 0.5), items, true);
            } else {
                let to = self.landing(p).unwrap_or(p);
                falls.push(self.let_fall(p, to, b, true));
            }
            self.pop_unsupported(p, true);
        }
        self.broadcast(ServerMsg::Falling(falls));
    }

    /// Whether something can fall through a cell; `None` past what's loaded.
    fn clear(&self, q: IVec3) -> Option<bool> {
        let free = !self.world.block(q)?.def().solid;
        Some(free && !self.sim.as_ref().unwrap().airborne.contains_key(&q))
    }

    /// Where a block let go at `q` comes to rest.
    fn landing(&self, mut q: IVec3) -> Option<IVec3> {
        for _ in 0..200 {
            if !self.clear(q - IVec3::Y)? {
                return Some(q);
            }
            q -= IVec3::Y;
        }
        None
    }

    fn let_fall(&mut self, from: IVec3, to: IVec3, block: BlockId, shatters: bool) -> Fall {
        let h = (from.y - to.y).max(0) as f64;
        let aside = if (from.x, from.z) == (to.x, to.z) { 0.0 } else { 0.15 };
        // Water slows it down to a steady sinking.
        let deep = (self.world.sea.surface(to).min(from.y as f64) - to.y as f64).clamp(0.0, h);
        let secs = aside + (2.0 * (h - deep) / 22.0).sqrt() + deep / 7.0;
        let ticks = ((secs * TICK_RATE as f64).round() as u16).max(2);
        let lands = self.tick + ticks as u64;
        self.sim.as_mut().unwrap().airborne.insert(to, Airborne { block, lands, shatters });
        Fall { from, to, block, ticks }
    }

    /// Blocks reach the ground.
    fn tick_airborne(&mut self) {
        let tick = self.tick;
        let sim = self.sim.as_ref().unwrap();
        let mut due: Vec<(IVec3, Airborne)> = sim.airborne.iter().filter(|(_, a)| a.lands <= tick).map(|(p, a)| (*p, *a)).collect();
        due.sort_unstable_by_key(|(p, _)| (p.y, p.x, p.z));
        self.land(due);
    }

    /// Everything in the air comes down at once, before a save.
    pub(crate) fn land_all(&mut self) {
        let Some(sim) = &self.sim else { return };
        let mut all: Vec<(IVec3, Airborne)> = sim.airborne.iter().map(|(p, a)| (*p, *a)).collect();
        all.sort_unstable_by_key(|(p, _)| (p.y, p.x, p.z));
        self.land(all);
    }

    fn land(&mut self, list: Vec<(IVec3, Airborne)>) {
        for (p, a) in list {
            self.sim.as_mut().unwrap().airborne.remove(&p);
            // Somebody may have built there, or dug the ground away.
            let mut at = p;
            while self.clear(at) == Some(false) && at.y < p.y + 64 {
                at += IVec3::Y;
            }
            if at == p {
                at = self.landing(p).unwrap_or(p);
            }
            let item = item::drop_for(a.block, None).or_else(|| oc_core::ItemId::for_block(a.block.family()));
            let struck = (0..self.clients.len())
                .find(|&ci| !self.clients[ci].state.is_spectator() && physics::block_intersects_player(&self.clients[ci].state, at));
            if let Some(ci) = struck {
                self.hurt(ci, if a.shatters { 4.0 } else { 2.0 }, if a.shatters { "was crushed" } else { "was buried by a slide" });
            }
            self.break_effect(at, a.block);
            if a.shatters || struck.is_some() {
                if let Some(i) = item {
                    self.drop_block_item(at, ItemStack::new(i, 1));
                }
                continue;
            }
            if let Some(old) = self.world.block(at)
                && let Some(i) = item::drop_for(old, None)
            {
                self.drop_block_item(at + IVec3::Y, ItemStack::new(i, 1));
            }
            self.set_blocks(&[(at, a.block)]);
        }
    }

    pub(crate) fn break_effect(&mut self, pos: IVec3, block: BlockId) {
        let chunk = ChunkPos::from_block(pos);
        for c in self.clients.iter_mut().filter(|c| c.sent.contains(&chunk)) {
            c.send(ServerMsg::BlockBroken { pos, block });
        }
    }

    /// Where loose ground at `p` would go, if it can't stay.
    fn slides_to(&self, p: IVec3) -> Option<IVec3> {
        let b = self.world.block(p)?;
        let face = b.material().loose? as i32;
        let clear = |q: IVec3| self.clear(q);
        let land = |q: IVec3| self.landing(q);
        if clear(p - IVec3::Y)? {
            return land(p);
        }
        if !clear(p + IVec3::Y)? {
            return None; // Held down by what's on it.
        }
        let wet = SIDES.iter().any(|d| {
            let q = p + *d;
            self.world.water_top(q) > q.y as f64
        });
        let face = if wet { (face - 1).max(1) } else { face };
        for d in SIDES {
            let q = p + d;
            let mut h = 0;
            while h <= face && clear(q - IVec3::Y * h)? {
                h += 1;
            }
            if h > face {
                return land(q);
            }
        }
        None
    }

    /// Lets undermined and overly steep ground slide.
    pub(crate) fn tick_ground(&mut self) {
        self.tick_flow();
        self.tick_airborne();
        let mut seen: FxHashSet<IVec3> = FxHashSet::default();
        let mut falls = Vec::new();
        for _ in 0..600 {
            let Some(p) = self.sim.as_mut().unwrap().loose.pop_front() else { break };
            if !seen.insert(p) {
                continue;
            }
            let Some(to) = self.slides_to(p) else { continue };
            let b = self.world.block(p).unwrap();
            let b = if b == blocks::GRASS { blocks::DIRT } else { b };
            self.set_blocks(&[(p, blocks::AIR)]);
            falls.push(self.let_fall(p, to, b, false));
            self.pop_unsupported(p, true);
        }
        if !falls.is_empty() {
            self.broadcast(ServerMsg::Falling(falls));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;

    fn build(list: impl IntoIterator<Item = (i32, i32, i32, BlockId)>) -> FxHashMap<IVec3, BlockId> {
        list.into_iter().map(|(x, y, z, b)| (IVec3::new(x, y, z), b)).collect()
    }

    /// Ground below y = 0, and a cliff at x < 0.
    fn cliff(p: IVec3) -> bool {
        p.y < 0 || p.x < 0
    }

    fn reach(b: BlockId) -> i32 {
        (1..20).take_while(|n| unsupported(&build((0..*n).map(|x| (x, 5, 0, b))), cliff).is_empty()).count() as i32
    }

    #[test]
    fn beams_reach_as_far_as_their_material() {
        assert_eq!((reach(PLANKS), reach(HARDWOOD_PLANKS), reach(STONE)), (4, 8, 2));
        // Held at both ends, a bridge spans twice that.
        let bridge = |n: i32| build((0..n).map(|x| (x, 5, 0, STONE)));
        let gap = |n: i32| unsupported(&bridge(n), move |p| p.x < 0 || p.x >= n).is_empty();
        assert!(gap(4) && !gap(5));
    }

    #[test]
    fn arches_carry_stone_much_further() {
        // Two flights of steps leaning on each other over a wide gap.
        let arch = |half: i32| {
            let mut c = Vec::new();
            for i in 0..half {
                c.push((i, i, 0, STONE));
                c.push((i, i + 1, 0, STONE));
                c.push((2 * half - 1 - i, i, 0, STONE));
                c.push((2 * half - 1 - i, i + 1, 0, STONE));
            }
            unsupported(&build(c), move |p| p.y < 0 && (p.x == 0 || p.x == 2 * half - 1)).is_empty()
        };
        assert!(arch(5) && arch(9));
        assert!(!arch(14));
    }

    #[test]
    fn stacks_crush_their_foot() {
        let tower = |n: i32| unsupported(&build((0..n).map(|y| (0, y, 0, STONE))), cliff);
        assert!(tower(60).is_empty());
        assert_eq!(tower(64).iter().map(|p| p.y).max(), Some(2));
    }

    #[test]
    fn floating_blocks_and_undercut_walls_fail() {
        assert_eq!(unsupported(&build([(9, 5, 9, PLANKS)]), |p| p.y < 0).len(), 1);
        // A wire can hang off a wall but can't hold one up.
        let c = build([(0, 5, 0, WIRE), (1, 5, 0, STONE)]);
        assert_eq!(unsupported(&c, |p| p.x < 0), vec![IVec3::new(1, 5, 0)]);
    }
}
