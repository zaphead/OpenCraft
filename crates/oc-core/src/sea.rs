//! The sea: one level for the whole lower layer, plus the enclosed spaces
//! that differ from it.
//!
//! Nothing is stored per block. Every open cell of the lower layer below the
//! current level is wet, unless it belongs to a tracked [`Pocket`]: a space
//! walled off from the sea, with its own water level. Raising the sea a
//! block therefore costs nothing, however much of it is loaded.
//!
//! Pockets are found with a priority flood ([`find_basin`]): from a cell,
//! always expand the lowest way out. The highest point on that way is the
//! *lip*; the space is protected until the sea rises above it.

use std::cmp::Reverse;
use std::collections::{BTreeMap, BinaryHeap};

use glam::{DVec3, IVec3};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::FACE_DIRS;

/// The sea never reaches cells at or above this height.
pub const SURGE_TOP: i32 = 24;
/// Spaces larger than this count as part of the sea.
pub const MAX_BASIN: usize = 60_000;
/// Lip of a space with no way out at all.
pub const SEALED: i32 = i32::MAX;

pub type PocketId = u32;
/// Holds cells whose pocket the server hasn't named yet.
pub const GUESSED: PocketId = u32::MAX;

/// The sea's motion, as sent to clients.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct SeaState {
    /// This world has a sea.
    pub enabled: bool,
    /// Height of the surface and how fast it is moving (blocks per second).
    pub level: f64,
    pub rate: f64,
    /// Storm strength, 0 (calm) to 1, and how close the next one is (0..1).
    pub storm: f32,
    pub warning: f32,
    /// Where the drain is, and how hard it pulls (0 = shut).
    pub drain: DVec3,
    pub pull: f32,
}

/// How far from the drain its current reaches.
pub const DRAIN_REACH: f64 = 70.0;
/// Going under within this distance of an open drain is fatal.
pub const DRAIN_THROAT: f64 = 9.0;

/// An enclosed space with its own water.
#[derive(Clone, Debug, Default)]
pub struct Pocket {
    pub cells: FxHashSet<IVec3>,
    /// Height of the water inside.
    pub level: f64,
    /// The sea pours in above this height.
    pub lip: i32,
    /// Cells per layer, lowest first.
    layers: BTreeMap<i32, u32>,
}

impl Pocket {
    pub fn new(cells: FxHashSet<IVec3>, lip: i32) -> Self {
        let mut layers = BTreeMap::new();
        for c in &cells {
            *layers.entry(c.y).or_insert(0) += 1;
        }
        let level = layers.keys().next().map_or(0.0, |y| *y as f64);
        Self { cells, level, lip, layers }
    }

    pub fn floor(&self) -> i32 {
        self.layers.keys().next().copied().unwrap_or(0)
    }

    pub fn top(&self) -> i32 {
        self.layers.keys().next_back().map_or(0, |y| y + 1)
    }

    pub fn insert(&mut self, c: IVec3) {
        if self.cells.insert(c) {
            *self.layers.entry(c.y).or_insert(0) += 1;
        }
    }

    pub fn remove(&mut self, c: IVec3) {
        if self.cells.remove(&c)
            && let Some(n) = self.layers.get_mut(&c.y)
        {
            *n -= 1;
            if *n == 0 {
                self.layers.remove(&c.y);
            }
        }
    }

    /// Blocks of water inside.
    pub fn volume(&self) -> f64 {
        self.layers.iter().map(|(y, n)| (self.level - *y as f64).clamp(0.0, 1.0) * *n as f64).sum()
    }

    pub fn capacity(&self) -> f64 {
        self.cells.len() as f64
    }

    /// Fills from the bottom with `v` blocks of water.
    pub fn set_volume(&mut self, mut v: f64) {
        self.level = self.floor() as f64;
        for (y, n) in &self.layers {
            let n = *n as f64;
            if v <= 1e-9 {
                return;
            }
            self.level = *y as f64 + (v / n).min(1.0);
            v -= n;
        }
    }

    /// Adds (or with a negative `v`, removes) water. Returns what fitted.
    pub fn add(&mut self, v: f64) -> f64 {
        let old = self.volume();
        let new = (old + v).clamp(0.0, self.capacity());
        self.set_volume(new);
        new - old
    }
}

/// Sea level and pockets of a world replica.
#[derive(Clone, Debug, Default)]
pub struct Sea {
    pub state: SeaState,
    pub pockets: FxHashMap<PocketId, Pocket>,
    pub owner: FxHashMap<IVec3, PocketId>,
    /// Bumped whenever pocket cells change.
    pub version: u64,
}

impl Sea {
    /// Height of the water governing a cell of the lower layer; the cell is
    /// wet when this is above its floor.
    #[inline]
    pub fn surface(&self, p: IVec3) -> f64 {
        if !self.state.enabled || p.y >= SURGE_TOP {
            return f64::NEG_INFINITY;
        }
        match self.owner.get(&p).and_then(|id| self.pockets.get(id)) {
            Some(k) => k.level,
            None => self.state.level,
        }
    }

