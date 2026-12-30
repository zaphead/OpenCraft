//! Textures of what people make, dig up and eat. Small parts are cut from
//! their texture by where they sit in the block, so a door or a bellows is
//! drawn here as it looks from the side.

use super::nature_art::{cells, cobblestone, hex, pal, patches, picture, planks, stone, streaks};
use super::textures::{Rgba, rnd, shade, value_noise};

type Painter = fn(u32, u32) -> Rgba;

const CLEAR: Rgba = [0.0; 4];
const IRON: [f32; 3] = [0.60, 0.61, 0.64];
const HARDWOOD: [f32; 3] = [0.49, 0.335, 0.235];
const DARK: [f32; 3] = [0.17, 0.18, 0.21];
const FRAME: [f32; 3] = [0.34, 0.22, 0.13];

fn edge(x: u32, y: u32) -> bool {
    x == 0 || y == 0 || x == 15 || y == 15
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

/// Facets of rough stuff, each lit its own way, with patches of another
/// colour here and there.
fn nugget(x: u32, y: u32, salt: u32, tones: &[u32], other: &[u32]) -> Rgba {
    let (id, mid, lit) = cells(x, y, 5, salt);
    let t = lit * 0.6 + rnd(id, 1, salt) * 0.4;
    if mid < 0.08 {
        return hex(tones[0]);
    }
    if rnd(id, 2, salt) > 0.72 { pal(other, t) } else { pal(tones, t) }
}

/// Black, with a gleam on some of its facets.
fn coal(x: u32, y: u32) -> Rgba {
    nugget(x, y, 171, &[0x17171A, 0x232327, 0x303036, 0x45454D], &[0x3A3A41, 0x5C5C66])
}

fn raw_iron(x: u32, y: u32) -> Rgba {
    nugget(x, y, 515, &[0x7E7C7A, 0x9A9794, 0xB9B5B0, 0xD6D2CC], &[0xA9775C, 0xC59478])
}

fn raw_copper(x: u32, y: u32) -> Rgba {
    nugget(x, y, 751, &[0x8F4F33, 0xB8643C, 0xD4895C, 0xEDB08A], &[0x4F8570, 0x6BA38B])
}

fn copper(x: u32, y: u32) -> Rgba {
    cast(x, y, [0xF4C09A, 0xDB9468, 0xBD7248, 0x8F4F33], 753)
}

/// Clean faces with darker edges.
fn sulfur(x: u32, y: u32) -> Rgba {
    let (_, mid, lit) = cells(x, y, 5, 755);
    if mid < 0.08 { hex(0xB59E40) } else { pal(&[0xCDB750, 0xDFCB62, 0xEBDB7E, 0xF5EBA0], lit) }
}

/// Amber, with the light coming through.
fn resin(x: u32, y: u32) -> Rgba {
    if matches!((x, y), (6, 6) | (7, 6) | (6, 7) | (5, 9) | (5, 10)) {
        return hex(0xFBE3A0);
    }
    pal(&[0xC47A28, 0xD98F36, 0xE9A644, 0xF3BE62], patches(x, y, 757) * 0.6 + (15 - y) as f32 / 15.0 * 0.4)
}

fn charcoal(x: u32, y: u32) -> Rgba {
    // Split along the grain, and pale with ash here and there.
    if y % 4 == 2 { hex(0x17120F) } else if rnd(x / 2, y, 519) > 0.9 { hex(0x6E655C) } else { pal(&[0x2A2320, 0x362D28, 0x433832, 0x52463E], streaks(x, y, 5, 517)) }
}

/// A flake struck off a bigger stone: dark glass with a pale chalky rind.
fn flint(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "         kk", "       kkddk", "      kbbaddk", "     kbcbaadk", "    kbccbbaadk", "    kbcccbbaadk", "   kwbbccbbaadk", "   kwwbbbbbaadk", "   kpwwbbaaaadk",
        "    kpwwwaaddk", "     kkppwddk", "       kkkkk", "", "",
    ];
    picture(&rows, &[(b'k', 0x16181C), (b'd', 0x25292F), (b'a', 0x343A43), (b'b', 0x465059), (b'c', 0x66727C), (b'w', 0xC9C2B2), (b'p', 0xA79F8E)], x, y)
}

fn iron(x: u32, y: u32) -> Rgba {
    cast(x, y, [0xF6F4F0, 0xDAD7D2, 0xBAB7B2, 0x8F8C87], 759)
}

fn steel(x: u32, y: u32) -> Rgba {
    cast(x, y, [0xC2D0DE, 0x97A9BC, 0x74869A, 0x505F72], 761)
}

