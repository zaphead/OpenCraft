//! Chat log and command bar with live completion from the shared command
//! grammar (`oc_protocol::commands`).

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use oc_protocol::ChatKind;
use oc_protocol::commands::{self, SuggestContext, Suggestion, Suggestions};
use winit::keyboard::KeyCode;

use crate::gui::{self, Clipboard, Color, Rect, TextEdit};
use crate::input::Input;
use crate::render::ui::{GLYPH, UiBatch};

const MAX_LINE: usize = 256;
const MAX_LOG: usize = 200;
const MAX_HISTORY: usize = 100;
const VISIBLE_SUGGESTIONS: usize = 8;
/// How long chat stays on screen while the console is closed.
const FADE_AFTER: Duration = Duration::from_secs(10);

pub enum Submit {
    Chat(String),
    Command(String),
}

struct ChatLine {
    kind: ChatKind,
    text: String,
    at: Instant,
}

/// Tab-cycling through one set of suggestions.
struct Cycle {
    base: String,
    items: Vec<Suggestion>,
    index: usize,
    applied: String,
}

pub struct Console {
    pub open: bool,
    edit: TextEdit,
    history: Vec<String>,
    history_pos: Option<usize>,
    draft: String,
    log: VecDeque<ChatLine>,
    scroll: usize,
    suggestions: Suggestions,
    selected: usize,
    cycle: Option<Cycle>,
    opened_at: Instant,
}

impl Default for Console {
    fn default() -> Self {
        Self {
            open: false,
            edit: TextEdit::new("", MAX_LINE),
            history: Vec::new(),
            history_pos: None,
            draft: String::new(),
            log: VecDeque::new(),
            scroll: 0,
            suggestions: Suggestions::default(),
            selected: 0,
            cycle: None,
            opened_at: Instant::now(),
        }
    }
}

impl Console {
    pub fn open(&mut self, prefill: &str, ctx: &SuggestContext) {
        self.open = true;
        self.edit.set(prefill);
        self.history_pos = None;
        self.scroll = 0;
        self.cycle = None;
        self.opened_at = Instant::now();
        self.refresh(ctx);
    }

    pub fn close(&mut self) {
        self.open = false;
        self.edit.clear();
        self.suggestions = Suggestions::default();
        self.cycle = None;
    }

    pub fn push(&mut self, kind: ChatKind, text: impl Into<String>) {
        self.log.push_back(ChatLine { kind, text: text.into(), at: Instant::now() });
        while self.log.len() > MAX_LOG {
            self.log.pop_front();
        }
    }

    fn refresh(&mut self, ctx: &SuggestContext) {
        self.selected = 0;
        self.suggestions = match self.edit.text.strip_prefix('/') {
            Some(line) if self.edit.caret() == self.edit.text.len() => {
                let mut s = commands::suggest(line, ctx);
                for item in &mut s.items {
                    item.from += 1;
                }
                s
            }
            _ => Suggestions::default(),
        };
    }

    fn apply(&mut self, from: usize, text: &str) {
        let mut line = self.edit.text[..from.min(self.edit.text.len())].to_string();
        line.push_str(text);
        self.edit.set(&line);
    }

