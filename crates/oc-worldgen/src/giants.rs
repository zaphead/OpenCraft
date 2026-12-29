//! What towers over an island: ancient trees, mushrooms as big as houses,
//! crystals, columns and arches of rock, small clouds adrift.

use std::f64::consts::TAU;

use glam::{DVec3, IVec3};
use oc_core::BlockId;
use oc_core::blocks::*;

use crate::biome::strata;
use crate::noise::{lerp, splitmix64, unit};

/// Each cell of this size may hold one.
pub const GIANT_CELL: i32 = 22;
/// Furthest one reaches sideways, and above its root.
pub const GIANT_REACH: i32 = 16;
pub const GIANT_MAX: i32 = 46;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GiantKind {
    Elder,
    Maple,
    Toadstool,
    Spire,
    Hoodoo,
    Arch,
    Puff,
}

#[derive(Clone, Copy, Debug)]
pub struct Giant {
    /// The block it stands on.
    pub root: IVec3,
    pub kind: GiantKind,
    pub shape: u64,
}

/// Puts blocks down, but only those inside a box: a giant is raised once for
/// every chunk it reaches into.
struct Brush<'a> {
    lo: IVec3,
    hi: IVec3,
    put: &'a mut dyn FnMut(IVec3, BlockId, bool),
}

impl Brush<'_> {
    fn dot(&mut self, p: IVec3, b: BlockId, wood: bool) {
        if p.cmpge(self.lo).all() && p.cmple(self.hi).all() {
            (self.put)(p, b, wood);
        }
    }

    /// Every cell of a box, with its middle's offset from `c`.
    fn each(&mut self, c: DVec3, r: DVec3, mut f: impl FnMut(IVec3, DVec3) -> Option<(BlockId, bool)>) {
        let lo = (c - r).floor().as_ivec3().max(self.lo);
        let hi = (c + r).floor().as_ivec3().min(self.hi);
        for y in lo.y..=hi.y {
            for z in lo.z..=hi.z {
                for x in lo.x..=hi.x {
                    let p = IVec3::new(x, y, z);
                    if let Some((b, wood)) = f(p, p.as_dvec3() + 0.5 - c) {
                        (self.put)(p, b, wood);
                    }
                }
            }
        }
    }

    /// A round beam that tapers from one end to the other.
    fn limb(&mut self, from: DVec3, to: DVec3, thick: (f64, f64), b: BlockId) {
        let (middle, most) = ((from + to) * 0.5, thick.0.max(thick.1));
        let along = to - from;
        let half = along.abs() * 0.5 + most;
        self.each(middle, half, |_, d| {
            let t = ((d + middle - from).dot(along) / along.length_squared()).clamp(0.0, 1.0);
            let off = d + middle - from - along * t;
            (off.length() < lerp(thick.0, thick.1, t)).then_some((b, true))
        });
    }

    /// A clump of leaves, flatter underneath and ragged at its edge.
    fn crown(&mut self, c: DVec3, r: DVec3, salt: u64, leaf: impl Fn(u64) -> BlockId) {
        self.each(c, r, |p, d| {
            let k = speck(salt, p);
            let q = d / if d.y < 0.0 { r * DVec3::new(1.0, 0.7, 1.0) } else { r };
            (q.length_squared() < 1.02 - unit(k) * 0.34).then(|| (leaf(k >> 20), false))
        });
    }
}

fn speck(salt: u64, p: IVec3) -> u64 {
    splitmix64(salt ^ (p.x + 64) as u64 ^ (((p.z + 64) as u64) << 8) ^ (((p.y + 64) as u64) << 16))
}

fn at(angle: f64, r: f64, y: f64) -> DVec3 {
    DVec3::new(angle.cos() * r, y, angle.sin() * r)
}

impl Giant {
    fn u(&self, k: u64) -> f64 {
        unit(splitmix64(self.shape ^ splitmix64(k)))
    }

    fn between(&self, k: u64, lo: f64, hi: f64) -> f64 {
        lerp(lo, hi, self.u(k))
    }

    /// How much room it needs around its foot.
    pub fn foot(&self) -> f64 {
        match self.kind {
            GiantKind::Arch => 11.0,
            GiantKind::Puff => 0.0,
            GiantKind::Spire => 6.0,
            _ => 4.0,
        }
    }

    /// Height of the stem and radius and height of the cap.
    fn cap(&self) -> (f64, f64, f64) {
        // A few loom over the rest; some are narrow bells.
        let big = self.u(1).powi(2);
        let r = 4.0 + 7.5 * big + self.u(2) * 1.5;
        let bell = self.u(3) < 0.3;
        let r = if bell { r * 0.62 } else { r };
        (8.0 + 22.0 * big + self.u(4) * 4.0, r, if bell { r * 1.25 } else { r * 0.55 })
    }

