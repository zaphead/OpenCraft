//! The player's skin: a 64×64 procedurally painted texture (original art,
//! an explorer with goggles, a teal jacket, a scarf and a backpack), laid
//! out as box unwraps that `vs_box` in model.wgsl reads.
//!
//! Each part's unwrap has its top and bottom faces in a band of height `d`,
//! above a strip of the +X, front (-Z), -X and back (+Z) faces of height
//! `h`. Within a face, `s` runs left to right and `t` top to bottom as seen
//! from outside the box. The character faces -Z, so its right side is +X.

pub const SKIN_SIZE: u32 = 64;

/// A box of the body: size in texels (1 texel = 1 model pixel) and where its
/// unwrap starts in the skin.
#[derive(Clone, Copy, Debug)]
pub struct Part {
    pub w: u32,
    pub h: u32,
    pub d: u32,
    pub u: u32,
    pub v: u32,
}

pub const HEAD: Part = Part { w: 7, h: 7, d: 7, u: 0, v: 0 };
pub const TORSO: Part = Part { w: 9, h: 10, d: 5, u: 28, v: 0 };
pub const ARM_R: Part = Part { w: 3, h: 10, d: 3, u: 0, v: 16 };
pub const ARM_L: Part = Part { w: 3, h: 10, d: 3, u: 12, v: 16 };
pub const LEG_R: Part = Part { w: 4, h: 11, d: 4, u: 24, v: 16 };
pub const LEG_L: Part = Part { w: 4, h: 11, d: 4, u: 40, v: 16 };
pub const PACK: Part = Part { w: 6, h: 7, d: 3, u: 0, v: 32 };
pub const SCARF: Part = Part { w: 10, h: 2, d: 6, u: 18, v: 32 };

pub const ALL_PARTS: [Part; 8] = [HEAD, TORSO, ARM_R, ARM_L, LEG_R, LEG_L, PACK, SCARF];

/// Face indices, matching the shader: +X, -X, +Y, -Y, back (+Z), front (-Z).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Face {
    /// The character's right side.
    Right,
    Left,
    Top,
    Bottom,
    Back,
    Front,
}

const FACES: [Face; 6] = [Face::Right, Face::Left, Face::Top, Face::Bottom, Face::Back, Face::Front];

impl Part {
    /// Texel rectangle (x, y, width, height) of a face in the skin.
    pub fn rect(&self, face: Face) -> (u32, u32, u32, u32) {
        let Part { w, h, d, u, v } = *self;
        match face {
            Face::Right => (u, v + d, d, h),
            Face::Left => (u + d + w, v + d, d, h),
            Face::Top => (u + d, v, w, d),
            Face::Bottom => (u + d + w, v, w, d),
            Face::Back => (u + 2 * d + w, v + d, w, h),
            Face::Front => (u + d, v + d, w, h),
        }
    }

    /// Packed texture words for a [`crate::render::BoxInstance`]: origin and size.
    pub fn tex_words(&self) -> (u32, u32) {
        (self.u | self.v << 8, self.w | self.h << 8 | self.d << 16)
    }
}

type Rgb = [f32; 3];

const SKIN: Rgb = [0.80, 0.60, 0.46];
const HAIR: Rgb = [0.30, 0.18, 0.12];
const JACKET: Rgb = [0.16, 0.42, 0.40];
const SCARF_RUST: Rgb = [0.78, 0.36, 0.16];
const TROUSERS: Rgb = [0.52, 0.46, 0.33];
const BOOTS: Rgb = [0.26, 0.17, 0.11];
const CANVAS: Rgb = [0.60, 0.50, 0.33];
const STRAP: Rgb = [0.34, 0.24, 0.15];
const BRASS: Rgb = [0.85, 0.70, 0.30];
const LENS: Rgb = [0.95, 0.70, 0.25];
const DARK: Rgb = [0.13, 0.11, 0.10];