    /// Handles typing while open. Returns a line to send on Enter.
    pub fn update(&mut self, input: &Input, clipboard: &mut Clipboard, ctx: &SuggestContext, layout: &ConsoleLayout) -> Option<Submit> {
        if !self.open {
            return None;
        }
        if input.pressed(KeyCode::Enter) || input.pressed(KeyCode::NumpadEnter) {
            let line = self.edit.text.trim().to_string();
            self.close();
            if line.is_empty() {
                return None;
            }
            if self.history.last() != Some(&line) {
                self.history.push(line.clone());
                if self.history.len() > MAX_HISTORY {
                    self.history.remove(0);
                }
            }
            return Some(match line.strip_prefix('/') {
                Some(cmd) => Submit::Command(cmd.to_string()),
                None => Submit::Chat(line),
            });
        }

        if input.typed_key(KeyCode::Tab) {
            let reverse = input.modifiers.shift;
            match &mut self.cycle {
                Some(c) if c.applied == self.edit.text && !c.items.is_empty() => {
                    let n = c.items.len();
                    c.index = if reverse { (c.index + n - 1) % n } else { (c.index + 1) % n };
                    let line = format!("{}{}", c.base, c.items[c.index].text);
                    c.applied = line.clone();
                    self.edit.set(&line);
                }
                _ => {
                    if let Some(item) = self.suggestions.items.get(self.selected).cloned() {
                        let base = self.edit.text[..item.from].to_string();
                        let line = format!("{base}{}", item.text);
                        self.cycle = Some(Cycle {
                            base,
                            items: self.suggestions.items.clone(),
                            index: self.selected,
                            applied: line.clone(),
                        });
                        self.edit.set(&line);
                    }
                }
            }
            // Keep the cycle's list; recompute hints for the new text.
            let keep = self.cycle.take();
            self.refresh(ctx);
            self.cycle = keep;
            return None;
        }

        let showing = !self.suggestions.items.is_empty() && self.cycle.is_none();
        let up = input.typed_key(KeyCode::ArrowUp);
        let down = input.typed_key(KeyCode::ArrowDown);
        if showing && (up || down) {
            let n = self.suggestions.items.len();
            self.selected = if up { (self.selected + n - 1) % n } else { (self.selected + 1) % n };
        } else if up || down {
            self.browse_history(up, ctx);
        }

        if input.mouse_pressed[0]
            && self.cycle.is_none()
            && let Some(i) = layout.suggestion_at(input.cursor, self.suggestion_window())
        {
                let item = self.suggestions.items[i].clone();
                self.apply(item.from, &item.text);
                self.cycle = None;
                self.refresh(ctx);
            }

        if input.scroll != 0.0 {
            let max = self.log.len().saturating_sub(layout.open_lines);
            let step = input.scroll.signum() as i64 * 3;
            self.scroll = (self.scroll as i64 + step).clamp(0, max as i64) as usize;
        }

        let before = (self.edit.text.clone(), self.edit.caret());
        if self.edit.handle(input, clipboard) || before.1 != self.edit.caret() {
            self.cycle = None;
            self.history_pos = None;
            self.refresh(ctx);
        }
        None
    }

    fn browse_history(&mut self, up: bool, ctx: &SuggestContext) {
        if self.history.is_empty() {
            return;
        }
        let pos = match (self.history_pos, up) {
            (None, true) => {
                self.draft = self.edit.text.clone();
                Some(self.history.len() - 1)
            }
            (None, false) => None,
            (Some(p), true) => Some(p.saturating_sub(1)),
            (Some(p), false) if p + 1 < self.history.len() => Some(p + 1),
            (Some(_), false) => None,
        };
        self.history_pos = pos;
        let text = match pos {
            Some(p) => self.history[p].clone(),
            None => self.draft.clone(),
        };
        self.edit.set(&text);
        self.cycle = None;
        self.refresh(ctx);
    }

    /// The slice of suggestions on screen: (first index, count). The list
    /// scrolls to keep the selection visible.
    fn suggestion_window(&self) -> (usize, usize) {
        let n = self.suggestions.items.len();
        let first = self.selected.saturating_sub(VISIBLE_SUGGESTIONS - 1);
        (first, n.saturating_sub(first).min(VISIBLE_SUGGESTIONS))
    }

