//! Endless islands in the sky.
//!
//! The sky is divided into large cells, each holding one great island.
//! Every cell is joined to its neighbour nearer home by a string of islets,
//! and to some others too, and each great island has a few more islets
//! hanging around it, so there is always somewhere a short bridge away.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, TAU};
use std::sync::Arc;

use glam::{DVec2, DVec3, IVec2, IVec3, Vec3Swizzles as _};
use oc_core::blocks::*;
use oc_core::water::{FALL_LENGTH, fall_length};
use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, ColumnPos, local_index, CHUNK_AREA, column_index};
use parking_lot::Mutex;
use rustc_hash::{FxHashMap, FxHashSet};

pub use crate::biome::Kind;
use crate::biome::{cloud_colour, strata};
use crate::giants::{GIANT_CELL, GIANT_MAX, GIANT_REACH, Giant, GiantKind};
use crate::noise::{Simplex, hash2, lerp, smoothstep, splitmix64, unit};
use crate::trees::{TREE_MAX_EXTRA, TREE_REACH, Tree, TreeKind, grow};
use crate::caves::Caves;
use crate::lodes::{self, Lode};
use crate::growth::Growth;
use crate::stony::Stony;
use crate::surface::Below;
use crate::{boughs, builders, hash3};

mod deep;
mod nature;
pub mod old;
mod shape;
pub mod sketch;
mod groups;
mod torn;

pub(crate) use shape::{Gaps, NO_GAPS, pile};

pub use nature::{Nature, columns_within};

use deep::Hall;
use shape::{Form, Side, Zone};

pub use oc_core::Terrain;

/// About how high the islands float.
pub const ISLAND_Y: i32 = 1000;
/// Side of the cells that hold one great island each.
pub const CELL: i32 = 720;
/// Radius of the island you start on. Many are smaller and some are bigger.
pub const HOME_RADIUS: f64 = 205.0;
/// The widest gap left between neighbouring islands, edge to edge.
pub const WIDEST_GAP: f64 = 30.0;
const TREE_CELL: i32 = 7;
/// How far a river's valley reaches from its banks.
const VALLEY: f64 = 46.0;
/// Where rivers rise from the pool in the middle.
const POOL_RADIUS: f64 = 15.0;
/// A river keeps its pool's level this far out, then runs down so much a
/// block: what it takes to keep the water moving against its bed.
const POOL_EDGE: f64 = 24.0;
const RIVER_SLOPE: f64 = 0.0168;
/// Depth of a river as it goes over the edge, and how much water that is
/// for each block of its width, a second.
const LIP_DEPTH: f64 = 0.75;
const LIP_FLOW: f64 = 1.65;
/// Height of still water in the topmost cell that has any.
const FILL: f64 = 0.875;
/// What a lake's spring gives, in blocks a second.
const LAKE_SPRING: f64 = 2.5;
/// Where the old path crosses the river.
const BRIDGE_AT: f64 = 94.0;
const ORCHARD_RADIUS: f64 = 19.0;
/// Radius of a column of rising air.
pub const DRAFT_RADIUS: f64 = 7.0;
/// A parachute comes down 1.15 blocks for each it goes along. Rising air
/// reaches this far up or down for each block there is to cross to it, or
/// from it.
const DRAFT_RISE: f64 = 1.3;
/// It stands this much of the way over to the higher island.
const DRAFT_OUT: f64 = 0.45;
/// Where there's more than this to cross, no rising air is enough.
const DRAFT_ACROSS: f64 = 420.0;
/// Islands with less than this between them need none.
const DRAFT_FROM: i32 = 30;
/// Side of the plates crystal islands are broken into.
const PLATE: f64 = 21.0;
/// Ground is worked out this far around a chunk, to know its slopes.
const PAD: i32 = 1;
const PADDED: i32 = CHUNK_SIZE + 2 * PAD;
const COLUMN_CACHE: usize = 4096;
const GROUP_CACHE: usize = 256;

#[derive(Clone, Debug)]
struct River {
    heading: f64,
    phase: f64,
    half_width: f64,
    /// The way it found for itself, on a torn island.
    way: Option<Arc<crate::way::Way>>,
    /// Where its bed ends and its fall begins, and its surface there.
    lip: f64,
    mouth: f64,
}

#[derive(Clone, Copy, Debug)]
struct Lake {
    center: DVec2,
    radius: f64,
    /// The topmost cell with water in it.
    level: i32,
    /// Has a spring, so it fills up again when it's been drained.
    spring: bool,
}

/// Water at one column.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Water {
    /// Height of its surface.
    pub top: f64,
    pub river: bool,
}

impl Water {
    /// The topmost cell with water in it.
    pub fn cell(self) -> i32 {
        self.top.ceil() as i32 - 1
    }

    pub fn block(self, y: i32) -> BlockId {
        BlockId::water(((self.top - y as f64) * 8.0).round() as i32)
    }
}

#[derive(Clone, Debug)]
pub struct Isle {
    pub id: u64,
    pub center: DVec2,
    /// Radius, on the whole.
    pub radius: f64,
    /// Height of its shore.
    pub base: i32,
    pub kind: Kind,
    /// The island at the origin.
    pub home: bool,
    /// The one its cell is named for, not an islet.
    pub great: bool,
    form: Form,
    /// Which way it faces, and which of its kind's landscapes it has.
    turn: f64,
    variant: u32,
    /// How bluntly its underside comes to a point.
    taper: f64,
    /// Where other kinds of country spill over from its neighbours.
    sides: Vec<Side>,
    hall: Option<Hall>,
    /// How far vines hang down its sides, if any do.
    hang: i32,
    /// Where its rivers rise, and how wide the valleys they've cut are.
    source: DVec2,
    valley: f64,
    /// Set if it's one of those torn out of the surface.
    torn: Option<torn::Torn>,
    /// Its few veins of iron.
    lodes: Vec<Lode>,
    rivers: Vec<River>,
    lakes: Vec<Lake>,
    /// Ways down into the caves: balls of air along a slope.
    mouths: Vec<Vec<(DVec3, f64)>>,
}

/// The islands belonging to one cell.
#[derive(Debug)]
struct Group {
    isles: Vec<Arc<Isle>>,
    drafts: Vec<Updraft>,
}

/// A column of rising air beside a low island, that carries a parachute up
/// to where it can come down on a higher one.
#[derive(Clone, Copy, Debug)]
pub struct Updraft {
    pub center: DVec2,
    /// Middle of the island it's a way up to.
    pub to: DVec2,
    pub low: i32,
    pub high: i32,
}

/// What the builders left on the home island.
#[derive(Clone, Debug)]
pub struct Layout {
    pub mill: IVec3,
    pub lighthouse: IVec3,
    /// Direction from the mill to its wheel, and how far off that is.
    wheel: (IVec3, i32),
    /// The top of the stream it stands in.
    race: BlockId,
    pub orchard: IVec3,
    /// Columns of the old path: from where you wake to the mill, over a
    /// bridge and on to the lighthouse.
    path: FxHashSet<(i32, i32)>,
    /// Lamp posts beside it.
    lamps: Vec<(i32, i32)>,
    /// Places the land is kept gentle around, and how widely.
    quiet: Vec<(DVec2, f64)>,
}

/// One column of an island.
#[derive(Clone, Copy, Debug)]
struct Ground {
    top: i32,
    bottom: i32,
    /// Where the rock ends. What's below it is crystal.
    rock: i32,
    water: Option<Water>,
    /// Right beside water.
    bank: bool,
    /// A lake, frozen through.
    ice: bool,
    isle: u16,
    /// Distance in from the edge.
    edge: f64,
    /// Air under whatever hangs over.
    gaps: Gaps,
    /// The kind of country, and how far it's come into its own.
    kind: Kind,
    own: f64,
}

impl Ground {
    /// Whether there's a gap in the rock at a height.
    fn gap(&self, y: i32) -> bool {
        self.gaps.iter().any(|g| (g.0..=g.1).contains(&y))
    }

    /// The top of the piece of rock at a height.
    fn surface(&self, y: i32) -> i32 {
        self.gaps.iter().filter(|g| g.0 <= g.1 && g.0 > y).map(|g| g.0 - 1).min().unwrap_or(self.top)
    }
}

/// The surface at a point of an island, before its underside.
#[derive(Clone, Copy)]
struct Land {
    height: f64,
    water: Option<Water>,
    bank: bool,
    ice: bool,
    zone: Zone,
    /// How freely figures may rise here, 0 to 1.
    wild: f64,
}

struct Column {
    isles: Vec<Arc<Isle>>,
    drafts: Vec<Updraft>,
    ground: Vec<Option<Ground>>,
    low: i32,
    high: i32,
}

impl Column {
    fn at(&self, lx: i32, lz: i32) -> Option<Ground> {
        self.ground[((lz + PAD) * PADDED + lx + PAD) as usize]
    }

    fn steps(&self, lx: i32, lz: i32, top: i32) -> impl Iterator<Item = i32> {
        [(1, 0), (0, 1), (-1, 0), (0, -1)].into_iter().filter_map(move |(dx, dz)| self.at(lx + dx, lz + dz)).map(move |g| g.top - top)
    }

    /// Steepest step to a neighbour.
    fn cliff(&self, lx: i32, lz: i32, top: i32) -> i32 {
        self.steps(lx, lz, top).map(i32::abs).max().unwrap_or(0)
    }

    /// How steeply the ground runs through a column, both up and down: turf
    /// reaches right to the lip of a cliff, and to its foot.
    fn slope(&self, lx: i32, lz: i32, top: i32) -> i32 {
        let up = self.steps(lx, lz, top).max().unwrap_or(0);
        up.min(-self.steps(lx, lz, top).min().unwrap_or(0)).max(0)
    }
}

pub struct Islands {
    seed: u64,
    terrain: Terrain,
    shape: Simplex,
    hills: Simplex,
    ridge: Simplex,
    detail: Simplex,
    under: Simplex,
    veins: Simplex,
    forest: Simplex,
    below: Below,
    growth: Growth,
    seats: groups::Seats,
    pub layout: Layout,
    /// Columns of chunks that hold land from before the generator changed.
    /// Nothing is put there.
    taken: FxHashSet<IVec2>,
    groups: Mutex<FxHashMap<(i32, i32), Arc<Group>>>,
    columns: Mutex<FxHashMap<IVec2, Arc<Column>>>,
}

fn polar(angle: f64, r: f64) -> DVec2 {
    DVec2::from_angle(angle) * r
}

fn whole(p: DVec2, y: i32) -> IVec3 {
    IVec3::new(p.x.floor() as i32, y, p.y.floor() as i32)
}

fn middle(x: i32, z: i32) -> DVec2 {
    DVec2::new(x as f64 + 0.5, z as f64 + 0.5)
}

/// Drops a quarter of a full cache; everything in it can be made again.
pub(crate) fn make_room<K: Copy + Eq + std::hash::Hash, V>(cache: &mut FxHashMap<K, V>, capacity: usize) {
    if cache.len() >= capacity {
        let old: Vec<K> = cache.keys().take(capacity / 4).copied().collect();
        old.iter().for_each(|k| {
            cache.remove(k);
        });
    }
}

impl Isle {
    #[cfg(test)]
    pub(crate) fn lodes(&self) -> &[Lode] {
        &self.lodes
    }

    /// Surface of the pool its rivers rise from.
    fn pool(&self) -> f64 {
        self.base as f64 + FILL
    }

    /// Surface of a river at a distance from the middle.
    fn river_top(&self, i: usize, r: f64) -> f64 {
        let v = &self.rivers[i];
        lerp(self.pool(), v.mouth, ((r - POOL_EDGE) / (v.lip - POOL_EDGE)).clamp(0.0, 1.0))
    }

    /// Water a river carries, in blocks a second.
    fn river_flow(&self, i: usize) -> f64 {
        // The narrow, crooked mouths of torn islands let a little less out.
        let share = if self.torn.is_some() { 0.94 } else { 1.0 };
        2.0 * self.half_width(i, self.rivers[i].lip) * LIP_FLOW * share
    }

    /// Depth of a river's bed at a distance out along it, and across it as
    /// a share of its half width.
    fn river_depth(&self, i: usize, r: f64, across: f64) -> f64 {
        let deep = if self.torn.is_some() { self.half_width(i, r).min(3.4) * 0.65 } else { 2.2 };
        let channel = 1.4 + deep * (1.0 - across * across) + if r < POOL_RADIUS { 2.0 } else { 0.0 };
        // It shoals towards the edge, where it goes over a level sill.
        let lip = self.rivers[i].lip;
        lerp(channel, LIP_DEPTH + 0.5, smoothstep(lip - 12.0, lip - 3.0, r))
    }

    /// The columns of the pool's floor that water wells up from.
    fn pool_springs(&self) -> [(i32, i32); 5] {
        let c = whole(self.source, 0);
        [(0, 0), (3, 0), (-3, 0), (0, 3), (0, -3)].map(|(x, z)| (c.x + x, c.z + z))
    }

    /// What wells up at a column: blocks a second, the height it's pushed
    /// to, and how far below that it slackens.
    fn spring_at(&self, x: i32, z: i32) -> Option<(f64, f64, f64)> {
        if !self.rivers.is_empty() && self.pool_springs().contains(&(x, z)) {
            let flow: f64 = (0..self.rivers.len()).map(|i| self.river_flow(i)).sum();
            return Some((flow / 5.0, self.pool() + 2.0, 2.0));
        }
        self.lakes.iter().find(|l| l.spring && (whole(l.center, 0).x, whole(l.center, 0).z) == (x, z)).map(|l| (LAKE_SPRING, l.level as f64 + FILL, 0.25))
    }

