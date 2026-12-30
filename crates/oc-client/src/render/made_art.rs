//! Textures of what people make, dig up and eat. Small parts are cut from
//! their texture by where they sit in the block, so a door or a bellows is
//! drawn here as it looks from the side.

use super::nature_art::{cells, cobblestone, hex, pal, patches, picture, planks, stone, streaks};
use super::textures::{Rgba, rnd, shade, value_noise};

type Painter = fn(u32, u32) -> Rgba;

const CLEAR: Rgba = [0.0; 4];
const OUTLINE: Rgba = [0.10, 0.07, 0.06, 1.0];
const IRON: [f32; 3] = [0.60, 0.61, 0.64];
const HARDWOOD: [f32; 3] = [0.49, 0.335, 0.235];
const DARK: [f32; 3] = [0.17, 0.18, 0.21];
const FRAME: [f32; 3] = [0.34, 0.22, 0.13];

fn edge(x: u32, y: u32) -> bool {
    x == 0 || y == 0 || x == 15 || y == 15
}

fn mix(a: [f32; 3], b: [f32; 3], k: f32) -> [f32; 3] {
    std::array::from_fn(|i| a[i] + (b[i] - a[i]) * k)
}

// --- in the ground ---------------------------------------------------------------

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

fn iron_ore(x: u32, y: u32) -> Rgba {
    ore(x, y, stone(x, y), 365, &[0x94694F, 0xB88A6C, 0xD9B196])
}

/// Red metal, gone green round its edges.
fn copper_ore(x: u32, y: u32) -> Rgba {
    ore(x, y, stone(x, y), 371, &[0x4F8570, 0xB8643C, 0xE0905E])
}

/// Dark rock with fire in its cracks.
fn emberstone(x: u32, y: u32) -> Rgba {
    let (id, mid, _) = cells(x, y, 3, 741);
    match mid {
        m if m < 0.10 => hex(if rnd(x, y, 742) > 0.6 { 0xC9793A } else { 0xA9552A }),
        m if m < 0.22 => hex(0x7E3A22),
        m if m < 0.32 => hex(0x59302A),
        _ => pal(&[0x35292A, 0x423132, 0x50393A], rnd(id, 0, 743) * 0.4 + patches(x, y, 744) * 0.6),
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

// --- building ----------------------------------------------------------------------

/// Big dressed stones: (in a joint, light on its upper edge and shade below).
pub(super) fn dressed(x: u32, y: u32) -> (bool, f32) {
    let row = y / 8;
    let (fx, fy) = ((x + row * 8) % 16, y % 8);
    let lift = if fy == 0 || fx == 0 { 0.3 } else if fy == 6 || fx == 14 { -0.3 } else { 0.0 };
    (fy == 7 || fx == 15, lift)
}

fn stone_bricks(x: u32, y: u32) -> Rgba {
    let (joint, lift) = dressed(x, y);
    if joint {
        return hex(0x5A5C5E);
    }
    pal(&[0x6F7173, 0x7B7D7E, 0x878989, 0x939594, 0x9FA1A0], 0.3 + streaks(x, y, 4, 445) * 0.35 + lift)
}

fn old_brick(x: u32, y: u32) -> Rgba {
    // Worn round at the edges, with moss in the joints.
    let (joint, lift) = dressed(x, y);
    let moss = value_noise(x, y, 4, 441) + if joint { 0.16 } else { 0.0 };
    if moss > 0.84 {
        return pal(&[0x4F5F38, 0x5F7043, 0x708250], rnd(x, y, 442));
    }
    if joint {
        return hex(0x5E584D);
    }
    pal(&[0x7A7263, 0x887F6F, 0x968C7B, 0xA49A88, 0xB1A896], 0.22 + rnd(y / 8, 3, 443) * 0.2 + patches(x, y, 444) * 0.4 + lift)
}

fn wool(x: u32, y: u32) -> Rgba {
    pal(&[0xD8D3C6, 0xE2DED2, 0xEBE8DE, 0xF3F1EA], patches(x, y, 447))
}

fn rope(x: u32, y: u32) -> Rgba {
    shade([0.74, 0.60, 0.38], [0.65, 0.9, 1.1, 0.9][((x + y) % 4) as usize])
}

/// Upright boards in a frame, with the handle on the right.
fn door(x: u32, y: u32, upper: bool) -> Rgba {
    let c = planks(y, x);
    let rail = if upper { y < 2 || (9..11).contains(&y) } else { y > 13 || (3..5).contains(&y) };
    if (12..14).contains(&x) && !upper && y < 2 {
        return shade(IRON, if x == 12 { 1.1 } else { 0.8 });
    }
    if upper && (3..9).contains(&y) && (3..13).contains(&x) && !(7..9).contains(&x) {
        // Two small panes.
        let rim = y == 3 || y == 8 || matches!(x, 3 | 6 | 9 | 12);
        return if rim { shade(FRAME, 1.1) } else { pal(&[0x9CC3CF, 0xB4D6DE, 0xCBE6EA], (x + y) as f32 % 5.0 / 5.0) };
    }
    if x == 0 || x == 15 || rail { shade([c[0], c[1], c[2]], 0.72) } else { shade([c[0], c[1], c[2]], 0.95) }
}

fn door_lower(x: u32, y: u32) -> Rgba {
    door(x, y, false)
}

fn door_upper(x: u32, y: u32) -> Rgba {
    door(x, y, true)
}

fn water_wheel(x: u32, y: u32) -> Rgba {
    pal(&[0x5C422A, 0x6E5134, 0x7F603F, 0x8F6F4B], streaks(x, y, 5, 469))
}

// --- things you use ------------------------------------------------------------------

fn chest_board(x: u32, y: u32) -> Rgba {
    if edge(x, y) {
        return shade(FRAME, 1.0);
    }
    if x == 2 || x == 13 {
        return shade(IRON, 0.7 + rnd(x, y, 471) * 0.12);
    }
    let c = planks(x, y);
    shade([c[0], c[1], c[2]], 0.88)
}

fn chest_top(x: u32, y: u32) -> Rgba {
    chest_board(x, y)
}

fn chest_side(x: u32, y: u32) -> Rgba {
    if y == 6 { shade(FRAME, 0.85) } else { chest_board(x, y) }
}

fn chest_front(x: u32, y: u32) -> Rgba {
    if (6..10).contains(&x) && (4..9).contains(&y) {
        // The latch.
        return if (7..9).contains(&x) && y == 7 { shade(DARK, 1.0) } else { shade(IRON, if y == 4 { 1.25 } else { 1.0 }) };
    }
    chest_side(x, y)
}

fn furnace_top(x: u32, y: u32) -> Rgba {
    if edge(x, y) {
        let c = cobblestone(x, y);
        return shade([c[0], c[1], c[2]], 0.7);
    }
    cobblestone(x, y)
}

fn furnace_side(x: u32, y: u32) -> Rgba {
    let c = cobblestone(x, y);
    if y == 0 || y == 15 { shade([c[0], c[1], c[2]], 0.7) } else { c }
}

/// A mouth with an arch of iron over it.
fn furnace(x: u32, y: u32, lit: bool) -> Rgba {
    let (dx, top) = ((x as f32 - 7.5).abs(), 7 + ((x as f32 - 7.5).abs() > 3.6) as u32);
    if dx > 5.0 || y + 1 < top || y > 13 {
        return furnace_side(x, y);
    }
    if y + 1 == top || dx > 4.0 {
        return shade(IRON, 0.62);
    }
    if !lit {
        return pal(&[0x17171A, 0x1E1D20, 0x28272A], (y - 6) as f32 / 9.0);
    }
    let flame = 13.5 - y as f32 - value_noise(x, y, 2, 475) * 2.0;
    pal(&[0xFFF2B0, 0xFFD25E, 0xF79A35, 0xD55C22, 0x7A2A16], flame / 7.0 + dx * 0.06)
}

fn furnace_front(x: u32, y: u32) -> Rgba {
    furnace(x, y, false)
}

fn furnace_lit(x: u32, y: u32) -> Rgba {
    furnace(x, y, true)
}

/// From the side: a board, a pleated bag up to `top` rows from the bottom,
/// a board and its handle; the nozzle where nothing else reaches.
fn bellows_at(x: u32, y: u32, bag: u32) -> Rgba {
    let h = 15 - y;
    if h < 2 || (bag..bag + 3).contains(&h) {
        return planks(x, y);
    }
    if !(2..14).contains(&x) {
        return shade(IRON, 0.75);
    }
    let fold = (h - 2).is_multiple_of(3);
    pal(&[0x5A3423, 0x74452F, 0x87543A, 0x986346], if fold { 0.0 } else { 0.35 + patches(x, y, 477) * 0.5 })
}

fn bellows(x: u32, y: u32) -> Rgba {
    bellows_at(x, y, 11)
}

fn bellows_down(x: u32, y: u32) -> Rgba {
    bellows_at(x, y, 5)
}

fn bellows_top(x: u32, y: u32) -> Rgba {
    let stud = matches!(x, 2 | 13) && matches!(y, 2 | 13);
    if stud { shade(IRON, 1.1) } else { planks(x, y) }
}

// --- items ------------------------------------------------------------------------------

/// A shape with a dark outline.
fn outlined(x: u32, y: u32, inside: impl Fn(i32, i32) -> bool, color: impl Fn(u32, u32) -> Rgba) -> Rgba {
    let (xi, yi) = (x as i32, y as i32);
    if inside(xi, yi) {
        color(x, y)
    } else if [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(a, b)| inside(xi + a, yi + b)) {
        OUTLINE
    } else {
        CLEAR
    }
}

/// A rounded lump.
fn lump(x: u32, y: u32, rx: f32, ry: f32, rough: f32, salt: u32, color: impl Fn(u32, u32) -> Rgba) -> Rgba {
    let inside = |x: i32, y: i32| {
        let (dx, dy) = ((x as f32 - 7.5) / rx, (y as f32 - 8.0) / ry);
        let k = 1.0 + (rnd((x & 15) as u32, (y & 15) as u32, salt) - 0.5) * rough;
        dx * dx + dy * dy < k
    };
    outlined(x, y, inside, color)
}

fn lit(x: u32, y: u32) -> f32 {
    if x + y < 13 { 1.2 } else { 0.85 }
}

/// Brighter towards the top left, 0 to 1.
fn slope(x: u32, y: u32) -> f32 {
    1.0 - (x + y) as f32 / 30.0
}

fn raw_iron(x: u32, y: u32) -> Rgba {
    lump(x, y, 5.4, 4.8, 0.4, 515, |x, y| shade(mix(IRON, [0.72, 0.52, 0.42], rnd(x, y, 516) * 0.7), lit(x, y)))
}

fn raw_copper(x: u32, y: u32) -> Rgba {
    lump(x, y, 5.4, 4.8, 0.4, 751, |x, y| shade(if rnd(x, y, 752) > 0.78 { [0.42, 0.62, 0.52] } else { [0.78, 0.45, 0.29] }, lit(x, y)))
}

fn copper(x: u32, y: u32) -> Rgba {
    ingot(x, y, [0xF0B48C, 0xD4895C, 0xA8623E, 0x4C2A1C])
}

/// A few crystals grown together.
fn sulfur(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "       kk", "      kaak", "      kabk", "   kk kabkkk", "  kaakabbkaak", "  kabkabbkabk", "  kabbabbabbk", "  kabbabcabck", "   kabbbcbck", "   kabbccbck", "    kbbccck", "     kkkkk", "", "",
    ];
    picture(&rows, &[(b'k', 0x5E5222), (b'a', 0xF5EBA0), (b'b', 0xDFCB62), (b'c', 0xB59E40)], x, y)
}

/// A drop of it, with the light coming through.
fn resin(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "       k", "      kbk", "      kbk", "     kabbk", "    kaabbbk", "    kabbbbk", "   kabbbbbck", "   kabbbbcck", "   kbbbbcdck", "   kbbccdack", "    kbccack", "     kkkkk", "", "",
    ];
    picture(&rows, &[(b'k', 0x5A3312), (b'a', 0xFBE3A0), (b'b', 0xE9A644), (b'c', 0xC47A28), (b'd', 0xE9A644)], x, y)
}

