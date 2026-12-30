//! Electricity, in numbers.
//!
//! Everything that makes, uses or stores power has its figures in one table
//! here, and one sum decides how well a grid runs: what it's given over what
//! it needs, and never more than the whole. Power is in watts, and what's
//! stored in watt-hours of the game's own time.

use glam::IVec3;
use serde::{Deserialize, Serialize};

use crate::{BlockId, ItemId};
use crate::block::blocks::*;

/// Twenty-four of these make a day. One lasts 50 seconds.
pub const TICKS_PER_HOUR: f32 = 1000.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// Gives as much of its watts as what drives it is strong, and costs
    /// nothing to run.
    Source,
    /// Gives what those leave wanting, and burns only for that.
    Fuel,
    /// Draws all its watts while it's at work, and nothing otherwise.
    Device,
    /// Makes up for what's missing, and takes what's left over.
    Battery,
    /// Works on a charge of its own, which it's given at home.
    Tool,
    /// The same, but it carries people. Its watts are what it draws going
    /// straight on at its best.
    Vehicle,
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
    /// Watt-hours it holds, or that there are in a piece of its fuel; and the
    /// most watts out of and into a battery.
    pub capacity: f32,
    pub most: f32,
}

const fn source(name: &'static str, watts: f32, runs_on: &'static str) -> Rating {
    Rating { name, role: Role::Source, watts, runs_on, level_changes: "", draws_when: "", capacity: 0.0, most: 0.0 }
}

const fn device(name: &'static str, watts: f32, level_changes: &'static str, draws_when: &'static str) -> Rating {
    Rating { name, role: Role::Device, watts, runs_on: "", level_changes, draws_when, capacity: 0.0, most: 0.0 }
}

const fn fuelled(name: &'static str, watts: f32, runs_on: &'static str, piece: f32) -> Rating {
    Rating { role: Role::Fuel, capacity: piece, ..source(name, watts, runs_on) }
}

/// A device that fills up a store of its own.
const fn filling(device: Rating, capacity: f32) -> Rating {
    Rating { capacity, ..device }
}

const fn tool(name: &'static str, capacity: f32) -> Rating {
    Rating { role: Role::Tool, ..battery(name, capacity, 0.0) }
}

const fn vehicle(name: &'static str, watts: f32, capacity: f32) -> Rating {
    Rating { role: Role::Vehicle, watts, ..battery(name, capacity, 0.0) }
}

const fn battery(name: &'static str, capacity: f32, most: f32) -> Rating {
    Rating { name, role: Role::Battery, watts: 0.0, runs_on: "", level_changes: "", draws_when: "", capacity, most }
}

/// The whole of it. Nothing electric has a figure anywhere else.
pub const RATINGS: &[Rating] = &[
    source("water_wheel", 100.0, "running water"),
    source("windmill", 300.0, "the wind"),
    source("solar_panel", 400.0, "the sun"),
    fuelled("emberstone_generator", 3000.0, "emberstone", 5000.0),
    device("electric_lamp", 10.0, "brightness", "it's on"),
    device("auto_door", 10.0, "speed", "it moves"),
    device("pump", 50.0, "flow", "it has water to move"),
    device("tool_charger", 50.0, "how fast it charges", "it charges a tool"),
    device("electric_furnace", 150.0, "how fast it smelts", "it smelts"),
    device("skiff_dock", 200.0, "how fast it charges", "it charges a skiff"),
    filling(device("electric_cannon", 500.0, "how fast it charges", "it charges"), 200.0),
    device("lift_winch", 1000.0, "top speed", "it moves"),
    battery("small_battery", 600.0, 200.0),
    battery("big_battery", 6000.0, 1000.0),
    tool("drill", 100.0),
    tool("saw", 100.0),
    vehicle("hover_skiff", SKIFF_HOVERS + SKIFF_GOES, 1000.0),
];

/// What a skiff draws to stay up, for going at its best besides, and for
/// climbing on top of that.
const SKIFF_HOVERS: f32 = 100.0;
const SKIFF_GOES: f32 = 300.0;
const SKIFF_CLIMBS: f32 = 100.0;

