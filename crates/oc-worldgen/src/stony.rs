//! The stony world, a thousand blocks below the islands, where the minerals
//! are. It's laid out in areas about as big as the islands' cells, one under
//! each great island, and every area has a shape, a ground and an ore of its
//! own. Where two meet, one turns into the other over a few dozen blocks.

use std::sync::Arc;

use glam::{DVec2, DVec3, IVec2, IVec3, Vec3Swizzles as _};
use oc_core::blocks::*;
use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, local_index};
use parking_lot::Mutex;
use rustc_hash::FxHashMap;

use crate::biome::Kind;
use crate::caves::{Caves, Hole};
use crate::hash3;
use crate::islands::sketch::{SKETCH_SIDE, Sketch, top_cell};
use crate::islands::{CELL, make_room, place};
use crate::lodes::{self, Lode};
use crate::noise::{Simplex, hash2, lerp, smoothstep, splitmix64, unit};

/// Everything uneven lies between these heights.
pub const SPAN: (i32, i32) = (-140, 170);
/// Caves stop here. Below is solid rock.
const DEEPEST: i32 = -128;
/// In the deep cracks, and the caves that lead off them, the air is bad
/// from here down.
pub const BAD_AIR_FROM: i32 = -45;
/// Over how many blocks one area turns into the next.
const BLEND: f64 = 44.0;
/// Each cell of this size may hold one lode.
const LODE_CELL: f64 = 60.0;
const EMBER_CELL: f64 = 16.0;
const CONE_CELL: f64 = 44.0;
/// Cliffs of the terraces.
const TERRACE: f64 = 29.0;
/// Depth of the deep cracks.
const CRACK: f64 = 124.0;
const PAD: i32 = 1;
const PADDED: i32 = CHUNK_SIZE + 2 * PAD;
const COLUMN_CACHE: usize = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Area {
    /// Wide and open, with a few lone buttes. Iron.
    Plains,
    /// Great cliffs one above another, streaked with green. Copper.
    Terraces,
    /// Yellow crust and steaming cones. Sulfur.
    Vents,
    /// Dark spires in fog, under the biggest islands. Rich iron.
    Gloom,
    /// Where an island came down. Rare.
    Crater,
    /// Chasms that glow far down, with bad air in them. Emberstone.
    Cracks,
}

impl Area {
    pub const ALL: [Area; 6] = [Area::Plains, Area::Terraces, Area::Vents, Area::Gloom, Area::Crater, Area::Cracks];

    /// Its name in a command.
    pub fn word(self) -> &'static str {
        match self {
            Area::Plains => "plains",
            Area::Terraces => "terraces",
            Area::Vents => "vents",
            Area::Gloom => "gloom",
            Area::Crater => "crater",
            Area::Cracks => "cracks",
        }
    }

    pub fn named(word: &str) -> Option<Area> {
        Area::ALL.into_iter().find(|a| a.word() == word)
    }

    /// The area under a cell's great island. Home's is open plains; all but
    /// one of the others lie right beside that, and a crater across a corner.
    fn of_cell(seed: u64, cx: i32, cz: i32, radius: f64) -> Area {
        let turn = splitmix64(seed ^ 0xA2EA);
        // As in `islands::place`: where the giant beside home is.
        let giant = (splitmix64(seed ^ 0x61A7) % 4) as usize;
        let nth = |list: [Area; 3], i: usize| list[(i + (turn % 3) as usize) % 3];
        let side = [(1, 0), (0, 1), (-1, 0), (0, -1)].iter().position(|c| *c == (cx, cz));
        let corner = [(1, 1), (-1, 1), (-1, -1), (1, -1)].iter().position(|c| *c == (cx, cz));
        match (side, corner) {
            _ if (cx, cz) == (0, 0) => Area::Plains,
            (Some(i), _) if i == giant => Area::Gloom,
            (Some(i), _) => nth([Area::Terraces, Area::Vents, Area::Cracks], (i + 4 - giant) % 4 - 1),
            (_, Some(i)) if i == (turn >> 8) as usize % 4 => Area::Crater,
            _ if radius > 205.0 => Area::Gloom,
            _ => match unit(hash2(seed ^ 0xA2EB, cx, cz)) {
                u if u < 0.34 => Area::Plains,
                u if u < 0.60 => Area::Terraces,
                u if u < 0.77 => Area::Vents,
                u if u < 0.93 => Area::Cracks,
                _ => Area::Crater,
            },
        }
    }

    /// The kind of country whose caves are like the ones under it.
    fn caves(self) -> Kind {
        match self {
            Area::Plains | Area::Crater | Area::Cracks => Kind::Meadow,
            Area::Terraces => Kind::Amberwood,
            Area::Vents => Kind::Toadstool,
            Area::Gloom => Kind::Wildwood,
        }
    }
}

/// The middle of an area.
#[derive(Clone, Copy, Debug)]
struct Site {
    at: DVec2,
    area: Area,
    id: u64,
}

/// How much of the ground at some place belongs to each area near it.
type Mix = [(Option<Site>, f64); 9];

/// The ground at one column.
#[derive(Clone, Copy, Debug)]
struct Spot {
    top: i32,
    area: Area,
    /// Deep down, the air here is bad.
    foul: bool,
}

struct Column {
    spots: Vec<Spot>,
    lodes: Vec<Lode>,
    crash: Option<Crash>,
    high: i32,
}

impl Column {
    fn at(&self, lx: i32, lz: i32) -> Spot {
        self.spots[((lz + PAD) * PADDED + lx + PAD) as usize]
    }

    /// The biggest step to a column beside this one.
    fn step(&self, lx: i32, lz: i32) -> i32 {
        let top = self.at(lx, lz).top;
        [(1, 0), (-1, 0), (0, 1), (0, -1)].iter().map(|(dx, dz)| (self.at(lx + dx, lz + dz).top - top).abs()).max().unwrap()
    }
}

