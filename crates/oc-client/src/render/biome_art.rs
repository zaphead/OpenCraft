//! Textures that belong to one kind of island: autumn woods, red desert,
//! snowy peaks, giant mushrooms, crystal and cloud.

use super::made_art::dressed;
use super::nature_art::{foliage, hanging, hex, pal, patches, picture, streaks, young_tree};
use super::textures::{Rgba, rnd, value_noise};

type Painter = fn(u32, u32) -> Rgba;

const CLEAR: Rgba = [0.0; 4];

// --- ground ------------------------------------------------------------------

const LITTER: [u32; 5] = [0x7E5530, 0x94632F, 0xA87234, 0xBA833C, 0xC99A4C];
const SPORE: [u32; 5] = [0x54507A, 0x605A89, 0x6C6596, 0x7A72A3, 0x8C85B2];
const RED_SAND: [u32; 4] = [0xB9713F, 0xC47C48, 0xCE8853, 0xD79561];
const RED_ROCK: [u32; 4] = [0x99512F, 0xA55A36, 0xB0643E, 0xBB7048];
const OCHRE: [u32; 4] = [0xC0874C, 0xCB9358, 0xD5A066, 0xDDAD76];
const MARBLE: [u32; 4] = [0xCFCBD6, 0xD9D6DF, 0xE2E0E7, 0xEBEAEE];

fn leaf_litter(x: u32, y: u32) -> Rgba {
    // Fallen leaves, two pixels or so each, with a few brighter ones.
    match rnd(x / 2, (y + x / 2 % 2) / 2, 511) {
        r if r > 0.94 => hex(0xB4502F),
        r if r > 0.88 => hex(0xD9B04F),
        r => pal(&LITTER, r * 0.6 + rnd(x, y, 512) * 0.4),
    }
}

fn leaf_litter_side(x: u32, y: u32) -> Rgba {
    hanging(x, y, &LITTER, super::nature_art::dirt)
}

fn spore_turf(x: u32, y: u32) -> Rgba {
    match rnd(x, y, 521) {
        r if r > 0.975 => hex(0xA9DCCB), // A spore, about to go.
        _ => pal(&SPORE, patches(x, y, 522)),
    }
}

fn spore_turf_side(x: u32, y: u32) -> Rgba {
    hanging(x, y, &SPORE, super::nature_art::dirt)
}

fn red_sand(x: u32, y: u32) -> Rgba {
    pal(&RED_SAND, patches(x, y, 531))
}

/// Rock laid down in beds.
fn beds(x: u32, y: u32, tones: &[u32; 4], salt: u32) -> Rgba {
    let bed = [0.05, 0.14, 0.0, -0.22][(y % 4) as usize];
    pal(tones, streaks(x, y, 6, salt) * 0.65 + 0.16 + bed)
}

fn red_rock(x: u32, y: u32) -> Rgba {
    beds(x, y, &RED_ROCK, 535)
}

fn ochre_rock(x: u32, y: u32) -> Rgba {
    beds(x, y, &OCHRE, 537)
}

fn ice(x: u32, y: u32) -> Rgba {
    // A few long scratches over still blue.
    let scratch = matches!((x + 2 * y) % 16, 3) && y % 8 > 2 || matches!((x + 16 - y) % 16, 9) && y / 5 == 1;
    if scratch { hex(0xE4F3FA) } else { pal(&[0x9CC4DC, 0xA6CDE3, 0xB1D5E9], value_noise(x, y, 4, 541) * 0.7 + rnd(x, y, 542) * 0.3) }
}

fn marble(x: u32, y: u32) -> Rgba {
    // One faint vein wandering across.
    let vein = (x as f32 + (y as f32 * 0.7).sin() * 2.4 + y as f32 * 0.5).rem_euclid(16.0);
    if vein < 1.0 && rnd(x, y, 545) > 0.25 {
        return hex(0xB9B2C6);
    }
    pal(&MARBLE, streaks(x, y, 5, 546) * 0.5 + 0.35)
}

/// Flat facets meeting along slanting edges, each catching the light a
/// little differently, with a bright line down one side.
fn quartz(x: u32, y: u32, tones: &[u32; 4], edge: u32, salt: u32) -> Rgba {
    // Four broad flat facets, with a glint where two of them meet.
    let (left, low) = ((x + y / 2) % 16 < 8, (y + x / 4) % 16 >= 8);
    let facet = left as u32 + low as u32 * 2;
    if (x + y / 2) % 16 == 8 && rnd(y / 3, facet, salt) < 0.45 {
        return hex(edge);
    }
    pal(tones, 0.2 + rnd(facet, 0, salt) * 0.4 + rnd(x / 2, y / 2, salt + 1) * 0.25)
}

