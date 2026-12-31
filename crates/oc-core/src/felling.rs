//! How a felled tree goes over: slowly at first, about the edge of its stump.
//! The server decides by this where it ends up, and the client draws it.

use glam::DVec3;

/// Blocks a second, every second, that things fall faster by.
const GRAVITY: f64 = 22.0;
/// How much of the time it takes to get going.
const SLOW: f64 = 4.0;

/// Seconds a tree `long` blocks high takes to lean over to `end`, in radians.
pub fn swing_secs(long: f64, end: f64) -> f64 {
    let speed = (3.0 * GRAVITY / long.max(2.0) * (1.0 - end.cos()).max(0.1)).sqrt();
    (end * SLOW / speed).clamp(0.5, 4.0)
}

/// How far over it is after a share `t` of that, 0 to 1.
pub fn angle(t: f64, end: f64) -> f64 {
    end * ((SLOW * t.clamp(0.0, 1.0)).cosh() - 1.0) / (SLOW.cosh() - 1.0)
}

/// A cut leaves a gap: first of all it comes down `gap` blocks onto its stump.
pub fn sunk(secs: f64, gap: f64) -> f64 {
    dropped(secs).min(gap)
}

/// Seconds to drop `high` blocks from there.
pub fn drop_secs(high: f64) -> f64 {
    (2.0 * high / GRAVITY).sqrt()
}

pub fn dropped(secs: f64) -> f64 {
    0.5 * GRAVITY * secs * secs
}

/// Where something at `p` from the hinge is once it has all leant over by
/// `angle` towards `way`.
pub fn leant(p: DVec3, way: DVec3, angle: f64) -> DVec3 {
    let (u, v) = (p.dot(way), p.y);
    let (s, c) = angle.sin_cos();
    p - way * u - DVec3::Y * v + way * (u * c + v * s) + DVec3::Y * (v * c - u * s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f64::consts::FRAC_PI_2;

    #[test]
    fn it_starts_slowly_and_ends_lying_down() {
        assert_eq!((angle(0.0, 1.5), angle(1.0, 1.5)), (0.0, 1.5));
        assert!(angle(0.5, 1.0) < 0.2);
        let tip = leant(DVec3::new(-0.5, 8.5, 0.25), DVec3::X, FRAC_PI_2);
        assert!(tip.distance(DVec3::new(8.5, 0.5, 0.25)) < 1e-9, "{tip}");
        assert!(swing_secs(4.0, FRAC_PI_2) < swing_secs(14.0, FRAC_PI_2));
    }
}