fn charcoal(x: u32, y: u32) -> Rgba {
    let inside = |x: i32, y: i32| (4..12).contains(&(x + (y - 8) / 3)) && (4..13).contains(&y);
    outlined(x, y, inside, |x, y| pal(&[0x221C19, 0x302824, 0x40362F, 0x54483F], rnd(x, y / 3, 517) * 0.6 + slope(x, y) * 0.4))
}

/// A flake struck off a bigger stone: dark glass with a pale chalky rind.
fn flint(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "         kk", "       kkddk", "      kbbaddk", "     kbcbaadk", "    kbccbbaadk", "    kbcccbbaadk", "   kwbbccbbaadk", "   kwwbbbbbaadk", "   kpwwbbaaaadk",
        "    kpwwwaaddk", "     kkppwddk", "       kkkkk", "", "",
    ];
    picture(&rows, &[(b'k', 0x16181C), (b'd', 0x25292F), (b'a', 0x343A43), (b'b', 0x465059), (b'c', 0x66727C), (b'w', 0xC9C2B2), (b'p', 0xA79F8E)], x, y)
}

const INGOT: [&str; 16] = [
    "", "", "", "", "", "       kkkkk", "    kkkaaaakk", "  kkaaaaaabbck", " kaaaaaabbbcck", " kkaabbbbccckk", " kbkkbbccckk", " kbbbkkckk", "  kkbbbck", "    kkkk", "", "",
];

fn ingot(x: u32, y: u32, [a, b, c, k]: [u32; 4]) -> Rgba {
    picture(&INGOT, &[(b'a', a), (b'b', b), (b'c', c), (b'k', k)], x, y)
}

fn iron(x: u32, y: u32) -> Rgba {
    ingot(x, y, [0xE4E2DD, 0xC2C0BC, 0x96948F, 0x494845])
}

fn steel(x: u32, y: u32) -> Rgba {
    ingot(x, y, [0xB4C3D3, 0x8496AB, 0x5D6D82, 0x2A323E])
}

fn brick(x: u32, y: u32) -> Rgba {
    ingot(x, y, [0xC07A66, 0xA45F4C, 0x82463A, 0x46241D])
}

fn leather(x: u32, y: u32) -> Rgba {
    let inside = |x: i32, y: i32| {
        let (dx, dy) = ((x as f32 - 7.5).abs(), y as f32 - 7.5);
        // A hide: broad, with four stubs of legs.
        dx < 4.6 && dy.abs() < 5.0 || dx < 6.4 && (3.0..5.6).contains(&dy.abs())
    };
    outlined(x, y, inside, |x, y| pal(&[0x8A5232, 0x9C6240, 0xAD724D, 0xBD835C], slope(x, y) * 0.6 + patches(x, y, 521) * 0.4))
}

fn cloth(x: u32, y: u32) -> Rgba {
    // Folded, with a red thread along the hem.
    let inside = |x: i32, y: i32| (2..14).contains(&x) && (4..13).contains(&y);
    outlined(x, y, inside, |x, y| match y {
        7 | 10 => hex(0xB9B09C),
        11 => hex(0xB4513F),
        _ => pal(&[0xD9D2C0, 0xE6E0D1, 0xF1EDE2], slope(x, y)),
    })
}

fn wheat(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "   b  a  b", "  bab bab bab", "  aba aba aba", "  bab bab bab", "  aba aba aba", "   b b a b b", "    b a a b", "    sb a bs", "     rrrrr", "     rrrrr", "     s s s",
        "    s s s s", "    s  s  s", "   s   s   s", "",
    ];
    picture(&rows, &[(b'a', 0xEFD27A), (b'b', 0xD2A845), (b's', 0xB59442), (b'r', 0x8C5E34)], x, y)
}

fn wheat_seeds(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "     ab", "     bc   ab", "          bc", "  ab   ab", "  bc   bc   ab", "            bc", "    ab   ab", "    bc   bc", "           ab", "      ab   bc", "      bc", "", "",
    ];
    picture(&rows, &[(b'a', 0xD8C67E), (b'b', 0xA9B05A), (b'c', 0x6F7A3A)], x, y)
}