fn sky_quartz(x: u32, y: u32) -> Rgba {
    quartz(x, y, &[0x74A5CF, 0x7EAFD6, 0x89B9DC, 0x96C4E3], 0xBBDDF0, 551)
}

fn dawn_quartz(x: u32, y: u32) -> Rgba {
    quartz(x, y, &[0xB48DC6, 0xBD98CD, 0xC6A4D4, 0xD0B1DB], 0xE6CFEA, 555)
}

/// Soft lumps with hardly any contrast.
fn puff(x: u32, y: u32, tones: &[u32; 4], salt: u32) -> Rgba {
    pal(tones, value_noise(x, y, 4, salt) * 0.75 + value_noise(x, y, 2, salt + 1) * 0.25)
}

fn cloud(x: u32, y: u32) -> Rgba {
    puff(x, y, &[0xE3E8F0, 0xEBEFF5, 0xF2F5F9, 0xF9FAFC], 561)
}

fn rose_cloud(x: u32, y: u32) -> Rgba {
    puff(x, y, &[0xE9BFCB, 0xEFCAD4, 0xF4D5DD, 0xF8E0E6], 563)
}

fn dusk_cloud(x: u32, y: u32) -> Rgba {
    puff(x, y, &[0xBDB9DE, 0xC8C5E5, 0xD3D1EC, 0xDEDDF2], 565)
}

fn red_bricks(x: u32, y: u32) -> Rgba {
    let (joint, lift) = dressed(x, y);
    if joint { hex(0x74391F) } else { pal(&RED_ROCK, 0.25 + streaks(x, y, 4, 571) * 0.5 + lift * 0.8) }
}

fn marble_bricks(x: u32, y: u32) -> Rgba {
    let (joint, lift) = dressed(x, y);
    if joint { hex(0xA7A1B3) } else { pal(&MARBLE, 0.35 + streaks(x, y, 5, 573) * 0.45 + lift * 0.8) }
}

// --- giant mushrooms -------------------------------------------------------------

fn mushroom_stem(x: u32, y: u32) -> Rgba {
    // Long pale fibres.
    let run = rnd(x, y / 6, 581) * 0.45 + rnd(x, 0, 582) * 0.45 + rnd(x, y, 583) * 0.1;
    pal(&[0xC9BBA2, 0xD5C8B1, 0xDFD4C0, 0xE8DFCE], run)
}

fn mushroom_flesh(x: u32, y: u32) -> Rgba {
    pal(&[0xDCD0BA, 0xE4DAC7, 0xEBE3D3], patches(x, y, 585))
}

fn red_cap(x: u32, y: u32) -> Rgba {
    // One white wart, off the middle.
    let (dx, dy) = (x as f32 - 4.5, y as f32 - 5.0);
    let (ex, ey) = (x as f32 - 12.0, y as f32 - 12.5);
    if dx * dx + dy * dy < 5.0 || ex * ex + ey * ey < 2.2 {
        return pal(&[0xE2D6C6, 0xEEE5D8, 0xF5EFE6], 0.6 - (dx.max(ex) + dy.max(ey)) * 0.05);
    }
    pal(&[0xA5382F, 0xB24136, 0xBE4C3F, 0xC95A4B], patches(x, y, 587) * 0.8 + 0.1)
}

fn violet_cap(x: u32, y: u32) -> Rgba {
    pal(&[0x6C4B8C, 0x785698, 0x8462A4, 0x9271B0], patches(x, y, 589) * 0.85 + 0.08)
}

fn glowcap(x: u32, y: u32) -> Rgba {
    // Gills, bright along their edges.
    match x % 4 {
        0 => pal(&[0x357F7A, 0x3E8D86], rnd(x, y, 591)),
        2 => pal(&[0x9FEBD6, 0xB8F4E1], rnd(x, y / 3, 592)),
        _ => pal(&[0x5CBDAE, 0x6DCBBA], rnd(x, y, 593)),
    }
}

// --- leaves ------------------------------------------------------------------------

const AMBER: [u32; 4] = [0xA65A22, 0xC0702A, 0xD48838, 0xE5A24F];

fn amber_leaves(x: u32, y: u32) -> Rgba {
    foliage(x, y, &AMBER, 601)
}

fn scarlet_leaves(x: u32, y: u32) -> Rgba {
    foliage(x, y, &[0x86302A, 0xA03D31, 0xB84E3C, 0xCB654C], 603)
}

fn golden_leaves(x: u32, y: u32) -> Rgba {
    foliage(x, y, &[0xB1882F, 0xC69D3B, 0xD8B14B, 0xE8C766], 605)
}

const FIR: [u32; 4] = [0x233F38, 0x2D4E44, 0x385D50, 0x466E5E];

fn needles(x: u32, y: u32) -> Rgba {
    foliage(x, y, &FIR, 607)
}

