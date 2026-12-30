//! The cannon: how it's aimed, and the way of whatever it fires.
//!
//! A shot's way is one curve, known from the moment it leaves. The sight
//! draws it with the same sums the server flies it by, looking at the same
//! points along it, so what the sight shows is what happens.

use glam::{DVec3, IVec3};
use serde::{Deserialize, Serialize};

use crate::item::ItemId;
use crate::power::rating;

/// What pulls on something fired: the same as on everybody who falls.
pub const PULL: f64 = crate::physics::GRAVITY;
/// How much power it can be set to, in percent, and how fast a shot leaves on
/// all of it. On half of that it's half as fast.
pub const FULL: u8 = 100;
pub const FASTEST: f64 = 300.0;
/// Percent that a piece of powder is good for.
const PER_PIECE: u8 = 10;
/// Steps to a degree. At full power the steepest shots up to the islands
/// still shift by less than a block for each.
pub const NOTCHES: u16 = 100;
const ROUND: u16 = 360 * NOTCHES;
/// How high it is, how high up the barrel turns, and how long that is.
pub const TALL: f64 = 1.35;
pub const PIVOT: f64 = 1.0;
pub const BARREL: f64 = 1.7;
/// How far its underside is from what it hangs from, upside down, and how
/// much lower whoever works it is then.
pub const HANGS: f64 = TALL + 0.01;
pub const PERCH: f64 = 0.65;
/// Points along a shot's way that are looked at, to a second. Even the
/// fastest skips no block on its way to the lowest ground.
pub const STEPS: u32 = 800;
/// The last of them: nothing is in the air for longer.
pub const LAST: u32 = 60 * STEPS;
/// Under all there is.
pub const FLOOR: f64 = -200.0;
/// A bag opens its parachute this far above where it will land, and comes
/// down this fast.
pub const OPENS: f64 = 60.0;
pub const BAG_SINK: f64 = 4.0;

/// Slots of a cannon's hold: powder, a bag, and what goes in the bag.
pub const POWDER: usize = 0;
pub const BAG: usize = 1;
pub const CARGO: usize = 2;

/// How it's set.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aim {
    /// In notches, to the right from north.
    pub turn: u16,
    /// Up from level, or down for one that hangs upside down.
    pub tilt: i16,
    /// 0 to 100 percent.
    pub power: u8,
}

impl Default for Aim {
    fn default() -> Self {
        Self { turn: 0, tilt: 60 * NOTCHES as i16, power: 50 }
    }
}

impl Aim {
    /// Pointing the way somebody looks.
    pub fn facing(yaw: f32) -> Self {
        let d = Self::default();
        Self::along_view(yaw, (d.tilt_degrees() as f32).to_radians(), d.power)
    }

    /// Pointing the way somebody looks, as far up as it goes, or down for one
    /// that hangs.
    pub fn along_view(yaw: f32, pitch: f32, power: u8) -> Self {
        let notches = |a: f64| (a.to_degrees() * NOTCHES as f64).round();
        let turn = notches(-yaw as f64).rem_euclid(ROUND as f64) as u16;
        Self { turn, tilt: notches(pitch as f64) as i16, power }.sound()
    }

    /// Whatever numbers were sent, somewhere it can point.
    pub fn sound(self) -> Self {
        let (lo, hi) = tilts(self.hangs());
        Self { turn: self.turn % ROUND, tilt: self.tilt.clamp(lo, hi), power: self.power.min(FULL) }
    }

    /// Whether it's for one that hangs upside down.
    pub fn hangs(self) -> bool {
        self.tilt < 0
    }

    /// The same for one that hangs, or that stands.
    pub fn over(self, hangs: bool) -> Self {
        let tilt = self.tilt.saturating_abs();
        Self { tilt: if hangs { -tilt } else { tilt }, ..self }
    }

    pub fn turn_degrees(self) -> f64 {
        self.turn as f64 / NOTCHES as f64
    }

    pub fn tilt_degrees(self) -> f64 {
        self.tilt as f64 / NOTCHES as f64
    }