fn carrot(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "           g g", "          gGg g", "           GGg", "        kkGGgg", "       kaabG g", "      kaabbk", "      kabbck", "     kaabck", "    kaabbk", "    kabck", "   kabck", "  kabbk", "  kbck", " kbk", " kk",
    ];
    picture(&rows, &[(b'a', 0xF7A24C), (b'b', 0xE8832E), (b'c', 0xBF6420), (b'k', 0x5F2D12), (b'g', 0x7FAE4E), (b'G', 0x4E7B34)], x, y)
}

fn potato(x: u32, y: u32) -> Rgba {
    lump(x, y, 5.6, 4.4, 0.1, 525, |x, y| {
        let eye = matches!((x, y), (5, 7) | (9, 6) | (10, 10) | (7, 10));
        if eye { hex(0x7F6235) } else { pal(&[0xA98549, 0xBE9A5A, 0xD0AE6C, 0xDFC184], slope(x, y) * 0.9 + rnd(x, y, 526) * 0.1) }
    })
}

fn baked_potato(x: u32, y: u32) -> Rgba {
    lump(x, y, 5.6, 4.4, 0.1, 525, |x, y| {
        let split = (4..12).contains(&x) && (6..9).contains(&y);
        if split { pal(&[0xF0CE66, 0xF8E08C, 0xFFF0B4], slope(x, y)) } else { pal(&[0x6E4420, 0x87572B, 0xA06C38], slope(x, y)) }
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

fn bread(x: u32, y: u32) -> Rgba {
    let inside = |x: i32, y: i32| {
        let (dx, dy) = ((x as f32 - 7.5) / 6.6, (y as f32 - 8.5) / if y < 9 { 4.6 } else { 3.4 });
        dx.powi(4) + dy.powi(2) < 1.0
    };
    outlined(x, y, inside, |x, y| {
        let slash = y < 9 && (x + y) % 4 == 1;
        if slash { hex(0xEBCB8E) } else { pal(&[0x8F5A28, 0xAA7236, 0xC48B48, 0xD6A35E], 1.25 - y as f32 / 11.0) }
    })
}

fn egg(x: u32, y: u32) -> Rgba {
    let inside = |x: i32, y: i32| {
        let (dx, dy) = ((x as f32 - 7.5) / if y < 8 { 3.6 } else { 4.2 }, (y as f32 - 8.5) / if y < 9 { 5.8 } else { 4.4 });
        dx * dx + dy * dy < 1.0
    };
    outlined(x, y, inside, |x, y| pal(&[0xC9AE8C, 0xDCC5A6, 0xEBD9BF, 0xF6EADA], slope(x, y) * 1.1))
}

fn fried_egg(x: u32, y: u32) -> Rgba {
    lump(x, y, 6.2, 5.2, 0.25, 527, |x, y| {
        let (dx, dy) = (x as f32 - 7.0, y as f32 - 7.5);
        let r = (dx * dx + dy * dy).sqrt();
        if r < 2.4 { hex(if x + y < 13 { 0xFFD567 } else { 0xF3AE33 }) } else { pal(&[0xDDD6C8, 0xF1EDE4, 0xFBFAF6], slope(x, y) * 1.2) }
    })
}

/// A cut of meat with a rim of fat.
fn cut(x: u32, y: u32, meat: [u32; 3], fat: u32, bone: bool) -> Rgba {
    if bone && matches!((x, y), (12, 2) | (13, 2) | (13, 3) | (12, 3) | (11, 4) | (14, 3) | (13, 1)) {
        return hex(0xEFE8D8);
    }
    let inside = |x: i32, y: i32| {
        let (u, v) = ((x + y) as f32 * 0.5 - 7.5, (x - y) as f32 * 0.5);
        (u / 4.4).powi(2) + (v / 5.6).powi(2) < 1.0
    };
    outlined(x, y, inside, |x, y| {
        let (xi, yi) = (x as i32, y as i32);
        let rim = !inside(xi - 1, yi - 1) || !inside(xi, yi - 1);
        let vein = (x * 2 + y) % 9 == 3 && rnd(x, y, 531) > 0.35;
        if rim || vein { hex(fat) } else { pal(&meat, slope(x, y) * 0.8 + rnd(x, y, 532) * 0.2) }
    })
}

/// A leg of something small.
fn leg(x: u32, y: u32, meat: [u32; 3]) -> Rgba {
    let bone = (1..5).contains(&x) && (11..15).contains(&y) && (x + y == 15 || x + y == 16 || matches!((x, y), (1, 13) | (2, 14)));
    if bone {
        return hex(0xF0EADB);
    }
    let inside = |x: i32, y: i32| {
        let (dx, dy) = (x as f32 - 9.0, y as f32 - 6.5);
        dx * dx + dy * dy < 20.0 || (x + y - 15).abs() < 2 && (4..8).contains(&x)
    };
    outlined(x, y, inside, |x, y| pal(&meat, slope(x, y) * 0.9 + rnd(x, y, 535) * 0.15))
}

fn beef(x: u32, y: u32) -> Rgba {
    cut(x, y, [0x9A2C2A, 0xB73B35, 0xCB5048], 0xEBC7B8, false)
}

fn steak(x: u32, y: u32) -> Rgba {
    cut(x, y, [0x4E2B1B, 0x653A25, 0x7C4B30], 0xA57850, false)
}

fn pork(x: u32, y: u32) -> Rgba {
    cut(x, y, [0xD07A78, 0xE29390, 0xEFADA7], 0xF8DCD2, false)
}

fn cooked_pork(x: u32, y: u32) -> Rgba {
    cut(x, y, [0x9C6233, 0xB67A44, 0xCB9259], 0xE6BE88, false)
}

fn mutton(x: u32, y: u32) -> Rgba {
    cut(x, y, [0xA63F43, 0xBF5455, 0xD16D69], 0xF0D2C5, true)
}

fn cooked_mutton(x: u32, y: u32) -> Rgba {
    cut(x, y, [0x6B3E22, 0x84502E, 0x9B643D], 0xC39867, true)
}

fn chicken(x: u32, y: u32) -> Rgba {
    leg(x, y, [0xDDA08C, 0xEBB8A2, 0xF6D2BF])
}

fn cooked_chicken(x: u32, y: u32) -> Rgba {
    leg(x, y, [0xA0602A, 0xBE7A38, 0xD8974E])
}

fn door_icon(x: u32, y: u32) -> Rgba {
    if !(3..13).contains(&x) {
        return CLEAR;
    }
    let (u, v) = ((x - 3) * 16 / 10, y * 2);
    if x == 3 || x == 12 || y == 0 || y == 15 { shade(FRAME, 0.9) } else { door(u, v % 16, v < 16) }
}

/// Sailcloth, for balloons and parachutes: broad stripes, with a seam
/// between them.
fn sail(x: u32, y: u32) -> Rgba {
    let red = (x / 8).is_multiple_of(2);
    if x % 8 == 7 {
        return hex(if red { 0x7E3226 } else { 0xB9AF99 });
    }
    let t = patches(x, y, 541) * 0.8;
    if red { pal(&[0xA8463A, 0xB65345, 0xC46151], t) } else { pal(&[0xDCD5C4, 0xE7E1D3, 0xF1EDE2], t) }
}

fn parachute(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "     kkkkkk", "   kkrrwwrrkk", "  krrrwwwwrrrk", " krrrwwwwwwrrrk", " krrrwwwwwwrrrk", " kRRkWWkkWWkRRk", " kkk kk  kk kkk", "  h   h  h   h", "   h  h  h  h", "   h   hh   h", "    h  hh  h", "     h hh h", "      hhhh", "      kbbk", "       kk",
    ];
    picture(&rows, &[(b'r', 0xBC5748), (b'R', 0x99443A), (b'w', 0xEBE5D7), (b'W', 0xC9C1AE), (b'k', 0x3B2A20), (b'h', 0xA08150), (b'b', 0x7D5A35)], x, y)
}

fn balloon(x: u32, y: u32) -> Rgba {
    let rows = [
        "     kkkkkk", "   kkrwwrrwkk", "  krrwwrrwwrRk", "  krrwwrrwwrRk", " krrrwwrrwwrrRk", " krrrwwrrwwrrRk", "  krrwwrrwwrRk", "  kRrwwrrwwrRk", "   kRrwrrwrRk", "    kRwRRWRk", "     kkkkkk", "     h ff h", "     h    h", "     bbbbbb", "     dbdbdb", "     kkkkkk",
    ];
    let key = [(b'r', 0xBC5748), (b'R', 0x99443A), (b'w', 0xEBE5D7), (b'W', 0xC9C1AE), (b'k', 0x3B2A20), (b'h', 0xA08150), (b'b', 0xC39A55), (b'd', 0x9C763C), (b'f', 0xF6B04A)];
    picture(&rows, &key, x, y)
}

const BUCKET: [&str; 16] = [
    "", "     hhhhhh", "    h      h", "   h        h", "  kkkkkkkkkkkk", " kaiiiiiiiiiibk", " kkaabbbbbbcckk", "  kabbbbbbcck", "  kabbbbbbcck", "  kdddddddddk", "   kabbbbcck", "   kabbbbcck", "   kabbbbcck",
    "    kbbbcck", "     kkkkk", "",
];

fn pail(x: u32, y: u32, inside: u32) -> Rgba {
    let key = [(b'h', 0x7D5A35), (b'k', 0x494845), (b'a', 0xE4E2DD), (b'b', 0xC2C0BC), (b'c', 0x96948F), (b'd', 0x7F7D79), (b'i', inside)];
    picture(&BUCKET, &key, x, y)
}

fn bucket(x: u32, y: u32) -> Rgba {
    pail(x, y, 0x5E5C58)
}

fn water_bucket(x: u32, y: u32) -> Rgba {
    pail(x, y, if x % 5 == 1 { 0x8FC0DC } else { 0x4F8FBC })
}

// --- hides ---------------------------------------------------------------------------------

fn cow_hide(x: u32, y: u32) -> Rgba {
    // Broad brown patches on cream.
    if value_noise(x, y, 8, 551) * 0.75 + value_noise(x, y, 4, 552) * 0.25 > 0.47 {
        pal(&[0x54382A, 0x614233, 0x6E4D3C], patches(x, y, 553))
    } else {
        pal(&[0xD6CCBC, 0xE2DACC, 0xECE6DA], patches(x, y, 554))
    }
}

fn fox_hide(x: u32, y: u32) -> Rgba {
    pal(&[0xB8622E, 0xC87038, 0xD47E44], patches(x, y, 571))
}

fn goat_hide(x: u32, y: u32) -> Rgba {
    pal(&[0xBDB2A2, 0xCBC1B2, 0xD8CFC2], patches(x, y, 573))
}

fn horn(x: u32, y: u32) -> Rgba {
    if y % 4 == 3 { hex(0x5E5348) } else { pal(&[0x74685B, 0x82766A], patches(x, y, 575)) }
}

fn snail_skin(x: u32, y: u32) -> Rgba {
    pal(&[0xA9A07E, 0xB7AE8C, 0xC4BC9B], patches(x, y, 577))
}

fn snail_shell(x: u32, y: u32) -> Rgba {
    pal(&[0x8D5F86, 0x9C6D94, 0xAA7DA2], patches(x, y, 579))
}

fn shell_dark(x: u32, y: u32) -> Rgba {
    pal(&[0x67456B, 0x735078], patches(x, y, 581))
}

fn wing_blue(x: u32, y: u32) -> Rgba {
    pal(&[0x6C93C9, 0x82A8D8], patches(x, y, 583))
}

fn wing_gold(x: u32, y: u32) -> Rgba {
    pal(&[0xD9A441, 0xE6B85C], patches(x, y, 585))
}

fn cow_face(x: u32, y: u32) -> Rgba {
    pal(&[0x54382A, 0x614233, 0x6E4D3C], patches(x, y, 555))
}

fn pig_hide(x: u32, y: u32) -> Rgba {
    pal(&[0xD98F8C, 0xE39E9A, 0xEBACA6, 0xF1BAB3], patches(x, y, 557))
}

fn snout(x: u32, y: u32) -> Rgba {
    pal(&[0xC9736F, 0xD58380], patches(x, y, 559))
}

fn sheep_skin(x: u32, y: u32) -> Rgba {
    pal(&[0xB69A82, 0xC4A98F, 0xD0B79D], patches(x, y, 561))
}

fn feathers(x: u32, y: u32) -> Rgba {
    let row = y / 4;
    let tip = y % 4 == 3 && !(x + row * 2).is_multiple_of(4);
    if tip { hex(0xCFC9BD) } else { pal(&[0xE4DFD4, 0xEEEAE1, 0xF7F5EF], patches(x, y, 563)) }
}

fn beak(x: u32, y: u32) -> Rgba {
    pal(&[0xD99A32, 0xE9B04A], patches(x, y, 565))
}

fn comb(x: u32, y: u32) -> Rgba {
    pal(&[0xB23A32, 0xC84A40], patches(x, y, 567))
}

fn dark(x: u32, y: u32) -> Rgba {
    pal(&[0x1D1A19, 0x282423], patches(x, y, 569))
}

// --- the cannon --------------------------------------------------------------------

/// Dark steel, brushed along its length.
fn gunmetal(x: u32, y: u32) -> Rgba {
    pal(&[0x3B4047, 0x434951, 0x4B525B, 0x555D67], streaks(x, y, 5, 611) * 0.8 + 0.1)
}

/// Coarse undyed cloth.
fn canvas(x: u32, y: u32) -> Rgba {
    let weave = if (x + y).is_multiple_of(2) { 0.16 } else { 0.0 };
    pal(&[0xA8916A, 0xB49D75, 0xC0A981, 0xCBB58E], patches(x, y, 613) * 0.8 + weave)
}

/// Copper round a lit glass.
fn beacon(x: u32, y: u32) -> Rgba {
    let edge = (x as i32 - 7).min(8 - x as i32).abs().max(0);
    match y {
        0..=1 | 13..=15 => pal(&[0x8A4F32, 0xA8623E, 0xC47B52], streaks(x, y, 4, 617)),
        _ if x.is_multiple_of(5) => hex(0x9A5838),
        _ => pal(&[0x4E86A6, 0x6CA6C2, 0x93C6DA], 0.95 - edge as f32 * 0.09 + (rnd(x, y, 619) - 0.5) * 0.2),
    }
}

fn beacon_top(x: u32, y: u32) -> Rgba {
    match (x as f32 - 7.5).hypot(y as f32 - 7.5) {
        d if d < 2.6 => hex(0x93C6DA),
        d if d < 3.8 => hex(0x6CA6C2),
        _ => pal(&[0x8A4F32, 0xA8623E, 0xC47B52], patches(x, y, 621)),
    }
}

/// A small heap of black grains with yellow in it.
fn powder(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "", "", "       kk", "      kaak", "     kabsak", "    kabaabbk", "   kasbabbabk", "   kabbabsbbk", "  kabbsbabbabk", " kabsbbabbbsbbk", " kkbbbbbsbbbbkk", "   kkkkkkkkkk", "",
    ];
    picture(&rows, &[(b'k', 0x131315), (b'a', 0x55565B), (b'b', 0x37383C), (b's', 0xB59E40)], x, y)
}

/// Its barrel up on its carriage, from the side.
fn cannon(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "           kkk", "          kbaak", "         kbaabk", "        kbaacbk", "       kbaacckk", "      kbaacck", "     kbaacck", "    kbaacckk", "    kaacckwk", "    kcckwwwk", "    kkwwwwwwk",
        "    kwvvvvvwk", "   kwwwwwwwwwk", "   kkkkkkkkkkk", "",
    ];
    picture(&rows, &[(b'k', 0x1D1F24), (b'a', 0x7A838E), (b'b', 0x99A2AD), (b'c', 0x4B525B), (b'w', 0x8A5A3A), (b'v', 0x66402A)], x, y)
}

