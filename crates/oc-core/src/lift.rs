//! A lift: a platform on a cable that a winch lets down and draws up. How
//! fast it goes, how it slows down, and what may be in its way.

use glam::{DVec3, IVec3};

use crate::BlockId;
use crate::block::blocks::*;
use crate::physics::Aabb;

/// Blocks a second at full power, and how much of that it gains or loses in
/// a second.
pub const TOP_SPEED: f64 = 50.0;
pub const GAIN: f64 = 7.0;
/// How far the platform reaches from its middle, in whole blocks.
pub const REACH: i32 = 1;
/// How high its floor is.
pub const FLOOR: f64 = 0.25;
/// How far below its winch it hangs once it's all the way up: there's room to
/// stand in between.
pub const HANGS: i32 = 4;
/// Blocks of cable in one piece, and the most pieces a winch takes.
pub const PER_CABLE: i32 = 16;
pub const CABLE_MOST: u16 = 80;
/// It never goes looking for the ground below this.
const DEEPEST: i32 = -200;

/// How fast it may go with `left` blocks to go, and still stop there: losing
/// `g` a tick from here on, it arrives exactly.
fn allowed(left: f64, g: f64, dt: f64) -> f64 {
    let ticks = left / dt;
    // After `k` ticks of slowing down it has gone g * k * (k + 1) / 2.
    let k = (((8.0 * ticks / g + 1.0).sqrt() - 1.0) / 2.0).floor();
    k * g + (ticks - g * k * (k + 1.0) / 2.0) / (k + 1.0)
}

/// Moves a platform at height `y` towards `to` for one tick, at most as fast
/// as `top`. Returns where it is then, and how fast it goes.
pub fn step(y: f64, vel: f64, to: f64, top: f64, dt: f64) -> (f64, f64) {
    let way = if to >= y { 1.0 } else { -1.0 };
    let (left, going, g) = ((to - y).abs(), vel * way, GAIN * dt);
    if left < 1e-9 {
        return (to, 0.0);
    }
    // Going the other way, it has to stop first.
    if going < 0.0 {
        let vel = (going + g).min(0.0) * way;
        return (y + vel * dt, vel);
    }
    let want = allowed(left, g, dt).min(top.max(0.0));
    let going = want.clamp(going - g, going + g).max(0.0);
    // Whatever has only just got in the way stops it dead.
    if going * dt >= left - 1e-9 {
        return (to, going * way);
    }
    (y + going * dt * way, going * way)
}

/// How far it goes on while it slows down as gently as it can.
pub fn stops_in(vel: f64) -> f64 {
    vel * vel / (2.0 * GAIN)
}

/// The first whole block it can stop at gently, on its way to `to`. Standing
/// between two, that's the next one along.
pub fn halt(y: f64, vel: f64, to: i32) -> i32 {
    let up = if vel == 0.0 { to as f64 >= y } else { vel > 0.0 };
    if up {
        let at = (y + stops_in(vel) - 1e-6).ceil() as i32;
        if to as f64 >= y { at.min(to) } else { at }
    } else {
        let at = (y - stops_in(vel) + 1e-6).floor() as i32;
        if to as f64 <= y { at.max(to) } else { at }
    }
}

/// The height of the platform once it's all the way up.
pub fn top(winch: IVec3) -> i32 {
    winch.y - HANGS
}

/// The lowest it gets on so many pieces of cable.
pub fn lowest(winch: IVec3, cable: u16) -> i32 {
    (winch.y - cable as i32 * PER_CABLE).clamp(DEEPEST, top(winch))
}

/// Where the middle of its underside is, at height `y`.
pub fn place(winch: IVec3, y: f64) -> DVec3 {
    DVec3::new(winch.x as f64 + 0.5, y, winch.z as f64 + 0.5)
}

/// The cells the platform is in, or passes, at a height.
pub fn cells(winch: IVec3, y: i32) -> impl Iterator<Item = IVec3> {
    (-REACH..=REACH).flat_map(move |z| (-REACH..=REACH).map(move |x| IVec3::new(winch.x + x, y, winch.z + z)))
}

/// The room there has to be for it and whoever stands on it.
pub fn room(winch: IVec3, y: f64) -> Aabb {
    let (at, r) = (place(winch, y), REACH as f64 + 0.5);
    Aabb { min: at - DVec3::new(r, 0.0, r), max: at + DVec3::new(r, HANGS as f64 - 1.0, r) }
}

/// Whether a block is in a lift's way. Its own floor isn't.
pub fn blocks_way(b: BlockId) -> bool {
    b.def().solid && b != LIFT_FLOOR
}

