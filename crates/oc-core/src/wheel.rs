//! Water wheels: how they stand, how big they are, and how much water goes
//! by them. The server makes power of it and the client turns them by it.

use glam::IVec3;

use crate::blocks::{GENERATOR, WATER_WHEEL, WATERFALL, WINDMILL};
use crate::block::side_dir;
use crate::water::Surfaces;
use crate::world::BlockAccess;

/// This much water a second drives a wheel as hard as it can be, and this
/// much can't budge it, in blocks. Any stream that has dug itself a bed gives
/// the whole or most of that.
const FULL: f32 = 0.6;
pub const LEAST: f32 = 0.15;
/// How much of what falls on a wheel counts: it splashes about.
const CAUGHT: f32 = 0.5;
/// Wheels nearer than this take the same water, and share what it gives.
pub const APART: i32 = 4;
/// The longest line of logs a wheel turns.
const AXLE: i32 = 24;

/// Which way its axle runs: along x or z.
pub fn axis(world: &impl BlockAccess, p: IVec3) -> IVec3 {
    // A generator right against it tells as well, if there are no logs.
    let axle = |p: IVec3| world.block(p).map_or(0, |b| if b.is_log() { 2 } else { (b == GENERATOR) as u8 });
    let along = |d: IVec3| axle(p + d).max(axle(p - d));
    if along(IVec3::X) > along(IVec3::Z) { IVec3::X } else { IVec3::Z }
}

/// A wheel fills the room it has: its radius in blocks.
pub fn radius(world: &impl BlockAccess, p: IVec3) -> f32 {
    let across = IVec3::X + IVec3::Z - axis(world, p);
    let blocked = |r: i32| {
        (-r..=r).any(|a| {
            (-r..=r).any(|y| {
                let edge = a.abs().max(y.abs()) == r && a.abs() + y.abs() < 2 * r;
                edge && world.block(p + across * a + IVec3::Y * y).is_some_and(|b| b.def().solid)
            })
        })
    };
    if blocked(1) {
        0.48
    } else if blocked(2) {
        1.42
    } else {
        2.42
    }
}

/// What pushes a wheel: how deep it dips into a stream, and how fast that
/// runs past it, across its axle.
pub fn stream(world: &impl BlockAccess, surfaces: &Surfaces, p: IVec3) -> (f32, f32) {
    let (axis, r) = (axis(world, p), radius(world, p));
    let mid = p.y as f32 + 0.5;
    let dip = |s: &crate::water::Surface| (s.top.min(mid) - (mid - r).max(s.bed as f32)).max(0.0);
    let all = surfaces.column(p.x, p.z).iter().map(|s| (dip(s), s.speed()[(axis.x != 0) as usize]));
    all.max_by(|a, b| (a.0 * a.1.abs()).total_cmp(&(b.0 * b.1.abs()))).unwrap_or_default()
}

/// The columns in which water falls onto a wheel, by how far they are across
/// its axle.
pub fn falls(world: &impl BlockAccess, p: IVec3) -> impl Iterator<Item = (i32, IVec3)> {
    let across = IVec3::X + IVec3::Z - axis(world, p);
    let reach = radius(world, p) as i32;
    (-reach..=reach).map(move |a| (a, p + across * a)).filter(move |(_, q)| (-reach..=reach).any(|y| world.block(*q + IVec3::Y * y) == Some(WATERFALL)))
}

/// How much water goes by a wheel, in blocks a second: as deep as it dips
/// times how fast that runs, and whatever falls on it. `falling` tells how
/// much comes down a column.
pub fn water_past(world: &impl BlockAccess, surfaces: &Surfaces, p: IVec3, falling: impl Fn(i32, i32) -> f32) -> f32 {
    let (deep, fast) = stream(world, surfaces, p);
    deep * fast.abs() + falls(world, p).map(|(_, q)| falling(q.x, q.z) * CAUGHT).sum::<f32>()
}

/// How hard that drives it, 0..=1.
pub fn strength(water: f32) -> f32 {
    ((water - LEAST) / (FULL - LEAST)).clamp(0.0, 1.0)
}

/// The wheel or windmill that turns a generator, if any does: right beside
/// it, or at the far end of a straight line of logs.
pub fn driving(world: &impl BlockAccess, generator: IVec3) -> Option<IVec3> {
    (0..4)
        .filter_map(|s| {
            let d = side_dir(s);
            let far = (1..=AXLE).find(|i| !world.block(generator + d * *i).is_some_and(|b| b.is_log()))?;
            let p = generator + d * far;
            (matches!(world.block(p), Some(WATER_WHEEL | WINDMILL)) && axis(world, p) == d.abs()).then_some((far, p))
        })
        .min_by_key(|w| w.0)
        .map(|w| w.1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;
    use crate::{BlockId, water::Surface};
    use rustc_hash::FxHashMap;

    #[derive(Default)]
    struct Air(FxHashMap<IVec3, BlockId>);

    impl BlockAccess for Air {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(self.0.get(&p).copied().unwrap_or(AIR))
        }
    }

    #[test]
    fn an_axle_joins_a_wheel_to_its_generator() {
        let mut w = Air::default();
        w.0.insert(IVec3::X * 4, WATER_WHEEL);
        for i in 1..4 {
            assert_eq!(driving(&w, IVec3::ZERO), None, "there's a gap in it");
            w.0.insert(IVec3::X * i, LOG);
        }
        w.0.insert(IVec3::ZERO, GENERATOR);
        assert_eq!((axis(&w, IVec3::X * 4), driving(&w, IVec3::ZERO)), (IVec3::X, Some(IVec3::X * 4)));
        // Right against it does as well.
        w.0.insert(IVec3::X * 5, GENERATOR);
        assert_eq!(driving(&w, IVec3::X * 5), Some(IVec3::X * 4));
        // But not at its rim.
        w.0.insert(IVec3::new(4, 0, 1), GENERATOR);
        assert_eq!(driving(&w, IVec3::new(4, 0, 1)), None);
    }

    #[test]
    fn only_water_running_across_the_axle_turns_a_wheel() {
        let mut w = Air::default();
        w.0.insert(IVec3::Y * 2, WATER_WHEEL);
        w.0.insert(IVec3::new(0, 2, 1), LOG);
        let past = |flow, top| {
            let mut s = Surfaces::default();
            s.set(Surface { x: 0, z: 0, bed: 0, top, flow });
            water_past(&w, &s, IVec3::Y * 2, |_, _| 0.0)
        };
        assert!((past([16, 0], 1.5) - 1.42).abs() < 0.01, "as deep as it dips");
        assert_eq!((past([0, 16], 1.5), past([16, 0], 0.05)), (0.0, 0.0));
        assert_eq!((strength(0.1), strength(0.6), strength(9.0)), (0.0, 1.0, 1.0));
        assert_eq!(radius(&w, IVec3::Y * 2), 2.42);
    }
}
