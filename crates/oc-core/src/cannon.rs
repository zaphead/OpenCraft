//! The cannon: how it's aimed, and the way of whatever it fires.
//!
//! A shot's way is one curve, known from the moment it leaves. The sight
//! draws it with the same sums the server flies it by, looking at the same
//! points along it, so what the sight shows is what happens.

use glam::{DVec3, IVec3};
use serde::{Deserialize, Serialize};

use crate::item::ItemId;
use crate::power::rating;

/// What pulls on something fired. It's gentler than on somebody jumping, or
/// a shot up to the islands would be over in a blink.
pub const PULL: f64 = 10.0;
/// Pieces of powder it can be charged with, and how fast a shot leaves on
/// none and on each more.
pub const CHARGES: u8 = 9;
const SLOWEST: f64 = 30.0;
const PER_CHARGE: f64 = 15.0;
/// Steps of its cranks to a degree.
pub const NOTCHES: u16 = 20;
const ROUND: u16 = 360 * NOTCHES;
const TILTS: (u16, u16) = (10 * NOTCHES, 89 * NOTCHES);
/// How high up the barrel turns, and how long it is.
pub const PIVOT: f64 = 1.0;
pub const BARREL: f64 = 1.7;
/// Points along a shot's way that are looked at, to a second. Even the
/// fastest skips no block on its way to the lowest ground.
pub const STEPS: u32 = 400;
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

/// What its three cranks are set to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Aim {
    /// In notches, to the right from north.
    pub turn: u16,
    /// Up from level.
    pub tilt: u16,
    pub charge: u8,
}

impl Default for Aim {
    fn default() -> Self {
        Self { turn: 0, tilt: 60 * NOTCHES, charge: 5 }
    }
}

impl Aim {
    /// Pointing the way somebody looks.
    pub fn facing(yaw: f32) -> Self {
        let turn = (-(yaw as f64).to_degrees() * NOTCHES as f64).round().rem_euclid(ROUND as f64) as u16 % ROUND;
        Self { turn, ..Default::default() }
    }

    /// Whatever numbers were sent, somewhere it can point.
    pub fn sound(self) -> Self {
        Self { turn: self.turn % ROUND, tilt: self.tilt.clamp(TILTS.0, TILTS.1), charge: self.charge.clamp(1, CHARGES) }
    }

    /// Turns two of the cranks by some notches: to the right, and up.
    pub fn cranked(self, right: i32, up: i32) -> Self {
        Self {
            turn: (self.turn as i32 + right).rem_euclid(ROUND as i32) as u16,
            tilt: (self.tilt as i32 + up).clamp(TILTS.0 as i32, TILTS.1 as i32) as u16,
            ..self
        }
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
        Path { from: at + DVec3::Y * PIVOT + along * BARREL, vel: along * (SLOWEST + PER_CHARGE * self.charge as f64) }
    }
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

/// Watt-hours an electric cannon holds, and what a shot takes of them: all of
/// it at the highest charge, and an even part of that for each below.
pub fn holds() -> f32 {
    rating("electric_cannon").map_or(0.0, |r| r.capacity)
}

pub fn takes_charge(charge: u8) -> f32 {
    holds() * charge as f32 / CHARGES as f32
}

/// How far a crank goes in a tick, held for so many: a tap is one notch, and
/// it gets faster the longer it's held.
pub fn cranks(held: u32) -> i32 {
    match held {
        1 => 1,
        2..=6 => 0,
        7..=24 => 1,
        25..=50 => 5,
        51..=80 => 14,
        _ if held > 80 => 32,
        _ => 0,
    }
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
    fn cranks_turn_all_round_and_stop_at_the_ends() {
        let a = Aim { turn: 1, tilt: TILTS.1 - 1, charge: 3 };
        assert_eq!(a.cranked(-3, 5), Aim { turn: ROUND - 2, tilt: TILTS.1, charge: 3 });
        assert_eq!(Aim { turn: 9999, tilt: 0, charge: 0 }.sound(), Aim { turn: 9999 - ROUND, tilt: TILTS.0, charge: 1 });
        // Looking east, then the way it points.
        let east = Aim::facing(-std::f32::consts::FRAC_PI_2);
        assert_eq!(east.turn_degrees(), 90.0);
        let v = Aim { tilt: TILTS.0, ..east }.along();
        assert!(v.x > 0.9 && v.z.abs() < 1e-9 && (v.length() - 1.0).abs() < 1e-9);
        // A tap is a notch, and holding on gets anywhere.
        assert_eq!((1..=6).map(cranks).sum::<i32>(), 1);
        assert!((1..=400).map(cranks).sum::<i32>() > ROUND as i32);
    }

    #[test]
    fn a_full_charge_reaches_the_islands_and_a_small_one_the_next() {
        let up = |charge, tilt| Aim { turn: 0, tilt: tilt * NOTCHES, charge }.path(DVec3::ZERO);
        let high = |p: Path| p.at(p.top()).y;
        assert!(high(up(9, 82)) > 1250.0 && high(up(8, 82)) > 1080.0 && high(up(6, 89)) < 800.0);
        // Up from the stony world and down on home, well past its edge.
        let p = up(8, 81);
        let land = p.at(p.down_to(1005.0));
        assert!((land.y - 1005.0).abs() < 0.5 && (350.0..700.0).contains(&-land.z), "{land}");
        let secs = p.down_to(1005.0) as f64 / STEPS as f64;
        assert!((15.0..25.0).contains(&secs), "{secs} seconds of flight");
        // One piece goes a couple of hundred blocks along.
        let p = up(1, 45);
        assert!((150.0..260.0).contains(&-p.at(p.down_to(0.0)).z));
        // Never that high: from its top, then.
        assert_eq!(p.down_to(5000.0), p.top());
    }

    #[test]
    fn following_a_path_misses_nothing_and_can_be_done_in_parts() {
        let p = Aim { turn: 700, tilt: 80 * NOTCHES, charge: CHARGES }.path(DVec3::new(0.5, 0.0, 0.5));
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