/// What there is below a winch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shaft {
    /// It's clear down to a landing, or to the end of the cable: that's how
    /// low the platform gets.
    Landing(i32),
    /// What it would come to first, with no landing.
    Ground(IVec3),
    CableEnd(i32),
    /// Something is in the way of getting to the landing, or right under
    /// the winch.
    Blocked(IVec3),
}

/// Looks down from a winch as far as its cable goes. `None` if there's land
/// on the way that isn't loaded: `missing` is told of each such cell.
pub fn look_down(winch: IVec3, cable: u16, at: impl Fn(IVec3) -> Option<BlockId>, mut missing: impl FnMut(IVec3)) -> Option<Shaft> {
    let (top, lowest) = (top(winch), lowest(winch, cable));
    let mut first: Option<IVec3> = None;
    let mut wet: Option<IVec3> = None;
    let mut unknown = false;
    let middle = |y: i32| IVec3::new(winch.x, y, winch.z);
    // One below the lowest it can go, for that's where its landing would be.
    for y in (lowest - 1..winch.y).rev() {
        if y < top && at(middle(y)) == Some(LIFT_LANDING) {
            return (!unknown).then(|| first.map_or(Shaft::Landing(y + 1), Shaft::Blocked));
        }
        for p in cells(winch, y) {
            let Some(b) = at(p) else {
                unknown = true;
                missing(p);
                continue;
            };
            if blocks_way(b) {
                first.get_or_insert(p);
            } else if b.is_water() {
                wet.get_or_insert(p);
            }
        }
    }
    if unknown {
        return None;
    }
    // With no landing it stops above whatever comes first.
    let ground = first.into_iter().chain(wet).max_by_key(|p| p.y);
    Some(match ground {
        Some(p) if p.y >= top => Shaft::Blocked(p),
        Some(p) if p.y >= lowest => Shaft::Ground(p),
        _ => Shaft::CableEnd(lowest),
    })
}

/// People stay just where they stood: which of the places on the platform is
/// nearest to somewhere on it, and where that is.
const ACROSS: usize = 16;
pub const PLACES: usize = ACROSS * ACROSS;
const WIDE: f64 = REACH as f64 * 2.0 + 1.0;

const fn along(n: usize) -> f64 {
    (n as f64 + 0.5) * WIDE / ACROSS as f64 - WIDE / 2.0
}

pub(crate) static SEATS: [DVec3; PLACES] = {
    let mut out = [DVec3::ZERO; PLACES];
    let mut i = 0;
    while i < PLACES {
        out[i] = DVec3::new(along(i % ACROSS), FLOOR, along(i / ACROSS));
        i += 1;
    }
    out
};