    fn river_angle(&self, i: usize, r: f64) -> f64 {
        // Meanders, straightening towards the edge.
        let v = &self.rivers[i];
        v.heading + 0.22 * (r / 46.0 + v.phase).sin() * (1.0 - r / (self.radius * 1.7)).max(0.0)
    }

    fn river_point(&self, i: usize, r: f64) -> DVec2 {
        if let Some(way) = &self.rivers[i].way {
            return self.source + way.at(r).0;
        }
        self.source + polar(self.river_angle(i, r), r)
    }

    fn river_course(&self, i: usize, r: f64) -> DVec2 {
        (self.river_point(i, r + 1.0) - self.river_point(i, r)).normalize()
    }

    fn half_width(&self, i: usize, r: f64) -> f64 {
        if let Some(way) = &self.rivers[i].way {
            return way.at(r).1;
        }
        self.rivers[i].half_width + r / 200.0
    }

    /// Nearest river at an offset from its source, how far off it is, and how
    /// far along it that is.
    fn nearest_river(&self, q: DVec2) -> Option<(usize, f64, f64)> {
        if self.torn.is_some() {
            let near = |i: usize| self.rivers[i].way.as_ref()?.nearest(q).map(|(d, r)| (i, d, r));
            return (0..self.rivers.len()).filter_map(near).min_by(|a, b| a.1.total_cmp(&b.1));
        }
        let (r, theta) = (q.length(), q.y.atan2(q.x));
        (0..self.rivers.len())
            .map(|i| {
                let d = (theta - self.river_angle(i, r)).rem_euclid(TAU);
                let d = d.min(TAU - d);
                // Arc length, corrected for the meander's slant.
                let slope = 0.22 * r / 46.0 * (r / 46.0 + self.rivers[i].phase).cos();
                (i, if d < 1.4 { d * r / (1.0 + slope * slope).sqrt() } else { r }, r)
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// How many times bigger than at home everything on it is.
    fn size(&self) -> f64 {
        self.torn.as_ref().map_or(1.0, |t| t.size)
    }

    /// The least height anything of it reaches down to, about.
    fn foot(&self) -> i32 {
        let least = self.torn.as_ref().and_then(|t| t.shards.iter().map(|s| s.tip as i32).min());
        let rock = self.base - self.depth() as i32 - (60.0 * self.size()) as i32;
        least.map_or(rock, |l| l.min(rock) - 4)
    }

    /// How far down its rock goes at the middle.
    fn depth(&self) -> f64 {
        let k = self.size();
        if k > 1.0 {
            // As wide as they get, they'd reach the ground.
            let r = self.radius / k;
            return r * lerp(1.0, 0.52, smoothstep(10.0, 160.0, r)) * k.powf(0.6) + 3.0;
        }
        self.radius * lerp(1.0, 0.52, smoothstep(10.0, 160.0, self.radius)) * self.kind.hang().0 + 3.0
    }
}

fn cell_hash(seed: u64, cx: i32, cz: i32) -> u64 {
    hash2(seed ^ 0x15_1A, cx, cz)
}

/// The middle of a cell's great island, and its radius.
pub(crate) fn place(seed: u64, cx: i32, cz: i32) -> (DVec2, f64) {
    let h = cell_hash(seed, cx, cz);
    let home = (cx, cz) == (0, 0);
    let u = |k: u64| unit(splitmix64(h ^ splitmix64(k)));
    // One island next to home is always a giant.
    let giant = splitmix64(seed ^ 0x61A7) % 4;
    let beside_home = [(1, 0), (0, 1), (-1, 0), (0, -1)][giant as usize];
    let radius = match u(1) {
        _ if home => HOME_RADIUS,
        _ if (cx, cz) == beside_home => 285.0,
        // Room for the first of each kind you find to show what it is.
        _ if cx.abs().max(cz.abs()) == 1 => 135.0 + 85.0 * u(2),
        r if r < 0.35 => 55.0 + 50.0 * u(2),
        r if r < 0.75 => 110.0 + 80.0 * u(2),
        _ => 210.0 + 80.0 * u(2),
    };
    let room = (CELL as f64 / 2.0 - radius * 1.2 - 12.0).clamp(0.0, 150.0);
    let center = DVec2::new(cx as f64, cz as f64) * CELL as f64;
    (if home { center } else { center + DVec2::new(u(3) * 2.0 - 1.0, u(4) * 2.0 - 1.0) * room }, radius)
}

impl Islands {
    pub fn new(seed: u64) -> Self {
        Self::around(seed, Terrain::Cells, FxHashSet::default())
    }

    /// As `new`, with some columns of chunks left empty.
    pub fn around(seed: u64, terrain: Terrain, taken: FxHashSet<IVec2>) -> Self {
        let s = |k: u64| Simplex::new(splitmix64(seed ^ splitmix64(k + 100)));
        // Nobody ever built on the ones that were torn up.
        let nowhere = IVec3::new(1 << 24, ISLAND_Y, 1 << 24);
        let mut w = Self {
            seed,
            terrain,
            shape: s(1),
            hills: s(2),
            ridge: s(3),
            detail: s(4),
            under: s(5),
            veins: s(6),
            forest: s(7),
            below: Below::new(seed, terrain),
            growth: Growth::new(seed),
            seats: Default::default(),
            layout: Layout {
                mill: nowhere,
                lighthouse: nowhere,
                wheel: (IVec3::X, 6),
                race: WATER,
                orchard: nowhere,
                path: Default::default(),
                lamps: Vec::new(),
                quiet: Vec::new(),
            },
            taken,
            groups: Default::default(),
            columns: Default::default(),
        };
        if terrain == Terrain::Cells {
            w.lay_out();
        }
        w
    }

    /// The world below them all.
    pub fn stony(&self) -> &Stony {
        self.below.stony().expect("an old world")
    }

    /// What lies below the islands.
    pub fn below(&self) -> &Below {
        &self.below
    }

    // -- where the islands are ---------------------------------------------------

    fn cell_hash(&self, cx: i32, cz: i32) -> u64 {
        cell_hash(self.seed, cx, cz)
    }

    /// The middle of a cell's great island, and its radius.
    fn place(&self, cx: i32, cz: i32) -> (DVec2, f64) {
        place(self.seed, cx, cz)
    }

    /// The great island of a cell, without its caves.
    fn great(&self, cx: i32, cz: i32) -> Isle {
        let h = self.cell_hash(cx, cz);
        let home = (cx, cz) == (0, 0);
        let u = |k: u64| unit(splitmix64(h ^ splitmix64(k)));
        let (center, radius) = self.place(cx, cz);
        let kind = Kind::of_cell(self.seed, cx, cz, h);
        let (low, high) = kind.heights();

        // The strings of islets leave along the axes, so whatever's big about
        // an island faces between them.
        let first = FRAC_PI_4 + (u(7) * 4.0).floor() * FRAC_PI_2;
        let form = if home { Form::Whole } else { Form::pick(kind, radius, u(12)) };
        let next = [((cx + 1, cz), self.joined(cx, cz, true)), ((cx - 1, cz), self.joined(cx - 1, cz, true)), ((cx, cz + 1), self.joined(cx, cz, false)), ((cx, cz - 1), self.joined(cx, cz - 1, false))];
        let sides = next.into_iter().enumerate().filter(|(_, (_, joined))| *joined).map(|(i, ((x, z), _))| Side {
            dir: (self.place(x, z).0 - center).normalize(),
            kind: Kind::of_cell(self.seed, x, z, self.cell_hash(x, z)),
            from: if home { 0.8 } else { 0.6 + 0.22 * u(13 + i as u64) + (100.0 - radius).max(0.0) * 0.004 },
        });
        let mut isle = Isle {
            id: h,
            form,
            turn: if form == Form::Bay { first + FRAC_PI_2 } else { first },
            variant: (u(18) * 3.0) as u32,
            taper: lerp(0.38, 1.5, u(19).powi(2)),
            sides: sides.collect(),
            hall: None,
            center,
            radius,
            base: ISLAND_Y + if home { 0 } else { lerp(low, high, u(6)) as i32 },
            kind,
            home,
            great: true,
            source: center,
            valley: VALLEY,
            torn: None,
            hang: if matches!(kind, Kind::Wildwood | Kind::Toadstool) { 16 } else { 0 },
            lodes: Vec::new(),
            rivers: Vec::new(),
            lakes: Vec::new(),
            mouths: Vec::new(),
        };
        let rivers = if home { 2 } else if matches!(form, Form::Ring | Form::Split) { 0 } else if radius > 140.0 && kind.has_rivers() { (u(8) * 3.0) as usize } else { 0 };
        for i in 0..rivers {
            let wobble = (u(10 + i as u64) - 0.5) * 0.5;
            isle.rivers.push(River {
                heading: first + i as f64 * 2.0 * FRAC_PI_2 + wobble,
                phase: u(20 + i as u64) * TAU,
                half_width: if i == 0 { 3.2 } else { 1.9 },
                way: None,
                lip: 0.0,
                mouth: 0.0,
            });
            let lip = self.rim(&isle, isle.rivers[i].heading) - 14.0;
            let drop = (lip - POOL_EDGE) * RIVER_SLOPE;
            isle.rivers[i].lip = lip;
            isle.rivers[i].mouth = (isle.pool() - drop - LIP_DEPTH).round() + LIP_DEPTH;
        }
        let lakes = match kind {
            _ if home => 3,
            // One oasis.
            Kind::Mesa => (u(9) < 0.7) as usize,
            _ => (u(9) * radius / 65.0) as usize,
        };
        for i in 0..lakes as u64 {
            // Between the rivers, clear of the way to the lighthouse.
            let a = first + if home { [1.2, 1.95, -1.6][i as usize] } else { 0.9 + 1.4 * i as f64 + u(30 + i) * 0.5 };
            let r = (9.0 + u(40 + i) * 8.0).min(radius * 0.13);
            let c = center + polar(a, radius * (0.42 + 0.18 * u(50 + i)));
            let whole = self.ground_of(&isle, 0, c).is_some_and(|g| g.edge > r + 14.0);
            let dry = whole && isle.nearest_river(c - center).is_none_or(|(_, d, _)| d > r + 26.0);
            if dry && isle.lakes.iter().all(|l| (l.center - c).length() > r + l.radius + 20.0) {
                let level = (self.raw_land(&isle, c).0.floor() as i32 - 2).max(isle.base - 1);
                let spring = if home { i != 1 } else { u(60 + i) < 0.5 };
                isle.lakes.push(Lake { center: c, radius: r, level, spring });
            }
        }
        isle
    }

    /// Whether a string of islets joins a cell to the next one along x or z.
    fn joined(&self, cx: i32, cz: i32, along_x: bool) -> bool {
        let next = if along_x { (cx + 1, cz) } else { (cx, cz + 1) };
        self.homeward(next) == (cx, cz) || self.homeward((cx, cz)) == next || unit(hash2(self.seed ^ 0x101E ^ along_x as u64, cx, cz)) < 0.35
    }

    /// The neighbouring cell on the way home.
    fn homeward(&self, (cx, cz): (i32, i32)) -> (i32, i32) {
        let by_x = match (cx, cz) {
            (_, 0) => true,
            (0, _) => false,
            _ => self.cell_hash(cx, cz) >> 40 & 1 == 0,
        };
        if by_x { (cx - cx.signum(), cz) } else { (cx, cz - cz.signum()) }
    }

    fn islet(&self, id: u64, center: DVec2, radius: f64, base: f64, like: &Isle) -> Isle {
        Isle {
            id,
            center,
            radius,
            base: base.round() as i32,
            kind: like.kind,
            home: false,
            great: false,
            form: Form::Whole,
            turn: unit(splitmix64(id ^ 0x7)) * TAU,
            variant: (id >> 21) as u32 % 3,
            taper: lerp(0.35, 1.6, unit(splitmix64(id ^ 0x8))),
            sides: Vec::new(),
            hall: None,
            hang: 0,
            source: center,
            valley: VALLEY,
            torn: None,
            lodes: Vec::new(),
            rivers: Vec::new(),
            lakes: Vec::new(),
            mouths: Vec::new(),
        }
    }

    /// The islets strung between two great islands.
    fn string(&self, a: &Isle, b: &Isle, id: u64) -> Vec<Isle> {
        let mut out = Vec::new();
        let start = {
            let d = b.center - a.center;
            a.center + d.normalize() * self.rim(a, d.y.atan2(d.x))
        };
        let shore = |from: DVec2| {
            let d = from - b.center;
            b.center + d.normalize() * self.rim(b, d.y.atan2(d.x))
        };
        let total = (shore(start) - start).length().max(1.0);
        let mut p = start;
        for i in 0..64u64 {
            let to = shore(p) - p;
            let left = to.length();
            if left <= 20.0 {
                break;
            }
            let h = splitmix64(id ^ splitmix64(i + 1));
            // A string wanders, but comes in straight.
            let sway = self.shape.noise2(i as f64 / 4.0, (id % 7919) as f64) * 1.5 + (unit(h) - 0.5) * 0.9;
            let wander = sway * smoothstep(70.0, 190.0, left);
            let dir = to.normalize().rotate(DVec2::from_angle(wander));
            let (gap, r) = if left < 78.0 {
                let r = ((left - 32.0) / 2.0).max(6.0);
                ((left - 2.0 * r) / 2.0, r)
            } else {
                let k = unit(splitmix64(h ^ 3));
                let r = match unit(splitmix64(h ^ 2)) {
                    u if u < 0.2 && left > 170.0 => 26.0 + 20.0 * k,
                    u if u < 0.5 => 14.0 + 8.0 * k,
                    _ => 7.0 + 6.0 * k,
                };
                (7.0 + 11.0 * unit(splitmix64(h)), r)
            };
            let done = 1.0 - left / total;
            // Level with each end as it comes in to land.
            let climb = ((done - 0.05) / 0.8).clamp(0.0, 1.0);
            let base = lerp(a.base as f64, b.base as f64, climb) + (unit(splitmix64(h ^ 4)) - 0.5) * 5.0;
            let (like, other) = if done < 0.5 { (a, b) } else { (b, a) };
            let mut isle = self.islet(h, p, r, base, like);
            // Halfway over, as much of one kind of country as the other.
            let from = lerp(1.15, 0.1, 1.0 - (done - 0.5).abs() * 2.0);
            isle.sides = vec![Side { dir: if done < 0.5 { dir } else { -dir }, kind: other.kind, from }];
            let heading = dir.y.atan2(dir.x);
            isle.center = p + dir * (gap + self.rim(&isle, heading + TAU / 2.0));
            p = isle.center + dir * self.rim(&isle, heading);
            out.push(isle);
        }
        // Vines hang from each down to the level of the lower one beside it.
        for i in 0..out.len() {
            let beside = [if i == 0 { a.base } else { out[i - 1].base }, out.get(i + 1).map_or(b.base, |n| n.base)];
            let drop = out[i].base - beside[0].min(beside[1]);
            out[i].hang = if drop > 3 { drop + 3 } else { 0 };
        }
        out
    }

    /// The rising air along a string, if one end is well above the other.
    fn draft_from(&self, cx: i32, cz: i32, along_x: bool) -> Option<Updraft> {
        let (a, b) = (self.great(cx, cz), if along_x { self.great(cx + 1, cz) } else { self.great(cx, cz + 1) });
        if !self.joined(cx, cz, along_x) || (a.base - b.base).abs() < DRAFT_FROM {
            return None;
        }
        let string = self.string_from(cx, cz, along_x);
        let (low, high) = if a.base < b.base { (a, b) } else { (b, a) };
        let to = high.center - low.center;
        let ahead = to.y.atan2(to.x);
        let clear = |c: DVec2| string.iter().all(|i| c.distance(i.center) > i.radius * 1.36 + DRAFT_RADIUS + 3.0);
        let gap = to.length() - self.rim(&low, ahead) - self.rim(&high, ahead + TAU / 2.0);
        if gap > DRAFT_ACROSS {
            return None;
        }
        let out = gap.max(0.0) * DRAFT_OUT;
        // Beside the string, not in its way.
        (0..24).find_map(|i| {
            let angle = ahead + (0.14 + 0.05 * (i / 2) as f64) * if i % 2 == 0 { 1.0 } else { -1.0 };
            let wet = low.rivers.iter().any(|v| DVec2::from_angle(v.heading).dot(DVec2::from_angle(angle)) > 0.96);
            let center = low.center + polar(angle, self.rim(&low, angle) + DRAFT_RADIUS + 6.0 + out);
            (!wet && clear(center)).then(|| {
                let back = center - high.center;
                let away = (back.length() - self.rim(&high, back.y.atan2(back.x))).max(0.0);
                Updraft { center, to: high.center, low: low.base - 50 - (out * DRAFT_RISE) as i32, high: high.base + 45 + (away * DRAFT_RISE) as i32 }
            })
        })
    }

    fn string_from(&self, cx: i32, cz: i32, along_x: bool) -> Vec<Isle> {
        if !self.joined(cx, cz, along_x) {
            return Vec::new();
        }
        let b = if along_x { self.great(cx + 1, cz) } else { self.great(cx, cz + 1) };
        self.string(&self.great(cx, cz), &b, hash2(self.seed ^ 0x5721 ^ along_x as u64, cx, cz))
    }

    /// Every island that belongs to a cell: its great one, the strings to the
    /// next cells along x and z, and the islets round about.
    fn group(&self, cx: i32, cz: i32) -> Arc<Group> {
        if let Some(g) = self.groups.lock().get(&(cx, cz)) {
            return Arc::clone(g);
        }
        let mut great = self.great(cx, cz);
        let strings: Vec<Isle> = [true, false].into_iter().flat_map(|x| self.string_from(cx, cz, x)).collect();
        // Strings from the cells before this one end here too.
        let arriving = self.string_from(cx - 1, cz, true).into_iter().chain(self.string_from(cx, cz - 1, false));
        let taken: Vec<Isle> = strings.iter().cloned().chain(arriving).collect();
        let mut around: Vec<Isle> = Vec::new();
        let drafts: Vec<Updraft> = [true, false].into_iter().filter_map(|x| self.draft_from(cx, cz, x)).collect();
        let arriving = [self.draft_from(cx - 1, cz, true), self.draft_from(cx, cz - 1, false)];
        let winds: Vec<Updraft> = drafts.iter().copied().chain(arriving.into_iter().flatten()).collect();
        let cell_mid = DVec2::new(cx as f64, cz as f64) * CELL as f64;
        for i in 0..4 + (great.radius / 30.0) as u64 {
            let h = splitmix64(great.id ^ splitmix64(0xA0 + i));
            let mut angle = unit(h) * TAU;
            let mut from = great.clone();
            // Each leads on to another, now and then.
            for step in 0..4u64 {
                let k = splitmix64(h ^ splitmix64(step + 7));
                let size = unit(splitmix64(k));
                let r = 7.0 + size * size * (16.0 + great.radius * 0.2);
                let mut isle = self.islet(k, from.center, r, from.base as f64 + (unit(splitmix64(k ^ 1)) - 0.45) * if great.home { 8.0 } else { 22.0 }, &great);
                isle.hang = (isle.base - from.base + 3).max(0);
                // Of the same country as the shore it lies off.
                if step == 0 {
                    isle.kind = self.zone(&great, great.center + polar(angle, self.rim(&great, angle) * 0.95)).kind;
                } else {
                    isle.kind = from.kind;
                }
                let gap = 7.0 + 11.0 * unit(splitmix64(k ^ 2));
                isle.center = from.center + polar(angle, self.rim(&from, angle) + gap + self.rim(&isle, angle + TAU / 2.0));
                let far = |o: &Isle| (o.center - isle.center).length() > (o.radius + isle.radius) * 1.35 + 6.0;
                let inside = (isle.center - cell_mid).abs().max_element() + isle.radius * 1.35 < CELL as f64 / 2.0 - 6.0;
                let calm = winds.iter().all(|w| w.center.distance(isle.center) > isle.radius * 1.36 + DRAFT_RADIUS + 3.0);
                let clear = calm && taken.iter().chain(&around).filter(|o| o.id != from.id).all(far)
                    && (step == 0 || (great.center - isle.center).length() > great.radius * 1.35 + isle.radius * 1.35)
                    && !great.rivers.iter().any(|v| step == 0 && (DVec2::from_angle(v.heading).dot(DVec2::from_angle(angle))) > 0.97);
                if !inside || !clear {
                    break;
                }
                around.push(isle.clone());
                from = isle;
                angle += (unit(splitmix64(k ^ 3)) - 0.5) * 1.6;
                if unit(splitmix64(k ^ 4)) < 0.4 {
                    break;
                }
            }
        }
        great.hall = self.find_hall(&great);
        great.mouths = self.mouths(&great);
        great.lodes = self.find_lodes(&great);
        let mut drafts = drafts;
        let mut isles: Vec<Arc<Isle>> = std::iter::once(great).chain(strings).chain(around).map(Arc::new).collect();
        if !self.taken.is_empty() {
            isles.retain(|i| self.is_free(i.center, i.reach()));
            // Rising air needs both the island it's beside and the one it's for.
            let ends = [(cx, cz), (cx + 1, cz), (cx, cz + 1)].map(|(x, z)| self.great(x, z));
            drafts.retain(|d| {
                let from = ends.iter().min_by(|a, b| a.center.distance(d.center).total_cmp(&b.center.distance(d.center)));
                let to = ends.iter().find(|e| e.center == d.to);
                self.is_free(d.center, DRAFT_RADIUS + 1.0) && [from, to].iter().flatten().all(|e| self.is_free(e.center, e.reach()))
            });
        }
        let g = Arc::new(Group { isles, drafts });
        let mut cache = self.groups.lock();
        make_room(&mut cache, GROUP_CACHE);
        cache.insert((cx, cz), Arc::clone(&g));
        g
    }

    /// Where an island's iron is: a few small veins that show at the surface,
    /// with rusty rock round them. The most of it is in the stony world.
    fn find_lodes(&self, isle: &Isle) -> Vec<Lode> {
        if isle.kind == Kind::Cloud {
            return Vec::new();
        }
        let far = (isle.center.length() / CELL as f64).min(4.0);
        let many = if isle.home { 6 } else { 1 + (isle.radius / 70.0 + far * 0.4) as usize + isle.kind.is_rich() as usize };
        let mut out: Vec<Lode> = Vec::new();
        for i in 0..160u64 {
            let h = splitmix64(isle.id ^ splitmix64(0x10DE00 + i));
            let u = |k: u64| unit(splitmix64(h ^ splitmix64(k)));
            let p = isle.center + polar(u(1) * TAU, isle.radius * (0.2 + 0.68 * u(2)));
            // On whole, dry ground, clear of all that was built.
            let sound = [DVec2::ZERO, DVec2::X, DVec2::NEG_X, DVec2::Y, DVec2::NEG_Y].iter().all(|d| {
                let q = p + *d * 5.0;
                let (x, z) = (q.x.floor() as i32, q.y.floor() as i32);
                self.ground_of(isle, 0, q).is_some_and(|g| g.edge > 6.0 && g.water.is_none() && !g.bank && !g.ice && g.top - g.bottom > 12 && g.kind != Kind::Cloud)
                    && !(isle.home && (self.on_path(x, z) || self.near_ruin(x, z)))
            });
            if !sound || out.iter().any(|l| l.at.xz().distance(p) < isle.radius * 0.3) {
                continue;
            }
            let Some(g) = self.ground_of(isle, 0, p) else { continue };
            let size = DVec3::new(2.8, 2.2, 2.8) + 0.5 * u(3) + if isle.home { 0.0 } else { far * 0.12 };
            out.push(Lode::iron(DVec3::new(p.x, g.top as f64 - 0.6, p.y), size, 0.62));
            if out.len() == many {
                break;
            }
        }
        out
    }

    /// Every island that may reach into a square, by its corners.
    pub fn isles_in(&self, lo: DVec2, hi: DVec2) -> Vec<Arc<Isle>> {
        if self.terrain == Terrain::Torn {
            let near = |i: &&Arc<Isle>| i.center.distance(i.center.clamp(lo, hi)) < i.radius * 1.36 + 8.0;
            return self.seats_in(lo, hi).iter().flat_map(|s| self.group_of(s).isles.iter().filter(near).cloned()).collect();
        }
        let half = CELL as f64 / 2.0;
        let cell = |v: f64| ((v + half) / CELL as f64).floor() as i32;
        let mut out = Vec::new();
        for cz in cell(lo.y) - 1..=cell(hi.y) + 1 {
            for cx in cell(lo.x) - 1..=cell(hi.x) + 1 {
                for i in &self.group(cx, cz).isles {
                    let d = i.center - i.center.clamp(lo, hi);
                    if d.length() < i.radius * 1.36 + 8.0 {
                        out.push(Arc::clone(i));
                    }
                }
            }
        }
        out
    }

    /// The kind of the island at a point, if there is one.
    pub fn kind_at(&self, x: i32, z: i32) -> Option<Kind> {
        let p = middle(x, z);
        let isles = self.isles_in(p, p);
        self.ground(&isles, x, z).map(|g| g.kind)
    }

    /// The columns of rising air that may reach into a square.
    pub fn drafts_in(&self, lo: DVec2, hi: DVec2) -> Vec<Updraft> {
        if self.terrain == Terrain::Torn {
            let near = |d: &&Updraft| d.center.distance(d.center.clamp(lo, hi)) < DRAFT_RADIUS + 1.0;
            return self.seats_in(lo, hi).iter().flat_map(|s| self.group_of(s).drafts.iter().filter(near).copied()).collect();
        }
        let half = CELL as f64 / 2.0;
        let cell = |v: f64| ((v + half) / CELL as f64).floor() as i32;
        let mut out = Vec::new();
        for cz in cell(lo.y) - 1..=cell(hi.y) + 1 {
            for cx in cell(lo.x) - 1..=cell(hi.x) + 1 {
                let group = self.group(cx, cz);
                out.extend(group.drafts.iter().filter(|d| d.center.distance(d.center.clamp(lo, hi)) < DRAFT_RADIUS + 1.0));
            }
        }
        out
    }

    fn is_free(&self, center: DVec2, reach: f64) -> bool {
        self.taken.is_empty() || !columns_within(center, reach).any(|c| self.taken.contains(&c))
    }

    /// The island you start on, unless older land is in its place.
    fn home(&self) -> Option<Arc<Isle>> {
        let of = |g: &Group| g.isles.iter().find(|i| i.home).cloned();
        if self.terrain == Terrain::Torn { of(self.group_of(self.home_seat())) } else { of(&self.group(0, 0)) }
    }

    /// Whether the island you start on is this generator's own.
    pub fn has_home(&self) -> bool {
        self.taken.is_empty() || self.home().is_some()
    }

    // -- the ground ----------------------------------------------------------------

    /// The surface of an island, with rivers and lakes cut in.
    fn land(&self, isle: &Isle, p: DVec2) -> Land {
        let (mut h, zone, free) = self.raw_land(isle, p);
        let (mut water, mut bank, mut ice) = (None, None, false);
        let torn = isle.torn.is_some();
        // Nobody dug the pools on torn islands, nor measured out their banks.
        let ragged = if torn { self.shape.noise2(p.x / 9.0 + 12.0, p.y / 9.0) } else { 0.0 };
        for lake in &isle.lakes {
            let &Lake { center: c, radius, level, .. } = lake;
            let d = if torn { self.off_pool(p - c, radius) } else { (p - c).length() + self.detail.noise2(p.x / 9.0, p.y / 9.0) * 1.8 };
            let brim = if torn { 6.0 + ragged * 3.0 } else { 16.0 };
            if d < radius + brim {
                h = lerp(level as f64 + 1.0, h, smoothstep(radius, radius + brim, d));
                if d < radius && isle.kind == Kind::Frostpeaks {
                    h = level as f64 + 0.5;
                    ice = true;
                } else if d < radius {
                    h = level as f64 - 1.0 - (1.0 - (d / radius).powi(2)) * 7.0;
                    water = Some(Water { top: level as f64 + FILL, river: false });
                } else if d < radius + 3.0 + ragged * 2.0 {
                    bank = Some(level as f64 + FILL);
                }
            }
        }
        let q = p - isle.source;
        // How far out from the pool the rivers rise in.
        let out = q.length();
        if let Some((i, d, r)) = isle.nearest_river(q) {
            let half = isle.half_width(i, r);
            let (d, pool) = if torn {
                let rough = self.detail.noise2(p.x / 5.5, p.y / 5.5) * 0.55 + ragged * 0.6;
                // It goes over the edge at just the width it was measured for.
                let rough = rough * smoothstep(3.0, 14.0, isle.rivers[i].lip - r);
                ((d + rough * smoothstep(0.4, 1.4, d)).max(0.0), self.off_pool(q, POOL_RADIUS))
            } else {
                (d, out)
            };
            // The spring in the middle feeds every river.
            let from_pool = (pool - POOL_RADIUS).max(0.0) + half * (pool / POOL_RADIUS).min(1.0);
            // A stream that bends back past its pool is lower than the pool.
            let r = if torn && from_pool < d + 3.0 && out < POOL_RADIUS + 14.0 { r.min(POOL_EDGE) } else { r };
            let d = if out < POOL_RADIUS + 14.0 { d.min(from_pool) } else { d };
            let valley = isle.valley * (1.0 + ragged * 0.55);
            if d < half + valley {
                let top = isle.river_top(i, r);
                h = lerp(top + 0.3, h, smoothstep(half + 2.0, half + valley, d));
                if d < half {
                    h = top - isle.river_depth(i, r, d / half);
                    water = Some(Water { top, river: out > POOL_RADIUS });
                } else {
                    // Its banks hold it in.
                    let upstream = if torn { isle.river_top(i, r - 3.0) } else { top };
                    h = h.max(upstream + 0.01);
                    if d < half + 1.6 + ragged * 1.2 {
                        bank = Some(top);
                    }
                }
            }
        }
        let bank = water.is_none() && bank.is_some_and(|top| h.floor() < top + 1.2);
        let wild = zone.own * free;
        let wild = if wild > 0.0 { wild * self.dry(isle, p, if isle.torn.is_some() { 0.5 } else { 3.0 }) } else { 0.0 };
        Land { height: h, water, bank: bank && isle.kind != Kind::Frostpeaks, ice, zone, wild }
    }

    /// How far from the middle of a pool a point counts as: more than it is,
    /// so that the water keeps within its radius, and unevenly.
    fn off_pool(&self, q: DVec2, radius: f64) -> f64 {
        // Every pool is drawn out along some line of its own.
        let own = self.shape.noise2(radius * 9.7, radius * 5.3);
        let along = DVec2::from_angle(own * TAU);
        let long = DVec2::new(q.dot(along), q.dot(along.perp()) * (1.35 + own * 0.35));
        // Its shape is the same wherever it lies.
        let coves = self.shape.noise2(q.x / (radius * 0.8) + radius, q.y / (radius * 0.8)) + 0.55;
        long.length() + (coves.max(0.0) * radius * 0.27 + self.detail.noise2(q.x / 4.5, q.y / 4.5 + radius).max(-0.3) * 0.8) * smoothstep(0.1, 0.5, q.length() / radius)
    }

    /// The island ground at a column. Where two meet, the nearer middle wins.
    fn ground(&self, isles: &[Arc<Isle>], x: i32, z: i32) -> Option<Ground> {
        let p = middle(x, z);
        isles.iter().enumerate().filter_map(|(i, isle)| self.ground_of(isle, i as u16, p)).max_by(|a, b| a.edge.total_cmp(&b.edge))
    }

    /// The cell a river goes over the edge at into a column, if one does.
    fn fall_into(&self, col: &Column, lx: i32, lz: i32) -> Option<i32> {
        if col.at(lx, lz).is_some() {
            return None;
        }
        let sides = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        sides.iter().filter_map(|(dx, dz)| col.at(lx + dx, lz + dz)).filter(|g| g.water.is_some_and(|w| w.river)).map(|g| g.top + 1).max()
    }

    fn column(&self, at: IVec2) -> Arc<Column> {
        if let Some(c) = self.columns.lock().get(&at) {
            return Arc::clone(c);
        }
        let o = at * CHUNK_SIZE;
        let (lo, hi) = (o.as_dvec2() - 8.0, o.as_dvec2() + CHUNK_SIZE as f64 + 8.0);
        let isles = self.isles_in(lo, hi);
        let drafts = self.drafts_in(o.as_dvec2(), o.as_dvec2() + CHUNK_SIZE as f64);
        let mut ground = Vec::new();
        let (mut low, mut high) = (i32::MAX, i32::MIN);
        if !isles.is_empty() {
            for lz in -PAD..CHUNK_SIZE + PAD {
                for lx in -PAD..CHUNK_SIZE + PAD {
                    let g = self.ground(&isles, o.x + lx, o.y + lz);
                    if let Some(g) = g {
                        low = low.min(g.bottom);
                        high = high.max(g.water.map_or(g.top, |w| w.cell() + 1).max(g.top));
                    }
                    ground.push(g);
                }
            }
        }
        let c = Arc::new(Column { isles, drafts, ground, low, high });
        let mut cache = self.columns.lock();
        make_room(&mut cache, COLUMN_CACHE);
        cache.insert(at, Arc::clone(&c));
        c
    }

    // -- home ------------------------------------------------------------------------

    fn lay_out(&mut self) {
        let home = self.great(0, 0);
        let l = home.center + polar(home.rivers[0].heading - 0.62, home.radius * 0.78);
        let (path, lamps) = self.lay_path(&home, DVec2::new(l.x.floor() + 0.5, l.y.floor() + 7.0));
        let along = path.iter().filter(|(x, z)| (x + z * 3).rem_euclid(17) == 0).map(|(x, z)| (middle(*x, *z), 12.0));
        self.layout.quiet = along.chain([(l, 24.0)]).collect();
        // The ground is settled now, so heights can be read off it.
        self.layout = Layout { path, lamps, ..self.build_on(&home, l) };
    }

    fn build_on(&self, home: &Isle, l: DVec2) -> Layout {
        let beside = |r: f64, off: f64| {
            let side = home.river_point(0, r) + home.river_course(0, r).perp() * off;
            whole(side, home.river_top(0, r) as i32)
        };
        // The mill stands on the river's bank, level with the water its wheel
        // dips into.
        let mut mill = beside(74.0, 8.0);
        let water = |c: IVec3| self.land(home, middle(c.x, c.z)).water;
        let mut wheel = (IVec3::X, 18);
        for dir in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
            if let Some(k) = (5..wheel.1).find(|k| water(mill + dir * *k).is_some()) {
                wheel = (dir, k);
            }
        }
        // Room for the wheel to stand in the stream.
        wheel.1 += 2;
        let race = water(mill + wheel.0 * wheel.1);
        mill.y = race.map_or(mill.y, |w| w.cell());
        let race = race.map_or(WATER, |w| w.block(mill.y));
        let lighthouse = whole(l, self.land(home, l).height.floor() as i32);
        Layout { mill, lighthouse, wheel, race, orchard: beside(52.0, -30.0), path: Default::default(), lamps: Vec::new(), quiet: self.layout.quiet.clone() }
    }

    /// Columns of the old path, three wide with ragged edges.
    fn lay_path(&self, home: &Isle, to: DVec2) -> (FxHashSet<(i32, i32)>, Vec<(i32, i32)>) {
        let bank = |r: f64, off: f64| home.river_point(0, r) + home.river_course(0, r).perp() * off;
        let mut line: Vec<DVec2> = (0..7).map(|i| bank(34.0 + i as f64 * 5.0, 12.0)).collect();
        // Past the mill's landward side, then straight over the river.
        line.extend([bank(74.0, 17.0), bank(84.0, 14.0), bank(BRIDGE_AT, 9.0), bank(BRIDGE_AT, -9.0)]);
        let from = *line.last().unwrap();
        // Up to the lighthouse door, on its +Z side.
        let side = (to - from).perp().normalize();
        line.extend((1..=24).map(|i| {
            let k = i as f64 / 24.0;
            from.lerp(to, k) + side * (k * TAU).sin() * 6.0
        }));
        let mut out = FxHashSet::default();
        let (mut lamps, mut walked) = (Vec::new(), 0.0);
        for w in line.windows(2) {
            let n = ((w[1] - w[0]).length() * 2.0).ceil() as i32;
            for i in 0..=n {
                let c = w[0].lerp(w[1], i as f64 / n as f64);
                walked += (w[1] - w[0]).length() / n as f64;
                if walked > 30.0 {
                    walked = 0.0;
                    let p = c + (w[1] - w[0]).normalize().perp() * 3.0;
                    lamps.push((p.x.floor() as i32, p.y.floor() as i32));
                }
                for dz in -2..=2 {
                    for dx in -2..=2 {
                        let (x, z) = (c.x.floor() as i32 + dx, c.y.floor() as i32 + dz);
                        if (middle(x, z) - c).length() < 1.25 + 0.5 * unit(hash2(self.seed ^ 0x9A7, x, z)) {
                            out.insert((x, z));
                        }
                    }
                }
            }
        }
        // And one at each corner of the bridge.
        let half = home.half_width(0, BRIDGE_AT) + 1.6;
        let dir = home.river_course(0, BRIDGE_AT);
        for (off, along) in [(half, 2.6), (half, -2.6), (-half, 2.6), (-half, -2.6)] {
            let p = bank(BRIDGE_AT, off) + dir * along;
            lamps.push((p.x.floor() as i32, p.y.floor() as i32));
        }
        lamps.retain(|l| !out.contains(l));
        (out, lamps)
    }

    fn near_ruin(&self, x: i32, z: i32) -> bool {
        [self.layout.mill, self.layout.lighthouse].iter().any(|c| (c.x - x).abs() < 11 && (c.z - z).abs() < 11)
    }

    fn on_path(&self, x: i32, z: i32) -> bool {
        self.layout.path.contains(&(x, z))
    }

    // -- chunks ------------------------------------------------------------------------

    pub fn column_max_y(&self, col: ColumnPos) -> i32 {
        if col.1 == 0 {
            return self.below.max_y(col.0);
        }
        let c = self.column(col.0);
        if c.high == i32::MIN {
            // A crown can still lean out from next door.
            return if c.isles.is_empty() { i32::MIN } else { c.isles.iter().map(|i| i.base).max().unwrap() + 70 + GIANT_MAX };
        }
        let o = col.0 * CHUNK_SIZE + CHUNK_SIZE / 2;
        let tall = [self.layout.mill, self.layout.lighthouse].iter().any(|r| (o.x - r.x).abs() < 40 && (o.y - r.z).abs() < 40);
        let giants = if c.isles.iter().all(|i| matches!(i.kind, Kind::Meadow | Kind::Plains) && i.sides.iter().all(|s| s.kind == Kind::Meadow)) { 0 } else { GIANT_MAX - TREE_MAX_EXTRA };
        let trees = if self.terrain == Terrain::Torn { boughs::HIGH } else { TREE_MAX_EXTRA };
        c.high + 8 + trees + giants + if tall { 20 } else { 0 }
    }

    /// The underside of each cell of a column: see `Heights::bottom`.
    pub fn undersides(&self, col: ColumnPos) -> Box<[i32; CHUNK_AREA]> {
        if col.1 == 0 {
            return Box::new([i32::MIN; CHUNK_AREA]);
        }
        let mut out = Box::new([i32::MAX; CHUNK_AREA]);
        let c = self.column(col.0);
        if !c.isles.is_empty() {
            for z in 0..CHUNK_SIZE {
                for x in 0..CHUNK_SIZE {
                    if let Some(g) = c.at(x, z) {
                        out[column_index(x, z)] = g.bottom;
                    }
                }
            }
        }
        out
    }

    pub(crate) fn generate(&self, pos: ChunkPos, caves: &Caves) -> BlockStorage {
        let o = pos.origin();
        let col = self.column(IVec2::new(pos.0.x, pos.0.z));
        let max = self.column_max_y(pos.column());
        // Falls reach down beside their island.
        let falls = !col.ground.is_empty() && col.isles.iter().any(|i| !i.rivers.is_empty() && o.y <= i.base && o.y + CHUNK_SIZE > i.base - FALL_LENGTH - 60);
        let lifted = col.drafts.iter().any(|d| d.low < o.y + CHUNK_SIZE && d.high >= o.y);
        let foot = col.isles.iter().map(|i| i.base - 40 - i.hang).min().unwrap_or(i32::MAX);
        let empty = col.isles.is_empty() || o.y > max || o.y + CHUNK_SIZE <= col.low.min(foot) && !falls;
        if empty && !lifted {
            return BlockStorage::Uniform(AIR);
        }
        let mut blocks = vec![AIR; CHUNK_VOLUME];
        for d in &col.drafts {
            for lz in 0..CHUNK_SIZE {
                for lx in 0..CHUNK_SIZE {
                    if middle(o.x + lx, o.z + lz).distance(d.center) < DRAFT_RADIUS {
                        for ly in (d.low - o.y).max(0)..(d.high - o.y + 1).min(CHUNK_SIZE) {
                            blocks[local_index(lx, ly, lz)] = UPDRAFT;
                        }
                    }
                }
            }
        }
        if empty {
            return BlockStorage::from_dense(&blocks);
        }
        let has_ground = !col.ground.is_empty() && col.low < o.y + CHUNK_SIZE && col.high >= o.y;
        let deep = has_ground && col.isles.iter().any(|i| i.radius > 45.0);
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (o.x + lx, o.z + lz);
                if falls && let Some(top) = self.fall_into(&col, lx, lz) {
                    // It frays into nothing on its way down.
                    for ly in (top - fall_length(x, z) - o.y).max(0)..(top - o.y + 1).min(CHUNK_SIZE) {
                        blocks[local_index(lx, ly, lz)] = WATERFALL;
                    }
                    continue;
                }
                let Some(g) = has_ground.then(|| col.at(lx, lz)).flatten() else {
                    if col.at(lx, lz).is_none()
                        && let Some((top, long)) = self.vine(&col, x, z, lx, lz)
                    {
                        for ly in (top - long - o.y).max(0)..(top - o.y + 1).min(CHUNK_SIZE) {
                            blocks[local_index(lx, ly, lz)] = VINE;
                        }
                    }
                    continue;
                };
                let isle = &col.isles[g.isle as usize];
                let sandy = g.bank && self.sandbank(x, z);
                // The drop into a river is no cliff.
                let slope = if g.bank { 0 } else { col.slope(lx, lz, g.top) };
                for ly in (g.bottom - o.y).max(0)..CHUNK_SIZE {
                    let y = o.y + ly;
                    let i = local_index(lx, ly, lz);
                    if y > g.top {
                        let Some(water) = g.water else { break };
                        if y <= water.cell() {
                            blocks[i] = water.block(y);
                        } else if y == water.cell() + 1 && isle.home && water.river && self.on_path(x, z) {
                            // The bridge.
                            blocks[i] = HARDWOOD_SLAB;
                        } else {
                            break;
                        }
                        continue;
                    }
                    if !g.gap(y) {
                        let top = g.surface(y);
                        blocks[i] = self.earth(isle, x, y, z, g, top, sandy, if top == g.top { slope } else { 0 });
                    }
                }
            }
        }
        if deep {
            self.hollow_out(&mut blocks, o, &col, caves);
            caves.place_coal(&mut blocks, o);
            caves.place_crystals(&mut blocks, o, col.isles.iter().map(|i| i.base).max().unwrap_or(ISLAND_Y) - 26);
            self.dress(&mut blocks, o, &col, caves);
        }
        let mut put = |p: IVec3, b: BlockId, wood: bool| {
            let l = p - o;
            if l.cmpge(IVec3::ZERO).all() && l.cmplt(IVec3::splat(CHUNK_SIZE)).all() {
                let cur = &mut blocks[local_index(l.x, l.y, l.z)];
                if *cur == AIR || wood && cur.is_leaves() {
                    *cur = b;
                }
            }
        };
        for g in self.giants(&col, o) {
            let lo = o - g.root;
            g.raise(lo, lo + CHUNK_SIZE - 1, |d, b, wood| put(g.root + d, b, wood));
        }
        for t in self.trees(&col, o) {
            self.raise(&t, |d, b, wood| put(t.root + d, b, wood));
        }
        self.boulders(&mut blocks, o, &col);
        self.stamp(&mut blocks, o);
        self.plants(&mut blocks, o, &col);
        if col.isles.iter().any(|i| i.home) {
            for &(x, z) in &self.layout.lamps {
                let Some(g) = self.ground(&col.isles, x, z).filter(|g| g.water.is_none()) else { continue };
                for (up, b) in [(1, HARDWOOD_LOG), (2, HARDWOOD_LOG), (3, LANTERN)] {
                    let l = IVec3::new(x, g.top + up, z) - o;
                    if l.cmpge(IVec3::ZERO).all() && l.cmplt(IVec3::splat(CHUNK_SIZE)).all() {
                        blocks[local_index(l.x, l.y, l.z)] = b;
                    }
                }
            }
        }
        BlockStorage::from_dense(&blocks)
    }

