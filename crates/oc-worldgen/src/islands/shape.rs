//! The shape of the land: an island's plan, the country on it, and the
//! cliffs, tables, pillars and hollows that make each kind its own.
//!
//! Gentle ground comes from smooth noise. Everything dramatic is a figure of
//! its own (a table of rock, a hill like a mushroom, a horn) laid on top.

use super::*;

/// An island's plan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Form {
    Whole,
    /// A bay bitten out of one side.
    Bay,
    /// A hole through the middle, with an islet in it, held by bridges.
    Ring,
    /// Cut in two by a chasm, with bridges of rock across it.
    Split,
}

/// Where the country of the next island over begins to take hold.
#[derive(Clone, Copy, Debug)]
pub(super) struct Side {
    pub dir: DVec2,
    pub kind: Kind,
    /// How far out it starts, as a share of the radius.
    pub from: f64,
}

/// The kind of country at a point, and how far it's come into its own: 0
/// where it meets another, 1 well inside.
#[derive(Clone, Copy, Debug)]
pub(super) struct Zone {
    pub kind: Kind,
    pub own: f64,
}

/// Air between the pieces of rock in a column, both ends included; nothing
/// where the first is above the second.
pub(crate) type Gaps = [(i32, i32); 3];
pub(crate) const NO_GAPS: Gaps = [(1, 0); 3];

/// The rock of a column from `hi` down to `lo`, under which all is solid:
/// its top, and the gaps in it. Slivers are left out.
pub(crate) fn pile(hi: i32, lo: i32, solid: impl Fn(i32) -> bool) -> (i32, Gaps) {
    let (mut gaps, mut n) = (NO_GAPS, 0);
    let mut top: Option<i32> = None;
    // Top of the piece being gone through, or of the gap.
    let (mut piece, mut gap) = (0, None);
    for y in (lo..=hi).rev() {
        let here = solid(y);
        match (here, top, gap) {
            (true, None, _) => (top, piece) = (Some(y), y),
            (true, Some(_), Some(g)) => {
                gaps[n] = (y + 1, g);
                n += 1;
                (piece, gap) = (y, None);
            }
            (false, Some(_), None) => {
                if piece - y >= 3 {
                    if n < gaps.len() {
                        gap = Some(y);
                    }
                } else if n == 0 {
                    top = None;
                } else {
                    n -= 1;
                    gap = Some(gaps[n].1);
                    gaps[n] = NO_GAPS[0];
                }
            }
            _ => {}
        }
    }
    if let Some(g) = gap {
        gaps[n] = (lo, g);
    }
    (top.unwrap_or(lo - 1), gaps)
}

/// How far a point is from the nearest hole through its island; over one,
/// how far along a bridge it is, from 0 at the middle to 1 at the ends.
struct Brink {
    edge: f64,
    bridge: Option<f64>,
}

const BRIDGE_HALF: f64 = 3.4;
/// Side of the cells that hold one hill shaped like a mushroom, and one heap
/// of cloud.
const CAP_CELL: f64 = 46.0;
const PUFF_CELL: f64 = 30.0;
/// Side of the plates a desert is cut into by its canyons.
const TABLE: f64 = 62.0;

impl Form {
    pub fn pick(kind: Kind, radius: f64, roll: f64) -> Form {
        use Form::*;
        if radius < 90.0 {
            return if roll < 0.35 { Bay } else { Whole };
        }
        let of = match kind {
            Kind::Meadow | Kind::Plains | Kind::Hills | Kind::Sands => [Whole, Whole, Bay],
            Kind::Wildwood => [Split, Whole, Bay],
            Kind::Amberwood => [Whole, Bay, Bay],
            Kind::Mesa => [Split, Ring, Whole],
            Kind::Frostpeaks => [Whole, Bay, Whole],
            Kind::Toadstool => [Ring, Bay, Whole],
            Kind::Crystal => [Ring, Split, Whole],
            Kind::Cloud => [Ring, Bay, Split],
        };
        of[(roll * 3.0) as usize % 3]
    }
}

impl Islands {
    /// How far out an island reaches in a direction.
    pub(super) fn rim(&self, isle: &Isle, angle: f64) -> f64 {
        if let Some(torn) = &isle.torn {
            return self.torn_rim(isle, torn, angle);
        }
        let (s, c) = angle.sin_cos();
        let o = (isle.id % 1009) as f64 * 1.7;
        let broad = self.shape.noise2(c * 0.9 + o, s * 0.9 - o);
        let fine = self.shape.noise2(c * 2.6 - o, s * 2.6 + o);
        // Home is rounder: there has to be room for everything on it.
        let k = if isle.home { 0.45 } else { 1.0 };
        let (swell, ripple, stretch) = isle.kind.outline();
        let long = if stretch > 0.0 { (2.0 * (angle - o)).cos() * stretch } else { 0.0 };
        let mut out = 1.0 + (broad * swell + fine * ripple + long) * k;
        if isle.form == Form::Bay {
            let off = (angle - isle.turn + TAU * 1.5).rem_euclid(TAU) - TAU / 2.0;
            out *= 1.0 - 0.66 * (1.0 - smoothstep(0.22, 0.62, off.abs()));
        }
        isle.radius * out
    }