fn snowy_needles(x: u32, y: u32) -> Rgba {
    let c = needles(x, y);
    // Snow lies on most of it, whichever way it's seen.
    if c[3] > 0.0 && value_noise(x, y, 4, 609) * 0.6 + rnd(x, y, 610) * 0.4 > 0.38 {
        return pal(&[0xD5E1EC, 0xE3ECF4, 0xF0F5F9], rnd(x, y, 611));
    }
    c
}

fn amber_sapling(x: u32, y: u32) -> Rgba {
    young_tree(x, y, &AMBER, 0xC3BFAF, None)
}

fn fir_sapling(x: u32, y: u32) -> Rgba {
    // Three tiers, each wider than the one above.
    let d = (x as f32 - 7.5).abs();
    let tier = match y {
        1..=4 => (y as f32 - 0.5) * 0.7,
        5..=8 => (y as f32 - 3.5) * 0.85,
        9..=12 => (y as f32 - 6.5) * 0.95,
        _ => 0.0,
    };
    if d < tier { pal(&FIR, 0.7 - d * 0.06 + (rnd(x, y, 613) - 0.5) * 0.6) } else if d < 1.0 && y > 12 { hex(0x45342A) } else { CLEAR }
}

// --- plants --------------------------------------------------------------------------

fn toadstool(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "", "", "", "", "     rrrr", "    rrwrrr", "   rwrrrrwr", "   dddddddd", "      ss     rr", "      ss    rwrr", "      ss    dddd",
        "      sS     s", "      sS     s",
    ];
    picture(&rows, &[(b'r', 0xC04A3D), (b'w', 0xF0E8DB), (b'd', 0x8E3129), (b's', 0xE4DAC7), (b'S', 0xCFC2AB)], x, y)
}

fn glowshroom(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "", "", "      gggg", "     gGGGGg", "    gGGWWGGg", "    dddddddd", "       ss", "  ggg  ss", " gGWGg ss    gg", " ddddd ss   gGGg",
        "   s   ss   dddd", "   s   ss    s", "   s   ss    s",
    ];
    picture(&rows, &[(b'g', 0x67C9B6), (b'G', 0x96E6D1), (b'W', 0xCBF9EA), (b'd', 0x37847C), (b's', 0xA7B9B0)], x, y)
}

fn dry_shrub(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "   b      b", "    b  b  b  b", " b  b  b b  b", "  b  b b b b  b", "   b b bb bb b", "    bbb b b b", "  b  bb bbbb", "   bb bbbb",
        "    bbbbb  b", "      bbb b", "       bbb", "       bb", "       bb",
    ];
    let c = picture(&rows, &[(b'b', 0x8A6A45)], x, y);
    if c[3] > 0.0 { pal(&[0x755636, 0x8A6A45, 0xA18156], rnd(x, y, 621)) } else { c }
}

fn frostbell(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "", "      ss", "     s  s", "    s   aba", "   aba  bcb", "   bcb  bcb", "   bcb  c c", "   c c s", "     s s", "    s  s  l", "    s ss ll",
        "     lls l", "      sss",
    ];
    picture(&rows, &[(b'a', 0xCFE4F6), (b'b', 0xAFCFEC), (b'c', 0x8CB2DC), (b's', 0x5F8377), (b'l', 0x7C9D8D)], x, y)
}

fn starflower(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "", "", "", "      p", "      p     p", "    ppypp   p", "     ppp  ppypp", "     p p   ppp", "      s    p p", "      s     s", "   l  s  l  s", "    l s l  s",
        "     lsl  ls",
    ];
    picture(&rows, &[(b'p', 0xF6E7A8), (b'y', 0xE9A85E), (b's', 0x86A98C), (b'l', 0xA0C0A2)], x, y)
}

fn prism_shard(x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "       a", "       ab", "      aab", "      aabc", "   a  aabc", "   ab aabc  a", "  aabcaabc ab", "  aabcaabc aabc", "  aabcaabcaabc", "  aabcaabcaabc",
        "   abcaabcabc", "   abcaabcabc", "    bcaabcbc",
    ];
    picture(&rows, &[(b'a', 0xDCE6FA), (b'b', 0xB3B9EA), (b'c', 0x8C84CC)], x, y)
}

fn vine(x: u32, y: u32) -> Rgba {
    // Three strands with leaves in pairs, running on from block to block.
    for (i, sx) in [3i32, 8, 12].into_iter().enumerate() {
        let sway = ((y as f32 / 16.0 * std::f32::consts::TAU + i as f32 * 2.0).sin() * 1.2).round() as i32;
        let d = x as i32 - sx - sway;
        let k = (y + i as u32 * 3) % 5;
        if d == 0 {
            return hex(0x4B6A35);
        }
        if k < 2 && d.abs() <= 2 - k as i32 {
            return pal(&[0x557A3B, 0x668C46, 0x7A9E55], rnd(x, y, 631));
        }
    }
    CLEAR
}