    pub fn put(&mut self, id: PocketId, pocket: Pocket) {
        self.remove(id);
        for c in &pocket.cells {
            self.owner.insert(*c, id);
        }
        self.pockets.insert(id, pocket);
        self.version += 1;
    }

    pub fn remove(&mut self, id: PocketId) -> Option<Pocket> {
        let k = self.pockets.remove(&id)?;
        for c in &k.cells {
            if self.owner.get(c) == Some(&id) {
                self.owner.remove(c);
            }
        }
        self.version += 1;
        Some(k)
    }

    /// Takes one cell out of whatever pocket holds it (a block went there).
    pub fn fill_cell(&mut self, p: IVec3) {
        if let Some(id) = self.owner.remove(&p)
            && let Some(k) = self.pockets.get_mut(&id)
        {
            let v = k.volume();
            k.remove(p);
            k.set_volume(v.min(k.capacity()));
            self.version += 1;
        }
    }

    /// A guess at what happens in a cell that was just opened, until the
    /// server says: it stays dry unless water stands next to it.
    pub fn open_cell(&mut self, p: IVec3, open: impl Fn(IVec3) -> bool) {
        if !self.state.enabled || p.y >= SURGE_TOP || self.owner.contains_key(&p) {
            return;
        }
        let mut home = None;
        for d in FACE_DIRS {
            let n = p + d;
            if !open(n) {
                continue;
            }
            match self.owner.get(&n) {
                Some(id) => home = Some(*id),
                None if self.state.level > n.y.max(p.y) as f64 => return,
                None => {}
            }
        }
        let id = home.unwrap_or(GUESSED);
        let k = self.pockets.entry(id).or_insert_with(|| Pocket { level: f64::NEG_INFINITY, ..Default::default() });
        k.insert(p);
        self.owner.insert(p, id);
        self.version += 1;
    }

    /// Velocity of the sea's current: towards the open drain, faster nearer.
    pub fn current(&self, p: DVec3) -> DVec3 {
        let s = &self.state;
        if s.pull <= 0.0 {
            return DVec3::ZERO;
        }
        let d = DVec3::new(s.drain.x - p.x, 0.0, s.drain.z - p.z);
        let r = d.length();
        if !(1e-6..=DRAIN_REACH).contains(&r) {
            return DVec3::ZERO;
        }
        let k = 1.0 - r / DRAIN_REACH;
        let swirl = DVec3::new(-d.z, 0.0, d.x) / r;
        (d / r * 5.0 + swirl * 2.0) * k * k * s.pull as f64 - DVec3::Y * if r < DRAIN_THROAT { 6.0 } else { 0.0 }
    }
}

/// An enclosed space and the height at which water would spill into it.
#[derive(Debug)]
pub struct Basin {
    pub cells: FxHashSet<IVec3>,
    pub lip: i32,
}

/// Finds the space around `start` that the sea can't reach while it is below
/// the lip. `open` says whether water can pass through a cell; `None` means
/// unknown (not loaded), which counts as the sea. Returns nothing when the
/// cell is simply part of the sea.
pub fn find_basin(open: &impl Fn(IVec3) -> Option<bool>, start: IVec3, cap: usize) -> Option<Basin> {
    let mut heap: BinaryHeap<Reverse<(i32, i32, i32, i32, i32)>> = BinaryHeap::new();
    let mut seen: FxHashSet<IVec3> = FxHashSet::default();
    let mut visited: Vec<(IVec3, i32)> = Vec::new();
    // Lowest path height first; among equals, the highest cell, which heads
    // for a way out over the lip soonest.
    let push = |h: &mut BinaryHeap<_>, p: IVec3, path: i32| h.push(Reverse((path, -p.y, p.x, p.y, p.z)));
    seen.insert(start);
    push(&mut heap, start, start.y);
    let mut lip = SEALED;
    while let Some(Reverse((path, _, x, y, z))) = heap.pop() {
        let p = IVec3::new(x, y, z);
        if y >= SURGE_TOP || visited.len() >= cap {
            lip = path;
            break;
        }
        if open(p).is_none() {
            lip = path;
            break;
        }
        visited.push((p, path));
        for d in FACE_DIRS {
            let n = p + d;
            if seen.contains(&n) {
                continue;
            }
            if open(n) != Some(false) {
                seen.insert(n);
                push(&mut heap, n, path.max(n.y));
            }
        }
    }
    let cells: FxHashSet<IVec3> = visited.into_iter().filter(|(_, path)| *path < lip).map(|(p, _)| p).collect();
    cells.contains(&start).then_some(Basin { cells, lip })
}

