//! Trees built the way they grow: one trunk, which may bend a little,
//! branches out of that, smaller ones out of those, and leaves around their
//! ends. Every branch knows what it grows from (see `BlockId::grows_from`),
//! so none hangs in the air, and a tree without leaves is still a tree.

use std::cell::RefCell;
use std::f64::consts::TAU;

use glam::{DVec3, IVec3};
use oc_core::BlockId;
use oc_core::blocks::*;

use crate::noise::{splitmix64, unit};
use crate::trees::{Tree, TreeKind};

/// Furthest a tree reaches sideways, and above its root.
pub const REACH: i32 = 8;
pub const HIGH: i32 = 24;

const WIDE: usize = REACH as usize * 2 + 1;
const CELLS: usize = WIDE * WIDE * HIGH as usize;

/// What a tree is while it grows, up from the block it stands on.
struct Sketch {
    cells: Vec<BlockId>,
    /// Which of them hold anything.
    used: Vec<u32>,
}

impl Sketch {
    fn index(p: IVec3) -> Option<usize> {
        let inside = p.x.abs() <= REACH && p.z.abs() <= REACH && (1..=HIGH).contains(&p.y);
        inside.then(|| (((p.y - 1) as usize * WIDE) + (p.z + REACH) as usize) * WIDE + (p.x + REACH) as usize)
    }

    fn place(i: usize) -> IVec3 {
        IVec3::new((i % WIDE) as i32 - REACH, (i / (WIDE * WIDE)) as i32 + 1, (i / WIDE % WIDE) as i32 - REACH)
    }

    fn at(&self, p: IVec3) -> BlockId {
        Self::index(p).map_or(STONE, |i| self.cells[i])
    }

    fn put(&mut self, p: IVec3, b: BlockId) {
        if let Some(i) = Self::index(p) {
            if self.cells[i] == AIR {
                self.used.push(i as u32);
            }
            self.cells[i] = b;
        }
    }
}

thread_local! {
    static SKETCH: RefCell<Sketch> = RefCell::new(Sketch { cells: vec![AIR; CELLS], used: Vec::new() });
}

struct Luck(u64);

impl Luck {
    fn next(&mut self) -> f64 {
        self.0 = splitmix64(self.0);
        unit(self.0)
    }

    fn between(&mut self, a: f64, b: f64) -> f64 {
        a + (b - a) * self.next()
    }

    /// A whole number, both ends included.
    fn pick(&mut self, a: i32, b: i32) -> i32 {
        a + (self.next() * (b - a + 1) as f64) as i32
    }

    fn one_in(&mut self, n: i32) -> bool {
        self.pick(1, n) == 1
    }
}

/// How the branches of a tree go.
#[derive(Clone, Copy)]
struct Habit {
    /// How many there are, and where on the trunk they start, 0 to 1.
    count: (i32, i32),
    from: f64,
    /// How long those at the bottom and at the top are.
    long: (f64, f64),
    /// How steeply they set out, and how much more so with every step.
    rise: f64,
    curl: f64,
    thick: u8,
    /// How likely one is to fork at each step.
    forks: f64,
    /// Half the width and the height of the leaves round the end of one.
    clump: (f64, f64),
}

/// How a branch sets out.
#[derive(Clone, Copy)]
struct Shoot {
    way: DVec3,
    long: i32,
    thick: u8,
}

struct Growing<'a> {
    s: &'a mut Sketch,
    luck: Luck,
    branch: BlockId,
    /// Where leaves gather, and how wide and high.
    clumps: Vec<(DVec3, f64, f64)>,
}

