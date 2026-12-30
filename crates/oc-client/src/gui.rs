//! A small immediate-mode widget toolkit on top of [`UiBatch`]: buttons,
//! sliders, text fields and labels, laid out in GUI units (one unit is
//! `scale` physical pixels; the font is 8 units tall).
//!
//! Everything looks like a thing you could touch: buttons and keys stand up
//! on a lip and go down when pressed, slots and grooves are sunk, and boards
//! have an edge that catches the light.

use std::hash::{Hash, Hasher};
use std::ops::Range;
use std::time::Instant;

use winit::keyboard::KeyCode;

use crate::input::Input;
use crate::render::ui::{UiBatch, icon};
use crate::settings::Binding;
use crate::sound::{Sfx, play, play_at};

pub type Color = [u8; 4];

pub const WHITE: Color = [255, 252, 244, 255];
pub const TEXT: Color = [240, 233, 218, 255];
pub const MUTED: Color = [176, 167, 156, 255];
pub const FAINT: Color = [122, 114, 110, 255];
pub const ACCENT: Color = [134, 200, 190, 255];
pub const GOOD: Color = [156, 204, 124, 255];
pub const WARN: Color = [244, 192, 98, 255];
pub const ERROR: Color = [236, 116, 98, 255];
/// The dark line round things, and the bottom of what's sunk.
const INK: Color = [24, 21, 26, 255];
const WELL: Color = [38, 34, 41, 255];
/// The front of a button, and the lip it stands on.
const FACE: Color = [94, 86, 96, 255];
const LIP: Color = [54, 48, 58, 255];
/// Behind anything that lies over the world.
pub const SHADE: Color = [22, 19, 24, 150];

fn mix(c: Color, to: Color, t: f32) -> Color {
    std::array::from_fn(|i| if i == 3 { c[3] } else { (c[i] as f32 + (to[i] as f32 - c[i] as f32) * t).round() as u8 })
}

#[derive(Copy, Clone, Debug, PartialEq)]
pub struct Rect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

impl Rect {
    pub fn new(x: f32, y: f32, w: f32, h: f32) -> Self {
        Self { x, y, w, h }
    }
    pub fn contains(&self, p: (f32, f32)) -> bool {
        p.0 >= self.x && p.0 < self.x + self.w && p.1 >= self.y && p.1 < self.y + self.h
    }
    pub fn center_x(&self) -> f32 {
        self.x + self.w / 2.0
    }
    /// Smaller by `by` all round.
    pub fn inset(&self, by: f32) -> Self {
        Self::new(self.x + by, self.y + by, self.w - 2.0 * by, self.h - 2.0 * by)
    }
    /// Splits horizontally into two halves with `gap` between.
    pub fn split_h(&self, gap: f32) -> (Rect, Rect) {
        let w = (self.w - gap) / 2.0;
        (Rect::new(self.x, self.y, w, self.h), Rect::new(self.x + w + gap, self.y, w, self.h))
    }
}

// ----------------------------------------------------------------------------
// Surfaces
// ----------------------------------------------------------------------------

/// A rectangle with its corners taken off.
pub fn soft(ui: &mut UiBatch, r: Rect, s: f32, c: Color) {
    ui.rect(r.x + s, r.y, r.w - 2.0 * s, s, c);
    ui.rect(r.x, r.y + s, r.w, r.h - 2.0 * s, c);
    ui.rect(r.x + s, r.y + r.h - s, r.w - 2.0 * s, s, c);
}

/// A dark patch to read things on, over the world. `fade` goes from 0 to 1.
pub fn plate(ui: &mut UiBatch, r: Rect, s: f32, fade: f32) {
    soft(ui, r, s, [SHADE[0], SHADE[1], SHADE[2], (SHADE[3] as f32 * fade) as u8]);
}

/// A solid board that things lie on.
pub fn board(ui: &mut UiBatch, r: Rect, s: f32) {
    soft(ui, Rect::new(r.x - s, r.y + s, r.w + 2.0 * s, r.h + 2.0 * s), s, [0, 0, 0, 70]);
    soft(ui, Rect::new(r.x - s, r.y - s, r.w + 2.0 * s, r.h + 2.0 * s), s, INK);
    ui.gradient(r.x, r.y, r.w, r.h, [80, 73, 82, 255], [62, 56, 65, 255]);
    ui.rect(r.x, r.y, r.w, s, [255, 240, 220, 46]);
    ui.rect(r.x, r.y + r.h - s, r.w, s, [0, 0, 0, 60]);
}