    fn brink(&self, isle: &Isle, p: DVec2) -> Brink {
        let (q, r) = (p - isle.center, isle.radius);
        let open = |edge: f64, across: f64, along: f64| {
            if across < BRIDGE_HALF { Brink { edge: BRIDGE_HALF - across, bridge: Some(along.min(1.0)) } } else { Brink { edge, bridge: None } }
        };
        match isle.form {
            Form::Whole | Form::Bay => Brink { edge: f64::MAX, bridge: None },
            Form::Ring => {
                let ragged = self.shape.noise2(p.x / (r * 0.3), p.y / (r * 0.3)) * 0.05 * r;
                let (d, inner, outer) = (q.length() + ragged, r * 0.13, r * 0.34);
                if d <= inner || d >= outer {
                    return Brink { edge: (inner - d).max(d - outer), bridge: None };
                }
                let across = (0..3)
                    .map(|i| DVec2::from_angle(isle.turn + i as f64 * TAU / 3.0))
                    .filter(|dir| q.dot(*dir) > 0.0)
                    .map(|dir| q.perp_dot(dir).abs())
                    .fold(f64::MAX, f64::min);
                open((inner - d).max(d - outer), across, (2.0 * (d - inner) / (outer - inner) - 1.0).abs())
            }
            Form::Split => {
                let dir = DVec2::from_angle(isle.turn);
                let (along, off) = (q.dot(dir), q.perp_dot(dir) - r * 0.27);
                let off = off + self.shape.noise2(along / 70.0, isle.turn * 9.0) * 0.11 * r;
                let half = 9.0 + 5.0 * self.shape.noise2(along / 45.0, isle.turn * 5.0 + 40.0);
                let edge = off.abs() - half;
                if edge > 0.0 {
                    return Brink { edge, bridge: None };
                }
                let across = [-0.5, 0.08, 0.55].iter().map(|k| (along - k * r).abs()).fold(f64::MAX, f64::min);
                open(edge, across, off.abs() / half)
            }
        }
    }

    /// The country at a point. Towards a neighbour it gives way to theirs,
    /// first in patches and then altogether.
    pub(super) fn zone(&self, isle: &Isle, p: DVec2) -> Zone {
        if let Some(torn) = &isle.torn {
            return self.torn_zone(torn, p);
        }
        let u = (p - isle.center) / isle.radius;
        let ragged = self.shape.noise2(p.x / 85.0 + 31.0, p.y / 85.0) * 0.2 + self.shape.noise2(p.x / 17.0, p.y / 17.0 + 31.0) * 0.05;
        let grain = (unit(hash2(self.seed ^ 0x20E, p.x.floor() as i32, p.y.floor() as i32)) - 0.5) * (9.0 / isle.radius).min(0.3);
        let over = |s: &Side| u.dot(s.dir) + ragged + grain - s.from;
        let Some((side, by)) = isle.sides.iter().map(|s| (s, over(s))).max_by(|a, b| a.1.total_cmp(&b.1)) else {
            return Zone { kind: isle.kind, own: 1.0 };
        };
        // Judged without the grain, so heights stay smooth.
        let own = smoothstep(0.02, 0.2, (by - grain).abs());
        Zone { kind: if by > 0.0 { side.kind } else { isle.kind }, own }
    }

    /// How near a point is to where a string of islets comes in to land.
    fn landing(&self, isle: &Isle, p: DVec2) -> f64 {
        let q = p - isle.center;
        let way = |s: &Side| smoothstep(0.45, 0.8, q.dot(s.dir) / isle.radius) * (1.0 - smoothstep(7.0, 24.0, q.perp_dot(s.dir).abs()));
        if isle.great { isle.sides.iter().map(way).fold(0.0, f64::max) } else { 0.0 }
    }

    /// Coves eaten into a great island's shore, in blocks.
    fn coves(&self, isle: &Isle, p: DVec2) -> f64 {
        if isle.radius < 50.0 {
            return 0.0;
        }
        let n = self.shape.noise2(p.x / 47.0 + 11.0, p.y / 47.0) * 0.75 + self.shape.noise2(p.x / 19.0, p.y / 19.0 + 11.0) * 0.25;
        smoothstep(0.02, 0.62, n) * (isle.radius * 0.22).min(34.0) * if isle.home { 0.35 } else { 1.0 } * (1.0 - self.landing(isle, p))
    }

