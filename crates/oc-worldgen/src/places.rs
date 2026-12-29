//! The two places: a floating meadow high above a flooded world.
//!
//! Like the classic terrain this is a pure function of the seed and the
//! position. Everything is laid out around the origin: the island's middle
//! is above it, the dead lift runs down from the island to a ruined tower,
//! and the drain lies a few hundred blocks from the tower.

use std::f64::consts::TAU;

use glam::{DVec2, DVec3, IVec3};
use oc_core::blocks::*;
use rustc_hash::FxHashSet;

use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, ColumnPos, UPPER_LAYER_Y, local_index};

use crate::noise::{Simplex, hash2, lerp, smoothstep, splitmix64, unit};
use crate::{Generator, TREE_MAX_EXTRA};

/// Height of the meadow's ground, before hills.
pub const MEADOW_Y: i32 = 1000;
/// Out to here the island is solid; from here to [`ISLAND_RADIUS`] it breaks up.
pub const SOLID_RADIUS: f64 = 250.0;
pub const ISLAND_RADIUS: f64 = 350.0;
/// Middle of the sea's tide.
pub const SEA_BASE: f64 = 0.0;
/// Floor of the tower's roof: dry in every flood.
pub const TOWER_ROOF: i32 = 18;
/// Water level the drain's working platform stands above.
const DRAIN_DECK: i32 = 19;
pub const DRAIN_RADIUS: f64 = 24.0;
const RIVERS: usize = 3;
const LAKES: usize = 5;
const SHAFT: i32 = 3;
const TREE_CELL: i32 = 7;
/// How far a river's valley reaches from its banks.
const VALLEY: f64 = 46.0;
/// Where the path crosses the main river.
const BRIDGE_AT: f64 = 94.0;
const ORCHARD_RADIUS: f64 = 19.0;

/// Where things are, worked out once from the seed.
#[derive(Clone, Debug)]
pub struct Layout {
    /// Foot of the lift: the tower's middle, and the shaft above it.
    pub tower: IVec3,
    /// Middle of the drain's hole.
    pub drain: IVec3,
    /// Where the main river goes over the edge.
    pub falls: IVec3,
    /// Headings of the rivers (radians); the first is the main one.
    rivers: [f64; RIVERS],
    river_phase: [f64; RIVERS],
    /// Lakes: centre and radius.
    lakes: [(DVec2, f64); LAKES],
    pub mill: IVec3,
    pub dam: IVec3,
    pub lighthouse: IVec3,
    /// Direction from each building to its river, and how far off the wheel is.
    mill_axle: (IVec3, i32),
    dam_axle: (IVec3, i32),
    /// Middle of the orchard.
    pub orchard: IVec3,
    /// Columns of the builders' old path: from where you wake to the mill,
    /// over a bridge and on to the lift.
    path: std::sync::Arc<FxHashSet<(i32, i32)>>,
    /// Lamp posts beside it.
    lamps: Vec<(i32, i32)>,
    /// Lowest block of the lift shaft's surroundings on the island.
    pub shaft_top: i32,
}

pub struct Places {
    seed: u64,
    hills: Simplex,
    ridge: Simplex,
    detail: Simplex,
    under: Simplex,
    veins: Simplex,
    forest: Simplex,
    seabed: Simplex,
    stacks: Simplex,
    flats: Simplex,
    pub layout: Layout,
}

/// One column of the island.
#[derive(Clone, Copy, Debug)]
struct Ground {
    top: i32,
    bottom: i32,
    /// Water standing or running here, up to this height.
    water: Option<(i32, bool)>,
}

#[derive(Clone, Copy, Debug)]
struct Tree {
    x: i32,
    z: i32,
    root: i32,
    height: i32,
    kind: TreeKind,
    shape: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum TreeKind {
    Oak,
    /// An old one, standing alone.
    GreatOak,
    Pale,
    Blossom,
    Hardwood,
    Fruit,
    Mangrove,
}

fn polar(angle: f64, r: f64) -> DVec2 {
    DVec2::new(angle.cos() * r, angle.sin() * r)
}

fn whole(p: DVec2, y: i32) -> IVec3 {
    IVec3::new(p.x.round() as i32, y, p.y.round() as i32)
}

impl Places {
    pub fn new(seed: u64) -> Self {
        let s = |k: u64| Simplex::new(splitmix64(seed ^ splitmix64(k + 100)));
        let main = unit(splitmix64(seed ^ 0xA11)) * TAU;
        let rivers = std::array::from_fn(|i| main + i as f64 * TAU / RIVERS as f64 + if i > 0 { 0.4 } else { 0.0 });
        let river_phase = std::array::from_fn(|i| unit(splitmix64(seed ^ (0xB0 + i as u64))) * TAU);
        // The lift stands a little round from the main falls, so the falls'
        // power is within reach of the tower.
        let lift = main - 0.42;
        let tower = whole(polar(lift, 222.0), 0);
        let drain = whole(polar(lift - 0.35, 610.0), 0);
        let lakes = std::array::from_fn(|i| {
            let h = splitmix64(seed ^ (0xCA + i as u64));
            let a = main + 0.95 + i as f64 * 1.05 + (unit(h) - 0.5) * 0.25;
            (polar(a, 95.0 + unit(splitmix64(h)) * 95.0), 13.0 + unit(h >> 7) * 9.0)
        });
        let mut p = Self {
            seed,
            hills: s(1),
            ridge: s(2),
            detail: s(3),
            under: s(4),
            veins: s(5),
            forest: s(6),
            seabed: s(7),
            stacks: s(8),
            flats: s(9),
            layout: Layout {
                tower,
                drain,
                falls: IVec3::ZERO,
                rivers,
                river_phase,
                lakes,
                mill: IVec3::ZERO,
                dam: IVec3::ZERO,
                lighthouse: IVec3::ZERO,
                mill_axle: (IVec3::X, 6),
                dam_axle: (IVec3::X, 6),
                orchard: IVec3::ZERO,
                path: Default::default(),
                lamps: Vec::new(),
                shaft_top: MEADOW_Y,
            },
        };
        let lip = p.river_lip(0);
        p.layout.falls = whole(p.river_point(0, lip + 2.0), 0);
        p.layout.shaft_top = p.land_height(tower.x, tower.z);
        // The mill sits on the main river's bank, the dam on another river.
        let beside = |p: &Self, river: usize, r: f64, off: f64| {
            let c = p.river_point(river, r);
            let dir = (p.river_point(river, r + 1.0) - c).normalize();
            let side = c + DVec2::new(-dir.y, dir.x) * off;
            whole(side, p.river_level(r))
        };
        p.layout.mill = beside(&p, 0, 74.0, 8.0);
        p.layout.dam = beside(&p, 1, 150.0, 9.0);
        let axle = |p: &Self, at: IVec3| {
            let mut best = (IVec3::X, 18);
            for dir in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
                for k in 5..best.1 {
                    let c = at + dir * k;
                    if matches!(p.land(c.x, c.z).1, Some((_, true))) {
                        best = (dir, k);
                        break;
                    }
                }
            }
            best
        };
        // Room for the wheels to stand in the stream.
        let out = |(dir, k): (IVec3, i32), by: i32| (dir, k + by);
        p.layout.mill_axle = out(axle(&p, p.layout.mill), 2);
        p.layout.dam_axle = out(axle(&p, p.layout.dam), 1);
        // Each building stands level with the water its wheel dips into.
        let level = |p: &Self, at: IVec3, (dir, k): (IVec3, i32)| {
            let c = at + dir * k;
            p.land(c.x, c.z).1.map_or(at.y, |w| w.0)
        };
        p.layout.mill.y = level(&p, p.layout.mill, p.layout.mill_axle);
        p.layout.dam.y = level(&p, p.layout.dam, p.layout.dam_axle);
        let l = whole(polar(lift + 0.16, 236.0), 0);
        p.layout.lighthouse = IVec3::new(l.x, p.land_height(l.x, l.z), l.z);
        p.layout.orchard = beside(&p, 0, 52.0, -30.0);
        let (path, lamps) = p.lay_path();
        p.layout.path = std::sync::Arc::new(path);
        p.layout.lamps = lamps;
        p
    }

    // -- the meadow ------------------------------------------------------------

