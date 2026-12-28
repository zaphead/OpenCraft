//! Procedurally generated block textures (16×16, original art) packed into a
//! texture array with mipmaps. Every block face references a layer by name.

use rustc_hash::FxHashMap;

pub const TEX_SIZE: u32 = 16;
pub const MIP_LEVELS: u32 = 5;

pub struct TextureSet {
    pub names: Vec<&'static str>,
    /// One RGBA8 (sRGB) image per layer per mip level: `mips[level][layer]`.
    pub mips: Vec<Vec<Vec<u8>>>,
    index: FxHashMap<&'static str, u16>,
}

impl TextureSet {
    pub fn layer(&self, name: &str) -> u16 {
        *self.index.get(name).unwrap_or(&0)
    }
}

#[inline]
fn hash(x: u32, y: u32, salt: u32) -> u32 {
    let mut h = x.wrapping_mul(0x8DA6_B343) ^ y.wrapping_mul(0xD816_3841) ^ salt.wrapping_mul(0xCB1A_B31F);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5BD1_E995);
    h ^ (h >> 15)
}

#[inline]
fn rnd(x: u32, y: u32, salt: u32) -> f32 {
    (hash(x, y, salt) & 0xFFFF) as f32 / 65535.0
}

/// Tileable value noise at a given cell size (must divide 16).
fn value_noise(x: u32, y: u32, cell: u32, salt: u32) -> f32 {
    let cells = TEX_SIZE / cell;
    let (cx, cy) = (x / cell, y / cell);
    let (fx, fy) = ((x % cell) as f32 / cell as f32, (y % cell) as f32 / cell as f32);
    let s = |i: u32, j: u32| rnd(i % cells, j % cells, salt);
    let sx = fx * fx * (3.0 - 2.0 * fx);
    let sy = fy * fy * (3.0 - 2.0 * fy);
    let a = s(cx, cy) + (s(cx + 1, cy) - s(cx, cy)) * sx;
    let b = s(cx, cy + 1) + (s(cx + 1, cy + 1) - s(cx, cy + 1)) * sx;
    a + (b - a) * sy
}

type Rgba = [f32; 4];

fn shade(c: [f32; 3], k: f32) -> Rgba {
    [(c[0] * k).clamp(0.0, 1.0), (c[1] * k).clamp(0.0, 1.0), (c[2] * k).clamp(0.0, 1.0), 1.0]
}

fn speckled(x: u32, y: u32, base: [f32; 3], salt: u32, amount: f32) -> Rgba {
    let n = value_noise(x, y, 4, salt) * 0.5 + value_noise(x, y, 2, salt + 1) * 0.3 + rnd(x, y, salt + 2) * 0.2;
    shade(base, 1.0 - amount + n * amount * 2.0)
}

fn stone(x: u32, y: u32) -> Rgba {
    let mut c = speckled(x, y, [0.50, 0.50, 0.51], 11, 0.16);
    if rnd(x, y, 12) > 0.93 {
        c = shade([0.38, 0.38, 0.40], 1.0);
    }
    c
}

fn deepstone(x: u32, y: u32) -> Rgba {
    let streak = ((y as f32 + value_noise(x, 0, 4, 81) * 3.0) as u32).is_multiple_of(5) as u32 as f32;
    let c = speckled(x, y, [0.27, 0.28, 0.31], 80, 0.14);
    [c[0] * (1.0 - streak * 0.18), c[1] * (1.0 - streak * 0.18), c[2] * (1.0 - streak * 0.12), 1.0]
}

fn dirt(x: u32, y: u32) -> Rgba {
    let mut c = speckled(x, y, [0.47, 0.33, 0.22], 21, 0.18);
    if rnd(x, y, 22) > 0.9 {
        c = shade([0.36, 0.25, 0.17], 1.0);
    }
    c
}

fn grass_top(x: u32, y: u32) -> Rgba {
    let n = value_noise(x, y, 4, 31) * 0.5 + rnd(x, y, 32) * 0.5;
    shade([0.36, 0.62, 0.26], 0.82 + n * 0.32)
}

fn grass_side(x: u32, y: u32) -> Rgba {
    let edge = 3 + (hash(x, 0, 33) % 3);
    if y < edge { grass_top(x, y) } else { dirt(x, y) }
}

fn sand(x: u32, y: u32) -> Rgba {
    speckled(x, y, [0.86, 0.80, 0.58], 41, 0.08)
}

fn gravel(x: u32, y: u32) -> Rgba {
    let blob = value_noise(x, y, 4, 51);
    let tone = if blob > 0.6 { [0.55, 0.52, 0.50] } else if blob < 0.3 { [0.38, 0.36, 0.35] } else { [0.47, 0.45, 0.44] };
    speckled(x, y, tone, 52, 0.1)
}

