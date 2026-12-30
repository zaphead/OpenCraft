//! The panel of the cannon you're at: a dial for its tilt, its power against
//! what's in it, and where that sends you.

use oc_core::cannon::{Aim, FULL, holds, takes_charge, takes_powder};
use oc_core::power::{self, watt_hours, watts};
use oc_core::ItemId;
use oc_protocol::Load;

use crate::card::{Card, metres, text};
use crate::fx::ItemArt;
use crate::gui::{self, Color, Rect};
use crate::render::ui::{UiBatch, icon};
use crate::sight::Outcome;

pub struct Gauges {
    pub aim: Aim,
    pub load: Load,
    /// It takes nothing to fire.
    pub endless: bool,
    /// A bag is fired, rather than you.
    pub bag: bool,
    pub lit: bool,
    pub locked: bool,
    /// The key that does that.
    pub lock_key: String,
    /// On a beacon, or looking at one there's no clear way to.
    pub beacon: Option<bool>,
    /// You'd go without a parachute, and need one.
    pub no_chute: bool,
    pub outcome: Option<Outcome>,
}

const W: f32 = 236.0;
pub const H: f32 = 48.0;
/// Where the power begins, and the column for the lock.
const MIDDLE: f32 = 72.0;
const RIGHT: f32 = 206.0;

/// The way something points, as on a compass.
fn way(turn: f64) -> &'static str {
    ["N", "NE", "E", "SE", "S", "SW", "W", "NW"][(turn / 45.0).round() as usize % 8]
}

impl Gauges {
    /// The most power there's enough in it for.
    fn has(&self) -> u8 {
        let enough = |p: u8| match self.load {
            _ if self.endless => true,
            Load::Powder(n) => takes_powder(p) <= n,
            Load::Charge { has, .. } => takes_charge(p) <= has,
        };
        (0..=FULL).rev().find(|p| enough(*p)).unwrap_or(0)
    }

