//! The land the islands were torn from, a thousand blocks below them. At
//! first it's the same sort of country as theirs, and as small. With distance
//! it grows, faster than they do, until its mountains are ten times as big.
//!
//! Nothing is ever stretched to get there. Hills are laid out at four sizes,
//! each with a noise and a scatter of its own, and the bigger ones come in one
//! after another on the way out. The small ones stay, though there are fewer
//! of them. Everything else is placed: cracks and lakes in small cells, and in
//! big ones what's rare.

use std::cell::RefCell;
use std::f64::consts::TAU;
use std::sync::{Arc, OnceLock};

use glam::{DVec2, DVec3, IVec2, IVec3, Vec3Swizzles as _};
use oc_core::blocks::*;
use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, local_index};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;

use crate::biome::Kind;
use crate::caves::{Caves, Hole};
use crate::growth::{self, Growth};
use crate::hash3;
use crate::islands::sketch::{SKETCH_SIDE, Sketch, coarsen, top_cell};
use crate::islands::{Gaps, NO_GAPS, Water, make_room, pile};
use crate::lodes::{self, Lode};
use crate::noise::{Simplex, hash2, lerp, smoothstep, splitmix64, unit};
use crate::relief::{Making, Relief};
use crate::stony::{Area, Crash};
use crate::boughs;
use crate::trees::{Tree, TreeKind};
use crate::way::Crack;

/// Nothing of it is above the first, nor hollow below the second.
pub const TOP: i32 = 500;
const DEEPEST: i32 = -420;
/// Mountains are held down softly from here up.
const HIGH: f64 = 360.0;
/// How high it lies at first, and how much lower far out, to leave room for
/// mountains under the islands.
const LEVEL: f64 = 8.0;
const SINKS: f64 = 116.0;

/// How many times bigger than at home hills are, for each of the sizes they
/// come in.
const SIZES: [f64; 4] = [1.0, 2.15, 4.64, 10.0];
/// Share of the land that hills of one size take up, before bigger ones come
/// in and after.
const HILLY: [f64; 2] = [0.3, 0.11];
const SANDY: f64 = 0.17;
/// How tall hills are, at the smallest size: small ones, usual ones, and the
/// rare giant.
const TALL: [f64; 3] = [14.0, 38.0, 60.0];
/// How fast the ways up rise, by size, and the cliffs.
const GENTLE: [f64; 4] = [0.66, 0.58, 0.52, 0.5];
const SHEER: f64 = 7.0;
/// How far a cliff's face shifts in and out with height.
const WANDER: f64 = 13.0;
/// Ledges: how strong they are, and how far one is above another.
const LEDGES: f64 = 0.85;
const STOREY: f64 = 13.0;
/// Rock over a gap is at least so thick.
const THIN: i32 = 5;

/// Relief is worked out in squares of so many points, and so many more all
/// round, whose hills reach in. Both are in points, 4 blocks apart at the
/// smallest size.
const NODE: i32 = 4;
const CORE: i32 = 128;
const ROUND: i32 = 48;
/// Beyond so many points in from its foot, a hill's shape is all its own.
const INSIDE: f64 = 10.0;
/// Rock is worked out in posts of so many points each.
const POST: i32 = 16;
const POST_CACHE: usize = 4096;

/// Sides of the cells that hold a crack or two and an odd hill, a small lake,
/// a great lake, and one of the rare things.
const CRACK_CELL: f64 = 330.0;
const LAKE_CELL: f64 = 250.0;
const GREAT_LAKE_CELL: f64 = 1500.0;
const RARE_CELL: f64 = 1050.0;
const LODE_CELL: f64 = 60.0;
const EMBER_CELL: f64 = 16.0;
const CONE_CELL: f64 = 44.0;
const TREE_CELL: i32 = 7;
/// Height of still water in the topmost cell that has any.
const FILL: f64 = 0.875;
/// In the deepest cracks the air is bad from so far below their brink.
const FOUL_FROM: f64 = 58.0;

const PAD: i32 = 1;
const PADDED: i32 = CHUNK_SIZE + 2 * PAD;

/// Things worked out once each, however many ask at the same time.
struct Kept<K, V> {
    all: Mutex<FxHashMap<K, Arc<OnceLock<V>>>>,
    room: usize,
}

impl<K: Copy + Eq + std::hash::Hash, V> Kept<K, V> {
    fn new(room: usize) -> Self {
        Self { all: Default::default(), room }
    }

    fn get(&self, key: K, make: impl FnOnce() -> V) -> Arc<OnceLock<V>> {
        let kept = {
            let mut all = self.all.lock();
            if !all.contains_key(&key) {
                make_room(&mut all, self.room);
            }
            Arc::clone(all.entry(key).or_default())
        };
        kept.get_or_init(make);
        kept
    }
}

/// How the land lies at a place, by how far out it is.
#[derive(Clone, Copy)]
struct Scale {
    /// How many times bigger than at home things are, and how far along that
    /// is, 0 to 1.
    size: f64,
    done: f64,
}

impl Scale {
    /// How much there is of the hills of each size.
    fn weights(self) -> [f64; 4] {
        std::array::from_fn(|i| if i == 0 { 1.0 } else { smoothstep(SIZES[i - 1], SIZES[i], self.size) })
    }

    /// What share of the land they take up.
    fn shares(self) -> [f64; 4] {
        let w = self.weights();
        std::array::from_fn(|i| lerp(HILLY[0], HILLY[1], w.get(i + 1).copied().unwrap_or(0.0)))
    }
}

#[derive(Clone, Copy, Debug)]
struct Lake {
    at: DVec2,
    radius: f64,
    /// The topmost cell with water in it.
    level: i32,
}

/// An odd hill, all spires and overhangs, with no way up but to dig one.
#[derive(Clone, Copy, Debug)]
struct Odd {
    at: DVec2,
    wide: f64,
    size: f64,
}

/// What there's one of in a long way.
#[derive(Clone, Debug)]
enum Rare {
    /// A crack so deep that it glows, with bad air in it.
    Abyss(Crack),
    /// Yellow crust and steaming cones.
    Vents { at: DVec2, wide: f64 },
    /// Where an island came down again.
    Crater { at: DVec2, wide: f64, id: u64 },
}

/// The cracks and odd hills of one cell.
#[derive(Default)]
struct Broken {
    cracks: Vec<Crack>,
    odd: Vec<Odd>,
}

/// Everything placed that may matter within some square.
struct Near {
    broken: Vec<Arc<OnceLock<Broken>>>,
    rare: Vec<Arc<OnceLock<Option<Rare>>>>,
    lakes: Vec<Lake>,
    tiles: Tiles,
}

/// The reliefs somebody has been using.
#[derive(Default)]
struct Tiles(RefCell<Vec<((usize, IVec2), Arc<OnceLock<Relief>>)>>);

/// The hills at a place, of all sizes together.
#[derive(Clone, Copy, Default)]
struct Hills {
    height: f64,
    /// How much of a cliff it is, 0 to 1, and of what size.
    sheer: f64,
    size: f64,
}

/// One column of the ground.
#[derive(Clone, Copy, Debug)]
struct Spot {
    top: i32,
    gaps: Gaps,
    water: Option<Water>,
    bank: bool,
    kind: Kind,
    /// Set where it isn't like the land round about.
    area: Option<Area>,
    /// The rock is dark below this, and the air bad.
    dark: i32,
    foul: i32,
    /// Nothing is hollow from here up, so that lakes keep their water.
    tight: i32,
}

impl Spot {
    fn gap(&self, y: i32) -> bool {
        self.gaps.iter().any(|g| (g.0..=g.1).contains(&y))
    }

    /// The top of the piece of rock at a height.
    fn surface(&self, y: i32) -> i32 {
        self.gaps.iter().filter(|g| g.0 <= g.1 && g.0 > y).map(|g| g.0 - 1).min().unwrap_or(self.top)
    }

    /// The highest cell with something in it.
    fn high(&self) -> i32 {
        self.water.map_or(self.top, |w| w.cell().max(self.top))
    }

    fn low(&self) -> i32 {
        self.gaps.iter().filter(|g| g.0 <= g.1).map(|g| g.0 - 1).min().unwrap_or(self.top).min(self.top)
    }
}

struct Column {
    spots: Vec<Spot>,
    lodes: Vec<Lode>,
    trees: Vec<Tree>,
    crash: Option<Crash>,
    high: i32,
}

impl Column {
    fn at(&self, lx: i32, lz: i32) -> &Spot {
        &self.spots[((lz + PAD) * PADDED + lx + PAD) as usize]
    }

    fn steps(&self, lx: i32, lz: i32) -> [i32; 4] {
        let top = self.at(lx, lz).top;
        [(1, 0), (0, 1), (-1, 0), (0, -1)].map(|(dx, dz)| self.at(lx + dx, lz + dz).top - top)
    }
}

/// The noise that rock is made of, up part of one line of points.
#[derive(Clone)]
struct Post {
    key: (u64, IVec3),
    v: [f32; POST as usize + 1],
}

thread_local! {
    static POSTS: RefCell<Vec<Option<Box<Post>>>> = RefCell::new(vec![None; POST_CACHE]);
}

pub struct Surface {
    seed: u64,
    growth: Growth,
    broad: Simplex,
    hills: Simplex,
    shape: Simplex,
    ridge: Simplex,
    detail: Simplex,
    forest: Simplex,
    /// Which level of noise a share of all places is above: for hills, and for
    /// sand.
    hilly: Vec<f64>,
    sandy: Vec<f64>,
    reliefs: Kept<(usize, IVec2), Relief>,
    broken: Kept<IVec2, Broken>,
    rare: Kept<IVec2, Option<Rare>>,
    lakes: Kept<(bool, IVec2), Option<Lake>>,
    columns: Kept<IVec2, Column>,
}

fn whole(p: DVec2) -> IVec2 {
    p.floor().as_ivec2()
}

fn middle(x: i32, z: i32) -> DVec2 {
    DVec2::new(x as f64 + 0.5, z as f64 + 0.5)
}

fn polar(angle: f64, r: f64) -> DVec2 {
    DVec2::from_angle(angle) * r
}

/// The cells of a size that lie within some way of a square.
fn cells(lo: DVec2, hi: DVec2, far: f64, size: f64) -> impl Iterator<Item = IVec2> {
    let (a, b) = (whole((lo - far) / size), whole((hi + far) / size));
    (a.y..=b.y).flat_map(move |z| (a.x..=b.x).map(move |x| IVec2::new(x, z)))
}

