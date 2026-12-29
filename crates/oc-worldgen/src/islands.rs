//! Endless islands in the sky, and the stony ground far below them.
//!
//! The sky is divided into large cells, each holding one great island.
//! Every cell is joined to its neighbour nearer home by a string of islets,
//! and to some others too, and each great island has a few more islets
//! hanging around it, so there is always somewhere a short bridge away.

use std::f64::consts::{FRAC_PI_2, FRAC_PI_4, TAU};
use std::sync::Arc;

use glam::{DVec2, DVec3, IVec2, IVec3};
use oc_core::blocks::*;
use oc_core::water::{FALL_LENGTH, fall_length};
use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, ColumnPos, local_index, CHUNK_AREA, column_index};
use parking_lot::Mutex;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::noise::{Simplex, hash2, lerp, smoothstep, splitmix64, unit};
use crate::trees::{TREE_MAX_EXTRA, TREE_REACH, Tree, TreeKind, grow};
use crate::{Caves, builders, hash3};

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
/// Ground is worked out this far around a chunk, to know its slopes.
const PAD: i32 = 1;
const PADDED: i32 = CHUNK_SIZE + 2 * PAD;
const COLUMN_CACHE: usize = 4096;
const GROUP_CACHE: usize = 256;

/// What an island is like.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Rolling grass and scattered woods.
    Meadow,
    /// Trees nearly everywhere.
    Woods,
    /// Pale trunks and blossom.
    Grove,
    /// Bare rock ridges, and more iron.
    Crags,
    /// Snow on high ground.
    Frost,
}

#[derive(Clone, Debug)]
struct River {
    heading: f64,
    phase: f64,
    half_width: f64,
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
struct Water {
    /// Height of its surface.
    top: f64,
    river: bool,
}

impl Water {
    /// The topmost cell with water in it.
    fn cell(self) -> i32 {
        self.top.ceil() as i32 - 1
    }

    fn block(self, y: i32) -> BlockId {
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
    /// How often its rock holds iron.
    iron: f64,
    rivers: Vec<River>,
    lakes: Vec<Lake>,
    /// Ways down into the caves: balls of air along a slope.
    mouths: Vec<Vec<(DVec3, f64)>>,
}

/// The islands belonging to one cell.
struct Group {
    isles: Vec<Arc<Isle>>,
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
}

/// One column of an island.
#[derive(Clone, Copy, Debug)]
struct Ground {
    top: i32,
    bottom: i32,
    water: Option<Water>,
    /// Right beside water.
    bank: bool,
    isle: u16,
    /// Distance in from the edge.
    edge: f64,
}

/// The surface at a point of an island, before its underside.
#[derive(Clone, Copy)]
struct Land {
    height: f64,
    water: Option<Water>,
    bank: bool,
}

struct Column {
    isles: Vec<Arc<Isle>>,
    ground: Vec<Option<Ground>>,
    low: i32,
    high: i32,
}

impl Column {
    fn at(&self, lx: i32, lz: i32) -> Option<Ground> {
        self.ground[((lz + PAD) * PADDED + lx + PAD) as usize]
    }

    /// Steepest step to a neighbour.
    fn slope(&self, lx: i32, lz: i32, top: i32) -> i32 {
        [(1, 0), (0, 1), (-1, 0), (0, -1)]
            .iter()
            .filter_map(|(dx, dz)| self.at(lx + dx, lz + dz))
            .map(|g| (g.top - top).abs())
            .max()
            .unwrap_or(0)
    }
}

pub struct Islands {
    seed: u64,
    shape: Simplex,
    hills: Simplex,
    ridge: Simplex,
    detail: Simplex,
    under: Simplex,
    veins: Simplex,
    forest: Simplex,
    stony: Simplex,
    pub layout: Layout,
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
fn make_room<K: Copy + Eq + std::hash::Hash, V>(cache: &mut FxHashMap<K, V>, capacity: usize) {
    if cache.len() >= capacity {
        let old: Vec<K> = cache.keys().take(capacity / 4).copied().collect();
        old.iter().for_each(|k| {
            cache.remove(k);
        });
    }
}

impl Isle {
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
        2.0 * self.half_width(i, self.rivers[i].lip) * LIP_FLOW
    }

    /// Depth of a river's bed at a distance out along it, and across it as
    /// a share of its half width.
    fn river_depth(&self, i: usize, r: f64, across: f64) -> f64 {
        let channel = 1.4 + 2.2 * (1.0 - across * across) + if r < POOL_RADIUS { 2.0 } else { 0.0 };
        // It shoals towards the edge, where it goes over a level sill.
        let lip = self.rivers[i].lip;
        lerp(channel, LIP_DEPTH + 0.5, smoothstep(lip - 12.0, lip - 3.0, r))
    }