impl Growing<'_> {
    /// One trunk, stepping aside `bends` times on its way up. Tells where
    /// each of its blocks is, from the foot up.
    fn trunk(&mut self, log: BlockId, height: i32, bends: i32) -> Vec<IVec3> {
        let mut at = IVec3::Y;
        let mut out = Vec::new();
        let lean = [IVec3::X, IVec3::Z, IVec3::NEG_X, IVec3::NEG_Z][self.luck.pick(0, 3) as usize];
        let aside = if self.luck.one_in(2) { lean } else { IVec3::new(lean.z, 0, lean.x) };
        let mut turns: Vec<(i32, IVec3)> = (0..bends).map(|i| (self.luck.pick(2, (height - 1).max(2)), if i == 0 { lean } else { aside })).collect();
        turns.dedup_by_key(|t| t.0);
        for y in 1..=height {
            at.y = y;
            self.s.put(at, log);
            out.push(at);
            if let Some((_, way)) = turns.iter().find(|t| t.0 == y) {
                // Side by side for one block, so it holds together.
                at += *way;
                self.s.put(at, log);
                out.push(at);
            }
        }
        out
    }

    /// Grows a branch out of the wood at `from`, and tells where it ends.
    fn branch(&mut self, from: IVec3, shoot: Shoot, h: &Habit) -> IVec3 {
        let mut way = shoot.way;
        let (mut at, mut p) = (from, from.as_dvec3());
        let mut forked = false;
        for i in 0..shoot.long {
            // On into the next cell, whichever way that is.
            p += way / way.abs().max_element().max(0.01);
            let next = p.round().as_ivec3();
            let there = self.s.at(next);
            if next == at {
                continue;
            }
            if there != AIR {
                break;
            }
            let thin = (i * 2 >= shoot.long) as u8 + (i + 1 == shoot.long) as u8;
            let thick = shoot.thick.saturating_sub(thin.min(shoot.thick));
            let Some(b) = self.branch.grown(at - next, thick) else { break };
            self.s.put(next, b);
            at = next;
            if i > 0 && i + 1 < shoot.long && !forked && self.luck.next() < h.forks {
                // To one side, or straight up.
                let turn = self.luck.between(0.6, 1.2) * if self.luck.one_in(2) { 1.0 } else { -1.0 };
                let side = DVec3::new(way.x * turn.cos() - way.z * turn.sin(), way.y + self.luck.between(0.0, 0.5), way.x * turn.sin() + way.z * turn.cos());
                let long = ((shoot.long - i) as f64 * self.luck.between(0.6, 1.0)).round() as i32;
                self.branch(at, Shoot { way: side, long: long.max(1), thick: thick.saturating_sub(1) }, h);
                forked = true;
            }
            way.y += h.curl;
            way += DVec3::new(self.luck.between(-0.18, 0.18), self.luck.between(-0.12, 0.12), self.luck.between(-0.18, 0.18));
        }
        if at != from {
            let k = self.luck.between(0.85, 1.15);
            self.clumps.push((at.as_dvec3(), h.clump.0 * k, h.clump.1 * k));
        }
        at
    }

    /// Branches all the way round a trunk, each some way on from the last.
    fn boughs(&mut self, trunk: &[IVec3], h: &Habit) {
        let n = self.luck.pick(h.count.0, h.count.1);
        let mut round = self.luck.next() * TAU;
        for i in 0..n {
            let up = h.from + (1.0 - h.from) * (i as f64 + self.luck.next() * 0.6) / n as f64;
            let at = trunk[((trunk.len() as f64 * up) as usize).min(trunk.len() - 1)];
            // The golden angle, more or less, so none is right above another.
            round += 2.4 + self.luck.between(-0.45, 0.45);
            let way = DVec3::new(round.cos(), h.rise + self.luck.between(-0.15, 0.25), round.sin());
            let share = if h.from < 1.0 { (up - h.from) / (1.0 - h.from) } else { 0.0 };
            let long = h.long.0 + (h.long.1 - h.long.0) * share + self.luck.between(-0.6, 0.7);
            self.branch(at, Shoot { way, long: (long.round() as i32).max(1), thick: h.thick }, h);
        }
    }

    /// The end of the trunk: it goes on as a branch.
    fn leader(&mut self, trunk: &[IVec3], long: i32, h: &Habit) {
        let top = *trunk.last().expect("a trunk");
        let way = DVec3::new(self.luck.between(-0.3, 0.3), 1.0, self.luck.between(-0.3, 0.3));
        self.branch(top, Shoot { way, long, thick: h.thick }, &Habit { forks: h.forks * 0.5, curl: 0.0, ..*h });
    }

    /// Leaves round the ends of all branches, none below `low`.
    fn leaves(&mut self, low: i32, leaf: impl Fn(u64) -> BlockId) {
        let ragged = self.luck.0;
        for (c, wide, tall) in std::mem::take(&mut self.clumps) {
            let (lo, hi) = ((c - DVec3::new(wide, tall, wide)).floor().as_ivec3(), (c + DVec3::new(wide, tall, wide)).ceil().as_ivec3());
            for y in lo.y.max(low)..=hi.y {
                for z in lo.z..=hi.z {
                    for x in lo.x..=hi.x {
                        let p = IVec3::new(x, y, z);
                        let d = (p.as_dvec3() - c) / DVec3::new(wide, tall, wide);
                        let k = splitmix64(ragged ^ (x + 32) as u64 ^ (((z + 32) as u64) << 8) ^ ((y as u64) << 16));
                        if d.length_squared() < 1.08 - unit(k) * 0.35 && self.s.at(p) == AIR {
                            self.s.put(p, leaf(k));
                        }
                    }
                }
            }
        }
    }

    /// Strands of leaves that hang from the lowest ones.
    fn strands(&mut self, leaf: BlockId, low: i32) {
        let under: Vec<IVec3> = self.s.used.iter().map(|i| Sketch::place(*i as usize)).filter(|p| self.s.at(*p) == leaf && self.s.at(*p - IVec3::Y) == AIR).collect();
        for p in under {
            let out = p.x.abs().max(p.z.abs());
            if out < 2 || self.luck.next() > 0.3 + out as f64 * 0.09 {
                continue;
            }
            for i in 1..=self.luck.pick(1, 4) {
                let q = p - IVec3::Y * i;
                if q.y < low || self.s.at(q) != AIR {
                    break;
                }
                self.s.put(q, leaf);
            }
        }
    }
}