    /// Draws it with its bottom at `bottom`. `secs` make a lit fuse flicker.
    pub fn draw(&self, ui: &mut UiBatch, art: &ItemArt, bottom: f32, secs: f32, s: f32, w: f32) {
        let r = Rect::new(((w - W * s) / 2.0).round(), bottom - H * s, W * s, H * s);
        gui::board(ui, r, s);
        let at = |x: f32, y: f32| (r.x + x * s, r.y + y * s);

        if self.no_chute {
            let mut c = Card::default();
            c.line([text(gui::ERROR, icon::CHUTE), text(gui::ERROR, "No parachute")]);
            let (cw, ch) = c.size(s);
            c.draw(ui, ((w - cw) / 2.0).round(), r.y - ch - 3.0 * s, s, true);
        }

        // Its tilt, from level to straight up, or down if it hangs.
        let tilt = self.aim.tilt_degrees();
        let down = tilt < 0.0;
        let (x, y) = at(5.0, 5.0);
        let dial = Rect::new(x, y, 28.0 * s, 28.0 * s);
        gui::well(ui, dial, s);
        let (px, py) = (x + 5.0 * s, if down { y + 5.0 * s } else { y + 23.0 * s });
        let spot = |deg: f64, far: f32| {
            let (sin, cos) = (deg.to_radians() as f32).sin_cos();
            (px + cos * far * s, py - sin * far * s)
        };
        let mut dot = |(x, y): (f32, f32), size: f32, c: Color| ui.rect((x - size * s / 2.0).round(), (y - size * s / 2.0).round(), size * s, size * s, c);
        for i in 0..=6 {
            let deg = i as f64 * 15.0 * if down { -1.0 } else { 1.0 };
            dot(spot(deg, 19.0), 1.0, if i % 3 == 0 { gui::TEXT } else { gui::FAINT });
        }
        for i in 0..16 {
            dot(spot(tilt, i as f32), if i < 4 { 4.0 } else { 3.0 }, if i > 13 { gui::ACCENT } else { gui::MUTED });
        }
        let (x, y) = at(5.0, 36.0);
        ui.label(x, y, s, gui::TEXT, &format!("{:.2}{}", tilt, icon::DEG));
        let turn = self.aim.turn_degrees();
        let (x, y) = at(37.0, 7.0);
        ui.label(x, y, s, gui::WARN, way(turn));
        ui.label(x, y + 10.0 * s, s, gui::TEXT, &format!("{turn:.2}{}", icon::DEG));

        // The power it's set to, red beyond what it has enough for.
        let has = self.has();
        let (x, y) = at(MIDDLE, 6.0);
        gui::well(ui, Rect::new(x - s, y - s, (FULL as f32 + 2.0) * s, 9.0 * s), s);
        let mut bar = |from: u8, to: u8, c: Color| {
            if to > from {
                ui.rect(x + from as f32 * s, y, (to - from) as f32 * s, 7.0 * s, c);
                ui.rect(x + from as f32 * s, y, (to - from) as f32 * s, s, [255, 255, 255, 60]);
            }
        };
        bar(0, has, [255, 240, 220, 34]);
        bar(0, self.aim.power.min(has), gui::ACCENT);
        bar(has, self.aim.power, gui::ERROR);
        // A notch for each number key.
        for tenth in 1..10 {
            ui.rect(x + tenth as f32 * 10.0 * s, y, s, 7.0 * s, [0, 0, 0, 90]);
        }
        ui.label(x + 105.0 * s, y, s, if self.aim.power > has { gui::ERROR } else { gui::TEXT }, &format!("{}%", self.aim.power));

        // What's in it.
        let (mut x, y) = at(MIDDLE, 20.0);
        let mut put = |ui: &mut UiBatch, c: Color, t: &str| {
            ui.label(x, y, s, c, t);
            x += UiBatch::text_width(t, s) + 5.0 * s;
        };
        let short = |yes: bool| if yes { gui::ERROR } else { gui::TEXT };
        put(ui, gui::MUTED, &String::from(if self.bag { icon::BAG } else { icon::PERSON }));
        match self.load {
            _ if self.endless => {}
            Load::Powder(n) => {
                let needs = takes_powder(self.aim.power);
                put(ui, short(n < needs), &format!("{n} / {needs}"));
                if let Some(i) = ItemId::by_name("powder") {
                    // Over the gap after it.
                    let (px, _) = at(MIDDLE, 0.0);
                    let gone = UiBatch::text_width(&format!("{} {n} / {needs}", icon::BAG), s) + 8.0 * s;
                    art.icon(ui, px + gone, y - 2.0 * s, 11.0 * s, i, 255);
                    put(ui, gui::TEXT, "    ");
                }
            }
            Load::Charge { has, level } => {
                let needs = takes_charge(self.aim.power);
                put(ui, short(has < needs), &format!("{} {:.0} / {}", icon::BOLT, has.floor(), watt_hours(needs.ceil())));
                let goes_in = power::rating("electric_cannon").map_or(0.0, |r| r.watts) * level.unwrap_or(0.0);
                match level {
                    _ if has >= holds() => {}
                    None => put(ui, gui::WARN, &String::from(icon::UNPLUG)),
                    Some(_) if goes_in < 0.5 => put(ui, gui::WARN, "No power"),
                    Some(_) => put(ui, gui::GOOD, &format!("{} {}", icon::UP, watts(goes_in))),
                }
            }
        }

        // Where it goes.
        let (mut x, y) = at(MIDDLE, 34.0);
        let mut put = |c: Color, t: &str| {
            ui.label(x, y, s, c, t);
            x += UiBatch::text_width(t, s) + 5.0 * s;
        };
        match &self.outcome {
            None => put(gui::FAINT, "..."),
            Some(o) => {
                match o.trouble {
                    Some(t) => put(o.color, &format!("{} {t}", o.icon)),
                    None => put(o.color, &String::from(o.icon)),
                }
                put(o.color, &metres(o.far));
                if o.trouble.is_none() {
                    put(gui::MUTED, &format!("{} {:.0} s", icon::CLOCK, o.secs));
                }
            }
        }
        match self.beacon {
            Some(true) => put(gui::GOOD, &String::from(icon::BEACON)),
            Some(false) => put(gui::WARN, &format!("{}{}", icon::BEACON, icon::CROSS)),
            None => {}
        }

        // Whether it's locked.
        let (x, y) = at(RIGHT, 0.0);
        ui.rect(x, y + s, s, (H - 2.0) * s, [0, 0, 0, 60]);
        let mid = x + (W - RIGHT) / 2.0 * s;
        let (i, c) = if self.locked { (icon::LOCK, gui::ACCENT) } else { (icon::UNLOCK, gui::FAINT) };
        ui.label((mid - 3.5 * s).round(), y + 9.0 * s, s, c, &String::from(i));
        gui::key(ui, (mid - gui::key_width(&self.lock_key, s) / 2.0).round(), y + 26.0 * s, s, &self.lock_key);
        if self.lit {
            let c = if (secs * 9.0).sin() > 0.0 { gui::WARN } else { gui::ERROR };
            let (x, y) = at(MIDDLE - 14.0, 34.0);
            ui.label(x, y, s, c, &String::from(icon::FLAME));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_says_which_way_and_how_far_its_load_goes() {
        assert_eq!([0.0, 44.0, 270.0, 350.0].map(way), ["N", "NE", "W", "N"]);
        let g = |load, endless| Gauges { aim: Aim { turn: 0, tilt: 4500, power: 100 }, load, endless, bag: false, lit: false, locked: false, lock_key: "L".into(), beacon: None, no_chute: false, outcome: None };
        assert_eq!(g(Load::Powder(0), true).has(), FULL);
        let half = g(Load::Powder(takes_powder(50)), false).has();
        assert!((50..FULL).contains(&half), "{half}");
        assert_eq!(g(Load::Charge { has: 0.0, level: None }, false).has(), 0);
    }
}
