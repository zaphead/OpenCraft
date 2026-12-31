//! Seeded simplex noise (2D and 3D) and fractal helpers.
//!
//! Inputs are `f64` so terrain stays smooth millions of blocks from the
//! origin. Output is in roughly [-1, 1].

const F2: f64 = 0.366_025_403_784_438_6; // (sqrt(3) - 1) / 2
const G2: f64 = 0.211_324_865_405_187_1; // (3 - sqrt(3)) / 6
const F3: f64 = 1.0 / 3.0;
const G3: f64 = 1.0 / 6.0;

const GRAD3: [[f64; 3]; 12] = [
    [1.0, 1.0, 0.0],
    [-1.0, 1.0, 0.0],
    [1.0, -1.0, 0.0],
    [-1.0, -1.0, 0.0],
    [1.0, 0.0, 1.0],
    [-1.0, 0.0, 1.0],
    [1.0, 0.0, -1.0],
    [-1.0, 0.0, -1.0],
    [0.0, 1.0, 1.0],
    [0.0, -1.0, 1.0],
    [0.0, 1.0, -1.0],
    [0.0, -1.0, -1.0],
];

/// SplitMix64: tiny, high quality seed expander.
#[inline]
pub fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9E37_79B9_7F4A_7C15);
    x = (x ^ (x >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    x = (x ^ (x >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    x ^ (x >> 31)
}

/// Deterministic hash of a 2D integer coordinate.
#[inline]
pub fn hash2(seed: u64, x: i32, z: i32) -> u64 {
    splitmix64(seed ^ splitmix64((x as u32 as u64) | ((z as u32 as u64) << 32)))
}

/// Uniform value in [0, 1) from a hash.
#[inline]
pub fn unit(h: u64) -> f64 {
    (h >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
}

/// Straight lines from point to point.
pub fn along(points: &[(f64, f64)], t: f64) -> f64 {
    points.windows(2).find(|w| t <= w[1].0).map_or(points[points.len() - 1].1, |w| {
        let ((a, x), (b, y)) = (w[0], w[1]);
        lerp(x, y, ((t - a) / (b - a)).clamp(0.0, 1.0))
    })
}

#[derive(Clone)]
pub struct Simplex {
    perm: [u8; 512],
    perm12: [u8; 512],
}

impl Simplex {
    pub fn new(seed: u64) -> Self {
        let mut p: [u8; 256] = std::array::from_fn(|i| i as u8);
        let mut s = seed;
        for i in (1..256).rev() {
            s = splitmix64(s);
            let j = (s % (i as u64 + 1)) as usize;
            p.swap(i, j);
        }
        let perm: [u8; 512] = std::array::from_fn(|i| p[i & 255]);
        let perm12: [u8; 512] = std::array::from_fn(|i| perm[i] % 12);
        Self { perm, perm12 }
    }

    #[inline(always)]
    fn fast_floor(v: f64) -> i64 {
        let i = v as i64;
        if (i as f64) > v { i - 1 } else { i }
    }

    pub fn noise2(&self, x: f64, y: f64) -> f64 {
        let s = (x + y) * F2;
        let i = Self::fast_floor(x + s);
        let j = Self::fast_floor(y + s);
        let t = (i + j) as f64 * G2;
        let x0 = x - (i as f64 - t);
        let y0 = y - (j as f64 - t);
        let (i1, j1) = if x0 > y0 { (1, 0) } else { (0, 1) };
        let x1 = x0 - i1 as f64 + G2;
        let y1 = y0 - j1 as f64 + G2;
        let x2 = x0 - 1.0 + 2.0 * G2;
        let y2 = y0 - 1.0 + 2.0 * G2;
        let ii = (i & 255) as usize;
        let jj = (j & 255) as usize;
        let p = &self.perm;
        let g0 = self.perm12[ii + p[jj] as usize] as usize;
        let g1 = self.perm12[ii + i1 + p[jj + j1] as usize] as usize;
        let g2 = self.perm12[ii + 1 + p[jj + 1] as usize] as usize;
        let corner = |g: usize, x: f64, y: f64| -> f64 {
            let t = 0.5 - x * x - y * y;
            if t < 0.0 {
                0.0
            } else {
                let t2 = t * t;
                t2 * t2 * (GRAD3[g][0] * x + GRAD3[g][1] * y)
            }
        };
        70.0 * (corner(g0, x0, y0) + corner(g1, x1, y1) + corner(g2, x2, y2))
    }

    pub fn noise3(&self, x: f64, y: f64, z: f64) -> f64 {
        let s = (x + y + z) * F3;
        let i = Self::fast_floor(x + s);
        let j = Self::fast_floor(y + s);
        let k = Self::fast_floor(z + s);
        let t = (i + j + k) as f64 * G3;
        let x0 = x - (i as f64 - t);
        let y0 = y - (j as f64 - t);
        let z0 = z - (k as f64 - t);
        let (i1, j1, k1, i2, j2, k2) = if x0 >= y0 {
            if y0 >= z0 {
                (1, 0, 0, 1, 1, 0)
            } else if x0 >= z0 {
                (1, 0, 0, 1, 0, 1)
            } else {
                (0, 0, 1, 1, 0, 1)
            }
        } else if y0 < z0 {
            (0, 0, 1, 0, 1, 1)
        } else if x0 < z0 {
            (0, 1, 0, 0, 1, 1)
        } else {
            (0, 1, 0, 1, 1, 0)
        };
        let x1 = x0 - i1 as f64 + G3;
        let y1 = y0 - j1 as f64 + G3;
        let z1 = z0 - k1 as f64 + G3;
        let x2 = x0 - i2 as f64 + 2.0 * G3;
        let y2 = y0 - j2 as f64 + 2.0 * G3;
        let z2 = z0 - k2 as f64 + 2.0 * G3;
        let x3 = x0 - 1.0 + 3.0 * G3;
        let y3 = y0 - 1.0 + 3.0 * G3;
        let z3 = z0 - 1.0 + 3.0 * G3;
        let ii = (i & 255) as usize;
        let jj = (j & 255) as usize;
        let kk = (k & 255) as usize;
        let p = &self.perm;
        let g = |a: usize, b: usize, c: usize| self.perm12[ii + a + p[jj + b + p[kk + c] as usize] as usize] as usize;
        let g0 = g(0, 0, 0);
        let g1 = g(i1, j1, k1);
        let g2 = g(i2, j2, k2);
        let g3 = g(1, 1, 1);
        let corner = |g: usize, x: f64, y: f64, z: f64| -> f64 {
            let t = 0.6 - x * x - y * y - z * z;
            if t < 0.0 {
                0.0
            } else {
                let t2 = t * t;
                t2 * t2 * (GRAD3[g][0] * x + GRAD3[g][1] * y + GRAD3[g][2] * z)
            }
        };
        32.0 * (corner(g0, x0, y0, z0) + corner(g1, x1, y1, z1) + corner(g2, x2, y2, z2) + corner(g3, x3, y3, z3))
    }

    /// Fractal Brownian motion, normalised to roughly [-1, 1].
    pub fn fbm2(&self, x: f64, y: f64, octaves: u32) -> f64 {
        let (mut sum, mut amp, mut freq, mut norm) = (0.0, 1.0, 1.0, 0.0);
        for o in 0..octaves {
            // Offset each octave so lattice artefacts don't line up.
            let off = o as f64 * 17.31;
            sum += self.noise2(x * freq + off, y * freq - off) * amp;
            norm += amp;
            amp *= 0.5;
            freq *= 2.0;
        }
        sum / norm
    }

    /// Ridged multifractal in [0, 1]: sharp crests, good for mountain ranges.
    pub fn ridged2(&self, x: f64, y: f64, octaves: u32) -> f64 {
        let (mut sum, mut amp, mut freq, mut norm) = (0.0, 1.0, 1.0, 0.0);
        for o in 0..octaves {
            let off = o as f64 * 31.7;
            let n = 1.0 - self.noise2(x * freq + off, y * freq + off).abs();
            sum += n * n * amp;
            norm += amp;
            amp *= 0.5;
            freq *= 2.0;
        }
        sum / norm
    }
}

#[inline]
pub fn smoothstep(e0: f64, e1: f64, x: f64) -> f64 {
    let t = ((x - e0) / (e1 - e0)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

#[inline]
pub fn lerp(a: f64, b: f64, t: f64) -> f64 {
    a + (b - a) * t
}

/// Piecewise-linear spline through sorted control points.
pub fn spline(points: &[(f64, f64)], x: f64) -> f64 {
    if x <= points[0].0 {
        return points[0].1;
    }
    for w in points.windows(2) {
        let (x0, y0) = w[0];
        let (x1, y1) = w[1];
        if x <= x1 {
            return lerp(y0, y1, (x - x0) / (x1 - x0));
        }
    }
    points[points.len() - 1].1
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn noise_is_bounded_and_deterministic() {
        let a = Simplex::new(42);
        let b = Simplex::new(42);
        let c = Simplex::new(43);
        let mut differs = false;
        for i in 0..10_000 {
            let x = i as f64 * 0.137 - 500.0;
            let y = i as f64 * 0.071 + 1e6;
            let v2 = a.noise2(x, y);
            let v3 = a.noise3(x, y * 0.5, -x);
            assert!((-1.01..=1.01).contains(&v2), "{v2}");
            assert!((-1.01..=1.01).contains(&v3), "{v3}");
            assert_eq!(v2, b.noise2(x, y));
            differs |= v2 != c.noise2(x, y);
        }
        assert!(differs);
    }
}
