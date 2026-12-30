//! Health, food and air above the hotbar, the red flash of being hurt, and
//! what you see when you die.

use std::time::Instant;

use oc_protocol::Vitals;

use crate::gui;
use crate::render::ui::{UiBatch, icon};

const HURT_SECS: f32 = 0.45;
const DEATH_SECS: f32 = 6.0;

/// How you're doing, and what just happened to you.
#[derive(Default)]
pub struct Condition {
    pub vitals: Vitals,
    /// When health last dropped, and by how much.
    pub hurt: Option<(Instant, f32)>,
    pub died: Option<(Instant, String)>,
}

impl Condition {
    pub fn set_vitals(&mut self, v: Vitals) {
        let lost = self.vitals.health - v.health;
        if lost > 0.4 {
            self.hurt = Some((Instant::now(), lost));
        }
        self.vitals = v;
    }
}

/// Bars sitting on `bottom`: health left, food right, air above food while
/// it's running out.
pub fn bars(ui: &mut UiBatch, v: &Vitals, x: f32, bottom: f32, width: f32, s: f32, secs: f32) {
    let w = width * 0.46;
    let low = |f: f32| if f <= 5.0 { 0.65 + 0.35 * (secs * 7.0).sin() } else { 1.0 };
    let mut bar = |x: f32, y: f32, value: f32, mark: char, color: [u8; 3]| {
        let k = low(value);
        let c = color.map(|c| (c as f32 * k) as u8);
        let left = x + 9.0 * s;
        let len = w - 9.0 * s;
        ui.label(x, y - s, s, [c[0], c[1], c[2], 255], &String::from(mark));
        gui::bar(ui, gui::Rect::new(left - s, y, len + 2.0 * s, 5.0 * s), s, value / Vitals::MAX, [c[0], c[1], c[2], 255]);
    };
    let y = bottom - 8.0 * s;
    bar(x, y, v.health, icon::HEART, [226, 62, 56]);
    bar(x + width - w, y, v.food, icon::APPLE, [232, 160, 56]);
    if v.air < Vitals::MAX - 0.01 {
        bar(x + width - w, y - 9.0 * s, v.air, icon::BUBBLE, [92, 190, 240]);
    }
}

pub fn overlays(ui: &mut UiBatch, you: &Condition, s: f32, w: f32, h: f32) {
    if let Some((at, lost)) = you.hurt {
        let t = at.elapsed().as_secs_f32() / HURT_SECS;
        if t < 1.0 {
            let a = ((1.0 - t) * (50.0 + lost * 14.0).min(150.0)) as u8;
            let edge = h * 0.22;
            ui.gradient(0.0, 0.0, w, edge, [170, 10, 10, a], [170, 10, 10, 0]);
            ui.gradient(0.0, h - edge, w, edge, [170, 10, 10, 0], [170, 10, 10, a]);
        }
    }
    if let Some((at, reason)) = &you.died {
        let t = at.elapsed().as_secs_f32();
        if t < DEATH_SECS {
            // Dark at once, then home comes back.
            let k = if t < 2.0 { 1.0 } else { (1.0 - (t - 2.0) / (DEATH_SECS - 2.0)).max(0.0) };
            let a = |v: f32| (v * k) as u8;
            ui.rect(0.0, 0.0, w, h, [8, 6, 12, a(235.0)]);
            let tw = UiBatch::text_width(reason, s * 2.0);
            ui.label((w - tw) / 2.0, h * 0.38, s * 2.0, [255, 232, 220, a(255.0)], reason);
            let sub = if reason.contains("stony world") {
                "Your things are gone."
            } else {
                "Your things are where you died."
            };
            let sw = UiBatch::text_width(sub, s);
            let m = gui::MUTED;
            ui.label((w - sw) / 2.0, h * 0.38 + 26.0 * s, s, [m[0], m[1], m[2], a(255.0)], sub);
        }
    }
}