fn water(x: u32, y: u32) -> Rgba {
    let w = value_noise(x, y, 8, 61) * 0.6 + value_noise(x, y, 4, 62) * 0.4;
    let c = shade([0.22, 0.43, 0.86], 0.85 + w * 0.3);
    [c[0], c[1], c[2], 0.72]
}

fn log_side(x: u32, y: u32) -> Rgba {
    let stripe = value_noise(x, y / 4, 2, 71);
    let base = [0.42, 0.30, 0.18];
    let mut c = shade(base, 0.75 + stripe * 0.4);
    if hash(x, y, 72).is_multiple_of(11) {
        c = shade(base, 0.6);
    }
    c
}

fn log_top(x: u32, y: u32) -> Rgba {
    let (dx, dy) = (x as f32 - 7.5, y as f32 - 7.5);
    let r = (dx * dx + dy * dy).sqrt();
    if r > 7.0 {
        return log_side(x, y);
    }
    let ring = ((r + rnd(x, y, 73) * 0.8) as u32).is_multiple_of(3) as u32 as f32;
    shade([0.70, 0.55, 0.34], 1.0 - ring * 0.18)
}

fn leaves(x: u32, y: u32) -> Rgba {
    let n = rnd(x, y, 91);
    if n < 0.22 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    let c = shade([0.24, 0.50, 0.18], 0.7 + value_noise(x, y, 4, 92) * 0.45 + n * 0.1);
    [c[0], c[1], c[2], 1.0]
}

fn planks(x: u32, y: u32) -> Rgba {
    let board = y / 4;
    let seam = y % 4 == 3;
    let offset = (hash(board, 0, 101) % 16) as i32;
    let joint = ((x as i32 + offset) % 16) == 0;
    let grain = value_noise(x, y, 2, 102 + board);
    let base = [0.68, 0.52, 0.31];
    if seam || joint { shade(base, 0.62) } else { shade(base, 0.86 + grain * 0.22) }
}

fn glass(x: u32, y: u32) -> Rgba {
    let border = x == 0 || y == 0 || x == 15 || y == 15;
    let streak = (x + y == 11 || x + y == 12) && (3..10).contains(&x);
    if border {
        [0.82, 0.90, 0.94, 1.0]
    } else if streak {
        [0.95, 0.98, 1.0, 1.0]
    } else {
        [0.0, 0.0, 0.0, 0.0]
    }
}

fn cobblestone(x: u32, y: u32) -> Rgba {
    // Tileable Worley cells -> rounded stones with dark mortar.
    let mut d1 = f32::MAX;
    let mut d2 = f32::MAX;
    let mut id = 0;
    for cy in 0..4u32 {
        for cx in 0..4u32 {
            let px = cx as f32 * 4.0 + 1.0 + rnd(cx, cy, 111) * 2.0;
            let py = cy as f32 * 4.0 + 1.0 + rnd(cx, cy, 112) * 2.0;
            for (ox, oy) in [(0.0, 0.0), (16.0, 0.0), (-16.0, 0.0), (0.0, 16.0), (0.0, -16.0)] {
                let dx = x as f32 + 0.5 - (px + ox);
                let dy = y as f32 + 0.5 - (py + oy);
                let d = (dx * dx + dy * dy).sqrt();
                if d < d1 {
                    d2 = d1;
                    d1 = d;
                    id = cx + cy * 4;
                } else if d < d2 {
                    d2 = d;
                }
            }
        }
    }
    if d2 - d1 < 0.8 {
        return shade([0.30, 0.30, 0.31], 1.0);
    }
    let tone = 0.75 + rnd(id, 0, 113) * 0.3;
    speckled(x, y, [0.52 * tone, 0.52 * tone, 0.53 * tone], 114, 0.08)
}

fn snow(x: u32, y: u32) -> Rgba {
    speckled(x, y, [0.95, 0.97, 1.0], 121, 0.03)
}

fn snow_side(x: u32, y: u32) -> Rgba {
    let edge = 3 + (hash(x, 0, 122) % 2);
    if y < edge { snow(x, y) } else { dirt(x, y) }
}

fn lamp(x: u32, y: u32) -> Rgba {
    let frame = x == 0 || y == 0 || x == 15 || y == 15 || x == 8 || y == 8;
    if frame {
        shade([0.45, 0.35, 0.22], 1.0)
    } else {
        let n = value_noise(x, y, 4, 131);
        shade([1.0, 0.86, 0.52], 0.9 + n * 0.12)
    }
}

