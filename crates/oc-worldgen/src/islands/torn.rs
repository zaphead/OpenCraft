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
use std::cmp::Reverse;
use std::collections::BinaryHeap;
use std::sync::OnceLock;

use super::shape::pile;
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
/// How far from home the last of its group may be.
const GROUP_REACH: f64 = 860.0;

/// Rock is worked out at points this far apart, and in straight lines between
/// them. It's also what gives cliffs their broad faces.
const NODE: i32 = 4;
const NODES: usize = 48;
/// The lowest of them, from an island's base.
const NODE_FOOT: i32 = -36;
const NODE_CACHE: usize = 2048;

#[derive(Clone, Debug)]
pub(super) struct Torn {
    /// The rounds it's made up of: where, from its middle, and how wide.
    lobes: Vec<(DVec2, f64)>,
    /// Above what level of noise there are hills, and sand.
    hilly: f64,
    sandy: f64,
    pub shards: Vec<Shard>,
    /// The middles of its odd hills, and how wide they are.
    odd: Vec<(DVec2, f64)>,
    /// Worked out when it's first come near.
    relief: Arc<OnceLock<Relief>>,
}

/// How high the hills of an island rise above its easy ground, at points
/// `NODE` apart.
#[derive(Clone, Debug, Default)]
struct Relief {
    lo: IVec2,
    wide: i32,
    /// The height, and how much of a cliff it is, 0 to 1.
    points: Vec<(f32, f32)>,
}

impl Relief {
    fn at(&self, p: DVec2) -> f64 {
        self.between(p, |v| v.0)
    }

    fn sheer(&self, p: DVec2) -> f64 {
        self.between(p, |v| v.1)
    }

    fn between(&self, p: DVec2, of: impl Fn(&(f32, f32)) -> f32) -> f64 {
        let q = p / NODE as f64 - self.lo.as_dvec2();
        let (c, f) = (q.floor().as_ivec2(), q - q.floor());
        let one = |x: i32, z: i32| {
            let inside = (0..self.wide).contains(&x) && z >= 0;
            if inside { self.points.get((z * self.wide + x) as usize).map_or(0.0, &of) as f64 } else { 0.0 }
        };
        lerp(lerp(one(c.x, c.y), one(c.x + 1, c.y), f.x), lerp(one(c.x, c.y + 1), one(c.x + 1, c.y + 1), f.x), f.y)
    }

    /// Brings points down until none is higher than another allows, by how far
    /// apart they are and how fast it may rise between them.
    fn settle(wide: i32, height: &mut [f32], slope: &[f32]) {
        let steps: Vec<(i32, i32, f32)> = (-2..=2i32)
            .flat_map(|z| (-2..=2i32).map(move |x| (x, z)))
            .filter(|(x, z)| x.abs() + z.abs() == 1 || x * z != 0 && x.abs() + z.abs() < 4)
            .map(|(x, z)| (x, z, ((x * x + z * z) as f32).sqrt() * NODE as f32))
            .collect();
        let key = |h: f32| Reverse((h * 256.0) as i64);
        let mut next: BinaryHeap<_> = (0..height.len()).map(|i| (key(height[i]), i)).collect();
        while let Some((at, i)) = next.pop() {
            if at != key(height[i]) {
                continue;
            }
            for (dx, dz, far) in &steps {
                let (x, z) = (i as i32 % wide + dx, i as i32 / wide + dz);
                if !(0..wide).contains(&x) || !(0..wide).contains(&z) {
                    continue;
                }
                let j = (z * wide + x) as usize;
                let most = height[i] + far * (slope[i] + slope[j]) * 0.5;
                if most < height[j] {
                    height[j] = most;
                    next.push((key(most), j));
                }
            }
        }
    }
}

/// A crystal hanging out of the rock.
#[derive(Clone, Copy, Debug)]
pub(super) struct Shard {
    at: DVec2,
    wide: f64,
    /// Height of its point.
    tip: f64,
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
#[derive(Clone, Copy)]
struct Line {
    key: (u64, i32, i32, i32),
    v: [f32; NODES],
}

/// The course of a stream: a point for each block of its length, from where
/// it rises, and half its width there.
#[derive(Clone, Debug)]
pub(super) struct Way {
    line: Vec<(DVec2, f64)>,
    lo: DVec2,
    hi: DVec2,
}

impl Way {
    /// Nothing asks about a stream from further off than this.
    const FAR: f64 = 40.0;
    const STRIDE: usize = 6;

    fn new(line: Vec<(DVec2, f64)>) -> Self {
        let lo = line.iter().fold(DVec2::MAX, |m, (p, _)| m.min(*p)) - Self::FAR;
        let hi = line.iter().fold(DVec2::MIN, |m, (p, _)| m.max(*p)) + Self::FAR;
        Self { line, lo, hi }
    }

