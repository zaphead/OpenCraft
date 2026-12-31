//! Islands torn out of the surface, long ago, by the crystals that hold them
//! up: a few of them together, with home the highest, and nothing for a long
//! way round.
//!
//! What makes land worth walking and building on, in order:
//!
//! 1. Shape comes first. It is rock or air in all three dimensions, so cliffs
//!    lean out, arch over and leave hollows. What grows on it is laid on
//!    afterwards, and any country can lie on any shape.
//! 2. Smooth and rough are two different noises, and a third picks between
//!    them, so that a lawn can end at a crag without warning.
//! 3. Every size of thing is there at once: hills to walk towards, ledges to
//!    climb, corners to build in. Bigger land gets more of the small, and the
//!    small never grows.
//! 4. Calm lies beside wild. How much of each an island has is measured out,
//!    not left to luck.
//! 5. Now and then something breaks the rules.

use std::cell::RefCell;
use std::sync::OnceLock;

use crate::relief::{Making, Relief};
use crate::way::{Crack, Way};
use super::*;

/// What one kind of country does to the shape of the land.
#[derive(Clone, Copy, Debug)]
struct Recipe {
    /// How tall its hills are: small ones, usual ones, and the rare giant.
    tall: [f64; 3],
    /// How far it goes up for each block along, on its gentle sides and on
    /// its cliffs. Nobody can walk up more than one.
    slope: [f64; 2],
    /// How strongly ledges form on cliffs, 0 to 1, and how far one is above
    /// another.
    ledges: f64,
    storey: f64,
    /// How much of it is ragged rather than smooth, -1 to 1.
    ragged: f64,
}

/// Rock over a gap is at least so thick.
const THIN: i32 = 5;
/// How far a cliff's face shifts in and out with height, in blocks.
const WANDER: f64 = 13.0;

const HILLS: Recipe = Recipe { tall: [14.0, 38.0, 60.0], slope: [0.68, 7.0], ledges: 0.85, storey: 13.0, ragged: 0.05 };

/// Share of home that is hills, and that is sand.
const HOME_HILLS: f64 = 0.28;
const HOME_SAND: f64 = 0.1;
/// Rock is worked out at points this far apart, and in straight lines between
/// them. It's also what gives cliffs their broad faces.
const NODE: i32 = 4;
/// The lowest and highest of them, from an island's base.
const NODE_FOOT: i32 = -36;
const NODE_TOP: i32 = 152;
const NODE_CACHE: usize = 2048;

/// How deep the great cracks go.
const CRACK_DEEP: f64 = 50.0;
/// Rock left under them, at the least.
const CRACK_FLOOR: f64 = 14.0;

#[derive(Clone, Debug)]
pub(super) struct Torn {
    /// How many times bigger than at home its hills and hollows are. What's
    /// small stays small: there's only more of it.
    pub size: f64,
    /// The rounds it's made up of: where, from its middle, and how wide.
    lobes: Vec<(DVec2, f64)>,
    /// Above what level of noise there are hills, and sand.
    hilly: f64,
    sandy: f64,
    pub shards: Vec<Shard>,
    /// The middles of its odd hills, and how wide they are.
    odd: Vec<(DVec2, f64)>,
    cracks: Vec<Crack>,
    /// Worked out when it's first come near.
    relief: Arc<OnceLock<Relief>>,
}

/// A crystal hanging out of the rock.
#[derive(Clone, Copy, Debug)]
pub(super) struct Shard {
    at: DVec2,
    wide: f64,
    /// Height of its point.
    pub tip: f64,
}

impl Shard {
    /// How far down it reaches at a column, if it's there.
    fn low(&self, p: DVec2) -> Option<i32> {
        let q = p - self.at;
        // Six-sided.
        let off = (0..3).map(|i| q.dot(DVec2::from_angle(i as f64 * TAU / 6.0 + 0.3)).abs()).fold(0.0, f64::max) / self.wide;
        (off < 1.0).then(|| (self.tip + (off - 0.12).max(0.0) * self.wide * 3.4) as i32)
    }
}

/// The noise that rock is made of, up one line of points.
#[derive(Clone)]
struct Line {
    key: (u64, i32, i32, i32, u64),
    v: Arc<[f32]>,
}

thread_local! {
    static LINES: RefCell<Vec<Option<Line>>> = RefCell::new(vec![None; NODE_CACHE]);
}

/// What lies at a place, before water.
#[derive(Clone, Copy)]
struct Lie {
    kind: Kind,
    /// How far into the hills it is, 0 to 1.
    hills: f64,
}

impl Islands {
    // -- the outline --------------------------------------------------------------

    /// How far in from an island's edge a point is; below zero, how far out.
    pub(super) fn shore(&self, isle: &Isle, torn: &Torn, p: DVec2) -> f64 {
        let (q, r) = (p - isle.center, isle.radius);
        let mut inside = f64::MIN;
        for (c, wide) in &torn.lobes {
            let d = wide - q.distance(*c);
            // Two rounds run together where they meet.
            let k = r * 0.12;
            let h = (k - (inside - d).abs()).max(0.0) / k;
            inside = inside.max(d) + h * h * k * 0.25;
        }
        if inside < -0.5 * r - 40.0 {
            return inside;
        }
        let calm = if isle.home { 0.6 } else { 1.0 };
        let k = torn.size;
        let broad = self.shape.noise2(p.x / (r * 0.8) + 3.0, p.y / (r * 0.8)) * r * 0.15 * calm;
        let mid = self.shape.noise2(p.x / (43.0 * k), p.y / (43.0 * k) + 9.0) * (r * 0.13).min(12.0 * k);
        let fine = self.detail.noise2(p.x / 12.0, p.y / 12.0 + 60.0) * (r * 0.09).min(2.6);
        let bite = smoothstep(0.15, 0.75, self.shape.noise2(p.x / (66.0 * k) + 70.0, p.y / (66.0 * k))) * (r * 0.24).min(36.0 * k) * calm;
        let crumbs = self.detail.noise2(p.x / 5.0, p.y / 5.0 - 60.0) * (r * 0.05).min(1.1);
        // Headlands of the usual size, on the bigger ones.
        let more = if k > 1.0 { self.shape.noise2(p.x / 47.0, p.y / 47.0 + 19.0) * 9.0 * (1.0 - 1.0 / k) } else { 0.0 };
        inside + broad + mid + more + fine + crumbs - bite
    }

    /// How far out it reaches in a direction.
    pub(super) fn torn_rim(&self, isle: &Isle, torn: &Torn, angle: f64) -> f64 {
        let dir = DVec2::from_angle(angle);
        let mut r = isle.radius * 1.36;
        while r > 0.0 && self.shore(isle, torn, isle.center + dir * r) <= 0.0 {
            r -= 1.0;
        }
        r
    }

    // -- the country ----------------------------------------------------------------

    fn hilliness(&self, k: f64, p: DVec2) -> f64 {
        let q = p / k;
        self.hills.fbm2(q.x / 185.0, q.y / 185.0, 3)
            + (self.detail.noise2(p.x / 33.0, p.y / 33.0 + 77.0) * 0.1 + self.detail.noise2(p.x / 11.0, p.y / 11.0 + 97.0) * 0.03) / k.sqrt()
    }

    fn sandiness(&self, k: f64, p: DVec2) -> f64 {
        let q = p / k;
        self.hills.fbm2(q.x / 150.0 + 200.0, q.y / 150.0, 2)
            + (self.detail.noise2(p.x / 19.0 + 50.0, p.y / 19.0) * 0.13 + self.detail.noise2(p.x / 6.5 + 50.0, p.y / 6.5) * 0.06) / k.sqrt()
    }