    /// As a player's yaw.
    pub fn yaw(self) -> f64 {
        -self.turn_degrees().to_radians()
    }

    /// The way the barrel points.
    pub fn along(self) -> DVec3 {
        let ((sy, cy), (sp, cp)) = (self.yaw().sin_cos(), self.tilt_degrees().to_radians().sin_cos());
        DVec3::new(-sy * cp, sp, -cy * cp)
    }

    /// What it would fire, standing at `at`.
    pub fn path(self, at: DVec3) -> Path {
        let along = self.along();
        Path { from: at + DVec3::Y * pivot(self.hangs()) + along * BARREL, vel: along * speed(self.power) }
    }
}

/// How far down and up it tilts. One that hangs can point straight down, but
/// what's shot straight up would come down on the cannon.
pub fn tilts(hangs: bool) -> (i16, i16) {
    let (lo, hi) = if hangs { (-90, -10) } else { (10, 89) };
    (lo * NOTCHES as i16, hi * NOTCHES as i16)
}

/// How far above its underside the barrel turns.
pub fn pivot(hangs: bool) -> f64 {
    if hangs { HANGS - PIVOT } else { PIVOT }
}

/// How fast a shot leaves.
fn speed(power: u8) -> f64 {
    FASTEST * power as f64 / FULL as f64
}

/// How far off a shot comes down to `up` above the cannon's foot, if it gets
/// there at all.
fn reach(power: u8, tilt: f64, up: f64) -> Option<f64> {
    let v = speed(power);
    let (sin, cos) = tilt.sin_cos();
    let over = (v * sin).powi(2) - 2.0 * PULL * (up - pivot(tilt < 0.0) - BARREL * sin);
    let falls = v * sin + over.max(0.0).sqrt();
    (over > 0.0 && falls > 0.0).then(|| cos * (BARREL + v * falls / PULL))
}

/// Ways to come down on a place from a cannon at `foot`, at every percent of
/// power: the fastest first, which are flat and take a lot of it.
/// One that `hangs` shoots down.
pub fn aims_at(foot: DVec3, to: DVec3, hangs: bool) -> Vec<Aim> {
    let by = to - foot;
    let yaw = (-by.x).atan2(-by.z);
    let off = by.with_y(0.0).length();
    // Going by half degrees, from level.
    let (lo, hi) = tilts(hangs);
    let [a, b] = [lo, hi].map(|t| t.unsigned_abs() / NOTCHES * 2);
    let (lo, hi, way) = (a.min(b), a.max(b), if hangs { -0.5 } else { 0.5 });
    let mut out = Vec::new();
    for power in 0..=FULL {
        let past = |tilt: f64| reach(power, tilt, by.y).map(|r| r - off - 1e-6);
        for half in (lo..hi).rev() {
            let (mut a, mut b) = ((half as f64 * way).to_radians(), ((half + 1) as f64 * way).to_radians());
            let (Some(at_a), Some(at_b)) = (past(a), past(b)) else { continue };
            if (at_a > 0.0) == (at_b > 0.0) {
                continue;
            }
            for _ in 0..30 {
                let mid = (a + b) / 2.0;
                if past(mid).is_some_and(|m| (m > 0.0) == (at_a > 0.0)) { a = mid } else { b = mid }
            }
            out.push(Aim::along_view(yaw as f32, a as f32, power));
        }
    }
    out.sort_by_cached_key(|a| a.path(foot).down_to(to.y));
    out
}

/// Which way to look (yaw and pitch) for a shot to come down so many blocks
/// to the right of where it does now, and further away. `up` is how high
/// above the cannon's foot that is.
pub fn slide(yaw: f64, pitch: f64, power: u8, up: f64, right: f64, away: f64) -> (f64, f64) {
    let reach = |tilt| reach(power, tilt, up);
    let Some(now) = reach(pitch) else { return (yaw, pitch) };
    let yaw = yaw - right / now.max(20.0);
    const BIT: f64 = 1e-4;
    let (Some(a), Some(b)) = (reach(pitch - BIT), reach(pitch + BIT)) else { return (yaw, pitch) };
    // A little at a time, and never past the way that goes furthest.
    let next = pitch + (away * 2.0 * BIT / (b - a)).clamp(-0.03, 0.03);
    let better = away != 0.0 && reach(next).is_some_and(|r| (r - now) * away > 0.0);
    (yaw, if better { next } else { pitch })
}

