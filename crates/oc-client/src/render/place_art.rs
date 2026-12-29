//! Textures of the two places: their ground, what grows there, what people
//! left behind, and machine parts. Small parts draw every face from the
//! middle of their texture, so those are plain materials with some grain.

use super::nature_art::{black_stone, cells, hex, mangrove_side, pal, patches, planks, stone};
use super::textures::{Rgba, bricks, rnd, shade, speckled, value_noise};

type Painter = fn(u32, u32) -> Rgba;

const CLEAR: Rgba = [0.0; 4];
const COPPER: [f32; 3] = [0.80, 0.47, 0.30];
const PATINA: [f32; 3] = [0.36, 0.60, 0.53];
const IRON: [f32; 3] = [0.60, 0.61, 0.64];
const DARK: [f32; 3] = [0.17, 0.18, 0.21];

fn edge(x: u32, y: u32) -> bool {
    x == 0 || y == 0 || x == 15 || y == 15
}

fn rivet(x: u32, y: u32) -> bool {
    matches!(x, 2 | 13) && matches!(y, 2 | 13)
}

fn dist(x: u32, y: u32) -> f32 {
    let (dx, dy) = (x as f32 - 7.5, y as f32 - 7.5);
    (dx * dx + dy * dy).sqrt()
}

fn mix(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

// --- ground ------------------------------------------------------------------

/// Lumps of something in rock, lit from above, each in a dark socket.
pub(super) fn ore(x: u32, y: u32, rock: Rgba, salt: u32, tones: &[u32]) -> Rgba {
    let (id, mid, lit) = cells(x, y, 4, salt);
    if rnd(id, 0, salt + 3) < 0.52 {
        return rock;
    }
    if mid > 0.42 {
        pal(tones, lit)
    } else if mid > 0.26 {
        shade([rock[0], rock[1], rock[2]], 0.62)
    } else {
        rock
    }
}

fn copper_ore(x: u32, y: u32) -> Rgba {
    ore(x, y, black_stone(x, y), 361, &[0x4F9C86, 0xB96A41, 0xD98B5C, 0xF0AF80])
}

fn iron_ore(x: u32, y: u32) -> Rgba {
    ore(x, y, stone(x, y), 365, &[0x94694F, 0xB88A6C, 0xD9B196])
}

fn lodestone(x: u32, y: u32) -> Rgba {
    // Dull metal with rings of filings standing around its poles.
    let r = dist(x, y);
    let ring = ((r * 1.1) as u32).is_multiple_of(3);
    let c = speckled(x, y, [0.30, 0.29, 0.34], 371, 0.1);
    if r < 1.6 {
        shade([0.74, 0.26, 0.24], 1.0)
    } else if ring && rnd(x, y, 372) > 0.25 {
        shade([0.52, 0.52, 0.58], 1.0)
    } else {
        c
    }
}

// --- wood and plants ------------------------------------------------------------

/// Planks in another wood: the plain ones' pattern, recoloured.
fn stained(x: u32, y: u32, to: [f32; 3]) -> Rgba {
    shade(to, planks(x, y)[0] / 0.68)
}

fn resin_knot(x: u32, y: u32) -> Rgba {
    let (dx, dy) = (x as f32 - 7.5, (y as f32 - 7.0) * 0.75);
    let r = (dx * dx + dy * dy).sqrt() + rnd(x, y, 396) * 0.5;
    let drip = (x == 7 || x == 9) && (9..14).contains(&y);
    if r < 1.8 || drip {
        shade([1.0, 0.74, 0.28], 1.0)
    } else if r < 3.6 {
        shade([0.84, 0.48, 0.12], 0.9 + rnd(x, y, 397) * 0.2)
    } else if r < 4.6 {
        shade([0.25, 0.14, 0.11], 1.0)
    } else {
        mangrove_side(x, y)
    }
}

fn waterfall(x: u32, y: u32) -> Rgba {
    // Long streaks that tile downwards; the shader makes them fall.
    let streak = value_noise(x, y / 8, 2, 431) * 0.6 + rnd(x, y / 4, 432) * 0.4;
    let foam = streak > 0.62;
    let c = if foam { [0.90, 0.96, 1.0] } else { [0.48, 0.70, 0.94] };
    let c = shade(c, 0.92 + rnd(x, y, 433) * 0.1);
    [c[0], c[1], c[2], if foam { 0.9 } else { 0.66 }]
}

// --- what was left behind -----------------------------------------------------------

fn old_brick(x: u32, y: u32) -> Rgba {
    // Big dressed stones, worn round at the edges, with moss in the joints.
    let row = y / 8;
    let off = (x + row * 8) % 16;
    let (fx, fy) = (off % 16, y % 8);
    let joint = fy == 7 || fx == 15;
    let moss = value_noise(x, y, 4, 441) + if joint { 0.16 } else { 0.0 };
    if moss > 0.84 {
        return pal(&[0x4F5F38, 0x5F7043, 0x708250], rnd(x, y, 442));
    }
    if joint {
        return hex(0x5E584D);
    }
    let lift = if fy == 0 || fx == 0 { 0.3 } else if fy == 6 || fx == 14 { -0.3 } else { 0.0 };
    pal(&[0x7A7263, 0x887F6F, 0x968C7B, 0xA49A88, 0xB1A896], 0.22 + rnd(row, 3, 443) * 0.2 + patches(x, y, 444) * 0.4 + lift)
}

/// Glossy amber filling the seams of a wall.
fn sealed(x: u32, y: u32, base: Rgba, seam: bool) -> Rgba {
    if seam { pal(&[0x64492F, 0x735434, 0x86623B], patches(x, y, 451)) } else { shade([base[0], base[1], base[2]], 0.94) }
}

fn sealed_bricks(x: u32, y: u32) -> Rgba {
    let off = if (y / 4).is_multiple_of(2) { 0 } else { 4 };
    sealed(x, y, bricks(x, y), y % 4 == 3 || (x + off) % 8 == 7)
}

fn sealed_planks(x: u32, y: u32) -> Rgba {
    sealed(x, y, planks(x, y), y % 4 == 3)
}

fn relic_cable(x: u32, y: u32) -> Rgba {
    let lay = (x + y) % 4;
    shade([0.50, 0.50, 0.52], [0.6, 0.85, 1.1, 0.85][lay as usize])
}

fn chest_side(x: u32, y: u32) -> Rgba {
    let band = x == 2 || x == 13;
    if (6..10).contains(&x) && (4..9).contains(&y) {
        // The latch.
        return if (7..9).contains(&x) && y == 7 { shade(DARK, 1.0) } else { shade(COPPER, 1.05) };
    }
    if edge(x, y) || y == 6 {
        return shade([0.34, 0.22, 0.13], 1.0);
    }
    if band {
        return shade(COPPER, 0.85);
    }
    stained(x, y, [0.62, 0.42, 0.24])
}

fn chest_top(x: u32, y: u32) -> Rgba {
    if edge(x, y) {
        return shade([0.34, 0.22, 0.13], 1.0);
    }
    if x == 2 || x == 13 {
        return shade(COPPER, 0.85);
    }
    stained(x, y, [0.66, 0.45, 0.26])
}

// --- machine parts -----------------------------------------------------------------

fn wooden(x: u32, y: u32, base: [f32; 3], salt: u32) -> Rgba {
    shade(base, 0.8 + value_noise(x, y, 2, salt) * 0.3)
}

fn shaft(x: u32, y: u32) -> Rgba {
    // Turned wood with copper collars.
    if y.is_multiple_of(8) { shade(COPPER, 0.95) } else { wooden(x, y, [0.62, 0.44, 0.27], 461) }
}

fn gear(x: u32, y: u32) -> Rgba {
    if (x + y).is_multiple_of(4) { shade([0.40, 0.27, 0.16], 1.0) } else { wooden(x, y, [0.70, 0.51, 0.31], 465) }
}

fn water_wheel(x: u32, y: u32) -> Rgba {
    let wet = y > 10;
    let c = wooden(x, y, [0.50, 0.36, 0.23], 469);
    if wet { shade([c[0], c[1], c[2]], 0.8) } else { c }
}

fn plate(x: u32, y: u32, metal: [f32; 3], salt: u32) -> Rgba {
    let brushed = value_noise(x / 4, y, 2, salt) * 0.14;
    if edge(x, y) {
        shade(metal, if x == 0 || y == 0 { 1.12 } else { 0.66 })
    } else if rivet(x, y) {
        shade(metal, 1.25)
    } else {
        shade(metal, 0.86 + brushed)
    }
}

fn copper_plate(x: u32, y: u32) -> Rgba {
    let c = plate(x, y, COPPER, 471);
    // A little green in the corners.
    if value_noise(x, y, 8, 472) > 0.7 { shade(mix([c[0], c[1], c[2]], PATINA, 0.45), 1.0) } else { c }
}

fn blades(x: u32, y: u32) -> Rgba {
    let r = dist(x, y);
    if r > 6.6 {
        return copper_plate(x, y);
    }
    if r < 1.7 {
        return shade(IRON, 1.15);
    }
    let a = (y as f32 - 7.5).atan2(x as f32 - 7.5) + r * 0.16;
    let k = (a / std::f32::consts::TAU * 5.0).rem_euclid(1.0);
    if k < 0.5 { shade(COPPER, 0.75 + k * 0.7) } else { shade([0.09, 0.12, 0.16], 1.0) }
}

fn motor_side(x: u32, y: u32) -> Rgba {
    // Copper windings between iron ends.
    if !(3..13).contains(&y) {
        return plate(x, y, IRON, 481);
    }
    if x == 0 || x == 15 {
        return shade(IRON, 0.7);
    }
    let k = [0.62, 1.0, 1.18, 0.85][(x % 4) as usize];
    shade(COPPER, k)
}

fn motor_top(x: u32, y: u32) -> Rgba {
    let r = dist(x, y);
    if r < 2.3 {
        shade([0.62, 0.44, 0.27], 1.0)
    } else if r < 3.4 {
        shade(DARK, 1.0)
    } else if (5.0..6.0).contains(&r) {
        shade(COPPER, 0.95)
    } else {
        plate(x, y, IRON, 483)
    }
}

fn wire(x: u32, y: u32) -> Rgba {
    shade(COPPER, if (x + y).is_multiple_of(3) { 0.72 } else { 1.05 })
}

fn switch(x: u32, y: u32, on: bool) -> Rgba {
    // The lever's face shows the middle rows; the base the bottom ones.
    if y < 12 {
        if on { shade([0.45, 0.90, 0.40], 0.9 + rnd(x, y, 485) * 0.1) } else { shade([0.78, 0.24, 0.18], 0.9 + rnd(x, y, 486) * 0.1) }
    } else {
        shade(IRON, 0.8 + rnd(x, y, 487) * 0.1)
    }
}

fn switch_off(x: u32, y: u32) -> Rgba {
    switch(x, y, false)
}

fn switch_on(x: u32, y: u32) -> Rgba {
    switch(x, y, true)
}

fn pipe(x: u32, y: u32) -> Rgba {
    // An open end, seen from every side.
    let r = dist(x, y);
    if r < 3.6 {
        shade([0.07, 0.09, 0.12], 1.0 + (x as f32 - y as f32) * 0.02)
    } else if r < 5.2 {
        shade(COPPER, if x + y < 15 { 1.2 } else { 0.75 })
    } else {
        plate(x, y, mix(COPPER, PATINA, 0.2), 491)
    }
}

fn valve(x: u32, y: u32, open: bool) -> Rgba {
    let r = dist(x, y);
    let spoke = if open { x == 7 || x == 8 } else { y == 7 || y == 8 };
    let color = if open { [0.36, 0.72, 0.40] } else { [0.80, 0.26, 0.20] };
    if (4.2..5.8).contains(&r) || (spoke && r < 5.0) {
        shade(color, if x + y < 15 { 1.1 } else { 0.8 })
    } else {
        plate(x, y, mix(COPPER, PATINA, 0.2), 491)
    }
}

fn valve_shut(x: u32, y: u32) -> Rgba {
    valve(x, y, false)
}

fn valve_open(x: u32, y: u32) -> Rgba {
    valve(x, y, true)
}

fn float(x: u32, y: u32) -> Rgba {
    if y % 6 < 2 { shade([0.92, 0.90, 0.84], 0.95) } else { shade([0.84, 0.32, 0.20], 0.88 + rnd(x, y, 495) * 0.15) }
}

fn electric_lamp(x: u32, y: u32) -> Rgba {
    if edge(x, y) || x == 8 || y == 8 { shade(COPPER, 0.6) } else { shade([0.42, 0.43, 0.40], 0.9 + value_noise(x, y, 4, 497) * 0.2) }
}

fn dial(x: u32, y: u32, lamp: [f32; 3]) -> Rgba {
    if (3..13).contains(&x) && (3..10).contains(&y) {
        let frame = x == 3 || x == 12 || y == 3 || y == 9;
        return if frame { shade(IRON, 0.8) } else { shade(DARK, 0.9) };
    }
    if (6..10).contains(&x) && (11..14).contains(&y) {
        return shade(lamp, 1.0);
    }
    copper_plate(x, y)
}

fn lift_control(x: u32, y: u32) -> Rgba {
    // Two arrows, up and down.
    let up = (5..7).contains(&y) && x.abs_diff(6) < y - 4;
    let up = up || (x == 6 && y == 7);
    let down = (6..8).contains(&y) && x.abs_diff(9) < 9 - y;
    let down = down || (x == 9 && y == 5);
    if up || down { shade([1.0, 0.86, 0.46], 1.0) } else { dial(x, y, [0.95, 0.72, 0.30]) }
}

fn drain_control(x: u32, y: u32) -> Rgba {
    let wave = y == 6 + (x / 2 % 2) && (4..12).contains(&x);
    if wave { shade([0.45, 0.80, 1.0], 1.0) } else { dial(x, y, [0.86, 0.24, 0.18]) }
}

fn winch(x: u32, y: u32) -> Rgba {
    if (3..13).contains(&y) && (2..14).contains(&x) { relic_cable(x, y * 2) } else { plate(x, y, IRON, 501) }
}

fn drain_gate(x: u32, y: u32) -> Rgba {
    let rib = x % 8 < 2 || y % 8 < 2;
    let rust = value_noise(x, y, 4, 505);
    let c = mix([0.34, 0.38, 0.42], [0.50, 0.30, 0.20], if rust > 0.6 { 0.6 } else { 0.1 });
    shade(c, if rib { 1.15 } else { 0.72 } + rnd(x, y, 506) * 0.08)
}

fn rope(x: u32, y: u32) -> Rgba {
    shade([0.74, 0.60, 0.38], [0.65, 0.9, 1.1, 0.9][((x + y) % 4) as usize])
}

// --- items -----------------------------------------------------------------------------

/// A rounded lump with a dark outline.
fn lump(x: u32, y: u32, rx: f32, ry: f32, rough: f32, salt: u32, color: impl Fn(u32, u32) -> Rgba) -> Rgba {
    let inside = |x: i32, y: i32| {
        let (dx, dy) = ((x as f32 - 7.5) / rx, (y as f32 - 8.0) / ry);
        let k = 1.0 + (rnd((x & 15) as u32, (y & 15) as u32, salt) - 0.5) * rough;
        dx * dx + dy * dy < k
    };
    let (xi, yi) = (x as i32, y as i32);
    if inside(xi, yi) {
        color(x, y)
    } else if [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(a, b)| inside(xi + a, yi + b)) {
        [0.10, 0.07, 0.06, 1.0]
    } else {
        CLEAR
    }
}

fn lit(x: u32, y: u32) -> f32 {
    if x + y < 13 { 1.2 } else { 0.85 }
}

fn copper(x: u32, y: u32) -> Rgba {
    lump(x, y, 5.6, 4.6, 0.4, 511, |x, y| shade(if rnd(x, y, 512) > 0.85 { PATINA } else { COPPER }, lit(x, y)))
}

fn iron(x: u32, y: u32) -> Rgba {
    lump(x, y, 5.4, 4.8, 0.4, 515, |x, y| shade(mix(IRON, [0.72, 0.52, 0.42], rnd(x, y, 516) * 0.5), lit(x, y)))
}

fn resin(x: u32, y: u32) -> Rgba {
    lump(x, y, 4.4, 5.2, 0.1, 519, |x, y| {
        if x + y < 11 { shade([1.0, 0.90, 0.58], 1.0) } else { shade([0.92, 0.55, 0.14], lit(x, y)) }
    })
}

fn fruit(x: u32, y: u32) -> Rgba {
    if (7..9).contains(&x) && (1..4).contains(&y) {
        return shade([0.36, 0.24, 0.13], 1.0);
    }
    if (9..12).contains(&x) && y == 2 {
        return shade([0.36, 0.62, 0.24], 1.0);
    }
    lump(x, y, 5.0, 4.6, 0.0, 523, |x, y| shade([0.96, 0.56, 0.20], lit(x, y)))
}

fn shellfish(x: u32, y: u32) -> Rgba {
    lump(x, y, 6.0, 4.4, 0.0, 527, |x, y| {
        let rib = (x as i32 - 7).unsigned_abs().is_multiple_of(2);
        shade([0.42, 0.40, 0.56], if rib { 1.25 } else { 0.85 } * if y > 10 { 0.8 } else { 1.0 })
    })
}

pub(super) const GENERATORS: &[(&str, Painter)] = &[
    ("black_stone", black_stone),
    ("copper_ore", copper_ore),
    ("iron_ore", iron_ore),
    ("lodestone", lodestone),
    ("resin_knot", resin_knot),
    ("waterfall", waterfall),
    ("old_brick", old_brick),
    ("relic_cable", relic_cable),
    ("sealed_bricks", sealed_bricks),
    ("sealed_planks", sealed_planks),
    ("chest_side", chest_side),
    ("chest_top", chest_top),
    ("shaft", shaft),
    ("gear", gear),
    ("water_wheel", water_wheel),
    ("copper_plate", copper_plate),
    ("blades", blades),
    ("motor_side", motor_side),
    ("motor_top", motor_top),
    ("wire", wire),
    ("switch_off", switch_off),
    ("switch_on", switch_on),
    ("pipe", pipe),
    ("valve_shut", valve_shut),
    ("valve_open", valve_open),
    ("float", float),
    ("electric_lamp", electric_lamp),
    ("lift_control", lift_control),
    ("drain_control", drain_control),
    ("winch", winch),
    ("drain_gate", drain_gate),
    ("rope", rope),
    ("copper", copper),
    ("iron", iron),
    ("resin", resin),
    ("fruit", fruit),
    ("shellfish", shellfish),
];