    fn lie(&self, torn: &Torn, p: DVec2) -> Lie {
        let hills = smoothstep(torn.hilly - 0.03, torn.hilly + 0.07, self.hilliness(torn.size, p));
        let kind = if self.sandiness(torn.size, p) > torn.sandy { Kind::Sands } else if hills > 0.5 { Kind::Hills } else { Kind::Plains };
        Lie { kind, hills }
    }

    pub(super) fn torn_zone(&self, torn: &Torn, p: DVec2) -> Zone {
        Zone { kind: self.lie(torn, p).kind, own: 1.0 }
    }

    /// The easy ground that everything else stands on, with the country there
    /// and how freely rock may rise from it.
    pub(super) fn torn_land(&self, isle: &Isle, torn: &Torn, p: DVec2) -> (f64, Zone, f64) {
        let lie = self.lie(torn, p);
        let edge = self.shore(isle, torn, p);
        let inland = smoothstep(0.0, 26.0, edge) * (isle.radius / 90.0).min(1.0);
        let q = p / torn.size;
        let roll = (self.hills.fbm2(q.x / 120.0 + 40.0, q.y / 120.0, 2) * 6.0 + 2.5).max(0.0) * torn.size;
        let fine = self.detail.fbm2(p.x / 34.0, p.y / 34.0, 3) * 1.1;
        (isle.base as f64 + 1.5 + roll * inland + fine, Zone { kind: lie.kind, own: 1.0 }, 1.0)
    }

    // -- rock -----------------------------------------------------------------------

    /// How solid the rock is up a line of points, about -1 to 1.
    fn line(&self, gx: i32, gz: i32, base: i32, size: f64) -> Arc<[f32]> {
        let key = (self.seed, gx, gz, base, size.to_bits());
        let slot = hash2(base as u64, gx, gz) as usize % NODE_CACHE;
        LINES.with_borrow_mut(|lines| {
            if let Some(l) = lines[slot].as_ref().filter(|l| l.key == key) {
                return Arc::clone(&l.v);
            }
            let (x, z) = ((gx * NODE) as f64, (gz * NODE) as f64);
            let solid = |y: f64, k: f64| {
                let at = |n: &Simplex, wide: f64, high: f64, off: f64| n.noise3(x / (wide * k) + off, y / (high * k), z / (wide * k) - off);
                let pick = smoothstep(-0.22, 0.22, at(&self.shape, 58.0, 120.0, 20.0) + HILLS.ragged);
                let smooth = if pick < 1.0 { at(&self.ridge, 84.0, 44.0, 0.0) * 0.65 + at(&self.ridge, 42.0, 24.0, 7.0) * 0.35 } else { 0.0 };
                let rough = if pick > 0.0 {
                    at(&self.ridge, 60.0, 30.0, 31.0) * 0.52 + at(&self.ridge, 29.0, 17.0, 43.0) * 0.34 + at(&self.ridge, 14.0, 11.0, 55.0) * 0.14
                } else {
                    0.0
                };
                lerp(smooth, rough, pick)
            };
            // Big rock is broken up by as much small as there is at home.
            let big = smoothstep(1.0, 1.6, size);
            let nodes = ((NODE_TOP as f64 * size) as i32 - NODE_FOOT) / NODE + 1;
            let v: Arc<[f32]> = (0..nodes)
                .map(|i| (base + NODE_FOOT + i * NODE) as f64)
                .map(|y| if big > 0.0 { lerp(1.0, 0.45, big) * solid(y, 1.0) + 0.7 * big * solid(y + 5000.0, size) } else { solid(y, 1.0) })
                .map(|n| n as f32)
                .collect();
            lines[slot] = Some(Line { key, v: Arc::clone(&v) });
            v
        })
    }

    /// How tall the hills round a place may be.
    fn tall(&self, isle: &Isle, k: f64, p: DVec2) -> f64 {
        let q = p / k;
        let n = self.hills.noise2(q.x / 145.0 + 300.0, q.y / 145.0) * 0.5 + 0.5;
        let [small, usual, giant] = HILLS.tall;
        let tall = lerp(lerp(small, usual, smoothstep(0.2, 0.5, n)), giant, smoothstep(0.76, 0.96, n));
        (tall * k).min(isle.radius * 0.5)
    }

    /// How high the hills are all over an island: as tall as they like, but
    /// never higher than the easiest way up from their foot allows. One side
    /// of them is cliffs, and from the other the brow can be walked up to.
    fn relief(&self, isle: &Isle, torn: &Torn) -> Relief {
        let k = torn.size;
        let node = (NODE as f64 * k).round() as i32;
        let reach = (isle.radius * 1.36 / node as f64).ceil() as i32 + 2;
        let wide = reach * 2 + 1;
        let lo = (isle.center / node as f64).floor().as_ivec2() - reach;
        let hill = |p: DVec2| {
            // Here a hill runs right out to the edge, there it stops short.
            let brink = || if self.shape.noise2(p.x / (88.0 * k), p.y / (88.0 * k) + 260.0) > -0.1 { f64::MIN } else { 5.0 };
            self.hilliness(k, p) > torn.hilly && self.shore(isle, torn, p) > brink() && self.dry(isle, p, 0.5) > 0.5
        };
        Relief::new(node, lo, wide, k, &Making {
            hill: &hill,
            most: 1e6,
            tall: &|p| self.tall(isle, k, p),
            // Some of the way up is easier than the rest.
            gentle: &|p| HILLS.slope[0] + 0.16 * self.detail.noise2(p.x / 27.0 + 210.0, p.y / 27.0),
            sheer: HILLS.slope[1],
            facing: &|p| (self.shape.noise2(p.x / (290.0 * k) + 730.0, p.y / (290.0 * k)) * TAU, 0.45 * self.shape.noise2(p.x / (48.0 * k) + 410.0, p.y / (48.0 * k))),
        })
    }

    /// Whether hills are the odd kind here, 0 to 1: all spires, arches and
    /// overhangs, with no way up but to dig or build one.
    fn oddness(&self, torn: &Torn, p: DVec2) -> f64 {
        let k = torn.size;
        let near = |(c, wide): &(DVec2, f64)| p.distance_squared(*c) < (wide + 12.0 * k).powi(2);
        torn.odd.iter().filter(|o| near(o)).map(|(c, wide)| smoothstep(*wide, wide - 9.0 * k, p.distance(*c) + self.shape.noise2(p.x / (21.0 * k), p.y / (21.0 * k) + 90.0) * 9.0 * k)).fold(0.0, f64::max)
    }

    /// Where an island's few odd hills are.
    fn odd_hills(&self, isle: &Isle, torn: &Torn) -> Vec<(DVec2, f64)> {
        let u = |k: u64| unit(splitmix64(isle.id ^ splitmix64(k + 5000)));
        let many = if isle.home { 2 } else if isle.radius > 80.0 * torn.size { (u(0) * 2.0) as usize } else { 0 };
        let mut odd: Vec<(DVec2, f64)> = Vec::new();
        for i in 0..200 {
            let p = isle.center + polar(u(1 + i) * TAU, isle.radius * u(300 + i).sqrt());
            let fits = self.hilliness(torn.size, p) > torn.hilly + 0.06 && self.shore(isle, torn, p) > 12.0 && self.dry(isle, p, 6.0) > 0.9;
            if odd.len() < many && fits && odd.iter().all(|(c, _)| c.distance(p) > 120.0 * torn.size) {
                odd.push((p, lerp(30.0, 44.0, u(600 + i)) * torn.size));
            }
        }
        odd
    }