    /// The columns of the pool's floor that water wells up from.
    fn pool_springs(&self) -> [(i32, i32); 5] {
        let c = whole(self.center, 0);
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
        self.center + polar(self.river_angle(i, r), r)
    }

    fn river_course(&self, i: usize, r: f64) -> DVec2 {
        (self.river_point(i, r + 1.0) - self.river_point(i, r)).normalize()
    }

    fn half_width(&self, i: usize, r: f64) -> f64 {
        self.rivers[i].half_width + r / 200.0
    }

    /// Nearest river at an offset from the middle, and how far off it is.
    fn nearest_river(&self, q: DVec2) -> Option<(usize, f64)> {
        let (r, theta) = (q.length(), q.y.atan2(q.x));
        (0..self.rivers.len())
            .map(|i| {
                let d = (theta - self.river_angle(i, r)).rem_euclid(TAU);
                let d = d.min(TAU - d);
                // Arc length, corrected for the meander's slant.
                let slope = 0.22 * r / 46.0 * (r / 46.0 + self.rivers[i].phase).cos();
                (i, if d < 1.4 { d * r / (1.0 + slope * slope).sqrt() } else { r })
            })
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// How far down its rock goes at the middle.
    fn depth(&self) -> f64 {
        self.radius * lerp(1.0, 0.52, smoothstep(10.0, 160.0, self.radius)) + 3.0
    }
}

impl Islands {
    pub fn new(seed: u64) -> Self {
        let s = |k: u64| Simplex::new(splitmix64(seed ^ splitmix64(k + 100)));
        let mut w = Self {
            seed,
            shape: s(1),
            hills: s(2),
            ridge: s(3),
            detail: s(4),
            under: s(5),
            veins: s(6),
            forest: s(7),
            stony: s(8),
            layout: Layout {
                mill: IVec3::ZERO,
                lighthouse: IVec3::ZERO,
                wheel: (IVec3::X, 6),
                race: WATER,
                orchard: IVec3::ZERO,
                path: Default::default(),
                lamps: Vec::new(),
            },
            groups: Default::default(),
            columns: Default::default(),
        };
        w.layout = w.lay_out(&w.great(0, 0));
        w
    }

    // -- where the islands are ---------------------------------------------------

    /// How far out an island reaches in a direction.
    fn rim(&self, isle: &Isle, angle: f64) -> f64 {
        let (s, c) = angle.sin_cos();
        let o = (isle.id % 1009) as f64 * 1.7;
        let broad = self.shape.noise2(c * 0.9 + o, s * 0.9 - o);
        let fine = self.shape.noise2(c * 2.6 - o, s * 2.6 + o);
        // Home is rounder: there has to be room for everything on it.
        let k = if isle.home { 0.45 } else { 1.0 };
        isle.radius * (1.0 + (broad * 0.24 + fine * 0.1) * k)
    }

    fn cell_hash(&self, cx: i32, cz: i32) -> u64 {
        hash2(self.seed ^ 0x15_1A, cx, cz)
    }