    pub fn draw(&self, batch: &mut UiBatch, layout: &ConsoleLayout, cursor: (f32, f32)) {
        let s = layout.s;
        let glyph = GLYPH * s;
        let line_h = glyph + 2.0 * s;

        // Chat log.
        let max_cols = ((layout.log_w - 4.0 * s) / glyph).max(10.0) as usize;
        let mut rows: Vec<(Color, String, f32)> = Vec::new();
        let now = Instant::now();
        let take = if self.open { layout.open_lines } else { 10 };
        for line in self.log.iter().rev().skip(if self.open { self.scroll } else { 0 }) {
            let alpha = if self.open {
                1.0
            } else {
                let age = now - line.at;
                if age > FADE_AFTER {
                    break;
                }
                (1.0 - (age.as_secs_f32() - FADE_AFTER.as_secs_f32() + 1.0).max(0.0)).clamp(0.0, 1.0)
            };
            let color = match line.kind {
                ChatKind::Chat => gui::TEXT,
                ChatKind::Info => [176, 204, 255, 255],
                ChatKind::Error => gui::ERROR,
            };
            for row in wrap(&line.text, max_cols).into_iter().rev() {
                rows.push((color, row, alpha));
            }
            if rows.len() >= take {
                break;
            }
        }
        rows.truncate(take);
        // Keep the log clear of the suggestion popup.
        let popup_rows = if !self.open {
            0
        } else if !self.suggestions.items.is_empty() && self.cycle.is_none() {
            let n = self.suggestions.items.len();
            n.min(VISIBLE_SUGGESTIONS) + usize::from(n > VISIBLE_SUGGESTIONS)
        } else {
            usize::from(self.suggestions.error.is_some() || self.suggestions.hint.is_some())
        };
        let log_bottom = layout.input.y - 4.0 * s - popup_rows as f32 * line_h;
        for (i, (color, text, alpha)) in rows.iter().enumerate() {
            let y = log_bottom - (i + 1) as f32 * line_h;
            let a = (*alpha * 255.0) as u8;
            batch.rect(layout.input.x, y, layout.log_w, line_h, [0, 0, 0, (a as f32 * 0.45) as u8]);
            batch.label(layout.input.x + 2.0 * s, y + s, s, [color[0], color[1], color[2], a], text);
        }
        if !self.open {
            return;
        }

        // Input line.
        let r = layout.input;
        batch.rect(r.x, r.y, r.w, r.h, [0, 0, 0, 170]);
        let tx = r.x + 3.0 * s;
        let ty = r.y + (r.h - glyph) / 2.0;
        let cols = ((r.w - 6.0 * s) / glyph) as usize;
        let first = self.edit.caret().saturating_sub(cols.saturating_sub(2));
        let shown = &self.edit.text[first..self.edit.text.len().min(first + cols)];
        batch.text(tx, ty, s, gui::TEXT, shown);
        // Ghost completion of the selected suggestion.
        if let Some(item) = self.suggestions.items.get(self.selected)
            && self.cycle.is_none() {
                let partial = &self.edit.text[item.from.min(self.edit.text.len())..];
                if let Some(rest) = item.text.strip_prefix(partial) {
                    let gx = tx + (self.edit.text.len() - first) as f32 * glyph;
                    batch.text(gx, ty, s, [120, 124, 134, 255], rest);
                }
            }
        if (self.opened_at.elapsed().as_millis() / 530).is_multiple_of(2) {
            let cx = tx + (self.edit.caret() - first) as f32 * glyph;
            batch.rect(cx, ty - s, s.max(1.0), glyph + 2.0 * s, gui::WHITE);
        }

        // Suggestions, or the usage hint / error.
        let items = &self.suggestions.items;
        if !items.is_empty() && self.cycle.is_none() {
            let (first_visible, count) = self.suggestion_window();
            let shown: Vec<(usize, &Suggestion)> = items.iter().enumerate().skip(first_visible).take(count).collect();
            let from = items[0].from;
            let x = tx + (from.saturating_sub(first)) as f32 * glyph - 2.0 * s;
            let text_cols = shown.iter().map(|(_, i)| i.text.len()).max().unwrap_or(0);
            let detail_cols = shown.iter().filter_map(|(_, i)| i.detail.as_ref().map(|d| d.len())).max().unwrap_or(0);
            let w = (text_cols as f32 + if detail_cols > 0 { detail_cols as f32 + 3.0 } else { 0.0 }) * glyph + 4.0 * s;
            let x = x.min(r.x + r.w - w).max(r.x);
            // Top-down, like any dropdown: Down moves the highlight down.
            for (j, (i, item)) in shown.iter().enumerate() {
                let rect = layout.suggestion_rect(ConsoleLayout::item_row(j, count), x, w);
                let selected = *i == self.selected;
                let hover = rect.contains(cursor);
                batch.rect(rect.x, rect.y, rect.w, rect.h, if selected { [40, 56, 84, 235] } else if hover { [30, 34, 44, 235] } else { [8, 9, 12, 225] });
                let color = if selected { [255, 236, 140, 255] } else { [210, 214, 222, 255] };
                batch.text(rect.x + 2.0 * s, rect.y + s, s, color, &item.text);
                if let Some(d) = &item.detail {
                    batch.text(rect.x + 2.0 * s + (text_cols as f32 + 3.0) * glyph, rect.y + s, s, gui::MUTED, d);
                }
            }
            if items.len() > VISIBLE_SUGGESTIONS {
                let rect = layout.suggestion_rect(count, x, w);
                batch.text(rect.x + 2.0 * s, rect.y + s, s, gui::MUTED, &format!("{} of {}", self.selected + 1, items.len()));
            }
        } else if let Some(err) = &self.suggestions.error {
            let rect = layout.suggestion_rect(0, r.x, (err.len() as f32 + 1.0) * glyph);
            batch.rect(rect.x, rect.y, rect.w, rect.h, [30, 8, 8, 225]);
            batch.text(rect.x + 2.0 * s, rect.y + s, s, gui::ERROR, err);
        } else if let Some(hint) = &self.suggestions.hint {
            let rect = layout.suggestion_rect(0, r.x, (hint.len() as f32 + 1.0) * glyph);
            batch.rect(rect.x, rect.y, rect.w, rect.h, [8, 9, 12, 225]);
            batch.text(rect.x + 2.0 * s, rect.y + s, s, gui::MUTED, hint);
        }
    }
}