/// Calls `put` with each block of a tree, by its offset from the root block,
/// and whether it's wood: wood goes through leaves, leaves only into air.
pub fn raise(t: &Tree, mut put: impl FnMut(IVec3, BlockId, bool)) {
    SKETCH.with_borrow_mut(|s| {
        for i in s.used.drain(..) {
            s.cells[i as usize] = AIR;
        }
        shape(t, s);
        for wood in [false, true] {
            for i in &s.used {
                let b = s.cells[*i as usize];
                if b.is_leaves() != wood {
                    put(Sketch::place(*i as usize), b, wood);
                }
            }
        }
    });
}

fn shape(t: &Tree, s: &mut Sketch) {
    let mut luck = Luck(splitmix64(t.shape ^ 0xB0065));
    let form = luck.next();
    // Pale and slim, or broad.
    let slim = t.kind == TreeKind::Amber && (t.shape >> 27).is_multiple_of(2);
    let log = match t.kind {
        TreeKind::Pale | TreeKind::Blossom => PALE_LOG,
        TreeKind::Hardwood | TreeKind::Fir | TreeKind::SnowFir => HARDWOOD_LOG,
        _ if slim => PALE_LOG,
        _ => LOG,
    };
    let leaf = match t.kind {
        TreeKind::Blossom => BLOSSOM_LEAVES,
        TreeKind::Hardwood => HARDWOOD_LEAVES,
        TreeKind::Fruit => FRUIT_LEAVES,
        TreeKind::Amber => t.autumn(),
        _ => LEAVES,
    };
    let mut g = Growing { s, luck, branch: log.branches(), clumps: Vec::new() };
    let h = Habit { count: (4, 6), from: 0.65, long: (2.6, 1.8), rise: 0.45, curl: 0.06, thick: 1, forks: 0.25, clump: (2.1, 1.7) };
    // How high it is, how often it bends, how it branches, how far its trunk
    // goes on as a branch, and where its leaves begin.
    let (height, bends, h, on) = match t.kind {
        TreeKind::Fir | TreeKind::SnowFir => return fir(t, &mut g, log),
        TreeKind::Oak => match form {
            // Low and round, tall, wide, bent, or in two storeys.
            f if f < 0.3 => (g.luck.pick(4, 5), 0, h, 2),
            f if f < 0.5 => (g.luck.pick(7, 9), 0, Habit { count: (6, 8), from: 0.5, rise: 0.6, ..h }, 2),
            f if f < 0.7 => (g.luck.pick(4, 6), 0, Habit { count: (5, 7), long: (3.6, 2.4), rise: 0.25, forks: 0.4, ..h }, 1),
            f if f < 0.88 => (g.luck.pick(5, 7), g.luck.pick(1, 2), Habit { count: (4, 5), from: 0.6, long: (3.2, 2.2), ..h }, 2),
            _ => (g.luck.pick(7, 8), 0, Habit { count: (6, 7), from: 0.35, long: (3.0, 1.6), clump: (1.9, 1.3), ..h }, 2),
        },
        TreeKind::GreatOak => {
            let h = Habit { count: (6, 9), from: 0.42, long: (5.2, 3.2), rise: 0.35, curl: 0.05, thick: 2, forks: 0.5, clump: (2.3, 1.7) };
            (g.luck.pick(7, 10), g.luck.pick(0, 1), h, 3)
        }
        TreeKind::Pale => {
            let h = Habit { count: (6, 9), from: 0.4, long: (2.2, 1.2), rise: 0.9, curl: 0.1, thick: 0, forks: 0.1, clump: (1.6, 1.5) };
            (g.luck.pick(7, 12), (form > 0.7) as i32, h, 2)
        }
        TreeKind::Blossom => {
            let h = Habit { count: (4, 6), from: 0.6, long: (4.2, 3.0), rise: 0.55, curl: -0.12, thick: 1, forks: 0.45, clump: (2.1, 1.25) };
            (g.luck.pick(3, 5), g.luck.pick(1, 2), h, 2)
        }
        TreeKind::Hardwood => {
            // Its leaves lie in plates, one over the other.
            let h = Habit { count: (5, 8), from: 0.42, long: (4.2, 2.6), rise: 0.28, curl: 0.03, thick: 1, forks: 0.35, clump: (2.4, 1.05) };
            (g.luck.pick(8, 13), (form > 0.6) as i32, h, 2)
        }
        TreeKind::Fruit => (g.luck.pick(2, 4), (form > 0.7) as i32, Habit { count: (4, 6), long: (2.6, 2.0), rise: 0.6, clump: (1.9, 1.5), ..h }, 1),
        TreeKind::Amber if slim => {
            let h = Habit { count: (6, 8), from: 0.38, long: (2.4, 1.3), rise: 0.8, curl: 0.08, thick: 0, forks: 0.15, clump: (1.7, 1.6) };
            (g.luck.pick(6, 10), (form > 0.6) as i32, h, 2)
        }
        TreeKind::Amber => (g.luck.pick(5, 8), (form > 0.7) as i32, Habit { count: (5, 7), from: 0.5, long: (3.4, 2.0), forks: 0.35, ..h }, 2),
        TreeKind::Willow => {
            let h = Habit { count: (6, 8), from: 0.65, long: (4.4, 3.2), rise: 0.85, curl: -0.3, thick: 1, forks: 0.35, clump: (1.9, 1.2) };
            (g.luck.pick(4, 6), g.luck.pick(0, 1), h, 2)
        }
        TreeKind::Snag => {
            let h = Habit { count: (3, 5), from: 0.45, long: (3.0, 1.6), rise: 0.5, curl: 0.05, thick: 1, forks: 0.45, clump: (0.0, 0.0) };
            (g.luck.pick(4, 9), g.luck.pick(0, 1), h, g.luck.pick(0, 2))
        }
    };
    let trunk = g.trunk(log, height, bends);
    // Resin gathers in most of the broad amber trunks.
    if t.kind == TreeKind::Amber && !slim && !(t.shape >> 24).is_multiple_of(4) {
        g.s.put(trunk[1], RESIN_LOG);
    }
    g.boughs(&trunk, &h);
    if on > 0 {
        g.leader(&trunk, on, &h);
    }
    // Roots show at the foot of old ones.
    if t.kind == TreeKind::GreatOak {
        for d in [IVec3::X, IVec3::Z, IVec3::NEG_X, IVec3::NEG_Z] {
            if g.luck.one_in(2) && g.s.at(d + IVec3::Y) == AIR {
                g.s.put(d + IVec3::Y, log);
            }
        }
    }
    if t.kind == TreeKind::Snag {
        return;
    }
    let low = if height < 5 { 2 } else { 3 };
    // Not every leaf of a fruit tree bears.
    g.leaves(low, |k| if leaf == FRUIT_LEAVES && !k.is_multiple_of(4) { LEAVES } else { leaf });
    if t.kind == TreeKind::Willow {
        g.strands(leaf, 2);
    }
}