    /// How far down the ground is broken by a crack here, if it is.
    fn cleft(&self, torn: &Torn, p: DVec2) -> Option<f64> {
        if torn.cracks.is_empty() {
            return None;
        }
        let rough = self.detail.noise2(p.x / 15.0, p.y / 15.0 - 20.0) * 1.9 + self.detail.noise2(p.x / 5.0, p.y / 5.0 - 40.0) * 1.0;
        torn.cracks.iter().filter_map(|c| c.at(p, rough)).max_by(f64::total_cmp)
    }

    /// Cracks through an island's open ground: how many is measured out, and
    /// they keep clear of water and of each other.
    fn crack_open(&self, isle: &mut Isle) {
        let id = isle.id;
        let u = |k: u64| unit(splitmix64(id ^ splitmix64(k + 7000)));
        let r = isle.radius;
        let many = match u(0) {
            _ if isle.home => 2,
            _ if r < 60.0 => 0,
            k if r < 110.0 => (k * 1.8) as u64,
            k => 1 + (k * 2.0) as u64,
        };
        let torn = isle.torn.clone().expect("a torn island");
        let k = torn.size;
        let mut cracks: Vec<Crack> = Vec::new();
        for n in 0..many {
            // The first is the deepest and longest there's room for.
            let size = (r / 150.0).min(1.25 * k) * if n == 0 { 1.0 } else { lerp(0.5, 0.9, u(1 + n)) };
            let (length, half, deep) = (190.0 * size, 5.0 + 4.0 * size, CRACK_DEEP * size.clamp(0.5, 1.8));
            let allowed = |p: DVec2, wide: f64| {
                let edge = self.shore(isle, &torn, p);
                let wet = isle.nearest_river(p - isle.source).is_some_and(|(_, d, _)| d < wide + isle.valley + 5.0)
                    || !isle.rivers.is_empty() && p.distance(isle.source) < POOL_RADIUS + wide + 9.0
                    || isle.lakes.iter().any(|l| l.center.distance(p) < l.radius + wide + 9.0);
                let near = cracks.iter().any(|c| c.points().step_by(8).any(|(q, _)| q.distance(p) < 45.0));
                let most = self.root(isle, p, edge) - CRACK_FLOOR;
                (!wet && !near && edge > wide + 3.0 && most > 4.0).then_some(most)
            };
            let place = |i: u64| {
                let start = isle.center + polar(u(100 + n * 1000 + i) * TAU, r * 0.9 * u(400 + n * 1000 + i).sqrt());
                let salt = u(700 + n * 1000 + i) * 900.0;
                Crack::new(&self.shape, salt, start, salt * 7.0, length, half, deep, allowed)
            };
            // In the hills it splits them, but some of it lies open.
            let found = (0..120).filter_map(place).take(6).max_by(|a, b| {
                let hills = |c: &Crack| c.points().step_by(9).map(|(p, _)| self.lie(&torn, p).hills).sum::<f64>();
                a.volume().total_cmp(&b.volume()).then(hills(b).total_cmp(&hills(a)))
            });
            cracks.extend(found);
        }
        isle.torn.as_mut().expect("a torn island").cracks = cracks;
    }