    /// How freely the land may rise at a point: low where strings of islets
    /// come in to land, and where the old settlement stands.
    fn freedom(&self, isle: &Isle, p: DVec2) -> f64 {
        let q = p - isle.center;
        let mut free = 1.0 - self.landing(isle, p);
        if isle.home {
            free *= smoothstep(88.0, 128.0, q.length());
            for (c, r) in &self.layout.quiet {
                free *= smoothstep(*r, r + 22.0, c.distance(p));
            }
        }
        free
    }

    /// The smooth part of the land, before water is cut into it, with the
    /// country there and how freely figures may rise from it.
    pub(super) fn raw_land(&self, isle: &Isle, p: DVec2) -> (f64, Zone, f64) {
        if let Some(torn) = &isle.torn {
            return self.torn_land(isle, torn, p);
        }
        let q = p - isle.center;
        let edge = self.rim(isle, q.y.atan2(q.x)) - self.coves(isle, p) - q.length();
        let fine = self.detail.fbm2(p.x / 42.0, p.y / 42.0, 2) * 0.8;
        let zone = self.zone(isle, p);
        let base = isle.base as f64;
        if isle.radius < 50.0 {
            let up = (edge / isle.radius).clamp(0.0, 1.0);
            // Low domes, slabs that tilt, and little horns of ice.
            let tilt = if isle.id >> 17 & 1 == 0 { 0.0 } else { (q.dot(DVec2::from_angle(isle.turn)) / isle.radius).max(0.0) * 0.32 };
            let rise = match zone.kind {
                Kind::Frostpeaks if isle.radius > 11.0 => {
                    // A little horn, leaning to one side.
                    let near = 1.0 - q.distance(polar(isle.turn, isle.radius * 0.25)) / (isle.radius * 0.62);
                    let split = 1.0 + self.detail.noise2(p.x / 7.0, p.y / 7.0) * 0.3;
                    near.max(0.0).powf(1.3) * split + up.sqrt() * 0.08
                }
                Kind::Mesa | Kind::Crystal | Kind::Cloud => 0.05,
                _ => up.sqrt() * 0.1 + tilt * smoothstep(0.0, 0.25, up),
            };
            return (base + 1.0 + rise * isle.radius + fine, zone, 1.0);
        }
        let shore = smoothstep(0.0, (isle.radius * 0.4).min(70.0), edge);
        let free = self.freedom(isle, p);
        // What every kind of country shares: long, easy slopes.
        let start = if isle.home { 0.18 + 0.82 * smoothstep(18.0, 80.0, q.length()) } else { 1.0 };
        let roll = (self.hills.fbm2(p.x / 210.0, p.y / 210.0, 2) * 9.0 + 5.0).max(0.0) * shore * start;
        let lift = self.lift(isle, zone.kind, p, edge, shore) * (isle.radius / 150.0).min(1.0);
        (base + 2.0 + roll + lift * zone.own * free + fine, zone, free)
    }