/// A tab that stands up from the top of a board.
pub fn tab(ui: &mut UiBatch, r: Rect, s: f32, active: bool) {
    let c = if active { [80, 73, 82, 255] } else { [52, 47, 55, 255] };
    ui.rect(r.x + s, r.y, r.w - 2.0 * s, s, INK);
    ui.rect(r.x, r.y + s, r.w, r.h - s, INK);
    ui.rect(r.x + s, r.y + s, r.w - 2.0 * s, r.h - s, c);
    ui.rect(r.x + s, r.y + s, r.w - 2.0 * s, s, [255, 240, 220, if active { 46 } else { 20 }]);
}

/// A button too small for a label of its own.
pub fn small_button(ui: &mut UiBatch, r: Rect, s: f32, over: bool) {
    raised(ui, r, s, if over { [112, 102, 114, 255] } else { [84, 76, 86, 255] }, INK, 0.0);
}

/// Something sunk into a board.
pub fn well(ui: &mut UiBatch, r: Rect, s: f32) {
    ui.rect(r.x, r.y, r.w, r.h, WELL);
    ui.rect(r.x, r.y, r.w, s, INK);
    ui.rect(r.x, r.y + s, s, r.h - s, INK);
    ui.rect(r.x + s, r.y + r.h - s, r.w - s, s, [255, 240, 220, 30]);
}

/// Something raised that can be pressed: `down` is how far it's gone in, in
/// units, of the two it stands up by. Returns where its front is.
fn raised(ui: &mut UiBatch, r: Rect, s: f32, face: Color, edge: Color, down: f32) -> Rect {
    let lip = 2.0;
    soft(ui, r, s, edge);
    let front = Rect::new(r.x + s, r.y + (1.0 + down) * s, r.w - 2.0 * s, r.h - (2.0 + lip) * s);
    let under = (lip - down).max(0.0);
    ui.rect(front.x, front.y + front.h, front.w, under * s, mix(face, INK, 0.5));
    ui.gradient(front.x, front.y, front.w, front.h, mix(face, WHITE, 0.08), face);
    ui.rect(front.x, front.y, front.w, s, [255, 244, 226, if down > 0.0 { 26 } else { 62 }]);
    front
}

/// A bar filled to `t`, sunk into what's behind it.
pub fn bar(ui: &mut UiBatch, r: Rect, s: f32, t: f32, c: Color) {
    ui.rect(r.x, r.y, r.w, r.h, [0, 0, 0, 130]);
    let long = ((r.w - 2.0 * s) * t.clamp(0.0, 1.0)).round();
    ui.rect(r.x + s, r.y + s, long, r.h - 2.0 * s, c);
    ui.rect(r.x + s, r.y + s, long, s, [255, 255, 255, 50]);
}

/// The bar beside a list: how far down it is, and how much of it shows.
pub fn scroll_bar(ui: &mut UiBatch, r: Rect, s: f32, at: f32, shown: f32) {
    ui.rect(r.x, r.y, r.w, r.h, INK);
    let high = (r.h * shown).max(8.0 * s).round();
    let y = (r.y + (r.h - high) * at.clamp(0.0, 1.0)).round();
    ui.rect(r.x, y, r.w, high, [150, 140, 134, 255]);
    ui.rect(r.x, y, r.w, s, [255, 244, 226, 70]);
}

/// What's drawn on a key, or a picture of a mouse.
pub fn key_text(b: Binding) -> String {
    match b {
        Binding::Mouse(0) => icon::CLICK.into(),
        Binding::Mouse(1) => icon::USE.into(),
        Binding::Mouse(2) => icon::PICK.into(),
        b => b.short(),
    }
}

/// How tall a key is drawn.
pub const KEY_H: f32 = 13.0;

pub fn key_width(text: &str, s: f32) -> f32 {
    if text.chars().all(|c| c as u32 >= icon::FIRST) { UiBatch::text_width(text, s) + 2.0 * s } else { (UiBatch::text_width(text, s) + 8.0 * s).max(12.0 * s) }
}