    /// Columns of the old path, three wide with ragged edges.
    fn lay_path(&self) -> (FxHashSet<(i32, i32)>, Vec<(i32, i32)>) {
        let bank = |r: f64, off: f64| {
            let c = self.river_point(0, r);
            let dir = (self.river_point(0, r + 1.0) - c).normalize();
            c + DVec2::new(-dir.y, dir.x) * off
        };
        let mut line: Vec<DVec2> = (0..7).map(|i| bank(34.0 + i as f64 * 5.0, 12.0)).collect();
        // Past the mill's landward side, then straight over the river.
        line.extend([bank(74.0, 17.0), bank(84.0, 14.0), bank(BRIDGE_AT, 9.0), bank(BRIDGE_AT, -9.0)]);
        let from = *line.last().unwrap();
        let t = self.layout.tower;
        let to = DVec2::new(t.x as f64, t.z as f64);
        let to = to - (to - from).normalize() * 6.0;
        let side = (to - from).perp().normalize();
        line.extend((1..=24).map(|i| {
            let k = i as f64 / 24.0;
            from.lerp(to, k) + side * (k * TAU).sin() * 9.0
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
                        let d = (DVec2::new(x as f64 + 0.5, z as f64 + 0.5) - c).length();
                        if d < 1.25 + 0.5 * unit(hash2(self.seed ^ 0x9A7, x, z)) {
                            out.insert((x, z));
                        }
                    }
                }
            }
        }
        // And one at each corner of the bridge.
        let half = Self::river_half_width(0, BRIDGE_AT) + 1.6;
        let dir = (self.river_point(0, BRIDGE_AT + 1.0) - self.river_point(0, BRIDGE_AT)).normalize();
        for (off, along) in [(half, 2.6), (half, -2.6), (-half, 2.6), (-half, -2.6)] {
            let p = bank(BRIDGE_AT, off) + dir * along;
            lamps.push((p.x.floor() as i32, p.y.floor() as i32));
        }
        lamps.retain(|l| !out.contains(l));
        (out, lamps)
    }

    fn river_angle(&self, i: usize, r: f64) -> f64 {
        // Meanders, straightening towards the edge.
        self.layout.rivers[i] + 0.22 * (r / 46.0 + self.layout.river_phase[i]).sin() * (1.0 - r / 420.0)
    }

    fn river_point(&self, i: usize, r: f64) -> DVec2 {
        polar(self.river_angle(i, r), r)
    }

    /// Water level of every river at distance `r` from the middle: down one
    /// block at a time.
    fn river_level(&self, r: f64) -> i32 {
        MEADOW_Y - ((r - 24.0).max(0.0) / 64.0) as i32
    }

    fn river_half_width(i: usize, r: f64) -> f64 {
        (if i == 0 { 3.2 } else { 1.8 }) + r / 200.0
    }

    /// How far out the island reaches in a direction.
    fn rim(&self, angle: f64) -> f64 {
        let (s, c) = angle.sin_cos();
        ISLAND_RADIUS + self.detail.noise2(c * 2.1, s * 2.1) * 22.0 - 10.0
    }

    /// Where a river's bed ends and its fall begins.
    fn river_lip(&self, i: usize) -> f64 {
        self.rim(self.layout.rivers[i]) - 14.0
    }

    /// Nearest river: (index, distance to its middle, distance from the island's middle).
    fn nearest_river(&self, x: f64, z: f64) -> (usize, f64, f64) {
        let r = (x * x + z * z).sqrt();
        let theta = z.atan2(x);
        let mut best = (0, f64::MAX, r);
        for i in 0..RIVERS {
            let mut d = (theta - self.river_angle(i, r)).rem_euclid(TAU);
            if d > TAU / 2.0 {
                d = TAU - d;
            }
            // Arc length, corrected for the meander's slant.
            let slope = 0.22 * r / 46.0 * (r / 46.0 + self.layout.river_phase[i]).cos();
            let dist = if d < 1.4 { d * r / (1.0 + slope * slope).sqrt() } else { r };
            if dist < best.1 {
                best = (i, dist, r);
            }
        }
        best
    }

    /// The hills before water is cut into them.
    fn raw_land(&self, x: f64, z: f64) -> f64 {
        let r = (x * x + z * z).sqrt();
        // Long, walkable slopes nearly everywhere; crags gather in a few places.
        let rolling = self.hills.fbm2(x / 210.0, z / 210.0, 2) * 10.0 + 5.0;
        let crags = smoothstep(0.05, 0.5, self.hills.noise2(x / 210.0 + 40.0, z / 210.0 - 40.0));
        let crags = crags * smoothstep(105.0, 170.0, r);
        let ridge = ((self.ridge.ridged2(x / 190.0, z / 190.0, 4) - 0.42).max(0.0) / 0.58).powf(1.3) * 44.0 * crags;
        let fine = self.detail.fbm2(x / 42.0, z / 42.0, 2) * 0.8;
        // Gentle in the middle, where you wake.
        let start = smoothstep(18.0, 80.0, r);
        MEADOW_Y as f64 + 2.0 + (rolling.max(0.0) + ridge) * (0.18 + 0.82 * start) + fine
    }

    fn lake_level(&self, i: usize) -> i32 {
        let (c, _) = self.layout.lakes[i];
        (self.raw_land(c.x, c.y).floor() as i32 - 2).max(MEADOW_Y - 1)
    }

    /// Ground height on the solid island, with rivers and lakes cut in.
    fn land(&self, x: i32, z: i32) -> (f64, Option<(i32, bool)>) {
        let (xf, zf) = (x as f64 + 0.5, z as f64 + 0.5);
        let mut h = self.raw_land(xf, zf);
        let mut water = None;
        for (i, (c, radius)) in self.layout.lakes.iter().enumerate() {
            let d = (DVec2::new(xf, zf) - *c).length() + self.detail.noise2(xf / 9.0, zf / 9.0) * 1.8;
            if d < radius + 16.0 {
                let level = self.lake_level(i);
                let shore = level as f64 + 1.0;
                h = lerp(shore, h, smoothstep(*radius, radius + 16.0, d));
                if d < *radius {
                    h = level as f64 - 1.0 - (1.0 - (d / radius).powi(2)) * 7.0;
                    water = Some((level, false));
                }
            }
        }
        // The spring in the middle feeds every river.
        let r = (xf * xf + zf * zf).sqrt();
        let spring = 15.0;
        let (i, d, _) = self.nearest_river(xf, zf);
        let half = Self::river_half_width(i, r);
        let d = if r < spring + 14.0 { d.min((r - spring).max(0.0) + half * (r / spring).min(1.0)) } else { d };
        if d < half + VALLEY {
            let level = self.river_level(r);
            h = lerp(level as f64 + 1.0, h, smoothstep(half + 2.0, half + VALLEY, d));
            if d < half {
                let depth = 1.4 + 2.2 * (1.0 - (d / half).powi(2)) + if r < spring { 2.0 } else { 0.0 };
                h = level as f64 - depth;
                water = Some((level, r > spring));
            } else if d < half + 1.5 {
                h = h.max(level as f64 + 0.01);
            }
        }
        (h, water)
    }

    pub fn land_height(&self, x: i32, z: i32) -> i32 {
        self.land(x, z).0.floor() as i32
    }

    /// The island at one column, or nothing where there is only sky.
    fn ground(&self, x: i32, z: i32) -> Option<Ground> {
        let (xf, zf) = (x as f64 + 0.5, z as f64 + 0.5);
        let r = (xf * xf + zf * zf).sqrt();
        if r > ISLAND_RADIUS + 14.0 {
            return None;
        }
        let rim = self.rim(zf.atan2(xf));
        // The lift's shaft goes right through.
        let t = self.layout.tower;
        if (x - t.x).abs() <= SHAFT && (z - t.z).abs() <= SHAFT {
            return None;
        }
        let (i, d, _) = self.nearest_river(xf, zf);
        let on_bed = d < Self::river_half_width(i, r) + 3.5;
        if on_bed && r > self.river_lip(i) {
            return None;
        }
        let (h, water) = self.land(x, z);
        let mut top = h.floor() as i32;
        let rough = self.under.fbm2(xf / 38.0, zf / 38.0, 3) * 16.0 + self.under.noise2(xf / 9.0, zf / 9.0) * 5.0;
        let bowl = (1.0 - (r / (ISLAND_RADIUS + 20.0)).powi(2)).max(0.0).sqrt();
        let mut thick = 14.0 + 96.0 * bowl + rough;
        if r > SOLID_RADIUS && !on_bed {
            // Cells drift apart: cracks first, then gaps, then loose pieces.
            let t = ((r - SOLID_RADIUS) / (rim - SOLID_RADIUS)).clamp(0.0, 1.0);
            let (cell, edge) = self.shards(xf, zf);
            let gap = 0.6 + t * 6.0;
            if r > rim || edge < gap || unit(cell) < 0.75 * t.powf(1.6) {
                return None;
            }
            let k = splitmix64(cell);
            top -= (unit(k) * 16.0 * t) as i32;
            // Pieces taper to a point beneath.
            thick = (thick * (1.0 - 0.6 * t)).min(6.0 + (edge - gap) * 3.2 + rough * 0.2);
        } else if on_bed && r > SOLID_RADIUS {
            thick = thick.min(16.0);
        }
        Some(Ground { top, bottom: top - (thick.max(3.0) as i32), water })
    }

    /// Voronoi cell at a point: its hash, and the distance to its edge.
    fn shards(&self, x: f64, z: f64) -> (u64, f64) {
        const SIZE: f64 = 24.0;
        let (gx, gz) = ((x / SIZE).floor() as i32, (z / SIZE).floor() as i32);
        let mut best = (f64::MAX, 0u64, DVec2::ZERO);
        let mut points = [(DVec2::ZERO, 0u64); 25];
        let mut n = 0;
        for dz in -2..=2 {
            for dx in -2..=2 {
                let h = hash2(self.seed ^ 0x5AAD, gx + dx, gz + dz);
                let c = DVec2::new(
                    ((gx + dx) as f64 + 0.15 + 0.7 * unit(h)) * SIZE,
                    ((gz + dz) as f64 + 0.15 + 0.7 * unit(splitmix64(h))) * SIZE,
                );
                points[n] = (c, h);
                n += 1;
                let d = (c - DVec2::new(x, z)).length();
                if d < best.0 {
                    best = (d, h, c);
                }
            }
        }
        let p = DVec2::new(x, z);
        let edge = points
            .iter()
            .filter(|(_, h)| *h != best.1)
            .map(|(c, _)| ((*c + best.2) * 0.5 - p).dot((*c - best.2).normalize()))
            .fold(f64::MAX, f64::min);
        (best.1, edge)
    }

    /// Inside one of the falls, if so.
    fn in_falls(&self, x: i32, z: i32) -> Option<i32> {
        let p = DVec2::new(x as f64 + 0.5, z as f64 + 0.5);
        let r = p.length();
        if !(ISLAND_RADIUS - 60.0..ISLAND_RADIUS + 30.0).contains(&r) {
            return None;
        }
        for i in 0..RIVERS {
            let lip = self.river_lip(i);
            let c = self.river_point(i, lip + 0.5);
            let dir = c.normalize();
            let (along, across) = ((p - c).dot(dir), (p - c).dot(DVec2::new(-dir.y, dir.x)).abs());
            if (-0.8..2.4).contains(&along) && across < Self::river_half_width(i, lip) - 0.3 {
                return Some(self.river_level(lip));
            }
        }
        None
    }

    // -- the water world -------------------------------------------------------

    /// Seabed height and whether it's a black stone stack.
    fn seabed(&self, x: i32, z: i32) -> (i32, bool) {
        let (xf, zf) = (x as f64 + 0.5, z as f64 + 0.5);
        let r = (xf * xf + zf * zf).sqrt();
        let mut h = -27.0 + self.seabed.fbm2(xf / 140.0, zf / 140.0, 4) * 11.0 + self.detail.fbm2(xf / 24.0, zf / 24.0, 2);
        let mut rock = false;
        // Under the island only deep water, but for the ground round the
        // tower; the flats and stacks begin past its foot.
        let t = DVec2::new((x - self.layout.tower.x) as f64, (z - self.layout.tower.z) as f64).length();
        let open = smoothstep(330.0, 400.0, r).max(1.0 - smoothstep(70.0, 105.0, t));
        if open > 0.0 {
            let flat = smoothstep(0.12, 0.4, self.flats.fbm2(xf / 95.0, zf / 95.0, 3));
            h = lerp(h, -1.5 + self.detail.fbm2(xf / 18.0, zf / 18.0, 2) * 3.0, flat * open);
            let stack = self.stacks.fbm2(xf / 42.0, zf / 42.0, 3);
            if stack > 0.34 && t > 14.0 {
                // Some are low skerries, some great towers.
                let tall = smoothstep(-0.5, 0.75, self.stacks.noise2(xf / 75.0 + 90.0, zf / 75.0));
                let crown = 4.0 + tall * tall * 38.0 + (stack - 0.34) * 22.0 + self.detail.noise2(xf / 6.0, zf / 6.0) * 1.5;
                h = lerp(h, crown, smoothstep(0.34, 0.34 + 0.05 + tall * 0.05, stack) * open);
                rock = h > -20.0;
            }
        }
        // A shelf round the tower: footing for a first base.
        if t < 46.0 {
            let shelf = -6.0 - t * 0.09 + self.detail.fbm2(xf / 14.0, zf / 14.0, 2) * 1.4;
            h = lerp(shelf, h.min(-9.0), smoothstep(26.0, 46.0, t));
            rock = false;
        }
        // A sandy island a short swim from the tower.
        let b = self.beach();
        let from = DVec2::new(xf - b.x as f64, zf - b.z as f64);
        let far = from.length() + self.detail.fbm2(xf / 16.0, zf / 16.0, 2) * 5.0;
        if far < 34.0 {
            h = lerp(7.0 - far * 0.42, h, smoothstep(24.0, 34.0, far));
            rock = false;
        }
        // The falls have dug a pool.
        let f = DVec2::new((x - self.layout.falls.x) as f64, (z - self.layout.falls.z) as f64).length();
        if f < 30.0 {
            h = lerp(-34.0, h, smoothstep(8.0, 30.0, f));
            rock = false;
        }
        let d = self.drain_distance(x, z);
        if d < DRAIN_RADIUS + 34.0 {
            // A stone rim, then the shaft straight down.
            h = lerp(-24.0, h, smoothstep(DRAIN_RADIUS + 4.0, DRAIN_RADIUS + 34.0, d));
            rock = d < DRAIN_RADIUS + 12.0;
            if d < DRAIN_RADIUS {
                h = -110.0;
            }
        }
        (h.floor() as i32, rock)
    }

    /// Middle of the small island by the tower, on the side away from the
    /// causeway.
    pub fn beach(&self) -> IVec3 {
        let (t, d) = (self.layout.tower, self.layout.drain);
        let away = DVec2::new((t.x - d.x) as f64, (t.z - d.z) as f64).normalize();
        let out = DVec2::new(t.x as f64, t.z as f64).normalize();
        let p = DVec2::new(t.x as f64, t.z as f64) + (away * 0.25 + DVec2::new(-out.y, out.x) * if away.perp_dot(out) > 0.0 { -1.0 } else { 1.0 }).normalize() * 38.0;
        whole(p, 6)
    }

    /// Windows the sea has worn through the stacks.
    fn worn(&self, p: IVec3) -> bool {
        let y = (p.y as f64 - 3.0) / 6.0;
        y.abs() < 1.0 && self.under.noise3(p.x as f64 / 17.0, p.y as f64 / 26.0, p.z as f64 / 17.0) > 0.36 + y * y * 0.3
    }

    fn drain_distance(&self, x: i32, z: i32) -> f64 {
        DVec2::new((x - self.layout.drain.x) as f64, (z - self.layout.drain.z) as f64).length()
    }

    // -- what the builders left --------------------------------------------------

    /// Blocks of the ruins; `None` leaves the terrain as it is.
    fn ruin(&self, p: IVec3) -> Option<BlockId> {
        let l = &self.layout;
        let t = p - l.tower;
        if t.x.abs() <= 6 && t.z.abs() <= 6 {
            if p.y >= UPPER_LAYER_Y {
                return self.lift_head(p, t);
            }
            return self.tower(p, t);
        }
        if p.y < UPPER_LAYER_Y {
            let d = p - l.drain;
            if d.x.abs() <= 40 && d.z.abs() <= 40 {
                return self.drain(p, d);
            }
            return None;
        }
        self.mill(p - l.mill)
            .or_else(|| self.dam(p - l.dam))
            .or_else(|| self.lighthouse(p - l.lighthouse))
    }

    /// The bottom station: a square tower on the seabed. Under its roof a
    /// stair winds down round the walls to the pump room.
    fn tower(&self, p: IVec3, t: IVec3) -> Option<BlockId> {
        let ring = t.x.abs().max(t.z.abs());
        if t.x == 0 && t.z == 0 && p.y > TOWER_ROOF {
            return Some(RELIC_CABLE);
        }
        if t.x == 6 && t.z == 0 && (-8..=0).contains(&p.y) {
            return Some(AIR);
        }
        // A rope up the outside, from the beach side to a gap in the wall.
        if t == IVec3::new(-6, t.y, 0) && (-7..=TOWER_ROOF).contains(&p.y) {
            return Some(ROPE);
        }
        if ring == 6 {
            // Buttresses at the corners, and two courses round the walls.
            let both = t.x.abs().min(t.z.abs());
            let old = crate::hash3(self.seed ^ 0x70E, p.x, p.y, p.z).is_multiple_of(5);
            let brick = if old { MOSSY_STONE } else { OLD_BRICK };
            return match both {
                4..=6 if (-16..=if both == 6 { 9 } else { 13 }).contains(&p.y) => Some(brick),
                2.. if p.y == 14 => Some(OLD_BRICK_SLAB),
                2.. if p.y == TOWER_ROOF => Some(OLD_BRICK),
                _ => None,
            };
        }
        if ring > 5 || p.y > TOWER_ROOF + 4 || p.y < -16 {
            return None;
        }
        let y = p.y;
        if y > TOWER_ROOF {
            // Winch, control and broken corner posts round an open roof.
            return match (t.x, y - TOWER_ROOF, t.z) {
                (3, 1, 0) => Some(WINCH),
                (3, 1, 2) => Some(LIFT_CONTROL),
                (-4, 1, -4) => Some(CRAFTING_TABLE),
                (-4, 1, -2) => Some(CHEST),
                (x, h, z) if x.abs() == 5 && z.abs() == 5 && h <= 4 => Some(if h == 4 { LANTERN } else { OLD_BRICK }),
                (-5, 1, 0) => Some(AIR),
                (x, 1, z) if ring == 5 && !hash2(self.seed ^ 3, x, z).is_multiple_of(4) => Some(OLD_BRICK),
                _ => Some(AIR),
            };
        }
        if y == TOWER_ROOF {
            // The stairwell's hatch is the only way in.
            return Some(if (t.x, t.z) == (-2, 4) || (t.x, t.z) == (-1, 4) { AIR } else { OLD_BRICK });
        }
        // The pump's outlet runs through the wall to a pit outside.
        if y == -8 && t.z == 0 && (3..=5).contains(&t.x) {
            return Some(PIPE);
        }
        if ring == 5 || y <= -10 {
            // The seal still holds: no water gets through these walls.
            return Some(if ring == 5 { SEALED_BRICKS } else { BLACK_STONE });
        }
        if y == -9 {
            return Some(OLD_BRICK);
        }
        // Stairs: one step per block round the inside wall, going down.
        if ring == 4 || ring == 3 {
            let path = stair_index(t.x, t.z);
            if ring == 4
                && let Some(i) = path
            {
                let step = TOWER_ROOF - 1 - (i - stair_index(-2, 4).unwrap()).rem_euclid(32);
                let turn = 32;
                let above = (y - step).rem_euclid(turn);
                if above == 0 && y > -9 {
                    return Some(OLD_BRICK);
                }
            }
            return Some(AIR);
        }
        // The pump room's machinery stands in the middle at the bottom.
        if y <= -4 {
            return Some(match (t.x, y, t.z) {
                (0, -8, 0) => BLADES,
                (0, -7, 0) => CRANK,
                (1, -8, 0) => PIPE,
                // Missing: the pipe at (2, -8, 0), between blades and wall.
                (-2, -8, -2) | (2, -8, 2) => LANTERN,
                _ => AIR,
            });
        }
        // A brick core carries the roof, with a lamp let in at each turn.
        if matches!((t.x, y, t.z), (0, 14, 1) | (1, 9, 0) | (0, 4, -1) | (-1, -1, 0)) {
            return Some(LAMP);
        }
        Some(if ring <= 1 && y > -3 { OLD_BRICK } else { AIR })
    }

    /// The top station: a frame over the shaft.
    fn lift_head(&self, p: IVec3, t: IVec3) -> Option<BlockId> {
        let top = self.layout.shaft_top;
        let ring = t.x.abs().max(t.z.abs());
        if t.x == 0 && t.z == 0 && p.y <= top + 6 {
            return Some(RELIC_CABLE);
        }
        let y = p.y - top;
        // The deck stops level with these planks.
        if ring == SHAFT && y == 0 {
            return Some(HARDWOOD_PLANKS);
        }
        if (t.x, y, t.z) == (SHAFT + 2, 1, 0) {
            return Some(LIFT_CONTROL);
        }
        if (t.x, y, t.z) == (SHAFT + 2, 0, 0) {
            return Some(OLD_BRICK);
        }
        if ring == SHAFT + 1 && (-14..=0).contains(&y) {
            return Some(OLD_BRICK);
        }
        if ring == SHAFT + 1 && y == 1 && t.x != 0 && t.z != 0 {
            return Some(OLD_BRICK);
        }
        let corner = t.x.abs() == SHAFT + 1 && t.z.abs() == SHAFT + 1;
        if corner && (1..=6).contains(&y) {
            return Some(if y == 6 { HARDWOOD_LOG } else { OLD_BRICK });
        }
        // Lanterns on the low walls, still burning.
        if y == 2 && t.x.abs() == SHAFT + 1 && t.z.abs() == 1 {
            return Some(LANTERN);
        }
        if y == 7 && (ring == SHAFT + 1 || t.x == 0 || t.z == 0) && ring <= SHAFT + 1 {
            return Some(HARDWOOD_LOG);
        }
        // A low roof, some of its boards gone.
        let rise = SHAFT + 3 - t.x.abs();
        if t.z.abs() <= SHAFT + 2 && rise >= 0 && y == 8 + rise / 2 && (t.x, t.z) != (0, 0) {
            let gone = hash2(self.seed ^ 0x40F, t.x, t.z).is_multiple_of(11);
            return Some(match (gone, rise % 2) {
                (true, _) => AIR,
                (_, 0) => HARDWOOD_SLAB,
                _ => HARDWOOD_PLANKS,
            });
        }
        (ring > SHAFT && (1..=8).contains(&y) && ring <= SHAFT + 2).then_some(AIR)
    }

    fn drain(&self, p: IVec3, d: IVec3) -> Option<BlockId> {
        let r = ((d.x * d.x + d.z * d.z) as f64).sqrt();
        // Shut doors across the shaft, a little way down.
        if r < DRAIN_RADIUS + 1.0 && (-40..=-38).contains(&p.y) {
            return Some(DRAIN_GATE);
        }
        if (DRAIN_RADIUS..DRAIN_RADIUS + 5.0).contains(&r) && (-100..=-22).contains(&p.y) {
            return Some(BLACK_STONE);
        }
        // Eight pillars carry a ring walkway on arches, above every flood.
        let c = d - IVec3::new(DRAIN_RADIUS as i32 + 2, DRAIN_DECK, 0);
        match (c.x, c.y, c.z) {
            (0, 1, 0) => return Some(DRAIN_CONTROL),
            (0, 1, 1) => return Some(WIRE),
            // A way up from the water, and the gap in the wall it comes to.
            (2, _, 0) if (-30..=0).contains(&c.y) => return Some(ROPE),
            (1, 1, -1..=1) => return Some(AIR),
            _ => {}
        }
        let a = (d.z as f64).atan2(d.x as f64).rem_euclid(TAU) / TAU * 8.0 + 0.5;
        let off = (a - a.round()).abs() * TAU / 8.0 * r;
        let old = |salt: u64| hash2(self.seed ^ salt, p.x, p.z);
        if (DRAIN_RADIUS + 1.0..DRAIN_RADIUS + 4.0).contains(&r) {
            let under = DRAIN_DECK - p.y;
            let arch = if (0..7).contains(&under) { (6 - under) as f64 * (6 - under) as f64 * 0.24 } else { 0.0 };
            if under == 0 || (-22..DRAIN_DECK).contains(&p.y) && off < 1.6 + arch {
                return Some(if old(0xD2 ^ p.y as u64).is_multiple_of(9) { MOSSY_STONE } else { OLD_BRICK });
            }
            let rim = !(DRAIN_RADIUS + 2.0..DRAIN_RADIUS + 3.0).contains(&r);
            let post = off < 0.7 && r >= DRAIN_RADIUS + 3.0;
            match -under {
                1 if post => return Some(OLD_BRICK),
                2 if post => return Some(OLD_BRICK),
                3 if post => return Some(LANTERN),
                1 if rim && !old(0xD1).is_multiple_of(4) => return Some(OLD_BRICK_SLAB),
                _ => {}
            }
        }
        // Feet spreading out below the water.
        if (DRAIN_RADIUS..DRAIN_RADIUS + 6.0).contains(&r) && off < 2.8 && (-22..-9).contains(&p.y) {
            return Some(OLD_BRICK);
        }
        None
    }

    /// Broken arches marching from the tower to the drain: the builders'
    /// causeway, and the way to go.
    fn causeway(&self, p: IVec3) -> Option<BlockId> {
        let l = &self.layout;
        let flat = |v: IVec3| DVec2::new(v.x as f64, v.z as f64);
        let line = flat(l.drain) - flat(l.tower);
        let (len, dir) = (line.length(), line.normalize());
        let q = flat(p) - flat(l.tower);
        let (along, across) = (q.dot(dir), q.perp_dot(dir));
        if !(16.0..len - DRAIN_RADIUS - 6.0).contains(&along) || across.abs() > 3.0 {
            return None;
        }
        const SPAN: f64 = 22.0;
        const DECK: i32 = 14;
        let bay = (along / SPAN).round();
        let off = (along - bay * SPAN).abs();
        let h = |salt: u64| unit(hash2(self.seed ^ salt, bay as i32, 7));
        // How high each pier still stands, and which spans still do.
        let whole = h(0xCA1) < 0.42;
        let top = if whole { DECK } else { 2 + (h(0xCA2) * 11.0) as i32 };
        let ragged = (crate::hash3(self.seed ^ 0xCA3, p.x, 0, p.z) % 3) as i32;
        let brick = if crate::hash3(self.seed ^ 0xCA4, p.x, p.y, p.z).is_multiple_of(6) { MOSSY_STONE } else { OLD_BRICK };
        if across.abs() <= 2.0 && off <= 2.0 && p.y <= top - if whole { 0 } else { ragged } {
            return Some(brick);
        }
        if across.abs() <= 3.0 && off <= 3.0 && p.y <= -7 {
            return Some(brick);
        }
        if !whole {
            return None;
        }
        // Half an arch springs from each side, ending where it broke.
        let reach = 5.0 + h(0xCA5) * 6.0 + ragged as f64 * 0.7;
        let under = DECK - p.y;
        if across.abs() <= 2.0 && off < reach && (0..8).contains(&under) {
            let arch = 2.0 + (7 - under) as f64 * (7 - under) as f64 * 0.19;
            if off < arch {
                return Some(brick);
            }
        }
        if p.y == DECK + 1 {
            return match () {
                _ if off < 0.8 && across.abs() < 0.8 => Some(LANTERN),
                _ if across.abs() > 1.4 && across.abs() <= 2.0 && off < reach.min(8.0) && ragged > 0 => Some(OLD_BRICK_SLAB),
                _ => None,
            };
        }
        None
    }

    fn near_causeway(&self, x0: i32, z0: i32) -> bool {
        let l = &self.layout;
        let a = DVec2::new(l.tower.x as f64, l.tower.z as f64);
        let line = DVec2::new(l.drain.x as f64, l.drain.z as f64) - a;
        let c = DVec2::new(x0 as f64 + 16.0, z0 as f64 + 16.0) - a;
        let k = (c.dot(line) / line.length_squared()).clamp(0.0, 1.0);
        (c - line * k).length() < 28.0
    }

    /// Walls of a drowned town on the shelf round the tower: how high they
    /// stand above the seabed here, and whether this is only a floor.
    fn town(&self, x: i32, z: i32) -> Option<(i32, i32)> {
        const PLOT: i32 = 13;
        let t = self.layout.tower;
        let (qx, qz) = (x - t.x + PLOT / 2, z - t.z + PLOT / 2);
        let plot = (qx.div_euclid(PLOT), qz.div_euclid(PLOT));
        if plot == (0, 0) || plot.0.abs() > 4 || plot.1.abs() > 4 {
            return None;
        }
        let k = hash2(self.seed ^ 0x70A, plot.0, plot.1);
        let (cx, cz) = (t.x + plot.0 * PLOT, t.z + plot.1 * PLOT);
        let far = ((cx - t.x) as f64).hypot((cz - t.z) as f64);
        if k.is_multiple_of(5) || !(12.0..54.0).contains(&far) {
            return None;
        }
        let base = self.seabed(cx, cz).0;
        if !(-15..=-5).contains(&base) {
            return None;
        }
        let (hx, hz) = (3 + (k >> 8) as i32 % 2, 3 + (k >> 12) as i32 % 2);
        let (dx, dz) = (x - cx, z - cz);
        if dx.abs() > hx || dz.abs() > hz {
            return None;
        }
        let wall = dx.abs() == hx || dz.abs() == hz;
        let door = dz == hz && dx.abs() <= 0;
        if !wall || door {
            return Some((base, 0));
        }
        // Walls stand tallest at their corners.
        let corner = (dx.abs() == hx) as i32 + (dz.abs() == hz) as i32 == 2;
        let left = 1 + (self.detail.noise2(x as f64 / 3.5, z as f64 / 3.5) * 2.4 + 1.6) as i32 + corner as i32 * 2;
        Some((base, left.max(1)))
    }

    fn town_block(&self, p: IVec3, (base, wall): (i32, i32)) -> Option<BlockId> {
        let k = crate::hash3(self.seed ^ 0x70B, p.x, p.y, p.z);
        let y = p.y - base;
        match y {
            -4..=0 => Some(if k.is_multiple_of(3) { MOSSY_STONE } else { COBBLESTONE }),
            // A window here and there.
            2 if wall > 3 && (p.x + p.z).rem_euclid(4) == 0 => Some(AIR),
            _ if y > 0 && y <= wall => Some(if k.is_multiple_of(4) { MOSSY_STONE } else { OLD_BRICK }),
            _ if y > 0 && y <= 5 => Some(AIR),
            _ => None,
        }
    }

    /// A block's place in a building whose axle points along `dir` to the
    /// river: how far along it, and how far to the side.
    fn along(q: IVec3, dir: IVec3) -> (i32, i32) {
        (q.x * dir.x + q.z * dir.z, q.x * dir.z - q.z * dir.x)
    }

    /// The axle from a building to its wheel in the river.
    fn axle(q: IVec3, (dir, len): (IVec3, i32), from: i32) -> Option<BlockId> {
        let (u, v) = Self::along(q, dir);
        if q.y != 1 || v != 0 || u < from {
            return None;
        }
        match u.cmp(&len) {
            std::cmp::Ordering::Less => Some(SHAFT_BLOCK),
            std::cmp::Ordering::Equal => Some(WATER_WHEEL),
            std::cmp::Ordering::Greater => None,
        }
    }

    /// The stream a wheel stands in, dug clear of its banks.
    fn wheel_pit(u: i32, v: i32, y: i32, len: i32) -> Option<BlockId> {
        if (u - len).abs() > 1 || v.abs() > 3 {
            return None;
        }
        match y {
            -2..=0 => Some(RIVER),
            1..=3 => Some(AIR),
            _ => None,
        }
    }

    /// The old mill: a stone room under a timber loft, its wheel still in
    /// the river, one gear short of turning.
    fn mill(&self, q: IVec3) -> Option<BlockId> {
        if q.abs().max_element() > 20 {
            return None;
        }
        if let Some(b) = Self::axle(q, self.layout.mill_axle, 2) {
            return Some(b);
        }
        let (u, v) = Self::along(q, self.layout.mill_axle.0);
        let (u_abs, v_abs) = (u.abs(), v.abs());
        let k = hash2(self.seed ^ 0x111, q.x * 9 + q.y, q.z);
        // Lanterns on posts either side of the door.
        if u == -6 && v_abs == 2 && (1..=3).contains(&q.y) {
            return Some(if q.y == 3 { LANTERN } else { HARDWOOD_LOG });
        }
        // The roof: thatch, one step up for each block in, over wide eaves.
        let roof = 11 - u_abs;
        if u_abs <= 5 && v_abs <= 5 && q.y >= 6 {
            let hole = k.is_multiple_of(17) && u_abs > 1 && u_abs < 5;
            return match q.y - roof {
                0 if hole => Some(AIR),
                0 => Some(THATCH),
                1 if u == 0 => Some(HARDWOOD_SLAB),
                // Gable ends of boards, with a window.
                _ if q.y < roof && v_abs == 4 => Some(match (u, q.y) {
                    (0, 7 | 8) => GLASS,
                    (0, _) => HARDWOOD_LOG,
                    _ => PLANKS,
                }),
                _ if q.y < roof && v_abs < 4 => Some(AIR),
                _ => None,
            };
        }
        let ring = u_abs.max(v_abs);
        if ring > 4 || !(-8..=5).contains(&q.y) {
            return Self::wheel_pit(u, v, q.y, self.layout.mill_axle.1);
        }
        let corner = u_abs == 4 && v_abs == 4;
        let stone = if k.is_multiple_of(5) { MOSSY_STONE } else { OLD_BRICK };
        Some(match q.y {
            ..=0 => OLD_BRICK,
            1..=3 if ring == 4 => match (u, v, q.y) {
                (-4, 0, 1 | 2) => AIR,
                (_, -4 | 4, 2) if u_abs == 2 => GLASS,
                (-4, _, 2) if v_abs == 2 => GLASS,
                _ => stone,
            },
            1 => match (u, v) {
                // The millstone; the gear between it and the axle is gone.
                (0, 0) => BLACK_STONE,
                (-3, -3) => CRAFTING_TABLE,
                (-3, 3) => CHEST,
                (3, -3) => THATCH,
                (2, -3) => THATCH_SLAB,
                _ => AIR,
            },
            2 if (u, v) == (3, -3) => THATCH_SLAB,
            2 if (u, v) == (-3, -3) => LANTERN,
            // The loft's frame and what's left of its floor.
            4 if ring == 4 => HARDWOOD_LOG,
            4 if u_abs == 2 => HARDWOOD_LOG,
            4 if v >= 1 && !k.is_multiple_of(6) => PLANKS,
            5 if corner => HARDWOOD_LOG,
            5 if ring == 4 => PLANKS,
            _ => AIR,
        })
    }

    /// The old dam's generator room, beside a weir with a walk along its
    /// top. It has everything but the generator, and lamps that would light
    /// if it had one.
    fn dam(&self, q: IVec3) -> Option<BlockId> {
        if q.abs().max_element() > 20 {
            return None;
        }
        let (dir, len) = self.layout.dam_axle;
        if let Some(b) = Self::axle(q, self.layout.dam_axle, 1) {
            return Some(b);
        }
        let ring = q.x.abs().max(q.z.abs());
        let (u, v) = Self::along(q, dir);
        let k = crate::hash3(self.seed ^ 0xDA, q.x, q.y, q.z);
        let brick = if k.is_multiple_of(6) { MOSSY_STONE } else { OLD_BRICK };
        // The weir, with arches the river runs through.
        if (5..=7).contains(&v) && (-3..=len + 9).contains(&u) {
            let bay = (u - 4).rem_euclid(5);
            match q.y {
                -5..=1 if u >= 4 && bay != 0 => return if q.y == 1 && bay != 1 && bay != 4 { Some(AIR) } else if q.y == 1 { Some(brick) } else { None },
                -5..=2 => return Some(brick),
                3 if v != 6 => return Some(if bay == 0 { OLD_BRICK } else if k.is_multiple_of(5) { AIR } else { OLD_BRICK_SLAB }),
                3..=5 => return Some(AIR),
                _ => return None,
            }
        }
        let corner = q.x.abs() == 5 && q.z.abs() == 5 || ring == 5 && q.x.abs().min(q.z.abs()) == 4;
        if corner && (-8..=3).contains(&q.y) {
            return Some(brick);
        }
        if ring > 4 || !(-8..=7).contains(&q.y) {
            return Self::wheel_pit(u, v, q.y, len);
        }
        match q.y {
            ..=0 => Some(OLD_BRICK),
            5 => Some(SEALED_BRICKS),
            6 if ring == 4 => Some(if q.x.abs() == q.z.abs() { OLD_BRICK } else { OLD_BRICK_SLAB }),
            6 | 7 => Some(AIR),
            1..=4 if ring == 4 => Some(match (u, v, q.y) {
                (-4, 0, 1 | 2) => AIR,
                (-2 | 2, -4 | 4, 2 | 3) => GLASS,
                _ => brick,
            }),
            // The generator belongs at (0, 0); its wire leads to the lamps.
            1 if v == 0 && u == -1 => Some(WIRE),
            1 if v == 1 && u == -1 => Some(WIRE),
            1..=3 if v == 2 && u == -1 => Some(WIRE),
            4 if u == -1 && v.abs() <= 2 => Some(if v.abs() == 2 { ELECTRIC_LAMP } else { WIRE }),
            _ => Some(AIR),
        }
    }

    /// The dark lighthouse, on high ground by the lift.
    fn lighthouse(&self, q: IVec3) -> Option<BlockId> {
        if q.x.abs() > 5 || q.z.abs() > 5 || !(-8..=25).contains(&q.y) {
            return None;
        }
        let r2 = q.x * q.x + q.z * q.z;
        let rope = q.x == 0 && q.z == -1;
        let round = r2 <= 11;
        // Two red bands on the grey.
        let brick = if matches!(q.y, 7..=9 | 14..=16) { BRICKS } else { OLD_BRICK };
        match q.y {
            ..=0 => (r2 <= 27).then_some(OLD_BRICK),
            // A wide foot, stepping in as it rises.
            1..=5 if r2 > 11 && r2 <= 27 - q.y * 3 => {
                let door = q.x == 0 && q.z > 0 && q.y <= 2;
                Some(if door { AIR } else { OLD_BRICK })
            }
            1..=17 => {
                if (6..=11).contains(&r2) {
                    let door = q.z == 3 && q.x == 0 && q.y <= 2;
                    let window = q.x == 0 && q.z == 3 && matches!(q.y, 8 | 13);
                    Some(if door { AIR } else if window { GLASS } else { brick })
                } else if r2 < 6 {
                    // Rope up the middle.
                    Some(if rope { ROPE } else { AIR })
                } else if q.y == 17 && r2 <= 18 {
                    Some(OLD_BRICK)
                } else {
                    None
                }
            }
            // A gallery round the lamp room.
            18 => (r2 <= 27).then_some(if rope { ROPE } else { OLD_BRICK }),
            19 if r2 > 18 => (r2 <= 27).then_some(OLD_BRICK_SLAB),
            19..=21 if round => Some(match r2 {
                8 => HARDWOOD_LOG,
                0 if q.y == 19 => BLACK_STONE,
                9.. if q.y > 19 || (q.x, q.z) != (0, 3) => if (q.x, q.z) == (0, 3) { AIR } else { GLASS },
                _ => AIR,
            }),
            22 => (r2 <= 18).then_some(BRICKS),
            23 => (r2 <= 8).then_some(BRICKS),
            24 => (r2 <= 2).then_some(BRICKS),
            25 => (r2 == 0).then_some(OLD_BRICK),
            _ => None,
        }
    }

    // -- chunks ----------------------------------------------------------------

    pub fn column_max_y(&self, col: ColumnPos) -> i32 {
        let (x0, z0) = (col.0.x * CHUNK_SIZE, col.0.y * CHUNK_SIZE);
        let near = |c: IVec3, r: i32| {
            (x0 - r..x0 + CHUNK_SIZE + r).contains(&c.x) && (z0 - r..z0 + CHUNK_SIZE + r).contains(&c.z)
        };
        if col.1 == 0 {
            let mut top = i32::MIN;
            for z in (0..CHUNK_SIZE).step_by(2) {
                for x in (0..CHUNK_SIZE).step_by(2) {
                    top = top.max(self.seabed(x0 + x, z0 + z).0);
                }
            }
            // Room for slopes between samples, and for mangroves.
            top += 6 + TREE_MAX_EXTRA;
            if near(self.layout.tower, 8) || near(self.layout.drain, 40) {
top = top.max(DRAIN_DECK + 8);
            }
            if self.near_causeway(x0, z0) {
                top = top.max(18);
            }
            return top;
        }
        let mut top = i32::MIN;
        let step = 4;
        for z in (0..=CHUNK_SIZE).step_by(step) {
            for x in (0..=CHUNK_SIZE).step_by(step) {
                let (wx, wz) = (x0 + x, z0 + z);
                let r2 = (wx as f64).hypot(wz as f64);
                if r2 < ISLAND_RADIUS + 20.0 {
                    top = top.max(self.land_height(wx, wz));
                }
            }
        }
        if top == i32::MIN {
            return top;
        }
        top += 8 + TREE_MAX_EXTRA + 4;
        if near(self.layout.lighthouse, 8) || near(self.layout.tower, 8) || near(self.layout.mill, 8) {
            top += 20;
        }
        top
    }

    pub fn generate(&self, pos: ChunkPos, caves: &Generator) -> BlockStorage {
        let o = pos.origin();
        if o.y >= UPPER_LAYER_Y {
            self.generate_meadow(pos, caves)
        } else {
            self.generate_sea(pos)
        }
    }

    fn generate_meadow(&self, pos: ChunkPos, caves: &Generator) -> BlockStorage {
        let o = pos.origin();
        let y1 = o.y + CHUNK_SIZE - 1;
        let reach = ISLAND_RADIUS + 48.0;
        let center = (o.x as f64 + 16.0).hypot(o.z as f64 + 16.0);
        if center > reach || o.y > MEADOW_Y + 140 {
            return BlockStorage::Uniform(AIR);
        }
        let near_lift = (o.x - self.layout.tower.x + 16).abs() < 24 && (o.z - self.layout.tower.z + 16).abs() < 24;
        let mut blocks = vec![AIR; CHUNK_VOLUME];
        let has_island = y1 >= MEADOW_Y - 170;
        let lattice = has_island.then(|| caves.cave_lattice(o));
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (o.x + lx, o.z + lz);
                if let Some(top) = self.in_falls(x, z) {
                    for ly in 0..CHUNK_SIZE {
                        if o.y + ly <= top {
                            blocks[local_index(lx, ly, lz)] = WATERFALL;
                        }
                    }
                    continue;
                }
                if !has_island {
                    continue;
                }
                let Some(g) = self.ground(x, z) else { continue };
                let wet = g.water.is_some();
                let bank = g.water.is_none() && self.beside_water(x, z, g.top);
                let sandy = bank && self.sandbank(x, z);
                // The drop into a river is no cliff.
                let slope = if bank { 0 } else { (self.land_height(x + 1, z) - g.top).abs().max((self.land_height(x, z + 1) - g.top).abs()) };
                for ly in 0..CHUNK_SIZE {
                    let y = o.y + ly;
                    let i = local_index(lx, ly, lz);
                    if y > g.top {
                        if let Some((level, running)) = g.water
                            && y <= level
                        {
                            blocks[i] = if running { RIVER } else { WATER };
                        } else if let Some((level, true)) = g.water
                            && y == level + 1
                            && self.layout.path.contains(&(x, z))
                        {
                            // The bridge.
                            blocks[i] = HARDWOOD_SLAB;
                        } else if let Some((level, true)) = g.water
                            && y == level + 1
                            && let Some(d) = self.rapids(x, z, level)
                        {
                            blocks[i] = d;
                        }
                        continue;
                    }
                    if y < g.bottom {
                        continue;
                    }
                    let depth = g.top - y;
                    // Caves open in hillsides, not underfoot in the grass.
                    let guard = if wet || bank { 10 } else if slope < 3 { 6 } else { 0 };
                    if depth >= guard
                        && y > g.bottom + 6
                        && let Some(l) = &lattice
                    {
                        let (a, b, c) = l.sample(lx, ly, lz);
                        if Generator::carve_rule(a, b, c, y, g.top) {
                            continue;
                        }
                    }
                    blocks[i] = self.meadow_block(x, y, z, g, depth, wet, sandy, slope);
                }
            }
        }
        if has_island {
            for t in self.trees(o, true) {
                place_tree(&mut blocks, o, &t);
            }
        }
        if has_island || near_lift {
            self.boulders(&mut blocks, o);
            self.stamp(&mut blocks, o);
        }
        if has_island {
            self.meadow_plants(&mut blocks, o);
            for &(x, z) in &self.layout.lamps {
                let Some(g) = self.ground(x, z).filter(|g| g.water.is_none()) else { continue };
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

    /// Whether a bank here is sand, or grass right down to the water.
    fn sandbank(&self, x: i32, z: i32) -> bool {
        self.detail.noise2(x as f64 / 21.0 + 70.0, z as f64 / 21.0) > 0.34
    }

    /// Water spilling over the lower stretch where a river drops a block.
    fn rapids(&self, x: i32, z: i32, level: i32) -> Option<BlockId> {
        let r = (x as f64 + 0.5).hypot(z as f64 + 0.5);
        // Rivers drop at the same distances all round; see `river_level`.
        let past = (r - 24.0).rem_euclid(64.0);
        (level < MEADOW_Y && past < 7.0).then(|| BlockId::flowing(7 - past as u8))
    }

    /// Weathered rocks lying in the grass.
    fn boulders(&self, blocks: &mut [BlockId], o: IVec3) {
        const CELL: i32 = 26;
        for cz in (o.z - 4).div_euclid(CELL)..=(o.z + CHUNK_SIZE + 4).div_euclid(CELL) {
            for cx in (o.x - 4).div_euclid(CELL)..=(o.x + CHUNK_SIZE + 4).div_euclid(CELL) {
                let k = hash2(self.seed ^ 0xB01D, cx, cz);
                if !k.is_multiple_of(5) {
                    continue;
                }
                let (x, z) = (cx * CELL + (k >> 8) as i32 % CELL, cz * CELL + (k >> 16) as i32 % CELL);
                if self.near_ruin(x, z) || self.layout.path.contains(&(x, z)) {
                    continue;
                }
                let Some(g) = self.ground(x, z) else { continue };
                if g.water.is_some() {
                    continue;
                }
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
                            let bump = unit(crate::hash3(self.seed ^ 0xB0, p.x, p.y, p.z)) * 0.5;
                            if v.length() + bump < size + 0.2 {
                                let mossy = crate::hash3(self.seed ^ 0xB2, p.x, p.y, p.z).is_multiple_of(3);
                                blocks[local_index(l.x, l.y, l.z)] = if mossy { STONE } else { MOSSY_STONE };
                            }
                        }
                    }
                }
            }
        }
    }

    /// Long grass, flowers in drifts, ferns under trees, reeds and lily pads.
    fn meadow_plants(&self, blocks: &mut [BlockId], o: IVec3) {
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (o.x + lx, o.z + lz);
                let Some(g) = self.ground(x, z) else { continue };
                let y = g.water.map_or(g.top, |w| w.0) + 1 - o.y;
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
                if below == WATER {
                    if at(11.0, 300.0) > 0.25 && roll < 0.3 && g.top >= o.y + y - 6 {
                        blocks[i] = LILY_PAD;
                    }
                    continue;
                }
                let bank = self.beside_water(x, z, g.top);
                if bank && matches!(below, GRASS | SAND) && at(13.0, 200.0) > 0.15 && roll < 0.36 {
                    for up in 0..1 + (k >> 9) as i32 % 3 {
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
                let shade = self.wooded(x, z);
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
    fn wooded(&self, x: i32, z: i32) -> f64 {
        smoothstep(0.08, 0.5, self.forest.fbm2(x as f64 / 120.0, z as f64 / 120.0, 3))
    }

    fn beside_water(&self, x: i32, z: i32, top: i32) -> bool {
        let (i, d, r) = self.nearest_river(x as f64 + 0.5, z as f64 + 0.5);
        let river = d < Self::river_half_width(i, r) + 1.6 && top <= self.river_level(r) + 1;
        river
            || self.layout.lakes.iter().enumerate().any(|(i, (c, radius))| {
                (DVec2::new(x as f64, z as f64) - *c).length() < radius + 3.5 && top <= self.lake_level(i) + 1
            })
    }

    #[allow(clippy::too_many_arguments)]
    fn meadow_block(&self, x: i32, y: i32, z: i32, g: Ground, depth: i32, wet: bool, sandy: bool, slope: i32) -> BlockId {
        // Veins of floating rock hold the island up, thickest below.
        if depth > 12 {
            let v = self.veins.noise3(x as f64 / 34.0, y as f64 / 26.0, z as f64 / 34.0).abs();
            let deep = (y - g.bottom) as f64 / (g.top - g.bottom).max(1) as f64;
            if v < 0.045 + 0.05 * (1.0 - deep) {
                return FLOATSTONE;
            }
        }
        let h = crate::hash3(self.seed ^ 0x11, x, y, z);
        match depth {
            _ if y == g.bottom && h.is_multiple_of(3) => GRAVEL,
            0 if wet => match self.detail.noise2(x as f64 / 9.0, z as f64 / 9.0 + 30.0) {
                n if n > 0.3 => GRAVEL,
                n if n < -0.45 => CLAY,
                _ => SAND,
            },
            0 if self.layout.path.contains(&(x, z)) => match h % 7 {
                0 => COBBLESTONE,
                _ => GRAVEL,
            },
            0 | 1 if sandy => SAND,
            0 if slope >= 4 => STONE,
            0 if slope == 3 && h.is_multiple_of(3) => MOSSY_STONE,
            0 => GRASS,
            1..=3 if slope >= 4 => STONE,
            1..=3 if wet => CLAY,
            1..=3 => DIRT,
            // Iron is rare and deep.
            _ => {
                let c = IVec3::new(x, y, z).div_euclid(IVec3::splat(5));
                let v = crate::hash3(self.seed ^ 0x1207, c.x, c.y, c.z);
                if depth > 16 && v.is_multiple_of(46) && h.is_multiple_of(4) {
                    IRON_ORE
                } else if v.is_multiple_of(17) && h.is_multiple_of(3) {
                    COAL_ORE
                } else {
                    STONE
                }
            }
        }
    }

    fn generate_sea(&self, pos: ChunkPos) -> BlockStorage {
        let o = pos.origin();
        let y1 = o.y + CHUNK_SIZE - 1;
        // Above everything but the falls and the cable.
        let mut blocks = vec![AIR; CHUNK_VOLUME];
        let mut any = false;
        let near = |c: IVec3, r: i32| (o.x + 16 - c.x).abs() < r + 16 && (o.z + 16 - c.z).abs() < r + 16;
        let near_tower = near(self.layout.tower, 60) && o.y < 0;
        let near_line = o.y < 32 && self.near_causeway(o.x, o.z);
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (o.x + lx, o.z + lz);
                if y1 >= -6 && self.in_falls(x, z).is_some() {
                    for ly in (-6 - o.y).max(0)..CHUNK_SIZE {
                        blocks[local_index(lx, ly, lz)] = WATERFALL;
                        any = true;
                    }
                }
                if o.y > 40 {
                    continue;
                }
                let (h, rock) = self.seabed(x, z);
                any |= o.y <= h;
                // Steep faces stay bare.
                let turf = !rock || h >= 6 && (h - self.seabed(x + 1, z).0).abs().max((h - self.seabed(x, z + 1).0).abs()) <= 2;
                for ly in 0..CHUNK_SIZE.min(h - o.y + 1).max(0) {
                    let y = o.y + ly;
                    if rock && y < h - 2 && (-4..=9).contains(&y) && self.worn(IVec3::new(x, y, z)) {
                        continue;
                    }
                    blocks[local_index(lx, ly, lz)] = self.sea_block(x, y, z, h, rock, turf);
                }
                let town = near_tower.then(|| self.town(x, z)).flatten();
                if town.is_none() && !near_line {
                    continue;
                }
                for ly in 0..CHUNK_SIZE {
                    let p = IVec3::new(x, o.y + ly, z);
                    let b = town.and_then(|t| self.town_block(p, t)).or_else(|| if near_line && p.y > h - 3 { self.causeway(p) } else { None });
                    if let Some(b) = b {
                        blocks[local_index(lx, ly, lz)] = b;
                        any = true;
                    }
                }
            }
        }
        if o.y <= 24 && y1 >= -40 {
            for t in self.trees(o, false) {
                place_tree(&mut blocks, o, &t);
                any = true;
            }
            self.plants(&mut blocks, o);
        }
        if near(self.layout.tower, 8) || near(self.layout.drain, 40) {
            self.stamp(&mut blocks, o);
            any = true;
        }
        if any { BlockStorage::from_dense(&blocks) } else { BlockStorage::Uniform(AIR) }
    }

    #[allow(clippy::too_many_arguments)]
    fn sea_block(&self, x: i32, y: i32, z: i32, top: i32, rock: bool, turf: bool) -> BlockId {
        let depth = top - y;
        let h = crate::hash3(self.seed ^ 0x5EA, x, y, z);
        let c = IVec3::new(x, y, z).div_euclid(IVec3::splat(4));
        let vein = crate::hash3(self.seed ^ 0xC0, c.x, c.y, c.z);
        if rock {
            // Copper shows on the stacks where low water uncovers them.
            if (-9..=1).contains(&y) && vein.is_multiple_of(5) && !h.is_multiple_of(3) {
                return COPPER_ORE;
            }
            // Turf where the spray doesn't reach.
            return match depth {
                0 if top >= 6 && turf => GRASS,
                0 if top >= 2 && h.is_multiple_of(3) => MOSSY_STONE,
                _ => BLACK_STONE,
            };
        }
        if depth <= 1 && y < -14 && vein.is_multiple_of(23) && !h.is_multiple_of(3) {
            return LODESTONE;
        }
        match depth {
            0 if y >= 4 => GRASS,
            1 | 2 if top >= 4 => DIRT,
            // Pale sand in the shallows; mud where the mangroves stand.
            0..=2 if y > -9 && self.sandy(x, z) => if vein.is_multiple_of(14) { SHELL_ROCK } else { SAND },
            0..=2 if y > -5 => if vein.is_multiple_of(6) { CLAY } else { MUD },
            0..=2 => match vein % 9 {
                0 | 1 => SHELL_ROCK,
                2 => GRAVEL,
                3 => MUD,
                _ => SAND,
            },
            3..=6 => CLAY,
            _ => BLACK_STONE,
        }
    }

    fn sandy(&self, x: i32, z: i32) -> bool {
        let b = self.beach();
        let near = ((x - b.x) as f64).hypot((z - b.z) as f64) < 36.0;
        near || self.flats.noise2(x as f64 / 80.0 + 50.0, z as f64 / 80.0) > -0.1
    }

    /// Reeds along the waterline, kelp in the shallows, driftwood here and
    /// there where the last storm left it.
    fn plants(&self, blocks: &mut [BlockId], o: IVec3) {
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let (x, z) = (o.x + lx, o.z + lz);
                let (h, rock) = self.seabed(x, z);
                if self.drain_distance(x, z) < DRAIN_RADIUS + 20.0 {
                    continue;
                }
                let k = hash2(self.seed ^ 0x9EED, x, z);
                let roll = unit(splitmix64(k));
                let at = |scale: f64, off: f64| self.forest.noise2(x as f64 / scale + off, z as f64 / scale);
                let reef = smoothstep(0.0, 0.5, at(22.0, 40.0));
                let weeds = smoothstep(-0.1, 0.5, at(30.0, 80.0));
                let y = h + 1 - o.y;
                let soil = (1..CHUNK_SIZE).contains(&y).then(|| blocks[local_index(lx, y - 1, lz)]);
                let sand = self.sandy(x, z);
                let (b, n) = if rock {
                    match soil {
                        Some(GRASS) if roll < 0.3 => (TALL_GRASS, 1),
                        _ => continue,
                    }
                } else if soil == Some(GRASS) && roll < 0.4 {
                    (if k.is_multiple_of(9) { DAISY } else { TALL_GRASS }, 1)
                } else if (-3..=1).contains(&h) && !sand && k.is_multiple_of(5) {
                    (REEDS, 1 + (k >> 9) as i32 % 3)
                } else if (-13..=-4).contains(&h) && roll < 0.22 * reef {
                    (if at(9.0, 10.0) > 0.0 { ROSE_CORAL } else { GOLD_CORAL }, 1)
                } else if (-20..=-3).contains(&h) && roll < 0.1 + 0.4 * weeds {
                    // Tall kelp in the deeper beds, sea grass over the rest.
                    if h < -7 && (k >> 20).is_multiple_of(4) { (KELP, 2 + (k >> 9) as i32 % (-h - 5).max(1)) } else { (SEA_GRASS, 1) }
                } else if (-3..=2).contains(&h) && k.is_multiple_of(97) {
                    (DRIFTWOOD, 1)
                } else {
                    continue;
                };
                for y in h + 1..=h + n {
                    let ly = y - o.y;
                    if (0..CHUNK_SIZE).contains(&ly) {
                        let i = local_index(lx, ly, lz);
                        if blocks[i] == AIR {
                            blocks[i] = b;
                        }
                    }
                }
            }
        }
    }

    fn trees(&self, o: IVec3, meadow: bool) -> Vec<Tree> {
        let mut out = Vec::new();
        let reach = 6;
        let cell = |v: i32| v.div_euclid(TREE_CELL);
        for cz in cell(o.z - reach)..=cell(o.z + CHUNK_SIZE - 1 + reach) {
            for cx in cell(o.x - reach)..=cell(o.x + CHUNK_SIZE - 1 + reach) {
                let k = hash2(self.seed ^ 0x7E11, cx, cz);
                let x = cx * TREE_CELL + 1 + (k % 5) as i32;
                let z = cz * TREE_CELL + 1 + ((k >> 8) % 5) as i32;
                let roll = unit(splitmix64(k));
                let shape = splitmix64(k ^ 0xF00D);
                if !meadow {
                    let (h, rock) = self.seabed(x, z);
                    if !rock && (-3..=1).contains(&h) && roll < 0.35 && self.drain_distance(x, z) > 70.0 {
                        let height = 6 + (k >> 16) as i32 % 3 - h;
                        out.push(Tree { x, z, root: h, height, kind: TreeKind::Mangrove, shape });
                    }
                    continue;
                }
                let wood = self.wooded(x, z);
                let c = self.layout.orchard;
                let orchard = ((x - c.x) as f64).hypot((z - c.z) as f64) < ORCHARD_RADIUS;
                // Planted in rows, with a few gone.
                let (x, z) = if orchard { (cx * TREE_CELL + 3, cz * TREE_CELL + 3) } else { (x, z) };
                let density = if orchard { 0.85 } else { 0.022 + 0.62 * wood };
                let on_path = (-1..=1).any(|d| self.layout.path.contains(&(x + d, z)) || self.layout.path.contains(&(x, z + d)));
                if roll >= density || on_path || self.near_ruin(x, z) {
                    continue;
                }
                let Some(g) = self.ground(x, z) else { continue };
                if g.water.is_some() || self.beside_water(x, z, g.top) || (self.land_height(x + 1, z) - g.top).abs() >= 4 {
                    continue;
                }
                // Each wood has a character of its own.
                let grove = self.forest.noise2(x as f64 / 150.0 + 500.0, z as f64 / 150.0);
                let pick = (k >> 20) % 10;
                let kind = match () {
                    _ if orchard => TreeKind::Fruit,
                    _ if wood < 0.12 => [TreeKind::GreatOak, TreeKind::GreatOak, TreeKind::Blossom, TreeKind::Oak][pick as usize % 4],
                    _ if grove > 0.28 => if pick < 8 { TreeKind::Pale } else { TreeKind::Oak },
                    _ if grove < -0.32 => if pick < 8 { TreeKind::Blossom } else { TreeKind::Pale },
                    _ => match pick {
                        0 => TreeKind::GreatOak,
                        1 => TreeKind::Fruit,
                        2..=4 => TreeKind::Hardwood,
                        _ => TreeKind::Oak,
                    },
                };
                let height = (k >> 16) as i32 % 3 + match kind {
                    TreeKind::GreatOak => 7,
                    TreeKind::Pale => 8,
                    TreeKind::Hardwood => 8,
                    TreeKind::Fruit => 3,
                    TreeKind::Blossom => 4,
                    _ => 5,
                };
                out.push(Tree { x, z, root: g.top, height, kind, shape });
            }
        }
        out
    }

    fn near_ruin(&self, x: i32, z: i32) -> bool {
        let l = &self.layout;
        [l.mill, l.dam, l.lighthouse, l.tower].iter().any(|c| (c.x - x).abs() < 11 && (c.z - z).abs() < 11)
    }

    fn stamp(&self, blocks: &mut [BlockId], o: IVec3) {
        // Testing every block is slow, so only chunks a ruin touches do it.
        let l = &self.layout;
        let near = |c: IVec3, r: i32| (o.x + 16 - c.x).abs() <= r + 16 && (o.z + 16 - c.z).abs() <= r + 16;
        let high = o.y >= UPPER_LAYER_Y;
        if !(near(l.tower, 7) || !high && near(l.drain, 40) || high && (near(l.mill, 20) || near(l.dam, 20) || near(l.lighthouse, 6))) {
            return;
        }
        for (i, b) in blocks.iter_mut().enumerate() {
            let p = o + IVec3::from(oc_core::local_xyz(i));
            if let Some(r) = self.ruin(p) {
                *b = r;
            }
        }
    }

    /// Beside the main river, on open ground, facing nothing in particular.
    pub fn find_spawn(&self, solid_top: impl Fn(i32, i32) -> (i32, BlockId)) -> DVec3 {
        for i in 0..200 {
            let c = self.river_point(0, 34.0 + i as f64);
            let dir = c.normalize();
            for off in [7.0, -7.0, 10.0, -10.0] {
                let p = c + DVec2::new(-dir.y, dir.x) * off;
                let (x, z) = (p.x.floor() as i32, p.y.floor() as i32);
                if self.near_ruin(x, z) {
                    continue;
                }
                let (top, block) = solid_top(x, z);
                if matches!(block, GRASS | SAND | DIRT) && top == self.land_height(x, z) {
                    return DVec3::new(x as f64 + 0.5, top as f64 + 1.0, z as f64 + 0.5);
                }
            }
        }
        DVec3::new(0.5, MEADOW_Y as f64 + 40.0, 0.5)
    }

    /// Rivers and falls at a block, without making its chunk.
    pub fn moving_water(&self, p: IVec3) -> Option<BlockId> {
        if let Some(top) = self.in_falls(p.x, p.z)
            && (-6..=top).contains(&p.y)
        {
            return Some(WATERFALL);
        }
        if p.y < UPPER_LAYER_Y {
            return None;
        }
        let g = self.ground(p.x, p.z)?;
        matches!(g.water, Some((level, true)) if p.y > g.top && p.y <= level).then_some(RIVER)
    }

    /// Every machine part the builders left, wherever the players are.
    pub fn relics(&self) -> Vec<(IVec3, BlockId)> {
        let l = &self.layout;
        let up = |c: IVec3, y: i32| IVec3::new(c.x, y, c.z);
        let areas = [
            (up(l.tower, -10), up(l.tower, TOWER_ROOF + 3), 6),
            (up(l.tower, l.shaft_top), up(l.tower, l.shaft_top + 2), 6),
            (up(l.drain, DRAIN_DECK), up(l.drain, DRAIN_DECK + 2), 40),
            (l.mill, l.mill + IVec3::Y * 5, 20),
            (l.dam, l.dam + IVec3::Y * 5, 20),
        ];
        let mut out = Vec::new();
        for (lo, hi, r) in areas {
            for y in lo.y..=hi.y {
                for z in lo.z - r..=lo.z + r {
                    for x in lo.x - r..=lo.x + r {
                        let p = IVec3::new(x, y, z);
                        if let Some(b) = self.ruin(p)
                            && b.is_machine()
                        {
                            out.push((p, b));
                        }
                    }
                }
            }
        }
        out
    }

    /// A cell of the tower's pump room.
    pub fn pump_room(&self) -> IVec3 {
        self.layout.tower + IVec3::new(-2, -8, 0)
    }

    /// Cells of the drain's doors.
    pub fn drain_gates(&self) -> Vec<IVec3> {
        let r = DRAIN_RADIUS as i32 + 1;
        let mut out = Vec::new();
        for z in -r..=r {
            for x in -r..=r {
                for y in -40..=-38 {
                    let p = IVec3::new(self.layout.drain.x + x, y, self.layout.drain.z + z);
                    if self.ruin(p) == Some(DRAIN_GATE) {
                        out.push(p);
                    }
                }
            }
        }
        out
    }

    /// A coarse outline of the island for drawing it from far away: top and
    /// bottom of the ground at a point.
    pub fn outline(&self, x: i32, z: i32) -> Option<(i32, i32)> {
        self.ground(x, z).map(|g| (g.water.map_or(g.top, |w| w.0), g.bottom))
    }

    /// Middle of each fall, its width, and the height it starts from.
    pub fn falls(&self) -> impl Iterator<Item = (DVec3, f64)> + '_ {
        (0..RIVERS).map(|i| {
            let lip = self.river_lip(i);
            let c = self.river_point(i, lip + 1.2);
            (DVec3::new(c.x, self.river_level(lip) as f64 + 1.0, c.y), Self::river_half_width(i, lip) - 0.3)
        })
    }
}

