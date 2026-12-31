//! Felled trees. Cut through the trunk and everything above goes over in one
//! piece, away from whoever cut it. The trunk ends up lying there, whatever
//! was weak in its way is smashed, branches break up into sticks, and the
//! leaves take their time to rot away.

use std::f64::consts::{FRAC_PI_2, PI};

use glam::{DVec3, IVec3};
use oc_core::block::{BRANCH_WAYS, branch_dir};
use oc_core::blocks::*;
use oc_core::world::BlockAccess;
use oc_core::{BlockId, FACE_DIRS, ItemId, ItemStack, felling};
use oc_protocol::{ServerMsg, Topple};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::sim::Edit;
use crate::{SIDES, Server, TICK_RATE};

/// More wood than this isn't one tree.
const MOST_LOGS: usize = 220;
const MOST_LEAVES: usize = 1600;
/// How far leaves are from the wood they hang on.
const HANG: u8 = 6;
/// Further than this a tree drops out of the world.
const DEEPEST: i32 = 90;
/// Over by this much, with nothing in the way, it slips off its stump.
const SLIPS: f64 = 115.0 * PI / 180.0;
/// Leaves that make it to the ground.
const KEPT_LEAVES: f64 = 0.7;

/// A tree on its way down.
pub(crate) struct Toppling {
    /// Where it hinges, and which side it goes to.
    hinge: DVec3,
    side: u8,
    /// How far above its stump it was.
    gap: f64,
    end: f64,
    drop: f64,
    lost: bool,
    began: u64,
    swing: f64,
    long: f64,
    logs: Vec<(IVec3, BlockId)>,
    branches: Vec<IVec3>,
    leaves: Vec<(IVec3, BlockId)>,
    /// Who and what it has hit already.
    hit: Vec<u64>,
}

impl Toppling {
    fn way(&self) -> DVec3 {
        SIDES[self.side as usize].as_dvec3()
    }

    /// How it is so many seconds after it was cut.
    fn pose(&self, secs: f64) -> Pose {
        let drop = felling::dropped((secs - self.swing).max(0.0)).min(self.drop);
        Pose { angle: felling::angle(secs / self.swing, self.end), sunk: felling::sunk(secs, self.gap), drop }
    }

    /// Leaning over by this much, and down by that.
    fn posed(&self, angle: f64, drop: f64) -> Pose {
        Pose { angle, sunk: self.gap, drop }
    }

    fn at(&self, p: IVec3, pose: Pose) -> DVec3 {
        let from = p.as_dvec3() + 0.5 - DVec3::Y * pose.sunk - self.hinge;
        self.hinge + felling::leant(from, self.way(), pose.angle) - DVec3::Y * pose.drop
    }

    fn secs(&self) -> f64 {
        self.swing + felling::drop_secs(self.drop)
    }
}

/// How far over a tree is, how far it has come down onto its stump, and how
/// far off it.
#[derive(Clone, Copy)]
struct Pose {
    angle: f64,
    sunk: f64,
    drop: f64,
}

/// Gives way when a tree comes down on it.
fn weak(b: BlockId) -> bool {
    let d = b.def();
    if b.is_air() || b.is_water() || b.is_cloud() || b.is_chest() || b.material().loose.is_some() || d.hardness < 0.0 {
        return false;
    }
    b.is_leaves() || b.grows_from().is_some() || d.hardness <= 0.4 || !b.is_full() && d.hardness <= 1.3 && !b.is_furnace()
}

impl Server {
    fn wild(&self, p: IVec3, what: impl Fn(BlockId) -> bool) -> Option<BlockId> {
        self.world.block(p).filter(|b| what(*b) && !self.sim.built.contains(&p))
    }

    /// What losing a bit of trunk, or the ground under one, does to a tree.
    pub(crate) fn note_wood(&mut self, edits: &[Edit]) {
        for e in edits {
            let was_wood = e.old.is_log() || e.old.grows_from().is_some();
            let is_wood = e.new.is_log() || e.new.grows_from().is_some();
            if e.old.is_trunk() && !e.new.is_trunk() {
                for d in [IVec3::Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
                    self.topple(e.pos, e.pos + d);
                }
            } else if e.old.is_full() && !e.new.is_full() && !is_wood {
                self.topple(e.pos, e.pos + IVec3::Y);
            }
            if was_wood && !is_wood {
                self.drop_branches(e.pos);
            }
        }
    }