/// A full sack, tied at the neck.
fn cargo_bag(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "     kk  kk", "    kaakkbbk", "     kabbbk", "     krrrrk", "    kabbbbck", "   kaabbbbbck", "  kaabbbbbbbck", "  kabbbbbbbbck", "  krrrrrrrrrrk", "  kabbbbbbbbck", "  kabbbbbbbcck", "  kbbbbbbbbcck", "   kbbbbbccck", "    kkkkkkkk",
        "",
    ];
    picture(&rows, &[(b'k', 0x4A3C27), (b'a', 0xD8C49E), (b'b', 0xBFA981), (b'c', 0x9C865F), (b'r', 0x7C5E36)], x, y)
}

// --- electric ----------------------------------------------------------------------

const CASING: [u32; 4] = [0x565B63, 0x616770, 0x6C727B, 0x787E87];

/// Bare copper, laid on a block or run between insulators.
fn wire(x: u32, y: u32) -> Rgba {
    pal(&[0x9E6245, 0xAE7051, 0xBD7F60], patches(x, y, 801))
}

fn wire_coil(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "     kkkkkk", "   kkabbabkk", "  kabkkkkbabk", "  kbk    kkbk", " kabk     kabk", " kbbk     kbck", " kbck     kbck", " kbbk    kkbck", "  kbbkkkkbbck", "  kkcbbbbcckk", "    kkkkkkkbak", "           kbak", "            kk", "",
    ];
    picture(&rows, &[(b'k', 0x4C2A1C), (b'a', 0xF0B48C), (b'b', 0xD4895C), (b'c', 0xA8623E)], x, y)
}

