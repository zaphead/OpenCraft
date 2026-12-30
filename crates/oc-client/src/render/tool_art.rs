//! Hand-drawn tool art. Every tool has two 16×16 drawings: a diagonal icon
//! for the hotbar and inventory, and an upright profile, its handle straight
//! down the middle, that `fx::extrude` turns into the 3D model held in the
//! hand and dropped on the ground.
//!
//! Pixel kinds: `.` empty, `h` handle, `c` the handle's worn end, `b`
//! binding, `H` head, `B` thin blade, `E` honed edge, `f` flint, `F` its
//! chipped face, `o` a painted case, `g` its dark grip.

/// One tool's two drawings, rows top to bottom.
pub struct Tool {
    pub icon: [&'static str; 16],
    pub model: [&'static str; 16],
}

/// Dark, mid and light tones of one material.
type Tones = [[f32; 3]; 3];

const HANDLE: Tones = [[0.33, 0.21, 0.11], [0.49, 0.33, 0.18], [0.63, 0.45, 0.26]];
const HANDLE_END: Tones = [[0.22, 0.14, 0.07], [0.30, 0.19, 0.10], [0.38, 0.25, 0.13]];
const FLINT: Tones = [[0.12, 0.13, 0.15], [0.22, 0.25, 0.28], [0.38, 0.43, 0.48]];
const PAINT: Tones = [[0.47, 0.34, 0.16], [0.66, 0.50, 0.25], [0.79, 0.63, 0.36]];
const GRIP: Tones = [[0.12, 0.13, 0.15], [0.20, 0.21, 0.24], [0.31, 0.33, 0.37]];
const TWINE: Tones = [[0.42, 0.34, 0.21], [0.60, 0.50, 0.32], [0.74, 0.64, 0.44]];

/// What a tool's head is made of.
pub struct Material {
    head: Tones,
    /// Stone heads are flecked; wooden ones grained.
    stone: bool,
    salt: u32,
}

pub const WOOD: Material = Material { head: [[0.50, 0.35, 0.18], [0.71, 0.53, 0.31], [0.87, 0.70, 0.45]], stone: false, salt: 0 };
pub const STONE: Material = Material { head: [[0.30, 0.31, 0.34], [0.49, 0.50, 0.53], [0.69, 0.70, 0.73]], stone: true, salt: 40 };

pub const IRON: Material = Material { head: [[0.50, 0.49, 0.48], [0.73, 0.72, 0.71], [0.90, 0.89, 0.87]], stone: false, salt: 80 };
pub const STEEL: Material = Material { head: [[0.24, 0.30, 0.38], [0.42, 0.50, 0.60], [0.64, 0.73, 0.83]], stone: false, salt: 120 };

/// A tool item's textures: `icon` is the item's own texture name, `model`
/// the upright profile's.
pub struct ToolTexture {
    pub icon: &'static str,
    pub model: &'static str,
    tool: &'static Tool,
    material: &'static Material,
    salt: u32,
}

pub const TOOL_TEXTURES: [ToolTexture; 21] = [
    ToolTexture { icon: "stick", model: "stick_model", tool: &STICK, material: &WOOD, salt: 1 },
    ToolTexture { icon: "wooden_pickaxe", model: "wooden_pickaxe_model", tool: &PICKAXE, material: &WOOD, salt: 2 },
    ToolTexture { icon: "wooden_axe", model: "wooden_axe_model", tool: &AXE, material: &WOOD, salt: 3 },
    ToolTexture { icon: "wooden_shovel", model: "wooden_shovel_model", tool: &SHOVEL, material: &WOOD, salt: 4 },
    ToolTexture { icon: "wooden_hoe", model: "wooden_hoe_model", tool: &HOE, material: &WOOD, salt: 5 },
    ToolTexture { icon: "stone_pickaxe", model: "stone_pickaxe_model", tool: &PICKAXE, material: &STONE, salt: 6 },
    ToolTexture { icon: "stone_axe", model: "stone_axe_model", tool: &AXE, material: &STONE, salt: 7 },
    ToolTexture { icon: "stone_shovel", model: "stone_shovel_model", tool: &SHOVEL, material: &STONE, salt: 8 },
    ToolTexture { icon: "stone_hoe", model: "stone_hoe_model", tool: &HOE, material: &STONE, salt: 9 },
    ToolTexture { icon: "iron_pickaxe", model: "iron_pickaxe_model", tool: &PICKAXE, material: &IRON, salt: 10 },
    ToolTexture { icon: "iron_axe", model: "iron_axe_model", tool: &AXE, material: &IRON, salt: 11 },
    ToolTexture { icon: "iron_shovel", model: "iron_shovel_model", tool: &SHOVEL, material: &IRON, salt: 12 },
    ToolTexture { icon: "iron_hoe", model: "iron_hoe_model", tool: &HOE, material: &IRON, salt: 13 },
    ToolTexture { icon: "steel_pickaxe", model: "steel_pickaxe_model", tool: &PICKAXE, material: &STEEL, salt: 14 },
    ToolTexture { icon: "steel_axe", model: "steel_axe_model", tool: &AXE, material: &STEEL, salt: 15 },
    ToolTexture { icon: "steel_shovel", model: "steel_shovel_model", tool: &SHOVEL, material: &STEEL, salt: 16 },
    ToolTexture { icon: "steel_hoe", model: "steel_hoe_model", tool: &HOE, material: &STEEL, salt: 17 },
    ToolTexture { icon: "shears", model: "shears_model", tool: &SHEARS, material: &IRON, salt: 18 },
    ToolTexture { icon: "flint_and_steel", model: "flint_and_steel_model", tool: &LIGHTER, material: &STEEL, salt: 19 },
    ToolTexture { icon: "drill", model: "drill_model", tool: &DRILL, material: &STEEL, salt: 20 },
    ToolTexture { icon: "saw", model: "saw_model", tool: &SAW, material: &STEEL, salt: 21 },
];

/// The tool whose icon texture is `name`.
pub fn by_icon(name: &str) -> Option<&'static ToolTexture> {
    TOOL_TEXTURES.iter().find(|t| t.icon == name)
}

impl ToolTexture {
    pub fn icon_px(&self, x: u32, y: u32) -> [f32; 4] {
        paint(&self.tool.icon, self.material, self.salt, x, y, true)
    }