fn cactus(x: u32, y: u32) -> Rgba {
    // Ribs, and pale spines along every other one.
    if x % 4 == 2 && y % 4 == 1 + x / 4 % 2 {
        return hex(0xD9D8A8);
    }
    pal(&[0x47703F, 0x548049, 0x619054, 0x70A061], [0.05, 0.45, 0.8, 0.5][(x % 4) as usize] + (rnd(x, y, 635) - 0.5) * 0.2)
}

const PUMPKIN: [u32; 4] = [0xB8641F, 0xCB752A, 0xD98737, 0xE59A4A];

fn pumpkin_side(x: u32, y: u32) -> Rgba {
    let rib = [0.0, 0.45, 0.75, 0.9, 0.6][(x % 5) as usize];
    pal(&PUMPKIN, rib - if !(1..14).contains(&y) { 0.25 } else { 0.0 } + (rnd(x, y, 641) - 0.5) * 0.15)
}

fn pumpkin_top(x: u32, y: u32) -> Rgba {
    let (dx, dy) = (x as f32 - 7.5, y as f32 - 7.5);
    let r = (dx * dx + dy * dy).sqrt();
    if r < 2.0 {
        return pal(&[0x5D7038, 0x718547], rnd(x, y, 643));
    }
    let a = (dy.atan2(dx) * 10.0 / std::f32::consts::TAU).rem_euclid(1.0);
    pal(&PUMPKIN, if a < 0.22 { 0.0 } else { 0.35 + a * 0.4 })
}

/// `glow`: what shows through the holes.
fn jack_lantern_with(glow: &[u32; 3], x: u32, y: u32) -> Rgba {
    let rows = [
        "", "", "", "", "   ##      ##", "  ####    ####", "  ####    ####", "", "       ##", "", "  #          #", "  ###  ##  ###", "   ####  ####", "    ########", "",
        "",
    ];
    if picture(&rows, &[(b'#', 0)], x, y)[3] > 0.0 {
        return pal(glow, value_noise(x, y, 4, 645));
    }
    let c = pumpkin_side(x, y);
    [c[0] * 0.92, c[1] * 0.92, c[2] * 0.92, 1.0]
}

fn jack_lantern(x: u32, y: u32) -> Rgba {
    jack_lantern_with(&[0xF6B64A, 0xFCD070, 0xFFE79C], x, y)
}

fn jack_lantern_low(x: u32, y: u32) -> Rgba {
    jack_lantern_with(&[0x9C4E1C, 0xBC6A26, 0xD98A38], x, y)
}

fn jack_lantern_out(x: u32, y: u32) -> Rgba {
    jack_lantern_with(&[0x2A170C, 0x351E10, 0x412716], x, y)
}

pub(super) const GENERATORS: &[(&str, Painter)] = &[
    ("leaf_litter", leaf_litter),
    ("leaf_litter_side", leaf_litter_side),
    ("spore_turf", spore_turf),
    ("spore_turf_side", spore_turf_side),
    ("red_sand", red_sand),
    ("red_rock", red_rock),
    ("ochre_rock", ochre_rock),
    ("ice", ice),
    ("marble", marble),
    ("sky_quartz", sky_quartz),
    ("dawn_quartz", dawn_quartz),
    ("cloud", cloud),
    ("rose_cloud", rose_cloud),
    ("dusk_cloud", dusk_cloud),
    ("red_bricks", red_bricks),
    ("marble_bricks", marble_bricks),
    ("mushroom_stem", mushroom_stem),
    ("mushroom_flesh", mushroom_flesh),
    ("red_cap", red_cap),
    ("violet_cap", violet_cap),
    ("glowcap", glowcap),
    ("amber_leaves", amber_leaves),
    ("scarlet_leaves", scarlet_leaves),
    ("golden_leaves", golden_leaves),
    ("needles", needles),
    ("snowy_needles", snowy_needles),
    ("amber_sapling", amber_sapling),
    ("fir_sapling", fir_sapling),
    ("toadstool", toadstool),
    ("glowshroom", glowshroom),
    ("dry_shrub", dry_shrub),
    ("frostbell", frostbell),
    ("starflower", starflower),
    ("prism_shard", prism_shard),
    ("vine", vine),
    ("cactus", cactus),
    ("pumpkin_side", pumpkin_side),
    ("pumpkin_top", pumpkin_top),
    ("jack_lantern", jack_lantern),
    ("jack_lantern_low", jack_lantern_low),
    ("jack_lantern_out", jack_lantern_out),
];