impl Surface {
    pub fn new(seed: u64) -> Self {
        let s = |k: u64| Simplex::new(splitmix64(seed ^ splitmix64(k + 300)));
        let mut w = Self {
            seed,
            growth: Growth::new(seed ^ 0x6D),
            broad: s(1),
            hills: s(2),
            shape: s(3),
            ridge: s(4),
            detail: s(5),
            forest: s(6),
            hilly: Vec::new(),
            sandy: Vec::new(),
            reliefs: Kept::new(512),
            broken: Kept::new(2048),
            rare: Kept::new(1024),
            lakes: Kept::new(2048),
            columns: Kept::new(2048),
        };
        let levels = |noise: &dyn Fn(DVec2) -> f64| {
            let mut all: Vec<f64> = (0..4000).map(|i| noise(polar(i as f64 * 2.4, (i as f64).sqrt() * 190.0))).collect();
            all.sort_by(|a, b| b.total_cmp(a));
            all.into_iter().step_by(40).collect()
        };
        (w.hilly, w.sandy) = (levels(&|p| w.hilliness(0, p)), levels(&|p| w.sandiness(Scale { size: 1.0, done: 0.0 }, p)));
        w
    }

    // -- how it lies ---------------------------------------------------------------

    fn scale(&self, p: DVec2) -> Scale {
        let size = self.growth.at(p, growth::GROUND);
        Scale { size, done: (size - 1.0) / (growth::GROUND - 1.0) }
    }

    fn level(levels: &[f64], share: f64) -> f64 {
        let at = (share * levels.len() as f64).clamp(0.0, levels.len() as f64 - 1.001);
        lerp(levels[at as usize], levels[at as usize + 1], at.fract())
    }

    /// The easy ground that everything else stands on.
    fn ground(&self, s: Scale, p: DVec2) -> f64 {
        let near = self.broad.fbm2(p.x / 640.0, p.y / 640.0, 2) * 11.0;
        let roll = (self.hills.fbm2(p.x / 120.0 + 40.0, p.y / 120.0, 2) * 6.0 + 2.5).max(0.0);
        let fine = self.detail.fbm2(p.x / 34.0, p.y / 34.0, 3) * 1.1;
        let far = if s.done > 0.0 { self.broad.fbm2(p.x / 5200.0 + 70.0, p.y / 5200.0, 2) * 58.0 + self.broad.fbm2(p.x / 700.0, p.y / 700.0 + 90.0, 2) * 26.0 } else { 0.0 };
        LEVEL - SINKS * s.done + near + roll + fine + far * s.done
    }

    fn hilliness(&self, i: usize, p: DVec2) -> f64 {
        let (q, off) = (p / SIZES[i], i as f64 * 370.0);
        self.hills.fbm2(q.x / 185.0 + off, q.y / 185.0 - off, 3) + self.detail.noise2(p.x / 33.0, p.y / 33.0 + 77.0) * 0.1 / SIZES[i].sqrt()
    }

    /// Whether hills of one size stand at a place: more than usual in some
    /// parts, and hardly any in others.
    fn past(&self, i: usize, p: DVec2) -> f64 {
        let q = p / (1200.0 * SIZES[i].sqrt());
        let often = 0.4 + 1.2 * smoothstep(-0.6, 0.6, self.broad.noise2(q.x + 30.0, q.y - 60.0));
        self.hilliness(i, p) - Self::level(&self.hilly, self.scale(p).shares()[i] * often)
    }

    fn sandiness(&self, s: Scale, p: DVec2) -> f64 {
        let (near, far) = (self.hills.fbm2(p.x / 330.0 + 200.0, p.y / 330.0, 2), self.hills.fbm2(p.x / 2300.0 + 500.0, p.y / 2300.0, 2));
        // As uneven halfway between the two as at either end.
        let both = lerp(near, far, s.done) / (s.done.powi(2) + (1.0 - s.done).powi(2)).sqrt();
        both + self.detail.noise2(p.x / 19.0 + 50.0, p.y / 19.0) * 0.08 + self.detail.noise2(p.x / 6.5 + 50.0, p.y / 6.5) * 0.04
    }

    /// The hills of one size over one square.
    fn relief(&self, i: usize, at: IVec2) -> Arc<OnceLock<Relief>> {
        self.reliefs.get((i, at), || {
            let k = SIZES[i];
            let node = Self::node(i);
            let whole = Relief::new(node, at * CORE - ROUND, CORE + 2 * ROUND + 1, k, &Making {
                hill: &|p| self.past(i, p) > 0.0,
                most: (INSIDE * node as f64) as f32,
                tall: &|p| {
                    let q = p / k;
                    let n = self.hills.noise2(q.x / 145.0 + 300.0, q.y / 145.0 + i as f64 * 90.0) * 0.5 + 0.5;
                    lerp(lerp(TALL[0], TALL[1], smoothstep(0.2, 0.5, n)), TALL[2], smoothstep(0.76, 0.96, n)) * k
                },
                gentle: &|p| {
                    let q = p / k;
                    GENTLE[i] + 0.1 * self.detail.noise2(q.x / 27.0 + 210.0, q.y / 27.0)
                },
                sheer: SHEER,
                facing: &|p| {
                    let q = p / k;
                    (self.shape.noise2(q.x / 290.0 + 730.0, q.y / 290.0) * TAU, 0.45 * self.shape.noise2(q.x / 48.0 + 410.0, q.y / 48.0))
                },
            });
            whole.within(at * CORE, CORE + 1)
        })
    }

    fn node(i: usize) -> i32 {
        (NODE as f64 * SIZES[i]).round() as i32
    }

    /// The hills of all sizes at a place.
    fn hills(&self, tiles: &Tiles, s: Scale, p: DVec2) -> Hills {
        // Straight lines between far points would show.
        let bend = DVec2::new(self.detail.noise2(p.x / 41.0, p.y / 41.0 + 410.0), self.detail.noise2(p.x / 41.0 + 410.0, p.y / 41.0)) * 7.0;
        let bend = bend + DVec2::new(self.detail.noise2(p.x / 9.0, p.y / 9.0 + 310.0), self.detail.noise2(p.x / 9.0 + 310.0, p.y / 9.0));
        let mut out = Hills::default();
        let mut sheers = 0.0;
        for (i, w) in s.weights().into_iter().enumerate().filter(|(_, w)| *w > 0.0) {
            let q = p + bend * (SIZES[i] / 5.0).clamp(0.2, 1.0);
            let at = whole(q / (Self::node(i) * CORE) as f64);
            let mut tiles = tiles.0.borrow_mut();
            let n = tiles.iter().position(|(k, _)| *k == (i, at)).unwrap_or_else(|| {
                tiles.push(((i, at), self.relief(i, at)));
                tiles.len() - 1
            });
            let relief = tiles[n].1.get().expect("just made");
            // Hills that are only coming in yet have no real cliffs.
            let sheer = relief.sheer(q) * smoothstep(0.25, 0.7, w);
            out.height += relief.at(q) * w;
            out.sheer = out.sheer.max(sheer);
            out.size += sheer * SIZES[i];
            sheers += sheer;
        }
        out.size = if sheers > 0.0 { out.size / sheers } else { 1.0 };
        out
    }

    /// Holds the highest mountains down under the islands.
    fn held(y: f64) -> f64 {
        let room = TOP as f64 - 30.0 - HIGH;
        if y > HIGH { HIGH + room * (1.0 - (-(y - HIGH) / room).exp()) } else { y }
    }

    // -- what's placed on it ---------------------------------------------------------

    fn luck(&self, salt: u64, c: IVec2) -> impl Fn(u64) -> f64 + use<> {
        let h = hash2(self.seed ^ salt, c.x, c.y);
        move |k| unit(splitmix64(h ^ splitmix64(k)))
    }

    fn rare(&self, c: IVec2) -> Arc<OnceLock<Option<Rare>>> {
        self.rare.get(c, || {
            let u = self.luck(0x4A4E, c);
            // They keep off each other, and leave room between.
            let at = (c.as_dvec2() + 0.62 * DVec2::new(u(1) - 0.5, u(2) - 0.5)) * RARE_CELL;
            // One of each lies near where you first come down.
            let turn = (splitmix64(self.seed ^ 0x4A4F) % 8) as usize;
            let ring = [(1, 0), (1, 1), (0, 1), (-1, 1), (-1, 0), (-1, -1), (0, -1), (1, -1)].iter().position(|p| *p == (c.x, c.y));
            let what = match ring {
                _ if c == IVec2::ZERO => return None,
                Some(i) => [0, 1, 2, 0, 1, 3, 1, 0][(i + turn) % 8],
                None => match u(3) {
                    k if k < 0.14 => 0,
                    k if k < 0.36 => 1,
                    k if k < 0.42 => 2,
                    _ => 3,
                },
            };
            let size = self.scale(at).size;
            match what {
                0 => Some(Rare::Vents { at, wide: lerp(70.0, 120.0, u(4)) * size.powf(0.4) }),
                1 => {
                    let k = size.powf(0.35);
                    let (long, half, deep) = (lerp(430.0, 560.0, u(4)) * k, lerp(15.0, 21.0, u(5)) * k, lerp(104.0, 128.0, u(6)) * k.powf(0.5));
                    (0..8).find_map(|i| {
                        let (way, salt) = (u(10 + i) * TAU, u(20 + i) * 900.0);
                        Crack::new(&self.shape, salt, at - polar(way, long * 0.42), way, long, half, deep, |_, _| Some(f64::MAX))
                    })
                    .map(Rare::Abyss)
                }
                2 => Some(Rare::Crater { at, wide: 66.0 + 20.0 * u(4), id: hash2(self.seed ^ 0x517E, c.x, c.y) }),
                _ => None,
            }
        })
    }

    /// How far off the nearest edge of anything rare is, about.
    fn off_rare(rare: &[Arc<OnceLock<Option<Rare>>>], p: DVec2) -> f64 {
        let off = |r: &Rare| match r {
            Rare::Abyss(c) => c.points().step_by(10).map(|(q, wide)| q.distance(p) - wide).fold(f64::MAX, f64::min),
            Rare::Vents { at, wide } => at.distance(p) - wide * 1.2,
            Rare::Crater { at, wide, .. } => at.distance(p) - wide * 1.6,
        };
        rare.iter().filter_map(|r| r.get()?.as_ref()).map(off).fold(f64::MAX, f64::min)
    }

    fn rare_near(&self, lo: DVec2, hi: DVec2, far: f64) -> Vec<Arc<OnceLock<Option<Rare>>>> {
        // Cells lie about their middles, and an abyss is as long as one.
        cells(lo + RARE_CELL / 2.0, hi + RARE_CELL / 2.0, far + 780.0, RARE_CELL).map(|c| self.rare(c)).filter(|r| r.get().is_some_and(Option::is_some)).collect()
    }

