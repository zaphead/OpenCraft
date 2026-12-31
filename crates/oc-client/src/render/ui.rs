//! Immediate-mode 2D batching for the HUD and menus, and the game's own font.

use std::sync::OnceLock;

use bytemuck::{Pod, Zeroable};

/// How tall a letter is, tails and all. Each is as wide as it needs to be.
pub const GLYPH: f32 = 8.0;
/// How wide a space is.
const SPACE: f32 = 3.0;
pub const FONT_COLS: u32 = 16;
pub const FONT_ROWS: u32 = 12;
pub const FONT_W: u32 = FONT_COLS * 8;
pub const FONT_H: u32 = FONT_ROWS * 8;

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct UiVertex {
    /// Across and down, in pixels; and what it's drawn over. Only the parts
    /// of a solid icon differ in that, by less than 1.
    pub pos: [f32; 3],
    pub uv: [f32; 2],
    pub color: [u8; 4],
    pub mode: u32,
}

pub const MODE_SOLID: u32 = 0;
pub const MODE_FONT: u32 = 1;
pub const MODE_BLOCK: u32 = 2;
pub const MODE_CHART: u32 = u32::MAX;

#[derive(Default)]
pub struct UiBatch {
    pub verts: Vec<UiVertex>,
    pub indices: Vec<u32>,
    /// Goes up with each solid icon, so that what's drawn later is on top.
    over: f32,
}

/// The most there is room for between front and back (see `ui.wgsl`).
const MOST_OVER: f32 = 4090.0;

impl UiBatch {
    pub fn clear(&mut self) {
        self.verts.clear();
        self.indices.clear();
        self.over = 0.0;
    }

    /// Starts and ends a solid icon, whose quads sort themselves by depth.
    pub fn next_solid(&mut self) {
        self.over = (self.over + 1.0).min(MOST_OVER);
    }