/// The watts it draws at a share of its best speed.
pub fn skiff_draws(speed: f32, climbs: bool) -> f32 {
    SKIFF_HOVERS + SKIFF_GOES * speed.clamp(0.0, 1.0) + if climbs { SKIFF_CLIMBS } else { 0.0 }
}

/// "50 W", or "1.6 kW".
pub fn watts(w: f32) -> String {
    match w {
        w if w >= 999.5 => format!("{} kW", tenths(w / 1000.0)),
        w if w < 9.95 => format!("{} W", tenths(w)),
        w => format!("{w:.0} W"),
    }
}

pub fn watt_hours(wh: f32) -> String {
    if wh >= 999.5 { format!("{} kWh", tenths(wh / 1000.0)) } else { format!("{wh:.0} Wh") }
}

/// One place after the point, if there's anything there.
fn tenths(v: f32) -> String {
    format!("{v:.1}").trim_end_matches(".0").into()
}

pub fn rating(name: &str) -> Option<&'static Rating> {
    RATINGS.iter().find(|r| r.name == name)
}

impl BlockId {
    /// Its line in the table. A generator has none of its own: what turns it
    /// decides.
    pub fn rating(self) -> Option<&'static Rating> {
        let f = self.family();
        let electric = matches!(f, WATER_WHEEL | WINDMILL) || f == ELECTRIC_LAMP || crate::wire::is_body(f) && f != GENERATOR;
        electric.then(|| rating(f.def().name)).flatten()
    }
}

/// How hard the sun shines on what lies open to it, 0..=1; `day` is the time
/// of day, 0 at sunrise, and a quarter gets through heavy rain. Over a whole
/// fair day that comes to 7.6 hours of the best of it.
pub fn sunlight(day: f32, rain: f32) -> f32 {
    (day * std::f32::consts::TAU).sin().max(0.0) * (1.0 - 0.75 * rain.clamp(0.0, 1.0))
}

/// What a grid has and wants at a moment, all in watts.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Sums {
    /// From sources that cost nothing to run.
    pub supply: f32,
    /// What those that burn something could give.
    pub fuel: f32,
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
    /// The share of what could come from fuel that does.
    pub burning: f32,
    /// The share of what the batteries could give that they do, and of what
    /// they could take.
    pub giving: f32,
    pub taking: f32,
}