    fn broken(&self, c: IVec2) -> Arc<OnceLock<Broken>> {
        self.broken.get(c, || {
            let u = self.luck(0xC4AC, c);
            let mut out = Broken::default();
            let corner = c.as_dvec2() * CRACK_CELL;
            let size = self.scale(corner + CRACK_CELL / 2.0).size;
            let rare = self.rare_near(corner, corner + CRACK_CELL, 0.0);
            let allowed = |p: DVec2, wide: f64| (Self::off_rare(&rare, p) > wide + 12.0 && p.length() > 24.0).then_some(f64::MAX);
            // Far out there's a longer way between them.
            if u(0) < lerp(0.62, 0.4, ((size - 1.0) / 4.0).min(1.0)) {
                let k = lerp(0.55, 1.25, u(1)) * size.powf(0.3);
                out.cracks.extend((0..6).find_map(|i| {
                    let start = corner + DVec2::new(u(10 + i), u(20 + i)) * CRACK_CELL;
                    Crack::new(&self.shape, u(30 + i) * 900.0, start, u(40 + i) * TAU, 200.0 * k, 5.0 + 4.5 * k, 52.0 * k, allowed)
                }));
            }
            if u(2) < 0.16 {
                // The odd hill among the others.
                let k = lerp(1.0, size.sqrt(), u(3));
                let place = |i: u64| corner + DVec2::new(u(100 + i), u(200 + i)) * CRACK_CELL;
                let at = (0..30).map(place).find(|p| self.past(0, *p) > 0.05 && Self::off_rare(&rare, *p) > 50.0 * k);
                out.odd.extend(at.map(|at| Odd { at, wide: lerp(28.0, 42.0, u(4)) * k, size: k }));
            }
            out
        })
    }

    /// How far a crack or an odd hill can be from the cell it belongs to.
    const FAR_BROKEN: f64 = 620.0;

    fn broken_near(&self, lo: DVec2, hi: DVec2) -> Vec<Arc<OnceLock<Broken>>> {
        let meets = |b: &Broken| b.cracks.iter().any(|c| c.meets(lo, hi)) || b.odd.iter().any(|o| o.at.distance(o.at.clamp(lo, hi)) < o.wide + 14.0 * o.size);
        cells(lo, hi, Self::FAR_BROKEN * 0.8, CRACK_CELL).map(|c| self.broken(c)).filter(|b| b.get().is_some_and(meets)).collect()
    }

    /// The lake of one cell, small or great: on level ground, if it can under
    /// a cliff.
    fn lake(&self, great: bool, c: IVec2) -> Option<Lake> {
        *self
            .lakes
            .get((great, c), || {
                let u = self.luck(if great { 0x1A4F } else { 0x1A4E }, c);
                let cell = if great { GREAT_LAKE_CELL } else { LAKE_CELL };
                let corner = c.as_dvec2() * cell;
                let s = self.scale(corner + cell / 2.0);
                let radius = if great {
                    if s.size < 2.5 || u(0) > 0.75 {
                        return None;
                    }
                    lerp(32.0, 120.0, u(1).powf(1.4)) * smoothstep(1.0, 8.0, s.size).max(0.5)
                } else {
                    if u(0) > 0.66 {
                        return None;
                    }
                    lerp(6.0, 19.0, u(1).powf(1.4)) * s.size.powf(0.2)
                };
                let out = radius * 1.7 + 40.0;
                let (lo, hi) = (corner - out, corner + cell + out);
                let (rare, broken, tiles) = (self.rare_near(lo, hi, 0.0), self.broken_near(lo, hi), Tiles::default());
                let greats: Vec<Lake> = if great { Vec::new() } else { cells(lo, hi, 220.0, GREAT_LAKE_CELL).filter_map(|c| self.lake(true, c)).collect() };
                let hills = |p: DVec2| self.hills(&tiles, self.scale(p), p);
                let clear = |p: DVec2| {
                    let from = radius + 14.0;
                    let round = (0..16).map(|i| p + polar(i as f64 * TAU / 16.0, if i % 3 == 0 { radius * 0.5 } else { radius + 7.0 }));
                    p.length() > radius + 30.0
                        && greats.iter().all(|l| l.at.distance(p) > l.radius * 1.3 + from + 10.0)
                        && Self::off_rare(&rare, p) > from
                        && broken.iter().filter_map(|b| b.get()).all(|b| b.odd.iter().all(|o| o.at.distance(p) > o.wide + from) && b.cracks.iter().all(|c| c.points().step_by(6).all(|(q, wide)| q.distance(p) > wide + from)))
                        && round.chain([p]).all(|q| hills(q).height <= 0.0)
                };
                let walled = |p: DVec2| (0..16).filter(|i| hills(p + polar(*i as f64 * TAU / 16.0, radius + 15.0)).sheer > 0.3).count();
                let places = (0..26).map(|i| corner + DVec2::new(u(10 + i), u(50 + i)) * cell).filter(|p| clear(*p));
                let at = places.max_by_key(|p| walled(*p).min(7))?;
                // Level with the lowest ground round it.
                let around = (0..24).map(|i| at + polar(i as f64 * TAU / 24.0, radius + 3.0)).map(|q| self.ground(self.scale(q), q)).fold(f64::MAX, f64::min);
                Some(Lake { at, radius, level: around.floor() as i32 - 1 })
            })
            .get()
            .expect("just made")
    }

    fn near(&self, lo: DVec2, hi: DVec2) -> Near {
        let reach = |l: &Lake| l.at.distance(l.at.clamp(lo, hi)) < l.radius * 1.5 + 12.0;
        let small = cells(lo, hi, 60.0, LAKE_CELL).filter_map(|c| self.lake(false, c));
        let great = cells(lo, hi, 200.0, GREAT_LAKE_CELL).filter_map(|c| self.lake(true, c));
        Near { broken: self.broken_near(lo, hi), rare: self.rare_near(lo, hi, 0.0), lakes: small.chain(great).filter(reach).collect(), tiles: Tiles::default() }
    }

    /// How far from the middle of a lake a point counts as: more than it is,
    /// so that the water keeps within its radius, and unevenly.
    fn off_lake(&self, l: &Lake, p: DVec2) -> f64 {
        let (q, r) = (p - l.at, l.radius);
        let own = self.shape.noise2(r * 9.7, l.at.x / 77.0);
        let along = DVec2::from_angle(own * TAU);
        let long = DVec2::new(q.dot(along), q.dot(along.perp()) * (1.35 + own * 0.35));
        let coves = self.shape.noise2(p.x / (r * 0.8), p.y / (r * 0.8)) + 0.55;
        let rough = self.detail.noise2(p.x / 4.5, p.y / 4.5).max(-0.3) * 0.8 + if r > 24.0 { self.detail.noise2(p.x / 21.0, p.y / 21.0).max(-0.2) * 7.0 } else { 0.0 };
        long.length() + (coves.max(0.0) * r * 0.27 + rough) * smoothstep(0.1, 0.5, q.length() / r)
    }

    /// Points strewn one to a cell, near enough to matter: where, how far
    /// off, and some luck of their own.
    fn strewn(&self, p: DVec2, size: f64, salt: u64) -> impl Iterator<Item = (DVec2, f64, u64)> {
        let c = whole(p / size);
        let seed = self.seed ^ salt;
        (0..9).map(move |i| {
            let at = c + IVec2::new(i % 3 - 1, i / 3 - 1);
            let h = hash2(seed, at.x, at.y);
            let q = (at.as_dvec2() + 0.2 + 0.6 * DVec2::new(unit(splitmix64(h)), unit(splitmix64(h ^ 1)))) * size;
            (q, q.distance(p), splitmix64(h ^ 2))
        })
    }

    /// Where a steaming cone stands, if one is over this place, and how far
    /// from its middle that is, as a share of its radius.
    fn cone(&self, p: DVec2) -> Option<(f64, f64)> {
        self.strewn(p, CONE_CELL, 0xC0E).filter(|(_, _, h)| unit(*h) < 0.62).find_map(|(_, d, h)| {
            let k = unit(splitmix64(h));
            let r = 6.5 + 6.5 * k;
            (d < r).then_some((d / r, 5.0 + 11.0 * k))
        })
    }

    /// How much of the ground at a place is a field of vents, or a crater.
    fn special(&self, near: &Near, p: DVec2) -> Option<(Area, f64)> {
        near.rare.iter().filter_map(|r| r.get()?.as_ref()).find_map(|r| {
            let rough = |wide: f64| (self.shape.noise2(p.x / 95.0 + 40.0, p.y / 95.0) * 0.42 + self.shape.noise2(p.x / 34.0 + 90.0, p.y / 34.0) * 0.14) * wide + self.detail.noise2(p.x / 8.0, p.y / 8.0) * 3.0;
            let (area, share) = match r {
                Rare::Abyss(_) => return None,
                Rare::Vents { at, wide } => (Area::Vents, smoothstep(*wide, wide - 24.0, p.distance(*at) + rough(*wide))),
                Rare::Crater { at, wide, .. } => (Area::Crater, smoothstep(wide * 1.55, wide * 1.1, p.distance(*at) + rough(20.0))),
            };
            (share > 0.0).then_some((area, share))
        })
    }

    // -- rock ------------------------------------------------------------------------

    /// How solid the rock is, about -1 to 1, up a post of points.
    fn post(&self, at: IVec3) -> [f32; POST as usize + 1] {
        let key = (self.seed, at);
        let slot = hash3(self.seed, at.x, at.y, at.z) as usize % POST_CACHE;
        POSTS.with_borrow_mut(|posts| {
            if let Some(p) = posts[slot].as_ref().filter(|p| p.key == key) {
                return p.v;
            }
            let (x, z) = ((at.x * NODE) as f64, (at.z * NODE) as f64);
            let solid = |y: f64, k: f64| {
                let of = |n: &Simplex, wide: f64, high: f64, off: f64| n.noise3(x / (wide * k) + off, y / (high * k), z / (wide * k) - off);
                let pick = smoothstep(-0.22, 0.22, of(&self.shape, 58.0, 120.0, 20.0) + 0.05);
                let smooth = if pick < 1.0 { of(&self.ridge, 84.0, 44.0, 0.0) * 0.65 + of(&self.ridge, 42.0, 24.0, 7.0) * 0.35 } else { 0.0 };
                let rough = if pick > 0.0 { of(&self.ridge, 60.0, 30.0, 31.0) * 0.52 + of(&self.ridge, 29.0, 17.0, 43.0) * 0.34 + of(&self.ridge, 14.0, 11.0, 55.0) * 0.14 } else { 0.0 };
                lerp(smooth, rough, pick)
            };
            // Great faces are broken up by great shapes, and by as much small
            // as anywhere.
            let great = smoothstep(1.3, 4.0, self.scale(DVec2::new(x, z)).size);
            let v = std::array::from_fn(|i| {
                let y = ((at.y * POST + i as i32) * NODE) as f64;
                (solid(y, 1.0) * lerp(1.0, 0.5, great) + if great > 0.0 { 0.75 * great * solid(y + 9000.0, 5.0) } else { 0.0 }) as f32
            });
            posts[slot] = Some(Box::new(Post { key, v }));
            v
        })
    }