/// Draws a key of the keyboard, or a mouse as it is. Returns how wide it is.
pub fn key(ui: &mut UiBatch, x: f32, y: f32, s: f32, text: &str) -> f32 {
    let w = key_width(text, s);
    let tw = UiBatch::text_width(text, s);
    if text.chars().all(|c| c as u32 >= icon::FIRST) {
        ui.label(x + s, y + 2.0 * s, s, TEXT, text);
    } else {
        let front = raised(ui, Rect::new(x, y, w, KEY_H * s), s, [226, 217, 200, 255], INK, 0.0);
        ui.text((front.x + (front.w - tw) / 2.0).round(), front.y + s, s, [58, 50, 58, 255], text);
    }
    w
}

// ----------------------------------------------------------------------------
// Text editing
// ----------------------------------------------------------------------------

/// A single-line ASCII text buffer with a caret.
#[derive(Clone, Debug, Default)]
pub struct TextEdit {
    pub text: String,
    caret: usize,
    /// Where what's selected begins or ends; the caret is at its other end.
    mark: Option<usize>,
    max: usize,
}

impl TextEdit {
    pub fn new(text: &str, max: usize) -> Self {
        let text: String = text.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(max).collect();
        let caret = text.len();
        Self { text, caret, mark: None, max }
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn set(&mut self, text: &str) {
        *self = Self::new(text, self.max);
    }

    /// What of it to show in so much room, at scale 1, for the caret to be in
    /// sight, and where that begins.
    pub fn window(&self, wide: f32) -> (usize, &str) {
        let first = (0..=self.caret).find(|i| self.width(*i, self.caret) <= wide).unwrap_or(self.caret);
        let end = (self.caret..=self.text.len()).rev().find(|i| self.width(first, *i) <= wide + 1.0).unwrap_or(self.caret);
        (first, &self.text[first..end])
    }

    /// How far it is from one letter to the start of another, at scale 1.
    pub fn width(&self, from: usize, to: usize) -> f32 {
        // One more for the gap after the last.
        if to > from { UiBatch::text_width(&self.text[from..to], 1.0) + 1.0 } else { 0.0 }
    }

    pub fn clear(&mut self) {
        self.text.clear();
        (self.caret, self.mark) = (0, None);
    }

    /// What's selected of it, if anything is.
    pub fn selected(&self) -> Option<Range<usize>> {
        self.mark.filter(|m| *m != self.caret).map(|m| m.min(self.caret)..m.max(self.caret))
    }

    /// Takes away what's selected. True if anything was.
    fn cut(&mut self) -> bool {
        let part = self.selected();
        self.mark = None;
        let Some(part) = part else { return false };
        self.caret = part.start;
        self.text.replace_range(part, "");
        true
    }

    /// Puts the caret somewhere, selecting what it passes if asked to.
    fn go(&mut self, to: usize, select: bool) {
        self.mark = if select { self.mark.or(Some(self.caret)) } else { None };
        self.caret = to;
    }

    fn insert(&mut self, s: &str) -> bool {
        let fits = |ch: &char| ch.is_ascii() && !ch.is_ascii_control();
        let mut changed = s.chars().any(|c| fits(&c)) && self.cut();
        for ch in s.chars().filter(fits) {
            if self.text.len() < self.max {
                self.text.insert(self.caret, ch);
                self.caret += 1;
                changed = true;
            }
        }
        changed
    }

    fn word_left(&self) -> usize {
        let b = self.text.as_bytes();
        let mut i = self.caret;
        while i > 0 && b[i - 1] == b' ' {
            i -= 1;
        }
        while i > 0 && b[i - 1] != b' ' {
            i -= 1;
        }
        i
    }

    fn word_right(&self) -> usize {
        let b = self.text.as_bytes();
        let mut i = self.caret;
        while i < b.len() && b[i] == b' ' {
            i += 1;
        }
        while i < b.len() && b[i] != b' ' {
            i += 1;
        }
        i
    }

    /// Applies this frame's typing. Returns true if the text changed.
    pub fn handle(&mut self, input: &Input, clipboard: &mut Clipboard) -> bool {
        let m = input.modifiers;
        let mut changed = false;
        if !m.shortcut() && !m.ctrl {
            changed |= self.insert(&input.text);
        }
        let (back, del) = (input.typed_key(KeyCode::Backspace), input.typed_key(KeyCode::Delete));
        if (back || del) && self.cut() {
            changed = true;
        } else if back && self.caret > 0 {
            let from = if m.shortcut() {
                0
            } else if m.alt {
                self.word_left()
            } else {
                self.caret - 1
            };
            self.text.replace_range(from..self.caret, "");
            self.caret = from;
            changed = true;
        } else if del && self.caret < self.text.len() {
            let to = if m.alt { self.word_right() } else { self.caret + 1 };
            self.text.replace_range(self.caret..to, "");
            changed = true;
        }
        if input.typed_key(KeyCode::ArrowLeft) {
            let to = match self.selected() {
                _ if m.shortcut() => 0,
                _ if m.alt => self.word_left(),
                Some(part) if !m.shift => part.start,
                _ => self.caret.saturating_sub(1),
            };
            self.go(to, m.shift);
        }
        if input.typed_key(KeyCode::ArrowRight) {
            let to = match self.selected() {
                _ if m.shortcut() => self.text.len(),
                _ if m.alt => self.word_right(),
                Some(part) if !m.shift => part.end,
                _ => (self.caret + 1).min(self.text.len()),
            };
            self.go(to, m.shift);
        }
        if input.typed_key(KeyCode::Home) {
            self.go(0, m.shift);
        }
        if input.typed_key(KeyCode::End) {
            self.go(self.text.len(), m.shift);
        }
        if m.shortcut() {
            if input.typed_key(KeyCode::KeyA) {
                (self.mark, self.caret) = (Some(0), self.text.len());
            }
            // All of it, if nothing is selected.
            let part = self.selected().unwrap_or(0..self.text.len());
            if input.typed_key(KeyCode::KeyV)
                && let Some(t) = clipboard.get() {
                    changed |= self.insert(&t.replace(['\n', '\r', '\t'], " "));
                }
            if input.typed_key(KeyCode::KeyC) && !part.is_empty() {
                clipboard.set(&self.text[part]);
            } else if input.typed_key(KeyCode::KeyX) && !part.is_empty() {
                clipboard.set(&self.text[part.clone()]);
                (self.mark, self.caret) = (Some(part.start), part.end);
                changed |= self.cut();
            }
        }
        changed
    }
}

/// Marks what's selected of a text shown from `first` on, in the line at `y`.
pub fn draw_selected(ui: &mut UiBatch, x: f32, y: f32, s: f32, edit: &TextEdit, (first, shown): (usize, &str)) {
    let Some(part) = edit.selected() else { return };
    let (from, to) = (part.start.max(first), part.end.min(first + shown.len()));
    if from < to {
        let at = x + (edit.width(first, from) - 1.0) * s;
        ui.rect(at, y - 2.0 * s, (edit.width(from, to) + 1.0) * s, 11.0 * s, [84, 112, 150, 255]);
    }
}

/// How a box to type in is shown just now.
pub struct FieldLook<'a> {
    pub focused: bool,
    pub hovered: bool,
    /// When it last changed, for the caret to blink from.
    pub since: Instant,
    /// Room left free on either side of the text, at scale 1.
    pub pad: (f32, f32),
    pub placeholder: &'a str,
}

