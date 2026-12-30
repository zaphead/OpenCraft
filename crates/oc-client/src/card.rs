//! Small cards that say how something is doing, in pictures and numbers
//! rather than in sentences.

use crate::gui::{self, Color, KEY_H, Rect};
use crate::render::ui::UiBatch;

/// One thing on a line of a card. Lengths are in GUI units.
#[derive(Clone, Debug, PartialEq)]
pub enum Bit {
    Text(Color, String),
    /// A bar that long, filled from 0 to 1.
    Bar(f32, f32, Color),
    /// The same, shaped like a battery.
    Battery(f32, Color),
    /// A key to press.
    Key(String),
    /// Nothing, between two things that don't belong together.
    Gap(f32),
}

pub fn text(c: Color, t: impl Into<String>) -> Bit {
    Bit::Text(c, t.into())
}

const LINE: f32 = 10.0;
const GAP: f32 = 4.0;
const PAD: f32 = 5.0;
const BATTERY: f32 = 22.0;

impl Bit {
    fn width(&self, s: f32) -> f32 {
        match self {
            Bit::Text(_, t) => UiBatch::text_width(t, s),
            Bit::Bar(w, ..) => w * s,
            Bit::Battery(..) => BATTERY * s,
            Bit::Key(k) => gui::key_width(k, s),
            Bit::Gap(w) => w * s,
        }
    }

    fn draw(&self, ui: &mut UiBatch, x: f32, y: f32, s: f32) {
        match self {
            Bit::Text(c, t) => drop(ui.label(x, y, s, *c, t)),
            Bit::Bar(w, t, c) => gui::bar(ui, Rect::new(x, y + s, w * s, 5.0 * s), s, *t, *c),
            Bit::Battery(t, c) => {
                gui::bar(ui, Rect::new(x, y, (BATTERY - 2.0) * s, 7.0 * s), s, *t, *c);
                ui.outline(x, y, (BATTERY - 2.0) * s, 7.0 * s, s, gui::TEXT);
                ui.rect(x + (BATTERY - 2.0) * s, y + 2.0 * s, 1.0 * s, 3.0 * s, gui::TEXT);
            }
            Bit::Key(k) => drop(gui::key(ui, x, y - 3.0 * s, s, k)),
            Bit::Gap(_) => {}
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Card {
    pub lines: Vec<Vec<Bit>>,
}

impl Card {
    pub fn line(&mut self, bits: impl IntoIterator<Item = Bit>) {
        self.lines.push(bits.into_iter().collect());
    }

    pub fn size(&self, s: f32) -> (f32, f32) {
        let wide = self.lines.iter().map(|l| line_width(l, s)).fold(0.0, f32::max);
        let high: f32 = self.lines.iter().map(|l| line_height(l)).sum();
        (wide + 2.0 * PAD * s, (high - 3.0 + 2.0 * PAD - 1.0) * s)
    }

    /// Draws it with its top left corner there. `middle` puts each line in
    /// the middle.
    pub fn draw(&self, ui: &mut UiBatch, x: f32, y: f32, s: f32, middle: bool) {
        let (w, h) = self.size(s);
        gui::plate(ui, Rect::new(x, y, w, h), s, 1.0);
        let mut y = y + PAD * s;
        for l in &self.lines {
            let high = line_height(l) * s;
            let x = if middle { (x + (w - line_width(l, s)) / 2.0).round() } else { x + PAD * s };
            draw_line(ui, l, x, if high > LINE * s { y + 3.0 * s } else { y }, s);
            y += high;
        }
    }

    /// All that's written on it.
    #[cfg(test)]
    pub fn words(&self) -> Vec<String> {
        let word = |b: &Bit| match b {
            Bit::Text(_, t) => t.chars().filter(|c| c.is_ascii()).collect::<String>().trim().to_string(),
            Bit::Key(k) => format!("[{k}]"),
            _ => String::new(),
        };
        self.lines.iter().map(|l| l.iter().map(word).filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")).collect()
    }
}

/// Draws one line by itself.
pub fn draw_line(ui: &mut UiBatch, l: &[Bit], mut x: f32, y: f32, s: f32) {
    for b in l {
        b.draw(ui, x, y, s);
        x += b.width(s) + GAP * s;
    }
}

pub fn line_width(l: &[Bit], s: f32) -> f32 {
    l.iter().map(|b| b.width(s)).sum::<f32>() + GAP * s * l.len().saturating_sub(1) as f32
}

fn line_height(l: &[Bit]) -> f32 {
    if l.iter().any(|b| matches!(b, Bit::Key(_))) { KEY_H + 1.0 } else { LINE }
}

/// A distance in metres, with a comma in the thousands.
pub fn metres(d: f64) -> String {
    let n = d.round().max(0.0) as i64;
    if n >= 1000 { format!("{},{:03} m", n / 1000, n % 1000) } else { format!("{n} m") }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cards_are_as_big_as_what_is_on_them() {
        let mut c = Card::default();
        c.line([text(gui::TEXT, "ill"), Bit::Bar(20.0, 0.5, gui::GOOD)]);
        assert_eq!(c.size(2.0), (2.0 * (7.0 + 4.0 + 20.0 + 10.0), 2.0 * 16.0));
        c.line([Bit::Key("Space".into()), text(gui::TEXT, "Jump")]);
        assert_eq!(c.words(), ["ill", "[Space] Jump"]);
        assert_eq!([metres(12.4), metres(1614.0), metres(12005.0)], ["12 m", "1,614 m", "12,005 m"]);
    }
}