    /// The rock at a column: its top, and the gaps in it. `h` is the easy
    /// ground there, and `wild` how freely anything may rise from it.
    fn rise(&self, near: &Near, s: Scale, p: DVec2, h: f64, wild: f64, holds: bool) -> (i32, Gaps, Option<f64>) {
        let floor = h.floor() as i32;
        let relief = |q: DVec2| Self::held(h + self.hills(&near.tiles, s, q).height * wild) - h;
        let here = self.hills(&near.tiles, s, p);
        let (sheer, size) = (here.sheer * wild, here.size);
        let rises = Self::held(h + here.height * wild) - h;

        // Cracks: the ordinary ones, and an abyss.
        let mut cleft: Option<(f64, bool)> = None;
        if !holds {
            let rough = || self.detail.noise2(p.x / 15.0, p.y / 15.0 - 20.0) * 1.9 + self.detail.noise2(p.x / 5.0, p.y / 5.0 - 40.0);
            let deep = near.broken.iter().filter_map(|b| b.get()).flat_map(|b| &b.cracks).filter_map(|c| c.at(p, rough())).max_by(f64::total_cmp);
            let spanned = || self.detail.noise2(p.x / 24.0 + 15.0, p.y / 24.0) > 0.62;
            cleft = deep.map(|d| (d, spanned()));
        }
        let abyss = near.rare.iter().filter_map(|r| r.get()?.as_ref()).find_map(|r| match r {
            Rare::Abyss(c) if !holds => c.at(p, self.detail.noise2(p.x / 19.0, p.y / 19.0) * 3.0 + self.detail.noise2(p.x / 6.0, p.y / 6.0)),
            _ => None,
        });
        if let Some(d) = abyss {
            cleft = Some((d.max(cleft.map_or(0.0, |c| c.0)), false));
        }

        // The odd hill, if one is near.
        let mut odd = (0.0, 1.0);
        for o in near.broken.iter().filter_map(|b| b.get()).flat_map(|b| &b.odd) {
            let k = o.size;
            if p.distance_squared(o.at) < (o.wide + 12.0 * k).powi(2) {
                let there = smoothstep(o.wide, o.wide - 9.0 * k, p.distance(o.at) + self.shape.noise2(p.x / (21.0 * k), p.y / (21.0 * k) + 90.0) * 9.0 * k) * wild;
                odd = if there > odd.0 { (there, k) } else { odd };
            }
        }
        let (odd, big) = odd;
        let spire = if odd > 0.0 { rises.max(40.0 * big) * 1.15 } else { 0.0 };

        let carved = odd > 0.0 || sheer > 0.0;
        if !carved && cleft.is_none() {
            return ((h + rises).ceil() as i32 - 1, NO_GAPS, abyss);
        }
        // Which way is up, and how far a cliff's face wanders that way: how
        // high the land is some way to either side.
        let mut faces = [rises; 9];
        if sheer > 0.0 {
            let far = 6.0 * size;
            let up = |d: DVec2| relief(p + d * far) - relief(p - d * far);
            let into = DVec2::new(up(DVec2::X), up(DVec2::Y)).normalize_or_zero() * WANDER * size.powf(0.7) * sheer;
            // The brow of a cliff is level with the land behind it, never a
            // wall in front of it.
            let down = 0.72 * into.length();
            faces = std::array::from_fn(|i| {
                let t = i as f64 / 4.0 - 1.0;
                relief(p + into * t) - down * t.max(0.0)
            });
        }
        let edge = 4.0 * sheer * size.sqrt();
        let most = faces.iter().copied().fold(rises, f64::max).max(spire);
        let least = faces.iter().copied().fold(rises, f64::min) - edge;
        let hi = ((h + most * 1.1 + 16.0) as i32).min(TOP - 18);
        // Below this there's nothing to cut out.
        let lo = if odd > 0.0 { floor - 17 } else { ((h + least) as i32 - 16).max(floor - 17) };
        let lo = cleft.map_or(lo, |(deep, _)| lo.min(floor - deep as i32 - 3));

        let (x, z) = (p.x.floor() as i32, p.y.floor() as i32);
        let g = IVec2::new(x.div_euclid(NODE), z.div_euclid(NODE));
        let (fx, fz) = (x.rem_euclid(NODE) as f32 / NODE as f32, z.rem_euclid(NODE) as f32 / NODE as f32);
        let mut rock: Vec<f32> = Vec::new();
        let first = lo.div_euclid(NODE * POST);
        if carved {
            for part in first..=hi.div_euclid(NODE * POST) {
                let [a, b, c, d] = [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(dx, dz)| self.post(IVec3::new(g.x + dx, part, g.y + dz)));
                rock.extend((0..POST as usize).map(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fz) + (c[i] * (1.0 - fx) + d[i] * fx) * fz));
                if part == hi.div_euclid(NODE * POST) {
                    let i = POST as usize;
                    rock.push((a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fz) + (c[i] * (1.0 - fx) + d[i] * fx) * fz);
                }
            }
        }
        let body = if odd > 0.0 { self.hills.fbm2(p.x / (86.0 * big) + 610.0, p.y / (86.0 * big), 2) } else { 0.0 };
        let lean = (4.0 + spire * 0.2).min(15.0 * big);
        let ledge = LEDGES * sheer.max(odd) * smoothstep(-0.35, 0.3, self.detail.noise2(p.x / 80.0 + 33.0, p.y / 80.0));
        let shift = self.hills.noise2(p.x / 170.0, p.y / 170.0 + 500.0) * 2.0;
        let often = TAU / STOREY;
        let (mut top, mut gaps) = pile(hi, lo, |y| {
            let up = y as f64 - h;
            if let Some((deep, spanned)) = cleft
                && up > -deep
                && !(spanned && (floor - 4..=floor).contains(&y))
            {
                return false;
            }
            if !carved || holds && up <= 0.0 || up < -16.0 {
                return up <= rises.max(0.0);
            }
            let at = y - first * NODE * POST;
            let (i, f) = ((at / NODE) as usize, (at % NODE) as f32 / NODE as f32);
            let n = (rock[i] * (1.0 - f) + rock[i + 1] * f) as f64;
            let up = if up < 0.0 { up * 4.0 } else { up + ledge * ((up * often + shift).sin() + 1.0) / often };
            let rock = if sheer > 0.0 {
                let t = (n * 1.7).clamp(-1.0, 1.0) * 4.0 + 4.0;
                let i = (t as usize).min(7);
                let face = lerp(faces[i], faces[i + 1], t - i as f64) - n.abs() * edge;
                lerp(rises, face, smoothstep(0.0, 0.3, sheer))
            } else {
                rises
            };
            if odd <= 0.0 {
                return rock > up;
            }
            let mass = (smoothstep(-0.7, -0.05, body + n * 0.42) + 0.1) * spire;
            lerp(rock, mass + n * lean, odd) > up
        });
        // No crumbs left hanging, nor lips too thin to stand on.
        while gaps[0].0 <= gaps[0].1 && top - gaps[0].1 < THIN {
            top = gaps[0].0 - 1;
            gaps = [gaps[1], gaps[2], NO_GAPS[0]];
        }
        (top, gaps, abyss)
    }

    fn spot(&self, near: &Near, x: i32, z: i32) -> Spot {
        let p = middle(x, z);
        let s = self.scale(p);
        let mut h = self.ground(s, p);
        let easy = h;
        let mut wild = 1.0;
        let special = self.special(near, p);
        if let Some((area, share)) = special {
            wild = 1.0 - share;
            if area == Area::Vents {
                // Shallow pans, each a step below the last.
                let pan = (self.broad.fbm2(p.x / 120.0, p.y / 120.0, 2) * 4.5).round() * 2.0;
                let cone = self.cone(p).map_or(0.0, |(d, tall)| if d < 0.3 { tall * 0.55 } else { tall * (1.0 - d).powf(0.85) });
                h = lerp(h, h.min(easy) - 3.0 + pan + cone, share);
            } else if let Some((at, r)) = near.rare.iter().find_map(|r| match r.get()?.as_ref()? {
                Rare::Crater { at, wide, .. } if at.distance(p) < wide * 1.8 => Some((*at, *wide)),
                _ => None,
            }) {
                let d = p.distance(at) + self.detail.noise2(p.x / 19.0, p.y / 19.0) * 4.0;
                let rays = 1.0 + self.detail.noise2(p.x / 13.0, p.y / 13.0) * 0.4;
                let rim = 17.0 * rays * (-((d - r) / if d < r { 9.0 } else { 20.0 }).powi(2)).exp();
                let bowl = 34.0 * (1.0 - (d / r).powi(2)).clamp(0.0, 1.0).powf(0.7);
                h += (rim - bowl) * share;
            }
        }
        let (mut water, mut bank, mut holds, mut tight) = (None, false, false, i32::MAX);
        for l in &near.lakes {
            let d = self.off_lake(l, p);
            let ragged = self.shape.noise2(p.x / 9.0 + 12.0, p.y / 9.0);
            let wide = (l.radius / 20.0).max(1.0);
            let brim = (6.0 + ragged * 3.0) * wide;
            if d < l.radius + brim {
                h = lerp(l.level as f64 + 1.0, h, smoothstep(l.radius, l.radius + brim, d));
                let deep = 7.0 * (l.radius / 16.0).max(1.0).powf(0.55);
                holds = true;
                tight = tight.min(l.level - deep as i32 - 5);
                wild *= smoothstep(l.radius, l.radius + 6.0, d);
                if d < l.radius {
                    h = l.level as f64 - 1.0 - (1.0 - (d / l.radius).powi(2)) * deep;
                    water = Some(Water { top: l.level as f64 + FILL, river: false });
                } else {
                    bank = d < l.radius + (3.0 + ragged * 2.0) * wide.sqrt() && h < l.level as f64 + 2.2;
                }
            }
        }
        let (top, gaps, abyss) = if water.is_some() || bank { (h.floor() as i32, NO_GAPS, None) } else { self.rise(near, s, p, h, wild, holds) };
        let kind = if self.sandiness(s, p) > Self::level(&self.sandy, SANDY) {
            Kind::Sands
        } else if top as f64 > h + 3.0 {
            Kind::Hills
        } else {
            Kind::Plains
        };
        // One ground gives way to another block by block.
        let area = special.filter(|(_, share)| *share > 0.25 + 0.5 * unit(hash2(self.seed ^ 0xD17, x, z))).map(|(a, _)| a).or(abyss.map(|_| Area::Cracks));
        let foul = if abyss.is_some() { (easy - FOUL_FROM) as i32 } else { i32::MIN };
        Spot { top, gaps, water, bank, kind, area, dark: easy as i32 - 46, foul, tight }
    }

    fn one<T>(&self, x: i32, z: i32, of: impl FnOnce(&Near) -> T) -> T {
        let p = middle(x, z);
        of(&self.near(p - 1.0, p + 1.0))
    }

    /// The highest block of the ground itself.
    pub fn height(&self, x: i32, z: i32) -> i32 {
        self.one(x, z, |near| self.spot(near, x, z).top)
    }

    /// The highest block of all in a column of chunks, at the most.
    pub fn max_y(&self, at: IVec2) -> i32 {
        self.column(at).get().expect("just made").high
    }

    /// How much the few places that aren't like the rest have to do with one,
    /// in the order of `Area::ALL`.
    pub fn shares(&self, p: DVec2) -> [f64; 6] {
        let near = self.near(p - 1.0, p + 1.0);
        let mut out = [0.0; 6];
        if let Some((area, share)) = self.special(&near, p) {
            out[area as usize] = share;
        }
        for r in &near.rare {
            if let Some(Some(Rare::Abyss(c))) = r.get() {
                out[Area::Cracks as usize] = c.at(p, -14.0).map_or(0.0, |d| (d / 30.0).min(1.0));
            }
        }
        out
    }

    /// Somewhere to stand in the nearest place of a kind.
    pub fn find(&self, area: Area, from: DVec2) -> Option<DVec3> {
        let c = whole((from + RARE_CELL / 2.0) / RARE_CELL);
        let all = (-5..=5).flat_map(|z| (-5..=5).map(move |x| c + IVec2::new(x, z))).filter_map(|c| match (self.rare(c).get()?.as_ref()?, area) {
            (Rare::Vents { at, .. }, Area::Vents) => Some(*at),
            (Rare::Crater { at, wide, .. }, Area::Crater) => Some(*at + wide * 0.7),
            (Rare::Abyss(c), Area::Cracks) => {
                // On its brink, halfway along.
                let line: Vec<_> = c.points().collect();
                let (a, b) = (line[line.len() / 2], line[line.len() / 2 + 1]);
                let out = (b.0 - a.0).perp().normalize_or_zero();
                let y = |p: DVec2| self.height(whole(p).x, whole(p).y);
                // Where it's level, and well above the floor.
                let firm = |p: &DVec2| y(*p) > y(a.0) + 40 && [out, -out, out.perp(), -out.perp()].iter().all(|d| (y(*p + *d * 2.0) - y(*p)).abs() <= 1);
                (3..40).flat_map(|i| [out, -out].map(|d| a.0 + d * (a.1 + i as f64))).find(firm)
            }
            _ => None,
        });
        let at = all.min_by(|a, b| a.distance(from).total_cmp(&b.distance(from)))?;
        let c = whole(at);
        Some(DVec3::new(c.x as f64 + 0.5, self.height(c.x, c.y) as f64 + 2.0, c.y as f64 + 0.5))
    }

    // -- what's in it ----------------------------------------------------------------

    /// About how high the land is, for finding cliffs.
    fn bulk(&self, tiles: &Tiles, p: DVec2) -> f64 {
        let s = self.scale(p);
        Self::held(self.ground(s, p) + self.hills(tiles, s, p).height)
    }

    fn lodes_in(&self, near: &Near, lo: DVec2, hi: DVec2, embers: bool) -> Vec<Lode> {
        let mut out: Vec<Lode> = cells(lo, hi, 14.0, LODE_CELL).filter_map(|c| self.lode(near, c)).collect();
        if embers {
            for r in &near.rare {
                if let Some(Some(Rare::Abyss(a))) = r.get() {
                    out.extend(cells(lo, hi, 5.0, EMBER_CELL).filter_map(|c| self.embers(a, c)));
                }
            }
        }
        out.retain(|l| l.is_over(lo, hi));
        out
    }

    /// Ore in one cell. It breaks the surface, so that it can be found: copper
    /// in the face of a cliff if there's one, and else iron.
    fn lode(&self, near: &Near, c: IVec2) -> Option<Lode> {
        let u = self.luck(0x10DE5, c);
        let point = |i: u64| (c.as_dvec2() + 0.12 + 0.76 * DVec2::new(u(i * 2 + 10), u(i * 2 + 11))) * LODE_CELL;
        let bulk = |p: DVec2| self.bulk(&near.tiles, p);
        if u(0) < 0.5 {
            let drop = |p: DVec2| {
                let y = [DVec2::X, DVec2::NEG_X, DVec2::Y, DVec2::NEG_Y].map(|d| bulk(p + d * 3.0));
                let (lo, hi) = (y.iter().copied().fold(f64::MAX, f64::min), y.iter().copied().fold(f64::MIN, f64::max));
                (hi - lo, lerp(lo, hi, 0.6))
            };
            let (at, (steep, y)) = (0..12).map(|i| (point(i), drop(point(i)))).max_by(|a, b| a.1.0.total_cmp(&b.1.0))?;
            if steep > 12.0 {
                return Some(Lode::copper(at.extend(y).xzy(), DVec3::splat(3.6 + 1.3 * u(1))));
            }
        }
        let p = point(0);
        let size = DVec3::new(4.6, 3.6, 4.6) + 1.3 * u(1);
        // Some parts have a lot of it, and others hardly any.
        let often = 0.07 + 0.42 * smoothstep(0.05, 0.6, self.broad.fbm2(p.x / 420.0 + 330.0, p.y / 420.0, 2));
        (u(2) < often).then(|| Lode::iron(p.extend(bulk(p) - 0.6).xzy(), size, 0.64))
    }

    /// Emberstone in the lower walls of an abyss.
    fn embers(&self, abyss: &Crack, c: IVec2) -> Option<Lode> {
        let u = self.luck(0xE3BE2, c);
        (0..8).find_map(|i| {
            let p = (c.as_dvec2() + DVec2::new(u(i * 2 + 1), u(i * 2 + 2))) * EMBER_CELL;
            let deep = abyss.at(p, 0.0).filter(|d| *d > 62.0)?;
            // In the wall, not out on the floor.
            let wall = [DVec2::X, DVec2::NEG_X, DVec2::Y, DVec2::NEG_Y].iter().any(|d| abyss.at(p + *d * 4.0, 0.0).is_none_or(|o| o < deep - 8.0));
            let y = self.ground(self.scale(p), p) - deep + 1.5;
            wall.then(|| Lode { at: p.extend(y).xzy(), size: DVec3::splat(1.7 + 1.1 * u(20)), ore: EMBERSTONE, stain: DEEPSTONE, rich: 0.8, runs: 1.0 })
        })
    }

    /// The cones that steam in a square: the middle of each one's mouth.
    pub fn steam_in(&self, lo: DVec2, hi: DVec2) -> Vec<DVec3> {
        let fields: Vec<(DVec2, f64)> = self.rare_near(lo, hi, 0.0).iter().filter_map(|r| if let Some(Some(Rare::Vents { at, wide })) = r.get() { Some((*at, *wide)) } else { None }).collect();
        let near = fields.iter().flat_map(|(at, wide)| cells(at - *wide, at + *wide, 0.0, CONE_CELL)).collect::<Vec<_>>();
        near.into_iter()
            .filter_map(|c| self.strewn((c.as_dvec2() + 0.5) * CONE_CELL, CONE_CELL, 0xC0E).nth(4).filter(|(_, _, h)| unit(*h) < 0.62))
            .filter(|(q, ..)| q.cmpge(lo).all() && q.cmple(hi).all() && self.shares(*q)[Area::Vents as usize] > 0.8)
            .map(|(q, ..)| {
                let c = whole(q);
                DVec3::new(q.x, self.height(c.x, c.y) as f64 + 1.0, q.y)
            })
            .collect()
    }

    /// The island that came down near a place, if one did.
    fn crash(&self, near: &Near, lo: DVec2, hi: DVec2) -> Option<Crash> {
        near.rare.iter().find_map(|r| match r.get()?.as_ref()? {
            Rare::Crater { at, wide, id } if at.distance(at.clamp(lo, hi)) < Crash::REACH => {
                let ground = |p: DVec2| {
                    let c = whole(p);
                    self.height(c.x, c.y)
                };
                Some(Crash::new(*at, *wide, *id, ground))
            }
            _ => None,
        })
    }

    /// The chest in the fallen tower near a place, if there is one.
    pub fn old_chest(&self, at: DVec2) -> Option<IVec3> {
        let (lo, hi) = (at - 60.0, at + 60.0);
        self.crash(&self.near(lo, hi), lo, hi).map(|c| c.chest())
    }

    /// Whether what stands at `p` is the chest in a fallen tower.
    pub fn is_old_chest(&self, p: IVec3) -> bool {
        let at = middle(p.x, p.z);
        self.crash(&self.near(at, at), at, at).is_some_and(|c| c.chest() == p)
    }

    fn column(&self, at: IVec2) -> Arc<OnceLock<Column>> {
        self.columns.get(at, || {
            let o = at * CHUNK_SIZE;
            let (lo, hi) = (o.as_dvec2(), o.as_dvec2() + CHUNK_SIZE as f64);
            // As far as trees lean in from.
            let near = self.near(lo - 24.0, hi + 24.0);
            let across = -PAD..CHUNK_SIZE + PAD;
            let spots: Vec<Spot> = across.clone().flat_map(|z| across.clone().map(move |x| (x, z))).map(|(x, z)| self.spot(&near, o.x + x, o.y + z)).collect();
            let crash = self.crash(&near, lo, hi);
            let trees = self.trees(&near, o, CHUNK_SIZE, boughs::REACH);
            let high = spots.iter().map(|s| s.high() + 8).chain(crash.map(|c| c.top())).chain(trees.iter().map(|t| t.root.y + boughs::HIGH + 1)).max().expect("a column");
            Column { spots, lodes: self.lodes_in(&near, lo, hi, true), trees, crash, high }
        })
    }

    // -- blocks --------------------------------------------------------------------------

    fn patch(&self, x: i32, z: i32) -> f64 {
        self.detail.fbm2(x as f64 / 37.0, z as f64 / 37.0 + 700.0, 2)
    }

    /// What the ground is made of at a depth below its surface. `slope` is how
    /// steeply it runs through the column there.
    #[allow(clippy::too_many_arguments)]
    fn soil(&self, s: &Spot, lodes: &[Lode], x: i32, y: i32, z: i32, top: i32, slope: i32) -> BlockId {
        let depth = top - y;
        let h = hash3(self.seed ^ 0x57, x, y, z);
        let rag = (h % 5) as i32;
        let deep = if y > s.dark + rag { STONE } else { DEEPSTONE };
        if s.water.is_some() {
            return match depth {
                0 => match self.detail.noise2(x as f64 / 9.0, z as f64 / 9.0 + 30.0) {
                    n if n > 0.3 => GRAVEL,
                    n if n < -0.35 => CLAY,
                    _ => SAND,
                },
                1..=3 => CLAY,
                _ => deep,
            };
        }
        if let Some(b) = lodes::turn(lodes, self.seed, IVec3::new(x, y, z)) {
            return b;
        }
        let level = slope <= 1;
        match s.area {
            Some(Area::Vents) => {
                let patch = self.patch(x, z);
                return match depth {
                    0 if self.cone(middle(x, z)).is_some_and(|(d, _)| d < 0.16) => STEAM_VENT,
                    0..=1 if patch > -0.2 || !level => SULFUR_CRUST,
                    0 if level && patch < -0.45 => GRAVEL,
                    0..=6 => DRY_ROCK,
                    _ => deep,
                };
            }
            Some(Area::Crater) => {
                return match depth {
                    0..=1 if level && self.patch(x, z) > 0.12 => CRACKED_EARTH,
                    0 if level && self.patch(x, z) < -0.4 => GRAVEL,
                    0..=11 => DRY_ROCK,
                    _ => deep,
                };
            }
            // Nothing grows far down.
            Some(_) if y < s.foul + 30 => return if depth == 0 && self.patch(x, z) > 0.3 { GRAVEL } else { deep },
            _ => {}
        }
        if s.kind == Kind::Sands && slope < 6 && depth < 5 {
            return if depth < 3 { SAND } else { DRY_ROCK };
        }
        match depth {
            0 | 1 if s.bank && self.detail.noise2(x as f64 / 21.0 + 70.0, z as f64 / 21.0) > 0.2 => SAND,
            0 if slope == 3 && h.is_multiple_of(3) => MOSSY_STONE,
            0 if slope < 4 => GRASS,
            1..=3 if slope < 4 => DIRT,
            // The desert's rock is warm, right down its cliffs.
            _ if s.kind == Kind::Sands && depth < 30 && y > s.dark + rag => match (y + (self.hills.noise2(x as f64 / 90.0, z as f64 / 90.0) * 5.0) as i32).rem_euclid(23) {
                0..4 => STONE,
                11..14 => OCHRE_ROCK,
                _ => DRY_ROCK,
            },
            _ => deep,
        }
    }

    pub(crate) fn generate(&self, pos: ChunkPos, caves: &Caves) -> BlockStorage {
        let o = pos.origin();
        if o.y > TOP {
            return BlockStorage::Uniform(AIR);
        }
        if o.y + CHUNK_SIZE <= DEEPEST {
            return BlockStorage::Uniform(DEEPSTONE);
        }
        let col = self.column(IVec2::new(pos.0.x, pos.0.z));
        let col = col.get().expect("just made");
        if o.y > col.high {
            return BlockStorage::Uniform(AIR);
        }
        let mut blocks = vec![AIR; CHUNK_VOLUME];
        let here: Vec<Lode> = col.lodes.iter().filter(|l| l.meets(o.as_dvec3(), (o + CHUNK_SIZE).as_dvec3())).copied().collect();
        let mut kinds: Vec<Kind> = Vec::new();
        let mut dark = i32::MAX;
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let s = col.at(lx, lz);
                if s.high() < o.y {
                    continue;
                }
                if !kinds.contains(&s.kind) {
                    kinds.push(s.kind);
                }
                dark = dark.min(s.dark);
                let (x, z) = (o.x + lx, o.z + lz);
                let slope = Self::slope(s, col.steps(lx, lz));
                for ly in 0..(s.high() - o.y + 1).min(CHUNK_SIZE) {
                    let y = o.y + ly;
                    let i = local_index(lx, ly, lz);
                    if y > s.top {
                        blocks[i] = s.water.map_or(AIR, |w| w.block(y));
                    } else if !s.gap(y) {
                        let top = s.surface(y);
                        blocks[i] = self.soil(s, &here, x, y, z, top, if top == s.top { slope } else { 0 });
                    }
                }
            }
        }
        if !kinds.is_empty() {
            self.hollow_out(&mut blocks, o, col, caves, &kinds);
            caves.place_coal(&mut blocks, o);
            caves.place_crystals(&mut blocks, o, dark + 18);
        }
        if let Some(crash) = &col.crash {
            for (i, b) in blocks.iter_mut().enumerate() {
                if let Some(new) = crash.block(&self.detail, o + IVec3::from(oc_core::local_xyz(i))) {
                    *b = new;
                }
            }
        }
        for t in &col.trees {
            boughs::raise(t, |d, b, wood| {
                let l = t.root + d - o;
                if l.cmpge(IVec3::ZERO).all() && l.cmplt(IVec3::splat(CHUNK_SIZE)).all() {
                    let cur = &mut blocks[local_index(l.x, l.y, l.z)];
                    if *cur == AIR || wood && cur.is_leaves() {
                        *cur = b;
                    }
                }
            });
        }
        self.dress(&mut blocks, o, col);
        BlockStorage::from_dense(&blocks)
    }

    /// How steeply the ground runs through a column, both up and down: turf
    /// reaches right to the lip of a cliff, and to its foot.
    fn slope(s: &Spot, steps: [i32; 4]) -> i32 {
        if s.bank { 0 } else { (*steps.iter().max().unwrap()).min(-*steps.iter().min().unwrap()).max(0) }
    }

    fn hollow_out(&self, blocks: &mut [BlockId], o: IVec3, col: &Column, caves: &Caves, kinds: &[Kind]) {
        let lattice = caves.lattice(o, kinds);
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let s = col.at(lx, lz);
                let (x, z) = (o.x + lx, o.z + lz);
                let shaft = caves.shaft(s.kind, 1.0, x, z, None, o.y);
                // They open in cliffs, and underfoot only here and there.
                let cliff = col.steps(lx, lz).iter().map(|d| d.abs()).max().unwrap();
                let open = || self.detail.noise2(x as f64 / 70.0, z as f64 / 70.0 + 640.0) > 0.42;
                let roof = if cliff < 3 && !open() { 6 } else { 0 };
                for ly in (DEEPEST - o.y).max(0)..((s.top - roof + 1).min(s.tight) - o.y).min(CHUNK_SIZE) {
                    if caves.hole(&lattice, &shaft, IVec3::new(lx, ly, lz), o.y + ly, s.top - o.y - ly, o.y) == Hole::Open {
                        blocks[local_index(lx, ly, lz)] = AIR;
                    }
                }
            }
        }
    }

    /// What grows, and the bad air.
    fn dress(&self, blocks: &mut [BlockId], o: IVec3, col: &Column) {
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let s = col.at(lx, lz);
                for ly in 0..s.foul.saturating_sub(o.y).min(CHUNK_SIZE) {
                    let b = &mut blocks[local_index(lx, ly, lz)];
                    if *b == AIR {
                        *b = BAD_AIR;
                    }
                }
                self.plant(blocks, o, s, lx, lz, s.high() + 1);
                for (foot, _) in s.gaps.iter().filter(|g| g.0 <= g.1) {
                    self.plant(blocks, o, s, lx, lz, *foot);
                }
            }
        }
    }

    /// What grows at one spot, whose first cell of air is at `y`: mostly plain
    /// lawn, with a tuft here and there and a few drifts of flowers.
    fn plant(&self, blocks: &mut [BlockId], o: IVec3, s: &Spot, lx: i32, lz: i32, y: i32) {
        let (x, z, y) = (o.x + lx, o.z + lz, y - o.y);
        // At the very foot of a chunk there's no telling what's below.
        if !(1..CHUNK_SIZE).contains(&y) || blocks[local_index(lx, y, lz)] != AIR {
            return;
        }
        let below = blocks[local_index(lx, y - 1, lz)];
        let k = hash2(self.seed ^ 0xF10E, x, z);
        let roll = unit(splitmix64(k));
        let at = |scale: f64, off: f64| self.forest.noise2(x as f64 / scale + off, z as f64 / scale - off);
        let mut stack = |b: BlockId, tall: i32| {
            for up in y..(y + tall).min(CHUNK_SIZE) {
                let i = local_index(lx, up, lz);
                if blocks[i] != AIR {
                    break;
                }
                blocks[i] = b;
            }
        };
        if below.is_water() {
            if at(11.0, 300.0) > 0.25 && roll < 0.3 && s.top >= o.y + y - 6 {
                stack(LILY_PAD, 1);
            }
            return;
        }
        if s.bank && matches!(below, GRASS | SAND) && at(13.0, 200.0) > 0.1 && roll < 0.4 {
            return stack(REEDS, 1 + (k >> 9 & 0xFFFF) as i32 % 3);
        }
        match below {
            GRASS => {
                let drift = at(26.0, 100.0);
                let kinds = [BUTTERCUP, POPPY, DAISY, CORNFLOWER];
                let kind = kinds[((at(58.0, 150.0) * 2.2 + 2.0).clamp(0.0, 3.99)) as usize];
                let shade = self.wooded(s.kind, x, z);
                let bright = if s.kind == Kind::Plains { 0.35 } else { 0.12 };
                let flowers = (0.03 + 0.34 * smoothstep(0.18, 0.62, drift) * (1.0 - shade)) * bright;
                let grass = 0.006 + 0.09 * smoothstep(0.45, 0.8, at(29.0, 0.0));
                if roll < flowers {
                    stack(if (k >> 24).is_multiple_of(7) { kinds[(k >> 28) as usize % 4] } else { kind }, 1);
                } else if roll < flowers + grass {
                    stack(if (k >> 33) % 100 < (shade * 55.0) as u64 { FERN } else { TALL_GRASS }, 1);
                }
            }
            SAND if s.kind == Kind::Sands => {
                // Never two cactuses side by side.
                if roll < 0.02 && (x + z).rem_euclid(3) == 0 && at(60.0, 800.0) > -0.3 {
                    stack(CACTUS, 1 + (k >> 9) as i32 % 4);
                } else if roll > 0.985 - 0.03 * smoothstep(0.0, 0.6, at(30.0, 820.0)) {
                    stack(DRY_SHRUB, 1);
                }
            }
            DRY_ROCK | CRACKED_EARTH if s.area.is_some() && roll < 0.005 => stack(DRY_SHRUB, 1),
            _ => {}
        }
    }

    /// How wooded a place is, 0 to 1.
    fn wooded(&self, kind: Kind, x: i32, z: i32) -> f64 {
        let (x, z) = (x as f64, z as f64);
        // Whole parts of the country are open, and others forest.
        let part = self.forest.noise2(x / 900.0 + 60.0, z / 900.0) * 0.3;
        smoothstep(0.08, 0.5, self.forest.fbm2(x / 120.0, z / 120.0, 3) + kind.woods() + part)
    }

    /// The trees that reach into a square.
    fn trees(&self, near: &Near, o: IVec2, wide: i32, reach: i32) -> Vec<Tree> {
        let (a, b) = ((o - reach).div_euclid(IVec2::splat(TREE_CELL)), (o + wide - 1 + reach).div_euclid(IVec2::splat(TREE_CELL)));
        (a.y..=b.y).flat_map(|z| (a.x..=b.x).map(move |x| (x, z))).filter_map(|(x, z)| self.tree_at(near, x, z)).collect()
    }

    /// The tree in one cell of the scatter, if any.
    fn tree_at(&self, near: &Near, cx: i32, cz: i32) -> Option<Tree> {
        let k = hash2(self.seed ^ 0x7E11, cx, cz);
        let (x, z) = (cx * TREE_CELL + 1 + (k % 5) as i32, cz * TREE_CELL + 1 + ((k >> 8) % 5) as i32);
        let luck = unit(splitmix64(k));
        let wood = self.wooded(Kind::Plains, x, z).max(self.wooded(Kind::Hills, x, z));
        if luck >= 0.03 + 0.62 * wood {
            return None;
        }
        let s = self.spot(near, x, z);
        let wood = self.wooded(s.kind, x, z);
        // In dry country only a few dead ones stand.
        let least = if s.kind == Kind::Sands { 0.012 } else { 0.03 + 0.62 * wood };
        if luck >= least || s.water.is_some() || s.bank || s.area.is_some() {
            return None;
        }
        if (self.spot(near, x + 1, z).top - s.top).abs() >= 3 {
            return None;
        }
        // Each wood has a character of its own.
        let grove = self.forest.noise2(x as f64 / 150.0 + 500.0, z as f64 / 150.0);
        let pick = (k >> 20) as usize % 10;
        let high = s.top > s.dark + 46 + 90;
        let by_water = || [(6, 0), (-6, 0), (0, 6), (0, -6)].iter().any(|(dx, dz)| self.spot(near, x + dx, z + dz).water.is_some());
        let kind = match s.kind {
            _ if s.kind == Kind::Sands || (k >> 40).is_multiple_of(60) => TreeKind::Snag,
            // Firs up on the mountains.
            _ if high && grove > -0.5 => TreeKind::Fir,
            _ if (k >> 32).is_multiple_of(2) && by_water() => TreeKind::Willow,
            Kind::Hills if pick == 0 => TreeKind::Amber,
            _ if wood < 0.12 => [TreeKind::GreatOak, TreeKind::GreatOak, TreeKind::Blossom, TreeKind::Oak][pick % 4],
            _ if grove > 0.35 => if pick < 8 { TreeKind::Pale } else { TreeKind::Oak },
            _ if grove < -0.4 => if pick < 8 { TreeKind::Fir } else { TreeKind::Pale },
            _ => match pick {
                0 => TreeKind::GreatOak,
                1 => TreeKind::Fruit,
                2..=4 => TreeKind::Hardwood,
                _ => TreeKind::Oak,
            },
        };
        Some(Tree::new(IVec3::new(x, s.top, z), kind, splitmix64(k ^ 0xF00D)))
    }

    /// What shows from above where there's grass: the woods on it, or none.
    fn canopy(&self, kind: Kind, x: i32, z: i32) -> BlockId {
        if unit(hash2(self.seed ^ 0xCA90, x, z)) > 0.9 * self.wooded(kind, x, z) {
            return GRASS;
        }
        if self.forest.noise2(x as f64 / 150.0 + 500.0, z as f64 / 150.0) < -0.4 { NEEDLES } else { LEAVES }
    }

    // -- from afar ---------------------------------------------------------------------

    /// The same land, drawn in cells of `cell` blocks: see `islands::sketch`.
    pub(crate) fn sketch(&self, at: IVec2, cell: i32) -> Sketch {
        let o = at * CHUNK_SIZE * cell;
        let wide = CHUNK_SIZE * cell;
        let of = |v: i32, o: i32| o + v * cell + cell / 2;
        let (lo, hi) = (o.as_dvec2(), (o + wide).as_dvec2());
        let near = self.near(lo - 24.0 - cell as f64, hi + 24.0 + cell as f64);
        let across = -1..=CHUNK_SIZE;
        let spots: Vec<Spot> = across.clone().flat_map(|z| across.clone().map(move |x| (x, z))).map(|(x, z)| self.spot(&near, of(x, o.x), of(z, o.y))).collect();
        let lodes = self.lodes_in(&near, lo, hi, cell <= 4);
        let crash = if cell <= 4 { self.crash(&near, lo, hi) } else { None };
        let corner = IVec3::new(o.x, 0, o.y);
        let mut grown: Vec<(IVec3, BlockId)> = Vec::new();
        let (mut blocks, mut full) = (Vec::new(), FxHashMap::default());
        // From further still, woods are only a colour.
        let trees = if cell <= 8 { self.trees(&near, o, wide, boughs::REACH + cell) } else { Vec::new() };
        for t in trees {
            blocks.clear();
            boughs::raise(&t, |d, b, _| blocks.push((t.root + d - corner, b)));
            coarsen(&blocks, cell, t.shape, &mut full, &mut grown);
        }
        let low = top_cell(spots.iter().map(|s| s.low()).min().unwrap(), cell) - 1;
        let highs = spots.iter().map(|s| s.high()).chain(crash.map(|c| c.top())).map(|y| top_cell(y, cell));
        let high = highs.chain(grown.iter().map(|(p, _)| p.y)).max().unwrap();
        let mut out = Sketch::new(low, high + 1);
        for z in -1..=CHUNK_SIZE {
            for x in -1..=CHUNK_SIZE {
                let i = ((z + 1) * SKETCH_SIDE + x + 1) as usize;
                let s = &spots[i];
                let highest = top_cell(s.high(), cell);
                let inside = (0..CHUNK_SIZE).contains(&x) && (0..CHUNK_SIZE).contains(&z);
                // Only what shows needs a colour of its own.
                let side = SKETCH_SIDE as usize;
                let round = if inside { [i - 1, i + 1, i - side, i + side].map(|j| &spots[j]) } else { [s; 4] };
                let shown = top_cell(round.iter().map(|s| s.low()).min().unwrap().min(s.low()), cell).min(highest);
                (low..shown).for_each(|y| out.put(x, y, z, STONE));
                let slope = (Self::slope(s, round.map(|r| r.top - s.top)) + cell / 2) / cell;
                let (wx, wz) = (of(x, o.x), of(z, o.y));
                for y in shown..=highest {
                    let middle = y * cell + cell / 2;
                    if y < highest && s.gap(middle) {
                        continue;
                    }
                    let b = if y == highest && s.water.is_some() {
                        WATER
                    } else {
                        let block = if y == highest { s.top } else { middle.min(s.top) };
                        let top = s.surface(block);
                        match self.soil(s, &lodes, wx, block, wz, top, if top == s.top { slope } else { 0 }) {
                            GRASS if y == highest && cell > 8 => self.canopy(s.kind, wx, wz),
                            b => b,
                        }
                    };
                    out.put(x, y, z, b);
                }
            }
        }
        if let Some(c) = crash {
            for y in low..=high {
                for z in -1..=CHUNK_SIZE {
                    for x in -1..=CHUNK_SIZE {
                        let p = IVec3::new(of(x, o.x), y * cell + cell / 2, of(z, o.y));
                        if let Some(b) = c.block(&self.detail, p).filter(|b| b.is_opaque()) {
                            out.put(x, y, z, b);
                        }
                    }
                }
            }
        }
        for (p, b) in grown {
            if let Some(i) = out.index(p.x, p.y, p.z)
                && out.blocks[i] == AIR
            {
                out.blocks[i] = b;
            }
        }
        out
    }
}

