//! The lie of hills that can be walked up.

use glam::{DVec2, IVec2};

use crate::noise::{lerp, smoothstep};

/// What hills are made to be like, by place.
pub(crate) struct Making<'a> {
    /// Whether there's a hill there at all.
    pub hill: &'a dyn Fn(DVec2) -> bool,
    /// From how far inside one it no longer matters how far.
    pub most: f32,
    pub tall: &'a dyn Fn(DVec2) -> f64,
    /// How fast the ways up rise, and the cliffs.
    pub gentle: &'a dyn Fn(DVec2) -> f64,
    pub sheer: f64,
    /// Which way cliffs face, and how much more of the hill they take.
    pub facing: &'a dyn Fn(DVec2) -> (f64, f64),
}

/// How high hills rise above the easy ground, at points some way apart.
#[derive(Clone, Debug, Default)]
pub(crate) struct Relief {
    /// How far apart its points are.
    node: i32,
    lo: IVec2,
    wide: i32,
    /// The height, in parts of a block, and how much of a cliff it is. None at
    /// all where there are no hills.
    points: Vec<[u16; 2]>,
}

impl Relief {
    /// How many parts heights and cliffs are kept in.
    const PARTS: [f32; 2] = [64.0, 65535.0];

    /// Hills as tall as they like, but never higher than the easiest way up
    /// from their foot allows. One side of them is cliffs, and from the other
    /// the brow can be walked up to.
    pub fn new(node: i32, lo: IVec2, wide: i32, k: f64, make: &Making) -> Self {
        let place = |i: usize| ((lo + IVec2::new(i as i32 % wide, i as i32 / wide)) * node).as_dvec2();
        let n = (wide * wide) as usize;
        let mut inside: Vec<f32> = (0..n).map(|i| if (make.hill)(place(i)) { make.most } else { 0.0 }).collect();
        if inside.iter().all(|d| *d == 0.0) {
            return Self { node, lo, wide, points: Vec::new() };
        }
        Self::settle(node, wide, &mut inside, &vec![1.0; n]);
        let near = |i: usize, dx: i32, dz: i32| (i as i32 + dx + dz * wide) as usize;
        let (mut height, mut slope, mut side) = (vec![0.0; n], vec![0.0; n], vec![0.0; n]);
        for i in 0..n {
            let p = place(i);
            slope[i] = (make.gentle)(p) as f32;
            if inside[i] > 0.0 {
                height[i] = (make.tall)(p) as f32;
                // Hills round about have their cliffs on the same side.
                let at = |dx: i32, dz: i32| inside.get(near(i, dx, dz)).copied().unwrap_or(0.0) as f64;
                let out = DVec2::new(at(-2, 0) - at(2, 0), at(0, -2) - at(0, 2)).normalize_or_zero();
                let (facing, more) = (make.facing)(p);
                side[i] = smoothstep(-0.42, -0.17, out.dot(DVec2::from_angle(facing)) + more);
            }
        }
        // Hills are only walked up from the foot of their gentle sides.
        for i in (0..n).filter(|i| inside[*i] == 0.0) {
            let around = || (-1..=1).flat_map(|z| (-1..=1).map(move |x| (x, z))).map(|(x, z)| near(i, x, z)).filter(|j| inside.get(*j).is_some_and(|d| *d > 0.0));
            if around().next().is_none() || around().any(|j| side[j] > 0.5) {
                height[i] = f32::MAX;
            }
        }
        Self::settle(node, wide, &mut height, &slope);
        // That's the ground to walk on. The cliffs are cut out of its sides.
        let mut sheer = vec![0.0; n];
        for i in 0..n {
            // How far this is behind the brow, had the face gone on up.
            let behind = (inside[i] as f64 * make.sheer - height[i] as f64) / make.sheer;
            height[i] = height[i].min(inside[i] * make.sheer as f32);
            sheer[i] = (side[i] * smoothstep(4.0 * k, 0.0, behind)) as f32;
        }
        Self { node, lo, wide, points: (0..n).map(|i| [(height[i] * Self::PARTS[0]).round() as u16, (sheer[i] * Self::PARTS[1]).round() as u16]).collect() }
    }

    pub fn at(&self, p: DVec2) -> f64 {
        self.between(p, 0)
    }

    pub fn sheer(&self, p: DVec2) -> f64 {
        self.between(p, 1)
    }

