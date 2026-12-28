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

/// A stick standing in columns 7..9, rows 6..16, with a flame in rows 6..9.
/// Torch geometry maps its faces onto exactly this region.
fn torch(x: u32, y: u32) -> Rgba {
    if !(7..9).contains(&x) || y < 6 {
        return [0.0, 0.0, 0.0, 0.0];
    }
    match y {
        6 => [1.0, 0.97, 0.78, 1.0],
        7 => if x == 7 { [1.0, 0.86, 0.38, 1.0] } else { [1.0, 0.93, 0.6, 1.0] },
        8 => [0.98, 0.62, 0.18, 1.0],
        _ => shade([0.42, 0.29, 0.16], if x == 7 { 0.85 } else { 1.0 } * (0.9 + rnd(x, y, 141) * 0.15)),
    }
}

fn coal_ore(x: u32, y: u32) -> Rgba {
    // Dark lumps scattered over stone.
    let lump = value_noise(x, y, 4, 151) * 0.7 + rnd(x, y, 152) * 0.3;
    if lump > 0.62 {
        let k = 0.8 + rnd(x, y, 153) * 0.35;
        shade([0.13, 0.12, 0.12], k)
    } else {
        stone(x, y)
    }
}

/// Crystal: large slanted facets of slightly different brightness, split by
/// darker seams. The bright facets glow; the seams don't.
fn crystal(x: u32, y: u32, tint: [f32; 3], salt: u32) -> Rgba {
    let u = x as f32 + y as f32 * 0.5;
    let facet = (u / 5.0).floor() as u32;
    let seam = u.rem_euclid(5.0) < 1.0;
    if seam {
        return shade(tint, 0.45 + value_noise(x, y, 4, salt) * 0.1);
    }
    let core = [tint[0] * 0.6 + 0.4, tint[1] * 0.6 + 0.4, tint[2] * 0.6 + 0.4];
    let k = 0.78 + rnd(facet, 0, salt) * 0.22 + value_noise(x, y, 8, salt + 1) * 0.08;
    shade(core, k)
}

fn azure_crystal(x: u32, y: u32) -> Rgba {
    crystal(x, y, [0.25, 0.62, 1.0], 161)
}

fn rose_crystal(x: u32, y: u32) -> Rgba {
    crystal(x, y, [1.0, 0.32, 0.72], 163)
}

fn verdant_crystal(x: u32, y: u32) -> Rgba {
    crystal(x, y, [0.35, 1.0, 0.45], 165)
}