    /// The rock at a column: its top, and the gaps in it.
    fn rise(&self, isle: &Isle, torn: &Torn, p: DVec2, land: &Land) -> (i32, Gaps) {
        let h = land.height;
        let floor = h.floor() as i32;
        if land.water.is_some() || land.bank {
            return (floor, NO_GAPS);
        }
        // Nothing is cut out of the ground that holds water in.
        let holds = self.dry(isle, p, 4.0) < 0.9;
        // Cliffs are where rock leans out and hollows are; elsewhere it's
        // ground to walk on, a little uneven.
        let hills = torn.relief.get_or_init(|| self.relief(isle, torn));
        let spanned = || self.detail.noise2(p.x / 24.0 + 15.0, p.y / 24.0) > 0.62;
        let cleft = self.cleft(torn, p).filter(|_| !holds).map(|deep| (deep, spanned()));
        let sheer = hills.sheer(p);
        let k = torn.size;
        let past = self.hilliness(k, p) - torn.hilly;
        let wander = WANDER * k.powf(0.7);
        let odd = self.oddness(torn, p);
        let spire = if odd > 0.0 { self.tall(isle, k, p).max(34.0 * k) * 1.15 * land.wild } else { 0.0 };
        let relief = |p: DVec2| hills.at(p) * land.wild;
        let here = relief(p + DVec2::new(self.detail.noise2(p.x / 9.0, p.y / 9.0 + 310.0), self.detail.noise2(p.x / 9.0 + 310.0, p.y / 9.0)) * lerp(0.7, 1.5, sheer));
        // Which way is up, and how far a cliff's face wanders that way.
        let up = |d: DVec2| relief(p + d * 6.0 * k) - relief(p - d * 6.0 * k);
        let into = if sheer > 0.0 { DVec2::new(up(DVec2::X), up(DVec2::Y)) } else { DVec2::ZERO };
        let into = into.normalize_or_zero() * wander * sheer;
        let most = if sheer > 0.0 { here.max(relief(p + into)).max(relief(p - into)).max(relief(p + into * 0.5)) } else { here };
        let most = most.max(spire);
        if most < 1.0 && cleft.is_none() {
            return (floor, NO_GAPS);
        }
        let carved = most >= 1.0 && (sheer > 0.0 || odd > 0.0);
        if !carved && cleft.is_none() {
            return ((h + here).ceil() as i32 - 1, NO_GAPS);
        }
        let foot = isle.base + NODE_FOOT;
        let hi = (h + most * 1.1 + 16.0).min((isle.base + (NODE_TOP as f64 * k) as i32 - NODE - 1) as f64) as i32;
        let lo = floor - cleft.map_or((most * 0.15) as i32 + 2, |(deep, _)| deep as i32 + 3);
        let (x, z) = (p.x.floor() as i32, p.y.floor() as i32);
        let (gx, gz) = (x.div_euclid(NODE), z.div_euclid(NODE));
        let (fx, fz) = (x.rem_euclid(NODE) as f32 / NODE as f32, z.rem_euclid(NODE) as f32 / NODE as f32);
        let lines = carved.then(|| [(0, 0), (1, 0), (0, 1), (1, 1)].map(|(x, z)| self.line(gx + x, gz + z, isle.base, k)));
        let solid = |y: i32| {
            let Some([a, b, c, d]) = &lines else { return 0.0 };
            let i = (y - foot) as usize;
            let (i, f) = (i / NODE as usize, (i % NODE as usize) as f32 / NODE as f32);
            let level = |i: usize| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fz) + (c[i] * (1.0 - fx) + d[i] * fx) * fz;
            (level(i) * (1.0 - f) + level(i + 1) * f) as f64
        };
        // The odd ones have a body that wanders this way and that with height.
        let body = if odd > 0.0 { self.hills.fbm2(p.x / (86.0 * k) + 610.0, p.y / (86.0 * k), 2) } else { 0.0 };
        let lean = (4.0 + spire * 0.2).min(15.0 * k);
        // Ledges: rock gives way quickly just above certain heights, and
        // hardly at all between them.
        let ledge = HILLS.ledges * sheer.max(odd) * smoothstep(-0.35, 0.3, self.detail.noise2(p.x / 80.0 + 33.0, p.y / 80.0));
        let shift = self.hills.noise2(p.x / 170.0, p.y / 170.0 + 500.0) * 2.0;
        let often = TAU / HILLS.storey;
        let (mut top, mut gaps) = pile(hi, lo, |y| {
            if let Some((deep, spanned)) = cleft
                && (y as f64) > h - deep
                && !(spanned && (floor - 4..=floor).contains(&y))
            {
                return false;
            }
            let up = y as f64 - h;
            if most < 1.0 || holds && up <= 0.0 || up < -16.0 {
                return up <= 0.0;
            }
            let n = solid(y);
            let up = if up < 0.0 { up * 4.0 } else { up + ledge * ((up * often + shift).sin() + 1.0) / often };
            let rock = if sheer > 0.0 {
                // The brow of a cliff is level with the land behind it, never
                // a wall in front of it.
                let t = (n * 1.7).clamp(-1.0, 1.0);
                let face = relief(p + into * t) - (HILLS.slope[0] + 0.1) * wander * sheer * t.max(0.0) - n.abs() * 4.0 * sheer * k;
                lerp(here, face, smoothstep(0.0, 0.3, sheer))
            } else {
                here
            };
            if odd <= 0.0 {
                return rock > up;
            }
            let there = smoothstep(-0.03, 0.07, past + n * 0.11);
            let mass = (smoothstep(-0.7, -0.05, body + n * 0.42) + 0.1) * spire;
            lerp(rock, (mass + n * lean) * there, odd) > up
        });
        // No crumbs left hanging, nor lips too thin to stand on.
        while gaps[0].0 <= gaps[0].1 && top - gaps[0].1 < THIN {
            top = gaps[0].0 - 1;
            gaps = [gaps[1], gaps[2], NO_GAPS[0]];
        }
        (top, gaps)
    }

    /// How far down the rock goes, by how far in from the edge it is.
    fn root(&self, isle: &Isle, p: DVec2, edge: f64) -> f64 {
        let r = 1.0 - (edge / (isle.radius * 0.85)).min(1.0);
        let bowl = (1.0 - r * r).max(0.0).powf(isle.taper);
        let size = (isle.radius / 60.0).min(1.0);
        let k = isle.size();
        let more = k.sqrt();
        let rough = self.under.fbm2(p.x / (38.0 * k), p.y / (38.0 * k), 3) * 20.0 * more + self.under.noise2(p.x / 9.0, p.y / 9.0) * 5.0;
        let points = self.under.noise2(p.x / (24.0 * more) + 90.0, p.y / (24.0 * more)).max(0.0).powi(2) * 44.0 * more;
        let small = self.under.noise2(p.x / 6.0, p.y / 6.0) * 1.5;
        (isle.depth() * bowl + (rough + points) * size * bowl + small).max(4.0).min(3.0 + edge * 2.4)
    }

    pub(super) fn torn_ground(&self, isle: &Isle, torn: &Torn, index: u16, p: DVec2) -> Option<Ground> {
        if p.distance(isle.center) > isle.radius * 1.36 + 6.0 {
            return None;
        }
        let edge = self.shore(isle, torn, p);
        if edge <= 0.0 {
            return None;
        }
        let q = p - isle.source;
        let river = isle.nearest_river(q).filter(|(i, d, r)| *d < isle.half_width(*i, *r) + 2.5);
        if river.is_some_and(|(i, _, r)| r > isle.rivers[i].lip) {
            return None;
        }
        let land = self.land(isle, p);
        let thick = self.root(isle, p, edge).max(if river.is_some() || land.water.is_some() { 9.0 } else { 3.0 });
        let (top, gaps) = self.rise(isle, torn, p, &land);
        let foot = gaps.iter().filter(|g| g.0 <= g.1).map(|g| g.0).min().unwrap_or(i32::MAX).min(top).min(land.height.floor() as i32);
        let rock = (isle.base + 2 - thick as i32).min(foot - 4);
        let bottom = torn.shards.iter().filter_map(|s| s.low(p)).min().map_or(rock, |low| low.min(rock));
        Some(Ground { top, bottom, rock, gaps, water: land.water, bank: land.bank, ice: false, isle: index, edge, kind: land.zone.kind, own: 1.0 })
    }

    /// A crystal's own blocks: some of them alight, so that it can be seen
    /// from the ground at night.
    pub(super) fn shard_block(&self, p: IVec3) -> BlockId {
        match hash3(self.seed ^ 0x5AD, p.x.div_euclid(2), p.y.div_euclid(3), p.z.div_euclid(2)) % 9 {
            0 => AZURE_CRYSTAL,
            _ => SKY_QUARTZ,
        }
    }

    // -- where they are ----------------------------------------------------------------

    pub(super) fn torn_isle(&self, id: u64, center: DVec2, radius: f64, size: f64, home: bool) -> Isle {
        let u = |k: u64| unit(splitmix64(id ^ splitmix64(k)));
        let mut lobes = Vec::new();
        if home {
            lobes.push((DVec2::ZERO, radius * 0.86));
            lobes.push((polar(u(1) * TAU, radius * 0.42), radius * 0.56));
        } else {
            let first = radius * lerp(0.5, 0.88, u(2));
            lobes.push((polar(u(3) * TAU, (radius - first) * 0.5), first));
            for i in 0..(u(4) * 4.0) as u64 {
                let r = radius * lerp(0.2, 0.52, u(10 + i));
                lobes.push((polar(u(20 + i) * TAU, radius - r), r));
            }
        }
        Isle {
            id,
            center,
            radius,
            base: ISLAND_Y,
            kind: Kind::Plains,
            home,
            great: radius >= 45.0 * size,
            form: Form::Whole,
            turn: u(5) * TAU,
            variant: 0,
            taper: lerp(0.45, 1.5, u(6)),
            sides: Vec::new(),
            hall: None,
            hang: 0,
            lodes: Vec::new(),
            source: center,
            valley: 8.0 * size.sqrt(),
            rivers: Vec::new(),
            lakes: Vec::new(),
            mouths: Vec::new(),
            torn: Some(Torn { size, lobes, hilly: f64::MAX, sandy: f64::MAX, shards: Vec::new(), odd: Vec::new(), cracks: Vec::new(), relief: Default::default() }),
        }
    }

    /// The level that a share of an island's noise is above.
    fn share(&self, isle: &Isle, share: f64, noise: impl Fn(DVec2) -> f64) -> f64 {
        if share <= 0.0 {
            return f64::MAX;
        }
        if share >= 1.0 {
            return f64::MIN;
        }
        let torn = isle.torn.as_ref().expect("a torn island");
        let step = isle.radius / 14.0;
        let mut all: Vec<f64> = (-19..=19)
            .flat_map(|z| (-19..=19).map(move |x| DVec2::new(x as f64, z as f64) * step))
            .map(|d| isle.center + d)
            .filter(|p| self.shore(isle, torn, *p) > 0.0)
            .map(noise)
            .collect();
        all.sort_by(f64::total_cmp);
        let i = ((1.0 - share) * all.len() as f64) as usize;
        all.get(i).copied().unwrap_or(f64::MAX)
    }

    /// Everything about an island that depends on where it has ended up, and on
    /// how much drier and hillier than usual its group is.
    pub(super) fn settle(&self, isle: &mut Isle, (drier, hillier): (f64, f64)) {
        let id = isle.id;
        let u = |k: u64| unit(splitmix64(id ^ splitmix64(k)));
        let r = isle.radius;
        let k = isle.size();
        let hills = match u(30) {
            _ if isle.home => HOME_HILLS,
            u if r < 60.0 * k => if u < 0.55 { 0.0 } else if u < 0.7 { 1.0 } else { 0.4 },
            u => (0.12 + 0.32 * u + hillier * 0.5).max(0.0),
        };
        let sand = match u(31) {
            _ if isle.home => HOME_SAND,
            u if u < 0.13 + drier => 1.0,
            u if u < 0.55 + drier => 0.0,
            u => (u - 0.5) * 0.5,
        };
        let (hilly, sandy) = (self.share(isle, hills, |p| self.hilliness(k, p)), self.share(isle, sand, |p| self.sandiness(k, p)));
        let keel = isle.center + polar(u(32) * TAU, r * 0.12);
        let deep = isle.base as f64 - isle.depth();
        let mut shards = Vec::new();
        if isle.home {
            shards.push(Shard { at: keel, wide: 27.0, tip: deep - 150.0 });
        } else if r > 26.0 {
            shards.push(Shard { at: keel, wide: (r * 0.06).clamp(2.5, 8.0 * k), tip: deep - r / k.sqrt() * lerp(0.1, 0.4, u(33)) });
        }
        // Smaller ones about it.
        for i in 0..if isle.home { 9 } else { (r / (40.0 * k)) as u64 } {
            let main = shards[0];
            let a = i as f64 * 2.4 + u(34);
            let wide = main.wide * lerp(0.22, 0.5, u(40 + i));
            shards.push(Shard { at: keel + polar(a, main.wide * lerp(1.1, 2.4, u(60 + i))), wide, tip: lerp(isle.base as f64, main.tip, lerp(0.55, 0.88, u(80 + i))) });
        }
        let torn = isle.torn.as_mut().expect("a torn island");
        (torn.hilly, torn.sandy, torn.shards) = (hilly, sandy, shards);
        self.run_stream(isle);
        self.fill_pools(isle);
        let odd = self.odd_hills(isle, isle.torn.as_ref().expect("a torn island"));
        isle.torn.as_mut().expect("a torn island").odd = odd;
        self.crack_open(isle);
    }

    /// Whether there's land all round a point, and no hole in it.
    fn is_all_land(&self, isle: &Isle, torn: &Torn, p: DVec2, r: f64) -> bool {
        (0..24).all(|i| [r, r * 0.5].iter().all(|r| self.shore(isle, torn, p + polar(i as f64 * TAU / 24.0, *r)) > 3.0))
    }

    /// How much of the ground a way round a point is hills.
    fn hills_round(&self, torn: &Torn, p: DVec2, r: f64) -> f64 {
        (0..12).map(|i| self.lie(torn, p + polar(i as f64 * TAU / 12.0, r)).hills).sum::<f64>() / 12.0
    }

    /// A stream from a spring at the foot of the hills to the edge, and over.
    fn run_stream(&self, isle: &mut Isle) {
        let id = isle.id;
        let u = |k: u64| unit(splitmix64(id ^ splitmix64(k + 1000)));
        let k = isle.size();
        if isle.radius < 95.0 * k || !isle.home && u(0) < 0.4 {
            return;
        }
        let torn = isle.torn.clone().expect("a torn island");
        let whole = isle.clone();
        let edge = |p: DVec2| self.shore(&whole, &torn, p);
        let mut starts: Vec<DVec2> = (0..160u64)
            .map(|i| isle.center + polar(u(1 + i) * TAU, isle.radius * (0.2 + 0.45 * u(200 + i))))
            .filter(|p| edge(*p) > 40.0 && self.is_all_land(&whole, &torn, *p, POOL_RADIUS + 8.0) && self.lie(&torn, *p).hills < 0.1)
            .collect();
        starts.sort_by_cached_key(|p| ((self.hills_round(&torn, *p, 27.0) - 0.45).abs() * 1e6) as i64);
        let half_width = lerp(1.5, 2.4, u(500)) * k.sqrt();
        let found = starts.into_iter().take(5).find_map(|start| {
            // The way that crosses the least hills, but isn't over at once.
            let way = |a: f64| {
                let mut r = 0.0;
                while edge(start + polar(a, r)) > 8.0 && r < isle.radius * 2.0 {
                    r += 1.0;
                }
                let through = (0..r as i32 / 6).map(|i| self.lie(&torn, start + polar(a, i as f64 * 6.0)).hills).sum::<f64>();
                (r > POOL_EDGE + 26.0).then_some((a, through * 6.0 + (r - 95.0 * k).abs() * 0.5))
            };
            let mut ways: Vec<_> = (0..40).filter_map(|i| way(i as f64 * TAU / 40.0)).collect();
            ways.sort_by(|a, b| a.1.total_cmp(&b.1));
            ways.iter().take(12).find_map(|(a, _)| Some((start, *a, self.find_way(&whole, &torn, start, *a, half_width)?)))
        });
        let Some((start, heading, (way, lip))) = found else { return };
        isle.source = start;
        let mouth = (isle.pool() - (lip - POOL_EDGE) * RIVER_SLOPE - LIP_DEPTH).round() + LIP_DEPTH;
        isle.rivers.push(River { heading, phase: 0.0, half_width, way: Some(Arc::new(way)), lip, mouth });
    }

    /// The way a stream takes from its spring to the edge, and how long it is
    /// up to there: it wanders, keeps off the hills if it can, and is narrow
    /// here and broad there.
    fn find_way(&self, isle: &Isle, torn: &Torn, start: DVec2, heading: f64, half: f64) -> Option<(Way, f64)> {
        let salt = (isle.id % 977) as f64;
        let wander = |s: f64, long: f64, off: f64| self.shape.noise2(s / long + salt, off);
        let mut at = DVec2::ZERO;
        let mut line = Vec::new();
        let mut lip = None;
        let mut turn = 0.0;
        for s in 0..(900.0 * isle.size()) as i32 {
            let s = s as f64;
            // It widens into slack water now and then, and squeezes between.
            let k = wander(s, 26.0, 3.0) * 0.75 + wander(s, 9.0, 5.0) * 0.3;
            let wide = half * if k > 0.0 { 1.0 + k * 1.5 } else { 1.0 + k * 0.3 };
            // All of its water goes over the edge at one width.
            let near = lip.map_or(self.shore(isle, torn, start + at), |_| 0.0);
            line.push((at, lerp(half, wide.max(1.75), smoothstep(5.0, 20.0, near))));
            if lip.is_none() && near <= 3.5 {
                lip = Some(s);
            }
            if lip.is_some_and(|l| s > l + 30.0) {
                break;
            }
            let bends = wander(s, 31.0, 7.0) * 1.15 + wander(s, 12.0, 9.0) * 0.75 + wander(s, 5.0, 11.0) * 0.25;
            let look = |a: f64| self.hilliness(torn.size, start + at + polar(heading + turn + a, 9.0 * torn.size));
            let away = ((look(-0.7) - look(0.7)) * 4.0).clamp(-0.6, 0.6);
            let settled = smoothstep(8.0, 34.0, s);
            // Straight on once it's over the edge.
            let want = if lip.is_some() { turn } else { ((bends + away) * settled).clamp(-1.3, 1.3) };
            turn += (want - turn) * 0.45;
            at += polar(heading + turn, 1.0);
        }
        let lip = lip.filter(|l| *l > POOL_EDGE + 20.0)?;
        // It mustn't touch a brink on its way.
        let inside = line.iter().take(lip as usize - 12).all(|(p, wide)| self.is_all_land(isle, torn, start + *p, wide + 3.0));
        inside.then(|| (Way::new(line), lip))
    }

    /// Pools, most of them under cliffs, and one hidden among them.
    fn fill_pools(&self, isle: &mut Isle) {
        let id = isle.id;
        let u = |k: u64| unit(splitmix64(id ^ splitmix64(k + 2000)));
        let torn = isle.torn.clone().expect("a torn island");
        let k = isle.size();
        let many = if isle.home { 5 } else if isle.radius < 34.0 { 0 } else { (isle.radius / (45.0 * k) + u(0)) as u64 };
        for n in 0..many {
            let r = (lerp(6.0, 16.0, u(10 + n).powf(1.3)) * k).min(isle.radius * 0.2);
            let hidden = n == 1;
            let fit = |c: DVec2| {
                let wall = self.hills_round(&torn, c, r + 7.0);
                if hidden { wall } else { -(wall - 0.5).abs() }
            };
            let place = (0..90u64)
                .map(|i| splitmix64(id ^ splitmix64(3000 + n * 100 + i)))
                .map(|h| isle.center + polar(unit(h) * TAU, isle.radius * 0.95 * unit(splitmix64(h)).sqrt()))
                .filter(|c| self.shore(isle, &torn, *c) > r + 9.0 && self.is_all_land(isle, &torn, *c, r + 6.0))
                .filter(|c| isle.nearest_river(*c - isle.source).is_none_or(|(_, d, _)| d > r + isle.valley + 9.0))
                .filter(|c| isle.lakes.iter().all(|l| l.center.distance(*c) > r + l.radius + 14.0))
                .max_by(|a, b| fit(*a).total_cmp(&fit(*b)));
            let Some(c) = place else { continue };
            // Level with the lowest ground round it.
            let around = (0..16).map(|i| self.torn_land(isle, &torn, c + polar(i as f64 * TAU / 16.0, r + 3.0)).0).fold(f64::MAX, f64::min);
            isle.lakes.push(Lake { center: c, radius: r, level: around.floor() as i32 - 1, spring: u(30 + n) < 0.75 });
        }
    }

    /// Open, level ground well inside home, where hills are in sight and there's
    /// no crack to walk into.
    pub(super) fn torn_spawn(&self, home: &Isle, torn: &Torn, solid_top: impl Fn(i32, i32, i32) -> (i32, BlockId)) -> Option<DVec3> {
        let good = (0..500).map(|i| home.center + polar(i as f64 * 2.4, (i as f64).sqrt() * 5.5)).filter(|p| {
            self.lie(torn, *p).kind == Kind::Plains && self.hills_round(torn, *p, 9.0) < 0.05 && self.shore(home, torn, *p) > 45.0
        });
        let whole_ground = |p: &DVec2| (0..32).all(|i| self.cleft(torn, *p + polar(i as f64 * TAU / 16.0, if i < 16 { 6.0 } else { 12.0 })).is_none());
        let mut good: Vec<DVec2> = good.filter(whole_ground).collect();
        good.sort_by(|a, b| self.hills_round(torn, *b, 34.0).total_cmp(&self.hills_round(torn, *a, 34.0)));
        good.into_iter().find_map(|p| {
            let g = self.torn_ground(home, torn, 0, p).filter(|g| g.water.is_none() && !g.bank && g.top > home.base - 3)?;
            let c = whole(p, 0);
            let (top, block) = solid_top(c.x, g.top + 24, c.z);
            // Nor any hole: caves come out in places.
            let level = || (0..25).map(|i| (c.x + (i % 5 - 2) * 3, c.z + (i / 5 - 2) * 3)).all(|(x, z)| (top - 3..=top + 8).contains(&solid_top(x, top + 8, z).0));
            (top == g.top && block == GRASS && level()).then(|| DVec3::new(c.x as f64 + 0.5, top as f64 + 1.0, c.z as f64 + 0.5))
        })
    }
}

