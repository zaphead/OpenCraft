//! Finding your way: a compass with the landmarks and islands you're near.

use std::time::{Duration, Instant};

use glam::DVec3;
use oc_worldgen::islands::Kind;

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
    Island(Kind),
    /// A column of rising air.
    Updraft,
    /// What you carried when you died.
    Lost,
}

impl Place {
    fn name(self) -> &'static str {
        match self {
            Place::Home => "Home",
            Place::Mill => "Old mill",
            Place::Orchard => "Orchard",
            Place::Lighthouse => "Lighthouse",
            Place::Island(kind) => kind.name(),
            Place::Updraft => "Rising air",
            Place::Lost => "Your things",
        }
    }

    fn glyph(self) -> &'static Glyph {
        match self {
            Place::Home => &[0b0001000, 0b0011100, 0b0111110, 0b1111111, 0b0111110, 0b0110110, 0b0110110],
            Place::Mill => &[0b1100011, 0b0110110, 0b0011100, 0b0011100, 0b0111110, 0b1101011, 0b0011100],
            Place::Orchard => &[0b0011100, 0b0111110, 0b0111110, 0b0011100, 0b0001000, 0b0001000, 0b0011100],
            Place::Lighthouse => &[0b0011100, 0b0010100, 0b0011100, 0b0011100, 0b0011100, 0b0111110, 0b0111110],
            Place::Updraft => &[0b0001000, 0b0011100, 0b0101010, 0b0001000, 0b0011100, 0b0101010, 0b0001000],
            Place::Lost => &[0b0110110, 0b0011100, 0b0111110, 0b1111111, 0b1111111, 0b1111111, 0b0111110],
            Place::Island(_) => &[0b0000000, 0b0000000, 0b0111110, 0b1111111, 0b0111110, 0b0011100, 0b0001000],
        }
    }
}

/// The first island's landmarks show while you're about it; from elsewhere,
/// the way home does.
const HOME_GROUND: f64 = 300.0;
/// Great islands with their edge this near show, and rising air.
const ISLAND_RANGE: f64 = 480.0;
const UPDRAFT_RANGE: f64 = 300.0;
/// How long the name of an island stays up when you reach it.
const ARRIVAL: Duration = Duration::from_millis(3800);

fn marks_near(land: &FarLand, pos: DVec3) -> Vec<Mark> {
    let flat = |v: DVec3| v.with_y(0.0);
    let at_home = flat(pos).length() < HOME_GROUND;
    let mut out: Vec<Mark> = land
        .isles
        .iter()
        .map(|i| (i, flat(i.middle - pos).length() - i.radius))
        .filter(|(i, d)| i.great && (0.0..ISLAND_RANGE).contains(d) && flat(i.middle).length() > 1.0)
        .map(|(i, _)| Mark { place: Place::Island(i.kind), pos: i.middle })
        .collect();
    let drafts = land.drafts.iter().map(|d| land.origin + d.foot.as_dvec3() + DVec3::Y * 50.0);
    out.extend(drafts.filter(|p| flat(*p - pos).length() < UPDRAFT_RANGE).map(|pos| Mark { place: Place::Updraft, pos }));
    out.extend(land.marks.iter().filter(|m| (m.place == Place::Home) != at_home).cloned());
    out
}

#[derive(Default)]
pub struct Guide {
    /// Middle of the last great island you stood on.
    on: Option<DVec3>,
    arrived: Option<(Kind, Instant)>,
}

/// Half the angle the compass spans.
const SPAN: f32 = 1.15;

/// Turn from where you look to where something is; positive is to the left.
fn turn_to(yaw: f32, from: DVec3, to: DVec3) -> f32 {
    let d = to - from;
    let want = (-d.x).atan2(-d.z) as f32;
    (want - yaw + std::f32::consts::PI).rem_euclid(std::f32::consts::TAU) - std::f32::consts::PI
}

impl Guide {
    /// Notices when you set foot on another island.
    pub fn update(&mut self, land: &FarLand, pos: DVec3) {
        let over = |m: DVec3| (m - pos).with_y(0.0).length();
        let Some(i) = land.isles.iter().find(|i| i.great && over(i.middle) < i.radius && (-6.0..150.0).contains(&(pos.y - i.middle.y))) else { return };
        if self.on != Some(i.middle) {
            // Not where you wake up.
            if self.on.is_some() {
                self.arrived = Some((i.kind, Instant::now()));
            }
            self.on = Some(i.middle);
        }
    }