    /// A vine hanging down the side of an island next to a column of sky: its
    /// top, and how far it reaches below that.
    fn vine(&self, col: &Column, x: i32, z: i32, lx: i32, lz: i32) -> Option<(i32, i32)> {
        if col.ground.is_empty() || col.isles.iter().all(|i| i.hang == 0) || self.detail.noise2(x as f64 / 5.0, z as f64 / 5.0 + 40.0) < 0.6 {
            return None;
        }
        let sides = [(1, 0), (-1, 0), (0, 1), (0, -1)];
        let g = sides.iter().filter_map(|(dx, dz)| col.at(lx + dx, lz + dz)).filter(|g| g.water.is_none()).max_by_key(|g| g.top)?;
        let hang = col.isles[g.isle as usize].hang;
        (hang > 0).then(|| (g.top, hang * 3 / 4 + (hash2(self.seed ^ 0x71E5, x, z) >> 9) as i32 % (hang / 2 + 1)))
    }

    /// Whether a bank here is sand, or grass right down to the water.
    fn sandbank(&self, x: i32, z: i32) -> bool {
        self.detail.noise2(x as f64 / 21.0 + 70.0, z as f64 / 21.0) > 0.34
    }

    /// What lies on top of an island where nothing is steep, wet or built.
    fn cover(&self, isle: &Isle, kind: Kind, x: i32, z: i32, top: i32) -> BlockId {
        let patch = |scale: f64, off: f64| self.detail.noise2(x as f64 / scale + off, z as f64 / scale - off);
        match kind {
            Kind::Meadow | Kind::Wildwood | Kind::Plains | Kind::Hills => GRASS,
            Kind::Sands => SAND,
            Kind::Amberwood if self.wooded(kind, x, z) + patch(7.0, 15.0) * 0.35 > 0.42 => LEAF_LITTER,
            Kind::Amberwood => GRASS,
            // Bare rock where the wind sweeps the tables.
            Kind::Mesa if top > isle.base + 14 && patch(15.0, 25.0) > 0.1 => strata(top),
            Kind::Mesa => RED_SAND,
            Kind::Frostpeaks => SNOW,
            Kind::Toadstool => SPORE_TURF,
            Kind::Crystal if self.hills.noise2(x as f64 / 38.0 - 60.0, z as f64 / 38.0) + patch(6.0, 35.0) * 0.25 > -0.02 => GRASS,
            Kind::Crystal => MARBLE,
            Kind::Cloud => self.cloud(x, top, z),
        }
    }

