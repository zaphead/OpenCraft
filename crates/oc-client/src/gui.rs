//! A small immediate-mode widget toolkit on top of [`UiBatch`]: buttons,
//! sliders, text fields and labels, laid out in GUI units (one unit is
//! `scale` physical pixels; the font is 8 units tall).

use std::hash::{Hash, Hasher};
use std::time::Instant;

use winit::keyboard::KeyCode;

use crate::input::Input;
use crate::render::ui::{GLYPH, UiBatch};

pub type Color = [u8; 4];

pub const WHITE: Color = [255, 255, 255, 255];
pub const TEXT: Color = [236, 238, 242, 255];
pub const MUTED: Color = [188, 196, 210, 255];
pub const ACCENT: Color = [110, 170, 255, 255];
pub const WARN: Color = [255, 196, 90, 255];
pub const ERROR: Color = [255, 110, 100, 255];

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
    /// Splits horizontally into two halves with `gap` between.
    pub fn split_h(&self, gap: f32) -> (Rect, Rect) {
        let w = (self.w - gap) / 2.0;
        (Rect::new(self.x, self.y, w, self.h), Rect::new(self.x + w + gap, self.y, w, self.h))
    }
}

// ----------------------------------------------------------------------------
// Text editing
// ----------------------------------------------------------------------------

/// A single-line ASCII text buffer with a caret.
#[derive(Clone, Debug, Default)]
pub struct TextEdit {
    pub text: String,
    caret: usize,
    max: usize,
}

impl TextEdit {
    pub fn new(text: &str, max: usize) -> Self {
        let text: String = text.chars().filter(|c| c.is_ascii() && !c.is_ascii_control()).take(max).collect();
        let caret = text.len();
        Self { text, caret, max }
    }

    pub fn caret(&self) -> usize {
        self.caret
    }

    pub fn set(&mut self, text: &str) {
        *self = Self::new(text, self.max);
    }

    pub fn clear(&mut self) {
        self.text.clear();
        self.caret = 0;
    }