    /// What a kind of country adds to the land, in smooth sweeps.
    fn lift(&self, isle: &Isle, kind: Kind, p: DVec2, edge: f64, shore: f64) -> f64 {
        let q = p - isle.center;
        let r = q.length() / isle.radius;
        let hills = |scale: f64, off: f64| self.hills.noise2(p.x / scale + off, p.y / scale - off);
        match kind {
            Kind::Meadow => {
                // Flat enough to build on, then all at once a wall of crags.
                let bluff = self.bluffs(p);
                let ridge = ((self.ridge.ridged2(p.x / 190.0, p.y / 190.0, 4) - 0.42).max(0.0) / 0.58).powf(1.3) * 34.0;
                (bluff * 17.0 + ridge * smoothstep(0.3, 1.0, bluff)) * smoothstep(3.0, 18.0, edge)
            }
            Kind::Wildwood => {
                let humps = self.detail.noise2(p.x / 27.0 + 9.0, p.y / 27.0).max(0.0) * 4.0;
                let hollow = if isle.variant == 0 && isle.form == Form::Whole {
                    // A great round hollow, stepping down to its floor.
                    let d = r * 1.0 + hills(60.0, 4.0) * 0.04;
                    [0.4, 0.31, 0.22].iter().map(|at| 1.0 - smoothstep(at - 0.022, *at, d)).sum::<f64>() * -11.0
                } else {
                    0.0
                };
                (self.gorge(p).0 * -23.0 + hollow) * smoothstep(12.0, 34.0, edge) + humps * shore + hills(130.0, 14.0).max(0.0) * 13.0 * shore
            }
            Kind::Amberwood => {
                // A giant's staircase: up to one side, or up all round a bowl.
                const STEP: f64 = 6.0;
                let wander = self.hills.fbm2(p.x / 120.0, p.y / 120.0, 2) * 12.0;
                let up = if isle.variant == 0 {
                    let to = q.dot(DVec2::from_angle(isle.turn)) / isle.radius;
                    ((to + 0.55).max(0.0) / 1.4).powf(1.3) * 66.0 * smoothstep(0.0, 9.0, edge)
                } else {
                    smoothstep(0.16, 0.74, r) * 40.0 * smoothstep(0.0, 9.0, edge)
                };
                let raw = (up + wander * shore).max(0.0);
                let (n, f) = ((raw / STEP).floor(), (raw / STEP).rem_euclid(1.0));
                (n + smoothstep(0.78, 1.0, f)) * STEP
            }
            Kind::Mesa => (1.0 - (hills(46.0, 5.0) + hills(17.0, 3.0) * 0.2).abs()) * 3.5 * shore,
            Kind::Frostpeaks => {
                let crags = ((self.ridge.ridged2(p.x / 150.0, p.y / 150.0, 4) - 0.3).max(0.0) / 0.7).powf(1.4);
                let inland = smoothstep(3.0, (isle.radius * 0.4).min(70.0), edge);
                let peak = match isle.variant {
                    // One horn, fluted down its sides.
                    0 => {
                        let c = q - polar(isle.turn, isle.radius * 0.16);
                        let flutes = 1.0 + 0.16 * (3.0 * c.y.atan2(c.x) + isle.turn * 7.0).cos() + 0.07 * (7.0 * c.y.atan2(c.x)).cos();
                        let near = (1.0 - c.length() / (isle.radius * 0.66 * flutes)).max(0.0);
                        near.powf(1.9) * 165.0 + crags * 26.0
                    }
                    // A crown of peaks about a frozen bowl.
                    1 => {
                        let a = q.y.atan2(q.x);
                        let ring = (-((r - 0.52) / 0.15).powi(2)).exp();
                        let points = 0.5 + 0.5 * (5.0 * a + isle.turn * 11.0 + hills(70.0, 2.0) * 1.5).cos();
                        ring * (30.0 + 78.0 * points) + crags * 28.0 * smoothstep(0.25, 0.45, r)
                    }
                    // A range.
                    _ => ((self.ridge.ridged2(p.x / 290.0, p.y / 290.0, 3) - 0.3).max(0.0) / 0.7).powf(1.5) * 112.0 + crags * 24.0,
                };
                peak * inland
            }
            Kind::Toadstool => hills(58.0, 21.0).max(0.0).sqrt() * 6.0 * shore,
            // The torn islands' country is shaped in `torn`.
            Kind::Crystal | Kind::Plains | Kind::Hills | Kind::Sands => 0.0,
            Kind::Cloud => -4.0 * shore,
        }
    }

    /// Where a meadow's crags stand, 0 to 1, with an abrupt edge.
    fn bluffs(&self, p: DVec2) -> f64 {
        smoothstep(0.2, 0.3, self.hills.noise2(p.x / 150.0 + 77.0, p.y / 150.0) + self.detail.noise2(p.x / 31.0, p.y / 31.0 + 77.0) * 0.1)
    }

    /// The winding gorges of the old forest: how deep in one a point is, 0
    /// to 1, and how near one of its lips.
    fn gorge(&self, p: DVec2) -> (f64, f64) {
        let n = (self.hills.noise2(p.x / 170.0 + 13.0, p.y / 170.0 - 13.0) + self.detail.noise2(p.x / 34.0, p.y / 34.0) * 0.045).abs();
        (1.0 - smoothstep(0.085, 0.135, n), smoothstep(0.06, 0.1, n) * (1.0 - smoothstep(0.15, 0.24, n)))
    }

