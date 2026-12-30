//! The compass at the top of the screen.

use std::f32::consts::{PI, TAU};

use crate::gui;
use crate::render::ui::UiBatch;

/// Half the angle it spans.
const SPAN: f32 = 1.15;
/// Marks all the way round.
const MARKS: usize = 24;

/// Turn from where you look to the way at an angle; positive is to the left.
fn turn_to(yaw: f32, way: f32) -> f32 {
    (way - yaw + PI).rem_euclid(TAU) - PI
}

pub fn compass(ui: &mut UiBatch, yaw: f32, s: f32, w: f32) {
    let half = 80.0 * s;
    let (cx, top) = ((w / 2.0).round(), 5.0 * s);
    // Fades towards its ends.
    let fade = |x: f32| (1.0 - ((x - cx).abs() / half).powi(3)).clamp(0.0, 1.0);
    let strips = 32;
    let wide = 2.0 * half / strips as f32;
    for i in 0..strips {
        let x = cx - half + wide * i as f32;
        let [r, g, b, a] = gui::SHADE;
        ui.rect(x, top, wide, 12.0 * s, [r, g, b, (fade(x + wide / 2.0) * a as f32) as u8]);
    }
    for i in 0..MARKS {
        let turn = turn_to(yaw, i as f32 * TAU / MARKS as f32);
        if turn.abs() > SPAN {
            continue;
        }
        let x = (cx - turn / SPAN * half).round();
        let faded = |[r, g, b, _]: gui::Color, a: f32| [r, g, b, (fade(x) * a) as u8];
        match i % (MARKS / 4) {
            0 => {
                let l = ["N", "W", "S", "E"][i / (MARKS / 4)];
                let c = if i == 0 { gui::WARN } else { gui::TEXT };
                ui.label((x - UiBatch::text_width(l, s) / 2.0).round(), top + 3.0 * s, s, faded(c, 255.0), l);
            }
            // The ways between are a little taller.
            m => {
                let high = if m == MARKS / 8 { 4.0 } else { 2.0 };
                ui.rect((x - s / 2.0).round(), top + (6.0 - high / 2.0) * s, s, high * s, faded(gui::MUTED, 170.0));
            }
        }
    }
    ui.rect((cx - s / 2.0).round(), top + 12.0 * s, s, 2.0 * s, gui::TEXT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_compass_turns_the_short_way_round() {
        assert!(turn_to(0.0, 0.0).abs() < 1e-5);
        // East, three quarters round to the left, is to the right of north.
        assert!((turn_to(0.0, 1.5 * PI) + PI / 2.0).abs() < 1e-5);
        for k in -40..40 {
            assert!(turn_to(k as f32 * 0.7, 1.0).abs() <= PI + 1e-4);
        }
    }
}