    /// Branches that grew from what was at `p` break up.
    fn drop_branches(&mut self, p: IVec3) {
        for d in (0..BRANCH_WAYS).map(branch_dir) {
            let n = p + d;
            let Some(b) = self.world.block(n).filter(|b| b.grows_from() == Some(-d)) else { continue };
            if self.set_blocks(&[(n, AIR)]) == 1 {
                self.break_effect(n, b);
                self.drop_from(n, b, None);
                self.drop_branches(n);
            }
        }
    }

    /// Whether anything still holds up this trunk; its blocks if nothing does.
    fn severed(&self, start: IVec3) -> Option<Vec<IVec3>> {
        self.wild(start, BlockId::is_trunk)?;
        let mut trunk = vec![start];
        let mut seen: FxHashSet<IVec3> = FxHashSet::from_iter([start]);
        let mut i = 0;
        while let Some(p) = trunk.get(i).copied() {
            i += 1;
            // On the ground still, or on something somebody built.
            let below = self.world.block(p - IVec3::Y)?;
            let tree = below.is_foliage() || below.grows_from().is_some() || below.is_log() && !self.sim.built.contains(&(p - IVec3::Y));
            if below.def().solid && !tree || trunk.len() > MOST_LOGS {
                return None;
            }
            // What it only touches at an edge lower down isn't holding it.
            for d in (0..BRANCH_WAYS).map(branch_dir).filter(|d| d.y >= 0 || *d == IVec3::NEG_Y) {
                if self.wild(p + d, BlockId::is_trunk).is_some() && seen.insert(p + d) {
                    trunk.push(p + d);
                }
            }
        }
        Some(trunk)
    }

    /// The branches on a trunk, and the leaves nearer to it than to any other
    /// tree.
    fn crown(&self, trunk: &[IVec3]) -> (Vec<IVec3>, Vec<(IVec3, BlockId)>) {
        let mut wood: Vec<IVec3> = trunk.to_vec();
        let mut mine: FxHashSet<IVec3> = wood.iter().copied().collect();
        let mut i = 0;
        while let Some(p) = wood.get(i).copied() {
            i += 1;
            for d in (0..BRANCH_WAYS).map(branch_dir) {
                if self.world.block(p + d).is_some_and(|b| b.grows_from() == Some(-d)) && mine.insert(p + d) {
                    wood.push(p + d);
                }
            }
        }
        let mut leaves: FxHashMap<IVec3, (BlockId, u8)> = FxHashMap::default();
        let mut others: FxHashSet<IVec3> = FxHashSet::default();
        let mut edge = wood.clone();
        for step in 1..=HANG {
            for p in std::mem::take(&mut edge) {
                for d in FACE_DIRS {
                    let q = p + d;
                    let Some(b) = self.world.block(q) else { continue };
                    if (b.is_log() || b.grows_from().is_some()) && !mine.contains(&q) {
                        others.insert(q);
                    } else if b.is_foliage() && !self.sim.built.contains(&q) && !leaves.contains_key(&q) && leaves.len() < MOST_LEAVES {
                        leaves.insert(q, (b, step));
                        edge.push(q);
                    }
                }
            }
        }
        // Those that others are nearer to stay where they are.
        let mut edge: Vec<IVec3> = others.into_iter().collect();
        let mut theirs: FxHashSet<IVec3> = FxHashSet::default();
        for step in 1..=HANG {
            for p in std::mem::take(&mut edge) {
                for q in FACE_DIRS.map(|d| p + d) {
                    if leaves.get(&q).is_some_and(|l| l.1 > step) && theirs.insert(q) {
                        edge.push(q);
                    }
                }
            }
        }
        leaves.retain(|p, _| !theirs.contains(p));
        (wood.split_off(trunk.len()), leaves.into_iter().map(|(p, (b, _))| (p, b)).collect())
    }