    /// Calls `put` with each of its blocks inside `lo..=hi`, all as offsets
    /// from its root, and whether it's wood (see [`crate::trees::grow`]).
    pub fn raise(&self, lo: IVec3, hi: IVec3, mut put: impl FnMut(IVec3, BlockId, bool)) {
        let mut b = Brush { lo, hi, put: &mut put };
        match self.kind {
            GiantKind::Elder => self.tree(&mut b, self.between(1, 17.0, 27.0), 2.5, HARDWOOD_LOG, true, |k| {
                if k.is_multiple_of(5) { LEAVES } else { HARDWOOD_LEAVES }
            }),
            GiantKind::Maple => {
                let main = [AMBER_LEAVES, SCARLET_LEAVES, GOLDEN_LEAVES][self.shape as usize % 3];
                self.tree(&mut b, self.between(1, 10.0, 15.0), 1.6, LOG, false, move |k| if k.is_multiple_of(7) { AMBER_LEAVES } else { main });
            }
            GiantKind::Toadstool => self.toadstool(&mut b),
            GiantKind::Spire => self.spire(&mut b),
            GiantKind::Hoodoo => self.hoodoo(&mut b),
            GiantKind::Arch => self.arch(&mut b),
            GiantKind::Puff => self.puff(&mut b),
        }
    }

    fn tree(&self, b: &mut Brush, tall: f64, thick: f64, log: BlockId, vines: bool, leaf: impl Fn(u64) -> BlockId + Copy) {
        let foot = DVec3::new(0.5, -3.0, 0.5);
        let top = foot + at(self.u(5) * TAU, tall * 0.12, tall + 3.0);
        b.limb(foot, top, (thick, thick * 0.55), log);
        // Roots, then boughs, all round.
        let roots = 5;
        for i in 0..roots {
            let a = (i as f64 + self.u(10 + i)) / roots as f64 * TAU;
            b.limb(foot + DVec3::Y * (3.0 + thick), foot + at(a, thick * 2.3, 1.0), (thick * 0.55, thick * 0.3), log);
        }
        let boughs = 5 + (self.shape >> 9) % 2;
        let mut crowns = vec![(top + DVec3::Y * 1.5, DVec3::new(1.0, 0.62, 1.0) * (thick * 1.6 + 2.2))];
        for i in 0..boughs {
            let a = (i as f64 + self.u(20 + i) * 0.7) / boughs as f64 * TAU;
            let from = foot.lerp(top, self.between(30 + i, 0.6, 0.92));
            let out = thick * 2.4 + self.u(40 + i) * 2.5 + 1.0;
            let to = from + at(a, out, 2.0 + self.u(50 + i) * 2.5);
            b.limb(from, to, (thick * 0.38, 0.6), log);
            crowns.push((to + DVec3::Y * 0.6, DVec3::new(1.0, 0.58, 1.0) * (thick * 1.3 + 1.6 + self.u(60 + i))));
        }
        for (i, (c, r)) in crowns.into_iter().enumerate() {
            b.crown(c, r, self.shape ^ i as u64, leaf);
            for v in 0..if vines { 5 } else { 0 } {
                let k = 100 + i as u64 * 10 + v;
                let edge = c + at(self.u(k) * TAU, r.x * self.between(k + 500, 0.5, 0.85), 0.0);
                let p = edge.floor().as_ivec3();
                for y in 0..5 + (self.u(k + 900) * 9.0) as i32 {
                    b.dot(p - IVec3::Y * y, VINE, false);
                }
            }
        }
    }

    fn toadstool(&self, b: &mut Brush) {
        let (tall, r, high) = self.cap();
        let lean = at(self.u(5) * TAU, (tall * 0.16).min(15.0 - r), 0.0);
        // The stem bends as it goes up.
        let stem = |t: f64| DVec3::new(0.5, -3.0, 0.5) + lean * t * t + DVec3::Y * (tall + 3.0) * t;
        let thick = 0.8 + r * 0.13;
        for i in 0..4 {
            let (t0, t1) = (i as f64 / 4.0, (i + 1) as f64 / 4.0);
            b.limb(stem(t0), stem(t1), (thick * (1.35 - 0.35 * t0), thick * (1.35 - 0.35 * t1)), MUSHROOM_STEM);
        }
        let skin = if self.u(6) < 0.55 { RED_CAP } else { VIOLET_CAP };
        let c = stem(1.0).floor() + DVec3::new(0.5, 0.0, 0.5);
        b.each(c + DVec3::Y * high * 0.5, DVec3::new(r, high * 0.5 + 1.5, r), |p, d| {
            let y = p.y as f64 - c.y;
            let flat = d.x.hypot(d.z);
            // A rim that turns down, a dome above it, and gills underneath.
            if y < 0.0 {
                return (y >= -1.0 && flat < r - 0.2 && flat > r - 1.5).then_some((skin, true));
            }
            let inside = |r: f64, high: f64| (flat / r).powi(2) + (y / high).powi(2) < 1.0;
            if !inside(r, high) {
                return None;
            }
            if y < 1.0 && flat < r - 1.0 {
                let gill = p.x.rem_euclid(3) == 0 && p.z.rem_euclid(3) == 0;
                return Some((if gill { GLOWCAP } else { MUSHROOM_STEM }, true));
            }
            Some((if inside(r - 1.4, high - 1.4) { MUSHROOM_STEM } else { skin }, true))
        });
    }

