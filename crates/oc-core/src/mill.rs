//! Windmills: how much wind there is and what it makes of one. The server
//! makes power of it and the client turns them by it.
//!
//! A mill stands at the end of an axle as a water wheel does (see
//! [`crate::wheel`]), so that it turns the same generators.

use glam::IVec3;

use crate::UPPER_LAYER_Y;
use crate::blocks::UPDRAFT;
use crate::power::Idle;
use crate::wheel;
use crate::world::BlockAccess;

/// How many blocks its sails reach, every way from the middle.
pub const SAILS: i32 = 4;
/// Mills nearer than this take the same wind, and share what it gives.
pub const APART: i32 = SAILS * 2 + 1;

/// The breeze that always blows, as a share of a storm: next to nothing down
/// on the stony ground, and more the higher an island floats.
const BELOW: f32 = 0.1;
const LOW: (f32, f32) = (800.0, 0.2);
const HIGH: (f32, f32) = (1300.0, 0.5);
/// Rising air blows at least this hard.
const RISING: f32 = 0.75;

/// How hard it blows at some height, 0..=1, with this much of a storm on.
pub fn wind(y: i32, storm: f32) -> f32 {
    // Weather is only for the islands.
    if y < UPPER_LAYER_Y {
        return BELOW;
    }
    let up = ((y as f32 - LOW.0) / (HIGH.0 - LOW.0)).clamp(0.0, 1.0);
    let breeze = LOW.1 + (HIGH.1 - LOW.1) * up;
    breeze + (1.0 - breeze) * storm.clamp(0.0, 1.0)
}

/// The cells its sails go through, but for its own.
pub fn swept(world: &impl BlockAccess, p: IVec3) -> impl Iterator<Item = IVec3> {
    let across = IVec3::X + IVec3::Z - wheel::axis(world, p);
    let cells = (-SAILS..=SAILS).flat_map(|a| (-SAILS..=SAILS).map(move |y| (a, y)));
    cells.filter(|(a, y)| (1..=SAILS * SAILS + SAILS).contains(&(a * a + y * y))).map(move |(a, y)| p + across * a + IVec3::Y * y)
}

/// How hard the wind drives a mill, 0..=1, or why it doesn't. `open` tells
/// whether a cell is under the open sky.
pub fn strength(world: &impl BlockAccess, p: IVec3, storm: f32, open: impl Fn(IVec3) -> bool) -> Result<f32, Idle> {
    let mut rising = false;
    for q in swept(world, p) {
        match world.block(q) {
            Some(UPDRAFT) => rising = true,
            Some(b) if b.def().solid => return Err(Idle::NoRoom),
            _ => {}
        }
    }
    if !open(p + IVec3::Y * SAILS) {
        return Err(Idle::NoSky);
    }
    Ok(wind(p.y, storm).max(if rising { RISING } else { 0.0 }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BlockId;
    use crate::blocks::*;
    use crate::power::rating;
    use rustc_hash::FxHashMap;

    struct Air(FxHashMap<IVec3, BlockId>);

    impl BlockAccess for Air {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(self.0.get(&p).copied().unwrap_or(AIR))
        }
    }

    #[test]
    fn the_wind_is_what_the_plan_says_it_is() {
        let full = rating("windmill").unwrap().watts;
        let watts = |y, storm| (wind(y, storm) * full).round();
        assert_eq!([watts(780, 0.0), watts(1300, 0.0), watts(1000, 1.0), watts(120, 1.0)], [60.0, 150.0, 300.0, 30.0]);
        assert!((90.0..100.0).contains(&watts(1000, 0.0)), "at home it's about as good as a wheel");
    }

    #[test]
    fn a_mill_needs_room_and_sky_and_likes_rising_air() {
        let p = IVec3::new(0, 1000, 0);
        let mut w = Air(FxHashMap::from_iter([(p, WINDMILL), (p + IVec3::X, LOG)]));
        let of = |w: &Air| strength(w, p, 0.0, |_| true);
        assert_eq!(of(&w), Ok(wind(1000, 0.0)));
        assert_eq!(strength(&w, p, 0.0, |_| false), Err(Idle::NoSky));
        // What's behind it is no matter, but nothing may be in its way.
        w.0.insert(p + IVec3::new(1, 4, 1), STONE);
        assert!(of(&w).is_ok());
        w.0.insert(p + IVec3::new(0, 1, 4), UPDRAFT);
        assert_eq!(of(&w), Ok(RISING));
        w.0.insert(p + IVec3::new(0, -4, 0), STONE);
        assert_eq!(of(&w), Err(Idle::NoRoom));
    }
}
