//! Textures of ground, wood and everything that grows.
//!
//! Kept plain on purpose: a few close tones for each surface, scattered as
//! fine grain or short runs. Large shapes would show as a repeating pattern
//! once a whole hillside is made of them.

use super::textures::{Rgba, rnd, value_noise};

type Painter = fn(u32, u32) -> Rgba;

const CLEAR: Rgba = [0.0; 4];

pub(super) fn hex(c: u32) -> Rgba {
    [(c >> 16 & 255) as f32 / 255.0, (c >> 8 & 255) as f32 / 255.0, (c & 255) as f32 / 255.0, 1.0]
}

/// A colour of the palette, `t` from 0 (first) to 1 (last).
pub(super) fn pal(p: &[u32], t: f32) -> Rgba {
    hex(p[((t.clamp(0.0, 0.999)) * p.len() as f32) as usize])
}

/// Fine grain from 0 to 1: mostly single pixels, slightly clumped.
pub(super) fn patches(x: u32, y: u32, salt: u32) -> f32 {
    let n = rnd(x, y, salt) * 0.62 + value_noise(x, y, 2, salt + 1) * 0.38;
    (n - 0.5) * 1.35 + 0.5
}

/// Short level streaks, `len` pixels or so, from 0 to 1.
fn streaks(x: u32, y: u32, len: u32, salt: u32) -> f32 {
    let shift = (rnd(y, 0, salt) * 16.0) as u32;
    rnd(((x + shift) % 16) / len, y, salt + 1) * 0.75 + rnd(x, y, salt + 2) * 0.25
}

/// Rounded cells that tile: (cell, 0 at its rim to 1 in the middle, lit
/// side 0..1).
pub(super) fn cells(x: u32, y: u32, n: u32, salt: u32) -> (u32, f32, f32) {
    let size = 16.0 / n as f32;
    let (mut d1, mut d2, mut id, mut lit) = (f32::MAX, f32::MAX, 0, 0.0);
    for cy in 0..n {
        for cx in 0..n {
            let px = (cx as f32 + 0.25 + rnd(cx, cy, salt) * 0.5) * size;
            let py = (cy as f32 + 0.25 + rnd(cx, cy, salt + 1) * 0.5) * size;
            for ox in [-16.0, 0.0, 16.0] {
                for oy in [-16.0, 0.0, 16.0] {
                    let (dx, dy) = (x as f32 + 0.5 - px - ox, y as f32 + 0.5 - py - oy);
                    let d = (dx * dx + dy * dy).sqrt();
                    if d < d1 {
                        (d2, d1, id) = (d1, d, cx + cy * n);
                        lit = 0.5 - (dx + dy) / size * 0.5;
                    } else if d < d2 {
                        d2 = d;
                    }
                }
            }
        }
    }
    (id, ((d2 - d1) / size * 1.4).min(1.0), lit.clamp(0.0, 1.0))
}

/// Draws a 16×16 picture: each letter names a colour, anything else is clear.
fn picture(rows: &[&str; 16], key: &[(u8, u32)], x: u32, y: u32) -> Rgba {
    let c = rows[y as usize].as_bytes().get(x as usize).copied().unwrap_or(b' ');
    key.iter().find(|(k, _)| *k == c).map_or(CLEAR, |(_, v)| hex(*v))
}

// --- ground ------------------------------------------------------------------

const GRASS: [u32; 5] = [0x4F7238, 0x597E3F, 0x638845, 0x6D924C, 0x789D56];
const DIRT: [u32; 4] = [0x5F4732, 0x6D533B, 0x795E44, 0x866A4E];
const STONE: [u32; 4] = [0x727476, 0x7D7F80, 0x888A8A, 0x949695];
const DEEP: [u32; 4] = [0x3A3D44, 0x44474F, 0x4F535B, 0x5B5F67];
const SAND: [u32; 4] = [0xCDB884, 0xD7C491, 0xE0CF9E, 0xE8D9AC];
const MOSS: [u32; 4] = [0x46602F, 0x527038, 0x5F7F41, 0x6E8E4C];
const SNOW: [u32; 4] = [0xDCE6F0, 0xE8EFF6, 0xF2F6FA, 0xFBFDFE];

pub(super) fn grass_top(x: u32, y: u32) -> Rgba {
    pal(&GRASS, patches(x, y, 31))
}

/// How far grass hangs over the edge, column by column.
const FRINGE: [u32; 16] = [3, 4, 4, 3, 5, 4, 3, 3, 4, 6, 4, 3, 4, 5, 3, 3];