/// A piece of an island that fell, lying in the crater it made, and what's
/// left of a tower beside it.
#[derive(Clone, Copy, Debug)]
struct Crash {
    middle: DVec3,
    radius: f64,
    /// Straight up from what was its ground, before it fell.
    up: DVec3,
    /// The middle of the tower's floor.
    tower: IVec3,
    id: u64,
}

impl Crash {
    /// How far from its middle anything of it reaches.
    const REACH: f64 = 64.0;

    fn top(&self) -> i32 {
        (self.middle.y + self.radius * 0.8).max(self.tower.y as f64 + 14.0) as i32 + 4
    }

    fn chest(&self) -> IVec3 {
        self.tower + IVec3::new(2, 1, 2)
    }

    fn block(&self, noise: &Simplex, p: IVec3) -> Option<BlockId> {
        self.tower_block(p).or_else(|| self.island_block(noise, p))
    }

    fn island_block(&self, noise: &Simplex, p: IVec3) -> Option<BlockId> {
        let q = p.as_dvec3() + 0.5 - self.middle;
        if q.length_squared() > (self.radius * 1.3).powi(2) {
            return None;
        }
        let depth = -q.dot(self.up);
        let across = (q + self.up * depth).length() / self.radius + noise.noise3(p.x as f64 / 13.0, p.y as f64 / 13.0, p.z as f64 / 13.0) * 0.16;
        // As islands are: flat on top, hanging to a point below.
        let hang = 24.0 * (1.0 - across * across).max(0.0).powf(0.8);
        if depth < 0.0 || depth > hang {
            return None;
        }
        let vein = noise.noise3(p.x as f64 / 11.0 + 50.0, p.y as f64 / 9.0, p.z as f64 / 11.0).abs() < 0.2;
        Some(match depth {
            d if d < 3.0 => DIRT,
            _ if vein => FLOATSTONE,
            _ => STONE,
        })
    }

    fn tower_block(&self, p: IVec3) -> Option<BlockId> {
        let q = p - self.tower;
        let ring = q.x.abs().max(q.z.abs());
        if ring > 4 || !(-5..=13).contains(&q.y) || q.x.abs() + q.z.abs() > 6 {
            return None;
        }
        let k = hash2(self.id ^ 0x70E, q.x, q.z);
        let wall = ring == 4 || q.x.abs() + q.z.abs() == 6;
        let brick = |k: u64| if k.is_multiple_of(5) { MOSSY_STONE } else { OLD_BRICK };
        let own = splitmix64(k ^ q.y as u64);
        match q.y {
            ..=0 => Some(brick(own)),
            // Broken off, lower on one side.
            _ if wall => {
                let left = 5 + (k % 3) as i32 + if q.x + q.z > 0 { 5 } else { 0 };
                let door = q.x == -4 && q.z.abs() <= 1 && q.y <= 3;
                let window = q.y == 4 && (q.x == 0 || q.z == 0);
                Some(if q.y > left || door || window { AIR } else { brick(own) })
            }
            1 if p == self.chest() => Some(CHEST_W),
            1 if (q.x, q.z) == (2, -2) => Some(LANTERN),
            _ => Some(AIR),
        }
    }
}

fn whole(p: DVec2) -> IVec2 {
    p.floor().as_ivec2()
}

/// Straight lines from point to point.
fn along(points: &[(f64, f64)], t: f64) -> f64 {
    points.windows(2).find(|w| t <= w[1].0).map_or(points[points.len() - 1].1, |w| {
        let ((a, x), (b, y)) = (w[0], w[1]);
        lerp(x, y, ((t - a) / (b - a)).clamp(0.0, 1.0))
    })
}

pub struct Stony {
    seed: u64,
    broad: Simplex,
    fine: Simplex,
    fault: Simplex,
    columns: Mutex<FxHashMap<IVec2, Arc<Column>>>,
}

impl Stony {
    pub fn new(seed: u64) -> Self {
        let s = |k: u64| Simplex::new(splitmix64(seed ^ splitmix64(k + 200)));
        Self { seed, broad: s(1), fine: s(2), fault: s(3), columns: Default::default() }
    }

    // -- where the areas are -----------------------------------------------------

    fn site(&self, cx: i32, cz: i32) -> Site {
        let (at, radius) = place(self.seed, cx, cz);
        Site { at, area: Area::of_cell(self.seed, cx, cz, radius), id: hash2(self.seed ^ 0x517E, cx, cz) }
    }

    fn mix(&self, p: DVec2) -> Mix {
        // Borders wander.
        let bend = DVec2::new(self.broad.noise2(p.x / 170.0, p.y / 170.0), self.broad.noise2(p.x / 170.0 + 40.0, p.y / 170.0 - 40.0)) * 48.0;
        let q = p + bend + self.fine.noise2(p.x / 23.0, p.y / 23.0) * 5.0;
        let c = (q / CELL as f64).round().as_ivec2();
        let mut out: Mix = std::array::from_fn(|i| {
            let s = self.site(c.x + i as i32 % 3 - 1, c.y + i as i32 / 3 - 1);
            (Some(s), s.at.distance(q))
        });
        let near = out.iter().map(|o| o.1).fold(f64::MAX, f64::min);
        for (s, w) in &mut out {
            *w = (1.0 - (*w - near) / (2.0 * BLEND)).max(0.0).powi(2);
            if *w == 0.0 {
                *s = None;
            }
        }
        let all: f64 = out.iter().map(|o| o.1).sum();
        out.iter_mut().for_each(|o| o.1 /= all);
        out
    }

    /// How much each area has to do with a place, in the order of `Area::ALL`.
    pub fn shares(&self, p: DVec2) -> [f64; 6] {
        let mut out = [0.0; 6];
        for (s, w) in self.mix(p) {
            if let Some(s) = s {
                out[s.area as usize] += w;
            }
        }
        out
    }