#[cfg(test)]
mod tests {
    use super::super::sketch::Layer;
    use super::*;
    use crate::Generator;

    const SEEDS: [u64; 6] = [1, 7, 42, 99, 1234, 2024];

    fn torn(seed: u64) -> Generator {
        Generator::around(seed, Terrain::Torn, FxHashSet::default())
    }

    /// Home and what came up with it.
    fn all(w: &Islands) -> Vec<Arc<Isle>> {
        w.group_of(w.home_seat()).isles.clone()
    }

    /// Ground at every few blocks of an island.
    fn grounds(w: &Islands, isle: &Isle, step: usize) -> Vec<Ground> {
        let r = (isle.radius * 1.4) as i32;
        let line = move || (-r..=r).step_by(step);
        line().flat_map(|z| line().map(move |x| DVec2::new(x as f64, z as f64))).filter_map(|d| w.ground_of(isle, 0, isle.center + d)).collect()
    }

    #[test]
    fn home_is_the_highest_and_the_rest_step_down_from_it() {
        for seed in SEEDS {
            let isles = all(torn(seed).islands());
            let home = isles.iter().find(|i| i.home).unwrap();
            assert!((40..=71).contains(&isles.len()), "seed {seed}: {} islands", isles.len());
            assert!(isles.iter().all(|i| i.home || i.base < home.base), "seed {seed}: something floats above home");
            let sizes = |lo: f64, hi: f64| isles.iter().filter(|i| (lo..hi).contains(&i.radius)).count();
            assert!(sizes(0.0, 12.0) > 5 && sizes(12.0, 45.0) > 5 && sizes(45.0, 400.0) > 4, "seed {seed}: not much of a mix");
            assert!(!home.rivers.is_empty() && home.lakes.len() >= 3, "seed {seed}: home is short of water");
        }
    }