fn hanging(x: u32, y: u32, over: &[u32], under: Painter) -> Rgba {
    let edge = FRINGE[x as usize];
    if y < edge {
        pal(over, patches(x, y, 34) - if y + 1 == edge { 0.35 } else { 0.0 })
    } else {
        let c = under(x, y);
        // The shadow it throws.
        if y == edge { c.map(|v| v * 0.78).with_alpha() } else { c }
    }
}

trait WithAlpha {
    fn with_alpha(self) -> Rgba;
}

impl WithAlpha for Rgba {
    fn with_alpha(self) -> Rgba {
        [self[0], self[1], self[2], 1.0]
    }
}

pub(super) fn grass_side(x: u32, y: u32) -> Rgba {
    hanging(x, y, &GRASS, dirt)
}

/// A step in a grassy slope: the top's grain, a touch darker.
fn grass_run(x: u32, y: u32) -> Rgba {
    pal(&GRASS, patches(x, y, 36) * 0.85)
}

pub(super) fn dirt(x: u32, y: u32) -> Rgba {
    match rnd(x, y, 25) {
        r if r > 0.965 => hex(0x8C8378), // A pebble.
        _ => pal(&DIRT, patches(x, y, 21)),
    }
}

pub(super) fn stone(x: u32, y: u32) -> Rgba {
    pal(&STONE, streaks(x, y, 4, 11))
}

pub(super) fn deepstone(x: u32, y: u32) -> Rgba {
    pal(&DEEP, streaks(x, y, 4, 81))
}

pub(super) fn sand(x: u32, y: u32) -> Rgba {
    pal(&SAND, patches(x, y, 42))
}

pub(super) fn gravel(x: u32, y: u32) -> Rgba {
    let tones = [0x5F5B59, 0x716C69, 0x827D79, 0x8E857B, 0x9D9791];
    pal(&tones, value_noise(x, y, 2, 51) * 0.5 + rnd(x / 2, y / 2, 52) * 0.25 + rnd(x, y, 53) * 0.25)
}

pub(super) fn cobblestone(x: u32, y: u32) -> Rgba {
    let (id, mid, lit) = cells(x, y, 3, 111);
    if mid < 0.13 {
        return hex(0x4E5051);
    }
    let base = rnd(id, 0, 113) * 0.35;
    pal(&[0x64676A, 0x707376, 0x7C7F81, 0x898C8D, 0x979998], base + lit * 0.65)
}

pub(super) fn snow(x: u32, y: u32) -> Rgba {
    pal(&SNOW, patches(x, y, 121) * 0.7 + 0.3)
}

pub(super) fn snow_side(x: u32, y: u32) -> Rgba {
    hanging(x, y, &SNOW, dirt)
}

fn moss(x: u32, y: u32) -> Rgba {
    pal(&MOSS, patches(x, y, 125))
}

fn mossy_stone(x: u32, y: u32) -> Rgba {
    let edge = FRINGE[(x as usize * 3 + 5) % 16] + 2;
    if y < edge { moss(x, y) } else { stone(x, y) }
}

fn floatstone(x: u32, y: u32) -> Rgba {
    // Pale rock with a faint blue light in its pores.
    if rnd(x / 2, y / 2, 303) > 0.9 {
        return hex(if (x + y).is_multiple_of(2) { 0x8FB4E2 } else { 0x7E9AC4 });
    }
    pal(&[0xA9B3C3, 0xB4BDCB, 0xBFC8D5, 0xCAD2DD], streaks(x, y, 3, 301))
}

fn clay(x: u32, y: u32) -> Rgba {
    pal(&[0x957B6D, 0x9E8475, 0xA78D7D, 0xB09685], streaks(x, y, 5, 311))
}

fn mud(x: u32, y: u32) -> Rgba {
    pal(&[0x3F372E, 0x494036, 0x53493D, 0x5D5244], patches(x, y, 341))
}

pub(super) fn black_stone(x: u32, y: u32) -> Rgba {
    pal(&[0x2B2D33, 0x34373E, 0x3E4149, 0x494C55], streaks(x, y, 3, 331))
}

fn shell_rock(x: u32, y: u32) -> Rgba {
    // Packed shells, some whole.
    let (id, mid, lit) = cells(x, y, 4, 351);
    if mid < 0.12 {
        return hex(0x9C8C72);
    }
    let whole = rnd(id, 0, 353) > 0.55;
    let rib = (x + y * 2).is_multiple_of(3);
    if whole {
        pal(&[0xD6B6A4, 0xE6CCBC, 0xF1DED1], lit - if rib { 0.35 } else { 0.0 })
    } else {
        pal(&[0xB3A283, 0xC1B192, 0xCFC0A2], lit)
    }
}