fn bricks(x: u32, y: u32) -> Rgba {
    let row = y / 4;
    let offset = if row.is_multiple_of(2) { 0 } else { 4 };
    let mortar = y % 4 == 3 || (x + offset) % 8 == 7;
    if mortar {
        speckled(x, y, [0.66, 0.64, 0.60], 141, 0.05)
    } else {
        let brick = (x + offset) / 8 + row * 3;
        let tone = 0.85 + rnd(brick, row, 142) * 0.2;
        speckled(x, y, [0.62 * tone, 0.28 * tone, 0.22 * tone], 143, 0.07)
    }
}

fn missing(x: u32, y: u32) -> Rgba {
    if (x / 8 + y / 8).is_multiple_of(2) { [1.0, 0.0, 1.0, 1.0] } else { [0.0, 0.0, 0.0, 1.0] }
}

/// Textures whose alpha is a hard mask (rendered with alpha test).
fn is_cutout(name: &str) -> bool {
    matches!(name, "leaves" | "glass")
}

pub fn generate() -> TextureSet {
    let generators: &[(&'static str, fn(u32, u32) -> Rgba)] = &[
        ("missing", missing),
        ("stone", stone),
        ("deepstone", deepstone),
        ("dirt", dirt),
        ("grass_top", grass_top),
        ("grass_side", grass_side),
        ("sand", sand),
        ("gravel", gravel),
        ("water", water),
        ("log_side", log_side),
        ("log_top", log_top),
        ("leaves", leaves),
        ("planks", planks),
        ("glass", glass),
        ("cobblestone", cobblestone),
        ("snow", snow),
        ("snow_side", snow_side),
        ("lamp", lamp),
        ("bricks", bricks),
    ];
    let mut names = Vec::new();
    let mut index = FxHashMap::default();
    let mut base_levels: Vec<Vec<[f32; 4]>> = Vec::new();
    for (i, (name, f)) in generators.iter().enumerate() {
        names.push(*name);
        index.insert(*name, i as u16);
        let mut img = Vec::with_capacity((TEX_SIZE * TEX_SIZE) as usize);
        for y in 0..TEX_SIZE {
            for x in 0..TEX_SIZE {
                img.push(f(x, y));
            }
        }
        base_levels.push(img);
    }
    // Every texture referenced by a block must exist.
    for id in oc_core::BlockId::all() {
        for face in 0..6 {
            let n = id.def().textures.for_face(face);
            debug_assert!(index.contains_key(n), "missing texture {n}");
        }
    }

    let mut mips: Vec<Vec<Vec<u8>>> = Vec::new();
    let mut current = base_levels;
    for level in 0..MIP_LEVELS {
        let size = TEX_SIZE >> level;
        mips.push(current.iter().map(|img| to_srgb8(img)).collect());
        if level + 1 == MIP_LEVELS {
            break;
        }
        current = current
            .iter()
            .zip(names.iter())
            .map(|(img, name)| downsample(img, size, is_cutout(name)))
            .collect();
    }
    TextureSet { names, mips, index }
}

fn srgb_to_linear(c: f32) -> f32 {
    if c <= 0.04045 { c / 12.92 } else { ((c + 0.055) / 1.055).powf(2.4) }
}

fn linear_to_srgb(c: f32) -> f32 {
    if c <= 0.0031308 { c * 12.92 } else { 1.055 * c.powf(1.0 / 2.4) - 0.055 }
}

fn to_srgb8(img: &[[f32; 4]]) -> Vec<u8> {
    img.iter().flat_map(|p| p.map(|v| (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u8)).collect()
}

/// Box filter in linear space; alpha-weighted so transparent texels don't
/// bleed black. Cutout textures keep a hard alpha edge.
fn downsample(img: &[[f32; 4]], size: u32, cutout: bool) -> Vec<[f32; 4]> {
    let half = size / 2;
    let mut out = Vec::with_capacity((half * half) as usize);
    for y in 0..half {
        for x in 0..half {
            let mut rgb = [0.0f32; 3];
            let mut alpha = 0.0;
            let mut weight = 0.0;
            for (dx, dy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                let p = img[((y * 2 + dy) * size + x * 2 + dx) as usize];
                let w = p[3].max(1e-4);
                for c in 0..3 {
                    rgb[c] += srgb_to_linear(p[c]) * w;
                }
                alpha += p[3];
                weight += w;
            }
            let a = alpha / 4.0;
            let a = if cutout { if a >= 0.4 { 1.0 } else { 0.0 } } else { a };
            out.push([
                linear_to_srgb(rgb[0] / weight),
                linear_to_srgb(rgb[1] / weight),
                linear_to_srgb(rgb[2] / weight),
                a,
            ]);
        }
    }
    out
}