impl Sums {
    pub fn balance(&self) -> Balance {
        // What's free goes first, then fuel, then batteries, and fuel is never
        // burnt to fill those.
        let wanting = (self.demand - self.supply).max(0.0);
        let short = (wanting - self.fuel).max(0.0);
        let spare = (self.supply - self.demand).max(0.0);
        let share = |of: f32, all: f32| if all > 0.0 { (of / all).min(1.0) } else { 0.0 };
        let level = if self.demand > 0.0 {
            ((self.supply + self.fuel + self.give) / self.demand).min(1.0)
        } else if self.supply + self.fuel + self.give > 0.0 {
            1.0
        } else {
            0.0
        };
        Balance { level, burning: share(wanting, self.fuel), giving: share(short, self.give), taking: share(spare, self.take) }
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

/// Why something that makes power makes none.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Idle {
    /// A generator without a wheel or a mill.
    Alone,
    /// What should turn it stands still.
    Still,
    /// Too little water runs past a wheel.
    Dry,
    /// Something is in the way of a mill's sails.
    NoRoom,
    /// There's something over it.
    NoSky,
    /// The sun is down.
    Dark,
    NoFuel,
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum PartReading {
    Wire,
    /// Watts made now, and at best.
    Source { makes: f32, most: f32 },
    Idle(Idle),
    /// Watts made of fuel now, and the watt-hours it has left.
    Fuel { makes: f32, left: f32 },
    /// Watts drawn now.
    Device(f32),
    /// Watts drawn now, and the blocks of cable on it, if there's a platform
    /// to hang from it.
    Winch { draws: f32, cable: Option<u32> },
    /// A charger: watts drawn now, and what's in it, with how full that is.
    Charger { draws: f32, tool: Option<(ItemId, f32)> },
    /// Watt-hours in it.
    Battery(f32),
    Switch(bool),
    Timer(bool, Hours),
    Sensor(bool),
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct GridReading {
    /// From what costs nothing, and from fuel.
    pub supply: f32,
    pub burnt: f32,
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

    #[test]
    fn every_entry_is_real_and_has_what_its_role_needs() {
        for r in RATINGS {
            let item = ItemId::by_name(r.name).unwrap_or_else(|| panic!("{} isn't a thing", r.name));
            if let Some(block) = item.block() {
                assert_eq!(block.rating().map(|b| b.name), Some(r.name));
            }
            assert_eq!(RATINGS.iter().filter(|o| o.name == r.name).count(), 1);
            match r.role {
                Role::Source => assert!(r.watts > 0.0 && !r.runs_on.is_empty()),
                Role::Device => assert!(r.watts > 0.0 && !r.level_changes.is_empty() && !r.draws_when.is_empty()),
                Role::Fuel => assert!(r.watts > 0.0 && r.capacity > 0.0 && ItemId::by_name(r.runs_on).is_some()),
                Role::Battery => assert!(r.capacity > 0.0 && r.most > 0.0),
                Role::Vehicle => assert!(r.watts > 0.0 && r.capacity > 0.0 && crate::RideKind::of(item).is_some()),
                Role::Tool => assert!(r.capacity > 0.0 && item.tool().is_some_and(|t| t.kind.is_charged())),
            }
        }
        // And everything a wire can be joined to has one, but the generator.
        for b in BlockId::all().filter(|b| crate::wire::is_body(*b) || b.family() == ELECTRIC_LAMP) {
            assert!(b == GENERATOR || b.rating().is_some(), "{}", b.def().name);
        }
    }

    #[test]
    fn the_level_is_supply_over_demand_and_never_more_than_all() {
        let at = |supply, demand, give, take| Sums { supply, demand, give, take, fuel: 0.0 }.balance();
        assert_eq!(at(60.0, 100.0, 0.0, 0.0).level, 0.6);
        assert_eq!(at(300.0, 100.0, 0.0, 0.0).level, 1.0);
        assert_eq!(at(0.0, 100.0, 0.0, 0.0).level, 0.0);
        assert_eq!((at(100.0, 0.0, 0.0, 0.0).level, at(0.0, 0.0, 0.0, 0.0).level), (1.0, 0.0));
        // One wheel, six lamps and a pump: the example in the plan.
        assert!((at(100.0, 110.0, 0.0, 0.0).level - 0.909).abs() < 0.001);
        // Batteries make up only what's missing, and take only what's spare.
        assert_eq!(at(100.0, 150.0, 200.0, 50.0), Balance { level: 1.0, burning: 0.0, giving: 0.25, taking: 0.0 });
        assert_eq!(at(150.0, 50.0, 200.0, 200.0), Balance { level: 1.0, burning: 0.0, giving: 0.0, taking: 0.5 });
        assert_eq!(at(0.0, 400.0, 200.0, 200.0), Balance { level: 0.5, burning: 0.0, giving: 1.0, taking: 0.0 });
    }

    #[test]
    fn free_power_goes_first_then_fuel_then_batteries() {
        let at = |supply, demand| Sums { supply, fuel: 3000.0, demand, give: 1000.0, take: 1000.0 }.balance();
        // Fuel isn't burnt for batteries, nor for what's free anyway.
        assert_eq!(at(400.0, 100.0), Balance { level: 1.0, burning: 0.0, giving: 0.0, taking: 0.3 });
        assert_eq!(at(400.0, 1900.0), Balance { level: 1.0, burning: 0.5, giving: 0.0, taking: 0.0 });
        assert_eq!(at(400.0, 3900.0), Balance { level: 1.0, burning: 1.0, giving: 0.5, taking: 0.0 });
        assert_eq!(at(0.0, 8000.0).level, 0.5);
    }

    #[test]
    fn a_panel_makes_three_kilowatt_hours_on_a_fair_day() {
        let full = rating("solar_panel").unwrap().watts;
        let day = |rain| (0..24_000).map(|t| sunlight(t as f32 / 24_000.0, rain) * full / TICKS_PER_HOUR).sum::<f32>();
        assert!((3000.0..3100.0).contains(&day(0.0)) && (day(1.0) * 4.0 - day(0.0)).abs() < 1.0, "{}", day(0.0));
        assert_eq!((sunlight(0.25, 0.0), sunlight(0.75, 0.0)), (1.0, 0.0));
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