pub fn draw_field(ui: &mut UiBatch, r: Rect, s: f32, edit: &TextEdit, look: FieldLook) {
    soft(ui, r, s, if look.focused { ACCENT } else if look.hovered { MUTED } else { INK });
    let inner = r.inset(s);
    ui.rect(inner.x, inner.y, inner.w, inner.h, [32, 28, 35, 255]);
    ui.rect(inner.x, inner.y, inner.w, s, [0, 0, 0, 90]);
    let tx = r.x + look.pad.0 * s;
    let ty = r.y + ((r.h - 7.0 * s) / 2.0).round();
    // Scrolled so that the caret stays in sight.
    let (first, shown) = edit.window(r.w / s - look.pad.0 - look.pad.1);
    if edit.text.is_empty() && !look.focused {
        ui.text(tx, ty, s, FAINT, look.placeholder);
    } else {
        if look.focused {
            draw_selected(ui, tx, ty, s, edit, (first, shown));
        }
        ui.text(tx, ty, s, TEXT, shown);
    }
    if look.focused && (look.since.elapsed().as_millis() / 530).is_multiple_of(2) {
        let cx = tx + edit.width(first, edit.caret()) * s;
        ui.rect(cx, ty - 2.0 * s, s.max(1.0), 11.0 * s, WHITE);
    }
}