/// Screen geometry shared by input handling and drawing.
pub struct ConsoleLayout {
    pub s: f32,
    pub input: Rect,
    pub log_w: f32,
    pub open_lines: usize,
}

impl ConsoleLayout {
    pub fn new(scale: f32, w: f32, h: f32) -> Self {
        let s = scale;
        let input = Rect::new(2.0 * s, h - 14.0 * s, w - 4.0 * s, 12.0 * s);
        let log_w = (w - 4.0 * s).min(360.0 * s);
        let line_h = (GLYPH + 2.0) * s;
        let open_lines = (((h * 0.55) / line_h) as usize).clamp(5, 24);
        Self { s, input, log_w, open_lines }
    }

    fn suggestion_rect(&self, row: usize, x: f32, w: f32) -> Rect {
        let h = (GLYPH + 2.0) * self.s;
        Rect::new(x, self.input.y - (row + 1) as f32 * h - self.s, w, h)
    }

    /// Rows count up from the input line; the first shown item sits on the
    /// top row so the list reads top to bottom.
    fn item_row(j: usize, count: usize) -> usize {
        count - 1 - j
    }

    /// Suggestion index under the cursor (approximate horizontal extent:
    /// anywhere over the input's width), given the visible window.
    fn suggestion_at(&self, p: (f32, f32), (first, count): (usize, usize)) -> Option<usize> {
        (0..count)
            .find(|&j| self.suggestion_rect(Self::item_row(j, count), self.input.x, self.input.w).contains(p))
            .map(|j| first + j)
    }
}