    #[test]
    fn no_two_islands_touch_and_none_is_out_of_reach() {
        for seed in [7, 42, 99] {
            let g = torn(seed);
            let w = g.islands();
            let isles = all(w);
            let edge = |i: &Isle| (0..240).map(|k| k as f64 * TAU / 240.0).map(|a| i.center + polar(a, w.rim(i, a))).collect::<Vec<_>>();
            let edges: Vec<_> = isles.iter().map(|i| edge(i)).collect();
            let near = |a: usize, b: usize| edges[a].iter().flat_map(|p| edges[b].iter().map(move |q| p.distance(*q))).fold(f64::MAX, f64::min);
            let mut reached: Vec<usize> = vec![isles.iter().position(|i| i.home).unwrap()];
            let mut i = 0;
            while i < reached.len() {
                for n in 0..isles.len() {
                    if n == reached[i] || isles[n].center.distance(isles[reached[i]].center) > (isles[n].radius + isles[reached[i]].radius) * 1.36 + 140.0 {
                        continue;
                    }
                    let air = near(reached[i], n);
                    assert!(air > 3.0, "seed {seed}: islands {air:.1} apart");
                    if air < 140.0 && !reached.contains(&n) {
                        reached.push(n);
                    }
                }
                i += 1;
            }
            assert_eq!(reached.len(), isles.len(), "seed {seed}: some islands are off on their own");
        }
    }