/// Glazed rings: white, with a cool shade between them.
fn insulator(x: u32, y: u32) -> Rgba {
    let out = x.min(y).min(15 - x).min(15 - y);
    if (3..5).contains(&out) { hex(0x9AA6AE) } else { pal(&[0xD3DADB, 0xDFE5E4, 0xEAEEEC], patches(x, y, 805)) }
}

/// Machines' cases: dull iron, darker at the edges, with a rivet at each
/// corner.
fn casing(x: u32, y: u32) -> Rgba {
    let (dx, dy) = (x.min(15 - x), y.min(15 - y));
    match (dx, dy) {
        (2, 2) => hex(0x989EA6),
        (0, _) | (_, 0) => hex(0x474B52),
        (1, _) | (_, 1) => hex(0x7F858E),
        _ => pal(&CASING, patches(x, y, 811) * 0.8),
    }
}

/// How far a pixel is from the middle.
fn from_middle(x: u32, y: u32) -> f32 {
    (x as f32 - 7.5).hypot(y as f32 - 7.5)
}

/// A lamp's glass, in a plate that shows round it.
fn lamp(x: u32, y: u32, glass: [u32; 3]) -> Rgba {
    let out = x.min(y).min(15 - x).min(15 - y);
    match out {
        0 | 4 => hex(0x6C727B),
        _ => pal(&glass, 0.95 - from_middle(x, y) * 0.17),
    }
}

fn electric_lamp(x: u32, y: u32) -> Rgba {
    lamp(x, y, [0xF3E6C4, 0xFBF2DA, 0xFFFBEF])
}

fn electric_lamp_dim(x: u32, y: u32) -> Rgba {
    lamp(x, y, [0xC9B78F, 0xD9C8A0, 0xE9DAB5])
}

fn electric_lamp_out(x: u32, y: u32) -> Rgba {
    lamp(x, y, [0x8B9193, 0x9CA2A3, 0xB0B5B4])
}

/// The plate that switches and the like are built on.
fn plate(x: u32, y: u32) -> Rgba {
    let out = x.min(y).min(15 - x).min(15 - y);
    if out == 4 || out == 0 { hex(0xA7A294) } else { pal(&[0xC4BFB0, 0xCEC9BB, 0xD7D3C6], patches(x, y, 815)) }
}

fn switch_at(x: u32, y: u32, on: bool) -> Rgba {
    let light = (7..9).contains(&x) && y == if on { 10 } else { 5 };
    match (x, y) {
        _ if light => hex(if on { 0x6FA85A } else { 0xA8503F }),
        (7 | 8, 6..=9) => hex(0x57534A),
        (7 | 8, _) => hex(0x3C3A35),
        _ => plate(x, y),
    }
}

fn switch(x: u32, y: u32) -> Rgba {
    switch_at(x, y, false)
}

fn switch_on(x: u32, y: u32) -> Rgba {
    switch_at(x, y, true)
}

/// A dial with a picture of its hours, in a ring that's green while it's on.
fn timer(x: u32, y: u32, face: [&str; 6], on: bool) -> Rgba {
    if !(5..11).contains(&x) || !(5..11).contains(&y) {
        let ring = x.min(y).min(15 - x).min(15 - y) == 4;
        return if ring { hex(if on { 0x6FA85A } else { 0x8B8779 }) } else { plate(x, y) };
    }
    hex(match face[y as usize - 5].as_bytes()[x as usize - 5] {
        b'n' => 0x27304E,
        b'm' => 0xE6E3CF,
        b'd' => 0x8FB9D6,
        b's' => 0xF2CE62,
        b'e' => 0x8A5A74,
        _ => 0x3E4B33,
    })
}

const NIGHT: [&str; 6] = ["nnnnnm", "nnmmnn", "nmmnnn", "nmmnnn", "nnmmnn", "mnnnnn"];
const DAY: [&str; 6] = ["dddddd", "ddssdd", "dssssd", "dssssd", "ddssdd", "dddddd"];
const EVENING: [&str; 6] = ["eeeeee", "eeeeee", "eesseE", "essss.", "......", "......"];

fn timer_night(x: u32, y: u32) -> Rgba {
    timer(x, y, NIGHT, false)
}

fn timer_night_on(x: u32, y: u32) -> Rgba {
    timer(x, y, NIGHT, true)
}

fn timer_day(x: u32, y: u32) -> Rgba {
    timer(x, y, DAY, false)
}

fn timer_day_on(x: u32, y: u32) -> Rgba {
    timer(x, y, DAY, true)
}

fn timer_evening(x: u32, y: u32) -> Rgba {
    timer(x, y, EVENING, false)
}

fn timer_evening_on(x: u32, y: u32) -> Rgba {
    timer(x, y, EVENING, true)
}

/// A dark eye.
fn sensor_at(x: u32, y: u32, on: bool) -> Rgba {
    match from_middle(x, y) {
        d if d < 1.2 => hex(if on { 0x8FCB74 } else { 0xA8503F }),
        d if d < 3.6 => pal(&[0x24262C, 0x30333A, 0x3D414A], 0.9 - d * 0.2),
        _ => plate(x, y),
    }
}

fn sensor(x: u32, y: u32) -> Rgba {
    sensor_at(x, y, false)
}

fn sensor_on(x: u32, y: u32) -> Rgba {
    sensor_at(x, y, true)
}

/// Two iron leaves that meet in the middle, with a window in each.
fn auto_door(x: u32, y: u32, upper: bool) -> Rgba {
    let u = if x < 8 { x } else { 15 - x };
    if upper && (4..12).contains(&y) && (3..7).contains(&u) {
        let rim = y == 4 || y == 11 || u == 3 || u == 6;
        return if rim { hex(0x474B52) } else { pal(&[0x9CC3CF, 0xB4D6DE, 0xCBE6EA], (x + y) as f32 % 5.0 / 5.0) };
    }
    let (end, stripe) = if upper { (y == 0, false) } else { (y == 15, y == 4 || y == 5) };
    match u {
        7 => hex(0x3E4249),
        _ if u == 0 || end => hex(0x565B63),
        _ if stripe => hex(if (x + y) % 4 < 2 { 0xC9A24A } else { 0x4A4740 }),
        _ => pal(&[0x868C94, 0x91979F, 0x9CA2A9], patches(x, y, 821)),
    }
}

fn auto_door_lower(x: u32, y: u32) -> Rgba {
    auto_door(x, y, false)
}

fn auto_door_upper(x: u32, y: u32) -> Rgba {
    auto_door(x, y, true)
}

fn auto_door_icon(x: u32, y: u32) -> Rgba {
    if !(3..13).contains(&x) {
        return CLEAR;
    }
    let (u, v) = ((x - 3) * 16 / 10, y * 2);
    if x == 3 || x == 12 || y == 0 || y == 15 { hex(0x3E4249) } else { auto_door(u, v % 16, v < 16) }
}

