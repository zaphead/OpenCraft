//! Finding your way: a compass with the landmarks you're near, what there is
//! to do next, and a gauge for the sea.

use std::time::Instant;

use glam::DVec3;
use oc_core::UPPER_LAYER_Y;
use oc_core::sea::SeaState;
use oc_protocol::Goal;

use crate::gui;
use crate::render::ui::UiBatch;

type Glyph = [u8; 7];

/// Something worth walking or swimming to.
#[derive(Clone, Debug)]
pub struct Mark {
    pub place: Place,
    pub pos: DVec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Mill,
    Orchard,
    Dam,
    Lighthouse,
    Lift,
    Tower,
    Beach,
    Falls,
    Drain,
}

impl Place {
    fn name(self) -> &'static str {
        match self {
            Place::Mill => "Old mill",
            Place::Orchard => "Orchard",
            Place::Dam => "Old weir",
            Place::Lighthouse => "Lighthouse",
            Place::Lift => "Old lift",
            Place::Tower => "Lift tower",
            Place::Beach => "Beach",
            Place::Falls => "Great falls",
            Place::Drain => "The drain",
        }
    }

    fn glyph(self) -> &'static Glyph {
        match self {
            Place::Mill => &[0b0001000, 0b0011100, 0b0111110, 0b1111111, 0b0110110, 0b0110110, 0b0111110],
            Place::Orchard => &[0b0011100, 0b0111110, 0b0111110, 0b0011100, 0b0001000, 0b0001000, 0b0011100],
            Place::Dam => &[0b1010101, 0b1111111, 0b1111111, 0b1101011, 0b1001001, 0b1001001, 0b1001001],
            Place::Lighthouse => &[0b0011100, 0b0010100, 0b0011100, 0b0011100, 0b0011100, 0b0111110, 0b0111110],
            Place::Lift => &[0b0001000, 0b0011100, 0b0101010, 0b0001000, 0b0101010, 0b0011100, 0b0001000],
            Place::Tower => &[0b1010101, 0b1111111, 0b0111110, 0b0110110, 0b0111110, 0b0110110, 0b0110110],
            Place::Beach => &[0b0011000, 0b0110110, 0b0011100, 0b0001000, 0b0001000, 0b0111110, 0b1111111],
            Place::Falls => &[0b1111000, 0b0010110, 0b0010101, 0b0010101, 0b0010101, 0b0010101, 0b0111111],
            Place::Drain => &[0b0111110, 0b1000001, 0b1011101, 0b1010101, 0b1001101, 0b1100001, 0b0011110],
        }
    }

    fn above(self) -> bool {
        matches!(self, Place::Mill | Place::Orchard | Place::Dam | Place::Lighthouse | Place::Lift)
    }
}

/// What a goal is called, how to go about it, and where.
fn describe(g: Goal) -> (&'static str, &'static str, Option<Place>) {
    match g {
        Goal::Explore => ("Explore the meadow", "The old path leads past the mill and over the river to a dead lift", Some(Place::Lift)),
        Goal::Dive => ("Find a way down", "The lift won't move. Far below is water: leap clear of the edge", Some(Place::Falls)),
        Goal::PumpRoom => ("Drain the lift tower", "Climb the rope, go down the stairs. The pump is one pipe short", Some(Place::Tower)),
        Goal::Winch => ("Bring the lift back", "The winch on the tower's roof needs a motor beside it, with power", Some(Place::Tower)),
        Goal::Drain => ("Open the old drain", "Follow the broken arches. Its control wants a lot of power", Some(Place::Drain)),
        Goal::Free => ("Two places, one home", "The sea is tamed and the lift runs", None),
    }
}

#[derive(Default)]
pub struct Guide {
    goal: Option<(Goal, Instant)>,
}

/// How long a new goal explains itself.
const EXPLAIN_SECS: f32 = 14.0;
/// Half the angle the compass spans.
const SPAN: f32 = 1.15;