    #[test]
    fn home_is_mostly_open_with_some_hills() {
        for seed in SEEDS {
            let g = torn(seed);
            let isles = all(g.islands());
            let home = isles.iter().find(|i| i.home).unwrap();
            let shape = home.torn.as_ref().unwrap();
            let step = |v: i32| v as f64 * 6.0;
            let inside = (-40..=40).flat_map(|z| (-40..=40).map(move |x| DVec2::new(step(x), step(z)))).filter(|p| g.islands().shore(home, shape, *p) > 0.0);
            let hills: Vec<f64> = inside.map(|p| g.islands().lie(shape, p).hills).collect();
            let share = hills.iter().sum::<f64>() / hills.len() as f64;
            assert!((0.21..0.35).contains(&share), "seed {seed}: {share:.2} of home is hills");
            // Some of them lean out, and few are giants.
            let ground = grounds(g.islands(), home, 5);
            let over = ground.iter().filter(|g| g.gaps[0].0 <= g.gaps[0].1).count();
            assert!(over * 200 > ground.len(), "seed {seed}: only {over} of {} columns have rock hanging over", ground.len());
            let tall = |h: i32| ground.iter().filter(|g| g.top - home.base > h).count() as f64 / ground.len() as f64;
            assert!(tall(20) > 0.05 && tall(75) < 0.08, "seed {seed}: {:.2} above 20, {:.2} above 75", tall(20), tall(75));
        }
    }

    /// Every place on home that can be stood on, and which of them can be
    /// walked and jumped to, a block up at a time, from its open ground.
    struct Walked {
        g: Generator,
        home: Arc<Isle>,
        /// Heights to stand at in each column, the highest first.
        stands: Vec<Vec<i32>>,
        been: FxHashSet<(i32, i32, i32)>,
    }

    const REACH: i32 = 280;

    impl Walked {
        fn new(seed: u64) -> Self {
            let g = torn(seed);
            let w = g.islands();
            let home = all(w).into_iter().find(|i| i.home).unwrap();
            let shape = home.torn.as_ref().unwrap();
            let rows: Vec<i32> = (-REACH..=REACH).collect();
            let stands: Vec<Vec<i32>> = std::thread::scope(|scope| {
                let part = |zs: &[i32]| {
                    let stand = |x: i32, z: i32| {
                        let g = w.torn_ground(&home, shape, 0, middle(home.center.x as i32 + x, home.center.y as i32 + z));
                        let floors = |g: Ground| std::iter::once(g.top).chain(g.gaps.into_iter().filter(|p| p.0 + 1 < p.1).map(|p| p.0 - 1)).collect();
                        g.map_or(Vec::new(), floors)
                    };
                    zs.iter().flat_map(|z| (-REACH..=REACH).map(move |x| stand(x, *z))).collect::<Vec<_>>()
                };
                let jobs: Vec<_> = rows.chunks(rows.len() / 4 + 1).map(|zs| scope.spawn(move || part(zs))).collect();
                jobs.into_iter().flat_map(|j| j.join().unwrap()).collect()
            });
            let mut been: FxHashSet<(i32, i32, i32)> = Default::default();
            let mut next: Vec<(i32, i32, i32)> = Vec::new();
            for (x, z) in Self::places() {
                let open = w.lie(shape, home.center + DVec2::new(x as f64, z as f64)).hills <= 0.0;
                let top = stands[Self::index(x, z)].first().copied();
                if let Some(y) = top.filter(|y| open && (home.base - 2..home.base + 9).contains(y)) {
                    been.insert((x, y, z));
                    next.push((x, y, z));
                }
            }
            while let Some((x, y, z)) = next.pop() {
                for (nx, nz) in [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)] {
                    if nx.abs() > REACH || nz.abs() > REACH {
                        continue;
                    }
                    // And back again: nobody wants to be stuck down there.
                    for ny in stands[Self::index(nx, nz)].iter().copied().filter(|ny| (y - 1..=y + 1).contains(ny)) {
                        if been.insert((nx, ny, nz)) {
                            next.push((nx, ny, nz));
                        }
                    }
                }
            }
            Self { g, home, stands, been }
        }

        fn index(x: i32, z: i32) -> usize {
            ((z + REACH) * (REACH * 2 + 1) + x + REACH) as usize
        }

        fn places() -> impl Iterator<Item = (i32, i32)> {
            (-REACH..=REACH).flat_map(|z| (-REACH..=REACH).map(move |x| (x, z)))
        }