    /// Whether a falling trunk stops at `at`. Other trees only bend aside.
    fn stops(&self, at: DVec3, own: &FxHashSet<IVec3>) -> bool {
        let p = at.floor().as_ivec3();
        !own.contains(&p) && self.world.block(p).is_none_or(|b| b.def().solid && !weak(b) && !(b.is_trunk() && !self.sim.built.contains(&p)))
    }

    /// How far a tree can lean to one side before the ground stops it, and
    /// how far down it goes if nothing does.
    fn swing(&self, t: &Toppling, own: &FxHashSet<IVec3>) -> (f64, f64, bool) {
        let step = PI / 90.0;
        // What touches down is the lower side of the trunk.
        let under = |angle: f64| (t.way() * angle.cos() - DVec3::Y * angle.sin()) * 0.4;
        let mut angle = 0.0;
        while angle < SLIPS {
            let next = angle + step;
            let hits = t.logs.iter().any(|(p, _)| {
                let at = t.at(*p, t.posed(next, 0.0));
                (p.y as f64 + 0.5 - t.gap - t.hinge.y > 0.9 || next > FRAC_PI_2) && (self.stops(at, own) || self.stops(at + under(next), own))
            });
            if hits {
                return (angle.max(step), 0.0, false);
            }
            angle = next;
        }
        for down in 0..DEEPEST {
            let hits = t.logs.iter().any(|(p, _)| self.stops(t.at(*p, t.posed(FRAC_PI_2, down as f64 + 1.0)), own));
            if hits {
                return (FRAC_PI_2, down as f64, false);
            }
        }
        (FRAC_PI_2, DEEPEST as f64, true)
    }

    /// Has the tree that `start` is part of go over, if nothing holds it up
    /// now that what was at `cut` is gone.
    fn topple(&mut self, cut: IVec3, start: IVec3) {
        let Some(trunk) = self.severed(start) else { return };
        let (branches, leaves) = self.crown(&trunk);
        if branches.is_empty() && leaves.len() < 4 {
            return; // Only a post.
        }
        let logs: Vec<(IVec3, BlockId)> = trunk.iter().map(|p| (*p, self.world.block(*p).expect("it's loaded"))).collect();
        let low = trunk.iter().min_by_key(|p| (p.y, (**p - cut).abs().element_sum())).copied().expect("a trunk");
        let own: FxHashSet<IVec3> = trunk.iter().chain(&branches).copied().chain(leaves.iter().map(|l| l.0)).collect();
        let gap = (1..4).take_while(|y| self.world.block(low - IVec3::Y * *y).is_some_and(|b| !b.def().solid)).count() as f64;
        let mid = low.as_dvec3() + DVec3::new(0.5, -gap, 0.5);
        let who = self.clients.iter().filter(|c| !c.state.is_spectator()).map(|c| c.state.pos).filter(|p| p.distance(mid) < 9.0).min_by(|a, b| a.distance(mid).total_cmp(&b.distance(mid)));
        let away = who.map_or(DVec3::ZERO, |p| (mid - p).with_y(0.0).normalize_or_zero());
        let long = (trunk.iter().map(|p| p.y).max().unwrap_or(low.y) - low.y + 1) as f64;
        let mut t = Toppling {
            hinge: mid,
            side: 0,
            gap,
            end: 0.0,
            drop: 0.0,
            lost: false,
            began: self.tick,
            swing: 1.0,
            long,
            logs,
            branches,
            leaves,
            hit: Vec::new(),
        };
        // Away from whoever cut it, unless there's no room for it there.
        let mut best: Option<(f64, u8, (f64, f64, bool))> = None;
        for side in 0..4u8 {
            let way = SIDES[side as usize].as_dvec3();
            (t.side, t.hinge) = (side, mid + way * 0.5);
            let swing = self.swing(&t, &own);
            let room = if swing.2 { 0.6 } else { (swing.0 / FRAC_PI_2).min(1.0) };
            let score = room * 1.5 + way.dot(away) + self.items.random() * 0.2;
            if best.is_none_or(|b| score > b.0) {
                best = Some((score, side, swing));
            }
        }
        let (_, side, (end, drop, lost)) = best.expect("four sides");
        (t.side, t.end, t.drop, t.lost) = (side, end, drop, lost);
        t.hinge = mid + t.way() * 0.5;
        t.swing = felling::swing_secs(long, end);
        let gone: Vec<(IVec3, BlockId)> = own.iter().map(|p| (*p, AIR)).collect();
        let blocks = own.iter().map(|p| (*p, self.world.block(*p).expect("it's loaded"))).collect();
        self.set_blocks(&gone);
        self.broadcast(ServerMsg::Topple(Box::new(Topple { hinge: t.hinge, side, gap: gap as f32, end: end as f32, swing: t.swing as f32, drop: drop as f32, blocks })));
        self.sim.toppling.push(t);
    }