// --- wood ----------------------------------------------------------------------

/// Bark: upright stripes of a few tones, broken here and there.
fn bark(x: u32, y: u32, tones: &[u32; 4], salt: u32) -> Rgba {
    let shift = (rnd(x, 0, salt) * 16.0) as u32;
    let run = rnd(x, ((y + shift) % 16) / 5, salt + 1);
    pal(tones, rnd(x, 1, salt + 2) * 0.55 + run * 0.35 + rnd(x, y, salt + 3) * 0.1)
}

/// Sawn wood: rings around a heart, inside a rim of bark.
fn rings(x: u32, y: u32, bark: Painter, tones: &[u32; 4]) -> Rgba {
    let (dx, dy) = ((x as f32 - 7.5).abs(), (y as f32 - 7.5).abs());
    let r = dx.max(dy) * 0.6 + (dx * dx + dy * dy).sqrt() * 0.4;
    if dx.max(dy) > 7.0 {
        return bark(x, y);
    }
    let ring = (r + value_noise(x, y, 8, 383) * 1.2) % 2.4;
    pal(tones, if r < 1.2 { 0.1 } else if ring < 0.9 { 0.35 } else { 0.75 } + (rnd(x, y, 384) - 0.5) * 0.2)
}

const OAK_BARK: [u32; 4] = [0x3F3023, 0x54412F, 0x67513B, 0x7B6349];
const OAK: [u32; 4] = [0x8D6D45, 0x9E7D52, 0xAE8D60, 0xBC9C6F];
const HARD_BARK: [u32; 4] = [0x33261F, 0x45342A, 0x574236, 0x695244];
const HARD: [u32; 4] = [0x5C3A26, 0x6C4730, 0x7C553B, 0x8B6347];
const MANGROVE_BARK: [u32; 4] = [0x47291F, 0x5B372A, 0x6F4636, 0x835644];
const MANGROVE: [u32; 4] = [0x8E5241, 0xA0614D, 0xB1715B, 0xC0826B];
const PALE_BARK: [u32; 4] = [0xA9A596, 0xC3BFAF, 0xD5D1C3, 0xE3E0D5];
const DRIFT: [u32; 4] = [0x8A8071, 0x9C9282, 0xADA393, 0xBDB4A5];

fn log_side(x: u32, y: u32) -> Rgba {
    bark(x, y, &OAK_BARK, 71)
}

fn log_top(x: u32, y: u32) -> Rgba {
    rings(x, y, log_side, &OAK)
}

fn hardwood_side(x: u32, y: u32) -> Rgba {
    bark(x, y, &HARD_BARK, 381)
}

fn hardwood_top(x: u32, y: u32) -> Rgba {
    rings(x, y, hardwood_side, &HARD)
}

pub(super) fn mangrove_side(x: u32, y: u32) -> Rgba {
    bark(x, y, &MANGROVE_BARK, 391)
}

fn mangrove_top(x: u32, y: u32) -> Rgba {
    rings(x, y, mangrove_side, &MANGROVE)
}

fn pale_side(x: u32, y: u32) -> Rgba {
    // Smooth and light, marked with dark scars.
    let scar = [(2u32, 3u32, 5u32), (10, 6, 4), (5, 10, 3), (12, 13, 4), (0, 8, 2)];
    for (sx, sy, len) in scar {
        if y == sy && (sx..sx + len).contains(&x) {
            return hex(if x == sx || x + 1 == sx + len { 0x6E675B } else { 0x3F3A34 });
        }
        if y == sy + 1 && (sx + 1..sx + len - 1).contains(&x) {
            return hex(0x8F897B);
        }
    }
    let round = 1.0 - ((x as f32 - 6.0) / 11.0).abs() * 0.5;
    pal(&PALE_BARK, round * 0.75 + (patches(x, y, 385) - 0.5) * 0.4)
}

fn pale_top(x: u32, y: u32) -> Rgba {
    rings(x, y, pale_side, &[0xB79E74, 0xC8B088, 0xD6C09A, 0xE1CEAC])
}

