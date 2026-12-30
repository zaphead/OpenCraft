//! The hover skiff: how it flies, and what that takes out of its battery.
//!
//! It keeps a little way up over ground and water, and follows the land. It
//! can't climb by itself, and off an edge it sinks gently till there's
//! something under it again.

use glam::{DVec3, IVec3, Vec3Swizzles};

use crate::blocks::{SKIFF_DOCK, WATERFALL};
use crate::physics::{Aabb, any_solid, clip_axis};
use crate::power::{TICKS_PER_HOUR, rating, skiff_draws};
use crate::ride::{RideBody, RideKind, ease, move_ride};
use crate::world::BlockAccess;

/// Blocks a second at its best, and sinking.
pub const SPEED: f64 = 16.0;
pub const SINK: f64 = 4.0;
/// What's left to steer with once it's flat.
const GLIDE: f64 = 4.0;
/// How far it can go backwards, as a share of forwards. Sideways is between.
const ASTERN: f64 = 0.4;
/// How far up it keeps from what's under it, and from how near it does.
pub const HOVER: f64 = 1.2;
const CLINGS: f64 = 2.6;
/// How fast it follows the land up.
const FOLLOW: f64 = 7.0;
/// Seconds it looks ahead for land that rises.
const AHEAD: f64 = 0.45;
/// How high a rise ahead it still sees over.
const RISE: f64 = 3.0;
/// How fast it goes up to what it can't see over.
const CREEP: f64 = 3.0;
/// How fast it turns to where it's steered.
const TURNS: f64 = 3.5;

const SECS_PER_HOUR: f64 = TICKS_PER_HOUR as f64 / 20.0;

/// Watt-hours a skiff holds.
pub fn holds() -> f32 {
    rating("hover_skiff").map_or(0.0, |r| r.capacity)
}

/// How far it gets on so many watt-hours, straight on at full speed.
pub fn range(wh: f32) -> f64 {
    let hours = wh / skiff_draws(1.0);
    hours as f64 * SPEED * SECS_PER_HOUR
}

/// The watt-hours it takes from one place to another, straight there.
pub fn takes(from: DVec3, to: DVec3) -> f32 {
    ((to - from).with_y(0.0).length() / SPEED / SECS_PER_HOUR) as f32 * skiff_draws(1.0)
}

/// The docks that a skiff standing at `at` is on.
pub fn docks(world: &impl BlockAccess, at: DVec3) -> impl Iterator<Item = IVec3> {
    let (lo, hi) = RideKind::Skiff.around(at);
    let (lo, hi) = ((lo + 0.1).floor().as_ivec3(), (hi - 0.1).floor().as_ivec3());
    let y = (at.y - 0.05).floor() as i32;
    let cells = (lo.z..=hi.z).flat_map(move |z| (lo.x..=hi.x).map(move |x| IVec3::new(x, y, z)));
    cells.filter(|p| world.block(*p).is_some_and(|b| b.family() == SKIFF_DOCK))
}

/// What a skiff is made to do.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct SkiffHelm {
    /// Somebody's at the helm, and it isn't flat.
    pub on: bool,
    /// Which way it's sent: no longer than 1, and level.
    pub wish: DVec3,
    /// It's backing up, not coming round.
    pub astern: bool,
    /// Off the ground, to hover.
    pub up: bool,
    pub down: bool,
}

/// How high the highest thing under a skiff at `at` is, ground or water, if
/// that's no more than `deep` down.
fn surface(world: &impl BlockAccess, at: DVec3, deep: f64) -> Option<f64> {
    let r = RideKind::Skiff.def().hull[0].0;
    let slab = Aabb { min: at - DVec3::new(r, 0.0, r), max: at + DVec3::new(r, 0.4, r) };
    let d = clip_axis(world, &slab, 1, -deep);
    let hard = (d > -deep).then_some(at.y + d);
    let far = r * 0.9;
    let wet = [(0.0, 0.0), (far, far), (far, -far), (-far, far), (-far, -far)].into_iter().filter_map(|(x, z)| {
        (0..=deep.ceil() as i32).find_map(|k| {
            let p = (at + DVec3::new(x, -k as f64, z)).floor().as_ivec3();
            let top = world.water_top(p);
            (top.is_finite() && top >= at.y - deep && world.block(p) != Some(WATERFALL)).then_some(top)
        })
    });
    hard.into_iter().chain(wet).reduce(f64::max)
}