fn brick(x: u32, y: u32) -> Rgba {
    match rnd(x, y, 763) {
        r if r > 0.93 => hex(0x7E4436),
        r if r < 0.05 => hex(0xD39A84),
        _ if y == 10 || y == 4 => hex(0xCB8671),
        _ => pal(&[0xA05A47, 0xAD6552, 0xB8715E], patches(x, y, 765)),
    }
}

fn leather(x: u32, y: u32) -> Rgba {
    // A hide, stretched out: wide at its four legs.
    let half = |y: i32| match y {
        1 | 14 => 3.0,
        2 | 3 | 12 | 13 => 6.0,
        4 | 11 => 5.0,
        5..=10 => 4.0 + ((y - 7).abs() > 2) as u32 as f32 * 0.5,
        _ => 0.0,
    };
    let inside = |x: i32, y: i32| (x as f32 - 7.5).abs() < half(y) && !(matches!(y, 1 | 14) && (x - 7).abs() > 2);
    let (xi, yi) = (x as i32, y as i32);
    if inside(xi, yi) {
        let rim = !inside(xi - 1, yi) || !inside(xi, yi - 1);
        return if rim { hex(0xD08F5E) } else { pal(&[0xA5673C, 0xB27245, 0xBE7E4F], patches(x, y, 779)) };
    }
    if [(-1, 0), (1, 0), (0, -1), (0, 1)].iter().any(|(dx, dy)| inside(xi + dx, yi + dy)) { hex(0x5B3520) } else { CLEAR }
}

fn cloth(x: u32, y: u32) -> Rgba {
    // Folded, with a red thread along the hem.
    match y {
        9 | 12 | 15 => hex(0xBDB4A0),
        3 | 11 => if x.is_multiple_of(2) { hex(0xB4513F) } else { hex(0xC9705C) },
        _ => pal(&[0xDFD8C7, 0xE8E2D4, 0xF1EDE2], patches(x, y, 767)),
    }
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
    if (x * 3 + y).is_multiple_of(11) { hex(0xC76A22) } else { pal(&[0xDD7626, 0xEA8A36, 0xF59F4C], patches(x, y, 769)) }
}

fn potato(x: u32, y: u32) -> Rgba {
    if rnd(x, y, 525) > 0.94 { hex(0x8A6C3A) } else { pal(&[0xB18D4F, 0xC09C5C, 0xCFAD6B, 0xDDBF80], patches(x, y, 526)) }
}

fn baked_potato(x: u32, y: u32) -> Rgba {
    if rnd(x, y, 527) > 0.93 { hex(0x5A3518) } else { pal(&[0x7A4B24, 0x8A582C, 0x9C6936], patches(x, y, 528)) }
}

fn fruit(x: u32, y: u32) -> Rgba {
    if rnd(x, y, 523) > 0.94 { hex(0xFBC079) } else { pal(&[0xDC7424, 0xE98830, 0xF49C40], patches(x, y, 524) * 0.6 + (15 - y) as f32 / 15.0 * 0.4) }
}

fn bread(x: u32, y: u32) -> Rgba {
    // Slashed across the top, and darker towards the foot.
    let top = (5..11).contains(&y);
    if top && matches!(x % 4, 0) && (6..10).contains(&y) {
        return hex(0xF0D59C);
    }
    match y {
        4..=10 => pal(&[0xB97F3E, 0xC88F4B, 0xD6A35E], patches(x, y, 529)),
        15 => hex(0x8F5A28),
        _ => pal(&[0xA66D32, 0xB87D3E, 0xC88F4B], patches(x, y, 530)),
    }
}

fn egg(x: u32, y: u32) -> Rgba {
    pal(&[0xEDE2CE, 0xF3EADA, 0xF8F2E6], (15 - y) as f32 / 15.0 * 0.7 + rnd(x, y, 533) * 0.3)
}

fn fried_egg(x: u32, y: u32) -> Rgba {
    if (6..8).contains(&x) && (6..8).contains(&y) { hex(0xFFE9A0) } else { pal(&[0xF3AE33, 0xF9BE48], patches(x, y, 534)) }
}

/// A cut of meat with a rim of fat.
fn cut(x: u32, y: u32, meat: [u32; 3], fat: u32) -> Rgba {
    // Its top is cut from rows 2 to 13, and its edge from the last three.
    let rim = y <= 2 || (y == 3 && !(4..10).contains(&x)) || (x <= 3 && y < 13);
    if rim || y == 13 && x < 9 {
        return hex(fat);
    }
    let vein = matches!((x, y), (6, 5) | (7, 6) | (8, 6) | (11, 5) | (10, 9) | (11, 10) | (6, 9) | (6, 10));
    if vein { hex(fat) } else { pal(&meat, patches(x, y, 531) * 0.7 + rnd(x, y, 532) * 0.3) }
}