/// The way of a shot.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Path {
    pub from: DVec3,
    pub vel: DVec3,
}

impl Path {
    /// Where it is after some steps.
    pub fn at(&self, step: u32) -> DVec3 {
        let t = step as f64 / STEPS as f64;
        self.from + self.vel * t - DVec3::Y * (PULL * t * t / 2.0)
    }

    pub fn vel_at(&self, step: u32) -> DVec3 {
        self.vel - DVec3::Y * (PULL * step as f64 / STEPS as f64)
    }

    /// Its highest point.
    pub fn top(&self) -> u32 {
        (self.vel.y.max(0.0) / PULL * STEPS as f64) as u32
    }

    /// The last step at which it's still at least so high, coming down. Its
    /// highest point, if it never is.
    pub fn down_to(&self, y: f64) -> u32 {
        let over = self.vel.y * self.vel.y + 2.0 * PULL * (self.from.y - y);
        if over <= 0.0 {
            return self.top();
        }
        (((self.vel.y + over.sqrt()) / PULL * STEPS as f64) as u32).max(self.top())
    }

    /// Goes along it from one step to another, showing `look` every cell it
    /// comes to, until that finds something. Gives the last step before it.
    pub fn follow<T>(&self, from: u32, to: u32, mut look: impl FnMut(IVec3) -> Option<T>) -> Option<(u32, T)> {
        let mut cell = None;
        for step in from..=to.min(LAST) {
            let c = self.at(step).floor().as_ivec3();
            if cell.replace(c) != Some(c)
                && let Some(found) = look(c)
            {
                return Some((step.saturating_sub(1), found));
            }
        }
        None
    }
}

/// Pieces of powder that a shot takes: one for every ten percent, and never
/// none.
pub fn takes_powder(power: u8) -> u8 {
    power.div_ceil(PER_PIECE).max(1)
}

/// Watt-hours an electric cannon holds, and what a shot takes of them: all of
/// it at full power, less for less, and never under a tenth.
pub fn holds() -> f32 {
    rating("electric_cannon").map_or(0.0, |r| r.capacity)
}

pub fn takes_charge(power: u8) -> f32 {
    holds() * power.max(PER_PIECE) as f32 / FULL as f32
}

/// How hard somebody hits the ground coming down this fast, as the height of
/// a fall that ends the same.
pub fn as_a_fall(down: f64) -> f64 {
    down.max(0.0).powi(2) / (2.0 * crate::physics::GRAVITY)
}