/// System clipboard, opened lazily (it may be unavailable).
#[derive(Default)]
pub struct Clipboard {
    inner: Option<arboard::Clipboard>,
    failed: bool,
}

impl Clipboard {
    fn open(&mut self) -> Option<&mut arboard::Clipboard> {
        if self.inner.is_none() && !self.failed {
            match arboard::Clipboard::new() {
                Ok(c) => self.inner = Some(c),
                Err(e) => {
                    tracing::warn!("clipboard unavailable: {e}");
                    self.failed = true;
                }
            }
        }
        self.inner.as_mut()
    }
    pub fn get(&mut self) -> Option<String> {
        self.open()?.get_text().ok()
    }
    pub fn set(&mut self, text: &str) {
        if let Some(c) = self.open() {
            let _ = c.set_text(text.to_string());
        }
    }
}

// ----------------------------------------------------------------------------
// Widgets
// ----------------------------------------------------------------------------

/// Widget state that lives across frames.
pub struct GuiState {
    /// Widget being dragged (sliders).
    active: Option<u64>,
    /// Text field receiving keystrokes.
    focus: Option<u64>,
    focus_changed: Instant,
    /// What the mouse was over last frame, and is over in this one.
    hot: Option<u64>,
    next_hot: Option<u64>,
    /// A button was pressed that hasn't come up yet.
    down: bool,
    pub clipboard: Clipboard,
}

impl Default for GuiState {
    fn default() -> Self {
        Self { active: None, focus: None, focus_changed: Instant::now(), hot: None, next_hot: None, down: false, clipboard: Clipboard::default() }
    }
}

impl GuiState {
    pub fn focus(&mut self, id: &str) {
        let h = hash(id);
        if self.focus != Some(h) {
            self.focus = Some(h);
            self.focus_changed = Instant::now();
        }
    }
    pub fn clear_focus(&mut self) {
        self.focus = None;
    }
}

fn hash(id: &str) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    id.hash(&mut h);
    h.finish()
}

#[derive(Default, Clone, Copy, Debug)]
pub struct FieldResponse {
    pub changed: bool,
    pub submitted: bool,
}

pub struct Gui<'a> {
    pub batch: &'a mut UiBatch,
    pub input: &'a Input,
    pub state: &'a mut GuiState,
    /// Physical pixels per GUI unit.
    pub s: f32,
    pub w: f32,
    pub h: f32,
}

impl<'a> Gui<'a> {
    pub fn new(batch: &'a mut UiBatch, input: &'a Input, state: &'a mut GuiState, scale: f32, w: f32, h: f32) -> Self {
        state.hot = state.next_hot.take();
        if state.down && !input.mouse_held[0] {
            state.down = false;
            play(Sfx::Release);
        }
        Self { batch, input, state, s: scale, w, h }
    }

    /// Notes that the mouse is over something that can be pressed.
    fn over(&mut self, id: u64) {
        if self.state.hot != Some(id) && self.state.next_hot != Some(id) {
            play(Sfx::Hover);
        }
        self.state.next_hot = Some(id);
    }

    pub fn hovered(&self, r: Rect) -> bool {
        r.contains(self.input.cursor)
    }

    fn clicked(&self, r: Rect) -> bool {
        self.input.mouse_pressed[0] && self.hovered(r)
    }

    /// Text width in pixels at `size` × the base font size.
    pub fn text_w(&self, t: &str, size: f32) -> f32 {
        UiBatch::text_width(t, self.s * size)
    }

    pub fn label(&mut self, x: f32, y: f32, t: &str, color: Color, size: f32) {
        self.batch.label(x, y, self.s * size, color, t);
    }

    pub fn label_centered(&mut self, cx: f32, y: f32, t: &str, color: Color, size: f32) {
        let w = self.text_w(t, size);
        self.batch.label(cx - w / 2.0, y, self.s * size, color, t);
    }

    /// Text clipped with "..." to fit `max_w` pixels.
    pub fn fit(&self, t: &str, size: f32, max_w: f32) -> String {
        if self.text_w(t, size) <= max_w {
            return t.to_string();
        }
        let mut short = t.to_string();
        while !short.is_empty() && self.text_w(&format!("{short}..."), size) > max_w {
            short.pop();
        }
        short + "..."
    }

