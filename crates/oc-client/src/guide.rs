//! Finding your way: a compass with the landmarks and islands you're near,
//! and what there is to do next.

use std::time::Instant;

use glam::DVec3;
use oc_protocol::Goal;

use crate::far::FarLand;
use crate::gui;
use crate::render::ui::UiBatch;

type Glyph = [u8; 7];

/// Something worth walking to.
#[derive(Clone, Debug)]
pub struct Mark {
    pub place: Place,
    pub pos: DVec3,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Place {
    Home,
    Mill,
    Orchard,
    Lighthouse,
    Island,
}

impl Place {
    fn name(self) -> &'static str {
        match self {
            Place::Home => "Home",
            Place::Mill => "Old mill",
            Place::Orchard => "Orchard",
            Place::Lighthouse => "Lighthouse",
            Place::Island => "Island",
        }
    }

    fn glyph(self) -> &'static Glyph {
        match self {
            Place::Home => &[0b0001000, 0b0011100, 0b0111110, 0b1111111, 0b0111110, 0b0110110, 0b0110110],
            Place::Mill => &[0b1100011, 0b0110110, 0b0011100, 0b0011100, 0b0111110, 0b1101011, 0b0011100],
            Place::Orchard => &[0b0011100, 0b0111110, 0b0111110, 0b0011100, 0b0001000, 0b0001000, 0b0011100],
            Place::Lighthouse => &[0b0011100, 0b0010100, 0b0011100, 0b0011100, 0b0011100, 0b0111110, 0b0111110],
            Place::Island => &[0b0000000, 0b0000000, 0b0111110, 0b1111111, 0b0111110, 0b0011100, 0b0001000],
        }
    }
}

/// The first island's landmarks show while you're about it; from elsewhere,
/// the way home does.
const HOME_GROUND: f64 = 300.0;
/// Islands with their edge this near show.
const ISLAND_RANGE: f64 = 260.0;

fn marks_near(land: &FarLand, pos: DVec3) -> Vec<Mark> {
    let flat = |v: DVec3| v.with_y(0.0);
    let at_home = flat(pos).length() < HOME_GROUND;
    let mut out: Vec<Mark> = land
        .isles
        .iter()
        .map(|i| (i, flat(i.middle - pos).length() - i.radius))
        .filter(|(i, d)| (-0.25 * i.radius..ISLAND_RANGE).contains(d) && *d > 0.0 && flat(i.middle).length() > 1.0)
        .map(|(i, _)| Mark { place: Place::Island, pos: i.middle })
        .collect();
    out.extend(land.marks.iter().filter(|m| (m.place == Place::Home) != at_home).cloned());
    out
}

/// What a goal is called, and how to go about it.
fn describe(g: Goal) -> (&'static str, &'static str) {
    match g {
        Goal::Wood => ("Gather wood", "Hold the attack button on a tree trunk"),
        Goal::Tools => ("Make your first tools", "Open your things: logs make planks, planks a crafting table"),
        Goal::Stone => ("Dig for stone", "It lies a few blocks under the grass. You need a pickaxe"),
        Goal::Furnace => ("Build a furnace", "Eight cobblestone in a ring. It cooks food too"),
        Goal::Iron => ("Smelt iron", "Look for rusty specks deep down, and burn coal under them"),
        Goal::Glider => ("Make a glider", "Cloth, sticks and iron. Jump, then jump again in the air to open it"),
        Goal::Steel => ("Make steel", "Iron and coal in a furnace, with a bellows beside it. Keep pumping"),
        Goal::Free => ("The sky is yours", "Other islands hold richer ore. Bridge to them, or glide"),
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

    pub fn draw(&self, ui: &mut UiBatch, land: Option<&FarLand>, pos: DVec3, yaw: f32, s: f32, w: f32) {
        let half = 92.0 * s;
        let (cx, top) = ((w / 2.0).round(), 5.0 * s);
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
        let marks = land.map(|l| marks_near(l, pos)).unwrap_or_default();
        let mut named: Option<(f32, &Mark)> = None;
        for m in &marks {
            let home = m.place == Place::Home;
            let mut turn = turn_to(yaw, pos, m.pos);
            if turn.abs() > SPAN * 0.94 {
                if !home {
                    continue;
                }
                // The way home always shows, at the end nearest to it.
                turn = turn.signum() * SPAN * 0.94;
            }
            let x = at(turn).round();
            let a = match m.place {
                Place::Home => 1.0,
                Place::Island => fade(x) * 0.5,
                _ => fade(x) * 0.8,
            };
            let c = if home { gui::ACCENT } else { [225, 230, 235, 255] };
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
        let (title, how) = describe(g);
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