/// Skirts of needles on rings of branches, each narrower than the one below,
/// up to a point.
fn fir(t: &Tree, g: &mut Growing, log: BlockId) {
    let form = g.luck.next();
    // Full, slender, or bare a good way up.
    let (height, wide, low) = match form {
        f if f < 0.5 => (g.luck.pick(8, 12), 3.2, g.luck.pick(2, 3)),
        f if f < 0.8 => (g.luck.pick(10, 16), 2.4, g.luck.pick(2, 4)),
        _ => (g.luck.pick(11, 16), 3.0, g.luck.pick(5, 7)),
    };
    let trunk = g.trunk(log, height, 0);
    let tip = height + 3;
    let wide_at = |y: i32| {
        let left = (tip - y) as f64 / (tip - low) as f64;
        // Every third layer starts a new skirt.
        left * wide + 0.35 + if (tip - y) % 3 == 2 { 0.75 } else { 0.0 }
    };
    let h = Habit { count: (0, 0), from: 0.0, long: (0.0, 0.0), rise: 0.0, curl: 0.0, thick: 1, forks: 0.0, clump: (0.0, 0.0) };
    for &at in trunk.iter().filter(|p| p.y >= low && (tip - p.y) % 3 == 2) {
        let long = (wide_at(at.y) - 0.6) as i32;
        let turn = g.luck.pick(0, 1) as f64 * TAU / 8.0;
        for i in 0..4 {
            let a = turn + i as f64 * TAU / 4.0;
            let way = DVec3::new(a.cos(), if long > 2 { -0.2 } else { 0.0 }, a.sin());
            g.branch(at, Shoot { way, long, thick: (long > 2) as u8 }, &h);
        }
    }
    g.leader(&trunk, 2, &h);
    g.clumps.clear();
    let ragged = g.luck.0;
    for y in low..=tip {
        let r = wide_at(y);
        for z in -5..=5i32 {
            for x in -5..=5i32 {
                let k = splitmix64(ragged ^ (x + 8) as u64 ^ (((z + 8) as u64) << 8) ^ ((y as u64) << 16));
                let d = ((x * x + z * z) as f64).sqrt();
                let p = IVec3::new(x, y, z);
                if d > r - unit(k) * 0.35 || g.s.at(p) != AIR {
                    continue;
                }
                let snow = t.kind == TreeKind::SnowFir && (d > r - 1.5 || y == tip) && !(k >> 20).is_multiple_of(4);
                g.s.put(p, if snow { SNOWY_NEEDLES } else { NEEDLES });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustc_hash::FxHashMap;

    const KINDS: [TreeKind; 11] = [
        TreeKind::Oak,
        TreeKind::GreatOak,
        TreeKind::Pale,
        TreeKind::Blossom,
        TreeKind::Hardwood,
        TreeKind::Fruit,
        TreeKind::Fir,
        TreeKind::SnowFir,
        TreeKind::Amber,
        TreeKind::Willow,
        TreeKind::Snag,
    ];

    fn tree(kind: TreeKind, shape: u64) -> FxHashMap<IVec3, BlockId> {
        let mut out = FxHashMap::default();
        raise(&Tree::new(IVec3::ZERO, kind, splitmix64(shape)), |p, b, _| assert!(out.insert(p, b).is_none(), "one block to a cell"));
        out
    }

    #[test]
    fn every_branch_leads_back_to_one_trunk() {
        for kind in KINDS {
            let (mut wood, mut branches) = (0, 0);
            for shape in 0..60 {
                let t = tree(kind, shape);
                let at = |p: IVec3| t.get(&p).copied().unwrap_or(AIR);
                assert!(at(IVec3::Y).is_trunk());
                // The trunk is one piece, no wider than two but for its roots.
                let trunk: Vec<IVec3> = t.iter().filter(|(_, b)| b.is_log()).map(|(p, _)| *p).collect();
                let mut reached = vec![IVec3::Y];
                for i in 0.. {
                    let Some(p) = reached.get(i).copied() else { break };
                    for q in oc_core::FACE_DIRS.map(|d| p + d) {
                        if at(q).is_log() && !reached.contains(&q) {
                            reached.push(q);
                        }
                    }
                }
                assert_eq!(reached.len(), trunk.len(), "{kind:?} {shape}");
                for y in 2..HIGH {
                    assert!(trunk.iter().filter(|p| p.y == y).count() <= 2 + (kind != TreeKind::GreatOak) as usize);
                }
                for (&p, b) in t.iter().filter(|(_, b)| b.grows_from().is_some()) {
                    assert!(b.is_supported(|d| at(p + d)), "{kind:?} {shape}: a branch at {p} grows from nothing");
                    let mut q = p;
                    for _ in 0..40 {
                        let Some(d) = at(q).grows_from() else { break };
                        q += d;
                    }
                    assert!(at(q).is_log(), "{kind:?} {shape}: the branch at {p} never gets to the trunk");
                    branches += 1;
                }
                wood += trunk.len();
            }
            println!("{kind:?}: {} logs, {} branches", wood / 60, branches / 60);
            assert!(branches >= 60 * 4, "{kind:?}");
        }
    }

    #[test]
    fn leaves_hang_on_wood_and_no_two_trees_are_alike() {
        for kind in KINDS {
            let mut sizes = std::collections::HashSet::new();
            for shape in 0..40 {
                let t = tree(kind, shape);
                let leaves: Vec<IVec3> = t.iter().filter(|(_, b)| b.is_leaves()).map(|(p, _)| *p).collect();
                let wood = |p: IVec3| t.get(&p).is_some_and(|b| !b.is_leaves());
                let near = |p: &IVec3| (-3..=3).any(|y| (-3..=3).any(|z| (-3..=3).any(|x| wood(*p + IVec3::new(x, y, z)))));
                let lost = leaves.iter().filter(|p| !near(p)).count();
                assert!(lost * 20 <= leaves.len(), "{kind:?} {shape}: {lost} of {}", leaves.len());
                assert_eq!(leaves.is_empty(), kind == TreeKind::Snag);
                sizes.insert(t.len());
            }
            assert!(sizes.len() > 12, "{kind:?}: {}", sizes.len());
        }
    }

    #[test]
    #[ignore = "measures"]
    fn raising_speed() {
        for kind in KINDS {
            let at = std::time::Instant::now();
            let mut n = 0;
            for shape in 0..5000 {
                raise(&Tree::new(IVec3::ZERO, kind, splitmix64(shape)), |_, _, _| n += 1);
            }
            println!("{kind:?}: {:.1} us, {} blocks", at.elapsed().as_secs_f64() * 1e6 / 5000.0, n / 5000);
        }
    }
}