    /// Where a list or the like goes.
    pub fn panel(&mut self, r: Rect) {
        let s = self.s;
        soft(self.batch, r, s, INK);
        let r = r.inset(s);
        self.batch.rect(r.x, r.y, r.w, r.h, [44, 40, 47, 236]);
        self.batch.rect(r.x, r.y, r.w, s, [0, 0, 0, 80]);
    }

    /// The background of a row in a list. Returns whether the mouse is on it.
    pub fn row(&mut self, r: Rect, selected: bool) -> bool {
        let hover = self.hovered(r);
        if hover {
            self.over(hash(&format!("row {} {}", r.x, r.y)));
            if self.input.mouse_pressed[0] {
                play(Sfx::Tick);
            }
        }
        if selected {
            soft(self.batch, r, self.s, ACCENT);
            let r = r.inset(self.s);
            self.batch.rect(r.x, r.y, r.w, r.h, [66, 84, 84, 255]);
        } else if hover {
            soft(self.batch, r, self.s, [255, 244, 226, 22]);
        }
        hover
    }

    pub fn button(&mut self, id: &str, r: Rect, label: &str) -> bool {
        self.button_ex(id, r, label, true)
    }

    pub fn button_ex(&mut self, id: &str, r: Rect, label: &str, enabled: bool) -> bool {
        self.press(id, r, enabled, FACE, |g, front| {
            let text = g.fit(label, 1.0, front.w - 4.0 * g.s);
            let y = g.middle(front);
            let x = (front.center_x() - g.text_w(&text, 1.0) / 2.0).round();
            g.label(x, y, &text, if enabled { TEXT } else { FAINT }, 1.0);
        })
    }

    /// The button most people are here for.
    pub fn main_button(&mut self, id: &str, r: Rect, label: &str, enabled: bool) -> bool {
        self.press(id, r, enabled, [78, 128, 120, 255], |g, front| {
            let text = g.fit(label, 1.0, front.w - 4.0 * g.s);
            let y = g.middle(front);
            let x = (front.center_x() - g.text_w(&text, 1.0) / 2.0).round();
            g.label(x, y, &text, if enabled { WHITE } else { FAINT }, 1.0);
        })
    }

    /// A button for the next of several choices: what it's about on the left,
    /// and what's chosen on the right.
    pub fn choice(&mut self, id: &str, r: Rect, label: &str, value: &str) -> bool {
        self.press(id, r, true, FACE, |g, front| {
            let (s, y) = (g.s, g.middle(front));
            g.label(front.x + 5.0 * s, y, label, TEXT, 1.0);
            let value = g.fit(value, 1.0, front.w - g.text_w(label, 1.0) - 16.0 * s);
            let w = g.text_w(&value, 1.0);
            g.label((front.x + front.w - 5.0 * s - w).round(), y, &value, ACCENT, 1.0);
        })
    }

    /// Where text goes to be in the middle of a button.
    fn middle(&self, front: Rect) -> f32 {
        front.y + ((front.h - 7.0 * self.s) / 2.0).round()
    }

    /// Anything that goes down when it's pressed. `draw` puts something on its
    /// front.
    pub fn press(&mut self, id: &str, r: Rect, enabled: bool, face: Color, draw: impl FnOnce(&mut Self, Rect)) -> bool {
        let hover = self.hovered(r);
        if hover && enabled {
            self.over(hash(id));
        }
        let down = hover && enabled && self.input.mouse_held[0];
        let face = match (enabled, hover) {
            (false, _) => LIP,
            (true, true) => mix(face, WHITE, 0.14),
            (true, false) => face,
        };
        let front = raised(self.batch, r, self.s, face, if hover && enabled { [250, 236, 208, 255] } else { INK }, if down { 2.0 } else { 0.0 });
        draw(self, front);
        let clicked = self.clicked(r);
        if clicked {
            play(if enabled { Sfx::Press } else { Sfx::Deny });
            self.state.down = enabled;
        }
        clicked && enabled
    }