/// A wooden case with a lid, and two copper posts on top.
fn battery_side(x: u32, y: u32) -> Rgba {
    if y < 3 {
        return if y == 2 { hex(0x33363C) } else { casing(x, 8) };
    }
    let c = planks(x, y);
    if x == 0 || x == 15 || y == 15 { shade([c[0], c[1], c[2]], 0.62) } else { shade([c[0], c[1], c[2]], 0.86) }
}

fn battery_top(x: u32, y: u32) -> Rgba {
    let post = |cx: f32| (x as f32 - cx).hypot(y as f32 - 7.5);
    match post(4.0).min(post(11.0)) {
        d if d < 1.3 => hex(0xE0A077),
        d if d < 2.4 => hex(0xA8623E),
        _ => casing(x, y),
    }
}

/// How much is in it: four lights, one above the other.
fn battery(x: u32, y: u32, full: u32) -> Rgba {
    if !(6..10).contains(&x) || !(4..14).contains(&y) {
        return battery_side(x, y);
    }
    if x == 6 || x == 9 || y == 13 || y == 4 {
        return hex(0x33363C);
    }
    let bar = (12 - y) / 2;
    hex(if bar < full { if full == 1 { 0xD08A45 } else { 0x86C06B } } else { 0x4A4E55 })
}

fn battery_0(x: u32, y: u32) -> Rgba {
    battery(x, y, 0)
}

fn battery_1(x: u32, y: u32) -> Rgba {
    battery(x, y, 1)
}

fn battery_2(x: u32, y: u32) -> Rgba {
    battery(x, y, 2)
}

fn battery_3(x: u32, y: u32) -> Rgba {
    battery(x, y, 3)
}

fn battery_4(x: u32, y: u32) -> Rgba {
    battery(x, y, 4)
}

/// Copper windings round the hole for the axle.
fn generator(x: u32, y: u32) -> Rgba {
    match from_middle(x, y) {
        d if d < 1.6 => hex(0x2A2C31),
        d if d < 2.6 => hex(0x878D95),
        d if d < 5.4 => {
            let turn = ((y as f32 - 7.5).atan2(x as f32 - 7.5) * 16.0 / std::f32::consts::TAU).floor() as i32;
            hex(if turn.rem_euclid(2) == 0 { 0xC47650 } else { 0x9A5637 })
        }
        d if d < 6.2 => hex(0x3E4249),
        _ => casing(x, y),
    }
}

/// Slots to let the heat out.
fn generator_top(x: u32, y: u32) -> Rgba {
    if (4..12).contains(&x) && (4..12).contains(&y) && y.is_multiple_of(2) { hex(0x3A3E45) } else { casing(x, y) }
}

/// A window with water behind it.
fn pump(x: u32, y: u32) -> Rgba {
    match from_middle(x, y) {
        d if d < 3.2 && y == 7 => hex(0xBFE0EA),
        d if d < 3.2 => pal(&[0x3F7396, 0x4C86AA, 0x5C98BA], patches(x, y, 825)),
        d if d < 4.4 => hex(0xB8764F),
        _ => casing(x, y),
    }
}

/// Where a pipe goes on.
fn pump_top(x: u32, y: u32) -> Rgba {
    match from_middle(x, y) {
        d if d < 2.4 => hex(0x25303A),
        d if d < 3.8 => hex(0xB8764F),
        _ => casing(x, y),
    }
}

/// A cheek of the winch: a casing with the drum's end in the middle, and
/// cable wound round it.
fn lift_winch(x: u32, y: u32) -> Rgba {
    match from_middle(x, y) {
        d if d < 1.6 => hex(0xB8764F),
        d if d < 2.6 => hex(0x2A2C31),
        d if d < 5.2 => if y.is_multiple_of(2) { hex(0x3A3E45) } else { hex(0x565B63) },
        d if d < 6.2 => hex(0x8C95A0),
        _ => casing(x, y),
    }
}

fn lift_winch_top(x: u32, y: u32) -> Rgba {
    if (6..10).contains(&x) && !matches!(y, 0 | 15) { pal(&[0x7FA6B8, 0x8FB6C6, 0xA3C6D2], patches(x, y, 841)) } else { casing(x, y) }
}

/// A hardwood floor with a steel ring to come down on.
fn lift_landing(x: u32, y: u32) -> Rgba {
    match (from_middle(x, y), x.min(y).min(15 - x).min(15 - y)) {
        (_, 0) => hex(0x474B52),
        (d, _) if (4.2..5.8).contains(&d) => pal(&[0x848D98, 0x949DA8], patches(x, y, 843)),
        (d, _) if d < 1.5 => hex(0xD08A45),
        _ => shade(HARDWOOD, 0.9 + rnd(x / 4, y, 845) * 0.2),
    }
}

fn lift_landing_side(x: u32, y: u32) -> Rgba {
    match y {
        0 | 3 => hex(0x474B52),
        1 | 2 => hex(0x848D98),
        _ => shade(HARDWOOD, if y % 4 == 3 { 0.68 } else { 0.86 + rnd(x / 5, y, 847) * 0.18 }),
    }
}

/// A case with a window, and coils behind it that glow at work.
fn electric_furnace_at(x: u32, y: u32, lit: bool) -> Rgba {
    if !(3..13).contains(&x) || !(4..12).contains(&y) {
        return if y == 13 && (3..6).contains(&x) { hex(if lit { 0x86C06B } else { 0x4A4E55 }) } else { casing(x, y) };
    }
    if matches!(x, 3 | 12) || matches!(y, 4 | 11) {
        return hex(0x33363C);
    }
    match (y == 6 || y == 9, lit) {
        (true, true) => pal(&[0xF79A35, 0xFFC163, 0xFFE3A0], 1.0 - (x as f32 - 7.5).abs() / 4.5),
        (true, false) => hex(0x7A5140),
        (false, true) => hex(0x7A2E16),
        (false, false) => hex(0x1E1F24),
    }
}

fn electric_furnace(x: u32, y: u32) -> Rgba {
    electric_furnace_at(x, y, false)
}

fn electric_furnace_lit(x: u32, y: u32) -> Rgba {
    electric_furnace_at(x, y, true)
}

fn electric_furnace_side(x: u32, y: u32) -> Rgba {
    if (4..12).contains(&x) && matches!(y, 5 | 7 | 9) { hex(0x3A3E45) } else { casing(x, y) }
}

fn electric_furnace_top(x: u32, y: u32) -> Rgba {
    match x.min(y).min(15 - x).min(15 - y) {
        3 => hex(0xB8764F),
        _ => casing(x, y),
    }
}

/// Steel strands, wound up.
fn cable(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "     kkkkkk", "   kkabaabkk", "  kabkkkkabak", "  kbk    kkbk", " kabk     kabk", " kbck     kabk", " kabk     kbck", " kbck    kkabk", "  kabkkkkabck", "  kkcabcabckk", "    kkkkkkkbak", "           kabk", "            kk", "",
    ];
    picture(&rows, &[(b'k', 0x1D1F24), (b'a', 0xA9B2BD), (b'b', 0x7A838E), (b'c', 0x565E68)], x, y)
}

/// The platform, with its cords, from the side.
fn lift_platform(x: u32, y: u32) -> Rgba {
    let rows = [
        "       kk", "       kk", "      krrk", "      rkkr", "     rk  kr", "     r    r", "    r      r", "    r      r", "   r        r", "  kr        rk", " kkkkkkkkkkkkkk", " kawwwwwwwwwwak", " kavvwvvwvvwvak", " kkkkkkkkkkkkkk", "", "",
    ];
    picture(&rows, &[(b'k', 0x1D1F24), (b'a', 0x99A2AD), (b'w', 0x8A5A3A), (b'v', 0x66402A), (b'r', 0xB79B6B)], x, y)
}

/// Marks what's in the way.
fn warning(_: u32, _: u32) -> Rgba {
    hex(0xE8503A)
}

/// Copper that has seen some weather.
fn pipe(x: u32, y: u32) -> Rgba {
    if value_noise(x, y, 4, 831) > 0.72 {
        return pal(&[0x6E8F7C, 0x7E9F8A], rnd(x, y, 832));
    }
    pal(&[0x96583A, 0xA76646, 0xB87552], patches(x, y, 833))
}