    pub(crate) fn tick_felling(&mut self) {
        let mut list = std::mem::take(&mut self.sim.toppling);
        list.retain_mut(|t| {
            let secs = (self.tick - t.began) as f64 / TICK_RATE as f64;
            self.crash_through(t, secs);
            if secs < t.secs() {
                return true;
            }
            self.lay_down(t);
            false
        });
        // Nothing topples while they do.
        self.sim.toppling.append(&mut list);
    }

    /// All at once, before a save.
    pub(crate) fn lay_all_down(&mut self) {
        for t in std::mem::take(&mut self.sim.toppling) {
            self.lay_down(&t);
        }
    }

    /// Smashes and strikes whatever it meets as it goes by.
    fn crash_through(&mut self, t: &mut Toppling, secs: f64) {
        let (was, is) = (t.pose((secs - 1.0 / TICK_RATE as f64).max(0.0)), t.pose(secs));
        let mut smashed = Vec::new();
        let wood: Vec<(IVec3, bool)> = t.logs.iter().map(|l| (l.0, true)).chain(t.branches.iter().map(|p| (*p, false))).collect();
        for (p, heavy) in wood {
            let (a, b) = (t.at(p, was), t.at(p, is));
            let speed = a.distance(b) * TICK_RATE as f64;
            // Far out it goes by more than a block at a time.
            for i in 1..=(a.distance(b).ceil() as i32).max(1) {
                let at = a.lerp(b, i as f64 / a.distance(b).ceil().max(1.0));
                let c = at.floor().as_ivec3();
                if let Some(b) = self.world.block(c).filter(|b| weak(*b) && speed > 1.5 && (heavy || b.def().hardness <= 0.4)) {
                    smashed.push((c, b));
                }
                if heavy && speed > 2.0 {
                    self.strike(t, at, speed);
                }
            }
        }
        smashed.sort_unstable_by_key(|(p, _)| p.to_array());
        smashed.dedup_by_key(|(p, _)| *p);
        for (p, b) in smashed {
            if self.set_blocks(&[(p, AIR)]) == 1 {
                if !b.is_leaves() || (p.x + p.y + p.z) % 4 == 0 {
                    self.break_effect(p, b);
                }
                self.pop_unsupported(p, true);
            }
        }
    }

    /// Hurts whoever a trunk going at `speed` hits at `at`, once.
    fn strike(&mut self, t: &mut Toppling, at: DVec3, speed: f64) {
        let harm = (speed * 0.65).clamp(2.0, 14.0) as f32;
        let near = |lo: DVec3, hi: DVec3| at.distance(at.clamp(lo, hi)) < 0.6;
        for ci in 0..self.clients.len() {
            let c = &self.clients[ci];
            let (id, b) = (c.id as u64 | 1 << 63, c.state.aabb());
            if !c.state.is_spectator() && near(b.min, b.max) && !t.hit.contains(&id) {
                t.hit.push(id);
                self.hurt(ci, harm, "was crushed by a falling tree");
            }
        }
        let beasts: Vec<_> = self.animals.iter().filter(|(id, b)| near(b.body.pos - DVec3::new(0.4, 0.0, 0.4), b.body.pos + DVec3::new(0.4, 1.0, 0.4)) && !t.hit.contains(id)).map(|(id, _)| *id).collect();
        for id in beasts {
            t.hit.push(id);
            self.harm_animal(id, harm);
        }
    }