    /// The figures that stand on the land at a column: its top, and the gaps
    /// under whatever hangs over.
    fn sculpt(&self, isle: &Isle, p: DVec2, land: &Land, edge: f64) -> (i32, Gaps) {
        let (h, wild) = (land.height, land.wild);
        let floor = h.floor() as i32;
        if wild < 0.04 || land.water.is_some() || land.bank || land.ice {
            return (floor, NO_GAPS);
        }
        let islet = isle.radius < 50.0;
        match land.zone.kind {
            Kind::Plains | Kind::Hills | Kind::Sands => (floor, NO_GAPS),
            Kind::Meadow => {
                let bluff = self.bluffs(p) * (1.0 - self.bluffs(p) * 0.35);
                self.crags(p, h, bluff * 21.0 * wild * smoothstep(2.0, 12.0, edge))
            }
            Kind::Wildwood => self.crags(p, h, self.gorge(p).1 * 15.0 * wild * smoothstep(8.0, 20.0, edge)),
            Kind::Frostpeaks => {
                let high = smoothstep(18.0, 60.0, h - isle.base as f64);
                self.crags(p, h, high * 11.0 * wild)
            }
            // Terraces keep their clean lines.
            Kind::Amberwood => (floor, NO_GAPS),
            Kind::Mesa if islet => {
                let tall = (isle.radius * 0.55).min(15.0) * wild;
                pile(floor + tall as i32, floor + 1, |y| edge > 3.0 + bed(y) + 1.0)
            }
            Kind::Mesa => self.tables(isle, p, h, edge, land.zone.own),
            Kind::Toadstool if islet => (floor, NO_GAPS),
            Kind::Toadstool => self.caps(isle, p, h),
            Kind::Crystal => {
                // Six-sided pillars, crowding up together in places.
                let (first, _, _, mid) = self.plates(p, PLATE, 0x91A7E);
                let crowd = smoothstep(-0.25, 0.6, self.hills.noise2(mid.x / 115.0 + 50.0, mid.y / 115.0));
                // One height for the whole of each, level on top.
                let most = if islet { isle.radius * 0.45 } else { (10.0 + 44.0 * crowd) * self.room(isle, mid) };
                let up = (unit(splitmix64(first)).powf(1.6) * most / 2.0).round() * 2.0;
                let up = if land.zone.own < 0.12 { 0.0 } else { up };
                ((h + up).floor() as i32, NO_GAPS)
            }
            Kind::Cloud => self.heaps(isle, p, h, wild),
        }
    }

    /// Broken, leaning rock, as wild as `most` blocks either way: cliffs,
    /// overhangs, arches and stones that hang in the air.
    fn crags(&self, p: DVec2, h: f64, most: f64) -> (i32, Gaps) {
        if most < 1.0 {
            return (h.floor() as i32, NO_GAPS);
        }
        let (hi, lo) = ((h + most * 0.8).ceil() as i32, (h - most * 0.8).floor() as i32);
        let at = |y: i32| {
            let y = y as f64;
            self.ridge.noise3(p.x / 31.0, y / 19.0, p.y / 31.0) * 0.72 + self.ridge.noise3(p.x / 12.0, y / 9.0, p.y / 12.0) * 0.28
        };
        // Every other height, and the middle of those between.
        let n: Vec<f64> = (0..=(hi - lo) / 2 + 1).map(|i| at(lo + i * 2)).collect();
        pile(hi, lo, |y| {
            let i = (y - lo) as usize;
            let v = if i.is_multiple_of(2) { n[i / 2] } else { (n[i / 2] + n[i / 2 + 1]) * 0.5 };
            v * most * 1.15 + h - y as f64 > 0.0
        })
    }

    /// Flat-topped tables of banded rock, with canyons winding between.
    fn tables(&self, isle: &Isle, p: DVec2, h: f64, edge: f64, own: f64) -> (i32, Gaps) {
        let warp = DVec2::new(self.hills.noise2(p.x / 52.0, p.y / 52.0 + 9.0), self.hills.noise2(p.x / 52.0 + 9.0, p.y / 52.0)) * 13.0;
        let (first, second, gap, mid) = self.plates(p + warp, TABLE, 0x7AB1E);
        // As one, a table stands or it doesn't.
        let room = self.room(isle, mid - warp) * smoothstep(0.05, 0.15, own);
        let room = if room < 0.25 { 0.0 } else { room.max(0.6) };
        let tall = |k: u64| match unit(splitmix64(k ^ 0x7A)) {
            u if u < 0.14 => 0.0,
            u if u < 0.42 => 18.0,
            u if u < 0.76 => 32.0,
            _ => 48.0,
        } * room;
        let (here, there) = (tall(first).round(), tall(second).round());
        let floor = h.floor() as i32;
        // Canyons are narrow slots in some places and broad valleys in others.
        let half = 4.5 + 4.5 * self.detail.noise2(p.x / 48.0, p.y / 48.0 + 5.0);
        let inside = (gap - half).min(edge - 5.0).min((own - 0.1) * 30.0);
        // Now and then the rock still spans one.
        let low = here.min(there);
        let span = low > 12.0 && edge > 14.0 && self.detail.noise2(p.x / 27.0 + 15.0, p.y / 27.0) > 0.42;
        let worn = self.detail.noise2(p.x / 23.0, p.y / 23.0) * 1.6;
        pile(floor + here.max(low) as i32, floor + 1, |y| {
            let up = (y - floor) as f64;
            let capped = here - up < 4.0;
            // Each bed wears back as far as it's soft; the cap juts out, and
            // rubble has gathered at the foot.
            let back = if capped { -0.6 } else { bed(y) + up / here.max(1.0) * 1.6 } - (4.0 - up).max(0.0) * 0.9 + worn;
            up <= here && inside > back || span && up <= low && low - up < 6.0
        })
    }