/// What each slot of a cannon is for.
pub(crate) fn takes(slot: usize, item: ItemId) -> bool {
    match slot {
        POWDER => item.def().name == "powder",
        BAG => item.def().name == "cargo_bag",
        _ => true,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_points_the_way_you_look_as_far_as_it_goes() {
        assert_eq!(Aim { turn: 40000, tilt: 0, power: 200 }.sound(), Aim { turn: 40000 - ROUND, tilt: tilts(false).0, power: FULL });
        // Looking east, then the way it points.
        let east = Aim::facing(-std::f32::consts::FRAC_PI_2);
        assert_eq!(east.turn_degrees(), 90.0);
        let v = Aim { tilt: tilts(false).0, ..east }.along();
        assert!(v.x > 0.9 && v.z.abs() < 1e-9 && (v.length() - 1.0).abs() < 1e-9);
        assert_eq!(Aim::along_view(0.0, 0.0, 4), Aim { turn: 0, tilt: tilts(false).0, power: 4 });
        assert_eq!(Aim::along_view(0.0, -9.0, 4), Aim { turn: 0, tilt: tilts(true).0, power: 4 });
        assert_eq!(Aim { tilt: i16::MIN, ..east }.sound().tilt, tilts(true).0);
        // Looking along it leaves it as it is.
        for i in 0..ROUND {
            let a = Aim { turn: i, tilt: tilts(false).0 + (i % (tilts(false).1 - tilts(false).0) as u16) as i16, power: 7 }.over(i % 2 == 1);
            let (yaw, pitch) = ((a.yaw() as f32).rem_euclid(std::f32::consts::TAU), a.tilt_degrees().to_radians() as f32);
            assert_eq!(Aim::along_view(yaw, pitch, 7), a);
        }
    }

    #[test]
    fn one_that_hangs_shoots_down_as_one_that_stands_shoots_up() {
        let foot = DVec3::new(0.5, 1000.0 - HANGS, 0.5);
        // The barrel turns as far from the block it's on, and is as long.
        let (up, down) = (Aim::facing(0.4), Aim::facing(0.4).over(true));
        let (a, b) = (up.path(DVec3::ZERO), down.path(DVec3::ZERO));
        assert!((a.from.y - (HANGS - b.from.y)).abs() < 1e-9 && a.vel.y == -b.vel.y && a.vel.with_y(0.0) == b.vel.with_y(0.0));
        for (to, some) in [(DVec3::new(0.5, 60.0, 0.5), true), (DVec3::new(0.5, 60.0, 40.5), true), (DVec3::new(-900.5, 70.0, 300.5), true), (DVec3::new(200.5, 940.0, 0.5), true), (DVec3::new(200.5, 980.0, 0.5), false), (DVec3::new(100.5, 1000.0, 0.5), false)] {
            let ways = aims_at(foot, to, true);
            assert_eq!(!ways.is_empty(), some, "{to}");
            for w in &ways {
                let p = w.path(foot);
                let end = p.at(p.down_to(to.y));
                assert!(w.hangs() && (end - to).length() < 1.2, "{w:?} ends at {end}, not {to}");
            }
        }
    }

    #[test]
    fn the_fastest_way_is_flat_and_at_full_power() {
        let foot = DVec3::new(0.5, 60.0, 0.5);
        for (to, hangs) in [(DVec3::new(600.5, 1000.0, 0.5), false), (DVec3::new(600.5, 62.0, 0.5), false), (DVec3::new(300.5, -900.0, 0.5), true)] {
            let ways = aims_at(foot, to, hangs);
            let secs = |a: &Aim| a.path(foot).down_to(to.y);
            assert!(ways.len() > 1 && ways.windows(2).all(|w| secs(&w[0]) <= secs(&w[1])));
            let of_power = |p: u8| ways.iter().filter(move |a| a.power == p).map(|a| a.tilt);
            assert!(hangs == (ways[0].power == FULL && of_power(FULL).count() == 1) || ways[0].tilt == of_power(ways[0].power).min().unwrap(), "{ways:?}");
        }
    }

    #[test]
    fn every_way_to_a_place_ends_there() {
        let foot = DVec3::new(420.5, 60.0, 0.5);
        for (to, some) in [(DVec3::new(0.5, 1002.0, 30.5), true), (DVec3::new(300.5, 70.0, -200.5), true), (DVec3::new(420.5, 40.0, 100.5), true), (DVec3::new(5000.0, 60.0, 0.0), false)] {
            let ways = aims_at(foot, to, false);
            assert_eq!(!ways.is_empty(), some, "{to}");
            for w in &ways {
                let p = w.path(foot);
                let end = p.at(p.down_to(to.y));
                assert!((end - to).length() < 1.2, "{w:?} ends at {end}, not {to}");
            }
            assert!(ways.is_sorted_by_key(|w| w.path(foot).down_to(to.y)));
        }
    }

    #[test]
    fn where_a_shot_lands_slides_the_way_you_push_it() {
        // High shots and flat ones, up to the islands and along the ground.
        for (tilt, power, up) in [(84.0f64, 100, 1000.0), (70.0, 100, 1000.0), (80.0, 33, 0.0), (25.0, 67, 0.0)] {
            let lands = |yaw: f64, pitch: f64| {
                let along = DVec3::new(-yaw.sin() * pitch.cos(), pitch.sin(), -yaw.cos() * pitch.cos());
                let p = Path { from: DVec3::Y * PIVOT + along * BARREL, vel: along * speed(power) };
                p.at(p.down_to(up))
            };
            let (yaw, pitch) = (0.0, tilt.to_radians());
            let was = lands(yaw, pitch);
            for (right, away) in [(3.0, 0.0), (-3.0, 0.0), (0.0, 3.0), (0.0, -3.0)] {
                let (y, p) = slide(yaw, pitch, power, up, right, away);
                let by = lands(y, p) - was;
                assert!((by.x - right).abs() < 0.6 && (-by.z - away).abs() < 0.6, "{tilt} up: pushed {right} {away}, went {by}");
            }
        }
        // It goes no further than it can.
        let (mut pitch, mut before) = (1.2, 0.0);
        for _ in 0..2000 {
            before = pitch;
            pitch = slide(0.0, pitch, 55, 0.0, 0.0, 2.0).1;
        }
        assert!((pitch - before).abs() < 1e-3 && (40.0..50.0).contains(&pitch.to_degrees()), "{}", pitch.to_degrees());
    }

    #[test]
    fn full_power_reaches_the_islands_and_a_little_the_next() {
        let up = |power, tilt| Aim { turn: 0, tilt: tilt * NOTCHES as i16, power }.path(DVec3::ZERO);
        let high = |p: Path| p.at(p.top()).y;
        assert!(high(up(100, 82)) > 1250.0 && high(up(90, 82)) > 1080.0 && high(up(66, 89)) < 800.0);
        // Thrown straight up, as anything is: the square of its speed.
        for power in [20, 50, 100] {
            let v = 3.0 * power as f64;
            assert!((high(up(power, 89)) - v * v / 64.0).abs() < 4.0, "{power}%");
        }
        // Up from the stony world and down on home, well past its edge.
        let p = up(89, 81);
        let land = p.at(p.down_to(1005.0));
        assert!((land.y - 1005.0).abs() < 0.5 && (350.0..700.0).contains(&-land.z), "{land}");
        let secs = p.down_to(1005.0) as f64 / STEPS as f64;
        assert!((8.0..12.0).contains(&secs), "{secs} seconds of flight");
        assert_eq!([0, 1, 10, 11, 100].map(takes_powder), [1, 1, 1, 2, 10]);
        // Twice the power goes four times as far.
        let far = |power| {
            let p = up(power, 45);
            -p.at(p.down_to(0.0)).z
        };
        assert!((110.0..120.0).contains(&far(20)) && (440.0..460.0).contains(&far(40)), "{} {}", far(20), far(40));
        // Never that high: from its top, then.
        assert_eq!(p.down_to(5000.0), p.top());
    }

    #[test]
    fn following_a_path_misses_nothing_and_can_be_done_in_parts() {
        let p = Aim { turn: 700, tilt: 80 * NOTCHES as i16, power: FULL }.path(DVec3::new(0.5, 0.0, 0.5));
        let mut all = Vec::new();
        let look = |c| {
            all.push(c);
            None::<()>
        };
        assert!(p.follow(0, p.down_to(FLOOR), look).is_none());
        assert!(all.windows(2).all(|w| (w[0] - w[1]).abs().max_element() == 1), "it skips a block");
        // A floor under it is found at the same step, however it's looked for.
        let floor = |c: IVec3| (c.y < 0).then_some(c);
        let (whole, _) = p.follow(0, LAST, floor).unwrap();
        let parts = (0..).map(|i| p.follow(i * 777, i * 777 + 776, floor)).find_map(|f| f).unwrap().0;
        assert_eq!(whole, parts);
        assert!(p.at(whole).y >= 0.0 && p.at(whole + 1).y < 0.0);
    }
}