/// Turn from where you look to where something is; positive is to the left.
fn turn_to(yaw: f32, from: DVec3, to: DVec3) -> f32 {
    let d = to - from;
    let want = (-d.x).atan2(-d.z) as f32;
    (want - yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

impl Guide {
    pub fn set_goal(&mut self, g: Goal) {
        if self.goal.is_none_or(|(old, _)| old != g) {
            self.goal = Some((g, Instant::now()));
        }
    }

    pub fn draw(&self, ui: &mut UiBatch, marks: &[Mark], pos: DVec3, yaw: f32, s: f32, w: f32) {
        let half = 92.0 * s;
        let (cx, top) = ((w / 2.0).round(), 5.0 * s);
        let above = pos.y >= UPPER_LAYER_Y as f64;
        // Fades towards its ends.
        let fade = |x: f32| (1.0 - ((x - cx).abs() / half).powi(3)).clamp(0.0, 1.0);
        let strips = 24;
        for i in 0..strips {
            let x = cx - half + 2.0 * half * i as f32 / strips as f32;
            let a = fade(x + half / strips as f32) * 105.0;
            ui.rect(x, top, 2.0 * half / strips as f32, 13.0 * s, [0, 0, 0, a as u8]);
        }
        let at = |turn: f32| cx - turn / SPAN * half;
        for i in 0..24 {
            let turn = turn_to(yaw, DVec3::ZERO, {
                let a = i as f64 * std::f64::consts::TAU / 24.0;
                DVec3::new(-a.sin(), 0.0, -a.cos())
            });
            if turn.abs() > SPAN {
                continue;
            }
            let x = at(turn).round();
            let a = fade(x);
            match i {
                0 | 6 | 12 | 18 => {
                    let l = ["N", "W", "S", "E"][i / 6];
                    ui.label(x - 3.0 * s, top + 3.0 * s, s, [235, 235, 235, (a * 235.0) as u8], l);
                }
                _ => ui.rect(x, top + 9.0 * s, s, 3.0 * s, [220, 220, 220, (a * 110.0) as u8]),
            }
        }
        let wanted = self.goal.and_then(|(g, _)| describe(g).2);
        let mut named: Option<(f32, &Mark)> = None;
        for m in marks.iter().filter(|m| m.place.above() == above || m.place == Place::Falls) {
            let goal = wanted == Some(m.place);
            let mut turn = turn_to(yaw, pos, m.pos);
            if turn.abs() > SPAN * 0.94 {
                if !goal {
                    continue;
                }
                // Where to go always shows, at the end nearest to it.
                turn = turn.signum() * SPAN * 0.94;
            }
            let x = at(turn).round();
            let a = if goal { 1.0 } else { fade(x) * 0.8 };
            let c = if goal { gui::ACCENT } else { [225, 230, 235, 255] };
            glyph(ui, x - 3.5 * s, top + 3.0 * s, s, m.place.glyph(), [c[0], c[1], c[2], (a * 255.0) as u8]);
            if turn.abs() < 0.12 && named.is_none_or(|(t, _)| turn.abs() < t) {
                named = Some((turn.abs(), m));
            }
        }
        let mut y = top + 16.0 * s;
        if let Some((_, m)) = named {
            let d = DVec3::new(m.pos.x - pos.x, 0.0, m.pos.z - pos.z).length();
            let text = format!("{}  {:.0} m", m.place.name(), d);
            let tw = UiBatch::text_width(&text, s);
            ui.label((w - tw) / 2.0, y, s, [235, 235, 235, 210], &text);
            y += 11.0 * s;
        }
        // A new goal says how; after that its name stays in the corner.
        let Some((g, since)) = self.goal else { return };
        let (title, how, _) = describe(g);
        let t = since.elapsed().as_secs_f32();
        if t < EXPLAIN_SECS {
            let a = (t / 0.6).min((EXPLAIN_SECS - t) / 1.2).clamp(0.0, 1.0);
            let y = y.max(top + 30.0 * s);
            let big = s * 1.5;
            let (tw, hw) = (UiBatch::text_width(title, big), UiBatch::text_width(how, s));
            let box_w = tw.max(hw) + 14.0 * s;
            ui.rect((w - box_w) / 2.0, y - 4.0 * s, box_w, 31.0 * s, [0, 0, 0, (a * 120.0) as u8]);
            let c = gui::ACCENT;
            ui.label((w - tw) / 2.0, y, big, [c[0], c[1], c[2], (a * 255.0) as u8], title);
            ui.label((w - hw) / 2.0, y + 16.0 * s, s, [230, 230, 230, (a * 235.0) as u8], how);
        } else if g != Goal::Free {
            let tw = UiBatch::text_width(title, s);
            ui.label(w - tw - 6.0 * s, 6.0 * s, s, [235, 235, 235, 150], title);
        }
    }
}

fn glyph(ui: &mut UiBatch, x: f32, y: f32, px: f32, rows: &Glyph, color: [u8; 4]) {
    for (shift, c) in [(px, [0, 0, 0, color[3] / 2]), (0.0, color)] {
        for (j, row) in rows.iter().enumerate() {
            for i in 0..7 {
                if row >> (6 - i) & 1 == 1 {
                    ui.rect(x + i as f32 * px + shift, y + j as f32 * px + shift, px, px, c);
                }
            }
        }
    }
}

/// Lowest and highest water the gauge shows: from low tide to the great flood.
const GAUGE: (f64, f64) = (-5.0, 19.0);

/// The sea's height, which way it's going, and whether a storm is on its way.
pub fn sea_gauge(ui: &mut UiBatch, sea: &SeaState, feet: f64, s: f32, w: f32, h: f32, secs: f32) {
    let (gw, gh) = (7.0 * s, 78.0 * s);
    let (x, y) = (w - gw - 8.0 * s, ((h - gh) / 2.0).round());
    let up = |v: f64| (((v - GAUGE.0) / (GAUGE.1 - GAUGE.0)).clamp(0.0, 1.0) as f32 * gh).round();
    ui.rect(x - s, y - s, gw + 2.0 * s, gh + 2.0 * s, [0, 0, 0, 140]);
    let water = up(sea.level);
    ui.gradient(x, y + gh - water, gw, water, [86, 176, 214, 235], [28, 74, 128, 235]);
    ui.rect(x, y + gh - water, gw, s, [220, 242, 250, 255]);
    // The highest ordinary tide, and where you stand.
    ui.rect(x, y + gh - up(3.0), gw, s, [255, 255, 255, 90]);
    let you = y + gh - up(feet);
    ui.rect(x - 4.0 * s, you - s, 3.0 * s, 2.0 * s, gui::ACCENT);
    let note = |ui: &mut UiBatch, dy: f32, c: [u8; 4], text: &str| {
        let tw = UiBatch::text_width(text, s);
        ui.label(w - tw - 8.0 * s, y + gh + dy * s, s, c, text);
    };
    let moving = if sea.rate > 0.004 {
        "rising"
    } else if sea.rate < -0.004 {
        "falling"
    } else {
        "still"
    };
    note(ui, 4.0, [215, 230, 240, 210], moving);
    let blink = 0.7 + 0.3 * (secs * 5.0).sin();
    if sea.storm > 0.05 {
        note(ui, 15.0, [255, 120, 96, 255], "STORM");
    } else if sea.warning > 0.0 {
        note(ui, 15.0, [255, 200, 96, (blink * 255.0) as u8], "storm coming");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compass_turns_the_short_way_round() {
        use std::f32::consts::PI;
        let north = DVec3::new(0.0, 0.0, -50.0);
        assert!(turn_to(0.0, DVec3::ZERO, north).abs() < 1e-5);
        // East is to the right of north.
        assert!((turn_to(0.0, DVec3::ZERO, DVec3::X) + PI / 2.0).abs() < 1e-5);
        for k in -40..40 {
            assert!(turn_to(k as f32 * 0.7, DVec3::ZERO, north).abs() <= PI + 1e-4);
        }
    }
}