    /// The tree is down: its trunk lies there under what's left of its crown.
    fn lay_down(&mut self, t: &Toppling) {
        if t.lost {
            return;
        }
        let pose = t.posed(t.end, t.drop);
        let axis = t.side / 2;
        // Still nearly upright, if something was in the way.
        let upright = t.end < 0.6;
        let mut cells: FxHashMap<IVec3, BlockId> = FxHashMap::default();
        let mut spare: Vec<(IVec3, BlockId)> = Vec::new();
        let open = |s: &Self, p: IVec3| s.world.block(p).is_some_and(|b| b.is_air() || b.is_water() || b.def().replaceable || weak(b));
        let mut logs = t.logs.clone();
        logs.sort_unstable_by_key(|(p, _)| (p.y, p.x, p.z));
        let mut last: Option<IVec3> = None;
        for (p, b) in logs {
            let mut c = t.at(p, pose).floor().as_ivec3();
            if !open(self, c) && open(self, c + IVec3::Y) {
                c += IVec3::Y;
            }
            // Where a slanting trunk would only touch at an edge, what's to
            // spare goes in between.
            if cells.contains_key(&c) && let Some(l) = last {
                c = c.with_y(l.y - 1);
            }
            last = Some(c);
            let b = if upright { b } else { b.laid(axis) };
            if open(self, c) && !cells.contains_key(&c) && !self.somebody_in(c) {
                cells.insert(c, b);
            } else {
                spare.push((c, b));
            }
        }
        let mut leaves = Vec::new();
        for (p, b) in t.leaves.iter().filter(|(_, b)| !b.is_bare()) {
            let c = t.at(*p, pose).floor().as_ivec3();
            let free = self.world.block(c).is_some_and(|b| b.is_air()) && !cells.contains_key(&c) && !self.somebody_in(c);
            if free && self.items.random() < KEPT_LEAVES {
                cells.insert(c, *b);
                leaves.push(c);
            } else if self.items.random() < 0.1 {
                self.break_effect(c, *b);
            }
        }
        // Leaves with nothing near them come down with the rest.
        for p in leaves {
            let mut to = p;
            while to.y > p.y - 6 && FACE_DIRS.iter().all(|d| !cells.contains_key(&(to + *d)) && self.world.block(to + *d).is_some_and(|b| b.is_air())) {
                to -= IVec3::Y;
            }
            if to != p && let Some(b) = cells.remove(&p) {
                cells.insert(to, b);
            }
        }
        self.sim.fallen.extend(cells.iter().filter(|(_, b)| b.is_leaves()).map(|(p, _)| *p));
        let list: Vec<(IVec3, BlockId)> = cells.into_iter().collect();
        self.set_blocks(&list);
        for (c, b) in spare {
            self.break_effect(c, b);
            self.drop_from(c, b.family(), None);
        }
        // A bundle of sticks here and there, rather than one from each.
        let sticks = ItemId::by_name("stick").expect("sticks");
        let n = t.branches.len();
        let heaps = n.div_ceil(6).min(8);
        for i in 0..heaps {
            let c = t.at(t.branches[i * n / heaps], pose).floor().as_ivec3();
            let c = (0..4).map(|y| c + IVec3::Y * y).find(|p| self.world.block(*p).is_some_and(|b| !b.def().solid)).unwrap_or(c);
            let count = (n * 2 / 3 / heaps).max(1) as u8;
            self.break_effect(c, BRANCH);
            self.drop_block_item(c, ItemStack::new(sticks, count));
        }
        self.thud(t, pose);
    }

    /// Dust and bits of bark all along where it came down.
    fn thud(&mut self, t: &Toppling, pose: Pose) {
        let every = (t.long as usize / 5).max(1);
        let bits: Vec<(IVec3, BlockId)> = t.logs.iter().step_by(every).map(|(p, b)| (t.at(*p, pose).floor().as_ivec3(), *b)).collect();
        for (p, b) in bits {
            self.break_effect(p, b);
        }
    }

    fn somebody_in(&self, p: IVec3) -> bool {
        self.clients.iter().any(|c| !c.state.is_spectator() && oc_core::physics::block_intersects_player(&c.state, p))
    }
}