    /// A button with a switch on it that flips `value`.
    pub fn toggle(&mut self, id: &str, r: Rect, label: &str, value: &mut bool) -> bool {
        let on = *value;
        let hover = self.hovered(r);
        if hover {
            self.over(hash(id));
        }
        let s = self.s;
        let front = raised(self.batch, r, s, if hover { mix(FACE, WHITE, 0.14) } else { FACE }, if hover { [250, 236, 208, 255] } else { INK }, 0.0);
        let y = self.middle(front);
        let text = self.fit(label, 1.0, front.w - 34.0 * s);
        self.label(front.x + 5.0 * s, y, &text, TEXT, 1.0);
        let track = Rect::new(front.x + front.w - 25.0 * s, front.y + ((front.h - 9.0 * s) / 2.0).round(), 20.0 * s, 9.0 * s);
        soft(self.batch, track, s, INK);
        self.batch.rect(track.x + s, track.y + s, track.w - 2.0 * s, track.h - 2.0 * s, if on { [92, 150, 128, 255] } else { [50, 45, 53, 255] });
        let knob = Rect::new(track.x + if on { 10.0 * s } else { 0.0 }, track.y - s, 10.0 * s, 11.0 * s);
        raised(self.batch, knob, s, [214, 205, 190, 255], INK, 0.0);
        let clicked = self.clicked(r);
        if clicked {
            *value = !on;
            play(if on { Sfx::Off } else { Sfx::On });
        }
        clicked
    }

    /// A slider over `t` in [0, 1]: what it's about on the left, how it's set
    /// on the right, and a groove under them.
    pub fn slider(&mut self, id: &str, r: Rect, label: &str, value: &str, t: &mut f32) -> bool {
        let h = hash(id);
        let s = self.s;
        if self.clicked(r) {
            self.state.active = Some(h);
        }
        let groove = Rect::new(r.x + 5.0 * s, r.y + r.h - 6.0 * s, r.w - 10.0 * s, 3.0 * s);
        let mut changed = false;
        if self.state.active == Some(h) {
            if self.input.mouse_held[0] {
                let v = ((self.input.cursor.0 - groove.x) / groove.w).clamp(0.0, 1.0);
                if (v - *t).abs() > f32::EPSILON {
                    // It clicks along as over small teeth.
                    if (v * 20.0).round() != (*t * 20.0).round() {
                        play_at(Sfx::Tick, 0.8 + v * 0.5);
                    }
                    *t = v;
                    changed = true;
                }
            } else {
                self.state.active = None;
            }
        }
        let hover = self.hovered(r) || self.state.active == Some(h);
        if hover {
            self.over(h);
        }
        soft(self.batch, r, s, if hover { [250, 236, 208, 255] } else { INK });
        let inner = r.inset(s);
        self.batch.rect(inner.x, inner.y, inner.w, inner.h, [58, 52, 61, 255]);
        let vw = self.text_w(value, 1.0);
        let text = self.fit(label, 1.0, r.w - vw - 16.0 * s);
        self.label(r.x + 6.0 * s, r.y + 2.0 * s, &text, TEXT, 1.0);
        self.label((r.x + r.w - 6.0 * s - vw).round(), r.y + 2.0 * s, value, ACCENT, 1.0);
        self.batch.rect(groove.x, groove.y, groove.w, groove.h, INK);
        let at = (groove.w * t.clamp(0.0, 1.0)).round();
        self.batch.rect(groove.x, groove.y + s, at, s, ACCENT);
        let knob = Rect::new((groove.x + at - 3.0 * s).round(), groove.y - 2.0 * s, 7.0 * s, 8.0 * s);
        raised(self.batch, knob, s, [214, 205, 190, 255], INK, 0.0);
        changed
    }

    pub fn text_field(&mut self, id: &str, r: Rect, edit: &mut TextEdit, placeholder: &str) -> FieldResponse {
        let h = hash(id);
        let s = self.s;
        if self.input.mouse_pressed[0] {
            if self.hovered(r) {
                if self.state.focus != Some(h) {
                    self.state.focus = Some(h);
                    self.state.focus_changed = Instant::now();
                }
            } else if self.state.focus == Some(h) {
                self.state.focus = None;
            }
        }
        let focused = self.state.focus == Some(h);
        let mut resp = FieldResponse::default();
        if focused {
            resp.changed = edit.handle(self.input, &mut self.state.clipboard);
            if resp.changed {
                self.state.focus_changed = Instant::now();
                play(Sfx::Type);
            }
            resp.submitted = self.input.pressed(KeyCode::Enter) || self.input.pressed(KeyCode::NumpadEnter);
        }
        let look = FieldLook { focused, hovered: self.hovered(r), since: self.state.focus_changed, pad: (5.0, 5.0), placeholder };
        draw_field(self.batch, r, s, edit, look);
        resp
    }