    /// `lost` is where your things lie.
    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, ui: &mut UiBatch, land: Option<&FarLand>, lost: &[DVec3], pos: DVec3, yaw: f32, s: f32, w: f32) {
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
        let mut marks = land.map(|l| marks_near(l, pos)).unwrap_or_default();
        marks.extend(lost.iter().map(|&pos| Mark { place: Place::Lost, pos }));
        let mut named: Option<(f32, &Mark)> = None;
        for m in &marks {
            let always = matches!(m.place, Place::Home | Place::Lost);
            let mut turn = turn_to(yaw, pos, m.pos);
            if turn.abs() > SPAN * 0.94 {
                if !always {
                    continue;
                }
                // The ways home and to your things always show, at the end
                // nearest to them.
                turn = turn.signum() * SPAN * 0.94;
            }
            let x = at(turn).round();
            let a = match m.place {
                Place::Home | Place::Lost => 1.0,
                Place::Island(_) | Place::Updraft => fade(x) * 0.6,
                _ => fade(x) * 0.8,
            };
            let c = match m.place {
                Place::Home => gui::ACCENT,
                Place::Lost => gui::WARN,
                _ => [225, 230, 235, 255],
            };
            glyph(ui, x - 3.5 * s, top + 3.0 * s, s, m.place.glyph(), [c[0], c[1], c[2], (a * 255.0) as u8]);
            if turn.abs() < 0.12 && named.is_none_or(|(t, _)| turn.abs() < t) {
                named = Some((turn.abs(), m));
            }
        }
        let y = top + 16.0 * s;
        if let Some((_, m)) = named {
            let d = DVec3::new(m.pos.x - pos.x, 0.0, m.pos.z - pos.z).length();
            let up = m.pos.y - pos.y;
            let rise = match m.place {
                Place::Island(_) | Place::Home | Place::Lost if up > 25.0 => format!(", {up:.0} up"),
                Place::Island(_) | Place::Home | Place::Lost if up < -25.0 => format!(", {:.0} down", -up),
                _ => String::new(),
            };
            let text = format!("{}  {:.0} m{rise}", m.place.name(), d);
            let tw = UiBatch::text_width(&text, s);
            ui.label((w - tw) / 2.0, y, s, [235, 235, 235, 210], &text);
        }
        if let Some((kind, at)) = self.arrived.filter(|(_, at)| at.elapsed() < ARRIVAL) {
            let (age, left) = (at.elapsed().as_secs_f32(), (ARRIVAL - at.elapsed()).as_secs_f32());
            let a = (age / 0.6).min(left / 1.2).clamp(0.0, 1.0);
            let big = s * 2.0;
            let tw = UiBatch::text_width(kind.name(), big);
            ui.label(((w - tw) / 2.0).round(), 44.0 * s, big, [245, 243, 236, (a * 240.0) as u8], kind.name());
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

    #[test]
    fn islands_are_named_on_arrival_but_not_where_you_wake() {
        let isle = |x: f64, y: f64, kind, great| crate::far::FarIsle { middle: DVec3::new(x, y, 0.0), radius: if great { 200.0 } else { 15.0 }, kind, great };
        let isles = vec![isle(0.0, 1000.0, Kind::Meadow, true), isle(400.0, 1050.0, Kind::Mesa, false), isle(700.0, 1100.0, Kind::Mesa, true)];
        let land = FarLand { isles, ..Default::default() };
        let mut g = Guide::default();
        let mut reach = |x: f64, y: f64| {
            g.arrived = None;
            g.update(&land, DVec3::new(x, y, 0.0));
            g.arrived.map(|(k, _)| k)
        };
        assert_eq!(reach(10.0, 1005.0), None);
        assert_eq!(reach(400.0, 1055.0), None, "an islet is nothing to speak of");
        assert_eq!(reach(690.0, 900.0), None, "it's only overhead");
        assert_eq!(reach(690.0, 1110.0), Some(Kind::Mesa));
        assert_eq!(reach(650.0, 1110.0), None, "still there");
        assert_eq!(reach(10.0, 1005.0), Some(Kind::Meadow));
    }
}