    fn between(&self, p: DVec2, of: usize) -> f64 {
        let q = p / self.node as f64 - self.lo.as_dvec2();
        let (c, f) = (q.floor().as_ivec2(), q - q.floor());
        let one = |x: i32, z: i32| {
            let inside = (0..self.wide).contains(&x) && z >= 0;
            if inside { self.points.get((z * self.wide + x) as usize).map_or(0.0, |v| (v[of] as f32 / Self::PARTS[of]) as f64) } else { 0.0 }
        };
        lerp(lerp(one(c.x, c.y), one(c.x + 1, c.y), f.x), lerp(one(c.x, c.y + 1), one(c.x + 1, c.y + 1), f.x), f.y)
    }

    /// Brings points down until none is higher than another allows, by how far
    /// apart they are and how fast it may rise between them. Goes over them
    /// this way and that until nothing more changes, which isn't many times.
    fn settle(node: i32, wide: i32, height: &mut [f32], slope: &[f32]) {
        // The half of a point's neighbours that come before it.
        let before = [(-1, 0), (0, -1), (-1, -1), (1, -1), (-2, -1), (2, -1), (-1, -2), (1, -2)].map(|(x, z): (i32, i32)| ((x + z * wide) as isize, ((x * x + z * z) as f32).sqrt() * node as f32));
        let mut go = |i: usize, way: isize| {
            let mut best = height[i];
            // Nothing's lower than the flat.
            if best <= 0.0 {
                return false;
            }
            for (step, far) in before {
                let j = (i as isize + step * way) as usize;
                best = best.min(height[j] + far * (slope[i] + slope[j]) * 0.5);
            }
            let less = best < height[i];
            height[i] = best;
            less
        };
        let row = |z: i32| ((z * wide + 2) as usize)..((z * wide + wide - 2) as usize);
        loop {
            let mut any = false;
            (2..wide - 2).for_each(|z| row(z).for_each(|i| any |= go(i, 1)));
            (2..wide - 2).rev().for_each(|z| row(z).rev().for_each(|i| any |= go(i, -1)));
            if !any {
                return;
            }
        }
    }

    /// Only the middle of it.
    pub fn within(self, lo: IVec2, wide: i32) -> Self {
        if self.points.is_empty() {
            return Self { lo, wide, ..self };
        }
        let from = lo - self.lo;
        let points = (0..wide).flat_map(|z| (((from.y + z) * self.wide + from.x) as usize..).take(wide as usize)).map(|i| self.points[i]).collect();
        Self { node: self.node, lo, wide, points }
    }

}

#[cfg(test)]
mod tests {
    use std::cmp::Reverse;
    use std::collections::BinaryHeap;

    use super::*;
    use crate::noise::Simplex;

    /// The same, worked out from the lowest point up, which can't go wrong.
    fn slowly(node: i32, wide: i32, height: &mut [f32], slope: &[f32]) {
        let steps: Vec<(i32, i32, f32)> = (-2..=2i32)
            .flat_map(|z| (-2..=2i32).map(move |x| (x, z)))
            .filter(|(x, z)| x.abs() + z.abs() == 1 || x * z != 0 && x.abs() + z.abs() < 4)
            .map(|(x, z)| (x, z, ((x * x + z * z) as f32).sqrt() * node as f32))
            .collect();
        let key = |h: f32| Reverse((h * 4096.0) as i64);
        let mut next: BinaryHeap<_> = (0..height.len()).map(|i| (key(height[i]), i)).collect();
        while let Some((at, i)) = next.pop() {
            if at != key(height[i]) {
                continue;
            }
            for (dx, dz, far) in &steps {
                let (x, z) = (i as i32 % wide + dx, i as i32 / wide + dz);
                if !(2..wide - 2).contains(&x) || !(2..wide - 2).contains(&z) {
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

    #[test]
    fn it_settles_as_low_as_it_must_and_no_lower() {
        let noise = Simplex::new(5);
        let wide = 120;
        let at = |i: i32, far: f64| noise.noise2((i % wide) as f64 / far, (i / wide) as f64 / far);
        let slope: Vec<f32> = (0..wide * wide).map(|i| 0.6 + 0.2 * at(i, 7.0) as f32).collect();
        let start: Vec<f32> = (0..wide * wide).map(|i| if at(i, 23.0) > 0.0 { 60.0 } else { 0.0 }).collect();
        let (mut a, mut b) = (start.clone(), start);
        Relief::settle(4, wide, &mut a, &slope);
        slowly(4, wide, &mut b, &slope);
        let off = a.iter().zip(&b).map(|(a, b)| (a - b).abs()).fold(0.0, f32::max);
        assert!(off < 0.001, "{off} out");
    }
}