    /// Hills like mushrooms: turf on a broad cap, on a stalk of rock, with
    /// room to walk about underneath.
    fn caps(&self, isle: &Isle, p: DVec2, h: f64) -> (i32, Gaps) {
        let floor = h.floor() as i32;
        let cell = (p / CAP_CELL).floor().as_ivec2();
        let mut hills: [Option<(f64, f64, f64)>; 9] = [None; 9];
        let (mut n, mut top) = (0, floor);
        for i in 0..9 {
            let c = cell + IVec2::new(i % 3 - 1, i / 3 - 1);
            let k = hash2(self.seed ^ 0xCA9, c.x, c.y);
            let r = 11.0 + 12.0 * unit(splitmix64(k ^ 1)).powf(1.5);
            let mid = (c.as_dvec2() + DVec2::new(0.25 + 0.5 * unit(k), 0.25 + 0.5 * unit(splitmix64(k)))) * CAP_CELL;
            let d = mid.distance(p);
            if d >= r || unit(splitmix64(k ^ 2)) > 0.8 || !self.has_room(isle, mid, r) {
                continue;
            }
            let tall = r * 0.55 + 15.0 * unit(splitmix64(k ^ 3));
            hills[n] = Some((d, r, tall));
            n += 1;
            top = top.max(floor + (tall + r * 0.34) as i32 + 1);
        }
        pile(top, floor + 1, |y| {
            let up = (y - floor) as f64;
            hills[..n].iter().flatten().any(|&(d, r, tall)| {
                let stalk = r * (0.34 + 0.3 * (1.0 - up / tall).max(0.0).powi(3));
                let cap = up - tall;
                up <= tall && d < stalk || d < r && cap < (1.0 - (d / r).powi(2)).sqrt() * r * 0.34 && cap > -1.0 - r * 0.16 * (1.0 - (d / r).powi(4))
            })
        })
    }

    /// How freely a pillar may stand at a point, 0 to 1.
    fn room(&self, isle: &Isle, c: DVec2) -> f64 {
        let q = c - isle.center;
        let edge = (self.rim(isle, q.y.atan2(q.x)) - self.coves(isle, c) - q.length()).min(self.brink(isle, c).edge);
        smoothstep(-6.0, 12.0, edge) * self.freedom(isle, c) * self.dry(isle, c, 8.0)
    }

    /// Whether there's dry, open country of one kind for so far around.
    fn has_room(&self, isle: &Isle, c: DVec2, r: f64) -> bool {
        let q = c - isle.center;
        let edge = (self.rim(isle, q.y.atan2(q.x)) - q.length()).min(self.brink(isle, c).edge);
        edge > r * 0.8 && self.zone(isle, c).own > 0.6 && self.freedom(isle, c) > 0.75 && self.dry(isle, c, r + 3.0) > 0.0
    }

    /// Cloud heaped up on a level floor, some of it in towers.
    fn heaps(&self, isle: &Isle, p: DVec2, h: f64, wild: f64) -> (i32, Gaps) {
        let floor = h.floor() as i32;
        let size = (isle.radius / 45.0).min(1.0) * wild;
        let cell = (p / PUFF_CELL).floor().as_ivec2();
        let mut balls: [(f64, f64, f64); 18] = [(0.0, 0.0, 0.0); 18];
        let (mut n, mut top) = (0, floor);
        for i in 0..9 {
            let c = cell + IVec2::new(i % 3 - 1, i / 3 - 1);
            let k = hash2(self.seed ^ 0xC10D, c.x, c.y);
            // They gather in banks, with clear floor between.
            let mid = (c.as_dvec2() + DVec2::new(unit(k), unit(splitmix64(k)))) * PUFF_CELL;
            let bank = self.hills.noise2(mid.x / 120.0, mid.y / 120.0 + 60.0);
            if bank + unit(splitmix64(k ^ 2)) * 0.5 < 0.22 {
                continue;
            }
            let r = (8.0 + 13.0 * unit(splitmix64(k ^ 1))) * size;
            let d = mid.distance(p);
            let tower = bank > 0.1 && unit(splitmix64(k ^ 3)) < 0.5;
            for (up, r) in [(r * 0.3, r), (r * 1.25, if tower { r * 0.72 } else { 0.0 }), (r * 1.95, if tower && k >> 9 & 1 == 0 { r * 0.5 } else { 0.0 })] {
                if d < r && n < balls.len() {
                    balls[n] = (d, up, r);
                    n += 1;
                    top = top.max(floor + (up + r) as i32);
                }
            }
        }
        pile(top, floor + 1, |y| balls[..n].iter().any(|&(d, up, r)| d.hypot((y - floor) as f64 - up) < r))
    }

