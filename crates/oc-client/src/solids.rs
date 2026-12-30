//! Items that are solid things: ingots, food, buckets, machines and tools
//! that run. Each is a few boxes. Vehicles, doors and wheels are the same as
//! in the world, made small.

use std::f32::consts::{FRAC_PI_8, TAU};

use glam::{Affine3A, Quat, Vec3};
use oc_core::{ItemId, blocks};

use crate::body::push_parachute;
use crate::item_art::{Hold, ItemArt, ItemModel, ItemVoxel, Moves};
use crate::render::textures::TextureSet;
use crate::render::{BOX_BLOCK, BOX_PART, ModelBatch, ModelInstance};
use crate::{moving, rides};

/// From and to, in sixteenths of a block, and what it's made of. A texture
/// is cut by where in the block a box is, as with blocks.
type Part = ([i8; 3], [i8; 3], &'static str);

const fn ingot(of: &'static str) -> [Part; 2] {
    [([1, 0, 4], [15, 3, 12], of), ([2, 3, 5], [14, 5, 11], of)]
}

/// A rough lump.
const fn lump(of: &'static str) -> [Part; 6] {
    [
        ([3, 0, 4], [12, 7, 12], of),
        ([5, 7, 5], [11, 10, 10], of),
        ([12, 0, 5], [14, 5, 11], of),
        ([2, 1, 6], [3, 5, 11], of),
        ([4, 1, 12], [10, 6, 14], of),
        ([5, 0, 2], [11, 5, 4], of),
    ]
}

/// A slab of meat.
const fn slab(of: &'static str) -> [Part; 4] {
    [([2, 0, 4], [14, 3, 12], of), ([4, 0, 12], [13, 3, 14], of), ([3, 0, 2], [10, 3, 4], of), ([14, 0, 5], [15, 3, 11], of)]
}

/// The leg of a bird, on its bone.
const fn leg(of: &'static str) -> [Part; 8] {
    [
        ([7, 0, 4], [14, 7, 12], of),
        ([8, 7, 5], [13, 8, 11], of),
        ([14, 1, 5], [15, 6, 11], of),
        ([6, 1, 5], [7, 6, 11], of),
        ([4, 2, 6], [6, 5, 10], of),
        ([1, 3, 7], [4, 5, 9], "bone"),
        ([0, 2, 6], [2, 4, 9], "bone"),
        ([0, 4, 8], [2, 6, 10], "bone"),
    ]
}

const fn root(of: &'static str) -> [Part; 5] {
    [([3, 0, 5], [13, 6, 11], of), ([4, 6, 6], [12, 7, 10], of), ([4, 1, 11], [11, 5, 12], of), ([1, 1, 6], [3, 5, 10], of), ([13, 1, 6], [14, 5, 10], of)]
}

/// A drum of something wound up.
const fn spool(of: &'static str) -> [Part; 7] {
    [
        ([3, 0, 3], [13, 2, 13], "planks"),
        ([3, 11, 3], [13, 13, 13], "planks"),
        ([5, 2, 5], [11, 11, 11], of),
        ([4, 3, 6], [12, 10, 10], of),
        ([6, 3, 4], [10, 10, 12], of),
        ([7, 13, 7], [9, 14, 9], "dark"),
        ([11, 3, 11], [13, 4, 12], of),
    ]
}

/// A pail of tin, with a wooden grip on its handle.
const fn pail(inside: &'static str, full: i8) -> [Part; 11] {
    [
        ([4, 0, 4], [12, 1, 12], "tin"),
        ([3, 1, 3], [13, 11, 4], "tin"),
        ([3, 1, 12], [13, 11, 13], "tin"),
        ([3, 1, 4], [4, 11, 12], "tin"),
        ([12, 1, 4], [13, 11, 12], "tin"),
        ([4, 1, 4], [12, full, 12], inside),
        ([2, 9, 7], [3, 15, 9], "dark"),
        ([13, 9, 7], [14, 15, 9], "dark"),
        ([2, 15, 7], [5, 16, 9], "dark"),
        ([11, 15, 7], [14, 16, 9], "dark"),
        ([5, 14, 7], [11, 16, 9], "hardwood_planks"),
    ]
}

const SOLIDS: &[(&str, &[Part])] = &[
    // A stretch of it, as it stands between two others.
    ("fence", &[([0, 0, 6], [4, 16, 10], "planks"), ([12, 0, 6], [16, 16, 10], "planks"), ([4, 5, 7], [12, 8, 9], "planks"), ([4, 11, 7], [12, 14, 9], "planks")]),
    ("iron", &ingot("iron")),
    ("steel", &ingot("steel")),
    ("copper", &ingot("copper")),
    ("brick", &[([1, 0, 4], [15, 6, 12], "brick")]),
    ("coal", &lump("coal")),
    ("raw_iron", &lump("raw_iron")),
    ("raw_copper", &lump("raw_copper")),
    ("charcoal", &[([1, 0, 5], [14, 5, 11], "charcoal"), ([2, 5, 6], [12, 7, 10], "charcoal"), ([5, 1, 11], [15, 5, 13], "charcoal"), ([4, 0, 3], [10, 4, 5], "charcoal")]),
    ("sulfur", &[
        ([3, 0, 3], [13, 2, 13], "sulfur"),
        ([5, 2, 5], [9, 12, 9], "sulfur"),
        ([9, 2, 4], [12, 7, 8], "sulfur"),
        ([4, 2, 9], [7, 8, 12], "sulfur"),
        ([8, 2, 9], [12, 5, 12], "sulfur"),
        ([6, 12, 6], [8, 13, 8], "sulfur"),
    ]),
    ("resin", &[
        ([2, 0, 4], [13, 4, 13], "resin"),
        ([4, 0, 2], [11, 3, 15], "resin"),
        ([13, 0, 6], [15, 2, 11], "resin"),
        ([4, 4, 5], [11, 6, 11], "resin"),
    ]),
    ("powder", &[([2, 0, 2], [14, 2, 14], "powder"), ([3, 2, 4], [13, 4, 13], "powder"), ([5, 4, 5], [11, 6, 11], "powder"), ([6, 6, 6], [9, 8, 9], "powder")]),
    ("cloth", &[([1, 0, 3], [15, 3, 13], "cloth"), ([2, 3, 3], [15, 6, 13], "cloth"), ([1, 6, 4], [14, 9, 13], "cloth")]),
    ("wire", &spool("wire")),
    ("cable", &spool("cable")),
    ("bread", &[([1, 0, 4], [15, 5, 12], "bread"), ([2, 5, 5], [14, 8, 11], "bread")]),
    ("potato", &root("potato")),
    ("baked_potato", &[
        ([3, 0, 5], [13, 6, 11], "baked_potato"),
        ([4, 1, 11], [11, 5, 12], "baked_potato"),
        ([1, 1, 6], [3, 5, 10], "baked_potato"),
        ([13, 1, 6], [14, 5, 10], "baked_potato"),
        ([4, 6, 5], [12, 7, 7], "baked_potato"),
        ([4, 6, 9], [12, 7, 11], "baked_potato"),
        ([4, 6, 7], [12, 8, 9], "butter"),
    ]),
    ("carrot", &[([9, 0, 5], [13, 6, 11], "carrot"), ([5, 1, 6], [9, 5, 10], "carrot"), ([2, 2, 7], [5, 4, 9], "carrot"), ([0, 2, 7], [2, 3, 8], "carrot"), ([13, 2, 7], [16, 4, 8], "leaf"), ([13, 4, 8], [16, 7, 10], "leaf"), ([13, 1, 9], [15, 3, 11], "leaf")]),
    ("fruit", &[([4, 0, 4], [12, 9, 12], "fruit"), ([3, 1, 5], [4, 8, 11], "fruit"), ([12, 1, 5], [13, 8, 11], "fruit"), ([5, 1, 12], [11, 8, 13], "fruit"), ([5, 1, 3], [11, 8, 4], "fruit"), ([7, 9, 7], [9, 12, 9], "log_side"), ([9, 11, 7], [13, 12, 10], "leaf")]),
    ("egg", &[
        ([4, 1, 4], [12, 8, 12], "egg"),
        ([3, 2, 5], [13, 7, 11], "egg"),
        ([5, 2, 3], [11, 7, 13], "egg"),
        ([5, 0, 5], [11, 1, 11], "egg"),
        ([5, 8, 5], [11, 11, 11], "egg"),
        ([6, 11, 6], [10, 12, 10], "egg"),
    ]),
    ("fried_egg", &[([2, 0, 3], [13, 1, 13], "egg"), ([13, 0, 5], [15, 1, 11], "egg"), ([4, 0, 13], [10, 1, 15], "egg"), ([5, 0, 1], [11, 1, 3], "egg"), ([5, 1, 5], [11, 3, 11], "fried_egg"), ([6, 3, 6], [10, 4, 10], "fried_egg")]),
    ("beef", &slab("beef")),
    ("steak", &slab("steak")),
    ("pork", &slab("pork")),
    ("cooked_pork", &slab("cooked_pork")),
    ("mutton", &[([5, 0, 4], [14, 3, 13], "mutton"), ([7, 0, 2], [13, 3, 4], "mutton"), ([14, 0, 5], [15, 3, 11], "mutton"), ([1, 1, 8], [5, 3, 10], "bone"), ([0, 0, 7], [1, 3, 11], "bone")]),
    ("cooked_mutton", &[([5, 0, 4], [14, 3, 13], "cooked_mutton"), ([7, 0, 2], [13, 3, 4], "cooked_mutton"), ([14, 0, 5], [15, 3, 11], "cooked_mutton"), ([1, 1, 8], [5, 3, 10], "bone"), ([0, 0, 7], [1, 3, 11], "bone")]),
    ("chicken", &leg("chicken")),
    ("cooked_chicken", &leg("cooked_chicken")),
    ("bucket", &pail("dark", 2)),
    ("water_bucket", &pail("water", 9)),
];

/// The solid an item is, if it's one.
pub fn of(item: ItemId, art: &ItemArt, t: &TextureSet) -> Option<ItemModel> {
    let block = |voxels: Vec<ItemVoxel>| Some(ItemModel { voxels: voxels.into(), hold: Hold::Block, ..Default::default() });
    let name = item.def().name;
    let mut out = ModelBatch::default();
    let still = Affine3A::IDENTITY;
    match name {
        "drill" => return Some(running(drill(t))),
        "saw" => return Some(running(saw(t))),
        "door" => {
            let leaf = |up: f32, b| part([4.0, up, 7.0], [12.0, up + 8.0, 8.5], [0.0, 0.0, 0.0], [16, 16, 3], art.faces(b)[2]);
            return block(vec![leaf(0.0, blocks::DOOR), leaf(8.0, blocks::DOOR_UPPER_E)]);
        }
        "auto_door" => moving::push_shut_door(&mut out, art),
        "windmill" => moving::push_mill(&mut out, art, Vec3::Z, TAU / 16.0),
        "water_wheel" => moving::push_wheel(&mut out, art, 1.4, Vec3::Z),
        "parachute" => push_parachute(&mut out, art, 0.4, Vec3::ZERO, Quat::IDENTITY, false, 0, 1.0, 0.0),
        "balloon" => rides::push_balloon(&mut out, art, still, 0, false),
        "cannon" => rides::push_cannon(&mut out, art, still, 0.5, None, 0),
        "electric_cannon" => rides::push_cannon(&mut out, art, still, 0.5, Some(false), 0),
        "cargo_bag" => rides::push_bag(&mut out, art, still, 0),
        "lift_platform" => rides::push_platform(&mut out, art, still, 0),
        "hover_skiff" => rides::push_skiff(&mut out, art, still, 0, false),
        _ => {}
    }
    if !out.boxes.is_empty() {
        return block(small(&out));
    }
    let (_, parts) = SOLIDS.iter().find(|s| s.0 == name)?;
    block(parts.iter().map(|&(lo, hi, of)| cut(lo.map(|v| v as f32), hi.map(|v| v as f32), t.layer(of))).collect())
}

/// Made as big as a block.
fn small(b: &ModelBatch) -> Vec<ItemVoxel> {
    let axes = |a: &[[f32; 4]; 3]| a.map(|a| Vec3::new(a[0], a[1], a[2]));
    let (lo, hi) = b.boxes.iter().fold((Vec3::INFINITY, Vec3::NEG_INFINITY), |(lo, hi), b| {
        let (c, r) = (Vec3::from(b.center), axes(&b.axes).iter().map(|a| a.abs()).sum::<Vec3>());
        (lo.min(c - r), hi.max(c + r))
    });
    let k = 1.0 / (hi - lo).max_element();
    let of = |b: &crate::render::BoxInstance| {
        // One texture on every side of it, whole.
        let tex = if b.tex[0] == BOX_BLOCK { [BOX_PART, b.tex[1], 16 | 16 << 6 | 16 << 12, 0] } else { b.tex };
        ItemVoxel { center: (Vec3::from(b.center) - (lo + hi) * 0.5) * k, axes: axes(&b.axes).map(|a| a * k), tex, moves: Moves::Still }
    };
    b.boxes.iter().map(of).collect()
}

fn cut(lo: [f32; 3], hi: [f32; 3], layer: u16) -> ItemVoxel {
    let size = std::array::from_fn(|i| (hi[i] - lo[i]).round().max(1.0) as u32);
    part(lo, hi, lo.map(|v| v.rem_euclid(16.0).floor()), size, layer)
}

/// A box from `lo` to `hi`, in sixteenths, that shows a piece `size` big of
/// its texture, from `low` on.
fn part(lo: [f32; 3], hi: [f32; 3], low: [f32; 3], size: [u32; 3], layer: u16) -> ItemVoxel {
    let (l, h) = (Vec3::from(lo) / 16.0, Vec3::from(hi) / 16.0);
    let six = |v: [u32; 3]| v[0] | v[1] << 6 | v[2] << 12;
    ItemVoxel::upright((l + h) * 0.5 - 0.5, (h - l) * 0.5, [BOX_PART, ModelInstance::pack_layers(layer, layer, layer), six(size), six(low.map(|v| v as u32))])
}

// --- tools that run ---------------------------------------------------------------

/// Held in both hands, and pointed at what it's for, along -z.
fn running(voxels: Vec<ItemVoxel>) -> ItemModel {
    // The hand is on its back handle.
    let grip = Vec3::new(0.0, -0.02, 0.5);
    let tip = Vec3::NEG_Z * 0.9;
    ItemModel { voxels: voxels.into(), hold: Hold::Grip, grip, tip, ..Default::default() }
}

/// What a drill and a saw have in common: a round case of dark wood in brass
/// bands with copper wound round it, a handle behind and one on top, and a
/// battery under it.
const CASE: [([f32; 3], [f32; 3], &str); 17] = [
    ([5.0, 4.0, 5.0], [11.0, 12.0, 15.0], "tool_wood"),
    ([4.0, 5.0, 5.0], [12.0, 11.0, 15.0], "tool_wood"),
    ([4.7, 3.7, 4.0], [11.3, 12.3, 5.5], "brass"),
    ([3.7, 4.7, 4.0], [12.3, 11.3, 5.5], "brass"),
    ([4.7, 3.7, 14.0], [11.3, 12.3, 15.5], "brass"),
    ([3.7, 4.7, 14.0], [12.3, 11.3, 15.5], "brass"),
    ([4.6, 3.6, 7.0], [11.4, 12.4, 11.0], "winding"),
    ([3.6, 4.6, 7.0], [12.4, 11.4, 11.0], "winding"),
    // On top.
    ([7.2, 12.0, 9.4], [8.8, 14.0, 10.4], "brass"),
    ([7.2, 12.0, 4.4], [8.8, 14.0, 5.4], "brass"),
    ([7.0, 13.4, 4.0], [9.0, 15.0, 10.8], "tool_grip"),
    // Behind.
    ([7.2, 10.0, 15.5], [8.8, 11.6, 19.0], "brass"),
    ([7.2, 4.4, 15.5], [8.8, 6.0, 19.0], "brass"),
    ([6.8, 3.4, 18.0], [9.2, 12.6, 20.4], "tool_grip"),
    // Its battery.
    ([5.0, 0.0, 7.5], [11.0, 3.6, 14.0], "tool_wood"),
    ([4.7, 0.6, 8.4], [11.3, 1.6, 13.1], "brass"),
    ([6.0, 1.9, 7.2], [10.0, 3.1, 7.6], "charge"),
];

fn case(t: &TextureSet) -> Vec<ItemVoxel> {
    CASE.iter().map(|&(lo, hi, of)| cut(lo, hi, t.layer(of))).collect()
}

/// A great bit: rings of steel, each turned on from the last and smaller.
fn drill(t: &TextureSet) -> Vec<ItemVoxel> {
    let mut out = case(t);
    let mut ring = |from: f32, to: f32, r: f32, turn: f32, of: &str| {
        let mut v = cut([8.0 - r, 8.0 - r, from], [8.0 + r, 8.0 + r, to], t.layer(of));
        // About its own middle, which is the bit's.
        v.axes = v.axes.map(|a| Quat::from_rotation_z(turn) * a);
        v.moves = Moves::Spins;
        out.push(v);
    };
    ring(2.0, 4.0, 2.6, 0.0, "gunmetal");
    ring(2.4, 3.6, 2.6, FRAC_PI_8 * 2.0, "gunmetal");
    const RINGS: usize = 11;
    for i in 0..RINGS {
        let k = i as f32 / RINGS as f32;
        let (from, r) = (2.0 - 1.8 * (i + 1) as f32, 4.2 * (1.0 - k * 0.94));
        ring(from, from + 1.8, r, i as f32 * FRAC_PI_8 * 0.75, if i % 2 == 0 { "bit" } else { "bit_dark" });
    }
    out
}

/// A bar with a chain of teeth going round it.
fn saw(t: &TextureSet) -> Vec<ItemVoxel> {
    let mut out = case(t);
    let [bar, chain, iron] = ["bit", "bit_dark", "gunmetal"].map(|n| t.layer(n));
    out.push(cut([5.8, 4.6, 2.4], [10.2, 11.4, 4.0], iron));
    out.push(cut([7.6, 5.0, -13.0], [8.4, 11.0, 3.0], bar));
    out.push(cut([7.6, 6.0, -14.0], [8.4, 10.0, -13.0], bar));
    out.push(cut([7.3, 11.0, -13.0], [8.7, 11.6, 3.0], chain));
    out.push(cut([7.3, 4.4, -13.0], [8.7, 5.0, 3.0], chain));
    out.push(cut([7.3, 5.4, -14.6], [8.7, 10.6, -14.0], chain));
    for i in 0..7 {
        let z = -12.0 + i as f32 * 2.0;
        for (y, by) in [(11.6, -2.0 / 16.0), (3.6, 2.0 / 16.0)] {
            let mut v = cut([7.2, y, z], [8.8, y + 0.8, z + 1.0], bar);
            v.moves = Moves::Runs(by);
            out.push(v);
        }
    }
    out
}

/// Whether an item is one of those.
pub fn runs(item: ItemId) -> bool {
    item.tool().is_some_and(|t| t.kind.is_charged())
}