/// Whether there's something right under it to set it down on.
pub fn over_ground(world: &impl BlockAccess, at: DVec3) -> bool {
    surface(world, at, CLINGS).is_some()
}

/// Moves a skiff by one step, and tells how many watts that drew.
pub fn step_skiff(b: &mut RideBody, helm: &SkiffHelm, world: &impl BlockAccess, dt: f64) -> f32 {
    // Set down, it stays down till it's sent somewhere.
    let rests = b.on_ground && !helm.up && (helm.down || helm.wish == DVec3::ZERO);
    let runs = helm.on && !rests;
    let wish = if b.on_ground && !runs { DVec3::ZERO } else { helm.wish };
    if wish != DVec3::ZERO {
        let bow = if helm.astern { -wish } else { wish };
        let to = (-bow.x).atan2(-bow.z);
        let by = (to - b.yaw as f64 + std::f64::consts::PI).rem_euclid(std::f64::consts::TAU) - std::f64::consts::PI;
        b.yaw = (b.yaw as f64 + by * (1.0 - (-TURNS * dt).exp())).rem_euclid(std::f64::consts::TAU) as f32;
    }
    let ahead = DVec3::new(-(b.yaw as f64).sin(), 0.0, -(b.yaw as f64).cos());
    let share = (ASTERN + (1.0 - ASTERN) * (wish.dot(ahead) * 0.5 + 0.5)).min(1.0) * wish.length();
    let mut go = wish.normalize_or_zero() * share * if runs { SPEED } else { GLIDE };

    let mut floor = surface(world, b.pos, HOVER + CLINGS);
    let way = b.vel.with_y(0.0) * AHEAD;
    if runs && way.length() > 0.2 {
        for part in [1.0 / 3.0, 2.0 / 3.0, 1.0] {
            let at = b.pos + way * part;
            let r = RideKind::Skiff.def().hull[0].0;
            let free = |up: f64| !any_solid(world, &Aabb { min: at + DVec3::new(-r, up, -r), max: at + DVec3::new(r, up + 0.4, r) });
            let over = [RISE, HOVER].into_iter().find(|up| free(*up)).map(|up| surface(world, at + DVec3::Y * up, up + CLINGS));
            let rise = over.map(|f| f.map_or(0.0, |f| f + HOVER - b.pos.y));
            // Too steep to get up in time, so it takes that slowly.
            if rise.is_none_or(|r| r > FOLLOW * AHEAD * part + 0.3) {
                go = go.clamp_length_max(CREEP.max(SPEED * (part - 1.0 / 3.0)));
            }
            floor = floor.into_iter().chain(over.flatten()).reduce(f64::max);
            if over.is_none() {
                break;
            }
        }
    }

    let over = floor.map(|f| b.pos.y - f);
    // Softly, the last of the way down.
    let down = -SINK.min(over.map_or(SINK, |h| h.max(0.0) * 2.0 + 0.6));
    let rise = match over {
        _ if !runs || helm.down => down,
        Some(h) if h < CLINGS => ((HOVER - h) * 4.0).clamp(-SINK, FOLLOW),
        _ => down,
    };
    let slow = if b.on_ground && !runs { 8.0 } else { 1.4 };
    b.vel = DVec3::new(ease(b.vel.x, go.x, slow, dt), ease(b.vel.y, rise, 5.0, dt), ease(b.vel.z, go.z, slow, dt));
    move_ride(RideKind::Skiff, b, world, dt);
    // Held up by a wall, it draws no more than standing still.
    if runs { skiff_draws((b.vel.xz().length() / SPEED) as f32) } else { 0.0 }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BlockId;
    use crate::blocks::{AIR, STONE, WATER};
    use glam::IVec3;

    const DT: f64 = 0.05;

    /// Ground up to 1000 over x below 0, with steps up to a hill, a wall and a
    /// pond on it; nothing till x is 60, and then another island, a bit
    /// higher. Far down there's more.
    struct Land;
    impl BlockAccess for Land {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            let top = match p.x {
                ..-140 => 1040,
                -140..-100 => 1000 + (-100 - p.x) / 2,
                -100..0 => 1000,
                60.. => 1002,
                _ => 100,
            };
            let pond = (-60..-40).contains(&p.x) && p.y == 999;
            Some(if p.y >= top || top > 500 && (300..960).contains(&p.y) || p.y >= 100 && p.y < 300 { AIR } else if pond { WATER } else { STONE })
        }
    }

    fn fly(b: &mut RideBody, helm: SkiffHelm, secs: f64) -> f64 {
        (0..(secs / DT).round() as usize).map(|_| step_skiff(b, &helm, &Land, DT) as f64 * DT / 50.0).sum()
    }

    fn at(x: f64, y: f64) -> RideBody {
        RideBody { pos: DVec3::new(x, y, 0.0), ..Default::default() }
    }

    const GO: SkiffHelm = SkiffHelm { on: true, wish: DVec3::X, astern: false, up: false, down: false };

    #[test]
    fn it_hovers_over_land_and_water_and_sinks_off_an_edge() {
        let mut b = at(-90.0, 1000.0);
        b.on_ground = true;
        assert_eq!(fly(&mut b, SkiffHelm { on: true, ..Default::default() }, 2.0), 0.0, "set down, it draws nothing");
        assert!(b.on_ground);
        fly(&mut b, GO, 2.5);
        assert!((b.pos.y - 1000.0 - HOVER).abs() < 0.2, "over ground at {}", b.pos.y);
        while b.pos.x < 0.0 {
            fly(&mut b, GO, DT);
            assert!((b.pos.y - 1000.0 - HOVER).abs() < 0.3, "at {}", b.pos);
        }
        assert!((b.vel.x - SPEED).abs() < 0.2);
        fly(&mut b, GO, 2.0);
        assert!((991.0..998.0).contains(&b.pos.y) && b.vel.y >= -SINK - 1e-9, "it goes down gently: {}", b.pos.y);
        let mut b = at(80.0, 1002.0 + HOVER);
        // Let go of, it stands still over the ground, for much less.
        let wh = fly(&mut b, SkiffHelm { on: true, ..Default::default() }, 50.0);
        assert!(b.vel.length() < 0.01 && (95.0..125.0).contains(&wh), "{wh}");
        fly(&mut b, SkiffHelm { on: true, down: true, ..Default::default() }, 3.0);
        assert!(b.on_ground && b.pos.y == 1002.0, "set down at {}", b.pos.y);
    }

    #[test]
    fn it_follows_a_hill_up_and_stops_at_a_wall() {
        let mut b = at(-90.0, 1001.2);
        let back = SkiffHelm { wish: DVec3::NEG_X, ..GO };
        b.yaw = std::f32::consts::FRAC_PI_2;
        fly(&mut b, back, 25.0);
        // The last step of the hill is twenty blocks high.
        assert!((-141.0..-138.0).contains(&b.pos.x) && (b.pos.y - 1019.0 - HOVER).abs() < 1.5, "at {}", b.pos);
        fly(&mut b, SkiffHelm { up: true, ..back }, 6.0);
        assert!(b.pos.x > -141.0 && b.pos.y < 1022.0, "there's no climbing over it: {}", b.pos);
    }

    #[test]
    fn it_only_hovers_however_high_it_is() {
        let up = SkiffHelm { on: true, up: true, ..Default::default() };
        for (x, ground) in [(-20.0, 1000.0), (30.0, 100.0)] {
            let mut b = at(x, ground);
            b.on_ground = true;
            fly(&mut b, up, 20.0);
            assert!((b.pos.y - ground - HOVER).abs() < 0.1, "at {}", b.pos.y);
        }
        // Over nothing it comes down, among the islands or below them.
        for y in [1000.0, 280.0] {
            let mut b = at(30.0, y);
            fly(&mut b, up, 10.0);
            assert!((y - 41.0..y - 37.0).contains(&b.pos.y), "at {}", b.pos.y);
        }
    }

    #[test]
    fn flat_it_sinks_gently_and_still_steers_a_little() {
        let mut b = at(30.0, 1000.0);
        b.vel = DVec3::X * SPEED;
        let flat = SkiffHelm { on: false, wish: DVec3::NEG_X, up: true, ..Default::default() };
        let mut fastest: f64 = 0.0;
        let mut secs = 0.0;
        while !b.on_ground {
            assert_eq!(fly(&mut b, flat, DT), 0.0);
            fastest = fastest.min(b.vel.y);
            secs += DT;
            assert!(secs < 300.0);
        }
        assert!(fastest >= -SINK - 1e-9 && (200.0..250.0).contains(&secs), "{fastest} for {secs}");
        assert!(b.pos.x < 30.0);
    }

    #[test]
    fn a_charge_takes_it_so_far() {
        assert_eq!(range(holds()), 2000.0);
        assert!((takes(DVec3::ZERO, DVec3::new(0.0, 30.0, 2000.0)) - holds()).abs() < 0.01);
    }
}
