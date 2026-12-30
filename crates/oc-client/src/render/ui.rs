//! Immediate-mode 2D batching for HUD and debug text.

use bytemuck::{Pod, Zeroable};

pub const GLYPH: f32 = 8.0;
pub const FONT_COLS: u32 = 16;
pub const FONT_ROWS: u32 = 8;
pub const FONT_W: u32 = FONT_COLS * 8;
pub const FONT_H: u32 = FONT_ROWS * 8;

#[repr(C)]
#[derive(Copy, Clone, Debug, Pod, Zeroable)]
pub struct UiVertex {
    pub pos: [f32; 2],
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
}

impl UiBatch {
    pub fn clear(&mut self) {
        self.verts.clear();
        self.indices.clear();
    }

    fn quad(&mut self, x: f32, y: f32, w: f32, h: f32, uv0: [f32; 2], uv1: [f32; 2], color: [u8; 4], mode: u32) {
        let base = self.verts.len() as u32;
        self.verts.extend_from_slice(&[
            UiVertex { pos: [x, y], uv: uv0, color, mode },
            UiVertex { pos: [x + w, y], uv: [uv1[0], uv0[1]], color, mode },
            UiVertex { pos: [x + w, y + h], uv: uv1, color, mode },
            UiVertex { pos: [x, y + h], uv: [uv0[0], uv1[1]], color, mode },
        ]);
        self.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    /// A rectangle shaded from `top` to `bottom`.
    pub fn gradient(&mut self, x: f32, y: f32, w: f32, h: f32, top: [u8; 4], bottom: [u8; 4]) {
        let base = self.verts.len() as u32;
        let v = |pos: [f32; 2], color| UiVertex { pos, uv: [0.0; 2], color, mode: MODE_SOLID };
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
    /// the texture's top-left).
    pub fn textured_quad(&mut self, pts: [[f32; 2]; 4], uvs: [[f32; 2]; 4], color: [u8; 4], layer: u16) {
        let base = self.verts.len() as u32;
        let mode = MODE_BLOCK + layer as u32;
        for (pos, uv) in pts.into_iter().zip(uvs) {
            self.verts.push(UiVertex { pos, uv, color, mode });
        }
        self.indices.extend_from_slice(&[base, base + 1, base + 2, base, base + 2, base + 3]);
    }

    pub fn icon(&mut self, x: f32, y: f32, size: f32, layer: u16, tint: [u8; 4]) {
        self.quad(x, y, size, size, [0.0, 0.0], [1.0, 1.0], tint, MODE_BLOCK + layer as u32);
    }

    /// The part of a cannon's map from `uv0` to `uv1`.
    pub fn chart(&mut self, x: f32, y: f32, w: f32, h: f32, uv0: [f32; 2], uv1: [f32; 2]) {
        self.quad(x, y, w, h, uv0, uv1, [255; 4], MODE_CHART);
    }

    pub fn text_width(s: &str, scale: f32) -> f32 {
        s.chars().count() as f32 * GLYPH * scale
    }

    pub fn text(&mut self, x: f32, y: f32, scale: f32, color: [u8; 4], s: &str) -> f32 {
        let mut cx = x;
        for ch in s.chars() {
            let c = if (ch as u32) < 128 { ch as u32 } else { '?' as u32 };
            if c != ' ' as u32 {
                let (col, row) = (c % FONT_COLS, c / FONT_COLS);
                let uv0 = [col as f32 * 8.0 / FONT_W as f32, row as f32 * 8.0 / FONT_H as f32];
                let uv1 = [uv0[0] + 8.0 / FONT_W as f32, uv0[1] + 8.0 / FONT_H as f32];
                self.quad(cx, y, GLYPH * scale, GLYPH * scale, uv0, uv1, color, MODE_FONT);
            }
            cx += GLYPH * scale;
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

/// Rasterises the 128 ASCII glyphs of `font8x8` into an R8 atlas.
pub fn font_atlas() -> Vec<u8> {
    let mut px = vec![0u8; (FONT_W * FONT_H) as usize];
    for (c, glyph) in font8x8::legacy::BASIC_LEGACY.iter().enumerate() {
        let (col, row) = (c as u32 % FONT_COLS, c as u32 / FONT_COLS);
        for (y, bits) in glyph.iter().enumerate() {
            for x in 0..8 {
                if bits & (1 << x) != 0 {
                    let px_x = col * 8 + x;
                    let px_y = row * 8 + y as u32;
                    px[(px_y * FONT_W + px_x) as usize] = 255;
                }
            }
        }
    }
    px
}