/// Word-wraps `text` to `cols` columns.
fn wrap(text: &str, cols: usize) -> Vec<String> {
    let mut out = Vec::new();
    let mut line = String::new();
    for word in text.split(' ') {
        let mut word = word;
        while word.len() > cols {
            if !line.is_empty() {
                out.push(std::mem::take(&mut line));
            }
            out.push(word[..cols].to_string());
            word = &word[cols..];
        }
        if !line.is_empty() && line.len() + 1 + word.len() > cols {
            out.push(std::mem::take(&mut line));
        }
        if !line.is_empty() {
            line.push(' ');
        }
        line.push_str(word);
    }
    if !line.is_empty() || out.is_empty() {
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ctx() -> SuggestContext {
        SuggestContext { players: vec!["Player".into()], target: None, role: oc_protocol::Role::Owner }
    }

    fn type_text(c: &mut Console, t: &str) {
        let mut i = Input::default();
        i.typed(t);
        let layout = ConsoleLayout::new(2.0, 1600.0, 900.0);
        c.opened_at = Instant::now() - Duration::from_secs(1);
        c.update(&i, &mut Clipboard::default(), &ctx(), &layout);
    }

    fn press(c: &mut Console, k: KeyCode, shift: bool) -> Option<Submit> {
        let mut i = Input::default();
        i.key(k, true, false);
        i.modifiers.shift = shift;
        let layout = ConsoleLayout::new(2.0, 1600.0, 900.0);
        c.update(&i, &mut Clipboard::default(), &ctx(), &layout)
    }

    #[test]
    fn completes_and_cycles_with_tab() {
        let mut c = Console::default();
        c.open("/", &ctx());
        type_text(&mut c, "time set n");
        assert_eq!(c.suggestions.items.len(), 2);
        press(&mut c, KeyCode::Tab, false);
        assert_eq!(c.edit.text, "/time set noon");
        press(&mut c, KeyCode::Tab, false);
        assert_eq!(c.edit.text, "/time set night");
        press(&mut c, KeyCode::Tab, true);
        assert_eq!(c.edit.text, "/time set noon");
        match press(&mut c, KeyCode::Enter, false) {
            Some(Submit::Command(cmd)) => assert_eq!(cmd, "time set noon"),
            _ => panic!("expected a command"),
        }
        assert!(!c.open);
    }

    #[test]
    fn arrows_pick_suggestions_then_history() {
        let mut c = Console::default();
        c.open("/", &ctx());
        type_text(&mut c, "t");
        let first = c.suggestions.items[0].text.clone();
        press(&mut c, KeyCode::ArrowDown, false);
        assert_eq!(c.selected, 1);
        press(&mut c, KeyCode::ArrowUp, false);
        assert_eq!(c.selected, 0);
        // Up from the top wraps to the bottom; the list scrolls to follow.
        press(&mut c, KeyCode::ArrowUp, false);
        assert_eq!(c.selected, c.suggestions.items.len() - 1);
        assert_eq!(c.suggestion_window().0 + c.suggestion_window().1, c.suggestions.items.len());
        press(&mut c, KeyCode::ArrowDown, false);
        assert_eq!(c.selected, 0);
        press(&mut c, KeyCode::Tab, false);
        assert_eq!(c.edit.text, format!("/{first}"));

        // History: chat lines are recalled with Up when nothing is suggested.
        c.close();
        c.open("", &ctx());
        type_text(&mut c, "hello");
        assert!(matches!(press(&mut c, KeyCode::Enter, false), Some(Submit::Chat(t)) if t == "hello"));
        c.open("", &ctx());
        press(&mut c, KeyCode::ArrowUp, false);
        assert_eq!(c.edit.text, "hello");
    }

    #[test]
    fn suggestion_list_reads_top_down_and_clicks_follow_scroll() {
        let layout = ConsoleLayout::new(2.0, 1280.0, 720.0);
        // Top row is the first shown item; the next one is drawn below it.
        let top = layout.suggestion_rect(ConsoleLayout::item_row(0, 8), 0.0, 100.0);
        let next = layout.suggestion_rect(ConsoleLayout::item_row(1, 8), 0.0, 100.0);
        assert!(next.y > top.y, "item 1 must be below item 0");
        // Clicking a row maps through the scrolled window.
        let p = (layout.input.x + 4.0, next.y + next.h * 0.5);
        assert_eq!(layout.suggestion_at(p, (5, 8)), Some(6));
    }

    #[test]
    fn wraps_long_lines() {
        assert_eq!(wrap("aa bb cc", 5), ["aa bb", "cc"]);
        assert_eq!(wrap("abcdefghij", 4), ["abcd", "efgh", "ij"]);
        assert_eq!(wrap("", 4), [""]);
    }
}
