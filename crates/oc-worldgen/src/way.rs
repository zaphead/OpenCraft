//! Things that wind their way across the land: streams, and the cracks in it.

use glam::DVec2;

use crate::noise::{Simplex, along, lerp, smoothstep};

/// The course of a stream or a crack: a point for each block of its length, from
/// where it begins, and half its width there.
#[derive(Clone, Debug)]
pub(crate) struct Way {
    line: Vec<(DVec2, f64)>,
    lo: DVec2,
    hi: DVec2,
    /// Nothing asks about it from further off than this.
    far: f64,
}

impl Way {
    const FAR: f64 = 40.0;
    const STRIDE: usize = 6;

    pub fn new(line: Vec<(DVec2, f64)>) -> Self {
        let far = line.iter().map(|(_, wide)| wide + 8.0).fold(Self::FAR, f64::max);
        let lo = line.iter().fold(DVec2::MAX, |m, (p, _)| m.min(*p)) - far;
        let hi = line.iter().fold(DVec2::MIN, |m, (p, _)| m.max(*p)) + far;
        Self { line, lo, hi, far }
    }

    pub fn points(&self) -> impl Iterator<Item = (DVec2, f64)> + '_ {
        self.line.iter().copied()
    }

    /// Whether any of it may lie in a square.
    pub fn meets(&self, lo: DVec2, hi: DVec2) -> bool {
        self.lo.cmple(hi).all() && self.hi.cmpge(lo).all()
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
        if about > self.far + Self::STRIDE as f64 {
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

/// How steep the floor of a crack is on the way down from its end: easy to walk.
const DOWN: f64 = 0.62;

/// A crack in the land, that can be walked down into from one end at least.
#[derive(Clone, Debug)]
pub(crate) struct Crack {
    way: Way,
    /// How far down its floor is, for each block of its length.
    deep: Vec<f64>,
}

impl Crack {
    /// Wanders off from `start`. `allowed` is how deep the land lets it go at
    /// a place, given its half width there, or nothing where it can't pass. It
    /// ends early at such a place, and comes to nothing if that's too soon.
    pub fn new(noise: &Simplex, salt: f64, start: DVec2, heading: f64, length: f64, half: f64, deep: f64, allowed: impl Fn(DVec2, f64) -> Option<f64>) -> Option<Self> {
        let wander = |s: f64, long: f64, off: f64| noise.noise2(s / long + salt, off);
        let (mut line, mut floor) = (Vec::new(), Vec::new());
        let mut at = start;
        for s in 0..length as i32 {
            let s = s as f64;
            // It gapes here, and all but closes there.
            let wide = half * (1.0 + 0.55 * wander(s, 34.0, 23.0) + 0.25 * wander(s, 11.0, 25.0));
            let Some(most) = allowed(at, wide) else { break };
            line.push((at, wide));
            floor.push((deep * (1.0 + 0.25 * wander(s, 60.0, 27.0))).min(most).max(0.0));
            // Rock breaks in straight stretches and sudden turns.
            let turn = wander((s / 13.0).floor() * 13.0, 21.0, 21.0) * 1.0 + wander(s, 60.0, 29.0) * 0.5;
            at += DVec2::from_angle(heading + turn);
        }
        let n = line.len();
        if (n as f64) < length * 0.6 {
            return None;
        }
        // One end is always a way down. The other may be a wall.
        let blunt = salt.fract() < 0.4;
        floor[0] = 0.0;
        if !blunt {
            floor[n - 1] = 0.0;
        }
        for i in 1..n {
            floor[i] = floor[i].min(floor[i - 1] + DOWN);
        }
        for i in (0..n - 1).rev() {
            floor[i] = floor[i].min(floor[i + 1] + DOWN);
        }
        // Narrow where it's shallow.
        for (p, d) in line.iter_mut().zip(&floor) {
            p.1 *= smoothstep(-6.0, 16.0, *d);
        }
        Some(Self { way: Way::new(line), deep: floor })
    }

    pub fn points(&self) -> impl Iterator<Item = (DVec2, f64)> + '_ {
        self.way.points()
    }

    pub fn meets(&self, lo: DVec2, hi: DVec2) -> bool {
        self.way.meets(lo, hi)
    }

    /// About how much rock is gone.
    pub fn volume(&self) -> f64 {
        self.way.points().zip(&self.deep).map(|((_, wide), deep)| wide * deep).sum()
    }

    /// How far down the ground is broken at a place, in blocks. `rough` moves
    /// its walls in and out.
    pub fn at(&self, p: DVec2, rough: f64) -> Option<f64> {
        let (d, r) = self.way.nearest(p)?;
        let half = self.way.at(r).1;
        let t = 1.0 - (d + rough) / half;
        if t <= 0.0 {
            return None;
        }
        // Down in steps, with ledges between them to stand on.
        let steps = [(0.0, 0.0), (0.1, 0.3), (0.22, 0.36), (0.3, 0.64), (0.42, 0.7), (0.52, 0.96), (0.7, 1.0), (1.0, 1.0)];
        let i = (r as usize).min(self.deep.len() - 1);
        let next = self.deep[(i + 1).min(self.deep.len() - 1)];
        Some(lerp(self.deep[i], next, r.fract()) * along(&steps, t))
    }
}