/// The hub, of old hard wood.
fn windmill(x: u32, y: u32) -> Rgba {
    shade(HARDWOOD, 0.84 + patches(x, y, 851) * 0.24)
}

/// Four sails round a hub, each a quarter turn on from the last.
fn windmill_icon(x: u32, y: u32) -> Rgba {
    let (mut u, mut v) = (x, y);
    for _ in 0..4 {
        match (u, v) {
            (8, 0..=6) => return shade(HARDWOOD, 0.9),
            (12, 0..=5) => return shade(HARDWOOD, 1.3),
            (9..=11, 0..=5) => return if v % 2 == 1 { hex(0xBDB299) } else { mill_cloth(x, y) },
            (7, 7) => return hex(0x4B525B),
            _ => (u, v) = (15 - v, u),
        }
    }
    [0.0; 4]
}

fn mill_cloth(x: u32, y: u32) -> Rgba {
    pal(&[0xCFC5AE, 0xD6CDB8, 0xDDD5C2], patches(x, y, 871))
}

/// Dark cells of sky quartz behind glass, in a thin frame, with the sky in
/// one corner of each.
fn solar_panel(x: u32, y: u32) -> Rgba {
    if x.min(y).min(15 - x).min(15 - y) == 0 {
        return hex(0x8C929A);
    }
    // The rails at its foot show the same middle.
    if matches!(x, 7 | 8) || matches!(y, 7 | 8) {
        return hex(0x6A7684);
    }
    let (u, v) = ((x - 1) % 8, (y - 1) % 8);
    match u + v {
        3 => hex(0x4F7396),
        4 => hex(0x46678A),
        _ => pal(&[0x2B4260, 0x304968], patches(x, y, 853)),
    }
}

fn solar_panel_side(x: u32, y: u32) -> Rgba {
    pal(&[0x6F757D, 0x7F858E, 0x8C929A], patches(x, y, 855))
}

/// A steel case, banded, with two great posts on top.
fn big_battery_side(x: u32, y: u32) -> Rgba {
    match (x, y) {
        (0 | 15, _) | (_, 0 | 15) => hex(0x343A44),
        (_, 2 | 13) => hex(0xA8623E),
        (_, 3 | 14) => hex(0x343A44),
        _ => pal(&[0x4A5563, 0x525E6D, 0x5B6877], patches(x, y, 857)),
    }
}

fn big_battery_top(x: u32, y: u32) -> Rgba {
    let post = |cx: f32| (x as f32 - cx).hypot(y as f32 - 7.5);
    match post(4.0).min(post(11.0)) {
        d if d < 1.8 => hex(0xE0A077),
        d if d < 2.9 => hex(0xA8623E),
        d if d < 3.6 => hex(0x343A44),
        _ => big_battery_side(x, if y == 0 || y == 15 { 0 } else { 6 }),
    }
}

/// Its lights go up in a wide column.
fn big_battery(x: u32, y: u32, full: u32) -> Rgba {
    if !(4..12).contains(&x) || !(4..13).contains(&y) {
        return big_battery_side(x, y);
    }
    if x == 4 || x == 11 || (y - 4).is_multiple_of(2) {
        return hex(0x24282F);
    }
    hex(if (11 - y) / 2 < full { if full == 1 { 0xD08A45 } else { 0x86C06B } } else { 0x3D434C })
}

fn big_battery_0(x: u32, y: u32) -> Rgba {
    big_battery(x, y, 0)
}

fn big_battery_1(x: u32, y: u32) -> Rgba {
    big_battery(x, y, 1)
}

fn big_battery_2(x: u32, y: u32) -> Rgba {
    big_battery(x, y, 2)
}

fn big_battery_3(x: u32, y: u32) -> Rgba {
    big_battery(x, y, 3)
}

fn big_battery_4(x: u32, y: u32) -> Rgba {
    big_battery(x, y, 4)
}

/// A hearth behind bars, under a row of rivets.
fn ember_generator_at(x: u32, y: u32, lit: bool) -> Rgba {
    if !(3..13).contains(&x) || !(5..13).contains(&y) {
        return ember_generator_side(x, y);
    }
    if matches!(x, 3 | 12) || matches!(y, 5 | 12) {
        return hex(0x2B2F36);
    }
    if matches!(x, 5 | 8 | 10) {
        return hex(if lit { 0x5A3A2C } else { 0x3A3E45 });
    }
    let heat = (y as f32 - 5.0) / 7.0 + (rnd(x, y, 861) - 0.5) * 0.4;
    if lit { pal(&[0x8A2F16, 0xD0601F, 0xF28C32, 0xFFC163], heat.clamp(0.0, 0.99)) } else { pal(&[0x17181C, 0x201F22, 0x2D2523], heat.clamp(0.0, 0.99)) }
}

fn ember_generator(x: u32, y: u32) -> Rgba {
    ember_generator_at(x, y, false)
}

fn ember_generator_lit(x: u32, y: u32) -> Rgba {
    ember_generator_at(x, y, true)
}

/// Dark steel plates, with a copper winding along the top.
fn ember_generator_side(x: u32, y: u32) -> Rgba {
    match (x, y) {
        (0 | 15, _) | (_, 0 | 15) => hex(0x30353E),
        (_, 2 | 3) => hex(if x.is_multiple_of(2) { 0xC47650 } else { 0x9A5637 }),
        (_, 1 | 4) => hex(0x3A4049),
        (2 | 13, 14) => hex(0x7C8692),
        _ => pal(&[0x434B57, 0x4B5461, 0x545E6B], patches(x, y, 863)),
    }
}

/// A flue in the middle of it.
fn ember_generator_top(x: u32, y: u32) -> Rgba {
    match from_middle(x, y) {
        d if d < 2.8 => if y.is_multiple_of(2) { hex(0x17181C) } else { hex(0x3A4049) },
        d if d < 4.2 => hex(0x7C8692),
        _ => ember_generator_side(x, if y == 0 || y == 15 { 0 } else { 8 }),
    }
}

/// A low case, of which only the lower nine rows are seen; `light` tells how
/// it's doing.
fn tool_charger_at(x: u32, y: u32, light: u32) -> Rgba {
    match (x, y) {
        (6..=9, 11 | 12) => hex(light),
        (5..=10, 10..=13) => hex(0x2B2F36),
        _ => tool_charger_side(x, y),
    }
}

fn tool_charger(x: u32, y: u32) -> Rgba {
    tool_charger_at(x, y, 0x4A4E55)
}

fn tool_charger_busy(x: u32, y: u32) -> Rgba {
    tool_charger_at(x, y, 0xE0A045)
}

fn tool_charger_full(x: u32, y: u32) -> Rgba {
    tool_charger_at(x, y, 0x86C06B)
}

fn tool_charger_side(x: u32, y: u32) -> Rgba {
    match (x, y) {
        (0 | 15, _) | (_, 7 | 15) => hex(0x474B52),
        (_, 8) => hex(0x7F858E),
        _ => pal(&CASING, patches(x, y, 865) * 0.8),
    }
}

/// A dark mat to lay it on.
fn tool_charger_top(x: u32, y: u32) -> Rgba {
    if (2..14).contains(&x) && (2..14).contains(&y) { pal(&[0x33373E, 0x3A3E45], rnd(x, y, 867)) } else { casing(x, y) }
}

/// A dock from above: a dark mat with a light in its raised middle.
fn skiff_dock_at(x: u32, y: u32, light: u32) -> Rgba {
    let (dx, dy) = (x.min(15 - x), y.min(15 - y));
    match (dx.min(dy), dx, dy) {
        (0 | 1, ..) => casing(x, y),
        (_, 7, 7) => hex(light),
        (_, 6.., 6..) => hex(0x2B2F36),
        // A floatstone pad, with copper let into its corners.
        (4.., 4, 4) => hex(0xBD7F60),
        (4.., ..) => pal(&[0xA9B3C3, 0xB4BDCB, 0xBFC8D5], patches(x, y, 873)),
        _ => pal(&[0x33373E, 0x3A3E45], rnd(x, y, 875)),
    }
}