    /// The game's wordmark, in blocks with some depth to them.
    pub fn logo(&mut self, cx: f32, y: f32, text: &str, size: f32) {
        let px = self.s * size;
        let x = (cx - UiBatch::text_width(text, px) / 2.0).round();
        let depth = (px * 0.75).round() as i32;
        for d in (1..=depth).rev() {
            let c = if d == depth { INK } else { mix([116, 92, 78, 255], INK, 0.25 + 0.4 * d as f32 / depth as f32) };
            self.batch.text(x, y + d as f32, px, c, text);
        }
        self.batch.text(x, y, px, [246, 236, 214, 255], text);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn typing(keys: &[KeyCode], text: &str, alt: bool) -> Input {
        let mut i = Input::default();
        for k in keys {
            i.key(*k, true, false);
        }
        i.typed(text);
        i.modifiers.alt = alt;
        i
    }

    #[test]
    fn text_edit_inserts_moves_and_deletes() {
        let mut clip = Clipboard::default();
        let mut e = TextEdit::new("hello world", 32);
        assert_eq!(e.caret(), 11);
        e.handle(&typing(&[KeyCode::ArrowLeft], "", true), &mut clip); // word left
        assert_eq!(e.caret(), 6);
        e.handle(&typing(&[], "big ", false), &mut clip);
        assert_eq!(e.text, "hello big world");
        e.handle(&typing(&[KeyCode::Backspace], "", true), &mut clip); // delete word
        assert_eq!(e.text, "hello world");
        e.handle(&typing(&[KeyCode::Home], "", false), &mut clip);
        e.handle(&typing(&[KeyCode::Delete], "", false), &mut clip);
        assert_eq!(e.text, "ello world");
        // A long one shows the end you're at.
        let long = TextEdit::new("aaaaaaaaaabbbbbbbbbb", 32);
        assert_eq!(long.window(26.0), (15, "bbbbb"));
        assert_eq!(e.window(500.0), (0, "ello world"));
        // With shift it selects, and what's typed takes the place of that.
        let shift = |keys: &[KeyCode], alt| {
            let mut i = typing(keys, "", alt);
            i.modifiers.shift = true;
            i
        };
        let mut e = TextEdit::new("one two three", 32);
        e.handle(&shift(&[KeyCode::ArrowLeft], true), &mut clip);
        assert_eq!(e.selected(), Some(8..13));
        assert!(e.handle(&typing(&[], "2", false), &mut clip) && e.text == "one two 2" && e.selected().is_none());
        e.handle(&shift(&[KeyCode::Home], false), &mut clip);
        e.handle(&typing(&[KeyCode::ArrowRight], "", false), &mut clip);
        assert!(e.selected().is_none() && e.caret() == 9, "it goes to that end");
        // All of it.
        let all = || {
            let mut i = typing(&[KeyCode::KeyA], "a", false);
            (i.modifiers.logo, i.modifiers.ctrl) = (cfg!(target_os = "macos"), !cfg!(target_os = "macos"));
            i
        };
        assert!(!e.handle(&all(), &mut clip) && e.selected() == Some(0..9) && e.text == "one two 2");
        assert!(!e.handle(&typing(&[], "\u{e9}", false), &mut clip) && e.selected().is_some(), "nothing it can write");
        assert!(e.handle(&typing(&[KeyCode::Backspace], "", false), &mut clip) && e.text.is_empty());
        // One that's full takes something else instead.
        let mut e = TextEdit::new("abcd", 4);
        e.handle(&all(), &mut clip);
        assert!(e.handle(&typing(&[], "xy", false), &mut clip) && e.text == "xy" && e.caret() == 2);
        // Non-ASCII is dropped (the font is ASCII) and the length is capped.
        let mut e = TextEdit::new("", 4);
        e.handle(&typing(&[], "héllo", false), &mut clip);
        assert_eq!(e.text, "hllo");
    }
}