/// What lies below the islands: in old worlds the stony one, and else the land
/// they were torn from.
pub enum Below {
    Stony(Box<crate::stony::Stony>),
    Surface(Box<Surface>),
}

macro_rules! either {
    ($self:ident, $w:ident => $what:expr) => {
        match $self {
            Below::Stony($w) => $what,
            Below::Surface($w) => $what,
        }
    };
}

impl Below {
    pub fn new(seed: u64, terrain: oc_core::Terrain) -> Self {
        match terrain {
            oc_core::Terrain::Cells => Below::Stony(Box::new(crate::stony::Stony::new(seed))),
            oc_core::Terrain::Torn => Below::Surface(Box::new(Surface::new(seed))),
        }
    }

    /// Everything uneven lies between these heights.
    pub fn span(&self) -> (i32, i32) {
        match self {
            Below::Stony(_) => crate::stony::SPAN,
            Below::Surface(_) => (DEEPEST, TOP),
        }
    }

    /// The highest block of the ground itself.
    pub fn height(&self, x: i32, z: i32) -> i32 {
        either!(self, w => w.height(x, z))
    }

    /// The highest block of all in a column of chunks.
    pub fn max_y(&self, at: IVec2) -> i32 {
        either!(self, w => w.max_y(at))
    }

    pub fn shares(&self, p: DVec2) -> [f64; 6] {
        either!(self, w => w.shares(p))
    }