/// Four boards with a little grain and one joint each.
fn boards(x: u32, y: u32, tones: &[u32; 4], seam: u32) -> Rgba {
    let board = y / 4;
    if y % 4 == 3 || x == [5u32, 12, 2, 9][board as usize] {
        return hex(seam);
    }
    pal(tones, 0.12 + streaks(x, y, 5, 102) * 0.62 + if y.is_multiple_of(4) { 0.18 } else { 0.0 })
}

pub(super) fn planks(x: u32, y: u32) -> Rgba {
    boards(x, y, &OAK, 0x6A5034)
}

fn hardwood_planks(x: u32, y: u32) -> Rgba {
    boards(x, y, &HARD, 0x422A1C)
}

fn driftwood(x: u32, y: u32) -> Rgba {
    pal(&DRIFT, streaks(x, y, 6, 401))
}

fn thatch(x: u32, y: u32) -> Rgba {
    // Overlapping bundles of straw, ragged at the ends.
    let row = y / 8;
    let end = 6 + (rnd(x, row, 323) * 2.0) as u32;
    let straw = rnd(x, row, 321) * 0.6 + value_noise(x, y, 4, 322) * 0.4;
    let tones = [0x9A7F47, 0xAD9155, 0xBFA264, 0xCFB375];
    if y.is_multiple_of(8) { hex(0x7A6236) } else if y % 8 > end { hex(0x866D3D) } else { pal(&tones, straw) }
}

// --- leaves and plants ------------------------------------------------------------

const LEAF: [u32; 4] = [0x34532B, 0x426736, 0x527A41, 0x658E4E];

/// Leaves: speckles of light and dark with gaps.
fn foliage(x: u32, y: u32, tones: &[u32; 4], salt: u32) -> Rgba {
    let n = patches(x, y, salt);
    if n < 0.2 { CLEAR } else { pal(tones, (n - 0.2) / 0.8) }
}

fn leaves(x: u32, y: u32) -> Rgba {
    foliage(x, y, &LEAF, 91)
}

fn blossom_leaves(x: u32, y: u32) -> Rgba {
    foliage(x, y, &[0xB56F88, 0xCE8CA2, 0xE3AEBD, 0xF4D3DB], 95)
}

fn fruit_leaves(x: u32, y: u32) -> Rgba {
    for (cx, cy) in [(4i32, 5i32), (11, 3), (9, 11), (2, 13)] {
        let (dx, dy) = (x as i32 - cx, y as i32 - cy);
        if dx * dx + dy * dy <= 2 {
            return pal(&[0xC4692B, 0xE0873A, 0xF2AC58], 0.5 - (dx + dy) as f32 * 0.25);
        }
    }
    foliage(x, y, &[0x3E5F2B, 0x4E7435, 0x608840, 0x759C4E], 421)
}

/// A blade growing from the bottom edge: where it starts, how far its tip
/// leans, and its height.
type Blade = (f32, f32, f32);

fn blades(x: u32, y: u32, list: &[Blade], tones: &[u32]) -> Rgba {
    let h = 15.5 - y as f32;
    let mut best: Option<f32> = None;
    for &(root, lean, tall) in list {
        let t = h / tall;
        let at = root + lean * t * t;
        let half = if t < 0.45 { 0.85 } else { 0.5 };
        if t <= 1.0 && (x as f32 - at).abs() <= half {
            let side = if (x as f32) < at { 0.12 } else { -0.05 };
            best = Some(best.unwrap_or(0.0).max(t * 0.85 + side));
        }
    }
    best.map_or(CLEAR, |t| pal(tones, t))
}

fn tall_grass(x: u32, y: u32) -> Rgba {
    let list = [
        (2.0, -1.8, 8.0), (3.5, 1.5, 12.0), (5.5, -2.5, 13.5), (7.0, 0.8, 10.0), (8.0, 2.8, 14.5),
        (9.5, -1.2, 11.0), (11.0, 2.4, 12.5), (12.5, 0.5, 9.0), (13.5, 1.8, 7.0), (6.2, -4.0, 8.5),
    ];
    blades(x, y, &list, &[0x466230, 0x557639, 0x678A44, 0x7C9F52, 0x95B466])
}

fn sea_grass(x: u32, y: u32) -> Rgba {
    let list = [(2.5, 1.6, 12.0), (5.0, -1.8, 15.0), (7.5, 1.4, 13.5), (9.5, -1.0, 15.5), (12.0, 1.8, 14.0), (13.5, -1.4, 9.5)];
    blades(x, y, &list, &[0x24523C, 0x2F6A4A, 0x3E8258, 0x559A67])
}