fn hash(x: u32, y: u32, salt: u32) -> f32 {
    let mut h = x.wrapping_mul(0x8DA6_B343) ^ y.wrapping_mul(0xD816_3841) ^ salt.wrapping_mul(0xCB1A_B31F);
    h ^= h >> 13;
    h = h.wrapping_mul(0x5BD1_E995);
    ((h ^ (h >> 15)) & 0xFFFF) as f32 / 65535.0
}

fn scale(c: Rgb, k: f32) -> Rgb {
    c.map(|v| (v * k).clamp(0.0, 1.0))
}

/// Woven-fabric variation: a little per-texel noise.
fn cloth(c: Rgb, x: u32, y: u32, salt: u32, amount: f32) -> Rgb {
    scale(c, 1.0 - amount + hash(x, y, salt) * amount * 2.0)
}

fn head(face: Face, s: u32, t: u32, x: u32, y: u32) -> Rgb {
    let hair = cloth(HAIR, x, y, 1, 0.12);
    let skin = cloth(SKIN, x, y, 2, 0.03);
    // How far a side texel is from the back edge (0 = back).
    let from_back = match face {
        Face::Right => s,
        Face::Left => 6 - s,
        _ => 0,
    };
    match face {
        Face::Top => hair,
        Face::Bottom => scale(SKIN, 0.82),
        Face::Back => match t {
            1 => scale(STRAP, 0.9),
            0..=4 => hair,
            _ => scale(skin, 0.92),
        },
        Face::Right | Face::Left => match t {
            0 => hair,
            1 => scale(STRAP, 0.9),
            2..=4 if from_back < 3 => hair,
            4 if from_back == 3 => scale(SKIN, 0.86),
            _ => skin,
        },
        Face::Front => match (t, s) {
            (0, _) => hair,
            (1, 2 | 4) => LENS,
            (1, _) => DARK,
            (3, 2 | 4) => DARK,
            (4, 1 | 5) => [0.84, 0.56, 0.46],
            (5, 3) => [0.58, 0.36, 0.30],
            (6, _) => scale(skin, 0.94),
            _ => skin,
        },
    }
}

fn torso(face: Face, s: u32, t: u32, x: u32, y: u32) -> Rgb {
    let jacket = cloth(JACKET, x, y, 3, 0.07);
    if face == Face::Top {
        return jacket;
    }
    if face == Face::Bottom {
        return cloth(TROUSERS, x, y, 4, 0.05);
    }
    if t == 9 {
        // Belt, with a buckle in front.
        return if face == Face::Front && s == 4 { BRASS } else { scale(STRAP, 0.85) };
    }
    match face {
        Face::Front => match s {
            // Backpack straps.
            1 | 7 if t < 9 => cloth(STRAP, x, y, 5, 0.06),
            // Zip, with its pull.
            4 if t == 3 => BRASS,
            4 => scale(JACKET, 0.7),
            // Chest pocket flap.
            5 | 6 if t == 2 => scale(JACKET, 0.78),
            _ => jacket,
        },
        Face::Back if s == 4 => scale(jacket, 0.88),
        _ => jacket,
    }
}

fn arm(face: Face, t: u32, x: u32, y: u32, left: bool) -> Rgb {
    let jacket = cloth(JACKET, x, y, 6, 0.07);
    match face {
        Face::Top => jacket,
        Face::Bottom => scale(SKIN, 0.9),
        _ => match t {
            0..=5 => jacket,
            6 => scale(JACKET, 1.25),
            // A dark wristband on the left wrist.
            7 if left => DARK,
            _ => cloth(SKIN, x, y, 7, 0.03),
        },
    }
}