/// The free place nearest to an offset from the platform's middle.
pub fn nearest_place(off: DVec3, taken: impl Fn(usize) -> bool) -> Option<u8> {
    let far = |i: &usize| (SEATS[*i] - off).with_y(0.0).length_squared();
    (0..PLACES).filter(|i| !taken(*i)).min_by(|a, b| far(a).total_cmp(&far(b))).map(|i| i as u8)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustc_hash::FxHashMap;

    const DT: f64 = 0.05;

    /// Runs one to its end. Returns the seconds it took, having checked that
    /// it never jolts.
    fn ride(from: f64, to: f64, top: impl Fn(f64) -> f64) -> f64 {
        let (mut y, mut vel, mut ticks) = (from, 0.0, 0);
        while (y, vel) != (to, 0.0) {
            let (y2, vel2) = step(y, vel, to, top(ticks as f64 * DT), DT);
            assert!((vel2 - vel).abs() <= GAIN * DT + 1e-9, "from {vel} to {vel2} at {y}");
            assert!((y2 - y).abs() <= TOP_SPEED * DT + 1e-9);
            assert!((from.min(to)..=from.max(to)).contains(&y2), "past its end: {y2}");
            (y, vel) = (y2, vel2);
            ticks += 1;
            assert!(ticks < 200_000, "it never gets there: {y} at {vel}");
        }
        ticks as f64 * DT
    }

    #[test]
    fn a_thousand_blocks_take_what_was_promised() {
        for (level, secs) in [(1.0, 27.0), (0.5, 43.5), (0.4, 53.0), (0.1, 200.5)] {
            for (from, to) in [(1000.0, 0.0), (0.0, 1000.0)] {
                let took = ride(from, to, |_| TOP_SPEED * level);
                assert!((took - secs).abs() < 1.0, "at {level}: {took}");
            }
        }
    }

    #[test]
    fn it_never_jolts_whatever_the_distance_or_the_power() {
        for tenth in 1..900 {
            ride(0.0, tenth as f64 * 0.37, |_| TOP_SPEED);
        }
        // Too short to get up to speed: it starts slowing halfway.
        let took = ride(0.0, 40.0, |_| TOP_SPEED);
        assert!((took - 2.0 * (40.0f64 / GAIN).sqrt()).abs() < 0.2, "{took}");
        // The power comes and goes, down to none at all.
        ride(900.0, 10.0, |t| if (t / 6.0) as i32 % 3 == 0 { 0.0 } else { 30.0 });
    }

    #[test]
    fn it_turns_round_smoothly_and_stops_dead_only_when_it_must() {
        let (mut y, mut vel) = (700.0, -TOP_SPEED);
        let mut lowest = y;
        while vel < 0.0 {
            let (y2, vel2) = step(y, vel, 1100.0, TOP_SPEED, DT);
            // As hard as it can all the way, but for the last bit.
            assert!((vel2 - vel - GAIN * DT).abs() < 1e-9 || vel2 >= 0.0 && vel2 - vel <= GAIN * DT);
            (y, vel) = (y2, vel2);
            lowest = y.min(lowest);
        }
        assert!((700.0 - lowest - stops_in(TOP_SPEED)).abs() < 2.0, "it stopped after {}", 700.0 - lowest);
        // Something 10 blocks ahead that wasn't there before.
        let (mut y, mut vel) = (100.0, -35.0);
        for _ in 0..20 {
            (y, vel) = step(y, vel, 90.0, 35.0, DT);
            assert!(y >= 90.0);
        }
        assert_eq!((y, vel), (90.0, 0.0));
    }

    fn look(m: &FxHashMap<IVec3, BlockId>, cable: u16) -> Shaft {
        let winch = IVec3::new(5, 100, 5);
        look_down(winch, cable, |p| Some(m.get(&p).copied().unwrap_or(AIR)), |_| {}).unwrap()
    }

    #[test]
    fn it_goes_to_its_landing_or_the_ground_or_the_end_of_its_cable() {
        let mut m = FxHashMap::default();
        assert_eq!(look(&m, 2), Shaft::CableEnd(68));
        // Its own floor is no hindrance.
        for p in cells(IVec3::new(5, 100, 5), 96) {
            m.insert(p, LIFT_FLOOR);
        }
        for p in (0..11).flat_map(|x| (0..11).map(move |z| IVec3::new(x, 30, z))) {
            m.insert(p, STONE);
        }
        assert_eq!(look(&m, 2), Shaft::CableEnd(68));
        assert_eq!(look(&m, 9), Shaft::Ground(IVec3::new(4, 30, 4)));
        // Water is as good as ground to somebody who hasn't been there.
        m.insert(IVec3::new(4, 40, 4), WATER);
        assert_eq!(look(&m, 9), Shaft::Ground(IVec3::new(4, 40, 4)));
        m.insert(IVec3::new(5, 30, 5), LIFT_LANDING);
        assert_eq!(look(&m, 9), Shaft::Landing(31));
        // A landing off to the side isn't its own.
        m.insert(IVec3::new(4, 60, 5), LIFT_LANDING);
        assert_eq!(look(&m, 9), Shaft::Blocked(IVec3::new(4, 60, 5)));
        m.remove(&IVec3::new(4, 60, 5));
        // Something beside the shaft doesn't matter, and in it does.
        m.insert(IVec3::new(7, 60, 5), STONE);
        assert_eq!(look(&m, 9), Shaft::Landing(31));
        m.insert(IVec3::new(6, 60, 6), LOG);
        m.insert(IVec3::new(6, 50, 6), LOG);
        assert_eq!(look(&m, 9), Shaft::Blocked(IVec3::new(6, 60, 6)));
        // Even over the heads of those on it.
        m.insert(IVec3::new(5, 98, 4), STONE);
        assert_eq!(look(&m, 9), Shaft::Blocked(IVec3::new(5, 98, 4)));
        m.remove(&IVec3::new(5, 30, 5));
        assert_eq!(look(&m, 9), Shaft::Blocked(IVec3::new(5, 98, 4)));
    }

    #[test]
    fn it_waits_for_land_that_isnt_there_yet() {
        let mut asked = Vec::new();
        let at = |p: IVec3| (p.y > 60).then_some(AIR);
        assert_eq!(look_down(IVec3::new(5, 100, 5), 5, at, |p| asked.push(p)), None);
        assert_eq!(asked.len(), 9 * (60 - 19 + 1));
    }

    #[test]
    fn everybody_keeps_their_place() {
        let mut taken = [false; PLACES];
        for (x, z) in [(0.0, 0.0), (0.0, 0.0), (1.4, -1.4), (-0.7, 0.33), (1.6, 1.6)] {
            let off = DVec3::new(x, 0.3, z);
            let p = nearest_place(off, |i| taken[i]).unwrap() as usize;
            assert!(!taken[p] && (SEATS[p] - off).with_y(0.0).length() < 0.4);
            taken[p] = true;
        }
        assert_eq!(nearest_place(DVec3::ZERO, |_| true), None);
    }
}