    pub fn area(&self, p: DVec2) -> Area {
        let shares = self.shares(p);
        Area::ALL.into_iter().max_by(|a, b| shares[*a as usize].total_cmp(&shares[*b as usize])).expect("six areas")
    }

    /// Somewhere to stand in the nearest area of a kind.
    pub fn find(&self, area: Area, from: DVec2) -> Option<DVec3> {
        let c = (from / CELL as f64).round().as_ivec2();
        let sites = (-9..=9).flat_map(|z| (-9..=9).map(move |x| c + IVec2::new(x, z))).map(|c| self.site(c.x, c.y));
        let site = sites.filter(|s| s.area == area).min_by(|a, b| a.at.distance(from).total_cmp(&b.at.distance(from)))?;
        // Level ground, and not down in anything.
        let start = site.at + if area == Area::Crater { DVec2::new(44.0, 0.0) } else { DVec2::ZERO };
        (0..400).find_map(|i| {
            let p = start + DVec2::from_angle(i as f64 * 2.4) * (i as f64).sqrt() * 5.0;
            let c = whole(p);
            let y = self.height(c.x, c.y);
            let level = [(3, 0), (-3, 0), (0, 3), (0, -3)].iter().all(|(x, z)| (self.height(c.x + x, c.y + z) - y).abs() <= 2);
            (level && self.area(p) == area && (area != Area::Cracks || y > 0)).then(|| DVec3::new(c.x as f64 + 0.5, y as f64 + 2.0, c.y as f64 + 0.5))
        })
    }

    // -- the ground --------------------------------------------------------------------

    fn swell(&self, p: DVec2, size: f64, off: f64, octaves: u32) -> f64 {
        self.broad.fbm2(p.x / size + off, p.y / size - off, octaves)
    }

    fn grain(&self, p: DVec2, size: f64) -> f64 {
        self.fine.noise2(p.x / size, p.y / size)
    }

    /// Points strewn one to a cell, near enough to matter: where, how far
    /// off, and some luck of their own.
    fn strewn(&self, p: DVec2, size: f64, salt: u64) -> impl Iterator<Item = (DVec2, f64, u64)> {
        let c = (p / size).floor().as_ivec2();
        let seed = self.seed ^ salt;
        (0..9).map(move |i| {
            let at = c + IVec2::new(i % 3 - 1, i / 3 - 1);
            let h = hash2(seed, at.x, at.y);
            let q = (at.as_dvec2() + 0.2 + 0.6 * DVec2::new(unit(splitmix64(h)), unit(splitmix64(h ^ 1)))) * size;
            (q, q.distance(p), splitmix64(h ^ 2))
        })
    }

    /// How far down in a crack a place is, 0..1.
    fn crack(&self, p: DVec2) -> f64 {
        let n = |p: DVec2| self.fault.noise2(p.x / 230.0, p.y / 230.0);
        let here = n(p);
        if here.abs() > 0.3 {
            return 0.0;
        }
        // Equally wide wherever it goes.
        let lean = DVec2::new(n(p + DVec2::X * 2.0) - here, n(p + DVec2::Y * 2.0) - here).length() / 2.0;
        let off = here.abs() / lean.max(0.0035) + self.grain(p, 8.0) * 1.3;
        let wide = (19.0 + 6.0 * self.broad.noise2(p.x / 140.0 + 9.0, p.y / 140.0)) * smoothstep(-0.62, -0.3, self.broad.noise2(p.x / 330.0 + 70.0, p.y / 330.0));
        if off >= wide {
            return 0.0;
        }
        // Down in four drops, with ledges between.
        along(&[(0.0, 0.0), (0.07, 0.2), (0.19, 0.22), (0.25, 0.48), (0.37, 0.51), (0.43, 0.76), (0.55, 0.79), (0.61, 0.98), (1.0, 1.0)], 1.0 - off / wide)
    }