    fn spire(&self, b: &mut Brush) {
        let skin = if self.u(6) < 0.55 { SKY_QUARTZ } else { DAWN_QUARTZ };
        let count = 3 + (self.shape >> 7) % 4;
        let big = self.u(1);
        for i in 0..count {
            // One tall in the middle, the rest leaning away from it.
            let k = if i == 0 { 1.0 } else { self.between(10 + i, 0.3, 0.65) };
            let long = (12.0 + 29.0 * big) * k;
            let r = (1.9 + 2.3 * big) * (0.45 + 0.55 * k);
            let a = (i as f64 + self.u(20 + i) * 0.6) / count.max(2) as f64 * TAU;
            let tilt = if i == 0 { self.u(2) * 0.16 } else { self.between(30 + i, 0.25, 0.6).min((13.5 - 2.0 * r) / long) };
            let axis = at(a, tilt.sin(), tilt.cos());
            let foot = DVec3::new(0.5, -4.0, 0.5) + if i == 0 { DVec3::ZERO } else { at(a, r + 1.2, 0.0) };
            let (side, up) = (axis.any_orthonormal_vector(), axis);
            let other = up.cross(side);
            let half = (axis * long).abs() * 0.5 + r + 1.0;
            let mid = foot + axis * long * 0.5;
            b.each(mid, half, |_, d| {
                let v = d + mid - foot;
                let t = v.dot(up) / long;
                // Six flat sides, drawn in to a point at the top.
                let (s, o) = (v.dot(side).abs(), v.dot(other).abs());
                let across = s.max(s * 0.5 + o * 0.866);
                let here = r * (1.0 - ((t - 0.72) / 0.28).max(0.0));
                ((0.0..1.0).contains(&t) && across < here).then_some((skin, true))
            });
        }
        // Light at its foot.
        let glow = if skin == SKY_QUARTZ { AZURE_CRYSTAL } else { ROSE_CRYSTAL };
        let p = at(self.u(8) * TAU, 2.4 + big * 2.0, 1.0).floor().as_ivec3();
        b.dot(p, glow, false);
        b.dot(p - IVec3::Y, glow, false);
    }

    fn hoodoo(&self, b: &mut Brush) {
        let tall = self.between(1, 8.0, 21.0);
        let r = self.between(2, 1.7, 3.0);
        b.each(DVec3::new(0.5, tall * 0.5 - 2.0, 0.5), DVec3::new(r + 2.5, tall * 0.5 + 2.0, r + 2.5), |p, d| {
            // Worn in and out, bed by bed, under a harder cap.
            let bed = unit(splitmix64(self.shape ^ (p.y.div_euclid(2) + 99) as u64));
            let up = p.y as f64 / tall;
            let here = if p.y as f64 > tall - 3.5 { r + 1.2 } else { r * (1.25 - 0.55 * up) + bed * 0.9 - 0.3 };
            (d.x.hypot(d.z) < here).then(|| (strata(p.y + self.root.y), true))
        });
    }

    fn arch(&self, b: &mut Brush) {
        let r = self.between(1, 7.5, 11.0);
        let (sin, cos) = (self.u(2) * TAU).sin_cos();
        let rise = self.between(3, 1.0, 1.45);
        b.each(DVec3::new(0.5, r * rise * 0.5 - 1.5, 0.5), DVec3::new(r + 3.0, r * rise * 0.5 + 4.5, r + 3.0), |p, d| {
            let (along, across) = (d.x * cos + d.z * sin, d.z * cos - d.x * sin);
            let y = p.y.max(0) as f64 / rise;
            let ring = (along.hypot(y) - r).abs();
            // Thick in the legs, thin overhead.
            let thick = 2.5 - 1.0 * (y / r).min(1.0);
            (ring < thick && across.abs() < thick + 0.4).then(|| (strata(p.y + self.root.y), true))
        });
    }