fn leg(face: Face, s: u32, t: u32, x: u32, y: u32, right: bool) -> Rgb {
    let trousers = cloth(TROUSERS, x, y, 8, 0.06);
    // The outer side carries a seam.
    let outer = if right { Face::Right } else { Face::Left };
    match face {
        Face::Top => trousers,
        Face::Bottom => scale(BOOTS, 0.5),
        _ => match t {
            8 => scale(BOOTS, 1.25),
            10 => scale(BOOTS, 0.5),
            9 if face == Face::Front && (s == 1 || s == 2) => scale(BOOTS, 1.5),
            9 => cloth(BOOTS, x, y, 9, 0.05),
            // Knee patch.
            4 | 5 if face == Face::Front && (s == 1 || s == 2) => scale(TROUSERS, 0.86),
            _ if face == outer && s == 1 => scale(trousers, 0.85),
            _ => trousers,
        },
    }
}

fn pack(face: Face, s: u32, t: u32, x: u32, y: u32) -> Rgb {
    let canvas = cloth(CANVAS, x, y, 10, 0.08);
    match face {
        Face::Top => scale(canvas, 0.85),
        Face::Bottom => scale(canvas, 0.75),
        Face::Back => match (t, s) {
            // Flap, closed with two straps and buckles.
            (2, 1 | 4) => BRASS,
            (0..=1, _) => scale(canvas, 0.8),
            (_, 1 | 4) if t < 6 => cloth(STRAP, x, y, 11, 0.06),
            // Pocket.
            (4..=5, 2..=3) => scale(canvas, 1.12),
            _ => canvas,
        },
        Face::Right | Face::Left if (3..=5).contains(&t) => scale(canvas, 0.9),
        _ => canvas,
    }
}

fn scarf(face: Face, s: u32, t: u32, x: u32, y: u32) -> Rgb {
    let base = cloth(SCARF_RUST, x, y, 12, 0.06);
    match face {
        Face::Bottom => scale(base, 0.7),
        _ if (s + t).is_multiple_of(3) => scale(base, 0.8),
        _ => base,
    }
}

/// Paints the skin, RGBA in sRGB, row by row.
pub fn paint() -> Vec<[f32; 4]> {
    let mut img = vec![[0.0, 0.0, 0.0, 0.0]; (SKIN_SIZE * SKIN_SIZE) as usize];
    for (i, part) in ALL_PARTS.iter().enumerate() {
        for face in FACES {
            let (fx, fy, fw, fh) = part.rect(face);
            for t in 0..fh {
                for s in 0..fw {
                    let (x, y) = (fx + s, fy + t);
                    let c = match i {
                        0 => head(face, s, t, x, y),
                        1 => torso(face, s, t, x, y),
                        2 => arm(face, t, x, y, false),
                        3 => arm(face, t, x, y, true),
                        4 => leg(face, s, t, x, y, true),
                        5 => leg(face, s, t, x, y, false),
                        6 => pack(face, s, t, x, y),
                        _ => scarf(face, s, t, x, y),
                    };
                    img[(y * SKIN_SIZE + x) as usize] = [c[0], c[1], c[2], 1.0];
                }
            }
        }
    }
    img
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unwraps_fit_the_skin_and_never_overlap() {
        let mut owner = vec![usize::MAX; (SKIN_SIZE * SKIN_SIZE) as usize];
        for (i, part) in ALL_PARTS.iter().enumerate() {
            for face in FACES {
                let (x, y, w, h) = part.rect(face);
                assert!(x + w <= SKIN_SIZE && y + h <= SKIN_SIZE, "part {i} leaves the skin");
                for ty in y..y + h {
                    for tx in x..x + w {
                        let o = &mut owner[(ty * SKIN_SIZE + tx) as usize];
                        assert_eq!(*o, usize::MAX, "parts {} and {i} overlap at {tx},{ty}", *o);
                        *o = i;
                    }
                }
            }
        }
        // Every painted texel is opaque.
        let img = paint();
        for (o, p) in owner.iter().zip(&img) {
            assert_eq!(*o != usize::MAX, p[3] == 1.0);
        }
    }
}
