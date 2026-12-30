//! Electricity, in numbers.
//!
//! Everything that makes, uses or stores power has its figures in one table
//! here, and one sum decides how well a grid runs: what it's given over what
//! it needs, and never more than the whole. Power is in watts, and what's
//! stored in watt-hours of the game's own time.

use glam::IVec3;
use serde::{Deserialize, Serialize};

use crate::BlockId;
use crate::block::blocks::*;

/// Twenty-four of these make a day. One lasts 50 seconds.
pub const TICKS_PER_HOUR: f32 = 1000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Gives as much of its watts as what drives it is strong.
    Source,
    /// Draws all its watts while it's at work, and nothing otherwise.
    Device,
    /// Makes up for what's missing, and takes what's left over.
    Battery,
}

/// What there is to know of something electric.
#[derive(Clone, Copy, Debug)]
pub struct Rating {
    /// The name of its item.
    pub name: &'static str,
    pub role: Role,
    /// The most it makes, or what it draws. Nothing for batteries.
    pub watts: f32,
    /// What drives a source.
    pub runs_on: &'static str,
    /// What the power level changes about a device, and when it draws.
    pub level_changes: &'static str,
    pub draws_when: &'static str,
    /// Watt-hours a battery holds, and the most watts out of and into it.
    pub capacity: f32,
    pub most: f32,
}

const fn source(name: &'static str, watts: f32, runs_on: &'static str) -> Rating {
    Rating { name, role: Role::Source, watts, runs_on, level_changes: "", draws_when: "", capacity: 0.0, most: 0.0 }
}

const fn device(name: &'static str, watts: f32, level_changes: &'static str, draws_when: &'static str) -> Rating {
    Rating { name, role: Role::Device, watts, runs_on: "", level_changes, draws_when, capacity: 0.0, most: 0.0 }
}

const fn battery(name: &'static str, capacity: f32, most: f32) -> Rating {
    Rating { name, role: Role::Battery, watts: 0.0, runs_on: "", level_changes: "", draws_when: "", capacity, most }
}

/// The whole of it. Nothing electric has a figure anywhere else.
pub const RATINGS: &[Rating] = &[
    source("water_wheel", 100.0, "running water"),
    device("electric_lamp", 10.0, "brightness", "it's on"),
    device("auto_door", 10.0, "speed", "it moves"),
    device("pump", 50.0, "flow", "it has water to move"),
    device("electric_furnace", 150.0, "how fast it smelts", "it smelts"),
    device("lift_winch", 1000.0, "top speed", "it moves"),
    battery("small_battery", 600.0, 200.0),
];

pub fn rating(name: &str) -> Option<&'static Rating> {
    RATINGS.iter().find(|r| r.name == name)
}

impl BlockId {
    /// Its line in the table. A generator has none of its own: what turns it
    /// decides.
    pub fn rating(self) -> Option<&'static Rating> {
        let f = self.family();
        matches!(f, WATER_WHEEL | ELECTRIC_LAMP | AUTO_DOOR | PUMP | ELECTRIC_FURNACE | LIFT_WINCH | SMALL_BATTERY).then(|| rating(f.def().name)).flatten()
    }
}

/// What a grid has and wants at a moment, all in watts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sums {
    /// From sources that cost nothing to run.
    pub supply: f32,
    pub demand: f32,
    /// What its batteries could give, and could take.
    pub give: f32,
    pub take: f32,
}

/// How that works out.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Balance {
    /// How well everything on the grid runs, 0..=1.
    pub level: f32,
    /// The share of what the batteries could give that they do, and of what
    /// they could take.
    pub giving: f32,
    pub taking: f32,
}

impl Sums {
    pub fn balance(&self) -> Balance {
        let short = (self.demand - self.supply).max(0.0);
        let spare = (self.supply - self.demand).max(0.0);
        let share = |of: f32, all: f32| if all > 0.0 { (of / all).min(1.0) } else { 0.0 };
        let level = if self.demand > 0.0 {
            ((self.supply + self.give) / self.demand).min(1.0)
        } else if self.supply + self.give > 0.0 {
            1.0
        } else {
            0.0
        };
        Balance { level, giving: share(short, self.give), taking: share(spare, self.take) }
    }
}

/// Steps of brightness a lamp has.
pub const LAMP_STEPS: u8 = 8;

/// The step a lamp takes at a power level, given the one it's at: it stays
/// there through small wobbles.
pub fn lamp_step(level: f32, now: u8) -> u8 {
    let at = level.clamp(0.0, 1.0) * LAMP_STEPS as f32;
    if (at - now as f32).abs() <= 0.6 && level > 0.0 && now > 0 && level < 1.0 { now } else { at.round() as u8 }
}

/// When a timer is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Hours {
    Night,
    Day,
    Evening,
}