    fn quad(&mut self, x: f32, y: f32, w: f32, h: f32, uv0: [f32; 2], uv1: [f32; 2], color: [u8; 4], mode: u32) {
        let (base, z) = (self.verts.len() as u32, self.over);
        self.verts.extend_from_slice(&[
            UiVertex { pos: [x, y, z], uv: uv0, color, mode },
            UiVertex { pos: [x + w, y, z], uv: [uv1[0], uv0[1]], color, mode },
            UiVertex { pos: [x + w, y + h, z], uv: uv1, color, mode },
            UiVertex { pos: [x, y + h, z], uv: [uv0[0], uv1[1]], color, mode },
        ]);
        self.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// A rectangle shaded from `top` to `bottom`.
    pub fn gradient(&mut self, x: f32, y: f32, w: f32, h: f32, top: [u8; 4], bottom: [u8; 4]) {
        let (base, z) = (self.verts.len() as u32, self.over);
        let v = |[x, y]: [f32; 2], color| UiVertex { pos: [x, y, z], uv: [0.0; 2], color, mode: MODE_SOLID };
        self.verts.extend_from_slice(&[
            v([x, y], top),
            v([x + w, y], top),
            v([x + w, y + h], bottom),
            v([x, y + h], bottom),
        ]);
        self.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    pub fn rect(&mut self, x: f32, y: f32, w: f32, h: f32, color: [u8; 4]) {
        self.quad(x, y, w, h, [0.0; 2], [0.0; 2], color, MODE_SOLID);
    }

    pub fn outline(&mut self, x: f32, y: f32, w: f32, h: f32, t: f32, color: [u8; 4]) {
        self.rect(x, y, w, t, color);
        self.rect(x, y + h - t, w, t, color);
        self.rect(x, y + t, t, h - 2.0 * t, color);
        self.rect(x + w - t, y + t, t, h - 2.0 * t, color);
    }

    /// A texture-array layer mapped onto any four corners (clockwise from
    /// the texture's top-left), each as near as its third number says, 0 to 1.
    pub fn textured_quad(&mut self, pts: [[f32; 3]; 4], uvs: [[f32; 2]; 4], color: [u8; 4], layer: u16) {
        let base = self.verts.len() as u32;
        let mode = MODE_BLOCK + layer as u32;
        for ([x, y, near], uv) in pts.into_iter().zip(uvs) {
            self.verts.push(UiVertex { pos: [x, y, self.over + near], uv, color, mode });
        }
        self.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// The part of a cannon's map from `uv0` to `uv1`.
    pub fn chart(&mut self, x: f32, y: f32, w: f32, h: f32, uv0: [f32; 2], uv1: [f32; 2]) {
        self.quad(x, y, w, h, uv0, uv1, [255; 4], MODE_CHART);
    }

    pub fn text_width(s: &str, scale: f32) -> f32 {
        // There's no gap after the last letter.
        (s.chars().map(advance).sum::<f32>() - 1.0).max(0.0) * scale
    }

    pub fn text(&mut self, x: f32, y: f32, scale: f32, color: [u8; 4], s: &str) -> f32 {
        let mut cx = x;
        for ch in s.chars() {
            if ch != ' ' {
                let c = cell(ch) as u32;
                let (col, row) = (c % FONT_COLS, c / FONT_COLS);
                let uv0 = [col as f32 * 8.0 / FONT_W as f32, row as f32 * 8.0 / FONT_H as f32];
                let uv1 = [uv0[0] + 8.0 / FONT_W as f32, uv0[1] + 8.0 / FONT_H as f32];
                self.quad(cx, y, GLYPH * scale, GLYPH * scale, uv0, uv1, color, MODE_FONT);
            }
            cx += advance(ch) * scale;
        }
        cx - x
    }

    /// Text with a drop shadow, readable over any background.
    pub fn label(&mut self, x: f32, y: f32, scale: f32, color: [u8; 4], s: &str) -> f32 {
        self.text(x + scale, y + scale, scale, [0, 0, 0, color[3] / 2 + color[3] / 4], s);
        self.text(x, y, scale, color, s)
    }

    /// Lines of text on a translucent panel.
    pub fn panel(&mut self, x: f32, y: f32, scale: f32, lines: &[String]) {
        let line_h = (GLYPH + 2.0) * scale;
        for (i, l) in lines.iter().enumerate() {
            let ly = y + i as f32 * line_h;
            if !l.is_empty() {
                self.rect(x - 2.0 * scale, ly - scale, Self::text_width(l, scale) + 4.0 * scale, line_h, [0, 0, 0, 110]);
                self.text(x, ly, scale, [235, 235, 235, 255], l);
            }
        }
    }
}

/// Little pictures that go in text like letters do, from `icons.txt`.
pub mod icon {
    const fn at(i: u32) -> char {
        match char::from_u32(FIRST + i) {
            Some(c) => c,
            None => '?',
        }
    }
    pub const FIRST: u32 = 0xE000;
    pub const BOLT: char = at(0);
    pub const WIND: char = at(2);
    pub const DROP: char = at(3);
    pub const FLAME: char = at(4);
    pub const CHUTE: char = at(5);
    pub const LOCK: char = at(6);
    pub const UNLOCK: char = at(7);
    pub const BEACON: char = at(8);
    pub const CLOCK: char = at(9);
    pub const UP: char = at(10);
    pub const DOWN: char = at(11);
    pub const LEFT: char = at(12);
    pub const RIGHT: char = at(13);
    pub const HEART: char = at(14);
    pub const APPLE: char = at(15);
    pub const BUBBLE: char = at(16);
    /// A mouse with its left, right or middle button marked, with none, and
    /// with its wheel turning.
    pub const CLICK: char = at(17);
    pub const USE: char = at(18);
    pub const PICK: char = at(19);
    pub const MOUSE: char = at(20);
    pub const WHEEL: char = at(21);
    pub const WARN: char = at(22);
    pub const CROSS: char = at(24);
    pub const UNPLUG: char = at(25);
    pub const ISLE: char = at(26);
    pub const STONY: char = at(27);
    pub const MISS: char = at(28);
    pub const BAG: char = at(30);
    pub const CARGO: char = at(31);
    pub const PERSON: char = at(32);
    pub const MOON: char = at(37);
    /// Of an angle.
    pub const DEG: char = at(40);
    pub const GUIDE: char = at(41);
    pub const SEARCH: char = at(42);
}

struct Font {
    /// Rows of bits, leftmost lowest, and how wide each letter is.
    cells: Vec<([u8; 8], u8)>,
}

/// The letters by their ASCII codes, and then the pictures.
fn font() -> &'static Font {
    static FONT: OnceLock<Font> = OnceLock::new();
    FONT.get_or_init(|| {
        let mut cells = vec![([0; 8], SPACE as u8); (FONT_COLS * FONT_ROWS) as usize];
        let mut next = 128;
        for (text, letters) in [(include_str!("font.txt"), true), (include_str!("icons.txt"), false)] {
            let lines: Vec<&str> = text.lines().filter(|l| !l.is_empty()).collect();
            for block in lines.chunks_exact(9) {
                for (k, name) in block[0].split_whitespace().skip(1).enumerate() {
                    let rows: Vec<&str> = block[1..].iter().map(|r| r.split_whitespace().nth(k).unwrap_or("")).collect();
                    let bits = std::array::from_fn(|y| rows[y].bytes().enumerate().fold(0, |b, (x, c)| b | ((c == b'#') as u8) << x));
                    let at = if letters { cell(name.chars().next().unwrap_or(' ')) } else { next };
                    next += !letters as usize;
                    cells[at] = (bits, rows[0].len() as u8);
                }
            }
        }
        Font { cells }
    })
}

fn cell(c: char) -> usize {
    match c as u32 {
        c @ 32..127 => c as usize,
        0xB0 => 127, // a degree sign
        c if (icon::FIRST..icon::FIRST + 64).contains(&c) => (c - icon::FIRST) as usize + 128,
        _ => '?' as usize,
    }
}

fn advance(c: char) -> f32 {
    font().cells[cell(c)].1 as f32 + 1.0
}

/// All of it in one R8 picture.
pub fn font_atlas() -> Vec<u8> {
    let mut px = vec![0u8; (FONT_W * FONT_H) as usize];
    for (c, (rows, _)) in font().cells.iter().enumerate() {
        let (col, row) = (c as u32 % FONT_COLS, c as u32 / FONT_COLS);
        for (y, bits) in rows.iter().enumerate() {
            for x in (0..8).filter(|x| bits >> x & 1 == 1) {
                px[((row * 8 + y as u32) * FONT_W + col * 8 + x) as usize] = 255;
            }
        }
    }
    px
}

/// Breaks text into lines no wider than `wide`, at scale 1.
pub fn wrap_text(text: &str, wide: f32) -> Vec<String> {
    let mut out = Vec::new();
    for para in text.lines() {
        let (mut line, mut long) = (String::new(), 0.0);
        for word in para.split_whitespace() {
            let len: f32 = word.chars().map(advance).sum();
            if long > 0.0 && long + SPACE + 1.0 + len - 1.0 > wide {
                out.push(std::mem::take(&mut line));
                long = 0.0;
            }
            if long > 0.0 {
                line.push(' ');
                long += SPACE + 1.0;
            }
            // A word too long for a line, such as a file's path, takes several.
            for c in word.chars() {
                if long > 0.0 && long + advance(c) - 1.0 > wide {
                    out.push(std::mem::take(&mut line));
                    long = 0.0;
                }
                line.push(c);
                long += advance(c);
            }
        }
        out.push(line);
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_letter_and_picture_is_drawn() {
        for c in '!'..='~' {
            assert!(font().cells[cell(c)].0 != [0; 8], "{c}");
        }
        let blank = |c: usize| font().cells[c].0 == [0; 8];
        assert!(!blank(cell(icon::SEARCH)) && blank(128 + 43), "as many as have names");
        assert_eq!(UiBatch::text_width("ill", 2.0), 14.0);
    }

    #[test]
    fn long_words_go_over_several_lines() {
        let wide = |t| UiBatch::text_width(t, 1.0);
        assert_eq!(wrap_text("one two three", wide("one two")), ["one two", "three"]);
        assert_eq!(wrap_text("one two three", wide("one two") - 1.0), ["one", "two", "three"]);
        let lines = wrap_text("at /a/long/path ok\n\nx", 24.0);
        assert!(lines.iter().all(|l| wide(l) <= 24.0), "{lines:?}");
        assert_eq!((lines.concat().replace(' ', "").as_str(), lines.last().unwrap().as_str()), ("at/a/long/pathokx", "x"));
    }
}
