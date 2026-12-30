//! Procedurally generated block textures (16×16, original art) packed into a
//! texture array with mipmaps. Every block face references a layer by name.

use rustc_hash::FxHashMap;

pub const TEX_SIZE: u32 = 16;
pub const MIP_LEVELS: u32 = 5;
/// The most textures there can be: models keep a layer in 10 bits. Asked of
/// the GPU, as it needn't offer more than 256 otherwise.
pub const MAX_LAYERS: u32 = 1024;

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
pub(super) fn hash(x: u32, y: u32, salt: u32) -> u32 {
    let mut h = x.wrapping_mul(0x8DA6_B343) ^ y.wrapping_mul(0xD816_3841) ^ salt.wrapping_mul(0xCB1A_B31F);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5BD1_E995);
    h ^ (h >> 15)
}

#[inline]
pub(super) fn rnd(x: u32, y: u32, salt: u32) -> f32 {
    (hash(x, y, salt) & 0xFFFF) as f32 / 65535.0
}

/// Tileable value noise at a given cell size (must divide 16).
pub(super) fn value_noise(x: u32, y: u32, cell: u32, salt: u32) -> f32 {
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

pub(super) type Rgba = [f32; 4];

use super::biome_art;
use super::nature_art::{self, cobblestone, deepstone, dirt, grass_side, grass_top, gravel, hex, pal, planks, sand, snow, stone};
use super::made_art;
use super::tool_art::ToolTexture;

pub(super) fn shade(c: [f32; 3], k: f32) -> Rgba {
    [(c[0] * k).clamp(0.0, 1.0), (c[1] * k).clamp(0.0, 1.0), (c[2] * k).clamp(0.0, 1.0), 1.0]
}

fn water(x: u32, y: u32) -> Rgba {
    let w = value_noise(x, y, 8, 61) * 0.6 + value_noise(x, y, 4, 62) * 0.4;
    let c = shade([0.22, 0.43, 0.86], 0.85 + w * 0.3);
    [c[0], c[1], c[2], 0.72]
}

fn glass(x: u32, y: u32) -> Rgba {
    let border = x == 0 || y == 0 || x == 15 || y == 15;
    let streak = (x + y == 10 || x + y == 13) && (3..9).contains(&x);
    if border {
        if x == 0 || y == 0 { hex(0xDCE8EA) } else { hex(0xA9BFC4) }
    } else if streak {
        hex(0xE9F4F5)
    } else {
        [0.0, 0.0, 0.0, 0.0]
    }
}


fn coal_ore(x: u32, y: u32) -> Rgba {
    super::made_art::ore(x, y, stone(x, y), 151, &[0x1F1E20, 0x2C2B2D, 0x3E3D40])
}

fn bricks(x: u32, y: u32) -> Rgba {
    let row = y / 4;
    let off = (x + if row.is_multiple_of(2) { 0 } else { 4 }) % 16;
    if y % 4 == 3 || off % 8 == 7 {
        return hex(if (x + y).is_multiple_of(3) { 0xA2998B } else { 0xAFA697 });
    }
    let lift = if y.is_multiple_of(4) || off.is_multiple_of(8) { 0.22 } else if y % 4 == 2 { -0.18 } else { 0.0 };
    pal(&[0x7A3E32, 0x8B4A3C, 0x9B5747, 0xAA6554, 0xB87563], 0.25 + rnd(off / 8, row, 142) * 0.45 + lift)
}

/// A flame's four drawings, from dark orange edges to a pale heart.
const FLAMES: [[&[u8; 8]; 8]; 4] = [
    [b"...r....", b"...rr...", b"..rro...", b"..royr..", b".roywor.", b".roywwr.", b"..oywo..", b"...oo..."],
    [b"....r...", b"...r....", b"...orr..", b"..roor..", b"..oywor.", b".roywwo.", b".roywor.", b"..ooo..."],
    [b".....r..", b"..r.....", b"..rrr...", b".rroor..", b".royyor.", b".rowwyo.", b"..owwo..", b"...oo..."],
    [b"...r....", b"....r...", b"..r.rr..", b"..rror..", b".rowyor.", b".rowwyr.", b"..oywo..", b"...oo..."],
];

/// The same when there's hardly anything left to burn.
const LOW_FLAMES: [[&[u8; 8]; 8]; 4] = [
    [b"........", b"........", b"........", b"........", b"........", b"...r....", b"...or...", b"...oo..."],
    [b"........", b"........", b"........", b"........", b"....r...", b"...or...", b"...yo...", b"...oo..."],
    [b"........", b"........", b"........", b"........", b"........", b"....r...", b"...ro...", b"...oo..."],
    [b"........", b"........", b"........", b"........", b"...r....", b"...ro...", b"...oy...", b"...oo..."],
];

fn flame_px(frame: &[&[u8; 8]; 8], x: u32, y: u32) -> Rgba {
    match frame[y as usize][x as usize] {
        b'r' => [0.93, 0.40, 0.09, 1.0],
        b'o' => [0.98, 0.58, 0.16, 1.0],
        b'y' => [1.0, 0.80, 0.33, 1.0],
        b'w' => [1.0, 0.95, 0.70, 1.0],
        _ => [0.0; 4],
    }
}

fn flame<const F: usize>(x: u32, y: u32) -> Rgba {
    flame_px(&FLAMES[F], x / 2, y / 2)
}

fn low_flame<const F: usize>(x: u32, y: u32) -> Rgba {
    flame_px(&LOW_FLAMES[F], x / 2, y / 2)
}

/// A torch's wood and head, `up` rows from its foot: a knotty stick, then a
/// scorched rag bound with twine.
fn torch_wood(x: u32, up: u32) -> Rgba {
    let r = rnd(x, up, 141);
    match up {
        0..7 => shade([0.40, 0.28, 0.17], if r > 0.8 { 0.62 } else { 0.82 + r * 0.3 }),
        // Twine, then cloth, blacker towards the fire.
        7 => shade([0.55, 0.44, 0.29], 0.75 + r * 0.3),
        8 => shade([0.30, 0.22, 0.17], 0.7 + r * 0.5),
        _ if r > 0.72 => [0.95, 0.45, 0.12, 1.0],
        _ => shade([0.17, 0.13, 0.11], 0.7 + r * 0.6),
    }
}

fn torch_side(x: u32, y: u32) -> Rgba {
    torch_wood(x, 15 - y)
}

/// The same for wall torches, whose foot is two pixels up.
fn wall_torch_side(x: u32, y: u32) -> Rgba {
    torch_wood(x, 13u32.saturating_sub(y))
}

fn torch_top(x: u32, y: u32) -> Rgba {
    if rnd(x, y, 143) > 0.55 { [0.97, 0.52, 0.14, 1.0] } else { [0.16, 0.12, 0.10, 1.0] }
}

/// Burnt out: ash for a head, and the stick scorched below it.
fn spent_wood(x: u32, up: u32) -> Rgba {
    let r = rnd(x, up, 147);
    match up {
        0..5 => torch_wood(x, up),
        5..8 => shade([0.22, 0.17, 0.13], 0.7 + r * 0.4),
        _ if r > 0.75 => shade([0.42, 0.40, 0.38], 0.8 + r * 0.2),
        _ => shade([0.13, 0.12, 0.11], 0.7 + r * 0.6),
    }
}

fn torch_out_side(x: u32, y: u32) -> Rgba {
    spent_wood(x, 15 - y)
}

fn wall_torch_out_side(x: u32, y: u32) -> Rgba {
    spent_wood(x, 13u32.saturating_sub(y))
}

fn torch_out_top(x: u32, y: u32) -> Rgba {
    spent_wood(x + y * 16, 9)
}

/// The row a torch's head starts on in its drawing, under the flame.
pub const TORCH_HEAD: u32 = 6;

/// The torch as an item, alight. Its 3D model is extruded from the wood.
fn torch(x: u32, y: u32) -> Rgba {
    let half = match y {
        0..TORCH_HEAD => return if (4..12).contains(&x) { flame_px(&FLAMES[0], x - 4, y + 1) } else { [0.0; 4] },
        TORCH_HEAD..9 => 2,
        _ => 1,
    };
    if (8 - half..8 + half).contains(&x) { torch_wood(x, 15 - y) } else { [0.0; 4] }
}

fn smoke(x: u32, y: u32) -> Rgba {
    shade([0.34, 0.32, 0.31], 0.75 + rnd(x, y, 144) * 0.5)
}

fn spray(x: u32, y: u32) -> Rgba {
    shade([0.72, 0.85, 0.91], 0.9 + rnd(x, y, 146) * 0.2)
}

fn spark(x: u32, y: u32) -> Rgba {
    if rnd(x / 4, y / 4, 145) > 0.5 { [1.0, 0.78, 0.30, 1.0] } else { [1.0, 0.52, 0.14, 1.0] }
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
    matches!(name, "glass" | "lantern" | "lantern_low" | "lantern_out" | "torch")
        || name.starts_with("flame_")
        || name.starts_with("low_flame_")
        || oc_core::BlockId::all().any(|b| (b.def().shape.is_flat() || b.is_leaves()) && b.def().textures.side == name)
        || super::tool_art::TOOL_TEXTURES.iter().any(|t| t.model == name)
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
        ("planks", planks),
        ("glass", glass),
        ("cobblestone", cobblestone),
        ("snow", snow),
        ("bricks", bricks),
        ("table_top", table_top),
        ("table_side", table_side),
        ("torch", torch),
        // A flame's frames follow each other: see `flame_frame` in common.wgsl.
        ("flame_0", flame::<0>),
        ("flame_1", flame::<1>),
        ("flame_2", flame::<2>),
        ("flame_3", flame::<3>),
        ("low_flame_0", low_flame::<0>),
        ("low_flame_1", low_flame::<1>),
        ("low_flame_2", low_flame::<2>),
        ("low_flame_3", low_flame::<3>),
        ("torch_out_side", torch_out_side),
        ("wall_torch_out_side", wall_torch_out_side),
        ("torch_out_top", torch_out_top),
        ("torch_side", torch_side),
        ("wall_torch_side", wall_torch_side),
        ("torch_top", torch_top),
        ("smoke", smoke),
        ("spray", spray),
        ("spark", spark),
        ("coal_ore", coal_ore),
        ("azure_crystal", azure_crystal),
        ("rose_crystal", rose_crystal),
        ("verdant_crystal", verdant_crystal),
        ("coal", coal),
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
    let generators = generators.iter().chain(nature_art::GENERATORS).chain(biome_art::GENERATORS).chain(made_art::GENERATORS);
    let mut names = Vec::new();
    let mut index = FxHashMap::default();
    let mut base_levels: Vec<Vec<[f32; 4]>> = Vec::new();
    for (i, (name, f)) in generators.enumerate() {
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
    // Tools: the icon under the item's own name, and the upright profile
    // its 3D model is extruded from.
    for t in &super::tool_art::TOOL_TEXTURES {
        for (name, paint) in [(t.icon, ToolTexture::icon_px as fn(&ToolTexture, u32, u32) -> Rgba), (t.model, ToolTexture::model_px)] {
            index.insert(name, names.len() as u16);
            names.push(name);
            base_levels.push((0..TEX_SIZE * TEX_SIZE).map(|i| paint(t, i % TEX_SIZE, i / TEX_SIZE)).collect());
        }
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
        debug_assert!(d.texture.is_empty() || index.contains_key(d.texture), "missing {}", d.texture);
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

#[cfg(test)]
mod tests {
    #[test]
    fn everything_has_a_texture_and_they_all_fit() {
        let t = super::generate();
        assert!(t.names.len() <= super::MAX_LAYERS as usize, "{} textures", t.names.len());
        for b in oc_core::BlockId::all() {
            for face in 0..6 {
                let n = b.def().textures.for_face(face);
                assert!(t.index.contains_key(n), "missing {n}");
            }
        }
        for i in oc_core::ItemId::all() {
            let n = i.def().texture;
            assert!(n.is_empty() || t.index.contains_key(n), "missing {n}");
        }
        let mut names = t.names.clone();
        names.sort_unstable();
        names.dedup();
        assert_eq!(names.len(), t.names.len(), "two textures share a name");
    }
}

#[cfg(test)]
mod dump {
    /// Writes every texture to `$OC_TEXTURES` as raw RGBA with a name list,
    /// for looking them over.
    #[test]
    #[ignore]
    fn dump_textures() {
        let dir = std::path::PathBuf::from(std::env::var("OC_TEXTURES").unwrap());
        let t = super::generate();
        std::fs::write(dir.join("textures.txt"), t.names.join("\n")).unwrap();
        std::fs::write(dir.join("textures.raw"), t.mips[0].concat()).unwrap();
    }
}
