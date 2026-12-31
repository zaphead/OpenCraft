//! How much bigger things get the further you go from where you woke. Both
//! the islands and the ground below take their size from here, each at a rate
//! of its own.

use glam::DVec2;

use crate::noise::{Simplex, smoothstep, splitmix64};

/// Up to here everything is the size it is at home.
pub const FROM: f64 = 1500.0;
/// And from here on as big as it gets.
pub const TO: f64 = 7500.0;
/// How many times bigger the islands get, and the ground.
pub const ISLANDS: f64 = 3.0;
pub const GROUND: f64 = 10.0;
/// How far ahead or behind of itself growth can be, so that it comes in waves.
const WAVE: f64 = 900.0;

#[derive(Clone)]
pub struct Growth {
    noise: Simplex,
}

impl Growth {
    pub fn new(seed: u64) -> Self {
        Self { noise: Simplex::new(splitmix64(seed ^ 0x6120)) }
    }

    /// How far along it is at a place, 0 to 1.
    fn done(&self, p: DVec2) -> f64 {
        let d = p.length();
        if d <= FROM {
            return 0.0;
        }
        let wave = self.noise.fbm2(p.x / 2600.0, p.y / 2600.0, 2) * WAVE * smoothstep(FROM, FROM + 2500.0, d);
        ((d + wave - FROM) / (TO - FROM)).clamp(0.0, 1.0)
    }

    /// How many times bigger than at home things are at a place, if they come
    /// to be `most` times.
    pub fn at(&self, p: DVec2, most: f64) -> f64 {
        1.0 + (most - 1.0) * self.done(p).powf(1.25)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn things_grow_gradually_and_then_no_more() {
        for seed in [1, 7, 42] {
            let g = Growth::new(seed);
            let at = |a: f64, r: f64| g.at(DVec2::from_angle(a) * r, GROUND);
            for a in (0..24).map(|i| i as f64 * 0.26) {
                assert_eq!(at(a, 1400.0), 1.0);
                assert!((2.0..9.0).contains(&at(a, 4500.0)), "{}", at(a, 4500.0));
                assert_eq!(at(a, 9000.0), GROUND);
                // Nowhere all at once.
                assert!((0..900).all(|i| (at(a, i as f64 * 10.0) - at(a, i as f64 * 10.0 + 10.0)).abs() < 0.08));
            }
        }
    }
}