fn coal(x: u32, y: u32) -> Rgba {
    // A rounded lump with an outline.
    let inside = |x: i32, y: i32| {
        let (dx, dy) = (x as f32 - 7.5, (y as f32 - 8.0) * 1.15);
        let r = 5.2 + (rnd((x & 15) as u32, (y & 15) as u32, 171) - 0.5) * 1.2;
        dx * dx + dy * dy < r * r
    };
    let (xi, yi) = (x as i32, y as i32);
    if inside(xi, yi) {
        let hi = if x + y < 13 { 1.35 } else { 1.0 };
        shade([0.16, 0.15, 0.15], hi * (0.8 + rnd(x, y, 172) * 0.4))
    } else if [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(dx, dy)| inside(xi + dx, yi + dy)) {
        [0.05, 0.05, 0.05, 1.0]
    } else {
        [0.0, 0.0, 0.0, 0.0]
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

fn table_top(x: u32, y: u32) -> Rgba {
    // A work surface: planks framed by a darker rim, with a scored grid.
    let rim = x == 0 || y == 0 || x == 15 || y == 15;
    let score = (x == 5 || x == 10 || y == 5 || y == 10) && !rim && (1..15).contains(&x) && (1..15).contains(&y);
    let base = [0.74, 0.57, 0.35];
    let grain = value_noise(x, y, 2, 151);
    if rim {
        shade([0.42, 0.30, 0.17], 0.9 + grain * 0.2)
    } else if score {
        shade(base, 0.66)
    } else {
        shade(base, 0.88 + grain * 0.2)
    }
}

fn table_side(x: u32, y: u32) -> Rgba {
    // An overhanging top band, legs at the corners, and a tool rack between.
    let grain = value_noise(x, y, 2, 161);
    if y < 3 {
        return shade([0.42, 0.30, 0.17], if y == 2 { 0.7 } else { 0.95 + grain * 0.15 });
    }
    if !(2..=13).contains(&x) {
        return shade([0.48, 0.34, 0.20], 0.85 + grain * 0.2);
    }
    // Rack: a rail with two hanging tools.
    if y == 5 && (3..13).contains(&x) {
        return shade([0.35, 0.25, 0.14], 1.0);
    }
    let hammer = (x == 5 && (6..13).contains(&y)) || ((4..8).contains(&x) && (6..8).contains(&y));
    let saw = ((9..12).contains(&x) && (6..12).contains(&y)) || (x == 10 && y == 12);
    if hammer {
        return if y < 8 && x != 5 { shade([0.56, 0.57, 0.60], 1.0) } else { shade([0.40, 0.28, 0.16], 1.0) };
    }
    if saw {
        let tooth = x == 11 && y.is_multiple_of(2);
        return shade([0.70, 0.72, 0.75], if tooth { 0.75 } else { 1.0 });
    }
    planks(x, y)
}

/// Kinds of pixel in an item sprite.
#[derive(Clone, Copy, PartialEq)]
enum Px {
    Empty,
    Handle,
    Head,
}

/// Rasterises an item sprite along the diagonal from the bottom-left
/// (handle end) to the top-right, then outlines it.
fn item_sprite(x: u32, y: u32, shape: fn(f32, f32) -> Px, head: [f32; 3], salt: u32) -> Rgba {
    let classify = |x: i32, y: i32| -> Px {
        if !(0..16).contains(&x) || !(0..16).contains(&y) {
            return Px::Empty;
        }
        // Coordinates along the handle (from its end) and across it.
        let (px, py) = (x as f32 + 0.5 - 1.5, 14.5 - (y as f32 + 0.5));
        let along = (px + py) * std::f32::consts::FRAC_1_SQRT_2;
        let across = (px - py) * std::f32::consts::FRAC_1_SQRT_2;
        shape(along, across)
    };
    let (xi, yi) = (x as i32, y as i32);
    match classify(xi, yi) {
        Px::Handle => {
            let k = if (xi + yi) % 3 == 0 { 0.82 } else { 1.0 };
            shade([0.52, 0.37, 0.21], k * (0.9 + rnd(x, y, salt) * 0.15))
        }
        Px::Head => speckled(x, y, head, salt + 1, 0.1),
        Px::Empty => {
            let near = [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(dx, dy)| classify(xi + dx, yi + dy) != Px::Empty);
            if near { [0.13, 0.10, 0.08, 1.0] } else { [0.0, 0.0, 0.0, 0.0] }
        }
    }
}

fn handle(along: f32, across: f32, len: f32) -> bool {
    across.abs() < 0.75 && (0.0..len).contains(&along)
}

fn stick_shape(along: f32, across: f32) -> Px {
    if handle(along, across, 15.5) { Px::Handle } else { Px::Empty }
}

fn pickaxe_shape(along: f32, across: f32) -> Px {
    // A crescent across the end of the handle.
    let arc = along - 12.0 + 0.09 * across * across;
    if arc.abs() < 1.1 && across.abs() < 6.8 {
        Px::Head
    } else if handle(along, across, 12.5) {
        Px::Handle
    } else {
        Px::Empty
    }
}

fn axe_shape(along: f32, across: f32) -> Px {
    // A blade on one side, flaring towards its edge.
    let width = 2.0 + (across - 0.5) * 0.35;
    if (0.5..4.8).contains(&across) && (along - 11.5).abs() < width {
        Px::Head
    } else if handle(along, across, 14.0) {
        Px::Handle
    } else {
        Px::Empty
    }
}

fn shovel_shape(along: f32, across: f32) -> Px {
    // A rounded spade at the end.
    let d = ((along - 12.3) / 2.9).powi(2) + (across / 2.2).powi(2);
    if d < 1.0 {
        Px::Head
    } else if handle(along, across, 11.0) {
        Px::Handle
    } else {
        Px::Empty
    }
}

const WOOD_HEAD: [f32; 3] = [0.70, 0.54, 0.32];
const STONE_HEAD: [f32; 3] = [0.56, 0.56, 0.58];

fn stick(x: u32, y: u32) -> Rgba {
    item_sprite(x, y, stick_shape, WOOD_HEAD, 170)
}
fn wooden_pickaxe(x: u32, y: u32) -> Rgba {
    item_sprite(x, y, pickaxe_shape, WOOD_HEAD, 171)
}
fn wooden_axe(x: u32, y: u32) -> Rgba {
    item_sprite(x, y, axe_shape, WOOD_HEAD, 172)
}
fn wooden_shovel(x: u32, y: u32) -> Rgba {
    item_sprite(x, y, shovel_shape, WOOD_HEAD, 173)
}
fn stone_pickaxe(x: u32, y: u32) -> Rgba {
    item_sprite(x, y, pickaxe_shape, STONE_HEAD, 174)
}
fn stone_axe(x: u32, y: u32) -> Rgba {
    item_sprite(x, y, axe_shape, STONE_HEAD, 175)
}
fn stone_shovel(x: u32, y: u32) -> Rgba {
    item_sprite(x, y, shovel_shape, STONE_HEAD, 176)
}

pub const CRACK_STAGES: usize = 10;

/// When each texel cracks, as a fraction of the mining time (> 1: never).
/// Fissures grow outwards from a few seeds by random walks.
fn crack_times() -> [f32; 256] {
    let mut t = [2.0f32; 256];
    let seeds = [(7i32, 8i32), (4, 4), (11, 11), (12, 4), (3, 12)];
    for (si, &(sx, sy)) in seeds.iter().enumerate() {
        let start = si as f32 * 0.12;
        for branch in 0..3u32 {
            let (mut x, mut y) = (sx, sy);
            let mut angle = rnd(si as u32, branch, 180) * std::f32::consts::TAU;
            for step in 0..9u32 {
                let when = start + step as f32 * 0.07;
                let (wx, wy) = (x.rem_euclid(16) as usize, y.rem_euclid(16) as usize);
                let i = wy * 16 + wx;
                t[i] = t[i].min(when);
                angle += (rnd(step, branch + si as u32 * 7, 181) - 0.5) * 1.6;
                x += angle.cos().round() as i32;
                y += angle.sin().round() as i32;
            }
        }
    }
    t
}

fn crack(stage: usize, x: u32, y: u32) -> Rgba {
    static TIMES: std::sync::OnceLock<[f32; 256]> = std::sync::OnceLock::new();
    let t = TIMES.get_or_init(crack_times)[(y * 16 + x) as usize];
    let reveal = (stage + 1) as f32 / CRACK_STAGES as f32;
    if t <= reveal {
        let k = 0.35 + rnd(x, y, 182) * 0.15;
        [k, k, k, 1.0]
    } else {
        [1.0, 1.0, 1.0, 1.0]
    }
}

macro_rules! crack_fns {
    ($($name:ident = $stage:expr),*) => {
        $(fn $name(x: u32, y: u32) -> Rgba { crack($stage, x, y) })*
    };
}
crack_fns!(crack_0 = 0, crack_1 = 1, crack_2 = 2, crack_3 = 3, crack_4 = 4, crack_5 = 5, crack_6 = 6, crack_7 = 7, crack_8 = 8, crack_9 = 9);

pub const CRACK_NAMES: [&str; CRACK_STAGES] =
    ["crack_0", "crack_1", "crack_2", "crack_3", "crack_4", "crack_5", "crack_6", "crack_7", "crack_8", "crack_9"];

fn missing(x: u32, y: u32) -> Rgba {
    if (x / 8 + y / 8).is_multiple_of(2) { [1.0, 0.0, 1.0, 1.0] } else { [0.0, 0.0, 0.0, 1.0] }
}

/// Textures whose alpha is a hard mask (rendered with alpha test).
fn is_cutout(name: &str) -> bool {
    matches!(name, "leaves" | "glass" | "torch")
        || oc_core::ItemId::all().any(|i| i.def().kind != oc_core::item::ItemKind::Block && i.def().texture == name)
}

const SKIN_TILE_NAMES: [&str; 16] = [
    "skin_0", "skin_1", "skin_2", "skin_3", "skin_4", "skin_5", "skin_6", "skin_7", "skin_8", "skin_9", "skin_10", "skin_11",
    "skin_12", "skin_13", "skin_14", "skin_15",
];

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
        ("table_top", table_top),
        ("table_side", table_side),
        ("torch", torch),
        ("coal_ore", coal_ore),
        ("azure_crystal", azure_crystal),
        ("rose_crystal", rose_crystal),
        ("verdant_crystal", verdant_crystal),
        ("coal", coal),
        ("stick", stick),
        ("wooden_pickaxe", wooden_pickaxe),
        ("wooden_axe", wooden_axe),
        ("wooden_shovel", wooden_shovel),
        ("stone_pickaxe", stone_pickaxe),
        ("stone_axe", stone_axe),
        ("stone_shovel", stone_shovel),
        ("crack_0", crack_0),
        ("crack_1", crack_1),
        ("crack_2", crack_2),
        ("crack_3", crack_3),
        ("crack_4", crack_4),
        ("crack_5", crack_5),
        ("crack_6", crack_6),
        ("crack_7", crack_7),
        ("crack_8", crack_8),
        ("crack_9", crack_9),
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
    // The player skin, as 4×4 tiles of 16×16 in row order: "skin_0" is the
    // first (see `fs_box` in model.wgsl).
    let skin = crate::body::skin::paint();
    let tiles = crate::body::skin::SKIN_SIZE / TEX_SIZE;
    for i in 0..tiles * tiles {
        let (tx, ty) = (i % tiles * TEX_SIZE, i / tiles * TEX_SIZE);
        let name: &'static str = SKIN_TILE_NAMES[i as usize];
        index.insert(name, names.len() as u16);
        names.push(name);
        let mut img = Vec::with_capacity((TEX_SIZE * TEX_SIZE) as usize);
        for y in 0..TEX_SIZE {
            for x in 0..TEX_SIZE {
                img.push(skin[((ty + y) * crate::body::skin::SKIN_SIZE + tx + x) as usize]);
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
    for id in oc_core::ItemId::all() {
        let d = id.def();
        debug_assert!(d.kind == oc_core::item::ItemKind::Block || index.contains_key(d.texture), "missing {}", d.texture);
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