    pub fn find(&self, area: Area, from: DVec2) -> Option<DVec3> {
        either!(self, w => w.find(area, from))
    }

    pub fn steam_in(&self, lo: DVec2, hi: DVec2) -> Vec<DVec3> {
        either!(self, w => w.steam_in(lo, hi))
    }

    pub fn old_chest(&self, near: DVec2) -> Option<IVec3> {
        either!(self, w => w.old_chest(near))
    }

    pub fn is_old_chest(&self, p: IVec3) -> bool {
        either!(self, w => w.is_old_chest(p))
    }

    pub(crate) fn generate(&self, pos: ChunkPos, caves: &Caves) -> BlockStorage {
        either!(self, w => w.generate(pos, caves))
    }

    pub(crate) fn sketch(&self, at: IVec2, cell: i32) -> Sketch {
        either!(self, w => w.sketch(at, cell))
    }

    /// The stony world, where there is one.
    pub fn stony(&self) -> Option<&crate::stony::Stony> {
        if let Below::Stony(s) = self { Some(s) } else { None }
    }
}

#[cfg(test)]
mod tests {
    use rayon::prelude::*;

    use super::*;

    const SEEDS: [u64; 3] = [1, 7, 42];

    /// Places all over a square, a bit apart from each other.
    fn over(middle: DVec2, wide: f64, n: i32) -> Vec<IVec2> {
        (0..n * n).map(|i| whole(middle + (IVec2::new(i % n, i / n).as_dvec2() / n as f64 - 0.5) * wide)).collect()
    }