fn fern(x: u32, y: u32) -> Rgba {
    // Fronds arching out from the middle, with leaflets on both sides.
    let h = 15.5 - y as f32;
    for (lean, tall) in [(-6.5f32, 9.5f32), (6.5, 9.5), (-3.2, 13.0), (3.2, 13.0), (0.0, 14.0)] {
        let t = h / tall;
        if t > 1.0 {
            continue;
        }
        let at = 7.5 + lean * t.powf(1.4);
        let d = (x as f32 - at).abs();
        if d < 0.55 {
            return hex(0x3F5E2C);
        }
        if t > 0.2 && d < 2.6 * (1.1 - t) + 0.6 && (y + d as u32).is_multiple_of(2) {
            return pal(&[0x4C7033, 0x5D843E, 0x729A4C], t);
        }
    }
    CLEAR
}

const STEM: (u8, u32) = (b's', 0x4F7136);
const STEM_LIGHT: (u8, u32) = (b'l', 0x6B8F48);

fn poppy(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "     aaab", "    aabbbc", "    abkkbc", "    bbkkcc", "     bccc", "       s", "       s", "    l  s", "    ll s",
        "     lls  l", "       s ll", "       sll", "       s",
    ];
    picture(&rows, &[(b'a', 0xE8695A), (b'b', 0xD1463D), (b'c', 0xA8312F), (b'k', 0x33241F), STEM, STEM_LIGHT], x, y)
}

fn daisy(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "", "     w w", "    wwyww   w w", "     yyy   wwyww", "    wwyww   wyw", "     wsw     s", "      s     s", "      s     s",
        "   l  s    s", "   ll s    s", "    lls  ls", "      s lls", "      s  s",
    ];
    picture(&rows, &[(b'w', 0xF3F1E8), (b'y', 0xE9BE4B), STEM, STEM_LIGHT], x, y)
}

fn cornflower(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "      a a", "     abbba", "    abcccba", "     bcdcb", "    abbcbba   a", "      sss    aba", "       s    abcba", "       s     bsb",
        "       s      s", "    l  s     s", "    ll s  l s", "     lls lls", "       s  s",
    ];
    picture(&rows, &[(b'a', 0x8FA8EA), (b'b', 0x6683D6), (b'c', 0x4961B4), (b'd', 0x3A3F86), STEM, STEM_LIGHT], x, y)
}

fn buttercup(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "", "", "         yyy", "        yyoyy", "   yy    yoy", "  yooy    s", "   yy     s", "    s    s   yy", "    s    s  yooy",
        "     s  s    ys", "   l s  s    s", "   lls  s l s", "      s s lls",
    ];
    picture(&rows, &[(b'y', 0xF1D256), (b'o', 0xD9A234), STEM, STEM_LIGHT], x, y)
}

fn lily_pad(x: u32, y: u32) -> Rgba {
    let (dx, dy) = (x as f32 - 7.5, y as f32 - 7.5);
    let r = (dx * dx + dy * dy).sqrt();
    // A slit from the middle to the rim.
    if r > 7.3 || dx > 0.0 && (dy - dx * 0.35).abs() < 0.3 + dx * 0.16 {
        return CLEAR;
    }
    // One pale flower.
    let f = (dx + 3.2).abs().max((dy + 2.6).abs());
    if f < 1.0 {
        return hex(0xF2D8E2);
    }
    if f < 2.0 && (dx + 3.2).abs() + (dy + 2.6).abs() < 2.6 {
        return hex(0xD9A3BA);
    }
    let a = dy.atan2(dx) * 8.0 / std::f32::consts::TAU;
    let vein = (a - a.round()).abs() < 0.09 && r > 1.5;
    let t = if r > 6.4 { 0.15 } else if vein { 0.9 } else { 0.5 };
    pal(&[0x3C6236, 0x4A7440, 0x58864A, 0x6B9957], t + (patches(x, y, 425) - 0.5) * 0.3)
}

fn reeds(x: u32, y: u32) -> Rgba {
    // Thin stalks that carry on into the block above.
    for (i, sx) in [2u32, 5, 8, 10, 13].into_iter().enumerate() {
        let k = (y + i as u32 * 5) % 8;
        if x == sx {
            return pal(&[0x66763C, 0x7B8B48, 0x91A058], if k == 0 { 0.0 } else { rnd(x, y / 3, 411) * 0.6 + 0.4 });
        }
        // A blade at every joint.
        let out = if i.is_multiple_of(2) { x.wrapping_sub(sx + 1) } else { sx.wrapping_sub(x + 1) };
        if out < 2 && k == 7 - out {
            return hex(0x86994D);
        }
    }
    CLEAR
}