        fn top(&self, x: i32, z: i32) -> Option<i32> {
            self.stands[Self::index(x, z)].first().copied()
        }
    }

    /// Tells how many summits there are and how many can be walked to, of
    /// ordinary hills and of odd ones, and the share of high ground that can.
    fn climb(seed: u64) -> ([(usize, usize); 2], f64) {
        let walked = Walked::new(seed);
        let (w, home, been) = (walked.g.islands(), &walked.home, &walked.been);
        let shape = home.torn.as_ref().unwrap();
        let top = |x: i32, z: i32| walked.top(x, z);
        let near = |x: i32, z: i32, r: i32| (-r..=r).flat_map(move |b| (-r..=r).map(move |a| (x + a, z + b))).filter(|(x, z)| x.abs() <= REACH && z.abs() <= REACH);
        let (mut summits, mut high, mut on): (Vec<(i32, i32)>, _, _) = (Vec::new(), 0, 0);
        let mut kinds = [(0, 0); 2];
        for (x, z) in Walked::places() {
            let Some(y) = top(x, z).filter(|y| *y >= home.base + 14) else { continue };
            high += 1;
            on += been.contains(&(x, y, z)) as i32;
            if near(x, z, 14).all(|(a, b)| top(a, b).is_none_or(|t| t <= y)) && summits.iter().all(|s| (s.0 - x).abs().max((s.1 - z).abs()) > 14) {
                summits.push((x, z));
                let up = near(x, z, 5).any(|(a, b)| top(a, b).is_some_and(|t| t > y - 4 && been.contains(&(a, t, b)))) as usize;
                let odd = near(x, z, 8).any(|(a, b)| w.oddness(shape, home.center + DVec2::new(a as f64, b as f64)) > 0.0) as usize;
                kinds[odd].0 += 1;
                kinds[odd].1 += up;
            }
        }
        (kinds, on as f64 / high.max(1) as f64)
    }

    #[test]
    fn cracks_are_deep_and_can_be_walked_into() {
        let found: Vec<_> = std::thread::scope(|scope| {
            let jobs: Vec<_> = SEEDS.map(|seed| scope.spawn(move || (seed, Walked::new(seed)))).into_iter().collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        });
        let (mut deep, mut all) = (0, 0);
        for (seed, w) in &found {
            let floors: Vec<_> = Walked::places().filter_map(|(x, z)| Some((x, w.top(x, z)?, z))).filter(|(_, y, _)| *y < w.home.base - 14).collect();
            let on = floors.iter().filter(|f| w.been.contains(f)).count();
            let low = floors.iter().map(|f| w.home.base - f.1).max().unwrap_or(0);
            println!("seed {seed}: {} columns of crack, the lowest {low} down, {on} walked to", floors.len());
            deep += (low > 35) as usize;
            all += (on * 10 > floors.len() * 6) as usize;
        }
        assert!(deep >= 3 && all >= 4, "{deep} with deep cracks, {all} where most can be walked to");
    }

    #[test]
    fn most_mountains_can_be_walked_up_and_a_few_cannot() {
        let found: Vec<_> = std::thread::scope(|scope| {
            let jobs: Vec<_> = [7, 42, 99, 3, 1, 5].map(|seed| scope.spawn(move || (seed, climb(seed)))).into_iter().collect();
            jobs.into_iter().map(|j| j.join().unwrap()).collect()
        });
        for (seed, (kinds, walked)) in &found {
            println!("seed {seed}: {} of {} summits climbed, {} of {} odd ones, {walked:.2} of the high ground walked", kinds[0].1, kinds[0].0, kinds[1].1, kinds[1].0);
        }
        let all = |k: usize| found.iter().fold((0, 0), |a, (_, (f, _))| (a.0 + f[k].0, a.1 + f[k].1));
        let (usual, odd) = (all(0), all(1));
        assert!(usual.1 * 100 >= usual.0 * 85, "only {} of {} summits can be climbed", usual.1, usual.0);
        assert!(odd.0 >= found.len() && odd.1 * 2 < odd.0, "{} of {} odd summits can be climbed", odd.1, odd.0);
        assert!(usual.0 > odd.0, "{} odd summits to {} usual ones", odd.0, usual.0);
    }

    #[test]
    fn the_great_crystal_hangs_far_below_everything() {
        for seed in SEEDS {
            let g = torn(seed);
            let home = all(g.islands()).into_iter().find(|i| i.home).unwrap();
            let ground = grounds(g.islands(), &home, 3);
            let low = ground.iter().map(|g| g.bottom).min().unwrap();
            let rock = ground.iter().map(|g| g.rock).min().unwrap();
            assert!(rock - low > 60, "seed {seed}: it hangs {} below the rock", rock - low);
            // All of it is really there.
            let main = home.torn.as_ref().unwrap().shards[0];
            let c = whole(main.at, low + 6);
            let (chunk, i) = oc_core::split_block(c);
            assert!(matches!(g.generate(chunk).get(i), SKY_QUARTZ | AZURE_CRYSTAL), "seed {seed}: no crystal at {c}");
        }
    }

    #[test]
    fn you_wake_on_open_grass_with_hills_in_sight() {
        for seed in SEEDS {
            let g = torn(seed);
            let feet = g.find_spawn().floor().as_ivec3();
            let at = |p: IVec3| {
                let (c, i) = oc_core::split_block(p);
                g.generate(c).get(i)
            };
            assert_eq!(at(feet - IVec3::Y), GRASS, "seed {seed}");
            assert!((0..2).all(|y| !at(feet + IVec3::Y * y).def().solid), "seed {seed}: buried at {feet}");
            assert!((ISLAND_Y - 5..ISLAND_Y + 25).contains(&feet.y), "seed {seed}: {feet}");
            // Nothing to fall into a few steps away.
            let falls = (-5..=5).flat_map(|z| (-5..=5).map(move |x| IVec3::new(x, -5, z))).find(|d| (0..9).all(|y| !at(feet + *d + IVec3::Y * y).def().solid));
            assert!(falls.is_none(), "seed {seed}: a drop beside {feet}");
        }
    }

    #[test]
    fn blocks_stay_within_the_heights_told_of_them() {
        for seed in [7, 99] {
            let g = torn(seed);
            for (x, z) in (-6..=6).flat_map(|z| (-6..=6).map(move |x| (x, z))).filter(|(x, z)| (x + z * 2) % 5 == 0) {
                let col = ChunkPos::new(x, ISLAND_Y >> 5, z).column();
                let max = g.column_max_y(col);
                if max != i32::MIN {
                    let above = g.generate(col.chunk(max.div_euclid(CHUNK_SIZE) + 1));
                    assert!(above.palette().iter().all(|b| b.opacity() == 0), "blocks above {max} in {col:?}");
                }
                let under = g.islands().undersides(col);
                let low = under.iter().copied().min().unwrap();
                if low != i32::MAX {
                    let below = g.generate(col.chunk(low.div_euclid(CHUNK_SIZE) - 1));
                    assert!(below.palette().iter().all(|b| b.opacity() == 0), "blocks below {low} in {col:?}");
                }
            }
        }
    }

    #[test]
    fn pools_and_streams_are_held_in() {
        let mut wet = 0;
        for seed in [1, 7, 42] {
            let g = torn(seed);
            let mut made: FxHashMap<ChunkPos, BlockStorage> = Default::default();
            let mut at = |p: IVec3| {
                let (c, i) = oc_core::split_block(p);
                made.entry(c).or_insert_with(|| g.generate(c)).get(i)
            };
            let w = g.islands();
            for isle in all(w).iter().filter(|i| i.radius > 45.0 && i.center.length() < 450.0) {
                // Pools, and streams as far as the edge.
                let stream = |i: usize| (0..(isle.rivers[i].lip - 18.0) as i32 / 6).map(move |r| (isle.river_point(i, r as f64 * 6.0), 6.0, isle.base));
                let streams = (0..isle.rivers.len()).flat_map(stream);
                for (center, radius, level) in isle.lakes.iter().map(|l| (l.center, l.radius, l.level)).chain(streams) {
                    let r = radius as i32 + 6;
                    for (dx, dz) in (-r..=r).flat_map(|z| (-r..=r).map(move |x| (x, z))) {
                        for y in level - 9..=level {
                            let p = IVec3::new(center.x as i32 + dx, y, center.y as i32 + dz);
                            if !at(p).is_water() {
                                continue;
                            }
                            wet += 1;
                            for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::NEG_Y] {
                                let b = at(p + d);
                                assert!(// Where it steps down there's air over the lower water.
                                b.is_water() || b.def().solid || b == WATERFALL || at(p + d - IVec3::Y).is_water(), "seed {seed}: water runs out into {} at {}", b.def().name, p + d);
                            }
                        }
                    }
                }
            }
        }
        assert!(wet > 2000, "only {wet} cells of water");
    }

    #[test]
    fn home_has_what_the_first_ages_need() {
        for seed in [7, 42] {
            let g = torn(seed);
            let mut found: FxHashMap<BlockId, u32> = Default::default();
            for (y, z, x) in (26..34).flat_map(|y| (-8..8).flat_map(move |z| (-8..8).map(move |x| (y, z, x)))) {
                let b = g.generate(ChunkPos::new(x, y, z));
                (0..CHUNK_VOLUME).for_each(|i| *found.entry(b.get(i)).or_default() += 1);
            }
            let n = |b: BlockId| found.get(&b).copied().unwrap_or(0);
            for (b, least) in [(COAL_ORE, 1500), (IRON_ORE, 150), (REEDS, 20), (CLAY, 40), (LOG, 200), (SAND, 500), (TALL_GRASS, 150), (HARDWOOD_LOG, 20), (SKY_QUARTZ, 5000)] {
                assert!(n(b) >= least, "seed {seed}: only {} {}", n(b), b.def().name);
            }
            assert!(n(TALL_GRASS) < 4000, "seed {seed}: {} tufts of grass are too many", n(TALL_GRASS));
        }
    }

    #[test]
    fn from_afar_it_looks_like_itself() {
        let g = torn(7);
        for at in [IVec2::new(1, 1), IVec2::new(-3, 2)] {
            let s = g.islands().sketch(Layer::Islands, at, 1).unwrap();
            let (mut real_only, mut drawn_only, mut both) = (0, 0, 0);
            for cy in s.low.div_euclid(32)..=(s.low + s.layers()).div_euclid(32) {
                let chunk = g.generate(ChunkPos::new(at.x, cy, at.y));
                for (y, z, x) in (0..32).flat_map(|y| (0..32).flat_map(move |z| (0..32).map(move |x| (y, z, x)))) {
                    match (chunk.get(local_index(x, y, z)).is_opaque(), s.at(x, cy * 32 + y, z).is_opaque()) {
                        (true, true) => both += 1,
                        (true, false) => real_only += 1,
                        (false, true) => drawn_only += 1,
                        _ => {}
                    }
                }
            }
            // Caves can't be seen from there, and may be large.
            assert!(both > 10_000 && real_only * 50 < both && drawn_only * 3 < both * 2, "{at}: {both} alike, {real_only} missing, {drawn_only} too many");
        }
    }
}