    #[test]
    fn it_lies_the_same_from_whichever_side_it_is_made() {
        for at in [DVec2::new(0.0, 0.0), DVec2::new(-3300.0, 2048.0), DVec2::new(8191.0, 512.0)] {
            let (a, b) = (Surface::new(7), Surface::new(7));
            let all = over(at, 700.0, 40);
            let one: Vec<_> = all.par_iter().map(|p| a.height(p.x, p.y)).collect();
            // The other way round, and by whole columns.
            let two: Vec<_> = all
                .par_iter()
                .rev()
                .map(|p| {
                    let c = p.div_euclid(IVec2::splat(CHUNK_SIZE));
                    let q = *p - c * CHUNK_SIZE + PAD;
                    b.column(c).get().unwrap().spots[(q.y * PADDED + q.x) as usize].top
                })
                .rev()
                .collect();
            assert_eq!(one, two);
        }
    }

    #[test]
    fn it_grows_much_bigger_far_out_and_stays_under_the_islands() {
        for seed in SEEDS {
            let w = Surface::new(seed);
            // How far the land goes up and down over so many blocks.
            let relief = |at: DVec2, wide: f64| {
                let all: Vec<i32> = over(at, wide, 60).par_iter().map(|p| w.height(p.x, p.y)).collect();
                (*all.iter().min().unwrap(), *all.iter().max().unwrap())
            };
            let near = relief(DVec2::ZERO, 2400.0);
            let far: Vec<_> = (0..4).map(|i| relief(polar(i as f64 * 1.6 + 0.4, 10_500.0), 4000.0)).collect();
            println!("seed {seed}: {near:?} at home, {far:?} far out");
            assert!(near.1 < 110, "{near:?}");
            assert!(far.iter().all(|f| f.1 <= TOP && f.0 > DEEPEST));
            assert!(far.iter().map(|f| f.1 - f.0).max().unwrap() > 380, "{far:?}");
        }
    }