    pub fn model_px(&self, x: u32, y: u32) -> [f32; 4] {
        paint(&self.tool.model, self.material, self.salt, x, y, false)
    }

    /// The model's thickness per pixel, in pixels (0: empty), row-major.
    pub fn depth(&self) -> [f32; 256] {
        std::array::from_fn(|i| thickness(kind(&self.tool.model, i as i32 % 16, i as i32 / 16)))
    }
}

/// How thick each kind of pixel is: heads are solid, edges thinner, and
/// the binding wraps round the handle.
fn thickness(k: u8) -> f32 {
    match k {
        b'o' => 3.0,
        b'H' | b'F' | b'g' => 2.0,
        b'b' => 1.5,
        b'B' => 1.0,
        b'.' => 0.0,
        _ => 1.0,
    }
}

fn kind(grid: &[&str; 16], x: i32, y: i32) -> u8 {
    if !(0..16).contains(&x) || !(0..16).contains(&y) {
        return b'.';
    }
    grid[y as usize].as_bytes()[x as usize]
}

fn rnd(x: u32, y: u32, salt: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B1) ^ y.wrapping_mul(0x85EB_CA77) ^ salt.wrapping_mul(0xC2B2_AE3D);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    (h & 0xFFFF) as f32 / 65535.0
}

