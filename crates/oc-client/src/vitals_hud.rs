//! Health, food and air above the hotbar, the red flash of being hurt, and
//! what you see when you die.

use std::time::Instant;

use oc_protocol::Vitals;

use crate::gui;
use crate::render::ui::UiBatch;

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

/// 7×7 pixel marks: a heart, an apple and a bubble.
const HEART: [u8; 7] = [0b0110110, 0b1111111, 0b1111111, 0b1111111, 0b0111110, 0b0011100, 0b0001000];
const APPLE: [u8; 7] = [0b0000100, 0b0001000, 0b0110110, 0b1111111, 0b1111111, 0b0111110, 0b0110110];
const BUBBLE: [u8; 7] = [0b0011100, 0b0100010, 0b1001001, 0b1000101, 0b1000001, 0b0100010, 0b0011100];

fn mark(ui: &mut UiBatch, x: f32, y: f32, px: f32, rows: &[u8; 7], color: [u8; 4]) {
    for (j, row) in rows.iter().enumerate() {
        for i in 0..7 {
            if row >> (6 - i) & 1 == 1 {
                ui.rect(x + i as f32 * px, y + j as f32 * px, px, px, color);
            }
        }
    }
}

/// Bars sitting on `bottom`: health left, food right, air above food while
/// it's running out.
pub fn bars(ui: &mut UiBatch, v: &Vitals, x: f32, bottom: f32, width: f32, s: f32, secs: f32) {
    let w = width * 0.46;
    let low = |f: f32| if f <= 5.0 { 0.65 + 0.35 * (secs * 7.0).sin() } else { 1.0 };
    let mut bar = |x: f32, y: f32, value: f32, rows: &[u8; 7], color: [u8; 3]| {
        let k = low(value);
        let c = color.map(|c| (c as f32 * k) as u8);
        let left = x + 9.0 * s;
        let len = w - 9.0 * s;
        mark(ui, x - s, y - s, s, rows, [0, 0, 0, 110]);
        mark(ui, x, y - 1.0 * s, s, rows, [c[0], c[1], c[2], 255]);
        ui.rect(left - s, y, len + 2.0 * s, 5.0 * s, [0, 0, 0, 150]);
        let fill = (len * (value / Vitals::MAX).clamp(0.0, 1.0)).round();
        ui.rect(left, y + s, fill, 3.0 * s, [c[0], c[1], c[2], 255]);
        ui.rect(left, y + s, fill, s, [255, 255, 255, 60]);
        for i in 1..10 {
            ui.rect(left + (len * i as f32 / 10.0).round(), y + s, s * 0.5, 3.0 * s, [0, 0, 0, 90]);
        }
    };
    let y = bottom - 8.0 * s;
    bar(x, y, v.health, &HEART, [226, 62, 56]);
    bar(x + width - w, y, v.food, &APPLE, [232, 160, 56]);
    if v.air < Vitals::MAX - 0.01 {
        bar(x + width - w, y - 9.0 * s, v.air, &BUBBLE, [92, 190, 240]);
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
                "You wake at home. What you carried is gone."
            } else {
                "You wake at home. What you carried is where you fell."
            };
            let sw = UiBatch::text_width(sub, s);
            let m = gui::MUTED;
            ui.label((w - sw) / 2.0, h * 0.38 + 26.0 * s, s, [m[0], m[1], m[2], a(255.0)], sub);
        }
    }
}