    #[test]
    fn most_of_it_can_be_walked() {
        for seed in SEEDS {
            let w = Surface::new(seed);
            for at in [DVec2::ZERO, DVec2::new(4500.0, 0.0), DVec2::new(0.0, 9500.0)] {
                const N: i32 = 320;
                let o = whole(at) - N / 2;
                let h: Vec<i32> = (0..N * N).into_par_iter().map(|i| w.height(o.x + i % N, o.y + i / N)).collect();
                // From one place on level ground, a block up or down at a time.
                let start = (0..N * N).filter(|i| (i % N - N / 2).abs() < 60 && (i / N - N / 2).abs() < 60);
                let best = start.step_by(997).map(|s| {
                    let (mut seen, mut next) = (vec![false; h.len()], vec![s]);
                    seen[s as usize] = true;
                    let mut n = 0;
                    while let Some(i) = next.pop() {
                        n += 1;
                        for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                            let (x, z) = (i % N + dx, i / N + dz);
                            let j = z * N + x;
                            if (0..N).contains(&x) && (0..N).contains(&z) && !seen[j as usize] && (h[j as usize] - h[i as usize]).abs() <= 1 {
                                seen[j as usize] = true;
                                next.push(j);
                            }
                        }
                    }
                    n
                });
                let share = best.max().unwrap() as f64 / h.len() as f64;
                println!("seed {seed}, {at}: {share:.2} of it");
                assert!(share > 0.6, "{share}");
            }
        }
    }

    #[test]
    fn what_is_rare_lies_near_where_you_come_down() {
        for seed in SEEDS {
            let w = Surface::new(seed);
            for area in [Area::Vents, Area::Crater, Area::Cracks] {
                let p = w.find(area, DVec2::ZERO).unwrap();
                let d = p.xz().length();
                assert!((250.0..2100.0).contains(&d), "{area:?} {d}");
                if area == Area::Cracks {
                    // You're put down on its brink, not in it.
                    let y = |x: i32, z: i32| w.height(p.x.floor() as i32 + x, p.z.floor() as i32 + z);
                    assert!([(2, 0), (-2, 0), (0, 2), (0, -2)].iter().all(|(x, z)| (y(*x, *z) - y(0, 0)).abs() <= 2));
                }
            }
            let crater = w.find(Area::Crater, DVec2::ZERO).unwrap();
            assert!(w.is_old_chest(w.old_chest(crater.xz()).unwrap()));
            let vents = w.find(Area::Vents, DVec2::ZERO).unwrap().xz();
            assert!(!w.steam_in(vents - 100.0, vents + 100.0).is_empty());
        }
    }

    /// Everything in a column of the world.
    fn blocks(g: &crate::Generator, at: IVec2) -> Vec<(IVec3, BlockId)> {
        let below = g.islands().below();
        let (low, high) = (-160 / CHUNK_SIZE - 1, below.max_y(at).div_euclid(CHUNK_SIZE));
        (low..=high)
            .flat_map(|y| {
                let pos = ChunkPos::new(at.x, y, at.y);
                let b = g.generate(pos);
                (0..CHUNK_VOLUME).map(move |i| (pos.origin() + IVec3::from(oc_core::local_xyz(i)), b.get(i))).collect::<Vec<_>>()
            })
            .collect()
    }

    #[test]
    fn there_is_ore_and_wood_and_water_and_a_way_down() {
        for seed in SEEDS {
            let g = crate::Generator::around(seed, oc_core::Terrain::Torn, Default::default());
            let count = (0..22 * 22)
                .into_par_iter()
                .map(|i| {
                    let mut n: FxHashMap<BlockId, usize> = FxHashMap::default();
                    let at = IVec2::new(i % 22 - 11, i / 22 - 11);
                    let all = blocks(&g, at);
                    let here: FxHashMap<IVec3, BlockId> = all.iter().copied().collect();
                    for (p, b) in &all {
                        *n.entry(*b).or_default() += 1;
                        // Still water never stands next to nothing.
                        if b.is_water() {
                            for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::NEG_Y] {
                                assert!(here.get(&(*p + d)).is_none_or(|b| *b != AIR), "water runs out at {p}");
                            }
                        }
                    }
                    n
                })
                .reduce(FxHashMap::default, |mut a, b| {
                    b.into_iter().for_each(|(k, v)| *a.entry(k).or_default() += v);
                    a
                });
            let of = |b: BlockId| count.get(&b).copied().unwrap_or(0);
            let water: usize = count.iter().filter(|(b, _)| b.is_water()).map(|(_, n)| n).sum();
            println!("seed {seed}: iron {}, copper {}, coal {}, wood {}, water {water}", of(IRON_ORE), of(COPPER_ORE), of(COAL_ORE), of(LOG));
            assert!(of(IRON_ORE) > 300 && of(COPPER_ORE) > 100 && of(COAL_ORE) > 300 && of(LOG) > 1000 && water > 500);
        }
    }

    #[test]
    fn cracks_go_deep_and_have_a_floor() {
        for seed in SEEDS {
            let w = Surface::new(seed);
            let mut depths = Vec::new();
            for c in over(DVec2::ZERO, 9.0, 9) {
                let b = w.broken(c);
                for crack in &b.get().unwrap().cracks {
                    // Down the middle of it, how far below its brink.
                    let line: Vec<_> = crack.points().collect();
                    let deepest = line.windows(2).step_by(2).map(|l| {
                        let (p, side) = (l[0].0, (l[1].0 - l[0].0).perp().normalize_or_zero() * (l[0].1 + 6.0));
                        let y = |p: DVec2| w.height(whole(p).x, whole(p).y);
                        y(p + side).min(y(p - side)) - y(p)
                    });
                    depths.push(deepest.max().unwrap());
                }
            }
            depths.sort_unstable();
            println!("seed {seed}: {depths:?}");
            assert!(depths.len() > 20 && depths[depths.len() / 2] > 22, "{depths:?}");
        }
    }

    #[test]
    fn from_afar_it_looks_like_itself() {
        let g = crate::Generator::around(7, oc_core::Terrain::Torn, Default::default());
        let below = g.islands().below();
        for at in [IVec2::new(0, 0), IVec2::new(20, -9), IVec2::new(260, 40)] {
            for cell in [1, 2, 4, 8, 16] {
                let at = (at * CHUNK_SIZE).div_euclid(IVec2::splat(CHUNK_SIZE * cell));
                let s = below.sketch(at, cell);
                let off: Vec<i32> = (0..CHUNK_SIZE * CHUNK_SIZE)
                    .into_par_iter()
                    .step_by(7)
                    .filter_map(|i| {
                        let (x, z) = (i % CHUNK_SIZE, i / CHUNK_SIZE);
                        let ground = |y: &i32| !matches!(s.at(x, *y, z), AIR) && !s.at(x, *y, z).is_leaves() && s.at(x, *y, z) != LOG && s.at(x, *y, z) != PALE_LOG;
                        let y = (s.low..s.low + s.layers()).rev().find(ground)?;
                        let of = |v: i32, o: i32| (o * CHUNK_SIZE + v) * cell + cell / 2;
                        Some(((y + 1) * cell - 1 - below.height(of(x, at.x), of(z, at.y))).abs())
                    })
                    .collect();
                let bad = off.iter().filter(|d| **d > cell + 2).count();
                assert!(bad * 12 < off.len(), "{at} in cells of {cell}: {bad} of {}", off.len());
            }
        }
    }
}