    fn insert(&mut self, s: &str) -> bool {
        let mut changed = false;
        for ch in s.chars() {
            if ch.is_ascii() && !ch.is_ascii_control() && self.text.len() < self.max {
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
        if input.typed_key(KeyCode::Backspace) && self.caret > 0 {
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
        }
        if input.typed_key(KeyCode::Delete) && self.caret < self.text.len() {
            let to = if m.alt { self.word_right() } else { self.caret + 1 };
            self.text.replace_range(self.caret..to, "");
            changed = true;
        }
        if input.typed_key(KeyCode::ArrowLeft) {
            self.caret = if m.shortcut() {
                0
            } else if m.alt {
                self.word_left()
            } else {
                self.caret.saturating_sub(1)
            };
        }
        if input.typed_key(KeyCode::ArrowRight) {
            self.caret = if m.shortcut() {
                self.text.len()
            } else if m.alt {
                self.word_right()
            } else {
                (self.caret + 1).min(self.text.len())
            };
        }
        if input.typed_key(KeyCode::Home) {
            self.caret = 0;
        }
        if input.typed_key(KeyCode::End) {
            self.caret = self.text.len();
        }
        if m.shortcut() {
            if input.typed_key(KeyCode::KeyV)
                && let Some(t) = clipboard.get() {
                    changed |= self.insert(&t.replace(['\n', '\r', '\t'], " "));
                }
            if input.typed_key(KeyCode::KeyC) {
                clipboard.set(&self.text);
            }
            if input.typed_key(KeyCode::KeyX) {
                clipboard.set(&self.text);
                self.clear();
                changed = true;
            }
        }
        changed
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
    pub clipboard: Clipboard,
}

impl Default for GuiState {
    fn default() -> Self {
        Self { active: None, focus: None, focus_changed: Instant::now(), clipboard: Clipboard::default() }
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
        Self { batch, input, state, s: scale, w, h }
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

    pub fn line_h(&self) -> f32 {
        GLYPH * self.s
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
        let glyph = GLYPH * self.s * size;
        let n = ((max_w / glyph) as usize).saturating_sub(3);
        format!("{}...", &t[..n.min(t.len())])
    }

    pub fn panel(&mut self, r: Rect) {
        let s = self.s;
        self.batch.rect(r.x, r.y, r.w, r.h, [12, 14, 20, 215]);
        self.batch.outline(r.x, r.y, r.w, r.h, s.max(1.0), [255, 255, 255, 28]);
    }

    /// The background of a row in a list. Returns whether the mouse is on it.
    pub fn row(&mut self, r: Rect, selected: bool) -> bool {
        let hover = self.hovered(r);
        if selected || hover {
            self.batch.rect(r.x, r.y, r.w, r.h, if selected { [44, 62, 96, 230] } else { [255, 255, 255, 18] });
        }
        if selected {
            self.batch.outline(r.x, r.y, r.w, r.h, self.s, [150, 190, 255, 255]);
        }
        hover
    }

    fn frame(&mut self, r: Rect, fill: Color, border: Color) {
        let s = self.s;
        self.batch.rect(r.x, r.y, r.w, r.h, border);
        self.batch.rect(r.x + s, r.y + s, r.w - 2.0 * s, r.h - 2.0 * s, fill);
        self.batch.rect(r.x + s, r.y + s, r.w - 2.0 * s, s, [255, 255, 255, 26]);
    }

    pub fn button(&mut self, id: &str, r: Rect, label: &str) -> bool {
        self.button_ex(id, r, label, true)
    }

    pub fn button_ex(&mut self, id: &str, r: Rect, label: &str, enabled: bool) -> bool {
        let _ = id;
        let hover = enabled && self.hovered(r);
        let pressed = hover && self.input.mouse_held[0];
        let fill = if !enabled {
            [34, 36, 42, 200]
        } else if pressed {
            [40, 52, 74, 245]
        } else if hover {
            [62, 84, 120, 245]
        } else {
            [42, 46, 56, 238]
        };
        let border = if hover { [150, 190, 255, 255] } else { [8, 9, 12, 255] };
        self.frame(r, fill, border);
        let color = if enabled { TEXT } else { [110, 114, 122, 255] };
        let text = self.fit(label, 1.0, r.w - 6.0 * self.s);
        let ty = r.y + (r.h - self.line_h()) / 2.0;
        self.label_centered(r.center_x(), ty, &text, color, 1.0);
        enabled && self.clicked(r)
    }

    /// A button showing `label: ON/OFF` that flips `value`.
    pub fn toggle(&mut self, id: &str, r: Rect, label: &str, value: &mut bool) -> bool {
        let text = format!("{label}: {}", if *value { "On" } else { "Off" });
        if self.button(id, r, &text) {
            *value = !*value;
            true
        } else {
            false
        }
    }

    /// A horizontal slider over `t` in [0, 1] with `label` drawn on it.
    pub fn slider(&mut self, id: &str, r: Rect, label: &str, t: &mut f32) -> bool {
        let h = hash(id);
        let s = self.s;
        if self.clicked(r) {
            self.state.active = Some(h);
        }
        let mut changed = false;
        if self.state.active == Some(h) {
            if self.input.mouse_held[0] {
                let v = ((self.input.cursor.0 - r.x - 2.0 * s) / (r.w - 4.0 * s)).clamp(0.0, 1.0);
                if (v - *t).abs() > f32::EPSILON {
                    *t = v;
                    changed = true;
                }
            } else {
                self.state.active = None;
            }
        }
        let hover = self.hovered(r) || self.state.active == Some(h);
        self.frame(r, [26, 29, 36, 240], if hover { [150, 190, 255, 255] } else { [8, 9, 12, 255] });
        let inner = r.w - 2.0 * s;
        self.batch.rect(r.x + s, r.y + s, inner * t.clamp(0.0, 1.0), r.h - 2.0 * s, [70, 110, 170, 170]);
        // The handle: notches at the top and bottom edges, clear of the label.
        let kx = r.x + s + (inner - 4.0 * s) * t.clamp(0.0, 1.0);
        let knob = if hover { [235, 240, 255, 255] } else { [190, 196, 210, 255] };
        let notch = (r.h * 0.22).max(2.0 * s);
        self.batch.rect(kx, r.y, 4.0 * s, notch, knob);
        self.batch.rect(kx, r.y + r.h - notch, 4.0 * s, notch, knob);
        let ty = r.y + (r.h - self.line_h()) / 2.0;
        let text = self.fit(label, 1.0, r.w - 6.0 * s);
        self.label_centered(r.center_x(), ty, &text, TEXT, 1.0);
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
            }
            resp.submitted = self.input.pressed(KeyCode::Enter) || self.input.pressed(KeyCode::NumpadEnter);
        }
        let border = if focused {
            [170, 200, 255, 255]
        } else if self.hovered(r) {
            [120, 130, 150, 255]
        } else {
            [70, 74, 84, 255]
        };
        self.batch.rect(r.x, r.y, r.w, r.h, border);
        self.batch.rect(r.x + s, r.y + s, r.w - 2.0 * s, r.h - 2.0 * s, [6, 7, 10, 245]);
        let tx = r.x + 4.0 * s;
        let ty = r.y + (r.h - self.line_h()) / 2.0;
        let glyph = GLYPH * s;
        // Scroll so the caret stays visible.
        let visible = ((r.w - 8.0 * s) / glyph).floor().max(1.0) as usize;
        let first = edit.caret().saturating_sub(visible.saturating_sub(1));
        if edit.text.is_empty() && !focused {
            self.batch.text(tx, ty, s, MUTED, placeholder);
        } else {
            let end = (first + visible).min(edit.text.len());
            self.batch.text(tx, ty, s, TEXT, &edit.text[first..end]);
        }
        let blink = (self.state.focus_changed.elapsed().as_millis() / 530).is_multiple_of(2);
        if focused && blink {
            let cx = tx + (edit.caret() - first) as f32 * glyph;
            self.batch.rect(cx, ty - s, s.max(1.0), glyph + 2.0 * s, WHITE);
        }
        resp
    }

    /// The game's wordmark with an extruded shadow.
    pub fn logo(&mut self, cx: f32, y: f32, text: &str, size: f32) {
        let px = self.s * size;
        let w = UiBatch::text_width(text, px);
        let x = cx - w / 2.0;
        let depth = (px * 0.5).max(2.0) as i32;
        for d in (1..=depth).rev() {
            let shade = 30 + (depth - d) as u8 * 3;
            self.batch.text(x + d as f32 * 0.6, y + d as f32, px, [shade, shade + 8, shade + 24, 255], text);
        }
        self.batch.text(x, y, px, [244, 246, 250, 255], text);
        // A thin accent underline.
        let uw = w * 0.42;
        self.batch.rect(cx - uw / 2.0, y + GLYPH * px + 4.0 * self.s, uw, self.s.max(2.0), ACCENT);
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
        // Non-ASCII is dropped (the font is ASCII) and the length is capped.
        let mut e = TextEdit::new("", 4);
        e.handle(&typing(&[], "héllo", false), &mut clip);
        assert_eq!(e.text, "hllo");
    }
}