    fn cloud(&self, x: i32, y: i32, z: i32) -> BlockId {
        cloud_colour(self.veins.noise3(x as f64 / 70.0, y as f64 / 26.0, z as f64 / 70.0))
    }

    /// What the ground is made of at a depth below its surface.
    #[allow(clippy::too_many_arguments)]
    fn earth(&self, isle: &Isle, x: i32, y: i32, z: i32, g: Ground, top: i32, sandy: bool, slope: i32) -> BlockId {
        let h = hash3(self.seed ^ 0x11, x, y, z);
        let depth = top - y;
        if y < g.rock {
            return self.shard_block(IVec3::new(x, y, z));
        }
        if depth == 0 && g.water.is_some() {
            // Springs well up out of a patch of mossy rock.
            if isle.spring_at(x, z).is_some() {
                return SPRING;
            }
            if [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1)].iter().any(|(dx, dz)| isle.spring_at(x + dx, z + dz).is_some()) {
                return MOSSY_STONE;
            }
        }
        if g.kind == Kind::Cloud {
            return self.cloud(x, y, z);
        }
        if depth < 12
            && g.water.is_none()
            && let Some(b) = lodes::turn(&isle.lodes, self.seed, IVec3::new(x, y, z))
        {
            return b;
        }
        // Veins of floating rock hold the island up, thickest below.
        if depth > 12.min(isle.radius as i32 / 4) {
            let deep = (y - g.bottom) as f64 / (g.top - g.bottom).max(1) as f64;
            let (px, py, pz) = (x as f64, y as f64, z as f64);
            let floats = if isle.torn.is_some() {
                // Ragged pockets: seams of an even width look drawn on.
                let v = self.veins.noise3(px / 19.0, py / 11.0, pz / 19.0);
                let least = 0.66 - 0.22 * (1.0 - deep);
                v > least - 0.25 && v + 0.25 * self.veins.noise3(px / 5.0, py / 4.0, pz / 5.0 + 300.0) > least
            } else {
                self.veins.noise3(px / 34.0, py / 26.0, pz / 34.0).abs() < 0.045 + 0.05 * (1.0 - deep)
            };
            if floats {
                return FLOATSTONE;
            }
        }
        if g.ice && depth < 4 {
            return ICE;
        }
        // Each kind of island has a skin of its own over the same rock.
        match g.kind {
            Kind::Sands if g.water.is_none() && depth < 5 && slope < 6 => return if depth < 3 { SAND } else { DRY_ROCK },
            Kind::Mesa if g.water.is_none() => {
                let sand = self.cover(isle, g.kind, x, z, top) == RED_SAND && slope < 3;
                return match depth {
                    0..=1 if sandy => SAND,
                    0..=2 if sand => RED_SAND,
                    _ if y > isle.base - 32 => strata(y),
                    _ if y > isle.base - 35 - (h % 3) as i32 => RED_ROCK,
                    _ => STONE,
                };
            }
            Kind::Frostpeaks => {
                // Snow lies on all but the sheerest faces.
                let hold = 4.5 + self.detail.noise2(x as f64 / 13.0, z as f64 / 13.0 + 90.0) * 1.6;
                return if depth < 3 && (slope as f64) < hold { SNOW } else { STONE };
            }
            Kind::Crystal if g.water.is_none() => {
                let grass = slope < 3 && self.cover(isle, g.kind, x, z, top) == GRASS;
                let tip = y - g.bottom < 7 && g.top - g.bottom > 14 && self.plates(middle(x, z), PLATE, 0x91A7E).0.is_multiple_of(6);
                return match depth {
                    0 if grass => GRASS,
                    1..=2 if grass => DIRT,
                    0..=9 => MARBLE,
                    // Pillars are marble all the way to the ground.
                    _ if y > isle.base => MARBLE,
                    // The points it hangs in end in crystal.
                    _ if tip => if (isle.id >> 11).is_multiple_of(2) { SKY_QUARTZ } else { DAWN_QUARTZ },
                    _ => STONE,
                };
            }
            _ => {}
        }
        match depth {
            _ if y == g.bottom && h.is_multiple_of(3) => GRAVEL,
            0 if g.water.is_some() => match self.detail.noise2(x as f64 / 9.0, z as f64 / 9.0 + 30.0) {
                n if n > 0.3 => GRAVEL,
                n if n < -0.35 => CLAY,
                _ => SAND,
            },
            0 if isle.home && self.on_path(x, z) => if h.is_multiple_of(7) { COBBLESTONE } else { GRAVEL },
            0 | 1 if sandy => SAND,
            0 if slope >= 4 => STONE,
            0 if slope == 3 && h.is_multiple_of(3) => MOSSY_STONE,
            0 if g.kind == Kind::Wildwood && self.detail.noise2(x as f64 / 11.0 - 30.0, z as f64 / 11.0) > 0.62 => MOSSY_STONE,
            0 => self.cover(isle, g.kind, x, z, top),
            1..=3 if slope >= 4 => STONE,
            1..=3 if g.water.is_some() => CLAY,
            1..=3 => DIRT,
            _ => STONE,
        }
    }

    /// Weathered rocks lying in the grass.
    fn boulders(&self, blocks: &mut [BlockId], o: IVec3, col: &Column) {
        const CELL: i32 = 26;
        for cz in (o.z - 4).div_euclid(CELL)..=(o.z + CHUNK_SIZE + 4).div_euclid(CELL) {
            for cx in (o.x - 4).div_euclid(CELL)..=(o.x + CHUNK_SIZE + 4).div_euclid(CELL) {
                let k = hash2(self.seed ^ 0xB01D, cx, cz);
                let (x, z) = (cx * CELL + (k >> 8 & 0xFFFF) as i32 % CELL, cz * CELL + (k >> 16 & 0xFFFF) as i32 % CELL);
                if !k.is_multiple_of(5) || self.near_ruin(x, z) || self.on_path(x, z) {
                    continue;
                }
                let Some(g) = self.ground(&col.isles, x, z).filter(|g| g.water.is_none() && !g.ice && g.edge > 5.0) else { continue };
                let Some((rock, grown)) = g.kind.boulder() else { continue };
                let size = 1.3 + unit(splitmix64(k)) * 1.5;
                let c = DVec3::new(x as f64 + 0.5, g.top as f64 + size * 0.35, z as f64 + 0.5);
                for dy in -3..=4 {
                    for dz in -4..=4 {
                        for dx in -4..=4 {
                            let p = IVec3::new(x + dx, g.top + dy, z + dz);
                            let l = p - o;
                            if l.cmplt(IVec3::ZERO).any() || l.cmpge(IVec3::splat(CHUNK_SIZE)).any() {
                                continue;
                            }
                            let v = (p.as_dvec3() + 0.5 - c) / DVec3::new(1.0, 0.8, 1.15);
                            let bump = unit(hash3(self.seed ^ 0xB0, p.x, p.y, p.z)) * 0.5;
                            if v.length() + bump < size + 0.2 {
                                let bare = hash3(self.seed ^ 0xB2, p.x, p.y, p.z).is_multiple_of(3);
                                blocks[local_index(l.x, l.y, l.z)] = if bare { rock } else { grown };
                            }
                        }
                    }
                }
            }
        }
    }

    /// Long grass, flowers in drifts, ferns under trees, reeds and lily pads.
    fn plants(&self, blocks: &mut [BlockId], o: IVec3, col: &Column) {
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let Some(g) = (!col.ground.is_empty()).then(|| col.at(lx, lz)).flatten() else { continue };
                self.plant(blocks, o, col, lx, lz, g, g.water.map_or(g.top, |w| w.cell()) + 1);
                // And under whatever hangs over.
                for (foot, _) in g.gaps.iter().filter(|g| g.0 <= g.1) {
                    self.plant(blocks, o, col, lx, lz, g, *foot);
                }
            }
        }
    }

    /// What grows at one spot, whose first cell of air is at `y`.
    #[allow(clippy::too_many_arguments)]
    fn plant(&self, blocks: &mut [BlockId], o: IVec3, col: &Column, lx: i32, lz: i32, g: Ground, y: i32) {
        let (x, z, y) = (o.x + lx, o.z + lz, y - o.y);
        // At the very foot of a chunk there's no telling what's below.
        if !(1..CHUNK_SIZE).contains(&y) {
            return;
        }
        let i = local_index(lx, y, lz);
        let below = blocks[local_index(lx, y - 1, lz)];
        if blocks[i] != AIR {
            return;
        }
        let k = hash2(self.seed ^ 0xF10E, x, z);
        let roll = unit(splitmix64(k));
        let at = |scale: f64, off: f64| self.forest.noise2(x as f64 / scale + off, z as f64 / scale - off);
        if below.is_water() {
            if g.water.is_some_and(|w| !w.river) && at(11.0, 300.0) > 0.25 && roll < 0.3 && g.top >= o.y + y - 6 {
                blocks[i] = LILY_PAD;
            }
            return;
        }
        if g.bank && matches!(below, GRASS | SAND) && at(13.0, 200.0) > 0.1 && roll < 0.4 {
            for up in 0..1 + (k >> 9 & 0xFFFF) as i32 % 3 {
                if y + up < CHUNK_SIZE && blocks[local_index(lx, y + up, lz)] == AIR {
                    blocks[local_index(lx, y + up, lz)] = REEDS;
                }
            }
            return;
        }
        let isle = &col.isles[g.isle as usize];
        let mut stack = |b: BlockId, tall: i32| {
            for up in 0..tall.min(CHUNK_SIZE - y) {
                let i = local_index(lx, y + up, lz);
                if blocks[i] != AIR {
                    break;
                }
                blocks[i] = b;
            }
        };
        match below {
            GRASS => {}
            LEAF_LITTER => {
                // A patch of pumpkins here and there.
                match roll {
                    r if r < 0.10 && at(17.0, 700.0) > 0.66 => stack(PUMPKIN, 1),
                    r if r < 0.012 => stack(TOADSTOOL, 1),
                    r if r < 0.10 => stack(FERN, 1),
                    r if r < 0.15 => stack(TALL_GRASS, 1),
                    _ => {}
                }
                return;
            }
            RED_SAND | SAND if below == RED_SAND || g.kind == Kind::Sands && !g.bank => {
                // Never two cactuses side by side.
                if roll < 0.02 && (x + z).rem_euclid(3) == 0 && at(60.0, 800.0) > -0.3 {
                    stack(CACTUS, 1 + (k >> 9) as i32 % 4);
                } else if roll > 0.985 - 0.03 * smoothstep(0.0, 0.6, at(30.0, 820.0)) {
                    stack(DRY_SHRUB, 1);
                }
                return;
            }
            SNOW => {
                if roll < 0.004 + 0.12 * smoothstep(0.35, 0.7, at(22.0, 840.0)) && g.top < isle.base + 40 {
                    stack(FROSTBELL, 1);
                }
                return;
            }
            SPORE_TURF => {
                let drift = smoothstep(0.1, 0.6, at(19.0, 860.0));
                match roll {
                    r if r < 0.006 + 0.03 * drift => stack(GLOWSHROOM, 1),
                    r if r < 0.03 + 0.09 * drift => stack(TOADSTOOL, 1),
                    r if r < 0.07 + 0.09 * drift => stack(FERN, 1),
                    _ => {}
                }
                return;
            }
            MARBLE if g.kind == Kind::Crystal => {
                if roll < 0.004 + 0.05 * smoothstep(0.35, 0.7, at(15.0, 880.0)) {
                    stack(PRISM_SHARD, 1);
                }
                return;
            }
            CLOUD | ROSE_CLOUD | DUSK_CLOUD => {
                if roll < 0.3 * smoothstep(0.25, 0.65, at(21.0, 900.0)) {
                    stack(STARFLOWER, 1);
                }
                return;
            }
            _ => return,
        }
        // Drifts of one flower, each fading into the next.
        let drift = at(26.0, 100.0);
        let kinds = [BUTTERCUP, POPPY, DAISY, CORNFLOWER];
        let kind = kinds[((at(58.0, 150.0) * 2.2 + 2.0).clamp(0.0, 3.99)) as usize];
        let shade = self.wooded(g.kind, x, z);
        let bright = if matches!(g.kind, Kind::Meadow | Kind::Plains) { 1.0 } else { 0.35 };
        let flowers = (0.03 + 0.34 * smoothstep(0.18, 0.62, drift) * (1.0 - shade)) * bright;
        let (flowers, grass) = if isle.torn.is_some() {
            // Mostly plain lawn, with a tuft here and there and a few drifts.
            (flowers * 0.35, 0.006 + 0.09 * smoothstep(0.45, 0.8, at(29.0, 0.0)))
        } else {
            (flowers, 0.16 + 0.34 * smoothstep(-0.3, 0.5, at(34.0, 0.0)))
        };
        if g.kind == Kind::Wildwood && roll > 0.988 {
            blocks[i] = TOADSTOOL;
        } else if roll < flowers {
            blocks[i] = if (k >> 24).is_multiple_of(7) { kinds[(k >> 28) as usize % 4] } else { kind };
        } else if roll < flowers + grass {
            blocks[i] = if (k >> 33) % 100 < (shade * 55.0) as u64 { FERN } else { TALL_GRASS };
        }
    }

    /// How wooded a place is, 0 to 1.
    fn wooded(&self, kind: Kind, x: i32, z: i32) -> f64 {
        let bias = kind.woods();
        smoothstep(0.08, 0.5, self.forest.fbm2(x as f64 / 120.0, z as f64 / 120.0, 3) + bias)
    }

    /// Every block of a tree (see [`grow`]).
    fn raise(&self, t: &Tree, put: impl FnMut(IVec3, BlockId, bool)) {
        if self.terrain == Terrain::Torn { boughs::raise(t, put) } else { grow(t, put) }
    }

    /// How far to the side trees reach.
    fn tree_reach(&self) -> i32 {
        if self.terrain == Terrain::Torn { boughs::REACH } else { TREE_REACH }
    }

    fn trees(&self, col: &Column, o: IVec3) -> Vec<Tree> {
        let reach = self.tree_reach();
        let cell = |v: i32| v.div_euclid(TREE_CELL);
        let mut out = Vec::new();
        for cz in cell(o.z - reach)..=cell(o.z + CHUNK_SIZE - 1 + reach) {
            for cx in cell(o.x - reach)..=cell(o.x + CHUNK_SIZE - 1 + reach) {
                out.extend(self.tree_at(&col.isles, cx, cz));
            }
        }
        out
    }

    /// The tree in one cell of the scatter, if any.
    fn tree_at(&self, isles: &[Arc<Isle>], cx: i32, cz: i32) -> Option<Tree> {
        let k = hash2(self.seed ^ 0x7E11, cx, cz);
        let x = cx * TREE_CELL + 1 + (k % 5) as i32;
        let z = cz * TREE_CELL + 1 + ((k >> 8) % 5) as i32;
        let c = self.layout.orchard;
        let orchard = ((x - c.x) as f64).hypot((z - c.z) as f64) < ORCHARD_RADIUS;
        // Planted in rows, with a few gone.
        let (x, z) = if orchard { (cx * TREE_CELL + 3, cz * TREE_CELL + 3) } else { (x, z) };
        let g = self.ground(isles, x, z)?;
        let isle = &isles[g.isle as usize];
        let wood = self.wooded(g.kind, x, z);
        let density = match g.kind {
            _ if orchard => 0.85,
            Kind::Mesa | Kind::Toadstool | Kind::Sands => return None,
            Kind::Crystal => 0.02 + 0.3 * wood,
            Kind::Cloud => 0.015 + 0.3 * wood,
            // None above the tree line.
            Kind::Frostpeaks if g.top > isle.base + 48 => return None,
            Kind::Amberwood => 0.05 + 0.5 * wood,
            _ => 0.03 + 0.62 * wood,
        };
        let crowded = (-1..=1).any(|d| self.on_path(x + d, z) || self.on_path(x, z + d)) || self.near_ruin(x, z);
        if unit(splitmix64(k)) >= density || crowded || g.water.is_some() || g.ice || g.bank || g.edge < 2.5 {
            return None;
        }
        let root = IVec3::new(x, g.top, z);
        let steep = self.ground(isles, x + 1, z).is_none_or(|n| (n.top - g.top).abs() >= 3);
        let hole = isle.mouths.iter().flatten().any(|(p, r)| (root.as_dvec3() + 0.5 - *p).length() < r + 1.5);
        if steep || hole || g.kind == Kind::Crystal && self.cover(isle, g.kind, x, z, g.top) != GRASS {
            return None;
        }
        // Each wood has a character of its own.
        let grove = self.forest.noise2(x as f64 / 150.0 + 500.0, z as f64 / 150.0);
        let pick = (k >> 20) % 10;
        // One meadow in three is all pale trunks and blossom.
        let pink = !isle.home && g.kind == Kind::Meadow && isle.id.is_multiple_of(3);
        // Half of those near water are willows, and a few trees are dead.
        let by_water = || [(6, 0), (-6, 0), (0, 6), (0, -6)].iter().any(|(dx, dz)| self.ground(isles, x + dx, z + dz).is_some_and(|g| g.water.is_some()));
        let kind = match g.kind {
            _ if orchard => TreeKind::Fruit,
            _ if isle.torn.is_some() && (k >> 40).is_multiple_of(60) => TreeKind::Snag,
            _ if isle.torn.is_some() && (k >> 32).is_multiple_of(2) && by_water() => TreeKind::Willow,
            Kind::Amberwood => if pick == 0 { TreeKind::Pale } else { TreeKind::Amber },
            Kind::Frostpeaks => TreeKind::SnowFir,
            Kind::Cloud => TreeKind::Blossom,
            Kind::Crystal => if pick < 6 { TreeKind::Pale } else { TreeKind::Blossom },
            Kind::Wildwood => match pick {
                0..=1 => TreeKind::Oak,
                2..=6 => TreeKind::Hardwood,
                _ if grove > 0.0 => TreeKind::Fir,
                7 => TreeKind::GreatOak,
                _ => TreeKind::Hardwood,
            },
            // Resin comes from these.
            Kind::Hills if pick == 0 => TreeKind::Amber,
            _ if pink => if grove > -0.1 { TreeKind::Blossom } else { TreeKind::Pale },
            _ if isle.radius < 20.0 => if pick < 7 { TreeKind::Oak } else { TreeKind::Blossom },
            _ if wood < 0.12 => [TreeKind::GreatOak, TreeKind::GreatOak, TreeKind::Blossom, TreeKind::Oak][pick as usize % 4],
            _ if grove > 0.35 => if pick < 8 { TreeKind::Pale } else { TreeKind::Oak },
            _ if grove < -0.4 => if pick < 8 { TreeKind::Blossom } else { TreeKind::Pale },
            _ => match pick {
                0 => TreeKind::GreatOak,
                1 => TreeKind::Fruit,
                2..=4 => TreeKind::Hardwood,
                _ => TreeKind::Oak,
            },
        };
        Some(Tree::new(root, kind, splitmix64(k ^ 0xF00D)))
    }

    fn giants(&self, col: &Column, o: IVec3) -> Vec<Giant> {
        let cell = |v: i32| v.div_euclid(GIANT_CELL);
        let mut out = Vec::new();
        for cz in cell(o.z - GIANT_REACH)..=cell(o.z + CHUNK_SIZE - 1 + GIANT_REACH) {
            for cx in cell(o.x - GIANT_REACH)..=cell(o.x + CHUNK_SIZE - 1 + GIANT_REACH) {
                let near = |g: &Giant| g.root.y - 6 < o.y + CHUNK_SIZE && g.root.y + GIANT_MAX >= o.y;
                out.extend(self.giant_at(&col.isles, cx, cz).filter(near));
            }
        }
        out
    }

    /// The giant in one cell of their scatter, if any.
    fn giant_at(&self, isles: &[Arc<Isle>], cx: i32, cz: i32) -> Option<Giant> {
        let k = hash2(self.seed ^ 0x61A47, cx, cz);
        let x = cx * GIANT_CELL + 3 + (k % 16) as i32;
        let z = cz * GIANT_CELL + 3 + ((k >> 8) % 16) as i32;
        let g = self.ground(isles, x, z)?;
        let isle = &isles[g.isle as usize];
        let pick = (k >> 24) % 8;
        let (kind, chance) = match g.kind {
            Kind::Meadow | Kind::Frostpeaks | Kind::Plains | Kind::Hills | Kind::Sands => return None,
            Kind::Wildwood => (GiantKind::Elder, 0.55 * self.wooded(g.kind, x, z)),
            Kind::Amberwood => (GiantKind::Maple, 0.3),
            Kind::Mesa => if pick == 0 { (GiantKind::Arch, 0.6) } else { (GiantKind::Hoodoo, 0.3) },
            Kind::Toadstool => (GiantKind::Toadstool, 0.8),
            Kind::Crystal => (GiantKind::Spire, 0.7),
            Kind::Cloud => (GiantKind::Puff, 0.3),
        };
        if unit(splitmix64(k)) >= chance || g.water.is_some() || g.ice || g.bank || isle.radius < 12.0 {
            return None;
        }
        let giant = Giant { root: IVec3::new(x, g.top, z), kind, shape: splitmix64(k ^ 0x61A) };
        let foot = giant.foot();
        // Level enough to stand on, and nothing hollow under it.
        let level = (0..4).all(|i| {
            let p = polar(i as f64 * FRAC_PI_2, foot);
            self.ground(isles, x + p.x as i32, z + p.y as i32).is_some_and(|n| (n.top - g.top).abs() <= 3 && n.water.is_none() && !n.ice)
        });
        let hole = isle.mouths.iter().flatten().any(|(p, r)| (giant.root.as_dvec3() + 0.5 - *p).length() < r + foot);
        (g.edge > foot + 1.0 && level && !hole).then_some(giant)
    }

    fn stamp(&self, blocks: &mut [BlockId], o: IVec3) {
        // Testing every block is slow, so only chunks a ruin touches do it.
        let l = &self.layout;
        let near = |c: IVec3, r: i32| (o + 16 - c).abs().cmple(IVec3::new(r, 28, r) + 16).all();
        let (mill, light) = (near(l.mill, 20), near(l.lighthouse, 6));
        if !mill && !light || !self.has_home() {
            return;
        }
        for (i, b) in blocks.iter_mut().enumerate() {
            let p = o + IVec3::from(oc_core::local_xyz(i));
            match self.ruin(p) {
                Some(r) if r.is_water() && b.is_water() => {}
                Some(r) => *b = r,
                None => {}
            }
        }
    }

    /// Blocks of the ruins; `None` leaves the land as it is.
    fn ruin(&self, p: IVec3) -> Option<BlockId> {
        let l = &self.layout;
        builders::mill(self.seed, p - l.mill, l.wheel, l.race).or_else(|| builders::lighthouse(p - l.lighthouse))
    }

    /// The chest the miller left.
    pub fn mill_chest(&self) -> IVec3 {
        let (dir, _) = self.layout.wheel;
        let side = IVec3::new(dir.z, 0, -dir.x);
        self.layout.mill - dir * 3 + side * 3 + IVec3::Y
    }

    /// Beside home's river, on open ground, facing nothing in particular.
    pub(crate) fn find_spawn(&self, solid_top: impl Fn(i32, i32, i32) -> (i32, BlockId)) -> DVec3 {
        let Some(home) = self.home() else { return DVec3::new(0.5, ISLAND_Y as f64 + 40.0, 0.5) };
        if let Some(torn) = &home.torn {
            return self.torn_spawn(&home, torn, solid_top).unwrap_or(DVec3::new(0.5, ISLAND_Y as f64 + 100.0, 0.5));
        }
        for i in 0..100 {
            let r = 34.0 + i as f64;
            for off in [7.0, -7.0, 10.0, -10.0] {
                let p = whole(home.river_point(0, r) + home.river_course(0, r).perp() * off, 0);
                let ground = self.land(&home, middle(p.x, p.z)).height.floor() as i32;
                let (top, block) = solid_top(p.x, ground + 24, p.z);
                if !self.near_ruin(p.x, p.z) && matches!(block, GRASS | SAND | GRAVEL) && top == ground {
                    return DVec3::new(p.x as f64 + 0.5, top as f64 + 1.0, p.z as f64 + 0.5);
                }
            }
        }
        DVec3::new(0.5, ISLAND_Y as f64 + 40.0, 0.5)
    }

    // -- from far away -------------------------------------------------------------------

    /// Top and bottom of an island at a point, for drawing it from far off,
    /// what's on top (water, or some kind of ground), and the country there.
    pub fn outline(&self, isle: &Isle, x: f64, z: f64) -> Option<(i32, i32, BlockId, Kind)> {
        self.ground_of(isle, 0, DVec2::new(x, z)).map(|g| {
            let (x, z) = (x.floor() as i32, z.floor() as i32);
            let cover = if g.water.is_some() { WATER } else if g.ice { ICE } else { self.cover(isle, g.kind, x, z, g.top) };
            (g.water.map_or(g.top, |w| w.cell()), g.bottom, cover, g.kind)
        })
    }

    /// An island's falls: the middle of each, its half width, and the height
    /// it starts from.
    pub fn falls<'a>(&'a self, isle: &'a Isle) -> impl Iterator<Item = (DVec3, f64)> + 'a {
        (0..isle.rivers.len()).map(|i| {
            let v = &isle.rivers[i];
            let c = isle.river_point(i, v.lip + 0.5);
            (DVec3::new(c.x, v.mouth, c.y), isle.half_width(i, v.lip))
        })
    }

    // -- water that moves ---------------------------------------------------------------

    /// The rivers in a column of chunks: the topmost cell of water, and how
    /// fast it runs along x and z.
    pub fn rivers_in(&self, at: IVec2) -> Vec<(IVec3, [f32; 2])> {
        let col = self.column(at);
        let mut out = Vec::new();
        if col.ground.is_empty() {
            return out;
        }
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let Some(g) = col.at(lx, lz) else { continue };
                let Some(w) = g.water.filter(|w| w.river) else { continue };
                let p = at * CHUNK_SIZE + IVec2::new(lx, lz);
                let isle = &col.isles[g.isle as usize];
                let q = middle(p.x, p.y) - isle.source;
                let Some((i, _, r)) = isle.nearest_river(q) else { continue };
                let mean = isle.river_depth(i, r, 0.6);
                let v = isle.river_course(i, r) * (isle.river_flow(i) / (2.0 * isle.half_width(i, r) * mean)).min(3.0);
                out.push((IVec3::new(p.x, w.cell(), p.y), [v.x as f32, v.y as f32]));
            }
        }
        out
    }

    /// What a spring here gives, in blocks a second, how high it pushes, and
    /// how far below that it slackens.
    pub fn spring(&self, x: i32, z: i32) -> Option<(f32, f32, f32)> {
        let col = self.column(IVec2::new(x, z).div_euclid(IVec2::splat(CHUNK_SIZE)));
        col.isles.iter().find_map(|i| i.spring_at(x, z)).map(|(rate, head, ease)| (rate as f32, head as f32, ease as f32))
    }

    /// The lakes in a column of chunks: each column's place and first level.
    pub fn lakes_in(&self, at: IVec2) -> Vec<(IVec2, f32)> {
        let col = self.column(at);
        let cells = (0..CHUNK_AREA as i32).map(|i| IVec2::new(i % CHUNK_SIZE, i / CHUNK_SIZE));
        let level = |c: IVec2| (!col.ground.is_empty()).then(|| col.at(c.x, c.y)).flatten()?.water.filter(|w| !w.river).map(|w| w.top as f32);
        cells.filter_map(|c| level(c).map(|l| (at * CHUNK_SIZE + c, l))).collect()
    }

    /// The middle of each lake and river pool near home, by whether it has
    /// springs; for tests and measuring.
    pub fn home_lakes(&self) -> Vec<(IVec3, bool)> {
        self.home().iter().flat_map(|i| &i.lakes).map(|l| (whole(l.center, l.level), l.spring)).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Generator;

    /// Blocks of a generated world, each chunk made only once.
    struct Look<'a>(&'a Generator, std::cell::RefCell<FxHashMap<ChunkPos, BlockStorage>>);

    impl Look<'_> {
        fn at(&self, p: IVec3) -> BlockId {
            let (c, i) = oc_core::split_block(p);
            self.1.borrow_mut().entry(c).or_insert_with(|| self.0.generate(c)).get(i)
        }
    }

    fn look(g: &Generator) -> Look<'_> {
        Look(g, Default::default())
    }

    #[test]
    fn you_wake_on_open_ground_beside_the_river() {
        for seed in [1, 7, 42, 2024, 99] {
            let g = Generator::new(seed);
            let w = look(&g);
            let feet = g.find_spawn().floor().as_ivec3();
            assert!((ISLAND_Y - 5..ISLAND_Y + 25).contains(&feet.y), "seed {seed}: spawn at {feet}");
            assert!(w.at(feet - IVec3::Y).def().solid);
            for dy in 0..2 {
                assert!(!w.at(feet + IVec3::Y * dy).def().solid, "seed {seed}: buried at {feet}");
            }
            let near = (-14..=14).flat_map(|z| (-14..=14).map(move |x| (x, z)));
            assert!(near.into_iter().any(|(x, z)| (-4..=1).any(|dy| w.at(feet + IVec3::new(x, dy, z)).is_water())), "seed {seed}: no river near {feet}");
        }
    }

    /// Narrowest gap between two islands, measured on their outlines.
    fn gap(w: &Islands, a: &Isle, b: &Isle) -> f64 {
        let rim = |i: &Isle| {
            let n = 32 + i.radius as usize;
            (0..n).map(|k| k as f64 / n as f64 * TAU).map(|t| i.center + polar(t, w.rim(i, t))).collect::<Vec<_>>()
        };
        let far = (a.center - b.center).length() - (a.radius + b.radius) * 1.36;
        if far > WIDEST_GAP {
            return far;
        }
        let rb = rim(b);
        rim(a).iter().map(|p| rb.iter().map(|q| (*p - *q).length()).fold(f64::MAX, f64::min)).fold(f64::MAX, f64::min)
    }

    #[test]
    fn every_island_is_a_bridge_away_from_another_all_the_way_home() {
        for seed in [1, 7, 42, 2024] {
            let w = Islands::new(seed);
            let r = CELL as f64 * 2.4;
            let isles = w.isles_in(DVec2::splat(-r), DVec2::splat(r));
            let mut reached = vec![false; isles.len()];
            let mut queue: Vec<usize> = (0..isles.len()).filter(|i| isles[*i].home).collect();
            assert_eq!(queue.len(), 1);
            reached[queue[0]] = true;
            while let Some(i) = queue.pop() {
                for j in 0..isles.len() {
                    if !reached[j] && gap(&w, &isles[i], &isles[j]) < WIDEST_GAP - 6.0 {
                        reached[j] = true;
                        queue.push(j);
                    }
                }
            }
            // Those near the edge may hang from something outside the square.
            let inside = |i: &Isle| i.center.abs().max_element() < CELL as f64 * 1.4;
            let lost: Vec<_> = isles.iter().zip(&reached).filter(|(i, r)| inside(i) && !**r).map(|(i, _)| (i.center, i.radius)).collect();
            assert!(lost.is_empty(), "seed {seed}: cut off: {lost:?}");
            let sizes: Vec<f64> = isles.iter().map(|i| i.radius).collect();
            assert!(sizes.iter().any(|r| *r > HOME_RADIUS + 40.0) && sizes.iter().any(|r| *r < 12.0));
        }
    }

    #[test]
    fn heights_never_exceed_the_column_limit() {
        let g = Generator::new(7);
        for (x, z) in [(0, 0), (3, -2), (-5, 4), (6, 1), (12, 9), (-20, 3), (22, 0), (0, 21)] {
            for layer in 0..2 {
                let col = ColumnPos(IVec2::new(x, z), layer);
                let max = g.column_max_y(col);
                if max == i32::MIN {
                    continue;
                }
                let above = g.generate(col.chunk(max.div_euclid(CHUNK_SIZE) + 1));
                assert!(above.palette().iter().all(|b| b.opacity() == 0), "blocks above {max} in {col:?}");
            }
        }
    }

    #[test]
    fn undersides_match_the_blocks() {
        let g = Generator::new(3);
        let (mut cells, mut solid) = (0, 0);
        for (cx, cz) in [(0, 0), (-2, 3), (5, -1), (3, 3)] {
            let col = ChunkPos::new(cx, ISLAND_Y >> 5, cz).column();
            let undersides = g.islands().undersides(col);
            let look = look(&g);
            for i in (0..CHUNK_AREA).step_by(7) {
                let bottom = undersides[i];
                if bottom == i32::MAX {
                    continue;
                }
                let at = |y| IVec3::new(cx * CHUNK_SIZE + i as i32 % CHUNK_SIZE, y, cz * CHUNK_SIZE + i as i32 / CHUNK_SIZE);
                cells += 1;
                solid += (look.at(at(bottom)).opacity() > 0) as i32;
                for y in bottom - 40..bottom {
                    assert_eq!(look.at(at(y)).opacity(), 0, "something hangs below the underside at {}", at(y));
                }
            }
        }
        assert!(cells > 300 && solid * 100 >= cells * 97, "{solid} of {cells} undersides are solid");
        assert!(g.islands().undersides(ChunkPos::new(0, 1, 0).column()).iter().all(|&b| b == i32::MIN));
    }

    #[test]
    fn home_has_what_the_first_ages_need() {
        for seed in [7, 42] {
            let g = Generator::new(seed);
            let mut found: FxHashMap<BlockId, u32> = Default::default();
            for cy in 27..33 {
                for cz in -7..7 {
                    for cx in -7..7 {
                        let b = g.generate(ChunkPos::new(cx, cy, cz));
                        (0..CHUNK_VOLUME).for_each(|i| *found.entry(b.get(i)).or_default() += 1);
                    }
                }
            }
            let n = |b: BlockId| found.get(&b).copied().unwrap_or(0);
            println!("seed {seed}: coal {}, iron {}, reeds {}, clay {}, crystals {}", n(COAL_ORE), n(IRON_ORE), n(REEDS), n(CLAY), n(AZURE_CRYSTAL) + n(ROSE_CRYSTAL) + n(VERDANT_CRYSTAL));
            for (b, least) in [(COAL_ORE, 1500), (IRON_ORE, 150), (REEDS, 60), (CLAY, 100), (LOG, 300), (SAND, 60), (TALL_GRASS, 1000), (WATER_WHEEL, 1), (CHEST, 1), (LANTERN, 6)] {
                assert!(n(b) >= least, "seed {seed}: only {} {}", n(b), b.def().name);
            }
            assert_eq!(look(&g).at(g.islands().mill_chest()), CHEST);
        }
    }

    #[test]
    fn home_is_mostly_walkable_and_has_caves_to_walk_into() {
        for seed in [1, 7, 99] {
            let w = Islands::new(seed);
            let home = w.group(0, 0).isles[0].clone();
            let h = |x: i32, z: i32| w.land(&home, middle(x, z)).height.floor() as i32;
            let (mut gentle, mut all) = (0, 0);
            for z in (-170..170).step_by(3) {
                for x in (-170..170).step_by(3) {
                    if x * x + z * z < 170 * 170 {
                        gentle += ((h(x + 1, z) - h(x, z)).abs().max((h(x, z + 1) - h(x, z)).abs()) <= 1) as i32;
                        all += 1;
                    }
                }
            }
            assert!(gentle as f64 / all as f64 > 0.85, "seed {seed}: {gentle} of {all}");
            assert!(!home.mouths.is_empty(), "seed {seed}: no way into the caves");
        }
    }

    #[test]
    fn the_old_path_can_be_walked_from_where_you_wake_to_the_lighthouse() {
        for seed in [1, 7, 42, 99] {
            let g = Generator::new(seed);
            let p = g.islands();
            let w = look(&g);
            let home = p.group(0, 0).isles[0].clone();
            // Everywhere feet could stand on the path at a column.
            let floors = |(x, z): (i32, i32)| {
                let h = p.land(&home, middle(x, z)).height.floor() as i32;
                let solid = |y: i32| w.at(IVec3::new(x, y, z)).def().solid;
                (h - 6..=h + 9).filter(|y| solid(*y) && !solid(y + 1) && !solid(y + 2)).collect::<Vec<_>>()
            };
            let path = &p.layout.path;
            let (wake, end) = (g.find_spawn().as_ivec3(), p.layout.lighthouse);
            let from = *path.iter().min_by_key(|(x, z)| (x - wake.x).pow(2) + (z - wake.z).pow(2)).unwrap();
            let mut queue: std::collections::VecDeque<_> = floors(from).into_iter().map(|y| (from, y)).collect();
            let mut seen: std::collections::HashSet<_> = queue.iter().copied().collect();
            while let Some((c, y)) = queue.pop_front() {
                for d in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let n = (c.0 + d.0, c.1 + d.1);
                    if path.contains(&n) {
                        for f in floors(n) {
                            if (f - y).abs() <= 1 && seen.insert((n, f)) {
                                queue.push_back((n, f));
                            }
                        }
                    }
                }
            }
            let there = seen.iter().any(|((x, z), _)| (x - end.x).abs().max((z - end.z).abs()) <= 7);
            assert!(there, "seed {seed}: the path is broken after {} of {} columns", seen.len(), path.len());
        }
    }

    #[test]
    #[ignore = "timing; run with --release -- --ignored --nocapture"]
    fn generation_speed() {
        for (name, y) in [("surface", 31), ("rock", 29), ("stony ground", 0), ("open air", 10)] {
            let g = Generator::new(7);
            let t = std::time::Instant::now();
            for cz in -5..5 {
                for cx in -5..5 {
                    std::hint::black_box(g.generate(ChunkPos::new(cx, y, cz)));
                }
            }
            println!("{name}: {:.3} ms per chunk", t.elapsed().as_secs_f64() * 10.0);
        }
    }

    /// Every updraft beside an island is clear of all of them.
    #[test]
    fn rising_air_is_found_and_nothing_stands_in_it() {
        for seed in 0..6 {
            let w = Islands::new(seed);
            let reach = DVec2::splat(CELL as f64 * 1.6);
            let (isles, drafts) = (w.isles_in(-reach, reach), w.drafts_in(-reach, reach));
            println!("seed {seed}: {} up to {}", drafts.len(), drafts.iter().map(|d| d.high).max().unwrap());
            assert!(drafts.len() >= 4, "seed {seed} has only {}", drafts.len());
            for d in &drafts {
                assert!(d.high < 1700 && d.low > 450, "{d:?}");
                let clear = isles.iter().all(|i| {
                    let to = d.center - i.center;
                    to.length() > w.rim(i, to.y.atan2(to.x)) + DRAFT_RADIUS
                });
                assert!(clear, "seed {seed}: {d:?} rises through an island");
            }
        }
    }

    #[test]
    fn every_kind_of_island_is_found_beside_home() {
        for seed in 0..20 {
            let w = Islands::new(seed);
            let kinds: std::collections::HashSet<Kind> = (-1..=1).flat_map(|z| (-1..=1).map(move |x| (x, z))).map(|(x, z)| w.great(x, z).kind).collect();
            assert_eq!(kinds.len(), Kind::ALL.len(), "seed {seed}");
        }
    }

    #[test]
    fn vines_hang_from_something() {
        let (w, caves) = (Islands::new(7), Caves::new(7));
        let reach = DVec2::splat(500.0);
        let isles = w.isles_in(-reach, reach);
        let mut hung = 0;
        for isle in isles.iter().filter(|i| i.hang > 0 && i.radius < 40.0).take(6) {
            let c = isle.center.floor().as_ivec2().div_euclid(IVec2::splat(CHUNK_SIZE));
            let mut blocks = std::collections::HashMap::new();
            for (cx, cz) in (-2..=2).flat_map(|z| (-2..=2).map(move |x| (c.x + x, c.y + z))) {
                for cy in (isle.base - 130).div_euclid(CHUNK_SIZE)..=(isle.base + 40).div_euclid(CHUNK_SIZE) {
                    let pos = ChunkPos::new(cx, cy, cz);
                    let chunk = w.generate(pos, &caves);
                    let o = pos.origin();
                    for i in 0..CHUNK_VOLUME as i32 {
                        let l = IVec3::new(i % CHUNK_SIZE, i / (CHUNK_SIZE * CHUNK_SIZE), i / CHUNK_SIZE % CHUNK_SIZE);
                        let b = chunk.get(local_index(l.x, l.y, l.z));
                        if b != AIR {
                            blocks.insert(o + l, b);
                        }
                    }
                }
            }
            let at = |p: IVec3| blocks.get(&p).copied().unwrap_or(AIR);
            let near = |p: IVec3| ((p.x as f64 - isle.center.x).hypot(p.z as f64 - isle.center.y)) < isle.radius * 1.36 + 2.0;
            for p in blocks.iter().filter(|(p, b)| **b == VINE && near(**p)).map(|(p, _)| *p) {
                hung += 1;
                assert!(VINE.is_supported(|d| at(p + d)), "a vine at {p} hangs from nothing, by the islet at {} {}", isle.center, isle.base);
            }
        }
        assert!(hung > 100, "only {hung} lengths of vine");
    }

    /// Great islands of a few worlds, with a look at each world.
    fn each_great(seeds: &[u64], mut f: impl FnMut(&Islands, &Look, &Isle)) {
        for &seed in seeds {
            let g = Generator::new(seed);
            let w = look(&g);
            for (cx, cz) in (-1..=1).flat_map(|z| (-1..=1).map(move |x| (x, z))) {
                let isle = g.islands().group(cx, cz).isles[0].clone();
                f(g.islands(), &w, &isle);
            }
        }
    }

    #[test]
    fn ways_down_lead_all_the_way_to_the_great_hall() {
        let (mut halls, mut ways) = (0, 0);
        each_great(&[7, 42, 99], |_, w, isle| {
            let Some(hall) = isle.hall else { return };
            halls += 1;
            ways += isle.mouths.len();
            for path in &isle.mouths {
                for (p, _) in path {
                    // Room to get by, whatever hangs from the roof.
                    let p = p.floor().as_ivec3();
                    let free = |p: IVec3| !w.at(p).def().solid && !w.at(p - IVec3::Y).def().solid;
                    let by = [IVec3::ZERO, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z].into_iter().any(|d| free(p + d));
                    assert!(by, "{:?}: no way past {p}", isle.kind);
                }
                let last = path.last().unwrap().0;
                assert!(last.distance(hall.center) < hall.wide + 4.0, "{:?}: stops at {last}, short of {}", isle.kind, hall.center);
            }
        });
        assert!(halls >= 18 && ways >= halls, "{halls} halls with {ways} ways down");
    }

    #[test]
    fn pools_underground_are_watertight() {
        let mut wet = 0;
        each_great(&[7, 42, 99], |_, w, isle| {
            let Some(hall) = isle.hall.filter(|h| h.pool && h.kind != Kind::Frostpeaks) else { return };
            let (c, r) = (hall.center.floor().as_ivec3(), hall.wide as i32);
            for y in -6..0 {
                for z in -r..=r {
                    for x in -r..=r {
                        let p = c + IVec3::new(x, y, z);
                        if w.at(p).is_water() {
                            wet += 1;
                            for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::NEG_Y] {
                                let b = w.at(p + d);
                                assert!(b.is_water() || b.is_opaque(), "{:?}: {} beside water at {p}", isle.kind, b.def().name);
                            }
                        }
                    }
                }
            }
        });
        assert!(wet > 2000, "only {wet} blocks of water");
    }

    #[test]
    fn every_kind_is_hollow_but_not_too_hollow() {
        let mut share: FxHashMap<Kind, (u32, u32)> = Default::default();
        each_great(&[42], |islands, w, isle| {
            let r = (isle.radius * 0.8) as i32;
            for (x, z) in (-r..r).step_by(13).flat_map(|z| (-r..r).step_by(13).map(move |x| (x, z))) {
                let c = whole(isle.center, 0);
                let Some(g) = islands.ground(std::slice::from_ref(&Arc::new(isle.clone())), c.x + x, c.z + z) else { continue };
                for y in (g.bottom + 7..g.top - 12).step_by(3) {
                    let n = share.entry(g.kind).or_default();
                    n.0 += (w.at(IVec3::new(c.x + x, y, c.z + z)) == AIR) as u32;
                    n.1 += 1;
                }
            }
        });
        for (kind, (open, all)) in &share {
            let part = *open as f64 / *all as f64;
            println!("{kind:?}: {:.0}% open", part * 100.0);
            assert!(*kind == Kind::Cloud || (0.05..0.35).contains(&part), "{kind:?}: {part:.2} open");
        }
        assert_eq!(share.len(), Kind::ALL.len());
    }

    /// Rides every updraft near home the way a player would: off the edge of
    /// the low island and into it, up to the top, then across to the higher
    /// one.
    #[test]
    fn a_parachute_gets_up_every_updraft_and_lands_on_the_island_above() {
        use oc_core::physics::{InputCmd, DT, PlayerState, step};
        struct Air<'a>(Look<'a>);
        impl oc_core::world::BlockAccess for Air<'_> {
            fn block(&self, p: IVec3) -> Option<BlockId> {
                Some(self.0.at(p))
            }
        }
        let g = Generator::new(7);
        let reach = DVec2::splat(CELL as f64);
        let drafts = g.islands().drafts_in(-reach, reach);
        assert!(drafts.len() >= 4, "only {}", drafts.len());
        for d in drafts {
            let air = Air(look(&g));
            let w = g.islands();
            // The low island is the great one whose shore is nearest.
            let from = |i: &Isle| {
                let v = d.center - i.center;
                (v.length() - w.rim(i, v.y.atan2(v.x)), i.center + v.normalize() * (w.rim(i, v.y.atan2(v.x)) + 2.0))
            };
            let near = DVec2::splat(CELL as f64);
            let low = w.isles_in(d.center - near, d.center + near).into_iter().filter(|i| i.great && i.center != d.to && i.base < d.high);
            let low = low.min_by(|a, b| from(a).0.total_cmp(&from(b).0)).unwrap();
            let shore = from(&low).1;
            let mut s = PlayerState { pos: DVec3::new(shore.x, low.base as f64 + 8.0, shore.y), has_parachute: true, parachuting: true, ..Default::default() };
            let toward = |s: &PlayerState, to: DVec2| (s.pos.x - to.x).atan2(s.pos.z - to.y) as f32;
            let (mut t, mut left) = (0.0, false);
            while !s.on_ground && t < 400.0 {
                left |= s.pos.y > d.high as f64 - 6.0;
                let to = if left { d.to } else { d.center };
                let there = !left && DVec2::new(s.pos.x, s.pos.z).distance(to) < 1.0;
                let cmd = InputCmd { yaw: toward(&s, to), forward: !there as i8, ..Default::default() };
                step(&mut s, &cmd, &air);
                t += DT;
            }
            let at = DVec2::new(s.pos.x, s.pos.z);
            assert!(left, "{d:?}: fell out of the air at {} from {shore}", s.pos);
            assert!(s.on_ground && at.distance(d.to) < CELL as f64 * 0.5 && s.pos.y > d.low as f64, "{d:?}: ended at {} after {t:.0} s", s.pos);
            println!("{:.0} up in {t:.0} s, by way of {}", s.pos.y - low.base as f64, d.high);
        }
    }


    #[test]
    #[ignore = "prints where the rising air is"]
    fn where_the_updrafts_are() {
        let w = Islands::new(7);
        let reach = DVec2::splat(CELL as f64 * 1.4);
        for d in w.drafts_in(-reach, reach) {
            println!("{:.0} {:.0}: {} to {}", d.center.x, d.center.y, d.low, d.high);
        }
    }
}