/// One pixel of a drawing. Icons are shaded as if lit from the top left;
/// model profiles stay flat, as the 3D model is lit for real.
fn paint(grid: &[&str; 16], m: &Material, salt: u32, x: u32, y: u32, icon: bool) -> [f32; 4] {
    let (xi, yi) = (x as i32, y as i32);
    let k = kind(grid, xi, yi);
    let tones = match k {
        b'.' => return [0.0; 4],
        b'h' => &HANDLE,
        b'c' => &HANDLE_END,
        b'b' => &TWINE,
        b'f' | b'F' => &FLINT,
        b'o' => &PAINT,
        b'g' => &GRIP,
        _ => &m.head,
    };
    let empty = |dx: i32, dy: i32| kind(grid, xi + dx, yi + dy) == b'.';
    let tone = if icon {
        let lit = empty(-1, 0) || empty(0, -1);
        let shaded = empty(1, 0) || empty(0, 1);
        match (lit, shaded) {
            (false, true) => 0,
            (true, false) => 2,
            _ => 1,
        }
    } else {
        1
    };
    let mut c = tones[tone];
    let salt = salt * 31 + m.salt;
    let mut n = 0.93 + 0.12 * rnd(x, y, salt);
    match k {
        // Wraps of twine.
        b'b' => n *= if (if icon { x + y } else { y }) % 2 == 0 { 0.8 } else { 1.06 },
        b'F' => c = FLINT[2],
        b'E' => c = c.map(|v| (v * 1.18 + 0.07).min(1.0)),
        // A spine raised from a thin blade: the model shows it in relief,
        // the icon by shade.
        b'H' if icon && [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|&(dx, dy)| kind(grid, xi + dx, yi + dy) == b'B') => n *= 0.8,
        b'H' if m.stone && rnd(x, y, salt + 9) > 0.8 => n *= 0.8,
        b'H' if m.salt == 0 && !icon && x.is_multiple_of(3) => n *= 0.9,
        _ => {}
    }
    [(c[0] * n).min(1.0), (c[1] * n).min(1.0), (c[2] * n).min(1.0), 1.0]
}

pub const STICK: Tool = Tool {
    icon: [
        "................",
        "................",
        ".............hh.",
        "............hh..",
        "...........hh...",
        "..........hh....",
        ".........hh.....",
        "........hh......",
        ".......hh.......",
        "......ch........",
        ".....hh.........",
        "....hh..........",
        "...hh...........",
        "..hh............",
        ".hh.............",
        "................",
    ],
    model: [
        "................",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......c........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        "................",
    ],
};

pub const PICKAXE: Tool = Tool {
    icon: [
        "................",
        "...EEHHH........",
        ".....HHHHH......",
        "........HHHHH...",
        "..........HHH...",
        ".........bbHH...",
        ".........bbbHH..",
        "........hh..HH..",
        ".......hh....HH.",
        "......hh.....HH.",
        ".....hh......HH.",
        "....hh........E.",
        "...hh.........E.",
        "..cc............",
        ".cc.............",
        "................",
    ],
    model: [
        "................",
        "....HHHHHHH.....",
        ".HHHHHHHHHHHHH..",
        "HHH...bbb...HHH.",
        "EH.....h.....HE.",
        "E......h......E.",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......c........",
        ".......c........",
    ],
};

pub const AXE: Tool = Tool {
    icon: [
        "................",
        ".......EH.......",
        "......EHHH...h..",
        ".....EHHHHH.hh..",
        "....EHHHHHHhh...",
        "...EHHHHHHhhH...",
        "...EHHHHHhhHH...",
        "....EHHHhh.H....",
        ".....EHhh.......",
        "......hh........",
        ".....hh.........",
        "....hh..........",
        "...hh...........",
        "..cc............",
        ".cc.............",
        "................",
    ],
    model: [
        ".......h........",
        ".EH....h........",
        ".EHHH..h........",
        ".EHHHHHHH.......",
        ".EHHHHHHH.......",
        ".EHHHHHHH.......",
        ".EHHH..h........",
        ".EH....h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......c........",
        ".......c........",
    ],
};

/// A round-point spade: a thin blade with square shoulders, straight sides
/// and a raised spine, so it reads as a shovel and not a club.
pub const SHOVEL: Tool = Tool {
    icon: [
        "................",
        "...........EE...",
        "..........BBBEE.",
        ".........BBBHHE.",
        "........BBBHHBE.",
        ".......BBBHHBBB.",
        ".......BBHHBBB..",
        ".......bBHBBB...",
        ".......bbBBB....",
        "......hhb.......",
        ".....hh.........",
        "....hh..........",
        "...hh...........",
        "..cc............",
        ".cc.............",
        "................",
    ],
    model: [
        "......EEE.......",
        ".....EBBBE......",
        "....EBBHBBE.....",
        "....BBBHBBB.....",
        "....BBBHBBB.....",
        "....BBBHBBB.....",
        "....BBBHBBB.....",
        "....BBBBBBB.....",
        "......bbb.......",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......c........",
        ".......c........",
    ],
};