    /// The place and half width so far along.
    pub fn at(&self, r: f64) -> (DVec2, f64) {
        let r = r.clamp(0.0, (self.line.len() - 1) as f64 - 1e-6);
        let (a, b) = (self.line[r as usize], self.line[r as usize + 1]);
        (a.0.lerp(b.0, r.fract()), lerp(a.1, b.1, r.fract()))
    }

    /// How far off a point is, and how far along it's nearest.
    pub fn nearest(&self, q: DVec2) -> Option<(f64, f64)> {
        if q.cmplt(self.lo).any() || q.cmpgt(self.hi).any() {
            return None;
        }
        let far = |i: usize| self.line[i].0.distance(q);
        let every = || (0..self.line.len()).step_by(Self::STRIDE);
        let about = every().map(far).fold(f64::MAX, f64::min);
        if about > Self::FAR + Self::STRIDE as f64 {
            return None;
        }
        let close = every().filter(|i| far(*i) <= about + Self::STRIDE as f64);
        let i = close.flat_map(|i| i.saturating_sub(Self::STRIDE)..(i + Self::STRIDE).min(self.line.len())).min_by(|a, b| far(*a).total_cmp(&far(*b)))?;
        // Between points, on one side or the other.
        let onto = |a: usize| {
            let (p, d) = (self.line[a].0, self.line[a + 1].0 - self.line[a].0);
            let t = ((q - p).dot(d) / d.length_squared()).clamp(0.0, 1.0);
            ((p + d * t).distance(q), a as f64 + t)
        };
        let sides = [i.checked_sub(1), (i + 1 < self.line.len()).then_some(i)];
        sides.into_iter().flatten().map(onto).min_by(|a, b| a.0.total_cmp(&b.0))
    }
}

thread_local! {
    static LINES: RefCell<Vec<Option<Box<Line>>>> = RefCell::new(vec![None; NODE_CACHE]);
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
        let broad = self.shape.noise2(p.x / (r * 0.8) + 3.0, p.y / (r * 0.8)) * r * 0.15 * calm;
        let mid = self.shape.noise2(p.x / 43.0, p.y / 43.0 + 9.0) * (r * 0.13).min(12.0);
        let fine = self.detail.noise2(p.x / 12.0, p.y / 12.0 + 60.0) * (r * 0.09).min(2.6);
        let bite = smoothstep(0.15, 0.75, self.shape.noise2(p.x / 66.0 + 70.0, p.y / 66.0)) * (r * 0.24).min(36.0) * calm;
        let crumbs = self.detail.noise2(p.x / 5.0, p.y / 5.0 - 60.0) * (r * 0.05).min(1.1);
        inside + broad + mid + fine + crumbs - bite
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

    fn hilliness(&self, p: DVec2) -> f64 {
        self.hills.fbm2(p.x / 185.0, p.y / 185.0, 3) + self.detail.noise2(p.x / 33.0, p.y / 33.0 + 77.0) * 0.1 + self.detail.noise2(p.x / 11.0, p.y / 11.0 + 97.0) * 0.03
    }

    fn sandiness(&self, p: DVec2) -> f64 {
        self.hills.fbm2(p.x / 150.0 + 200.0, p.y / 150.0, 2) + self.detail.noise2(p.x / 19.0 + 50.0, p.y / 19.0) * 0.13 + self.detail.noise2(p.x / 6.5 + 50.0, p.y / 6.5) * 0.06
    }

    fn lie(&self, torn: &Torn, p: DVec2) -> Lie {
        let hills = smoothstep(torn.hilly - 0.03, torn.hilly + 0.07, self.hilliness(p));
        let kind = if self.sandiness(p) > torn.sandy { Kind::Sands } else if hills > 0.5 { Kind::Hills } else { Kind::Plains };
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
        let roll = (self.hills.fbm2(p.x / 120.0 + 40.0, p.y / 120.0, 2) * 6.0 + 2.5).max(0.0);
        let fine = self.detail.fbm2(p.x / 34.0, p.y / 34.0, 3) * 1.1;
        (isle.base as f64 + 1.5 + roll * inland + fine, Zone { kind: lie.kind, own: 1.0 }, 1.0)
    }

    // -- rock -----------------------------------------------------------------------

    /// How solid the rock is up a line of points, about -1 to 1.
    fn line(&self, gx: i32, gz: i32, base: i32) -> [f32; NODES] {
        let key = (self.seed, gx, gz, base);
        let slot = hash2(base as u64, gx, gz) as usize % NODE_CACHE;
        LINES.with_borrow_mut(|lines| {
            if let Some(l) = lines[slot].as_ref().filter(|l| l.key == key) {
                return l.v;
            }
            let (x, z) = ((gx * NODE) as f64, (gz * NODE) as f64);
            let v = std::array::from_fn(|i| {
                let y = (base + NODE_FOOT + i as i32 * NODE) as f64;
                let at = |n: &Simplex, wide: f64, high: f64, off: f64| n.noise3(x / wide + off, y / high, z / wide - off);
                let pick = smoothstep(-0.22, 0.22, at(&self.shape, 58.0, 120.0, 20.0) + HILLS.ragged);
                let smooth = if pick < 1.0 { at(&self.ridge, 84.0, 44.0, 0.0) * 0.65 + at(&self.ridge, 42.0, 24.0, 7.0) * 0.35 } else { 0.0 };
                let rough = if pick > 0.0 {
                    at(&self.ridge, 60.0, 30.0, 31.0) * 0.52 + at(&self.ridge, 29.0, 17.0, 43.0) * 0.34 + at(&self.ridge, 14.0, 11.0, 55.0) * 0.14
                } else {
                    0.0
                };
                lerp(smooth, rough, pick) as f32
            });
            lines[slot] = Some(Box::new(Line { key, v }));
            v
        })
    }

    /// How tall the hills round a place may be.
    fn tall(&self, isle: &Isle, p: DVec2) -> f64 {
        let n = self.hills.noise2(p.x / 145.0 + 300.0, p.y / 145.0) * 0.5 + 0.5;
        let [small, usual, giant] = HILLS.tall;
        let tall = lerp(lerp(small, usual, smoothstep(0.2, 0.5, n)), giant, smoothstep(0.76, 0.96, n));
        tall.min(isle.radius * 0.5)
    }

    /// How high the hills are all over an island: as tall as they like, but
    /// never higher than the easiest way up from their foot allows. One side
    /// of them is cliffs, and from the other the brow can be walked up to.
    fn relief(&self, isle: &Isle, torn: &Torn) -> Relief {
        let reach = (isle.radius * 1.36 / NODE as f64).ceil() as i32 + 2;
        let wide = reach * 2 + 1;
        let lo = (isle.center / NODE as f64).floor().as_ivec2() - reach;
        let place = |i: usize| ((lo + IVec2::new(i as i32 % wide, i as i32 / wide)) * NODE).as_dvec2();
        let n = (wide * wide) as usize;
        let hill = |p: DVec2| {
            // Here a hill runs right out to the edge, there it stops short.
            let brink = || if self.shape.noise2(p.x / 88.0, p.y / 88.0 + 260.0) > -0.1 { f64::MIN } else { 5.0 };
            self.hilliness(p) > torn.hilly && self.shore(isle, torn, p) > brink() && self.dry(isle, p, 0.5) > 0.5
        };
        let mut inside: Vec<f32> = (0..n).map(|i| if hill(place(i)) { 1e6 } else { 0.0 }).collect();
        if inside.iter().all(|d| *d == 0.0) {
            return Relief { lo, wide, points: vec![(0.0, 0.0); n] };
        }
        Relief::settle(wide, &mut inside, &vec![1.0; n]);
        let near = |i: usize, dx: i32, dz: i32| (i as i32 + dx + dz * wide) as usize;
        let (mut height, mut slope, mut side) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
        for i in 0..n {
            let p = place(i);
            // Some of the way up is easier than the rest.
            slope[i] = (HILLS.slope[0] + 0.16 * self.detail.noise2(p.x / 27.0 + 210.0, p.y / 27.0)) as f32;
            if inside[i] > 0.0 {
                height[i] = self.tall(isle, p) as f32;
                // Hills round about have their cliffs on the same side.
                let at = |dx: i32, dz: i32| inside.get(near(i, dx, dz)).copied().unwrap_or(0.0) as f64;
                let out = DVec2::new(at(-2, 0) - at(2, 0), at(0, -2) - at(0, 2)).normalize_or_zero();
                let facing = DVec2::from_angle(self.shape.noise2(p.x / 290.0 + 730.0, p.y / 290.0) * TAU);
                side[i] = smoothstep(-0.42, -0.17, out.dot(facing) + 0.45 * self.shape.noise2(p.x / 48.0 + 410.0, p.y / 48.0));
            }
        }
        // Hills are only walked up from the foot of their gentle sides.
        for i in (0..n).filter(|i| inside[*i] == 0.0) {
            let around = || (-1..=1).flat_map(|z| (-1..=1).map(move |x| (x, z))).map(|(x, z)| near(i, x, z)).filter(|j| inside.get(*j).is_some_and(|d| *d > 0.0));
            if around().next().is_none() || around().any(|j| side[j] > 0.5) {
                height[i] = f32::MAX;
            }
        }
        Relief::settle(wide, &mut height, &slope);
        // That's the ground to walk on. The cliffs are cut out of its sides.
        let mut sheer = vec![0.0; n];
        for i in 0..n {
            // How far this is behind the brow, had the face gone on up.
            let behind = (inside[i] as f64 * HILLS.slope[1] - height[i] as f64) / HILLS.slope[1];
            height[i] = height[i].min(inside[i] * HILLS.slope[1] as f32);
            sheer[i] = (side[i] * smoothstep(4.0, 0.0, behind)) as f32;
        }
        Relief { lo, wide, points: height.into_iter().zip(sheer).collect() }
    }

    /// Whether hills are the odd kind here, 0 to 1: all spires, arches and
    /// overhangs, with no way up but to dig or build one.
    fn oddness(&self, torn: &Torn, p: DVec2) -> f64 {
        let near = |(c, wide): &(DVec2, f64)| p.distance_squared(*c) < (wide + 12.0).powi(2);
        torn.odd.iter().filter(|o| near(o)).map(|(c, wide)| smoothstep(*wide, wide - 9.0, p.distance(*c) + self.shape.noise2(p.x / 21.0, p.y / 21.0 + 90.0) * 9.0)).fold(0.0, f64::max)
    }

    /// Where an island's few odd hills are.
    fn odd_hills(&self, isle: &Isle, torn: &Torn) -> Vec<(DVec2, f64)> {
        let u = |k: u64| unit(splitmix64(isle.id ^ splitmix64(k + 5000)));
        let many = if isle.home { 2 } else if isle.radius > 80.0 { (u(0) * 2.0) as usize } else { 0 };
        let mut odd: Vec<(DVec2, f64)> = Vec::new();
        for i in 0..200 {
            let p = isle.center + polar(u(1 + i) * TAU, isle.radius * u(300 + i).sqrt());
            let fits = self.hilliness(p) > torn.hilly + 0.06 && self.shore(isle, torn, p) > 12.0 && self.dry(isle, p, 6.0) > 0.9;
            if odd.len() < many && fits && odd.iter().all(|(c, _)| c.distance(p) > 120.0) {
                odd.push((p, lerp(30.0, 44.0, u(600 + i))));
            }
        }
        odd
    }

    /// How deep a crack through the land is here, in blocks, and whether rock
    /// still spans it.
    fn cleft(&self, isle: &Isle, p: DVec2) -> Option<(f64, bool)> {
        if isle.radius < 60.0 || self.shape.noise2(p.x / 230.0 + 120.0, p.y / 230.0) < 0.3 {
            return None;
        }
        let n = self.hills.noise2(p.x / 135.0 - 90.0, p.y / 135.0).abs();
        // It zigzags, gapes here, and all but closes there.
        let n = n + self.detail.noise2(p.x / 15.0, p.y / 15.0 - 20.0) * 0.03 + self.detail.noise2(p.x / 5.0, p.y / 5.0 - 40.0) * 0.012;
        let wide = 0.05 + 0.055 * self.shape.noise2(p.x / 37.0 + 140.0, p.y / 37.0);
        (n < wide).then(|| (12.0 + 18.0 * smoothstep(wide, wide - 0.035, n), self.detail.noise2(p.x / 24.0 + 15.0, p.y / 24.0) > 0.5))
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
        let cleft = self.cleft(isle, p).filter(|_| !holds);
        // Cliffs are where rock leans out and hollows are; elsewhere it's
        // ground to walk on, a little uneven.
        let hills = torn.relief.get_or_init(|| self.relief(isle, torn));
        let sheer = hills.sheer(p);
        let past = self.hilliness(p) - torn.hilly;
        let odd = self.oddness(torn, p);
        let spire = if odd > 0.0 { self.tall(isle, p).max(34.0) * 1.15 * land.wild } else { 0.0 };
        let relief = |p: DVec2| hills.at(p) * land.wild;
        let here = relief(p + DVec2::new(self.detail.noise2(p.x / 9.0, p.y / 9.0 + 310.0), self.detail.noise2(p.x / 9.0 + 310.0, p.y / 9.0)) * lerp(0.7, 1.5, sheer));
        // Which way is up, and how far a cliff's face wanders that way.
        let up = |d: DVec2| relief(p + d * 6.0) - relief(p - d * 6.0);
        let into = if sheer > 0.0 { DVec2::new(up(DVec2::X), up(DVec2::Y)) } else { DVec2::ZERO };
        let into = into.normalize_or_zero() * WANDER * sheer;
        let most = if sheer > 0.0 { here.max(relief(p + into)).max(relief(p - into)).max(relief(p + into * 0.5)) } else { here };
        let most = most.max(spire);
        if most < 1.0 && cleft.is_none() {
            return (floor, NO_GAPS);
        }
        let foot = isle.base + NODE_FOOT;
        let hi = (h + most * 1.1 + 16.0).min((foot + (NODES as i32 - 1) * NODE - 1) as f64) as i32;
        let lo = floor - if cleft.is_some() { 31 } else { (most * 0.15) as i32 + 2 };
        let (x, z) = (p.x.floor() as i32, p.y.floor() as i32);
        let (gx, gz) = (x.div_euclid(NODE), z.div_euclid(NODE));
        let (fx, fz) = (x.rem_euclid(NODE) as f32 / NODE as f32, z.rem_euclid(NODE) as f32 / NODE as f32);
        let n: [f32; NODES] = if most < 1.0 || sheer <= 0.0 && odd <= 0.0 {
            [0.0; NODES]
        } else {
            let (a, b, c, d) = (self.line(gx, gz, isle.base), self.line(gx + 1, gz, isle.base), self.line(gx, gz + 1, isle.base), self.line(gx + 1, gz + 1, isle.base));
            std::array::from_fn(|i| (a[i] * (1.0 - fx) + b[i] * fx) * (1.0 - fz) + (c[i] * (1.0 - fx) + d[i] * fx) * fz)
        };
        // The odd ones have a body that wanders this way and that with height.
        let body = if odd > 0.0 { self.hills.fbm2(p.x / 86.0 + 610.0, p.y / 86.0, 2) } else { 0.0 };
        let lean = (4.0 + spire * 0.2).min(15.0);
        // Ledges: rock gives way quickly just above certain heights, and
        // hardly at all between them.
        let ledge = HILLS.ledges * sheer.max(odd) * smoothstep(-0.35, 0.3, self.detail.noise2(p.x / 80.0 + 33.0, p.y / 80.0));
        let shift = self.hills.noise2(p.x / 170.0, p.y / 170.0 + 500.0) * 2.0;
        let k = TAU / HILLS.storey;
        let (mut top, mut gaps) = pile(hi, lo, |y| {
            if let Some((deep, spanned)) = cleft
                && (y as f64) > h - deep
                && !(spanned && (floor - 4..=floor).contains(&y))
            {
                return false;
            }
            let up = y as f64 - h;
            if most < 1.0 || holds && up <= 0.0 {
                return up <= 0.0;
            }
            let i = (y - foot) as usize;
            let (i, f) = (i / NODE as usize, (i % NODE as usize) as f32 / NODE as f32);
            let n = (n[i] * (1.0 - f) + n[i + 1] * f) as f64;
            let up = if up < 0.0 { up * 4.0 } else { up + ledge * ((up * k + shift).sin() + 1.0) / k };
            let rock = if sheer > 0.0 {
                // The brow of a cliff is level with the land behind it, never
                // a wall in front of it.
                let t = (n * 1.7).clamp(-1.0, 1.0);
                let face = relief(p + into * t) - (HILLS.slope[0] + 0.1) * WANDER * sheer * t.max(0.0) - n.abs() * 4.0 * sheer;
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
        let rough = self.under.fbm2(p.x / 38.0, p.y / 38.0, 3) * 20.0 + self.under.noise2(p.x / 9.0, p.y / 9.0) * 5.0;
        let points = self.under.noise2(p.x / 24.0 + 90.0, p.y / 24.0).max(0.0).powi(2) * 44.0;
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
        let (top, gaps) = self.rise(isle, torn, p, &land);
        let foot = gaps.iter().filter(|g| g.0 <= g.1).map(|g| g.0).min().unwrap_or(i32::MAX).min(top).min(land.height.floor() as i32);
        let thick = self.root(isle, p, edge).max(if river.is_some() || land.water.is_some() { 9.0 } else { 3.0 });
        let rock = foot.min(isle.base + 2) - thick as i32;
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

    fn torn_isle(&self, id: u64, center: DVec2, radius: f64, base: f64, home: bool) -> Isle {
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
            base: base.round() as i32,
            kind: Kind::Plains,
            home,
            great: radius >= 45.0,
            form: Form::Whole,
            turn: u(5) * TAU,
            variant: 0,
            taper: lerp(0.45, 1.5, u(6)),
            sides: Vec::new(),
            hall: None,
            hang: 0,
            lodes: Vec::new(),
            source: center,
            valley: 8.0,
            rivers: Vec::new(),
            lakes: Vec::new(),
            mouths: Vec::new(),
            torn: Some(Torn { lobes, hilly: f64::MAX, sandy: f64::MAX, shards: Vec::new(), odd: Vec::new(), relief: Default::default() }),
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

    /// Everything about an island that depends on where it has ended up.
    fn settle(&self, isle: &mut Isle) {
        let id = isle.id;
        let u = |k: u64| unit(splitmix64(id ^ splitmix64(k)));
        let r = isle.radius;
        let hills = match u(30) {
            _ if isle.home => HOME_HILLS,
            k if r < 60.0 => if k < 0.55 { 0.0 } else if k < 0.7 { 1.0 } else { 0.4 },
            k => 0.12 + 0.32 * k,
        };
        let sand = match u(31) {
            _ if isle.home => HOME_SAND,
            k if k < 0.13 => 1.0,
            k if k < 0.55 => 0.0,
            k => (k - 0.5) * 0.5,
        };
        let (hilly, sandy) = (self.share(isle, hills, |p| self.hilliness(p)), self.share(isle, sand, |p| self.sandiness(p)));
        let keel = isle.center + polar(u(32) * TAU, r * 0.12);
        let deep = isle.base as f64 - isle.depth();
        let mut shards = Vec::new();
        if isle.home {
            shards.push(Shard { at: keel, wide: 27.0, tip: deep - 150.0 });
        } else if r > 26.0 {
            shards.push(Shard { at: keel, wide: (r * 0.06).clamp(2.5, 8.0), tip: deep - r * lerp(0.1, 0.4, u(33)) });
        }
        // Smaller ones about it.
        for i in 0..if isle.home { 9 } else { (r / 40.0) as u64 } {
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
        if isle.radius < 95.0 || !isle.home && u(0) < 0.4 {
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
        let half_width = lerp(1.5, 2.4, u(500));
        let found = starts.into_iter().take(5).find_map(|start| {
            // The way that crosses the least hills, but isn't over at once.
            let way = |a: f64| {
                let mut r = 0.0;
                while edge(start + polar(a, r)) > 8.0 && r < isle.radius * 2.0 {
                    r += 1.0;
                }
                let through = (0..r as i32 / 6).map(|i| self.lie(&torn, start + polar(a, i as f64 * 6.0)).hills).sum::<f64>();
                (r > POOL_EDGE + 26.0).then_some((a, through * 6.0 + (r - 95.0).abs() * 0.5))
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
        for s in 0..900 {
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
            let look = |a: f64| self.hilliness(start + at + polar(heading + turn + a, 9.0));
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
        let many = if isle.home { 5 } else if isle.radius < 34.0 { 0 } else { (isle.radius / 45.0 + u(0)) as u64 };
        for n in 0..many {
            let r = lerp(6.0, 16.0, u(10 + n).powf(1.3)).min(isle.radius * 0.2);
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

    /// Home and what came up with it.
    pub(super) fn torn_group(&self) -> Group {
        let seed = splitmix64(self.seed ^ 0x7042);
        let mut isles: Vec<Isle> = vec![self.torn_isle(seed, DVec2::ZERO, HOME_RADIUS, ISLAND_Y as f64, true)];
        let mut edges = vec![self.edge_of(&isles[0])];
        let sizes = |n: u64, k: f64| match n {
            0 => 225.0 + 45.0 * k,
            1 => 120.0 + 45.0 * k,
            2 => 85.0 + 30.0 * k,
            3..8 => 46.0 + 34.0 * k,
            8..18 => 20.0 + 24.0 * k,
            _ => 5.0 + 13.0 * k * k,
        };
        for n in 0..70u64 {
            for i in 0..50u64 {
                let h = splitmix64(seed ^ splitmix64(n * 64 + i + 1));
                let u = |k: u64| unit(splitmix64(h ^ splitmix64(k)));
                let radius = sizes(n, u(1));
                // The small ones lie off any of the others, the big off big.
                let near = if n < 3 { 0 } else { (u(2) * isles.len() as f64) as usize };
                let from = &isles[near];
                let gap = match u(3) {
                    k if k < 0.7 => 7.0 + 18.0 * u(4),
                    k if k < 0.93 => 25.0 + 35.0 * u(4),
                    _ => 60.0 + 70.0 * u(4),
                };
                let angle = u(5) * TAU;
                let edge = self.torn_rim(from, from.torn.as_ref().unwrap(), angle);
                let mut isle = self.torn_isle(h, from.center + polar(angle, edge + gap + radius * 0.8), radius, 0.0, false);
                // Its outline depends on where it is, so it takes a few tries
                // to put it where it's meant to be.
                for _ in 0..3 {
                    let back = self.torn_rim(&isle, isle.torn.as_ref().unwrap(), angle + TAU / 2.0);
                    isle.center = from.center + polar(angle, edge + gap + back);
                }
                isle.source = isle.center;
                if isle.center.length() + radius > GROUP_REACH || !self.is_clear(&isle, &isles, &edges, 6.0) {
                    continue;
                }
                // Lower the bigger it is, so that home looks over all of it,
                // and in waves with distance.
                let out = isle.center.length() / GROUP_REACH;
                let wave = self.shape.noise2(isle.center.x / 270.0, isle.center.y / 270.0 + 800.0);
                let own = 9.0 + radius * 0.27 + out * 55.0 + wave * 30.0 * out.sqrt();
                let beside = if radius < 20.0 { (ISLAND_Y - from.base) as f64 + (u(6) - 0.4) * 16.0 } else { own };
                isle.base = ISLAND_Y - beside.max(7.0 + radius * 0.2) as i32;
                edges.push(self.edge_of(&isle));
                isles.push(isle);
                break;
            }
        }
        for i in &mut isles {
            self.settle(i);
        }
        let drafts = self.torn_drafts(&isles);
        for i in &mut isles {
            i.hall = self.find_hall(i);
            i.mouths = self.mouths(i);
            i.lodes = self.find_lodes(i);
        }
        Group { isles: isles.into_iter().map(Arc::new).collect(), drafts }
    }

    /// Points along an island's edge, a few blocks from each other.
    fn edge_of(&self, isle: &Isle) -> Vec<DVec2> {
        let torn = isle.torn.as_ref().expect("a torn island");
        let n = 24.0 + isle.radius * 1.8;
        (0..n as i32).map(|i| i as f64 * TAU / n).map(|a| isle.center + polar(a, self.torn_rim(isle, torn, a))).collect()
    }

    /// Whether an island has at least so much air between it and those
    /// already there, whose edges are given.
    fn is_clear(&self, isle: &Isle, others: &[Isle], edges: &[Vec<DVec2>], air: f64) -> bool {
        let near = |o: &Isle| isle.center.distance(o.center) < (isle.radius + o.radius) * 1.36 + air;
        if !others.iter().any(near) {
            return true;
        }
        let mine = self.edge_of(isle);
        let reach = isle.radius * 1.36 + air;
        others.iter().zip(edges).filter(|(o, _)| near(o)).all(|(o, edge)| {
            let torn = o.torn.as_ref().expect("a torn island");
            mine.iter().all(|p| self.shore(o, torn, *p) < 0.0)
                && edge.iter().filter(|p| p.distance(isle.center) < reach).all(|p| mine.iter().all(|q| p.distance_squared(*q) > air * air))
        })
    }

    /// Rising air beside the bigger islands below home, to get back up on.
    fn torn_drafts(&self, isles: &[Isle]) -> Vec<Updraft> {
        let home = &isles[0];
        let rim = |i: &Isle, a: f64| self.torn_rim(i, i.torn.as_ref().unwrap(), a);
        let mut out: Vec<Updraft> = Vec::new();
        for isle in isles.iter().skip(1).filter(|i| i.great && home.base - i.base > 16) {
            let to = home.center - isle.center;
            let ahead = to.y.atan2(to.x);
            let spot = (0..20).find_map(|i| {
                let a = ahead + 0.12 * ((i + 1) / 2) as f64 * if i % 2 == 0 { 1.0 } else { -1.0 };
                let c = isle.center + polar(a, rim(isle, a) + DRAFT_RADIUS + 5.0);
                let clear = isles.iter().all(|o| c.distance(o.center) > o.radius * 1.36 + DRAFT_RADIUS || self.shore(o, o.torn.as_ref().unwrap(), c) < -DRAFT_RADIUS - 2.0);
                let dry = isle.rivers.is_empty() || isle.river_point(0, isle.rivers[0].lip).distance(c) > 24.0;
                (clear && dry && out.iter().all(|d| d.center.distance(c) > 40.0)).then_some(c)
            });
            let Some(center) = spot else { continue };
            let back = center - home.center;
            let away = (back.length() - rim(home, back.y.atan2(back.x))).max(0.0);
            if away < DRAFT_ACROSS {
                out.push(Updraft { center, to: home.center, low: isle.base - 50, high: home.base + 45 + (away * DRAFT_RISE) as i32 });
            }
        }
        out
    }

    /// Open, level ground well inside home, where hills are in sight and there's
    /// no crack to walk into.
    pub(super) fn torn_spawn(&self, home: &Isle, torn: &Torn, solid_top: impl Fn(i32, i32, i32) -> (i32, BlockId)) -> Option<DVec3> {
        let good = (0..500).map(|i| home.center + polar(i as f64 * 2.4, (i as f64).sqrt() * 5.5)).filter(|p| {
            self.lie(torn, *p).kind == Kind::Plains && self.hills_round(torn, *p, 9.0) < 0.05 && self.shore(home, torn, *p) > 45.0
        });
        let whole_ground = |p: &DVec2| (0..32).all(|i| self.cleft(home, *p + polar(i as f64 * TAU / 16.0, if i < 16 { 6.0 } else { 12.0 })).is_none());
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

    fn all(w: &Islands) -> Vec<Arc<Isle>> {
        w.isles_in(DVec2::splat(-1500.0), DVec2::splat(1500.0))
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
            // And then nothing.
            assert!(isles.iter().all(|i| i.center.length() + i.radius <= GROUP_REACH));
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

    /// Walks and jumps, a block up at a time, from the open ground of home to
    /// everywhere that can be reached so. Tells how many summits there are and
    /// how many were reached, of ordinary hills and of odd ones, and the share
    /// of high ground that was.
    fn climb(seed: u64) -> ([(usize, usize); 2], f64) {
        let g = torn(seed);
        let w = g.islands();
        let home = all(w).into_iter().find(|i| i.home).unwrap();
        let shape = home.torn.as_ref().unwrap();
        let reach = 280;
        let wide = reach * 2 + 1;
        let index = |x: i32, z: i32| ((z + reach) * wide + x + reach) as usize;
        let rows: Vec<i32> = (-reach..=reach).collect();
        // Every height to stand at in each column, the highest first.
        let stands: Vec<Vec<i32>> = std::thread::scope(|scope| {
            let part = |zs: &[i32]| {
                let stand = |x: i32, z: i32| {
                    let g = w.torn_ground(&home, shape, 0, middle(home.center.x as i32 + x, home.center.y as i32 + z));
                    let floors = |g: Ground| std::iter::once(g.top).chain(g.gaps.into_iter().filter(|p| p.0 + 1 < p.1).map(|p| p.0 - 1)).collect();
                    g.map_or(Vec::new(), floors)
                };
                zs.iter().flat_map(|z| (-reach..=reach).map(move |x| stand(x, *z))).collect::<Vec<_>>()
            };
            let jobs: Vec<_> = rows.chunks(wide as usize / 4 + 1).map(|zs| scope.spawn(move || part(zs))).collect();
            jobs.into_iter().flat_map(|j| j.join().unwrap()).collect()
        });
        let top = |x: i32, z: i32| stands[index(x, z)].first().copied();
        let mut been: FxHashSet<(i32, i32, i32)> = Default::default();
        let mut next: Vec<(i32, i32, i32)> = Vec::new();
        for (x, z) in rows.iter().flat_map(|z| rows.iter().map(move |x| (*x, *z))) {
            let open = w.lie(shape, home.center + DVec2::new(x as f64, z as f64)).hills <= 0.0;
            if let Some(y) = top(x, z).filter(|y| open && *y < home.base + 9) {
                been.insert((x, y, z));
                next.push((x, y, z));
            }
        }
        while let Some((x, y, z)) = next.pop() {
            for (nx, nz) in [(x + 1, z), (x - 1, z), (x, z + 1), (x, z - 1)] {
                if nx.abs() > reach || nz.abs() > reach {
                    continue;
                }
                for ny in stands[index(nx, nz)].iter().copied().filter(|ny| (y - 3..=y + 1).contains(ny)) {
                    if been.insert((nx, ny, nz)) {
                        next.push((nx, ny, nz));
                    }
                }
            }
        }
        let near = |x: i32, z: i32, r: i32| (-r..=r).flat_map(move |b| (-r..=r).map(move |a| (x + a, z + b))).filter(|(x, z)| x.abs() <= reach && z.abs() <= reach);
        let (mut summits, mut high, mut walked): (Vec<(i32, i32)>, _, _) = (Vec::new(), 0, 0);
        let mut kinds = [(0, 0); 2];
        for (x, z) in rows.iter().flat_map(|z| rows.iter().map(move |x| (*x, *z))) {
            let Some(y) = top(x, z).filter(|y| *y >= home.base + 14) else { continue };
            high += 1;
            walked += been.contains(&(x, y, z)) as i32;
            if near(x, z, 14).all(|(a, b)| top(a, b).is_none_or(|t| t <= y)) && summits.iter().all(|s| (s.0 - x).abs().max((s.1 - z).abs()) > 14) {
                summits.push((x, z));
                let up = near(x, z, 5).any(|(a, b)| top(a, b).is_some_and(|t| t > y - 4 && been.contains(&(a, t, b)))) as usize;
                let odd = near(x, z, 8).any(|(a, b)| w.oddness(shape, home.center + DVec2::new(a as f64, b as f64)) > 0.0) as usize;
                kinds[odd].0 += 1;
                kinds[odd].1 += up;
            }
        }
        (kinds, walked as f64 / high.max(1) as f64)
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
            assert!(both > 10_000 && real_only * 50 < both && drawn_only * 2 < both, "{at}: {both} alike, {real_only} missing, {drawn_only} too many");
        }
    }
}