    /// The great island of a cell, without its caves' mouths.
    fn great(&self, cx: i32, cz: i32) -> Isle {
        let h = self.cell_hash(cx, cz);
        let home = (cx, cz) == (0, 0);
        let u = |k: u64| unit(splitmix64(h ^ splitmix64(k)));
        // One island next to home is always a giant.
        let giant = splitmix64(self.seed ^ 0x61A7) % 4;
        let beside_home = [(1, 0), (0, 1), (-1, 0), (0, -1)][giant as usize];
        let radius = match u(1) {
            _ if home => HOME_RADIUS,
            _ if (cx, cz) == beside_home => 285.0,
            r if r < 0.35 => 55.0 + 50.0 * u(2),
            r if r < 0.75 => 110.0 + 80.0 * u(2),
            _ => 210.0 + 80.0 * u(2),
        };
        let room = (CELL as f64 / 2.0 - radius * 1.2 - 12.0).clamp(0.0, 150.0);
        let center = DVec2::new(cx as f64, cz as f64) * CELL as f64;
        let center = if home { center } else { center + DVec2::new(u(3) * 2.0 - 1.0, u(4) * 2.0 - 1.0) * room };
        let kind = match u(5) {
            _ if home => Kind::Meadow,
            r if r < 0.24 => Kind::Meadow,
            r if r < 0.46 => Kind::Woods,
            r if r < 0.64 => Kind::Grove,
            r if r < 0.84 => Kind::Crags,
            _ => Kind::Frost,
        };
        // Richer the farther from home.
        let far = (center.length() / CELL as f64).min(4.0);
        let iron = 0.022 + 0.022 * far + if kind == Kind::Crags { 0.04 } else { 0.0 };
        let mut isle = Isle {
            id: h,
            center,
            radius,
            base: ISLAND_Y + if home { 0 } else { (u(6) * 48.0) as i32 - 24 },
            kind,
            home,
            great: true,
            iron,
            rivers: Vec::new(),
            lakes: Vec::new(),
            mouths: Vec::new(),
        };
        // Rivers run between the strings of islets, which leave along the axes.
        let first = FRAC_PI_4 + (u(7) * 4.0).floor() * FRAC_PI_2;
        let rivers = if home { 2 } else if radius > 160.0 { (u(8) * 3.0) as usize } else { 0 };
        for i in 0..rivers {
            let wobble = (u(10 + i as u64) - 0.5) * 0.5;
            isle.rivers.push(River {
                heading: first + i as f64 * 2.0 * FRAC_PI_2 + wobble,
                phase: u(20 + i as u64) * TAU,
                half_width: if i == 0 { 3.2 } else { 1.9 },
                lip: 0.0,
                mouth: 0.0,
            });
            let lip = self.rim(&isle, isle.rivers[i].heading) - 14.0;
            let drop = (lip - POOL_EDGE) * RIVER_SLOPE;
            isle.rivers[i].lip = lip;
            isle.rivers[i].mouth = (isle.pool() - drop - LIP_DEPTH).round() + LIP_DEPTH;
        }
        let lakes = if home { 3 } else { (u(9) * radius / 65.0) as usize };
        for i in 0..lakes as u64 {
            // Between the rivers, clear of the way to the lighthouse.
            let a = first + if home { [1.2, 1.95, -1.6][i as usize] } else { 0.9 + 1.4 * i as f64 + u(30 + i) * 0.5 };
            let r = (9.0 + u(40 + i) * 8.0).min(radius * 0.13);
            let c = center + polar(a, radius * (0.42 + 0.18 * u(50 + i)));
            let dry = isle.nearest_river(c - center).is_none_or(|(_, d)| d > r + 26.0);
            if dry && isle.lakes.iter().all(|l| (l.center - c).length() > r + l.radius + 20.0) {
                let level = (self.raw_land(&isle, c).floor() as i32 - 2).max(isle.base - 1);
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
        Isle { id, center, radius, base: base.round() as i32, kind: like.kind, home: false, great: false, iron: like.iron, rivers: Vec::new(), lakes: Vec::new(), mouths: Vec::new() }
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
            let base = lerp(a.base as f64, b.base as f64, done.clamp(0.0, 1.0)) + (unit(splitmix64(h ^ 4)) - 0.5) * 5.0;
            let mut isle = self.islet(h, p, r, base, if done < 0.5 { a } else { b });
            let heading = dir.y.atan2(dir.x);
            isle.center = p + dir * (gap + self.rim(&isle, heading + TAU / 2.0));
            p = isle.center + dir * self.rim(&isle, heading);
            out.push(isle);
        }
        out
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
                let mut isle = self.islet(k, from.center, r, from.base as f64 + (unit(splitmix64(k ^ 1)) - 0.45) * 8.0, &great);
                let gap = 7.0 + 11.0 * unit(splitmix64(k ^ 2));
                isle.center = from.center + polar(angle, self.rim(&from, angle) + gap + self.rim(&isle, angle + TAU / 2.0));
                let far = |o: &Isle| (o.center - isle.center).length() > (o.radius + isle.radius) * 1.35 + 6.0;
                let inside = (isle.center - cell_mid).abs().max_element() + isle.radius * 1.35 < CELL as f64 / 2.0 - 6.0;
                let clear = taken.iter().chain(&around).filter(|o| o.id != from.id).all(far)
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
        great.mouths = self.mouths(&great);
        let isles = std::iter::once(great).chain(strings).chain(around).map(Arc::new).collect();
        let g = Arc::new(Group { isles });
        let mut cache = self.groups.lock();
        make_room(&mut cache, GROUP_CACHE);
        cache.insert((cx, cz), Arc::clone(&g));
        g
    }

    /// Every island that may reach into a square, by its corners.
    pub fn isles_in(&self, lo: DVec2, hi: DVec2) -> Vec<Arc<Isle>> {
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

    // -- the ground ----------------------------------------------------------------

    /// The hills before water is cut into them.
    fn raw_land(&self, isle: &Isle, p: DVec2) -> f64 {
        let q = p - isle.center;
        let r = q.length();
        let edge = self.rim(isle, q.y.atan2(q.x)) - r;
        let fine = self.detail.fbm2(p.x / 42.0, p.y / 42.0, 2) * 0.8;
        if isle.radius < 50.0 {
            // A low dome.
            return isle.base as f64 + 1.0 + (edge / isle.radius).clamp(0.0, 1.0).sqrt() * isle.radius * 0.1 + fine;
        }
        let (rolling, crags) = match isle.kind {
            Kind::Meadow => (10.0, 0.35),
            Kind::Woods => (14.0, 0.3),
            Kind::Grove => (11.0, 0.15),
            Kind::Crags => (10.0, 1.0),
            Kind::Frost => (18.0, 0.75),
        };
        // Long, walkable slopes nearly everywhere; crags gather in places.
        let roll = (self.hills.fbm2(p.x / 210.0, p.y / 210.0, 2) * rolling + rolling * 0.5).max(0.0);
        let where_ = smoothstep(0.4 - crags * 0.6, 0.85 - crags * 0.6, self.hills.noise2(p.x / 210.0 + 40.0, p.y / 210.0 - 40.0));
        let ridge = ((self.ridge.ridged2(p.x / 190.0, p.y / 190.0, 4) - 0.42).max(0.0) / 0.58).powf(1.3) * 46.0 * where_;
        let ridge = ridge * if isle.home { smoothstep(95.0, 150.0, r) } else { 1.0 };
        // Low at the shore, and gentle where you wake.
        let shore = smoothstep(0.0, (isle.radius * 0.4).min(70.0), edge);
        let start = if isle.home { 0.18 + 0.82 * smoothstep(18.0, 80.0, r) } else { 1.0 };
        let size = (isle.radius / 150.0).min(1.0);
        isle.base as f64 + 2.0 + (roll + ridge) * shore * start * size + fine
    }

    /// The surface of an island, with rivers and lakes cut in.
    fn land(&self, isle: &Isle, p: DVec2) -> Land {
        let mut h = self.raw_land(isle, p);
        let (mut water, mut bank) = (None, None);
        for &Lake { center: c, radius, level, .. } in &isle.lakes {
            let d = (p - c).length() + self.detail.noise2(p.x / 9.0, p.y / 9.0) * 1.8;
            if d < radius + 16.0 {
                h = lerp(level as f64 + 1.0, h, smoothstep(radius, radius + 16.0, d));
                if d < radius {
                    h = level as f64 - 1.0 - (1.0 - (d / radius).powi(2)) * 7.0;
                    water = Some(Water { top: level as f64 + FILL, river: false });
                } else if d < radius + 3.0 {
                    bank = Some(level as f64 + FILL);
                }
            }
        }
        let q = p - isle.center;
        let r = q.length();
        if let Some((i, d)) = isle.nearest_river(q) {
            let half = isle.half_width(i, r);
            // The spring in the middle feeds every river.
            let d = if r < POOL_RADIUS + 14.0 { d.min((r - POOL_RADIUS).max(0.0) + half * (r / POOL_RADIUS).min(1.0)) } else { d };
            if d < half + VALLEY {
                let top = isle.river_top(i, r);
                h = lerp(top + 0.3, h, smoothstep(half + 2.0, half + VALLEY, d));
                if d < half {
                    h = top - isle.river_depth(i, r, d / half);
                    water = Some(Water { top, river: r > POOL_RADIUS });
                } else {
                    // Its banks hold it in.
                    h = h.max(top + 0.01);
                    if d < half + 1.6 {
                        bank = Some(top);
                    }
                }
            }
        }
        let bank = water.is_none() && bank.is_some_and(|top| h.floor() < top + 1.2);
        Land { height: h, water, bank }
    }

    /// An island's column at a point, or nothing where there is only sky.
    fn ground_of(&self, isle: &Isle, index: u16, p: DVec2) -> Option<Ground> {
        let q = p - isle.center;
        let r = q.length();
        if r > isle.radius * 1.36 + 6.0 {
            return None;
        }
        let rim = self.rim(isle, q.y.atan2(q.x)) + self.detail.noise2(p.x / 10.0, p.y / 10.0 + 60.0) * (isle.radius * 0.08).min(3.0);
        let edge = rim - r;
        if edge <= 0.0 {
            return None;
        }
        let river = isle.nearest_river(q).filter(|(i, d)| *d < isle.half_width(*i, r) + 3.5);
        if river.is_some_and(|(i, _)| r > isle.rivers[i].lip) {
            return None;
        }
        let land = self.land(isle, p);
        let top = land.height.floor() as i32;
        let bowl = (1.0 - (r / rim).powi(2)).max(0.0).sqrt();
        let size = (isle.radius / 60.0).min(1.0);
        let rough = (self.under.fbm2(p.x / 38.0, p.y / 38.0, 3) * 18.0 + self.under.noise2(p.x / 9.0, p.y / 9.0) * 5.0) * size
            + self.under.noise2(p.x / 6.0, p.y / 6.0) * 1.5;
        // Hanging points: rock gathers under some places more than others.
        let points = self.under.noise2(p.x / 26.0 + 90.0, p.y / 26.0).max(0.0).powi(2) * 34.0 * size * bowl;
        let thick = (4.0 + isle.depth() * bowl + rough * bowl + points).min(3.0 + edge * 2.2);
        let thick = if river.is_some() { thick.max(9.0) } else { thick.max(3.0) };
        Some(Ground { top, bottom: top.min(isle.base + 2) - thick as i32, water: land.water, bank: land.bank, isle: index, edge })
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
        let c = Arc::new(Column { isles, ground, low, high });
        let mut cache = self.columns.lock();
        make_room(&mut cache, COLUMN_CACHE);
        cache.insert(at, Arc::clone(&c));
        c
    }

    // -- home ------------------------------------------------------------------------

    fn lay_out(&self, home: &Isle) -> Layout {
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
        let l = home.center + polar(home.rivers[0].heading - 0.62, home.radius * 0.78);
        let lighthouse = whole(l, self.land(home, l).height.floor() as i32);
        let (path, lamps) = self.lay_path(home, lighthouse);
        Layout { mill, lighthouse, wheel, race, orchard: beside(52.0, -30.0), path, lamps }
    }

    /// Columns of the old path, three wide with ragged edges.
    fn lay_path(&self, home: &Isle, to: IVec3) -> (FxHashSet<(i32, i32)>, Vec<(i32, i32)>) {
        let bank = |r: f64, off: f64| home.river_point(0, r) + home.river_course(0, r).perp() * off;
        let mut line: Vec<DVec2> = (0..7).map(|i| bank(34.0 + i as f64 * 5.0, 12.0)).collect();
        // Past the mill's landward side, then straight over the river.
        line.extend([bank(74.0, 17.0), bank(84.0, 14.0), bank(BRIDGE_AT, 9.0), bank(BRIDGE_AT, -9.0)]);
        let from = *line.last().unwrap();
        // Up to the lighthouse door, on its +Z side.
        let to = DVec2::new(to.x as f64 + 0.5, to.z as f64 + 7.0);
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

    /// Slopes leading down from the surface into the rock.
    fn mouths(&self, isle: &Isle) -> Vec<Vec<(DVec3, f64)>> {
        if isle.radius < 60.0 {
            return Vec::new();
        }
        let mut out = Vec::new();
        for i in 0..24u64 {
            if out.len() > (isle.radius / 80.0) as usize {
                break;
            }
            let h = splitmix64(isle.id ^ splitmix64(0xCAFE + i));
            let start = isle.center + polar(unit(h) * TAU, isle.radius * (0.25 + 0.4 * unit(splitmix64(h))));
            let mut heading = unit(splitmix64(h ^ 1)) * TAU;
            let mut p = DVec3::new(start.x, self.land(isle, start).height + 1.6, start.y);
            let bottom = p.y - isle.depth() * 0.6;
            let mut path = Vec::new();
            let steps = 34 + (h >> 9) as usize % 24;
            for k in 0..steps {
                path.push((p, 2.1 + 0.8 * unit(splitmix64(h ^ (k as u64 / 4 + 9)))));
                heading += self.detail.noise2(k as f64 / 9.0, (h % 997) as f64) * 0.3;
                p += DVec3::new(heading.cos() * 1.5, -0.8, heading.sin() * 1.5);
                if p.y < bottom {
                    break;
                }
            }
            // Not through a lake, off the edge, or into anyone's cellar.
            let fine = path.iter().step_by(4).all(|(p, _)| {
                [(0.0, 0.0), (7.0, 0.0), (-7.0, 0.0), (0.0, 7.0), (0.0, -7.0)].iter().all(|(dx, dz)| {
                    let at = DVec2::new(p.x + dx, p.z + dz);
                    let q = at - isle.center;
                    let c = whole(at, 0);
                    self.rim(isle, q.y.atan2(q.x)) - q.length() > 22.0
                        && self.land(isle, at).water.is_none()
                        && !(isle.home && (self.near_ruin(c.x, c.z) || self.on_path(c.x, c.z)))
                })
            });
            if fine {
                out.push(path);
            }
        }
        out
    }

    // -- chunks ------------------------------------------------------------------------

    pub fn column_max_y(&self, col: ColumnPos) -> i32 {
        if col.1 == 0 {
            let o = col.0 * CHUNK_SIZE;
            return (0..CHUNK_SIZE * CHUNK_SIZE).map(|i| self.stony_height(o.x + i % CHUNK_SIZE, o.y + i / CHUNK_SIZE)).max().unwrap();
        }
        let c = self.column(col.0);
        if c.high == i32::MIN {
            // A crown can still lean out from next door.
            return if c.isles.is_empty() { i32::MIN } else { c.isles.iter().map(|i| i.base).max().unwrap() + 70 };
        }
        let o = col.0 * CHUNK_SIZE + CHUNK_SIZE / 2;
        let tall = [self.layout.mill, self.layout.lighthouse].iter().any(|r| (o.x - r.x).abs() < 40 && (o.y - r.z).abs() < 40);
        c.high + 8 + TREE_MAX_EXTRA + if tall { 20 } else { 0 }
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
        if col.isles.is_empty() || o.y > max || o.y + CHUNK_SIZE <= col.low.min(ISLAND_Y - 40) && !falls {
            return BlockStorage::Uniform(AIR);
        }
        let mut blocks = vec![AIR; CHUNK_VOLUME];
        let has_ground = !col.ground.is_empty() && col.low < o.y + CHUNK_SIZE && col.high >= o.y;
        let deep = has_ground && col.isles.iter().any(|i| i.radius > 45.0);
        let lattice = deep.then(|| caves.lattice(o));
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
                let Some(g) = has_ground.then(|| col.at(lx, lz)).flatten() else { continue };
                let isle = &col.isles[g.isle as usize];
                let wet = g.water.is_some();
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
                    let depth = g.top - y;
                    // Caves open in hillsides, not underfoot in the grass.
                    let guard = if wet || g.bank { 10 } else if slope < 3 { 6 } else { 0 };
                    if let Some(l) = &lattice
                        && depth >= guard
                        && y > g.bottom + 6
                        && Caves::open(l.sample(lx, ly, lz), depth)
                    {
                        continue;
                    }
                    blocks[i] = self.earth(isle, x, y, z, g, depth, sandy, slope);
                }
            }
        }
        for isle in &col.isles {
            for ball in isle.mouths.iter().flatten() {
                self.dig(&mut blocks, o, &col, *ball);
            }
        }
        if deep {
            let iron = |p: IVec3| {
                let g = col.at(p.x - o.x, p.z - o.z);
                g.filter(|g| g.top - p.y > 7).map_or(0.0, |g| col.isles[g.isle as usize].iron * if g.top - p.y > 40 { 1.5 } else { 1.0 })
            };
            caves.place_ores(&mut blocks, o, iron);
            caves.place_crystals(&mut blocks, o, ISLAND_Y - 26);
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
        for t in self.trees(&col, o) {
            grow(&t, |d, b, wood| put(t.root + d, b, wood));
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

    /// Carves a ball of air out of the ground.
    fn dig(&self, blocks: &mut [BlockId], o: IVec3, col: &Column, (c, r): (DVec3, f64)) {
        let lo = (c - r).floor().as_ivec3().max(o);
        let hi = (c + r).floor().as_ivec3().min(o + CHUNK_SIZE - 1);
        for z in lo.z..=hi.z {
            for x in lo.x..=hi.x {
                if col.at(x - o.x, z - o.z).is_none_or(|g| g.water.is_some() || g.bank) {
                    continue;
                }
                for y in lo.y..=hi.y {
                    if (IVec3::new(x, y, z).as_dvec3() + 0.5 - c).length_squared() < r * r {
                        blocks[local_index(x - o.x, y - o.y, z - o.z)] = AIR;
                    }
                }
            }
        }
    }

    /// Whether a bank here is sand, or grass right down to the water.
    fn sandbank(&self, x: i32, z: i32) -> bool {
        self.detail.noise2(x as f64 / 21.0 + 70.0, z as f64 / 21.0) > 0.34
    }

    /// What the ground is made of at a depth below its surface.
    fn earth(&self, isle: &Isle, x: i32, y: i32, z: i32, g: Ground, depth: i32, sandy: bool, slope: i32) -> BlockId {
        let h = hash3(self.seed ^ 0x11, x, y, z);
        // Veins of floating rock hold the island up, thickest below.
        if depth > 12.min(isle.radius as i32 / 4) {
            let v = self.veins.noise3(x as f64 / 34.0, y as f64 / 26.0, z as f64 / 34.0).abs();
            let deep = (y - g.bottom) as f64 / (g.top - g.bottom).max(1) as f64;
            if v < 0.045 + 0.05 * (1.0 - deep) {
                return FLOATSTONE;
            }
        }
        let snowy = isle.kind == Kind::Frost && g.top > isle.base + 6 + (h % 3) as i32;
        let steep = if isle.kind == Kind::Crags { 3 } else { 4 };
        if depth == 0 && g.water.is_some() {
            // Springs well up out of a patch of mossy rock.
            if isle.spring_at(x, z).is_some() {
                return SPRING;
            }
            if [(1, 0), (-1, 0), (0, 1), (0, -1), (1, 1), (-1, -1)].iter().any(|(dx, dz)| isle.spring_at(x + dx, z + dz).is_some()) {
                return MOSSY_STONE;
            }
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
            0 if slope >= steep => STONE,
            0 if slope == 3 && h.is_multiple_of(3) => MOSSY_STONE,
            0 if snowy => SNOW,
            0 => GRASS,
            1..=3 if slope >= steep => STONE,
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
                let Some(g) = self.ground(&col.isles, x, z).filter(|g| g.water.is_none() && g.edge > 5.0) else { continue };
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
                                blocks[local_index(l.x, l.y, l.z)] = if bare { STONE } else { MOSSY_STONE };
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
                let (x, z) = (o.x + lx, o.z + lz);
                let Some(g) = (!col.ground.is_empty()).then(|| col.at(lx, lz)).flatten() else { continue };
                let y = g.water.map_or(g.top, |w| w.cell()) + 1 - o.y;
                // At the very foot of a chunk there's no telling what's below.
                if !(1..CHUNK_SIZE).contains(&y) {
                    continue;
                }
                let i = local_index(lx, y, lz);
                let below = blocks[local_index(lx, y - 1, lz)];
                if blocks[i] != AIR {
                    continue;
                }
                let k = hash2(self.seed ^ 0xF10E, x, z);
                let roll = unit(splitmix64(k));
                let at = |scale: f64, off: f64| self.forest.noise2(x as f64 / scale + off, z as f64 / scale - off);
                if below.is_water() {
                    if g.water.is_some_and(|w| !w.river) && at(11.0, 300.0) > 0.25 && roll < 0.3 && g.top >= o.y + y - 6 {
                        blocks[i] = LILY_PAD;
                    }
                    continue;
                }
                if g.bank && matches!(below, GRASS | SAND) && at(13.0, 200.0) > 0.1 && roll < 0.4 {
                    for up in 0..1 + (k >> 9 & 0xFFFF) as i32 % 3 {
                        if y + up < CHUNK_SIZE && blocks[local_index(lx, y + up, lz)] == AIR {
                            blocks[local_index(lx, y + up, lz)] = REEDS;
                        }
                    }
                    continue;
                }
                if below != GRASS {
                    continue;
                }
                // Drifts of one flower, each fading into the next.
                let drift = at(26.0, 100.0);
                let kinds = [BUTTERCUP, POPPY, DAISY, CORNFLOWER];
                let kind = kinds[((at(58.0, 150.0) * 2.2 + 2.0).clamp(0.0, 3.99)) as usize];
                let shade = self.wooded(&col.isles[g.isle as usize], x, z);
                let flowers = 0.03 + 0.34 * smoothstep(0.18, 0.62, drift) * (1.0 - shade);
                let grass = 0.16 + 0.34 * smoothstep(-0.3, 0.5, at(34.0, 0.0));
                if roll < flowers {
                    blocks[i] = if (k >> 24).is_multiple_of(7) { kinds[(k >> 28) as usize % 4] } else { kind };
                } else if roll < flowers + grass {
                    blocks[i] = if (k >> 33) % 100 < (shade * 55.0) as u64 { FERN } else { TALL_GRASS };
                }
            }
        }
    }

    /// How wooded a place is, 0 to 1.
    fn wooded(&self, isle: &Isle, x: i32, z: i32) -> f64 {
        let bias = match isle.kind {
            Kind::Woods => 0.45,
            Kind::Grove => 0.22,
            Kind::Crags | Kind::Frost => -0.08,
            Kind::Meadow => 0.0,
        };
        smoothstep(0.08, 0.5, self.forest.fbm2(x as f64 / 120.0, z as f64 / 120.0, 3) + bias)
    }

    fn trees(&self, col: &Column, o: IVec3) -> Vec<Tree> {
        let mut out = Vec::new();
        let cell = |v: i32| v.div_euclid(TREE_CELL);
        for cz in cell(o.z - TREE_REACH)..=cell(o.z + CHUNK_SIZE - 1 + TREE_REACH) {
            for cx in cell(o.x - TREE_REACH)..=cell(o.x + CHUNK_SIZE - 1 + TREE_REACH) {
                let k = hash2(self.seed ^ 0x7E11, cx, cz);
                let x = cx * TREE_CELL + 1 + (k % 5) as i32;
                let z = cz * TREE_CELL + 1 + ((k >> 8) % 5) as i32;
                let c = self.layout.orchard;
                let orchard = ((x - c.x) as f64).hypot((z - c.z) as f64) < ORCHARD_RADIUS;
                // Planted in rows, with a few gone.
                let (x, z) = if orchard { (cx * TREE_CELL + 3, cz * TREE_CELL + 3) } else { (x, z) };
                let Some(g) = self.ground(&col.isles, x, z) else { continue };
                let isle = &col.isles[g.isle as usize];
                let wood = self.wooded(isle, x, z);
                let density = if orchard { 0.85 } else { 0.03 + 0.62 * wood };
                let crowded = (-1..=1).any(|d| self.on_path(x + d, z) || self.on_path(x, z + d)) || self.near_ruin(x, z);
                if unit(splitmix64(k)) >= density || crowded || g.water.is_some() || g.bank || g.edge < 2.5 {
                    continue;
                }
                let root = IVec3::new(x, g.top, z);
                let steep = self.ground(&col.isles, x + 1, z).is_none_or(|n| (n.top - g.top).abs() >= 3);
                let hole = isle.mouths.iter().flatten().any(|(p, r)| (root.as_dvec3() + 0.5 - *p).length() < r + 1.5);
                if steep || hole {
                    continue;
                }
                // Each wood has a character of its own.
                let grove = self.forest.noise2(x as f64 / 150.0 + 500.0, z as f64 / 150.0);
                let pick = (k >> 20) % 10;
                let kind = match isle.kind {
                    _ if orchard => TreeKind::Fruit,
                    Kind::Grove => if grove > 0.0 { TreeKind::Blossom } else { TreeKind::Pale },
                    Kind::Frost => if pick < 7 { TreeKind::Pale } else { TreeKind::Hardwood },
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
                out.push(Tree::new(root, kind, splitmix64(k ^ 0xF00D)));
            }
        }
        out
    }

    fn stamp(&self, blocks: &mut [BlockId], o: IVec3) {
        // Testing every block is slow, so only chunks a ruin touches do it.
        let l = &self.layout;
        let near = |c: IVec3, r: i32| (o + 16 - c).abs().cmple(IVec3::new(r, 28, r) + 16).all();
        let (mill, light) = (near(l.mill, 20), near(l.lighthouse, 6));
        if !mill && !light {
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
        let home = self.group(0, 0).isles[0].clone();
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
    /// and whether there's water on it.
    pub fn outline(&self, isle: &Isle, x: f64, z: f64) -> Option<(i32, i32, bool)> {
        self.ground_of(isle, 0, DVec2::new(x, z)).map(|g| (g.water.map_or(g.top, |w| w.cell()), g.bottom, g.water.is_some()))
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
                let q = middle(p.x, p.y) - isle.center;
                let Some((i, _)) = isle.nearest_river(q) else { continue };
                let r = q.length();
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
        self.great(0, 0).lakes.iter().map(|l| (whole(l.center, l.level), l.spring)).collect()
    }

    /// How wooded an island looks from far away, 0 to 1.
    pub fn greenery(&self, isle: &Isle, x: f64, z: f64) -> f64 {
        self.wooded(isle, x as i32, z as i32)
    }

    // -- the stony world -------------------------------------------------------------------

    /// Height of the ground far below: worn steps, broken by long cracks.
    pub fn stony_height(&self, x: i32, z: i32) -> i32 {
        let (x, z) = (x as f64, z as f64);
        let plain = self.stony.fbm2(x / 340.0, z / 340.0, 4) * 26.0;
        let mesa = smoothstep(0.02, 0.5, self.stony.fbm2(x / 260.0 + 30.0, z / 260.0, 3)) * 64.0;
        let raw = plain + mesa + self.stony.fbm2(x / 34.0, z / 34.0, 3) * 5.0;
        // Terraces: long treads, steep risers.
        const STEP: f64 = 9.0;
        let (n, f) = ((raw / STEP).floor(), (raw / STEP).rem_euclid(1.0));
        let worn = (n + smoothstep(0.55, 1.0, f)) * STEP + f * 1.5;
        let crack = 1.0 - (self.stony.noise2(x / 190.0 - 70.0, z / 190.0).abs() / 0.045).min(1.0);
        (worn - crack * crack * 34.0).floor() as i32
    }

    pub(crate) fn generate_stony(&self, pos: ChunkPos) -> BlockStorage {
        let o = pos.origin();
        if o.y > 160 {
            return BlockStorage::Uniform(AIR);
        }
        if o.y < -160 {
            return BlockStorage::Uniform(DEEPSTONE);
        }
        let mut blocks = vec![AIR; CHUNK_VOLUME];
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (o.x + lx, o.z + lz);
                let top = self.stony_height(x, z);
                let flat = (self.stony_height(x + 1, z) - top).abs().max((self.stony_height(x, z + 1) - top).abs()) <= 1;
                let patch = self.detail.fbm2(x as f64 / 37.0, z as f64 / 37.0, 2);
                for ly in 0..(top - o.y + 1).clamp(0, CHUNK_SIZE) {
                    let y = o.y + ly;
                    let depth = top - y;
                    let h = hash3(self.seed ^ 0x57, x, y, z);
                    blocks[local_index(lx, ly, lz)] = match depth {
                        0..=1 if flat && patch > 0.18 => CRACKED_EARTH,
                        0 if flat && patch < -0.4 => GRAVEL,
                        0..=11 => DRY_ROCK,
                        _ if y > -40 + (h % 5) as i32 => STONE,
                        _ => DEEPSTONE,
                    };
                }
            }
        }
        BlockStorage::from_dense(&blocks)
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
}