/// The skin of a bird's leg.
fn leg(x: u32, y: u32, meat: [u32; 3]) -> Rgba {
    pal(&meat, patches(x, y, 535) * 0.7 + (15 - y) as f32 / 15.0 * 0.3)
}

fn beef(x: u32, y: u32) -> Rgba {
    cut(x, y, [0x9A2C2A, 0xB73B35, 0xCB5048], 0xEBC7B8)
}

fn steak(x: u32, y: u32) -> Rgba {
    cut(x, y, [0x4E2B1B, 0x653A25, 0x7C4B30], 0xA57850)
}

fn pork(x: u32, y: u32) -> Rgba {
    cut(x, y, [0xD07A78, 0xE29390, 0xEFADA7], 0xF8DCD2)
}

fn cooked_pork(x: u32, y: u32) -> Rgba {
    cut(x, y, [0x9C6233, 0xB67A44, 0xCB9259], 0xE6BE88)
}

fn mutton(x: u32, y: u32) -> Rgba {
    cut(x, y, [0xA63F43, 0xBF5455, 0xD16D69], 0xF0D2C5)
}

fn cooked_mutton(x: u32, y: u32) -> Rgba {
    cut(x, y, [0x6B3E22, 0x84502E, 0x9B643D], 0xC39867)
}

fn chicken(x: u32, y: u32) -> Rgba {
    leg(x, y, [0xDDA08C, 0xEBB8A2, 0xF6D2BF])
}