/// Whether filling `p` leaves the open cells around it connected without
/// going any higher: if so, no new space was closed off.
pub fn still_connected(open: &impl Fn(IVec3) -> Option<bool>, p: IVec3) -> bool {
    let is_open = |q: IVec3| open(q).unwrap_or(true);
    let sides: Vec<IVec3> = FACE_DIRS.iter().map(|d| p + *d).filter(|q| q.y <= p.y && is_open(*q)).collect();
    let Some(&first) = sides.first() else {
        return true;
    };
    let near = |q: IVec3| (q - p).abs().max_element() <= 1 && q.y <= p.y && q != p;
    let mut seen = vec![first];
    let mut i = 0;
    while i < seen.len() {
        let q = seen[i];
        i += 1;
        for d in FACE_DIRS {
            let n = q + d;
            if near(n) && !seen.contains(&n) && is_open(n) {
                seen.push(n);
            }
        }
    }
    // With a single side left, the space may still have been cut off above.
    sides.iter().all(|s| seen.contains(s)) && (sides.len() > 1 || !is_open(p + crate::FACE_DIRS[2]))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A box of walls from `lo` to `hi` (inclusive outside), hollow, on a
    /// seabed at y = -10.
    fn walls(lo: IVec3, hi: IVec3, roof: bool) -> impl Fn(IVec3) -> Option<bool> {
        move |p| {
            if p.y < -10 {
                return Some(false);
            }
            let inside = p.cmpge(lo).all() && p.cmple(hi).all();
            let interior = p.cmpgt(lo).all() && p.cmplt(hi).all();
            let open_top = !roof && p.y == hi.y && p.x > lo.x && p.x < hi.x && p.z > lo.z && p.z < hi.z;
            Some(!inside || interior || open_top)
        }
    }

    #[test]
    fn a_closed_room_is_sealed_and_open_water_is_not() {
        let w = walls(IVec3::new(0, -10, 0), IVec3::new(6, -4, 6), true);
        let b = find_basin(&w, IVec3::new(3, -8, 3), 5000).expect("room");
        assert_eq!((b.cells.len(), b.lip), (5 * 5 * 5, SEALED));
        assert!(find_basin(&w, IVec3::new(20, -8, 3), 5000).is_none());
    }

    #[test]
    fn walls_protect_up_to_their_lip() {
        let w = walls(IVec3::new(0, -10, 0), IVec3::new(6, 2, 6), false);
        let b = find_basin(&w, IVec3::new(3, -8, 3), 5000).expect("walled base");
        // The walls' top block is at 2, so water comes in over 3.
        assert_eq!(b.lip, 3);
        assert_eq!(b.cells.len(), 5 * 5 * 12);
        assert!(find_basin(&w, IVec3::new(3, 5, 3), 5000).is_none(), "above the walls is open");
    }

    #[test]
    fn a_hole_low_in_the_wall_opens_the_room() {
        let room = walls(IVec3::new(0, -10, 0), IVec3::new(6, -4, 6), true);
        let hole = IVec3::new(0, -7, 3);
        let w = |p: IVec3| if p == hole { Some(true) } else { room(p) };
        let b = find_basin(&w, IVec3::new(3, -9, 3), 5000).expect("the part below the hole");
        assert_eq!(b.lip, -7);
        assert!(find_basin(&w, IVec3::new(3, -6, 3), 5000).is_none());
    }

    #[test]
    fn water_fills_from_the_bottom_and_is_conserved() {
        let w = walls(IVec3::new(0, -10, 0), IVec3::new(6, -4, 6), true);
        let b = find_basin(&w, IVec3::new(3, -8, 3), 5000).unwrap();
        let mut k = Pocket::new(b.cells, b.lip);
        assert_eq!(k.add(30.0), 30.0);
        assert!((k.level - (-9.0 + 30.0 / 25.0)).abs() < 1e-9, "{}", k.level);
        assert!((k.volume() - 30.0).abs() < 1e-9);
        assert!((k.add(-50.0) + 30.0).abs() < 1e-9);
        assert_eq!(k.add(1e6), 125.0);
        let state = SeaState { enabled: true, level: 0.0, ..Default::default() };
        let mut sea = Sea { state, ..Default::default() };
        k.set_volume(0.0);
        sea.put(1, k);
        assert!(sea.surface(IVec3::new(3, -8, 3)) <= -9.0, "dry inside");
        assert_eq!(sea.surface(IVec3::new(9, -8, 3)), 0.0);
    }

    #[test]
    fn only_closing_a_gap_needs_a_search() {
        let room = walls(IVec3::new(0, -10, 0), IVec3::new(6, -4, 6), true);
        let gap = IVec3::new(0, -7, 3);
        // The room with the gap still open, then plugged at `gap`.
        assert!(!still_connected(&room, gap));
        // A lone block on the seabed changes nothing.
        let empty = |p: IVec3| Some(p.y >= -10);
        assert!(still_connected(&empty, IVec3::new(3, -10, 3)));
    }

    #[test]
    fn the_drain_pulls_inwards() {
        let mut sea = Sea::default();
        sea.state.pull = 1.0;
        let near = sea.current(DVec3::new(20.0, 0.0, 0.0));
        let far = sea.current(DVec3::new(60.0, 0.0, 0.0));
        assert!(near.x < far.x && far.x < 0.0);
        assert_eq!(sea.current(DVec3::new(100.0, 0.0, 0.0)), DVec3::ZERO);
    }
}