impl Hours {
    pub const ALL: [Hours; 3] = [Hours::Night, Hours::Day, Hours::Evening];

    /// Whether that's now; `day` is the time of day, 0 at sunrise, half at
    /// sunset.
    pub fn on(self, day: f32) -> bool {
        match self {
            // On a little before it's dark, and off a little after.
            Hours::Night => !(0.02..0.47).contains(&day),
            Hours::Day => (0.02..0.47).contains(&day),
            Hours::Evening => (0.47..0.75).contains(&day),
        }
    }

    pub fn words(self) -> &'static str {
        match self {
            Hours::Night => "on at night",
            Hours::Day => "on by day",
            Hours::Evening => "on in the evening",
        }
    }
}

/// What somebody pointing at something electric is told.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Reading {
    pub pos: IVec3,
    pub part: PartReading,
    /// The grid it's on, if it's wired to anything.
    pub grid: Option<GridReading>,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum PartReading {
    Wire,
    /// Watts made now, and at best; `None` if there's nothing to turn it.
    Source(Option<(f32, f32)>),
    /// Watts drawn now.
    Device(f32),
    /// Watts drawn now, and the blocks of cable on it, if there's a platform
    /// to hang from it.
    Winch { draws: f32, cable: Option<u32> },
    /// Watt-hours in it.
    Battery(f32),
    Switch(bool),
    Timer(bool, Hours),
    Sensor(bool),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GridReading {
    pub supply: f32,
    pub demand: f32,
    pub level: f32,
    /// Watt-hours in its batteries, of how many, and the watts going in
    /// (or out, below nothing).
    pub stored: f32,
    pub capacity: f32,
    pub charging: f32,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ItemId;

    #[test]
    fn every_entry_is_real_and_has_what_its_role_needs() {
        for r in RATINGS {
            let item = ItemId::by_name(r.name).unwrap_or_else(|| panic!("{} isn't a thing", r.name));
            let block = item.block().unwrap();
            assert_eq!(block.rating().map(|b| b.name), Some(r.name));
            assert_eq!(RATINGS.iter().filter(|o| o.name == r.name).count(), 1);
            match r.role {
                Role::Source => assert!(r.watts > 0.0 && !r.runs_on.is_empty()),
                Role::Device => assert!(r.watts > 0.0 && !r.level_changes.is_empty() && !r.draws_when.is_empty()),
                Role::Battery => assert!(r.capacity > 0.0 && r.most > 0.0),
            }
        }
        // And everything a wire can be joined to has one, but the generator.
        for b in BlockId::all().filter(|b| crate::wire::is_body(*b) || b.family() == ELECTRIC_LAMP) {
            assert!(b == GENERATOR || b.rating().is_some(), "{}", b.def().name);
        }
    }

    #[test]
    fn the_level_is_supply_over_demand_and_never_more_than_all() {
        let at = |supply, demand, give, take| Sums { supply, demand, give, take }.balance();
        assert_eq!(at(60.0, 100.0, 0.0, 0.0).level, 0.6);
        assert_eq!(at(300.0, 100.0, 0.0, 0.0).level, 1.0);
        assert_eq!(at(0.0, 100.0, 0.0, 0.0).level, 0.0);
        assert_eq!((at(100.0, 0.0, 0.0, 0.0).level, at(0.0, 0.0, 0.0, 0.0).level), (1.0, 0.0));
        // One wheel, six lamps and a pump: the example in the plan.
        assert!((at(100.0, 110.0, 0.0, 0.0).level - 0.909).abs() < 0.001);
        // Batteries make up only what's missing, and take only what's spare.
        assert_eq!(at(100.0, 150.0, 200.0, 50.0), Balance { level: 1.0, giving: 0.25, taking: 0.0 });
        assert_eq!(at(150.0, 50.0, 200.0, 200.0), Balance { level: 1.0, giving: 0.0, taking: 0.5 });
        assert_eq!(at(0.0, 400.0, 200.0, 200.0), Balance { level: 0.5, giving: 1.0, taking: 0.0 });
    }

    #[test]
    fn lamps_dim_in_steps_and_ignore_a_wobble() {
        assert_eq!([0.0, 0.05, 0.5, 1.0].map(|l| lamp_step(l, 0)), [0, 0, 4, 8]);
        assert_eq!((lamp_step(0.57, 5), lamp_step(0.68, 5), lamp_step(0.75, 5)), (5, 5, 6));
        assert_eq!((lamp_step(1.0, 7), lamp_step(0.0, 1)), (8, 0));
    }

    #[test]
    fn timers_know_day_from_night() {
        assert!(Hours::Night.on(0.75) && !Hours::Night.on(0.25) && Hours::Day.on(0.25));
        assert!(Hours::Evening.on(0.6) && !Hours::Evening.on(0.9));
    }
}