    fn puff(&self, b: &mut Brush) {
        let skin = [CLOUD, ROSE_CLOUD, DUSK_CLOUD, CLOUD][(self.shape >> 5) as usize % 4];
        let c = DVec3::new(0.0, self.between(1, 9.0, 32.0), 0.0);
        let r = self.between(2, 2.4, 5.5);
        let a = self.u(3) * TAU;
        for (off, k) in [(0.0, 1.0), (r * 1.05, 0.72), (-r * 1.1, 0.62)] {
            let r = DVec3::new(1.0, 0.6, 1.0) * r * k;
            b.each(c + at(a, off, 0.0), r, |_, d| {
                let q = d / if d.y < 0.0 { r * DVec3::new(1.0, 0.55, 1.0) } else { r };
                (q.length_squared() < 1.0).then_some((skin, false))
            });
        }
    }

    /// Two boxes that stand for it from far off: the middle of each, half its
    /// size, and what it's made of.
    pub fn sketch(&self) -> Vec<(DVec3, DVec3, BlockId)> {
        let foot = self.root.as_dvec3() + DVec3::new(0.5, 1.0, 0.5);
        let post = |tall: f64, r: f64, b: BlockId| (foot + DVec3::Y * tall * 0.5, DVec3::new(r, tall * 0.5, r), b);
        match self.kind {
            GiantKind::Elder => {
                let tall = self.between(1, 17.0, 27.0);
                vec![post(tall, 2.0, HARDWOOD_LOG), (foot + DVec3::Y * tall, DVec3::new(9.0, 4.0, 9.0), HARDWOOD_LEAVES)]
            }
            GiantKind::Maple => {
                let tall = self.between(1, 10.0, 15.0);
                let leaf = [AMBER_LEAVES, SCARLET_LEAVES, GOLDEN_LEAVES][self.shape as usize % 3];
                vec![(foot + DVec3::Y * tall, DVec3::new(6.0, 3.5, 6.0), leaf)]
            }
            GiantKind::Toadstool => {
                let (tall, r, high) = self.cap();
                let skin = if self.u(6) < 0.55 { RED_CAP } else { VIOLET_CAP };
                let c = foot + at(self.u(5) * TAU, (tall * 0.16).min(15.0 - r), tall + high * 0.3);
                vec![post(tall, 1.2, MUSHROOM_STEM), (c, DVec3::new(r * 0.86, high * 0.42, r * 0.86), skin)]
            }
            GiantKind::Spire => {
                let big = self.u(1);
                let skin = if self.u(6) < 0.55 { SKY_QUARTZ } else { DAWN_QUARTZ };
                vec![post(7.0 + 20.0 * big, 1.2 + 2.0 * big, skin), post(4.0 + 9.0 * big, 3.0 + 3.0 * big, skin)]
            }
            GiantKind::Hoodoo => vec![post(self.between(1, 8.0, 21.0), 2.4, RED_ROCK)],
            GiantKind::Arch => Vec::new(),
            GiantKind::Puff => {
                let (up, r) = (self.between(1, 9.0, 32.0), self.between(2, 2.4, 5.5));
                vec![(foot + DVec3::Y * up, DVec3::new(r, r * 0.4, r), [CLOUD, ROSE_CLOUD, DUSK_CLOUD, CLOUD][(self.shape >> 5) as usize % 4])]
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn giants_stay_within_their_reach_and_are_the_same_in_pieces() {
        use GiantKind::*;
        for kind in [Elder, Maple, Toadstool, Spire, Hoodoo, Arch, Puff] {
            for i in 0..60 {
                let g = Giant { root: IVec3::new(0, 1000, 0), kind, shape: splitmix64(i) };
                let far = IVec3::splat(200);
                let mut whole = std::collections::HashMap::new();
                g.raise(-far, far, |p, b, _| {
                    assert!(p.x.abs().max(p.z.abs()) <= GIANT_REACH && p.y <= GIANT_MAX, "{kind:?} {i} reaches {p}");
                    whole.insert(p, b);
                });
                assert!(whole.len() > 30, "{kind:?} {i} is only {} blocks", whole.len());
                let mut halves = std::collections::HashMap::new();
                g.raise(-far, IVec3::new(200, 7, 200), |p, b, _| _ = halves.insert(p, b));
                g.raise(IVec3::new(-200, 8, -200), far, |p, b, _| _ = halves.insert(p, b));
                assert_eq!(whole, halves, "{kind:?} {i}");
            }
        }
    }
}