    /// The plate a point is on, the next nearest, and how far off the crack
    /// between them is; and the middle of the first.
    pub(super) fn plates(&self, p: DVec2, size: f64, salt: u64) -> (u64, u64, f64, DVec2) {
        let cell = (p / size).floor().as_ivec2();
        let mut near = [(f64::MAX, 0u64, DVec2::ZERO); 2];
        for dz in -1..=1 {
            for dx in -1..=1 {
                let c = cell + IVec2::new(dx, dz);
                let h = hash2(self.seed ^ salt, c.x, c.y);
                let at = (c.as_dvec2() + DVec2::new(0.15 + 0.7 * unit(h), 0.15 + 0.7 * unit(splitmix64(h)))) * size;
                let d = at.distance(p);
                if d < near[0].0 {
                    near = [(d, h, at), near[0]];
                } else if d < near[1].0 {
                    near[1] = (d, h, at);
                }
            }
        }
        (near[0].1, near[1].1, (near[1].0 - near[0].0) * 0.5, near[0].2)
    }

    /// 0 beside water, up to 1 well away from it; `clear` is how far off the
    /// first of it may be.
    pub(super) fn dry(&self, isle: &Isle, p: DVec2, clear: f64) -> f64 {
        let mut dry = 1.0;
        // Cliffs come right down to the water on torn ones.
        let (lake, river) = if isle.torn.is_some() { (4.0, 6.0) } else { (22.0, 34.0) };
        for l in &isle.lakes {
            let mut d = l.center.distance(p);
            if isle.torn.is_some() {
                if d > l.radius + 14.0 {
                    continue;
                }
                // As uneven as the pool itself, and in places right up to it.
                d = self.off_pool(p - l.center, l.radius) + self.shape.noise2(p.x / 11.0 + 80.0, p.y / 11.0) * 4.0;
            }
            dry *= smoothstep(0.0, lake, d - l.radius - clear);
        }
        let q = p - isle.source;
        if let Some((i, d, r)) = isle.nearest_river(q) {
            let mut from_pool = q.length() - POOL_RADIUS;
            if isle.torn.is_some() && from_pool < 14.0 {
                from_pool = self.off_pool(q, POOL_RADIUS) - POOL_RADIUS;
            }
            let d = (d - isle.half_width(i, r)).min(from_pool);
            dry *= smoothstep(0.0, river, d - clear);
        }
        dry
    }

    /// An island's column at a point, or nothing where there is only sky.
    pub(super) fn ground_of(&self, isle: &Isle, index: u16, p: DVec2) -> Option<Ground> {
        if let Some(torn) = &isle.torn {
            return self.torn_ground(isle, torn, index, p);
        }
        let q = p - isle.center;
        let r = q.length();
        if r > isle.radius * 1.36 + 6.0 {
            return None;
        }
        let rim = self.rim(isle, q.y.atan2(q.x)) + self.detail.noise2(p.x / 10.0, p.y / 10.0 + 60.0) * (isle.radius * 0.08).min(3.0);
        if r > rim {
            return None;
        }
        let rim = rim - self.coves(isle, p);
        let brink = self.brink(isle, p);
        let edge = (rim - r).min(brink.edge);
        if edge <= 0.0 {
            return None;
        }
        let river = isle.nearest_river(q).filter(|(i, d, _)| *d < isle.half_width(*i, r) + 3.5);
        if river.is_some_and(|(i, ..)| r > isle.rivers[i].lip) {
            return None;
        }
        let land = self.land(isle, p);
        let ground = |top: i32, bottom: i32, gaps: Gaps| Ground {
            top, bottom, rock: bottom, gaps, water: land.water, bank: land.bank, ice: land.ice, isle: index, edge, kind: land.zone.kind, own: land.wild,
        };
        if let Some(along) = brink.bridge {
            let top = land.height.floor() as i32;
            return Some(ground(top, top - 3 - (along * along * 9.0) as i32, NO_GAPS));
        }
        let (top, gaps) = self.sculpt(isle, p, &land, edge);
        let thick = self.under(isle, land.zone, p, rim, edge);
        let thick = if river.is_some() || land.ice { thick.max(9.0) } else { thick.max(3.0) };
        let floor = gaps.iter().filter(|g| g.0 <= g.1).map(|g| g.0).min().unwrap_or(i32::MAX).min(top).min(land.height.floor() as i32);
        Some(ground(top, floor.min(isle.base + 2) - thick as i32, gaps))
    }