fn kelp(x: u32, y: u32) -> Rgba {
    let bend = ((y as f32) * std::f32::consts::TAU / 16.0).sin() * 1.3;
    let d = x as f32 - 7.5 - bend;
    if d.abs() < 0.9 {
        return hex(0x5A6B2A);
    }
    // Long leaves on alternate sides.
    let k = y % 8;
    let left = (y / 8).is_multiple_of(2);
    let out = if left { -d } else { d };
    let reach = [6.0, 6.8, 6.4, 5.2, 3.8, 2.4, 1.4, 0.0][k as usize];
    let near = [3.2, 1.4, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0][k as usize];
    if out > near && out < reach {
        return pal(&[0x4C6A2A, 0x5F7F33, 0x76963F, 0x8CAA4E], 1.0 - out / 8.0 + (rnd(x, y, 416) - 0.5) * 0.3);
    }
    CLEAR
}

/// Branches forking upwards from one foot.
fn branching(x: u32, y: u32, tones: &[u32; 3]) -> Rgba {
    let h = 15.5 - y as f32;
    let mut arms: Vec<(f32, f32, f32, f32)> = vec![(7.5, 0.0, 7.5, 5.0)]; // x0, h0, x1, h1
    arms.extend([(7.5, 4.0, 3.5, 9.0), (7.5, 4.5, 11.5, 9.5), (3.5, 8.5, 1.5, 13.0), (3.5, 8.5, 5.5, 14.0)]);
    arms.extend([(11.5, 9.0, 9.0, 14.5), (11.5, 9.0, 13.8, 13.0), (7.5, 5.0, 7.5, 11.0)]);
    for (x0, h0, x1, h1) in arms {
        let t = ((h - h0) / (h1 - h0)).clamp(0.0, 1.0);
        let (dx, dh) = (x as f32 - (x0 + (x1 - x0) * t), h - (h0 + (h1 - h0) * t));
        if dx * dx + dh * dh < 1.3 {
            return pal(tones, 0.15 + h / 20.0 - dx * 0.2);
        }
    }
    CLEAR
}

fn rose_coral(x: u32, y: u32) -> Rgba {
    branching(x, y, &[0x9C3F58, 0xC75F73, 0xE99299])
}

fn gold_coral(x: u32, y: u32) -> Rgba {
    branching(15 - x, y, &[0xA8662A, 0xD18E3C, 0xEDB968])
}

fn lantern(x: u32, y: u32) -> Rgba {
    let rows = [
        "       ii", "       ii", "       ii", "       ii", "       ii", "       ii", "      iIIi", "      IIIi", "     IIIIIi", "     Iyyyyi", "     Iywwyi",
        "     Iywwyi", "     Iyyyyi", "     Iooooi", "     IIIIIi", "     iiiiii",
    ];
    picture(&rows, &[(b'i', 0x3A3733), (b'I', 0x57524B), (b'y', 0xFFD983), (b'w', 0xFFF4CF), (b'o', 0xF2A94A)], x, y)
}

pub(super) const GENERATORS: &[(&str, Painter)] = &[
    ("grass_run", grass_run),
    ("log_side", log_side),
    ("log_top", log_top),
    ("leaves", leaves),
    ("moss", moss),
    ("mossy_stone", mossy_stone),
    ("floatstone", floatstone),
    ("clay", clay),
    ("mud", mud),
    ("shell_rock", shell_rock),
    ("hardwood_side", hardwood_side),
    ("hardwood_top", hardwood_top),
    ("hardwood_planks", hardwood_planks),
    ("mangrove_side", mangrove_side),
    ("mangrove_top", mangrove_top),
    ("pale_side", pale_side),
    ("pale_top", pale_top),
    ("driftwood", driftwood),
    ("thatch", thatch),
    ("blossom_leaves", blossom_leaves),
    ("fruit_leaves", fruit_leaves),
    ("tall_grass", tall_grass),
    ("sea_grass", sea_grass),
    ("fern", fern),
    ("poppy", poppy),
    ("daisy", daisy),
    ("cornflower", cornflower),
    ("buttercup", buttercup),
    ("lily_pad", lily_pad),
    ("reeds", reeds),
    ("kelp", kelp),
    ("rose_coral", rose_coral),
    ("gold_coral", gold_coral),
    ("lantern", lantern),
];