fn cooked_chicken(x: u32, y: u32) -> Rgba {
    leg(x, y, [0xA0602A, 0xBE7A38, 0xD8974E])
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

/// Dark iron, brushed along its length.
fn gunmetal(x: u32, y: u32) -> Rgba {
    pal(&[0x3D3D3F, 0x474748, 0x525152, 0x5E5D5D], streaks(x, y, 5, 611) * 0.8 + 0.1)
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

/// Black grains with yellow in them.
fn powder(x: u32, y: u32) -> Rgba {
    match rnd(x, y, 771) {
        r if r > 0.93 => hex(0xB59E40),
        r => pal(&[0x232327, 0x2E2E33, 0x3A3A40, 0x4A4A51], r / 0.93),
    }
}

// --- electric ----------------------------------------------------------------------

// Home-made: wooden cases, with copper and brass where the current goes.

const CASE: [u32; 4] = [0x94693F, 0x9E7246, 0xA97C4E, 0xB48757];
const FRAME_WOOD: [u32; 3] = [0x5A3A25, 0x66432B, 0x724C32];
/// The insides of things.
const INSIDE: u32 = 0x2A201A;
const BRASS: u32 = 0xD2A650;
const BRASS_DARK: u32 = 0x9A712F;
/// Lights that tell how a machine is doing.
const UNLIT: u32 = 0x54463A;
const BUSY: u32 = 0xF0A83E;
const GOOD: u32 = 0x93C765;

/// Bare copper, laid on a block or run between insulators.
fn wire(x: u32, y: u32) -> Rgba {
    pal(&[0x9E6245, 0xAE7051, 0xBD7F60], patches(x, y, 801))
}

/// Glazed rings: white, with a cool shade between them.
fn insulator(x: u32, y: u32) -> Rgba {
    let out = x.min(y).min(15 - x).min(15 - y);
    if (3..5).contains(&out) { hex(0x9AA6AE) } else { pal(&[0xD3DADB, 0xDFE5E4, 0xEAEEEC], patches(x, y, 805)) }
}

/// How near a pixel is to the edge.
fn from_edge(x: u32, y: u32) -> u32 {
    x.min(y).min(15 - x).min(15 - y)
}

/// The beams that hold a case together.
fn frame_wood(x: u32, y: u32) -> Rgba {
    pal(&FRAME_WOOD, streaks(x, y, 5, 813))
}

/// Machines' cases: boards in a frame of darker wood, with a brass nail at
/// each corner.
fn casing(x: u32, y: u32) -> Rgba {
    match (x.min(15 - x), y.min(15 - y)) {
        (1, 1) => hex(BRASS),
        (0, _) | (_, 0) => hex(0x452B1B),
        (1, _) | (_, 1) => frame_wood(x, y),
        (2, _) | (_, 2) => hex(0x7D5533),
        _ if y == 7 || y == 11 => hex(0x7D5533),
        _ => pal(&CASE, streaks(x, y, 5, 811)),
    }
}

/// How far a pixel is from the middle.
fn from_middle(x: u32, y: u32) -> f32 {
    (x as f32 - 7.5).hypot(y as f32 - 7.5)
}

/// A lamp's glass, in a brass ring.
fn lamp(x: u32, y: u32, glass: [u32; 3]) -> Rgba {
    match from_edge(x, y) {
        0 => hex(BRASS_DARK),
        4 => hex(BRASS),
        _ => pal(&glass, 0.95 - from_middle(x, y) * 0.17),
    }
}

fn electric_lamp(x: u32, y: u32) -> Rgba {
    lamp(x, y, [0xF8D991, 0xFCEAB9, 0xFFF8E2])
}

fn electric_lamp_dim(x: u32, y: u32) -> Rgba {
    lamp(x, y, [0xCFAC6A, 0xDFC07F, 0xEDD49A])
}

fn electric_lamp_out(x: u32, y: u32) -> Rgba {
    lamp(x, y, [0x8F8A7C, 0xA39E8F, 0xB9B4A4])
}

/// The little board that switches and the like are built on.
fn plate(x: u32, y: u32) -> Rgba {
    match from_edge(x, y) {
        0 | 4 => hex(0x7D5533),
        _ => pal(&CASE, streaks(x, y, 4, 815)),
    }
}

fn switch_at(x: u32, y: u32, on: bool) -> Rgba {
    let light = (7..9).contains(&x) && y == if on { 10 } else { 5 };
    match (x, y) {
        _ if light => hex(if on { GOOD } else { 0xB9553F }),
        (7 | 8, 6..=9) => hex(BRASS),
        (7 | 8, _) => hex(BRASS_DARK),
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
        let ring = from_edge(x, y) == 4;
        return if ring { hex(if on { GOOD } else { BRASS }) } else { plate(x, y) };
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

/// An eye of dark glass in brass.
fn sensor_at(x: u32, y: u32, on: bool) -> Rgba {
    match from_middle(x, y) {
        d if d < 1.2 => hex(if on { GOOD } else { 0xB9553F }),
        d if d < 2.6 => pal(&[0x2B2A33, 0x383844, 0x4A4C5A], 0.9 - d * 0.25),
        d if d < 3.7 => hex(BRASS),
        _ => plate(x, y),
    }
}

fn sensor(x: u32, y: u32) -> Rgba {
    sensor_at(x, y, false)
}

fn sensor_on(x: u32, y: u32) -> Rgba {
    sensor_at(x, y, true)
}

/// Two leaves of upright boards that meet in the middle, strapped with
/// brass, with a window in each.
fn auto_door(x: u32, y: u32, upper: bool) -> Rgba {
    let u = if x < 8 { x } else { 15 - x };
    if upper && (4..12).contains(&y) && (2..6).contains(&u) {
        let rim = y == 4 || y == 11 || u == 2 || u == 5;
        return if rim { hex(0x5A3A25) } else { pal(&[0x9CC3CF, 0xB4D6DE, 0xCBE6EA], (x + y) as f32 % 5.0 / 5.0) };
    }
    let strap = if upper { 2 } else { 12 };
    match u {
        _ if y == if upper { 0 } else { 15 } => hex(0x452B1B),
        // A brass pull where they meet.
        6 if !upper && (2..6).contains(&y) => hex(BRASS),
        7 => hex(0x452B1B),
        _ if y == strap => hex(if u % 3 == 1 { 0xEBCB7E } else { BRASS }),
        _ if y == strap + 1 => hex(BRASS_DARK),
        0 | 3 => hex(0x7D5533),
        // The grain goes up and down.
        _ => pal(&CASE, streaks(y, x, 6, 821)),
    }
}

fn auto_door_lower(x: u32, y: u32) -> Rgba {
    auto_door(x, y, false)
}

fn auto_door_upper(x: u32, y: u32) -> Rgba {
    auto_door(x, y, true)
}

/// A crate, with two copper posts on its lid.
fn battery_side(x: u32, y: u32) -> Rgba {
    match y {
        2 => hex(0x452B1B),
        0 | 1 => frame_wood(x, y),
        _ => casing(x, y),
    }
}

fn battery_top(x: u32, y: u32) -> Rgba {
    let post = |cx: f32| (x as f32 - cx).hypot(y as f32 - 7.5);
    match post(4.0).min(post(11.0)) {
        d if d < 1.3 => hex(0xE0A077),
        d if d < 2.4 => hex(0xA8623E),
        _ => casing(x, y),
    }
}

/// The glass of a gauge: how much is in it, by the mark.
fn gauge(mark: u32, full: u32) -> Rgba {
    hex(if mark >= full { UNLIT } else if full == 1 { BUSY } else { GOOD })
}

/// How much is in it: four lights, one above the other, in brass.
fn battery(x: u32, y: u32, full: u32) -> Rgba {
    match (x, y) {
        (7 | 8, 5..=12) => gauge((12 - y) / 2, full),
        (6..=9, 4..=13) => hex(if y == 4 || x == 6 { BRASS } else { BRASS_DARK }),
        _ => battery_side(x, y),
    }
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
        d if d < 1.6 => hex(INSIDE),
        d if d < 2.6 => hex(BRASS),
        d if d < 5.4 => {
            let turn = ((y as f32 - 7.5).atan2(x as f32 - 7.5) * 16.0 / std::f32::consts::TAU).floor() as i32;
            hex(if turn.rem_euclid(2) == 0 { 0xC47650 } else { 0x9A5637 })
        }
        d if d < 6.2 => hex(0x452B1B),
        _ => casing(x, y),
    }
}

/// Slots to let the heat out.
fn generator_top(x: u32, y: u32) -> Rgba {
    if (4..12).contains(&x) && (4..12).contains(&y) && y.is_multiple_of(2) { hex(0x4A3020) } else { casing(x, y) }
}

/// A window with water behind it.
fn pump(x: u32, y: u32) -> Rgba {
    match from_middle(x, y) {
        d if d < 3.2 && y == 7 => hex(0xBFE0EA),
        d if d < 3.2 => pal(&[0x3F7396, 0x4C86AA, 0x5C98BA], patches(x, y, 825)),
        d if d < 4.4 => hex(BRASS),
        d if d < 5.0 => hex(BRASS_DARK),
        _ => casing(x, y),
    }
}

/// Where a pipe goes on.
fn pump_top(x: u32, y: u32) -> Rgba {
    match from_middle(x, y) {
        d if d < 2.4 => hex(INSIDE),
        d if d < 3.8 => hex(0xC47650),
        _ => casing(x, y),
    }
}

/// A cheek of the winch: a casing with the drum's end in the middle, and
/// rope wound round it.
fn lift_winch(x: u32, y: u32) -> Rgba {
    match from_middle(x, y) {
        d if d < 1.6 => hex(BRASS),
        d if d < 2.6 => hex(INSIDE),
        d if d < 5.2 => if y.is_multiple_of(2) { hex(0x7E6A48) } else { hex(0xB09A70) },
        d if d < 6.2 => hex(0x452B1B),
        _ => casing(x, y),
    }
}

fn lift_winch_top(x: u32, y: u32) -> Rgba {
    if (6..10).contains(&x) && !matches!(y, 0 | 15) { if y.is_multiple_of(3) { hex(0x7E6A48) } else { pal(&[0xA08A62, 0xB09A70, 0xBFAA80], patches(x, y, 841)) } } else { casing(x, y) }
}

/// A hardwood floor with a brass ring to come down on.
fn lift_landing(x: u32, y: u32) -> Rgba {
    match (from_middle(x, y), x.min(y).min(15 - x).min(15 - y)) {
        (_, 0) => hex(0x452B1B),
        (d, _) if (4.2..5.8).contains(&d) => pal(&[0xBE9342, BRASS], patches(x, y, 843)),
        (d, _) if d < 1.5 => hex(0xC47650),
        _ => shade(HARDWOOD, 0.9 + rnd(x / 4, y, 845) * 0.2),
    }
}

fn lift_landing_side(x: u32, y: u32) -> Rgba {
    match y {
        0 | 3 => hex(0x452B1B),
        1 | 2 => hex(BRASS),
        _ => shade(HARDWOOD, if y % 4 == 3 { 0.68 } else { 0.86 + rnd(x / 5, y, 847) * 0.18 }),
    }
}

/// Bricks with a brass window, and coils behind it that glow at work.
fn electric_furnace_at(x: u32, y: u32, lit: bool) -> Rgba {
    match (x, y) {
        (4..=11, 5..=10) => match (y == 6 || y == 9, lit) {
            (true, true) => pal(&[0xF79A35, 0xFFC163, 0xFFE3A0], 1.0 - (x as f32 - 7.5).abs() / 4.5),
            (true, false) => hex(0x9A5637),
            (false, true) => hex(0x7A2E16),
            (false, false) => hex(INSIDE),
        },
        (3 | 12, 4..=11) | (_, 4 | 11) if (3..13).contains(&x) => hex(if y == 4 { BRASS } else { BRASS_DARK }),
        (7 | 8, 13) => hex(if lit { GOOD } else { UNLIT }),
        _ => electric_furnace_side(x, y),
    }
}

fn electric_furnace(x: u32, y: u32) -> Rgba {
    electric_furnace_at(x, y, false)
}

fn electric_furnace_lit(x: u32, y: u32) -> Rgba {
    electric_furnace_at(x, y, true)
}

fn electric_furnace_side(x: u32, y: u32) -> Rgba {
    match y {
        0 | 15 => hex(0x9A5637),
        1 => hex(0xD98F66),
        14 => hex(0xC47650),
        _ => small_bricks(x, y),
    }
}

/// Bricks, two rows deep and in bond.
fn small_bricks(x: u32, y: u32) -> Rgba {
    let row = (y - 2) / 3;
    let seam = (y - 2) % 3 == 2 || (x + row * 4) % 8 == 7;
    if seam { hex(0x6E4A3C) } else { pal(&[0x9A5A48, 0xA76551, 0xB4715C], rnd((x + row * 4) / 8, row, 823) * 0.6 + rnd(x, y, 824) * 0.4) }
}

fn electric_furnace_top(x: u32, y: u32) -> Rgba {
    match from_edge(x, y) {
        0 => hex(0x9A5637),
        1 => hex(0xC47650),
        4 => hex(BRASS),
        5.. => pal(&[0x6B4335, 0x774C3C], patches(x, y, 826)),
        _ => small_bricks(x, y),
    }
}

/// Steel cable, wound up.
fn cable(x: u32, y: u32) -> Rgba {
    // Turn upon turn, each of twisted strands.
    if y.is_multiple_of(3) { hex(0x3F4650) } else if (x + y).is_multiple_of(3) { hex(0x6B7581) } else { pal(&[0x8A95A1, 0x9FAAB5], patches(x, y, 773)) }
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

fn mill_cloth(x: u32, y: u32) -> Rgba {
    pal(&[0xCFC5AE, 0xD6CDB8, 0xDDD5C2], patches(x, y, 871))
}

/// Dark cells of sky quartz behind glass, in a wooden frame, with the sky in
/// one corner of each.
fn solar_panel(x: u32, y: u32) -> Rgba {
    if x.min(y).min(15 - x).min(15 - y) == 0 {
        return frame_wood(x, y);
    }
    // The rails at its foot show the same middle.
    if matches!(x, 7 | 8) || matches!(y, 7 | 8) {
        return hex(0xA97C4E);
    }
    let (u, v) = ((x - 1) % 8, (y - 1) % 8);
    match u + v {
        3 => hex(0x4F7396),
        4 => hex(0x46678A),
        _ => pal(&[0x2B4260, 0x304968], patches(x, y, 853)),
    }
}

fn solar_panel_side(x: u32, y: u32) -> Rgba {
    pal(&FRAME_WOOD, patches(x, y, 855))
}

/// A case of dark hard wood in copper bands, with two great posts on top.
fn big_battery_side(x: u32, y: u32) -> Rgba {
    match (x, y) {
        (_, 2 | 13) => hex(if x % 5 == 2 { 0xEDB08A } else { 0xC47650 }),
        (_, 3 | 14) => hex(0x8A4F32),
        (0 | 15, _) | (_, 0 | 15) => hex(0x35201A),
        (3 | 12, _) => hex(0x4A2E21),
        _ => pal(&[0x5F3B2A, 0x6B4430, 0x774D37], streaks(y, x, 6, 857)),
    }
}

fn big_battery_top(x: u32, y: u32) -> Rgba {
    let post = |cx: f32| (x as f32 - cx).hypot(y as f32 - 7.5);
    match post(4.0).min(post(11.0)) {
        d if d < 1.8 => hex(0xE0A077),
        d if d < 2.9 => hex(0xA8623E),
        d if d < 3.6 => hex(0x35201A),
        _ => big_battery_side(x, if y == 0 || y == 15 { 0 } else { 6 }),
    }
}

/// Its lights go up in a wide column.
fn big_battery(x: u32, y: u32, full: u32) -> Rgba {
    match (x, y) {
        (5..=10, 5 | 7 | 9 | 11) => gauge((11 - y) / 2, full),
        (5..=10, 5..=11) => hex(INSIDE),
        (4..=11, 4..=12) => hex(if y == 4 || x == 4 { BRASS } else { BRASS_DARK }),
        _ => big_battery_side(x, y),
    }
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

/// A hearth behind bars, in stone.
fn ember_generator_at(x: u32, y: u32, lit: bool) -> Rgba {
    if !(3..13).contains(&x) || !(5..13).contains(&y) {
        return ember_generator_side(x, y);
    }
    if matches!(x, 3 | 12) || matches!(y, 5 | 12) {
        return hex(if y == 5 { BRASS } else { BRASS_DARK });
    }
    if matches!(x, 5 | 8 | 10) {
        return hex(if lit { 0x5A3A2C } else { 0x4A3D35 });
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

/// Rough stone, with a copper winding along the top.
fn ember_generator_side(x: u32, y: u32) -> Rgba {
    match (x, y) {
        (_, 0 | 5) => hex(0x452B1B),
        (_, 1 | 4) => frame_wood(x, y),
        (_, 2 | 3) => hex(if x.is_multiple_of(2) { 0xC47650 } else { 0x9A5637 }),
        _ => rubble(x, y),
    }
}

/// Warm grey stones in mortar.
fn rubble(x: u32, y: u32) -> Rgba {
    let (id, mid, lit) = cells(x, y, 4, 863);
    if mid < 0.13 { hex(0x4E4741) } else { pal(&[0x6E6761, 0x7C756E, 0x8A837B, 0x98918A], lit * 0.6 + rnd(id, 1, 864) * 0.4) }
}

/// A flue in the middle of it.
fn ember_generator_top(x: u32, y: u32) -> Rgba {
    match from_middle(x, y) {
        d if d < 2.8 => if y.is_multiple_of(2) { hex(INSIDE) } else { hex(0x5A4A40) },
        d if d < 4.2 => hex(0xC47650),
        _ if from_edge(x, y) == 0 => hex(0x452B1B),
        _ if from_edge(x, y) == 1 => frame_wood(x, y),
        _ => rubble(x, y),
    }
}

/// A low bench, of which only the lower nine rows are seen; `light` tells how
/// it's doing.
fn tool_charger_at(x: u32, y: u32, light: u32) -> Rgba {
    match (x, y) {
        (6..=9, 11 | 12) => hex(light),
        (5..=10, 10..=13) => hex(if y == 10 { BRASS } else { BRASS_DARK }),
        _ => tool_charger_side(x, y),
    }
}

fn tool_charger(x: u32, y: u32) -> Rgba {
    tool_charger_at(x, y, UNLIT)
}

fn tool_charger_busy(x: u32, y: u32) -> Rgba {
    tool_charger_at(x, y, BUSY)
}

fn tool_charger_full(x: u32, y: u32) -> Rgba {
    tool_charger_at(x, y, GOOD)
}

fn tool_charger_side(x: u32, y: u32) -> Rgba {
    match (x, y) {
        (0 | 15, _) | (_, 7 | 15) => hex(0x452B1B),
        (_, 8) => frame_wood(x, y),
        (1 | 14, 9) => hex(BRASS),
        _ => pal(&CASE, streaks(x, y, 5, 865)),
    }
}

/// A leather mat to lay it on.
fn tool_charger_top(x: u32, y: u32) -> Rgba {
    if (2..14).contains(&x) && (2..14).contains(&y) { if from_edge(x, y) == 3 && (x + y).is_multiple_of(2) { hex(0xC79A6C) } else { pal(&[0x6B4430, 0x774D37], patches(x, y, 867)) } } else { casing(x, y) }
}

/// A dock from above: a leather mat with a light in its raised middle.
fn skiff_dock_at(x: u32, y: u32, light: u32) -> Rgba {
    let (dx, dy) = (x.min(15 - x), y.min(15 - y));
    match (dx.min(dy), dx, dy) {
        (0 | 1, ..) => casing(x, y),
        (_, 7, 7) => hex(light),
        (_, 6.., 6..) => hex(BRASS),
        // A floatstone pad, with copper let into its corners.
        (4.., 4, 4) => hex(0xBD7F60),
        (4.., ..) => pal(&[0xA9B3C3, 0xB4BDCB, 0xBFC8D5], patches(x, y, 873)),
        _ => pal(&[0x6B4430, 0x774D37], patches(x, y, 875)),
    }
}

fn skiff_dock(x: u32, y: u32) -> Rgba {
    skiff_dock_at(x, y, UNLIT)
}

fn skiff_dock_busy(x: u32, y: u32) -> Rgba {
    skiff_dock_at(x, y, BUSY)
}

fn skiff_dock_full(x: u32, y: u32) -> Rgba {
    skiff_dock_at(x, y, GOOD)
}

/// Only its lowest rows show.
fn skiff_dock_side(x: u32, y: u32) -> Rgba {
    match y {
        15 => hex(0x452B1B),
        13 => frame_wood(x, y),
        _ => pal(&CASE, streaks(x, y, 5, 877)),
    }
}

/// What sparks and coils glow with.
fn charge(x: u32, y: u32) -> Rgba {
    pal(&[0x9CCFE6, 0xBFE3F0, 0xE2F4F9], rnd(x, y, 869))
}

// --- what items are made of ---------------------------------------------------------
//
// Solids are cut from these by where they sit in a block (see `solids.rs`):
// tops by x and z, and sides by how high up they are.

/// Metal of one colour, worn smooth: light along its upper edges.
fn metal(x: u32, y: u32, tones: [u32; 4], salt: u32) -> Rgba {
    pal(&tones, 0.25 + streaks(x, y, 6, salt) * 0.55)
}

/// A bar cast in a mould: a lit rim round its top, and shade at its foot.
fn cast(x: u32, y: u32, [a, b, c, d]: [u32; 4], salt: u32) -> Rgba {
    // The top is cut from rows 5 to 10, and its sides from rows 11 to 15.
    match y {
        5 | 10 if (2..14).contains(&x) => hex(a),
        6..=9 if x == 2 || x == 13 => hex(a),
        6..=9 => if (x + y) % 9 == 2 { hex(a) } else { hex(b) },
        11 => hex(a),
        12 => hex(b),
        15 => hex(d),
        _ => pal(&[c, b], streaks(x, y, 5, salt)),
    }
}

fn bone(x: u32, y: u32) -> Rgba {
    pal(&[0xD9CFB8, 0xE8E0CD, 0xF4EFE2], patches(x, y, 901))
}

fn butter(x: u32, y: u32) -> Rgba {
    pal(&[0xF0CE66, 0xF8E08C, 0xFFF0B4], patches(x, y, 903))
}

fn leaf(x: u32, y: u32) -> Rgba {
    pal(&[0x4E7B34, 0x659343, 0x7FAE4E], patches(x, y, 905))
}

fn tin(x: u32, y: u32) -> Rgba {
    match y {
        5 => hex(0xF0EEEA),
        6 => hex(0xC9C6C0),
        9 | 13 => hex(0x8F8C87),
        _ => metal(x, y, [0xA8A5A0, 0xB6B3AE, 0xC4C1BB, 0xD3D0CA], 907),
    }
}

fn brass(x: u32, y: u32) -> Rgba {
    metal(x, y, [0xA0752F, 0xB88A3C, 0xCB9E4C, 0xDDB565], 909)
}

/// The case of a tool that runs: varnished wood.
fn tool_wood(x: u32, y: u32) -> Rgba {
    pal(&[0x5B3522, 0x6B4029, 0x7B4B30, 0x8A5738], streaks(y, x, 6, 911))
}

/// Leather wound round a handle.
fn tool_grip(x: u32, y: u32) -> Rgba {
    pal(&[0x4A3024, 0x523628, 0x5A3C2D], if (x + y).is_multiple_of(5) { 0.0 } else { 0.4 + rnd(x, y, 913) * 0.6 })
}

/// Copper wound round and round.
fn winding(x: u32, y: u32) -> Rgba {
    // Turn by turn along it: tops are cut by z, and sides by height.
    pal(&[0xA9633F, 0xC27248, 0xD4895C, 0xE39C6E], ((x + y) % 3) as f32 / 3.0 + rnd(x, y, 915) * 0.2)
}

fn bit(x: u32, y: u32) -> Rgba {
    metal(x, y, [0x93A0AE, 0xA6B3C0, 0xBAC6D1, 0xD0DAE2], 917)
}

fn bit_dark(x: u32, y: u32) -> Rgba {
    metal(x, y, [0x4A5563, 0x566271, 0x647181, 0x738091], 919)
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
    ("coal", coal),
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
    ("gunmetal", gunmetal),
    ("canvas", canvas),
    ("beacon", beacon),
    ("beacon_top", beacon_top),
    ("powder", powder),
    ("lift_winch", lift_winch),
    ("lift_winch_top", lift_winch_top),
    ("lift_landing", lift_landing),
    ("lift_landing_side", lift_landing_side),
    ("electric_furnace", electric_furnace),
    ("electric_furnace_lit", electric_furnace_lit),
    ("electric_furnace_side", electric_furnace_side),
    ("electric_furnace_top", electric_furnace_top),
    ("cable", cable),
    ("warning", warning),
    ("windmill", windmill),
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
    ("skiff_dock", skiff_dock),
    ("skiff_dock_busy", skiff_dock_busy),
    ("skiff_dock_full", skiff_dock_full),
    ("skiff_dock_side", skiff_dock_side),
    ("charge", charge),
    ("mill_cloth", mill_cloth),
    ("bone", bone),
    ("butter", butter),
    ("leaf", leaf),
    ("tin", tin),
    ("brass", brass),
    ("tool_wood", tool_wood),
    ("tool_grip", tool_grip),
    ("winding", winding),
    ("bit", bit),
    ("bit_dark", bit_dark),
];