fn skiff_dock(x: u32, y: u32) -> Rgba {
    skiff_dock_at(x, y, 0x4A4E55)
}

fn skiff_dock_busy(x: u32, y: u32) -> Rgba {
    skiff_dock_at(x, y, 0xE0A045)
}

fn skiff_dock_full(x: u32, y: u32) -> Rgba {
    skiff_dock_at(x, y, 0x86C06B)
}

/// Only its lowest rows show.
fn skiff_dock_side(x: u32, y: u32) -> Rgba {
    match y {
        15 => hex(0x474B52),
        13 => hex(0x7F858E),
        _ => pal(&CASING, patches(x, y, 877) * 0.8),
    }
}

/// The skiff from its side, with a glow under it.
fn hover_skiff(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", " kkkkk", "kwwwwwk", " kkbkk", "  kbk    kkkkkkk", "  kbk    kwwwwwk", "  kbk    kbkkkbk", "  kbk    kbrrrbk", "kkkbkkkkkkbrrrbk", "kwwwwwwwwwwwwwwk", "kvvvvvvvvvvvvvvk", "kffffgfffffgfffk", " kffffffgfffffk", "  kkkkkkkkkkkk", "   cccc  cccc",
    ];
    picture(&rows, &[(b'k', 0x1D1F24), (b'a', 0x7A838E), (b'b', 0x99A2AD), (b'w', 0x8A5A3A), (b'v', 0x66402A), (b'r', 0xC47650), (b'f', 0xB4BDCB), (b'g', 0x8FB4E2), (b'c', 0xBFE3F0)], x, y)
}

/// The cannon, with copper wound round its barrel.
fn electric_cannon(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "           kkk", "          kbaak", "         krabbk", "        krrrbck", "       kbarrckk", "      krabbrk", "     krrrbck", "    kbarrckk", "    kaabrkwk", "    kcckwwwk", "    kkwwwwwwk",
        "    kwvvvvvwk", "   kwwwwwwwwwk", "   kkkkkkkkkkk", "",
    ];
    picture(&rows, &[(b'k', 0x1D1F24), (b'a', 0x7A838E), (b'b', 0x99A2AD), (b'c', 0x4B525B), (b'w', 0x8A5A3A), (b'v', 0x66402A), (b'r', 0xC47650)], x, y)
}

/// What sparks and coils glow with.
fn charge(x: u32, y: u32) -> Rgba {
    pal(&[0x9CCFE6, 0xBFE3F0, 0xE2F4F9], rnd(x, y, 869))
}

pub(super) const GENERATORS: &[(&str, Painter)] = &[
    ("iron_ore", iron_ore),
    ("copper_ore", copper_ore),
    ("emberstone", emberstone),
    ("raw_copper", raw_copper),
    ("copper", copper),
    ("sulfur", sulfur),
    ("resin", resin),
    ("flint", flint),
    ("waterfall", waterfall),
    ("stone_bricks", stone_bricks),
    ("old_brick", old_brick),
    ("wool", wool),
    ("rope", rope),
    ("door_lower", door_lower),
    ("door_upper", door_upper),
    ("water_wheel", water_wheel),
    ("chest_top", chest_top),
    ("chest_side", chest_side),
    ("chest_front", chest_front),
    ("furnace_top", furnace_top),
    ("furnace_side", furnace_side),
    ("furnace_front", furnace_front),
    ("furnace_lit", furnace_lit),
    ("bellows", bellows),
    ("bellows_down", bellows_down),
    ("bellows_top", bellows_top),
    ("raw_iron", raw_iron),
    ("charcoal", charcoal),
    ("iron", iron),
    ("steel", steel),
    ("brick", brick),
    ("leather", leather),
    ("cloth", cloth),
    ("wheat", wheat),
    ("wheat_seeds", wheat_seeds),
    ("carrot", carrot),
    ("potato", potato),
    ("baked_potato", baked_potato),
    ("fruit", fruit),
    ("bread", bread),
    ("egg", egg),
    ("fried_egg", fried_egg),
    ("beef", beef),
    ("steak", steak),
    ("pork", pork),
    ("cooked_pork", cooked_pork),
    ("mutton", mutton),
    ("cooked_mutton", cooked_mutton),
    ("chicken", chicken),
    ("cooked_chicken", cooked_chicken),
    ("door", door_icon),
    ("parachute", parachute),
    ("balloon", balloon),
    ("bucket", bucket),
    ("water_bucket", water_bucket),
    ("sail", sail),
    ("cow_hide", cow_hide),
    ("cow_face", cow_face),
    ("fox_hide", fox_hide),
    ("goat_hide", goat_hide),
    ("horn", horn),
    ("snail_skin", snail_skin),
    ("snail_shell", snail_shell),
    ("shell_dark", shell_dark),
    ("wing_blue", wing_blue),
    ("wing_gold", wing_gold),
    ("pig_hide", pig_hide),
    ("snout", snout),
    ("sheep_skin", sheep_skin),
    ("feathers", feathers),
    ("beak", beak),
    ("comb", comb),
    ("dark", dark),
    ("wire", wire),
    ("wire_coil", wire_coil),
    ("insulator", insulator),
    ("electric_lamp", electric_lamp),
    ("electric_lamp_dim", electric_lamp_dim),
    ("electric_lamp_out", electric_lamp_out),
    ("switch", switch),
    ("switch_on", switch_on),
    ("timer_night", timer_night),
    ("timer_night_on", timer_night_on),
    ("timer_day", timer_day),
    ("timer_day_on", timer_day_on),
    ("timer_evening", timer_evening),
    ("timer_evening_on", timer_evening_on),
    ("sensor", sensor),
    ("sensor_on", sensor_on),
    ("auto_door_lower", auto_door_lower),
    ("auto_door_upper", auto_door_upper),
    ("battery_side", battery_side),
    ("battery_top", battery_top),
    ("battery_0", battery_0),
    ("battery_1", battery_1),
    ("battery_2", battery_2),
    ("battery_3", battery_3),
    ("battery_4", battery_4),
    ("generator", generator),
    ("generator_top", generator_top),
    ("pump", pump),
    ("pump_top", pump_top),
    ("pipe", pipe),
    ("auto_door", auto_door_icon),
    ("gunmetal", gunmetal),
    ("canvas", canvas),
    ("beacon", beacon),
    ("beacon_top", beacon_top),
    ("powder", powder),
    ("cannon", cannon),
    ("lift_winch", lift_winch),
    ("lift_winch_top", lift_winch_top),
    ("lift_landing", lift_landing),
    ("lift_landing_side", lift_landing_side),
    ("electric_furnace", electric_furnace),
    ("electric_furnace_lit", electric_furnace_lit),
    ("electric_furnace_side", electric_furnace_side),
    ("electric_furnace_top", electric_furnace_top),
    ("cable", cable),
    ("lift_platform", lift_platform),
    ("warning", warning),
    ("cargo_bag", cargo_bag),
    ("windmill", windmill),
    ("windmill_icon", windmill_icon),
    ("solar_panel", solar_panel),
    ("solar_panel_side", solar_panel_side),
    ("big_battery_top", big_battery_top),
    ("big_battery_side", big_battery_side),
    ("big_battery_0", big_battery_0),
    ("big_battery_1", big_battery_1),
    ("big_battery_2", big_battery_2),
    ("big_battery_3", big_battery_3),
    ("big_battery_4", big_battery_4),
    ("ember_generator", ember_generator),
    ("ember_generator_lit", ember_generator_lit),
    ("ember_generator_side", ember_generator_side),
    ("ember_generator_top", ember_generator_top),
    ("tool_charger", tool_charger),
    ("tool_charger_busy", tool_charger_busy),
    ("tool_charger_full", tool_charger_full),
    ("tool_charger_side", tool_charger_side),
    ("tool_charger_top", tool_charger_top),
    ("electric_cannon", electric_cannon),
    ("skiff_dock", skiff_dock),
    ("skiff_dock_busy", skiff_dock_busy),
    ("skiff_dock_full", skiff_dock_full),
    ("skiff_dock_side", skiff_dock_side),
    ("hover_skiff", hover_skiff),
    ("charge", charge),
    ("mill_cloth", mill_cloth),
];