/// A flat blade set across the handle.
pub const HOE: Tool = Tool {
    icon: [
        "................",
        "......HHHHHH....",
        ".....EHHHHHHH...",
        ".....EE....bbH..",
        "..........bbbH..",
        "..........hh....",
        ".........hh.....",
        "........hh......",
        ".......hh.......",
        "......hh........",
        ".....hh.........",
        "....hh..........",
        "...hh...........",
        "..cc............",
        ".cc.............",
        "................",
    ],
    model: [
        ".......h........",
        ".EHHHHHbb.......",
        ".EHHHHHbb.......",
        ".EHH...h........",
        ".E.....h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......h........",
        ".......c........",
        ".......c........",
    ],
};

/// Two blades on one springy bow.
const SHEAR_BLADES: [&str; 16] = [
    "....E.....E.....",
    "....EH...HE.....",
    "....EHH.HHE.....",
    "....EHH.HHE.....",
    "....EHH.HHE.....",
    "....EHHHHHE.....",
    ".....HHHHH......",
    ".....HH.HH......",
    "......H.H.......",
    ".....HH.HH......",
    ".....H...H......",
    "....HH...HH.....",
    "....H.....H.....",
    "....HH...HH.....",
    ".....HH.HH......",
    "......HHH.......",
];
pub const SHEARS: Tool = Tool { icon: SHEAR_BLADES, model: SHEAR_BLADES };

/// A striker bent into a hook, and the flake it's struck on.
pub const LIGHTER: Tool = Tool {
    icon: [
        "................",
        "....HHHHHH......",
        "..HHHHHHHHHH....",
        "..HHH....HHHH...",
        ".HHH.......HH...",
        ".HH.............",
        ".HH......fff....",
        ".HH.....fFFff...",
        ".HH....fFFFFff..",
        ".HHH..ffFFFfff..",
        "..HHHHfFFFfffff.",
        "...EEEEfFFfffff.",
        ".......fffffff..",
        "........fffff...",
        "................",
        "................",
    ],
    model: [
        "................",
        "................",
        "......ff........",
        ".....fFFf.......",
        "....fFFFff......",
        "....fFFFfff.....",
        ".....fFFff......",
        "....EEEEEEE.....",
        "...HHHHHHHHH....",
        "...HH.....HH....",
        "...HH.....HH....",
        "...HHH...HHH....",
        "....HH...HH.....",
        "................",
        "................",
        "................",
    ],
};

/// A motor in a case, on a grip with its battery under it.
const DRILL_SIDE: [&str; 16] = [
    "................",
    "................",
    "................",
    "......ooooooo...",
    "...HHgoooooooo..",
    "EHHHHgoooooooog.",
    "...HHgoooooooo..",
    "......ooooooo...",
    ".......ggg......",
    ".......ggg......",
    ".......gg.......",
    ".......gg.......",
    ".....oooooo.....",
    ".....oooooo.....",
    ".....gggggg.....",
    "................",
];
pub const DRILL: Tool = Tool { icon: DRILL_SIDE, model: DRILL_SIDE };

/// A chain round a bar, on the same case with a longer grip.
const SAW_SIDE: [&str; 16] = [
    "................",
    "................",
    "................",
    "........gggg....",
    ".E.E.E.gooooog..",
    "EBBBBBBgoooooog.",
    "EBBHHHBgoooooog.",
    "EBBBBBBgoooooog.",
    ".E.E.E.gooooog..",
    ".......gg..gg...",
    ".......gg..gg...",
    ".......ggggg....",
    ".....oooooo.....",
    ".....oooooo.....",
    ".....gggggg.....",
    "................",
];
pub const SAW: Tool = Tool { icon: SAW_SIDE, model: SAW_SIDE };

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drawings_are_square_and_use_known_pixels() {
        for t in &TOOL_TEXTURES {
            for grid in [&t.tool.icon, &t.tool.model] {
                for row in grid {
                    assert_eq!(row.len(), 16, "{}: {row}", t.icon);
                    assert!(row.bytes().all(|b| b".hcbHBEfFog".contains(&b)), "{}: {row}", t.icon);
                }
            }
        }
    }

    #[test]
    fn every_tool_item_has_art() {
        for i in oc_core::ItemId::all() {
            let d = i.def();
            if matches!(d.kind, oc_core::item::ItemKind::Tool(_)) {
                assert!(by_icon(d.texture).is_some(), "{} has no tool art", d.texture);
            }
        }
    }
}