    /// How far down the rock goes at a point: each kind hangs in its own way.
    fn under(&self, isle: &Isle, zone: Zone, p: DVec2, rim: f64, edge: f64) -> f64 {
        let q = p - isle.center;
        // The deepest part is off to one side.
        let keel = polar(isle.turn + 2.0, isle.radius * 0.2);
        let r = (q.length() / rim).max(q.distance(keel) / (rim + isle.radius * 0.2));
        let bowl = |r: f64| (1.0 - r * r).max(0.0).powf(isle.taper);
        let deep = isle.depth() * bowl(r);
        let size = (isle.radius / 60.0).min(1.0);
        let small = self.under.noise2(p.x / 6.0, p.y / 6.0) * 1.5;
        let rough = (self.under.fbm2(p.x / 38.0, p.y / 38.0, 3) * 18.0 + self.under.noise2(p.x / 9.0, p.y / 9.0) * 5.0) * size + small;
        let points = self.under.noise2(p.x / 26.0 + 90.0, p.y / 26.0).max(0.0).powi(2) * 34.0 * size;
        let plain = deep + (rough + points) * bowl(r);
        let own = match zone.kind {
            Kind::Meadow | Kind::Amberwood | Kind::Plains | Kind::Hills | Kind::Sands => plain,
            // Roots reach down through the rock and out below.
            Kind::Wildwood => plain + self.under.noise2(p.x / 7.5, p.y / 7.5 + 20.0).max(0.0).powi(3) * 52.0 * size * bowl(r).sqrt(),
            // Beds of rock, each smaller than the one above.
            Kind::Mesa => {
                let raw = deep + rough * 0.6;
                let step = 11.0 * size.max(0.4);
                ((raw / step).floor() + smoothstep(0.86, 1.0, (raw / step).rem_euclid(1.0))) * step + small
            }
            // Fangs.
            Kind::Frostpeaks => {
                const CELL: f64 = 15.0;
                let c = (p / CELL).floor();
                let k = hash2(self.seed ^ 0xFA6, c.x as i32, c.y as i32);
                let mid = (c + 0.35 + 0.3 * DVec2::new(unit(k), unit(splitmix64(k)))) * CELL;
                let wide = 2.6 + 2.4 * unit(splitmix64(k ^ 1));
                let long = (0.25 + unit(splitmix64(k ^ 2))) * 46.0 * size;
                deep * 0.85 + rough * 0.7 * bowl(r) + (1.0 - mid.distance(p) / wide).max(0.0) * long * bowl(r).sqrt()
            }
            // Fat, round lobes.
            Kind::Toadstool => {
                let lobe = |s: f64, o: f64| (1.0 - (self.under.noise2(p.x / s + o, p.y / s) / 0.8).powi(2)).max(0.0).sqrt();
                deep * (0.45 + 0.6 * lobe(46.0, 7.0)) + lobe(19.0, 3.0) * 9.0 * size * bowl(r) + small * 0.3
            }
            // Pillars again, let down as far as each happens to go.
            Kind::Crystal => {
                let (first, ..) = self.plates(p, PLATE, 0x91A7E);
                let k = unit(splitmix64(first ^ 0xD0));
                let sparse = if first.is_multiple_of(6) { 26.0 } else { 0.0 };
                (deep * (0.45 + 0.75 * k) + (sparse + k * 9.0) * size * smoothstep(0.0, 0.25, 1.0 - r)).max(4.0 + 7.0 * k * size)
            }
            // Clouds are flat underneath.
            Kind::Cloud => 5.0 + 9.0 * size * bowl(r).sqrt() + (1.0 - self.under.noise2(p.x / 24.0, p.y / 24.0).abs()) * 5.0 * size,
        };
        // Only the rim proper tapers off; a hole through the rock is sheer.
        let steep = if matches!(zone.kind, Kind::Mesa | Kind::Crystal) { 4.5 } else { 2.2 };
        let outer = rim - q.length();
        lerp(plain, own, zone.own).max(4.0).min(3.0 + outer * steep).min(5.0 + edge * 6.0)
    }
}

/// How far back a bed of the desert's rock has worn, by height.
fn bed(y: i32) -> f64 {
    unit(splitmix64(0xBED ^ y.div_euclid(4) as u64)).powi(2) * 3.6
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn piles_find_their_gaps_and_drop_slivers() {
        let of = |rock: &[(i32, i32)]| pile(40, 1, |y| rock.iter().any(|(a, b)| (*a..=*b).contains(&y)));
        assert_eq!(of(&[]), (0, NO_GAPS));
        assert_eq!(of(&[(1, 9)]), (9, NO_GAPS));
        assert_eq!(of(&[(20, 30)]), (30, [(1, 19), (1, 0), (1, 0)]));
        assert_eq!(of(&[(30, 31), (1, 9)]), (9, NO_GAPS));
        assert_eq!(of(&[(30, 35), (20, 20), (1, 9)]), (35, [(10, 29), (1, 0), (1, 0)]));
        assert_eq!(of(&[(35, 38), (25, 29), (12, 18), (3, 6)]), (38, [(30, 34), (19, 24), (7, 11)]));
    }
}