/// Position along the ring of cells four out from the tower's middle,
/// clockwise, `0..32`.
fn stair_index(x: i32, z: i32) -> Option<i32> {
    match (x, z) {
        (x, 4) if x < 4 => Some(x + 4),
        (4, z) if z > -4 => Some(8 + 4 - z),
        (x, -4) if x > -4 => Some(16 + 4 - x),
        (-4, z) if z < 4 => Some(24 + z + 4),
        _ => None,
    }
}

/// The machine part, not the hole.
const SHAFT_BLOCK: BlockId = oc_core::blocks::SHAFT;

fn place_tree(blocks: &mut [BlockId], origin: IVec3, t: &Tree) {
    // Wood, leaves, the crown's half width and half height, and how far its
    // middle is above the top of the trunk.
    let (log, leaf, wide, tall, up) = match t.kind {
        TreeKind::Oak => (LOG, LEAVES, 2.8, 2.3, 0.0),
        TreeKind::GreatOak => (LOG, LEAVES, 4.7, 3.1, 0.6),
        TreeKind::Pale => (PALE_LOG, LEAVES, 2.2, 3.9, -1.6),
        TreeKind::Blossom => (HARDWOOD_LOG, BLOSSOM_LEAVES, 3.7, 1.9, 0.5),
        TreeKind::Hardwood => (HARDWOOD_LOG, LEAVES, 3.3, 3.6, -0.6),
        TreeKind::Fruit => (LOG, FRUIT_LEAVES, 2.6, 1.9, 0.6),
        TreeKind::Mangrove => (MANGROVE_LOG, LEAVES, 3.6, 1.7, 0.3),
    };
    let mut put = |p: IVec3, b: BlockId, trunk: bool| {
        let l = p - origin;
        if l.cmplt(IVec3::ZERO).any() || l.cmpge(IVec3::splat(CHUNK_SIZE)).any() {
            return;
        }
        let cur = &mut blocks[local_index(l.x, l.y, l.z)];
        if *cur == AIR || (trunk && cur.is_leaves()) {
            *cur = b;
        }
    };
    let base = IVec3::new(t.x, t.root, t.z);
    let middle = t.height as f64 + up;
    let r = wide as i32 + 1;
    for dy in (middle - tall) as i32..=(middle + tall).ceil() as i32 {
        for dz in -r..=r {
            for dx in -r..=r {
                let k = splitmix64(t.shape ^ (dx + 8) as u64 ^ (((dz + 8) as u64) << 8) ^ ((dy as u64) << 16));
                let flat = (dx * dx + dz * dz) as f64 / (wide * wide);
                let rise = dy as f64 - middle;
                // Crowns are flatter underneath.
                let high = (rise / if rise < 0.0 { tall * 0.75 } else { tall }).powi(2);
                if flat + high > 1.05 - unit(k) * 0.32 {
                    continue;
                }
                // Not every leaf of a fruit tree bears.
                let b = if leaf == FRUIT_LEAVES && !k.is_multiple_of(4) { LEAVES } else { leaf };
                put(base + IVec3::new(dx, dy, dz), b, false);
            }
        }
    }
    for y in 1..=t.height {
        let resin = t.kind == TreeKind::Mangrove && y > t.height - 5 && splitmix64(t.shape ^ y as u64).is_multiple_of(3);
        put(base + IVec3::Y * y, if resin { RESIN_KNOT } else { log }, true);
    }
    let sides = [IVec3::X, IVec3::Z, IVec3::NEG_X, IVec3::NEG_Z];
    match t.kind {
        // Boughs, and roots showing at the foot.
        TreeKind::GreatOak => {
            for (i, d) in sides.into_iter().enumerate() {
                let k = splitmix64(t.shape ^ 0xB0 ^ i as u64);
                if k.is_multiple_of(4) {
                    continue;
                }
                let y = t.height - 2 + (k >> 8) as i32 % 2;
                for out in 1..=3 {
                    put(base + d * out + IVec3::Y * (y + (out - 1) / 2), log, true);
                }
                if !(k >> 12).is_multiple_of(3) {
                    put(base + d + IVec3::Y, log, true);
                }
            }
        }
        // Arching roots, down into the water.
        TreeKind::Mangrove => {
            for (i, d) in sides.into_iter().enumerate() {
                let high = 3 + (splitmix64(t.shape ^ i as u64) % 2) as i32;
                put(base + d + IVec3::Y * high, log, true);
                for y in 1..high {
                    put(base + d * 2 + IVec3::Y * y, log, true);
                }
            }
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::WorldKind;

    fn world(seed: u64) -> Generator {
        Generator::with_kind(seed, WorldKind::TwoPlaces)
    }

    /// Blocks of a generated world, each chunk made only once.
    struct Look<'a>(&'a Generator, std::cell::RefCell<rustc_hash::FxHashMap<ChunkPos, BlockStorage>>);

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
    fn you_wake_on_grass_beside_the_river() {
        for seed in [1, 7, 42, 2024, 99] {
            let g = world(seed);
            let w = look(&g);
            let s = g.find_spawn();
            let feet = s.floor().as_ivec3();
            assert!((MEADOW_Y - 5..MEADOW_Y + 25).contains(&feet.y), "seed {seed}: spawn at {feet}");
            assert!(w.at(feet - IVec3::Y).def().solid);
            for dy in 0..2 {
                assert!(!w.at(feet + IVec3::Y * dy).def().solid, "seed {seed}: buried at {feet}");
            }
            let mut water = false;
            for dz in -14..=14 {
                for dx in -14..=14 {
                    water |= (-4..=1).any(|dy| w.at(feet + IVec3::new(dx, dy, dz)) == RIVER);
                }
                if water {
                    break;
                }
            }
            assert!(water, "seed {seed}: no river near {feet}");
        }
    }

    #[test]
    fn the_island_is_whole_in_the_middle_and_broken_at_the_edge() {
        let p = Places::new(7);
        let share = |r0: f64, r1: f64| {
            let (mut land, mut all) = (0, 0);
            for i in 0..4000 {
                let a = i as f64 * 0.618 * TAU;
                let q = polar(a, r0 + (r1 - r0) * unit(splitmix64(i)));
                all += 1;
                land += p.ground(q.x as i32, q.y as i32).is_some() as i32;
            }
            land as f64 / all as f64
        };
        assert!(share(0.0, 215.0) > 0.995);
        let (inner, outer) = (share(255.0, 280.0), share(310.0, 340.0));
        assert!(inner > 0.55 && outer < 0.45 && inner > outer + 0.2, "inner {inner}, outer {outer}");
        assert!(share(375.0, 420.0) == 0.0);
    }

    #[test]
    fn sea_under_the_island_is_deep_and_the_tower_is_reachable() {
        for seed in [7, 42, 1234] {
            let p = Places::new(seed);
            let t = p.layout.tower;
            for i in 0..3000u64 {
                let q = polar(i as f64 * 0.618 * TAU, unit(splitmix64(i)) * 345.0);
                let far = (q - DVec2::new(t.x as f64, t.z as f64)).length();
                if far > 110.0 {
                    let h = p.seabed(q.x as i32, q.y as i32).0;
                    assert!(h <= -9, "seed {seed}: seabed at {h} under the island");
                }
            }
            let falls = (p.layout.falls - t).as_dvec3().length();
            assert!((60.0..240.0).contains(&falls), "falls are {falls} from the tower");
            let drain = (p.layout.drain - t).as_dvec3().length();
            assert!((330.0..480.0).contains(&drain), "drain is {drain} from the tower");
        }
    }

    #[test]
    fn the_falls_and_the_cable_join_the_two_places() {
        let g = world(7);
        let w = look(&g);
        let p = g.places().unwrap();
        let f = p.layout.falls;
        let t = p.layout.tower;
        for y in [2, 100, 511, 512, 700, 900] {
            assert_eq!(w.at(IVec3::new(f.x, y, f.z)), WATERFALL, "falls broken at {y}");
            if y > TOWER_ROOF {
                assert_eq!(w.at(IVec3::new(t.x, y, t.z)), RELIC_CABLE, "cable broken at {y}");
            }
        }
        // The shaft is clear all the way.
        for y in 860..p.layout.shaft_top {
            assert!(!w.at(IVec3::new(t.x + 1, y, t.z + 1)).def().solid, "shaft blocked at {y}");
        }
    }

    #[test]
    fn ruins_are_one_part_short_of_working() {
        for seed in [7, 42, 99] {
            let g = world(seed);
            let p = g.places().unwrap();
            let relics = p.relics();
            let count = |b: BlockId| relics.iter().filter(|(_, r)| *r == b).count();
            assert_eq!((count(WINCH), count(LIFT_CONTROL), count(DRAIN_CONTROL)), (1, 2, 1), "seed {seed}");
            assert_eq!((count(BLADES), count(CRANK), count(PIPE)), (1, 1, 4), "seed {seed}");
            assert_eq!((count(WATER_WHEEL), count(ELECTRIC_LAMP)), (2, 2), "seed {seed}");
            assert_eq!((count(MOTOR_GENERATOR), count(GEAR)), (0, 0), "seed {seed}");
            // Both wheels touch their river.
            let w = look(&g);
            for (c, _) in relics.iter().filter(|(_, b)| *b == WATER_WHEEL) {
                assert!(oc_core::FACE_DIRS.iter().any(|d| w.at(*c + *d) == RIVER), "seed {seed}: dry wheel at {c}");
            }
            for (c, b) in &relics {
                assert_eq!(w.at(*c), *b, "seed {seed}: relic list is wrong at {c}");
            }
        }
    }

    #[test]
    fn everything_the_water_world_needs_is_there() {
        let g = world(7);
        let t = g.places().unwrap().layout.tower;
        let mut found = std::collections::BTreeSet::new();
        for cz in -14..=14 {
            for cx in -14..=14 {
                let c = ChunkPos::from_block(t).offset(IVec3::new(cx, 0, cz));
                for y in [-1, 0] {
                    let b = g.generate(ChunkPos::new(c.0.x, y, c.0.z));
                    found.extend(b.palette().iter().map(|b| b.def().name));
                }
            }
        }
        for need in ["copper_ore", "lodestone", "resin_knot", "mangrove_log", "driftwood", "reeds", "kelp", "clay", "mud", "shell_rock", "black_stone", "sand"] {
            assert!(found.contains(need), "no {need} near the tower: {found:?}");
        }
    }

    #[test]
    fn heights_never_exceed_the_column_limit() {
        let g = world(7);
        for (x, z) in [(0, 0), (3, -2), (-5, 4), (7, 1), (12, 9), (-20, 3)] {
            for layer in 0..2 {
                let col = ColumnPos(glam::IVec2::new(x, z), layer);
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
    fn the_meadow_is_mostly_walkable() {
        for seed in [1, 7, 99] {
            let p = Places::new(seed);
            let (mut gentle, mut all, mut highest) = (0, 0, i32::MIN);
            for z in (-240..240).step_by(3) {
                for x in (-240..240).step_by(3) {
                    if x * x + z * z > 240 * 240 {
                        continue;
                    }
                    let h = p.land_height(x, z);
                    let step = (p.land_height(x + 1, z) - h).abs().max((p.land_height(x, z + 1) - h).abs());
                    gentle += (step <= 1) as i32;
                    all += 1;
                    highest = highest.max(h - MEADOW_Y);
                }
            }
            let share = gentle as f64 / all as f64;
            println!("seed {seed}: {:.0}% walkable, highest hill {highest}", share * 100.0);
            assert!(share > 0.85, "seed {seed}: only {share:.2} of the meadow is walkable");
            assert!(highest > 14, "seed {seed}: no hills");
        }
    }

    #[test]
    fn the_old_path_can_be_walked_from_where_you_wake_to_the_lift() {
        for seed in [1, 7, 42, 99] {
            let g = world(seed);
            let p = g.places().unwrap();
            let w = look(&g);
            // Everywhere feet could stand on the path at a column.
            let floors = |(x, z): (i32, i32)| {
                let h = p.land_height(x, z);
                let solid = |y: i32| w.at(IVec3::new(x, y, z)).def().solid;
                (h - 6..=h + 9).filter(|y| solid(*y) && !solid(y + 1) && !solid(y + 2)).collect::<Vec<_>>()
            };
            let path = &p.layout.path;
            let (wake, lift) = (g.find_spawn().as_ivec3(), p.layout.tower);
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
            let there = seen.iter().any(|((x, z), _)| (x - lift.x).abs().max((z - lift.z).abs()) <= 6);
            assert!(there, "seed {seed}: the path is broken after {} of {} columns", seen.len(), path.len());
        }
    }

    #[test]
    #[ignore = "timing; run with --release -- --ignored --nocapture"]
    fn generation_speed() {
        let g = world(7);
        for (name, y) in [("meadow", 31), ("island core", 29), ("sea", -1), ("open air", 10)] {
            let t = std::time::Instant::now();
            for cz in -5..5 {
                for cx in -5..5 {
                    std::hint::black_box(g.generate(ChunkPos::new(cx, y, cz)));
                }
            }
            println!("{name}: {:.3} ms per chunk", t.elapsed().as_secs_f64() * 10.0);
        }
        let c = Generator::new(7);
        let t = std::time::Instant::now();
        for cz in -5..5 {
            for cx in -5..5 {
                std::hint::black_box(c.generate(ChunkPos::new(cx, 0, cz)));
            }
        }
        println!("classic: {:.3} ms per chunk", t.elapsed().as_secs_f64() * 10.0);
    }
}