    fn open_ground(&self, p: DVec2) -> f64 {
        14.0 + self.swell(p, 240.0, 0.0, 3) * 13.0 + self.grain(p, 27.0) * 1.1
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

    /// The height one area's ground would have at a place.
    fn raise(&self, s: &Site, p: DVec2) -> f64 {
        match s.area {
            Area::Plains => {
                let h = self.open_ground(p);
                let rough = self.grain(p, 9.0) * 2.2;
                let butte = self.strewn(p, 150.0, 0xB077E).filter(|(_, _, h)| unit(*h) < 0.5).map(|(_, d, h)| {
                    let (r, tall) = (10.0 + 13.0 * unit(splitmix64(h)), 18.0 + 24.0 * unit(splitmix64(h ^ 1)));
                    // A flat top, a ledge, and what has fallen off at its foot.
                    match d + rough - r {
                        e if e < -4.0 => tall,
                        e if e < 0.0 => tall * 0.72,
                        e if e < 10.0 => tall * 0.34 * (1.0 - e / 10.0).powi(2),
                        _ => 0.0,
                    }
                });
                h + butte.fold(0.0, f64::max)
            }
            Area::Terraces => {
                let raw = smoothstep(-0.42, 0.55, self.swell(p, 250.0, 7.0, 3)) * TERRACE * 4.0 + self.grain(p, 41.0) * 5.0 + self.grain(p, 11.0) * 1.6;
                let (n, f) = ((raw / TERRACE).floor(), (raw / TERRACE).rem_euclid(1.0));
                8.0 + (n + smoothstep(0.86, 0.95, f)) * TERRACE + f * 3.0
            }
            Area::Vents => {
                // Shallow pans, each a step below the last.
                let pan = (self.swell(p, 120.0, 13.0, 2) * 9.0 / 2.0).round() * 2.0;
                let cone = self.cone(p).map_or(0.0, |(d, tall)| if d < 0.3 { tall * 0.55 } else { tall * (1.0 - d).powf(0.85) });
                2.0 + pan + cone
            }
            Area::Gloom => {
                let h = 4.0 + self.swell(p, 150.0, 21.0, 3) * 20.0 + self.grain(p, 15.0) * 1.8;
                let rough = self.grain(p, 6.0) * 1.2;
                let spire = self.strewn(p, 37.0, 0x5B12E).filter(|(_, _, h)| unit(*h) < 0.72).map(|(_, d, h)| {
                    let (r, tall) = (4.0 + 5.5 * unit(splitmix64(h)), 20.0 + 62.0 * unit(splitmix64(h ^ 1)).powi(2));
                    tall * (1.0 - (d + rough).max(0.0) / r).max(0.0).powf(0.62)
                });
                h + spire.fold(0.0, f64::max)
            }
            Area::Crater => {
                let r = Self::crater(s);
                let d = p.distance(s.at) + self.grain(p, 19.0) * 4.0;
                let rays = 1.0 + self.grain(p, 13.0) * 0.4;
                let rim = 17.0 * rays * (-((d - r) / if d < r { 9.0 } else { 20.0 }).powi(2)).exp();
                let bowl = 34.0 * (1.0 - (d / r).powi(2)).clamp(0.0, 1.0).powf(0.7);
                self.open_ground(p) + rim - bowl
            }
            Area::Cracks => 19.0 + self.swell(p, 260.0, 33.0, 3) * 9.0 + self.grain(p, 21.0) * 1.4 - self.crack(p) * CRACK,
        }
    }

    fn crater(s: &Site) -> f64 {
        66.0 + 20.0 * unit(splitmix64(s.id ^ 5))
    }

    fn spot(&self, x: i32, z: i32) -> Spot {
        let p = DVec2::new(x as f64 + 0.5, z as f64 + 0.5);
        let mix = self.mix(p);
        let (mut height, mut foul) = (0.0, 0.0);
        // Two grounds are mixed block by block where they meet.
        let mut luck = unit(hash2(self.seed ^ 0xD17, x, z));
        let mut area = None;
        for (s, w) in mix.iter().filter_map(|(s, w)| Some((s.as_ref()?, *w))) {
            height += self.raise(s, p) * w;
            if s.area == Area::Cracks {
                foul += w;
            }
            if luck < w && area.is_none() {
                area = Some(s.area);
            }
            luck -= w;
        }
        Spot { top: height.floor() as i32, area: area.unwrap_or(Area::Plains), foul: foul > 0.5 }
    }

    /// The highest block of the ground itself.
    pub fn height(&self, x: i32, z: i32) -> i32 {
        self.spot(x, z).top
    }

    /// The highest block of all in a column of chunks.
    pub fn max_y(&self, at: IVec2) -> i32 {
        self.column(at).high
    }

    // -- what's in it ----------------------------------------------------------------

    /// The lodes that reach into a square.
    fn lodes_in(&self, lo: DVec2, hi: DVec2, embers: bool) -> Vec<Lode> {
        let mut out = Vec::new();
        let cells = |size: f64, reach: f64| {
            let (a, b) = (((lo - reach) / size).floor().as_ivec2(), ((hi + reach) / size).floor().as_ivec2());
            (a.y..=b.y).flat_map(move |z| (a.x..=b.x).map(move |x| IVec2::new(x, z)))
        };
        for c in cells(LODE_CELL, 14.0) {
            out.extend(self.lode(c));
        }
        if embers {
            for c in cells(EMBER_CELL, 5.0) {
                out.extend(self.embers(c));
            }
        }
        out.retain(|l| l.is_over(lo, hi));
        out
    }

    /// Ore in one cell. It breaks the surface, so that it can be found.
    fn lode(&self, c: IVec2) -> Option<Lode> {
        let h = hash2(self.seed ^ 0x10DE5, c.x, c.y);
        let u = |k: u64| unit(splitmix64(h ^ splitmix64(k)));
        let point = |i: u64| (c.as_dvec2() + 0.12 + 0.76 * DVec2::new(u(i * 2 + 10), u(i * 2 + 11))) * LODE_CELL;
        let p = point(0);
        let area = self.area(p);
        let ground = |p: DVec2| {
            let c = whole(p);
            self.height(c.x, c.y) as f64
        };
        let (chance, size, rich) = match area {
            Area::Plains => (0.5, DVec3::new(4.6, 3.6, 4.6) + 1.2 * u(1), 0.62),
            Area::Gloom => (0.72, DVec3::new(5.6, 5.0, 5.6) + 1.4 * u(1), 0.72),
            Area::Crater => (0.3, DVec3::splat(4.4), 0.62),
            Area::Cracks | Area::Vents => (0.16, DVec3::splat(3.8), 0.6),
            // In the face of a cliff, if there is one here.
            Area::Terraces => {
                let drop = |p: DVec2| {
                    let y = [DVec2::X, DVec2::NEG_X, DVec2::Y, DVec2::NEG_Y].map(|d| ground(p + d * 3.0));
                    let (lo, hi) = (y.iter().copied().fold(f64::MAX, f64::min), y.iter().copied().fold(f64::MIN, f64::max));
                    (hi - lo, lerp(lo, hi, 0.68))
                };
                let (at, (steep, y)) = (0..12).map(|i| (point(i), drop(point(i)))).max_by(|a, b| a.1.0.total_cmp(&b.1.0))?;
                return (steep > 15.0).then(|| Lode::copper(at.extend(y).xzy(), DVec3::splat(3.6 + 1.3 * u(1))));
            }
        };
        (u(2) < chance).then(|| Lode::iron(p.extend(ground(p) - 0.6).xzy(), size, rich))
    }

    /// Emberstone in the lower walls of a crack.
    fn embers(&self, c: IVec2) -> Option<Lode> {
        let h = hash2(self.seed ^ 0xE3BE2, c.x, c.y);
        let u = |k: u64| unit(splitmix64(h ^ splitmix64(k)));
        (0..8).find_map(|i| {
            let p = (c.as_dvec2() + DVec2::new(u(i * 2 + 1), u(i * 2 + 2))) * EMBER_CELL;
            let deep = self.crack(p);
            if !(0.5..0.99).contains(&deep) || self.area(p) != Area::Cracks {
                return None;
            }
            let at = whole(p);
            let y = self.height(at.x, at.y) as f64 + 0.5;
            Some(Lode { at: p.extend(y).xzy(), size: DVec3::splat(1.7 + 1.1 * u(20)), ore: EMBERSTONE, stain: DEEPSTONE, rich: 0.8, runs: 1.0 })
        })
    }

    /// The cones that steam in a square: the middle of each one's mouth.
    pub fn steam_in(&self, lo: DVec2, hi: DVec2) -> Vec<DVec3> {
        let (a, b) = ((lo / CONE_CELL).floor().as_ivec2(), (hi / CONE_CELL).floor().as_ivec2());
        let cells = (a.y..=b.y).flat_map(|z| (a.x..=b.x).map(move |x| IVec2::new(x, z)));
        cells
            .filter_map(|c| self.strewn((c.as_dvec2() + 0.5) * CONE_CELL, CONE_CELL, 0xC0E).nth(4).filter(|(_, _, h)| unit(*h) < 0.62))
            .filter(|(q, ..)| self.area(*q) == Area::Vents)
            .map(|(q, ..)| {
                let c = whole(q);
                DVec3::new(q.x, self.height(c.x, c.y) as f64 + 1.0, q.y)
            })
            .collect()
    }

    /// The island that came down near a place, if one did.
    fn crash(&self, near: DVec2, reach: f64) -> Option<Crash> {
        let c = (near / CELL as f64).round().as_ivec2();
        let cells = (0..9).map(|i| c + IVec2::new(i % 3 - 1, i / 3 - 1));
        let s = cells.map(|c| self.site(c.x, c.y)).find(|s| s.area == Area::Crater && s.at.distance(near) < Crash::REACH + reach)?;
        let u = |k: u64| unit(splitmix64(s.id ^ splitmix64(k)));
        let ground = |p: DVec2| {
            let c = whole(p);
            self.height(c.x, c.y)
        };
        let dir = DVec2::from_angle(u(1) * std::f64::consts::TAU);
        let radius = Self::crater(&s) * 0.4;
        let tilt = 0.3 + 0.2 * u(2);
        let tower = whole(s.at - dir * Self::crater(&s) * 0.62);
        Some(Crash {
            middle: s.at.extend(ground(s.at) as f64 + 15.0).xzy(),
            radius,
            up: DVec3::new(dir.x * tilt.sin(), tilt.cos(), dir.y * tilt.sin()),
            tower: IVec3::new(tower.x, ground(s.at - dir * Self::crater(&s) * 0.62), tower.y),
            id: s.id,
        })
    }

    /// The chest in the fallen tower near a place, if there is one.
    pub fn old_chest(&self, near: DVec2) -> Option<IVec3> {
        self.crash(near, 60.0).map(|c| c.chest())
    }

    /// Whether what stands at `p` is the chest in a fallen tower.
    pub fn is_old_chest(&self, p: IVec3) -> bool {
        self.crash(DVec2::new(p.x as f64, p.z as f64), 0.0).is_some_and(|c| c.chest() == p)
    }

    fn column(&self, at: IVec2) -> Arc<Column> {
        if let Some(c) = self.columns.lock().get(&at) {
            return Arc::clone(c);
        }
        let o = at * CHUNK_SIZE;
        let spots: Vec<Spot> = (-PAD..CHUNK_SIZE + PAD).flat_map(|z| (-PAD..CHUNK_SIZE + PAD).map(move |x| (x, z))).map(|(x, z)| self.spot(o.x + x, o.y + z)).collect();
        let (lo, hi) = (o.as_dvec2(), o.as_dvec2() + CHUNK_SIZE as f64);
        let crash = self.crash((lo + hi) / 2.0, 23.0);
        let high = spots.iter().map(|s| s.top).chain(crash.map(|c| c.top())).max().unwrap();
        let c = Arc::new(Column { spots, lodes: self.lodes_in(lo, hi, true), crash, high });
        let mut cache = self.columns.lock();
        make_room(&mut cache, COLUMN_CACHE);
        cache.insert(at, Arc::clone(&c));
        c
    }

    /// The bare rock of a column at some height; `level` if the ground
    /// around it is.
    fn rock(&self, s: &Spot, level: bool, patch: f64, x: i32, y: i32, z: i32) -> BlockId {
        let depth = s.top - y;
        let h = hash3(self.seed ^ 0x57, x, y, z);
        let rag = (h % 5) as i32;
        let deep = if y > -40 + rag { STONE } else { DEEPSTONE };
        match s.area {
            Area::Plains | Area::Crater => match depth {
                0..=1 if level && patch > 0.12 => CRACKED_EARTH,
                0 if level && patch < -0.4 => GRAVEL,
                0..=11 => DRY_ROCK,
                _ => deep,
            },
            Area::Terraces => match depth {
                0 if level && patch < -0.3 => GRAVEL,
                // A grey bed at the foot of every cliff, a warm one above.
                _ if y > -8 + rag => match (y - 8).rem_euclid(TERRACE as i32) {
                    0..5 => STONE,
                    14..18 | 20 => OCHRE_ROCK,
                    _ => DRY_ROCK,
                },
                _ => deep,
            },
            Area::Vents => match depth {
                0 if self.vent_at(x, z) => STEAM_VENT,
                0..=1 if patch > -0.2 || !level => SULFUR_CRUST,
                0 if level && patch < -0.45 => GRAVEL,
                0..=6 => DRY_ROCK,
                _ => deep,
            },
            Area::Gloom => match depth {
                0 if level && patch > 0.2 => GRAVEL,
                0..=16 => if patch * 2.0 + (rag as f64 - 2.0) * 0.2 < -0.7 { STONE } else { DEEPSTONE },
                _ => deep,
            },
            Area::Cracks => match y {
                0.. if depth == 0 && level && patch > 0.3 => CRACKED_EARTH,
                _ if y > -10 + rag => DRY_ROCK,
                _ if y > -52 + rag * 2 => STONE,
                _ => DEEPSTONE,
            },
        }
    }

    fn vent_at(&self, x: i32, z: i32) -> bool {
        self.cone(DVec2::new(x as f64 + 0.5, z as f64 + 0.5)).is_some_and(|(d, _)| d < 0.16)
    }

    fn patch(&self, x: i32, z: i32) -> f64 {
        self.fine.fbm2(x as f64 / 37.0, z as f64 / 37.0, 2)
    }

    pub(crate) fn generate(&self, pos: ChunkPos, caves: &Caves) -> BlockStorage {
        let o = pos.origin();
        if o.y > SPAN.1 {
            return BlockStorage::Uniform(AIR);
        }
        if o.y + CHUNK_SIZE <= DEEPEST {
            return BlockStorage::Uniform(DEEPSTONE);
        }
        let col = self.column(IVec2::new(pos.0.x, pos.0.z));
        if o.y > col.high + 1 {
            return BlockStorage::Uniform(AIR);
        }
        let mut blocks = vec![AIR; CHUNK_VOLUME];
        let here: Vec<Lode> = col.lodes.iter().filter(|l| l.meets(o.as_dvec3(), (o + CHUNK_SIZE).as_dvec3())).copied().collect();
        let mut kinds: Vec<Kind> = Vec::new();
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let s = col.at(lx, lz);
                if s.top < o.y {
                    continue;
                }
                if !kinds.contains(&s.area.caves()) {
                    kinds.push(s.area.caves());
                }
                let (x, z) = (o.x + lx, o.z + lz);
                let (level, patch) = (col.step(lx, lz) <= 1, self.patch(x, z));
                for ly in 0..(s.top - o.y + 1).min(CHUNK_SIZE) {
                    let y = o.y + ly;
                    let b = lodes::turn(&here, self.seed, IVec3::new(x, y, z)).unwrap_or_else(|| self.rock(&s, level, patch, x, y, z));
                    blocks[local_index(lx, ly, lz)] = b;
                }
            }
        }
        if !kinds.is_empty() {
            self.hollow_out(&mut blocks, o, &col, caves, &kinds);
            caves.place_coal(&mut blocks, o);
            caves.place_crystals(&mut blocks, o, -14);
        }
        if let Some(crash) = &col.crash {
            for (i, b) in blocks.iter_mut().enumerate() {
                if let Some(new) = crash.block(&self.fine, o + IVec3::from(oc_core::local_xyz(i))) {
                    *b = new;
                }
            }
        }
        self.dress(&mut blocks, o, &col);
        BlockStorage::from_dense(&blocks)
    }

    fn hollow_out(&self, blocks: &mut [BlockId], o: IVec3, col: &Column, caves: &Caves, kinds: &[Kind]) {
        let lattice = caves.lattice(o, kinds);
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let s = col.at(lx, lz);
                let shaft = caves.shaft(s.area.caves(), 1.0, o.x + lx, o.z + lz, None, o.y);
                // They open in cliffs, not underfoot.
                let roof = if col.step(lx, lz) < 3 { 6 } else { 0 };
                for ly in (DEEPEST - o.y).max(0)..(s.top - roof - o.y + 1).min(CHUNK_SIZE) {
                    if caves.hole(&lattice, &shaft, IVec3::new(lx, ly, lz), o.y + ly, s.top - o.y - ly, o.y) == Hole::Open {
                        blocks[local_index(lx, ly, lz)] = AIR;
                    }
                }
            }
        }
    }

    /// The little that grows, and the bad air.
    fn dress(&self, blocks: &mut [BlockId], o: IVec3, col: &Column) {
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let s = col.at(lx, lz);
                if s.foul {
                    for ly in 0..(BAD_AIR_FROM - o.y).min(CHUNK_SIZE) {
                        let b = &mut blocks[local_index(lx, ly, lz)];
                        if *b == AIR {
                            *b = BAD_AIR;
                        }
                    }
                }
                let ly = s.top + 1 - o.y;
                if !(1..CHUNK_SIZE).contains(&ly) || blocks[local_index(lx, ly, lz)] != AIR {
                    continue;
                }
                let on = blocks[local_index(lx, ly - 1, lz)];
                let h = hash2(self.seed ^ 0x9207, o.x + lx, o.z + lz) % 1000;
                let grows = match s.area {
                    Area::Plains | Area::Crater if h < 5 => DRY_SHRUB,
                    // At the foot of the spires.
                    Area::Gloom if h < if col.step(lx, lz) > 2 { 70 } else { 6 } => GLOWSHROOM,
                    _ => continue,
                };
                if on.is_opaque() {
                    blocks[local_index(lx, ly, lz)] = grows;
                }
            }
        }
    }

    // -- from afar ---------------------------------------------------------------------

    /// The same land, drawn in cells of `cell` blocks: see `islands::sketch`.
    pub(crate) fn sketch(&self, at: IVec2, cell: i32) -> Sketch {
        let o = at * CHUNK_SIZE * cell;
        let spot = |v: i32, o: i32| o + v * cell + cell / 2;
        let across = -1..=CHUNK_SIZE;
        let spots: Vec<Spot> = across.clone().flat_map(|z| across.clone().map(move |x| (x, z))).map(|(x, z)| self.spot(spot(x, o.x), spot(z, o.y))).collect();
        let wide = (CHUNK_SIZE * cell) as f64;
        let lodes = self.lodes_in(o.as_dvec2(), o.as_dvec2() + wide, cell <= 4);
        let crash = if cell <= 4 { self.crash(o.as_dvec2() + wide / 2.0, wide * 0.71) } else { None };
        let low = top_cell(spots.iter().map(|s| s.top).min().unwrap(), cell) - 1;
        let high = top_cell(spots.iter().map(|s| s.top).chain(crash.map(|c| c.top())).max().unwrap(), cell);
        let mut out = Sketch::new(low, high + 1);
        for z in -1..=CHUNK_SIZE {
            for x in -1..=CHUNK_SIZE {
                let i = ((z + 1) * SKETCH_SIDE + x + 1) as usize;
                let s = spots[i];
                let highest = top_cell(s.top, cell);
                let inside = (0..CHUNK_SIZE).contains(&x) && (0..CHUNK_SIZE).contains(&z);
                // Only what shows needs a colour of its own.
                let sides = if inside { [i - 1, i + 1, i - SKETCH_SIDE as usize, i + SKETCH_SIDE as usize].map(|j| spots[j].top) } else { [s.top; 4] };
                let shown = top_cell(*sides.iter().min().unwrap(), cell).min(highest);
                (low..shown).for_each(|y| out.put(x, y, z, STONE));
                let level = sides.iter().all(|t| (t - s.top).abs() <= cell);
                let (wx, wz) = (spot(x, o.x), spot(z, o.y));
                let patch = self.patch(wx, wz);
                for y in shown..=highest {
                    let block = if y == highest { s.top } else { (y * cell + cell / 2).min(s.top) };
                    let b = lodes::turn(&lodes, self.seed, IVec3::new(wx, block, wz)).unwrap_or_else(|| self.rock(&s, level, patch, wx, block, wz));
                    out.put(x, y, z, b);
                }
            }
        }
        if let Some(c) = crash {
            for y in low..=high {
                for z in -1..=CHUNK_SIZE {
                    for x in -1..=CHUNK_SIZE {
                        let p = IVec3::new(spot(x, o.x), y * cell + cell / 2, spot(z, o.y));
                        if let Some(b) = c.block(&self.fine, p).filter(|b| b.is_opaque()) {
                            out.put(x, y, z, b);
                        }
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Generator;
    use rustc_hash::FxHashMap;

    /// Counts the blocks within some chunks of a place.
    fn around(g: &Generator, at: DVec3, chunks: i32, (low, high): (i32, i32)) -> FxHashMap<BlockId, usize> {
        let c = ChunkPos::from_block(at.floor().as_ivec3());
        let mut out: FxHashMap<BlockId, usize> = Default::default();
        for (x, z) in (-chunks..=chunks).flat_map(|z| (-chunks..=chunks).map(move |x| (x, z))) {
            for y in low..=high {
                let b = g.generate(ChunkPos::new(c.0.x + x, y, c.0.z + z));
                (0..CHUNK_VOLUME).for_each(|i| *out.entry(b.get(i)).or_default() += 1);
            }
        }
        out
    }

    #[test]
    fn all_six_areas_lie_near_home_in_every_world() {
        for seed in 0..60 {
            let s = Stony::new(seed);
            assert_eq!(s.area(DVec2::ZERO), Area::Plains, "seed {seed}: under home");
            for a in Area::ALL {
                let p = s.find(a, DVec2::ZERO).unwrap_or_else(|| panic!("seed {seed}: no {a:?}"));
                assert!(p.xz().length() < 1250.0, "seed {seed}: {a:?} is {:.0} off", p.xz().length());
            }
        }
    }

    #[test]
    fn it_stays_within_its_span() {
        for seed in [7, 42, 99] {
            let s = Stony::new(seed);
            let heights: Vec<i32> = (-90..90).flat_map(|z| (-90..90).map(move |x| (x * 17, z * 17))).map(|(x, z)| s.height(x, z)).collect();
            let (lo, hi) = (heights.iter().min().unwrap(), heights.iter().max().unwrap());
            println!("seed {seed}: {lo} to {hi}");
            assert!(*lo > SPAN.0 + 5 && *hi < SPAN.1 - 10, "seed {seed}: {lo} to {hi}");
            for at in [IVec2::ZERO, IVec2::new(22, 3), IVec2::new(-20, 21)] {
                let top = (0..CHUNK_SIZE * CHUNK_SIZE).map(|i| s.height(at.x * CHUNK_SIZE + i % CHUNK_SIZE, at.y * CHUNK_SIZE + i / CHUNK_SIZE)).max().unwrap();
                assert!(s.max_y(at) >= top);
            }
        }
    }

    #[test]
    fn every_area_has_an_ore_of_its_own() {
        for seed in [7, 42] {
            let g = Generator::new(seed);
            for (area, ore, least) in [
                (Area::Plains, IRON_ORE, 250),
                (Area::Gloom, IRON_ORE, 1200),
                (Area::Terraces, COPPER_ORE, 200),
                (Area::Vents, SULFUR_CRUST, 5000),
                (Area::Cracks, EMBERSTONE, 40),
            ] {
                let at = g.islands().stony().find(area, DVec2::ZERO).unwrap();
                let n = around(&g, at, 5, (-4, 5));
                let count = |b: BlockId| n.get(&b).copied().unwrap_or(0);
                println!("seed {seed}: {area:?} has {} of {}, {} coal, {} bad air", count(ore), ore.def().name, count(COAL_ORE), count(BAD_AIR));
                assert!(count(ore) >= least, "seed {seed}: {area:?} has only {} of {}", count(ore), ore.def().name);
                // Fuel for the way back up, wherever you come down.
                assert!(count(COAL_ORE) > 100, "seed {seed}: no coal under the {area:?}");
                assert_eq!(count(BAD_AIR) > 0, area == Area::Cracks, "seed {seed}: {area:?}");
            }
        }
    }

    #[test]
    fn ten_minutes_below_bring_more_iron_than_all_of_home_holds() {
        // Walking to one stain after another, and digging out what's there
        // with a stone pickaxe.
        const WALK: f64 = 4.0;
        const DIG: f64 = 1.3;
        for seed in [1, 7, 42, 99, 1234] {
            let g = Generator::new(seed);
            let home = around(&g, DVec3::ZERO, 7, (27, 33)).get(&IRON_ORE).copied().unwrap_or(0);
            let s = g.islands().stony();
            let r = 420.0;
            let mut lodes = s.lodes_in(DVec2::splat(-r), DVec2::splat(r), false);
            lodes.retain(|l| l.ore == IRON_ORE);
            let (mut at, mut left, mut got) = (DVec2::ZERO, 600.0, 0.0);
            while let Some(i) = (0..lodes.len()).min_by(|a, b| lodes[*a].at.xz().distance(at).total_cmp(&lodes[*b].at.xz().distance(at))) {
                let l = lodes.swap_remove(i);
                left -= l.at.xz().distance(at) * 1.3 / WALK;
                if left <= 0.0 {
                    break;
                }
                at = l.at.xz();
                let (lo, hi) = l.bounds();
                let (lo, hi) = (lo.floor().as_ivec3(), hi.ceil().as_ivec3());
                let cells = (lo.x..=hi.x).flat_map(|x| (lo.z..=hi.z).map(move |z| (x, z)));
                let there = cells.map(|(x, z)| (lo.y..=s.height(x, z).min(hi.y)).filter(|y| l.turn(seed, IVec3::new(x, *y, z)) == Some(IRON_ORE)).count()).sum::<usize>() as f64;
                let dug = there.min(left / DIG);
                got += dug;
                left -= dug * DIG;
            }
            println!("seed {seed}: {home} at home, {got:.0} in ten minutes below");
            assert!((150..450).contains(&home), "seed {seed}: {home} iron at home");
            assert!(got > home as f64, "seed {seed}: {got:.0} below against {home} at home");
        }
    }

    #[test]
    fn from_afar_it_looks_as_it_is() {
        let g = Generator::new(7);
        let s = g.islands().stony();
        for area in Area::ALL {
            let at = s.find(area, DVec2::ZERO).unwrap();
            let col = IVec2::new((at.x as i32).div_euclid(CHUNK_SIZE), (at.z as i32).div_euclid(CHUNK_SIZE));
            let sketch = s.sketch(col, 1);
            let chunks: Vec<BlockStorage> = (-6..6).map(|y| g.generate(ChunkPos::new(col.x, y, col.y))).collect();
            let top = |x: i32, z: i32| {
                (-150..180).rev().find_map(|y: i32| {
                    let b = chunks[(y.div_euclid(CHUNK_SIZE) + 6) as usize].get(local_index(x, y.rem_euclid(CHUNK_SIZE), z));
                    b.is_opaque().then_some((y, b))
                })
            };
            let mut same = 0;
            for (x, z) in (0..CHUNK_SIZE).flat_map(|z| (0..CHUNK_SIZE).map(move |x| (x, z))) {
                let far = (sketch.low..sketch.low + sketch.layers()).rev().find_map(|y| sketch.index(x, y, z).map(|i| (y, sketch.blocks[i])).filter(|(_, b)| *b != AIR));
                same += (far == top(x, z)) as i32;
            }
            // Caves open here and there, and the crash is only its own shape.
            assert!(same > CHUNK_SIZE * CHUNK_SIZE * 9 / 10, "{area:?}: only {same} columns look the same");
        }
    }

    #[test]
    fn an_island_lies_in_the_crater_with_a_tower_beside_it() {
        for seed in [7, 42] {
            let g = Generator::new(seed);
            let s = g.islands().stony();
            let c = s.crash(s.find(Area::Crater, DVec2::ZERO).unwrap().xz(), 60.0).expect("something fell");
            let block = |p: IVec3| {
                let q = ChunkPos::from_block(p);
                let l = p - q.origin();
                g.generate(q).get(local_index(l.x, l.y, l.z))
            };
            assert_eq!(block(c.chest()), CHEST_W);
            assert!(s.is_old_chest(c.chest()) && !s.is_old_chest(c.chest() + IVec3::Y));
            let n = around(&g, c.middle, 2, (-2, 2));
            assert!([DIRT, FLOATSTONE, OLD_BRICK].iter().all(|b| n.get(b).copied().unwrap_or(0) > 60), "{n:?}");
        }
    }

    #[test]
    #[ignore = "timing; run with --release -- --ignored --nocapture"]
    fn making_speed() {
        let g = Generator::new(7);
        for area in Area::ALL {
            let at = g.islands().stony().find(area, DVec2::ZERO).unwrap();
            let c = ChunkPos::from_block(at.as_ivec3());
            let start = std::time::Instant::now();
            for (x, z) in (-6..6).flat_map(|z| (-6..6).map(move |x| (x, z))) {
                (-4..5).for_each(|y| drop(g.generate(ChunkPos::new(c.0.x + x, y, c.0.z + z))));
            }
            println!("{area:?}: {:.2} ms a chunk", start.elapsed().as_secs_f64() * 1000.0 / (144.0 * 9.0));
        }
    }

    /// Where things are, for a look at them: `cargo test where_to_look -- --ignored --nocapture`.
    #[test]
    #[ignore]
    fn where_to_look() {
        let s = Stony::new(7);
        for a in Area::ALL {
            println!("{a:?}: {:?}", s.find(a, DVec2::ZERO));
        }
        let crater = s.find(Area::Crater, DVec2::ZERO).unwrap().xz();
        println!("{:?}", s.crash(crater, 60.0));
        let cracks = s.find(Area::Cracks, DVec2::ZERO).unwrap().xz();
        for l in s.lodes_in(cracks - 90.0, cracks + 90.0, true).iter().filter(|l| l.ore == EMBERSTONE).take(8) {
            println!("embers at {:?}, floor {}", l.at, s.height(l.at.x as i32, l.at.z as i32));
        }
        let w = crate::islands::Islands::new(7);
        for i in w.isles_in(DVec2::splat(-10.0), DVec2::splat(10.0)).iter().filter(|i| i.home) {
            i.lodes().iter().for_each(|l| println!("home iron at {:?}", l.at));
        }
    }
}
