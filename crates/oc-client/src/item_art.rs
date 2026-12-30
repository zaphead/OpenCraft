//! How items look: as pictures or little solids in the inventory, and as
//! solids in the hand and on the ground.

use std::f32::consts::FRAC_PI_4;
use std::sync::Arc;

use glam::{Affine3A, IVec3, Quat, Vec3};
use oc_core::block::{Boxes, Shape, SubBox, ToolKind};
use oc_core::{BlockId, ItemId, ItemStack, blocks};
use rustc_hash::FxHashMap;

use crate::render::textures::{CRACK_NAMES, CRACK_STAGES, TEX_SIZE, TORCH_HEAD, TextureSet};
use crate::render::tool_art;
use crate::render::ui::UiBatch;
use crate::render::{BOX_EMISSIVE, BOX_ITEM, BOX_PART, BoxInstance, ModelInstance};
use crate::solids;

/// One box of an item's 3D model. Positions are in item space, where a block
/// or a sprite spans -0.5..0.5.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemVoxel {
    pub center: Vec3,
    /// Its own axes, as long as half its sizes.
    pub axes: [Vec3; 3],
    /// As in a [`BoxInstance`].
    pub tex: [u32; 4],
    pub moves: Moves,
}

/// What a part of a tool does while the tool runs.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub enum Moves {
    #[default]
    Still,
    /// Goes round the model's own z axis: a drill's bit.
    Spins,
    /// Goes along by this much, again and again: a saw's teeth.
    Runs(f32),
}

impl ItemVoxel {
    pub fn upright(center: Vec3, half: Vec3, tex: [u32; 4]) -> Self {
        Self { center, axes: [Vec3::X * half.x, Vec3::Y * half.y, Vec3::Z * half.z], tex, moves: Moves::Still }
    }
}

/// Size and lowest corner of a piece of a block, in sixteenths, as
/// [`BOX_PART`] takes them.
pub fn part_tex((lo, hi): SubBox) -> [u32; 2] {
    let pack = |v: [u8; 3]| v[0] as u32 | (v[1] as u32) << 6 | (v[2] as u32) << 12;
    [pack(std::array::from_fn(|i| hi[i] - lo[i])), pack(lo)]
}

/// How an item sits in the hand.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Hold {
    /// Gripped by its handle, head up: tools, sticks and torches.
    #[default]
    Handle,
    /// Gripped from below, pointing ahead: drills and saws.
    Grip,
    /// Held up flat: materials such as coal.
    Flat,
    /// Carried like a small block: stairs, fences.
    Block,
}

/// An item drawn in 3D.
#[derive(Clone, Debug, Default)]
pub struct ItemModel {
    pub voxels: Arc<[ItemVoxel]>,
    /// Bright pixels glow (a torch's flame).
    pub emissive: bool,
    pub hold: Hold,
    /// Where the hand closes, in item space: near the handle's end.
    pub grip: Vec3,
    /// The top of the drawing (a torch's head).
    pub tip: Vec3,
    /// A torch's flame burns on its tip: the first layer of its drawings.
    pub flame: Option<u16>,
}

/// Half the size of a held flame's sheets, as in the world (`flame` in
/// mesher.rs), in item space.
pub const FLAME_HALF: Vec3 = Vec3::new(4.24 / 16.0, 4.0 / 16.0, 0.002);

impl ItemModel {
    /// Where its light comes from.
    pub fn glow(&self) -> Vec3 {
        self.tip + if self.flame.is_some() { Vec3::Y * 3.0 / 16.0 } else { Vec3::ZERO }
    }

    /// Adds the model's boxes, placed by `frame` (item space to
    /// camera-relative), with box `flags` (e.g. [`crate::render::BOX_VIEWMODEL`]).
    /// `turn`: how far round it has gone, for one that runs, in radians.
    pub fn push(&self, out: &mut Vec<BoxInstance>, frame: Affine3A, light: u32, flags: u32, turn: f32) {
        let flags = flags | if self.emissive { BOX_EMISSIVE } else { 0 };
        let spun = frame * Affine3A::from_rotation_z(turn);
        for v in self.voxels.iter() {
            let frame = match v.moves {
                Moves::Still => frame,
                Moves::Spins => spun,
                Moves::Runs(by) => frame * Affine3A::from_translation(Vec3::Z * by * (turn / std::f32::consts::FRAC_PI_2).fract()),
            };
            let [mode, a, b, c] = v.tex;
            out.push(BoxInstance::new(frame.transform_point3(v.center), v.axes.map(|a| frame.transform_vector3(a)), light, [mode | flags, a, b, c]));
        }
        if let Some(layer) = self.flame {
            // Two crossed sheets.
            for turn in [FRAC_PI_4, -FRAC_PI_4] {
                let sheet = frame * Affine3A::from_rotation_translation(Quat::from_rotation_y(turn), self.glow());
                let axes = [Vec3::X, Vec3::Y, Vec3::Z].map(|a| sheet.transform_vector3(a * FLAME_HALF));
                out.push(BoxInstance::new(sheet.translation.into(), axes, light, [BOX_ITEM | flags, layer as u32, 16 << 10 | 16 << 15, 0]));
            }
        }
    }
}

/// Extrudes a 16×16 RGBA sprite into pixel boxes, each opaque pixel
/// `depth[y * 16 + x]` pixels thick (centred on the sprite's plane): each
/// row's runs of equally thick pixels become boxes, and runs repeated on
/// the rows below merge into one taller box.
pub fn extrude(rgba: &[u8], depth: &[f32; 256], layer: u16) -> Vec<ItemVoxel> {
    let n = TEX_SIZE as usize;
    let thick = |x: usize, y: usize| if rgba.get((y * n + x) * 4 + 3).is_some_and(|&a| a >= 128) { depth[y * n + x] } else { 0.0 };
    // (x0, x1, y0, y1, depth) runs, ends exclusive.
    let mut runs: Vec<(usize, usize, usize, usize, f32)> = Vec::new();
    let mut open: Vec<usize> = Vec::new();
    for y in 0..n {
        let mut row = Vec::new();
        let mut x = 0;
        while x < n {
            let d = thick(x, y);
            if d > 0.0 {
                let start = x;
                while x < n && thick(x, y) == d {
                    x += 1;
                }
                row.push((start, x, d));
            } else {
                x += 1;
            }
        }
        let mut still_open = Vec::new();
        for (x0, x1, d) in row {
            match open.iter().position(|&i| runs[i].0 == x0 && runs[i].1 == x1 && runs[i].3 == y && runs[i].4 == d) {
                Some(k) => {
                    let i = open.remove(k);
                    runs[i].3 = y + 1;
                    still_open.push(i);
                }
                None => {
                    runs.push((x0, x1, y, y + 1, d));
                    still_open.push(runs.len() - 1);
                }
            }
        }
        open = still_open;
    }
    let px = 1.0 / n as f32;
    runs.into_iter()
        .map(|(x0, x1, y0, y1, d)| {
            ItemVoxel::upright(
                Vec3::new((x0 + x1) as f32 * 0.5 * px - 0.5, 0.5 - (y0 + y1) as f32 * 0.5 * px, 0.0),
                Vec3::new((x1 - x0) as f32 * 0.5 * px, (y1 - y0) as f32 * 0.5 * px, d * 0.5 * px),
                [BOX_ITEM, layer as u32, x0 as u32 | (y0 as u32) << 5 | (x1 as u32) << 10 | (y1 as u32) << 15, 0],
            )
        })
        .collect()
}

/// The boxes to show for a block on its own: a length of fence, a stretch
/// of bridge without its handrails.
fn shown_boxes(b: BlockId) -> Boxes {
    match b.def().shape {
        Shape::Fence | Shape::Pipe => b.boxes_at(|d| if d.x != 0 { b } else { blocks::AIR }),
        // Standing on the ground, though their first form is on a wall.
        Shape::Fitting(..) => Boxes::of(b.placed_variant(IVec3::Y, 0).unwrap_or(b).def().shape.boxes()),
        s => Boxes::of(s.boxes()),
    }
}

/// Boxes cut out of a block's place, textured as they would be there.
pub fn cut_out(boxes: &[SubBox], [top, bottom, side]: [u16; 3]) -> Vec<ItemVoxel> {
    let faces = ModelInstance::pack_layers(top, bottom, side);
    let cut = |&(lo, hi): &SubBox| {
        let at = |v: [u8; 3]| Vec3::from(v.map(|v| v as f32 / 16.0));
        let ([size, low], l, h) = (part_tex((lo, hi)), at(lo), at(hi));
        ItemVoxel::upright((l + h) * 0.5 - 0.5, (h - l) * 0.5, [BOX_PART, faces, size, low])
    };
    boxes.iter().map(cut).collect()
}

/// A block's own boxes as an item model.
fn part_model(b: BlockId, faces: [u16; 3]) -> ItemModel {
    let emissive = b.def().emits() || b.def().shines;
    ItemModel { voxels: cut_out(&shown_boxes(b), faces).into(), emissive, hold: Hold::Block, ..Default::default() }
}

// --- icons --------------------------------------------------------------------------

/// One face of an icon, on a square from 0 to 1.
#[derive(Clone, Copy, Debug)]
pub struct IconFace {
    /// Across, down, and how near.
    at: [[f32; 3]; 4],
    uv: [[f32; 2]; 4],
    shade: u8,
    layer: u16,
}

/// A solid is looked down on from one corner, so that three sides of a cube
/// show, with all its edges as long as each other.
fn spot(p: Vec3) -> [f32; 3] {
    [(p.x - p.z) * 0.45, (p.x + p.z) * 0.225 - p.y * 0.55, (p.x + p.z) * 0.612 + p.y * 0.5]
}

/// The three axes of each side of a box, as in model.wgsl: out of it, and
/// along its texture.
const SIDES: [[Vec3; 3]; 6] = [
    [Vec3::X, Vec3::NEG_Z, Vec3::Y],
    [Vec3::NEG_X, Vec3::Z, Vec3::Y],
    [Vec3::Y, Vec3::X, Vec3::NEG_Z],
    [Vec3::NEG_Y, Vec3::X, Vec3::Z],
    [Vec3::Z, Vec3::X, Vec3::Y],
    [Vec3::NEG_Z, Vec3::NEG_X, Vec3::Y],
];

/// Draws a solid as an icon: as big as fits, but no more than `most` times
/// as big as a block in the same place.
fn solid_icon(voxels: &[ItemVoxel], most: f32) -> Vec<IconFace> {
    let (mut lo, mut hi) = (Vec3::INFINITY, Vec3::NEG_INFINITY);
    let mut faces = Vec::new();
    for v in voxels {
        let part = |p: Vec3| v.center + v.axes[0] * p.x + v.axes[1] * p.y + v.axes[2] * p.z;
        let [_, layers, size, low] = v.tex;
        let sixes = |v: u32| Vec3::new((v & 63) as f32, (v >> 6 & 63) as f32, (v >> 12 & 63) as f32);
        for (i, [n, u, up]) in SIDES.into_iter().enumerate() {
            let out = (part(n) - v.center).normalize_or_zero();
            if spot(out)[2] < 1e-3 {
                continue;
            }
            // From the top left, clockwise.
            let corners = [n - u + up, n + u + up, n + u - up, n - u - up];
            let at = corners.map(|c| spot(part(c)));
            for p in at.map(Vec3::from) {
                (lo, hi) = (lo.min(p), hi.max(p));
            }
            let uv = corners.map(|c| {
                let p = (c * 0.5 + 0.5) * sixes(size) + sixes(low);
                let [s, t] = match i {
                    0 => [-p.z, -p.y],
                    1 => [p.z, -p.y],
                    2 => [p.x, p.z],
                    3 => [p.x, -p.z],
                    4 => [p.x, -p.y],
                    _ => [-p.x, -p.y],
                };
                [s / 16.0, t / 16.0]
            });
            // Lit from above, and more on the left.
            let shade = out.y * out.y * 255.0 + out.z * out.z * 205.0 + out.x * out.x * 160.0;
            let layer = layers >> [20, 20, 0, 10, 20, 20][i] & 1023;
            faces.push(IconFace { at, uv, shade: shade as u8, layer: layer as u16 });
        }
    }
    let (size, mid) = (hi - lo, (lo + hi) * 0.5);
    let zoom = (0.99 / size.x.max(size.y)).min(most);
    for f in &mut faces {
        f.at = f.at.map(|[x, y, near]| [0.5 + (x - mid.x) * zoom, 0.5 + (y - mid.y) * zoom, 0.5 + (near - mid.z) / size.z.max(1e-3) * 0.9]);
    }
    // From front to back: what's behind isn't drawn, even seen through.
    let near = |f: &IconFace| f.at.iter().map(|p| p[2]).sum::<f32>();
    faces.sort_by(|a, b| near(b).total_cmp(&near(a)));
    faces
}

fn flat_icon(layer: u16) -> Vec<IconFace> {
    vec![IconFace { at: [[0.0; 3], [1.0, 0.0, 0.0], [1.0, 1.0, 0.0], [0.0, 1.0, 0.0]], uv: [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]], shade: 255, layer }]
}

// --- all of them ----------------------------------------------------------------------

/// A torch's stick is two pixels thick, its wrapped head four.
fn torch_depth() -> [f32; 256] {
    std::array::from_fn(|i| if (6..9).contains(&(i / 16)) { 4.0 } else { 2.0 })
}

/// A sprite's grip (three pixels up from its lowest row, the centre of
/// that row's pixels) and tip (the centre of its top row), in item space.
fn anchors(rgba: &[u8]) -> (Vec3, Vec3) {
    let n = TEX_SIZE as usize;
    let rows: Vec<usize> = (0..n).filter(|&y| (0..n).any(|x| rgba.get((y * n + x) * 4 + 3).is_some_and(|&a| a >= 128))).collect();
    let (Some(&top), Some(&bottom)) = (rows.first(), rows.last()) else { return (Vec3::ZERO, Vec3::ZERO) };
    let centre = |y: usize| {
        let xs: Vec<usize> = (0..n).filter(|&x| rgba.get((y * n + x) * 4 + 3).is_some_and(|&a| a >= 128)).collect();
        let x = xs.iter().sum::<usize>() as f32 / xs.len().max(1) as f32 + 0.5;
        Vec3::new(x / n as f32 - 0.5, 0.5 - (y as f32 + 0.5) / n as f32, 0.0)
    };
    let grip_row = rows.iter().copied().rev().find(|&y| y + 3 <= bottom).unwrap_or(bottom);
    (centre(grip_row), centre(top))
}

/// Hides and cloth, for animals, sails and parachutes; and fire, and what it gives off.
const EXTRA_NAMES: [&str; 30] = [
    "flame_0", "smoke", "spark", "spray", "sail", "cow_hide", "cow_face", "pig_hide", "snout", "sheep_skin", "feathers", "beak", "comb", "dark", "wool", "fox_hide",
    "goat_hide", "horn", "snail_skin", "snail_shell", "shell_dark", "wing_blue", "wing_gold", "gunmetal", "canvas", "warning", "charge", "mill_cloth", "winding", "brass",
];

/// Texture layers for drawing blocks and items outside the terrain mesh.
#[derive(Clone, Default)]
pub struct ItemArt {
    /// Per block: top, bottom, and the side worth seeing.
    pub block_faces: Vec<[u16; 3]>,
    /// Per block: its other sides.
    pub(crate) sides: Vec<u16>,
    /// Per block: what colour it is from far above.
    pub colours: Vec<[u8; 3]>,
    /// Textures that belong to no block or item.
    pub(crate) extra: FxHashMap<&'static str, u16>,
    /// Per item: what's drawn of it in a slot.
    pub icons: Vec<Arc<[IconFace]>>,
    pub cracks: [u16; CRACK_STAGES],
    /// First of the player skin's 16 layers.
    pub skin: u16,
    /// Per item: its 3D model, for everything that isn't drawn as a cube.
    pub models: Vec<ItemModel>,
}

impl ItemArt {
    pub fn new(t: &TextureSet) -> Self {
        let block_faces: Vec<[u16; 3]> = BlockId::all()
            .map(|b| {
                let f = &b.def().textures;
                [t.layer(f.top), t.layer(f.bottom), t.layer(f.face())]
            })
            .collect();
        let sides = BlockId::all().map(|b| t.layer(b.def().textures.side)).collect();
        // The smallest of its pictures is a single dot.
        let dot = |layer: u16| t.mips.last().and_then(|m| m.get(layer as usize)).map_or([0; 3], |p| [p[0], p[1], p[2]]);
        let colours = block_faces.iter().map(|f| dot(f[0])).collect();
        let extra = EXTRA_NAMES.into_iter().map(|n| (n, t.layer(n))).collect();
        let mut art = Self { block_faces, sides, colours, extra, icons: Vec::new(), cracks: CRACK_NAMES.map(|n| t.layer(n)), skin: t.layer("skin_0"), models: Vec::new() };
        art.models = ItemId::all().map(|i| art.model_of(i, t)).collect();
        art.icons = ItemId::all().map(|i| art.icon_of(i, t).into()).collect();
        art
    }

    /// Materials, machines and vehicles are solids; tools are extruded from
    /// their upright profiles, thicker at the head; the rest is flat.
    fn model_of(&self, i: ItemId, t: &TextureSet) -> ItemModel {
        if let Some(solid) = solids::of(i, self, t) {
            return solid;
        }
        let sprite = i.def().texture;
        let (layer, depth, emissive, hold) = match i.shown_block() {
            Some(b) if matches!(b.def().shape, Shape::Torch) => (t.layer("torch"), torch_depth(), true, Hold::Handle),
            Some(_) if !sprite.is_empty() => (t.layer(sprite), [1.0; 256], false, Hold::Flat),
            Some(b) if b.def().shape.is_flat() => (t.layer(b.def().textures.side), [1.0; 256], false, Hold::Flat),
            Some(b) if b.def().shape == Shape::Cube => return ItemModel::default(),
            Some(b) => return part_model(b, self.faces(b)),
            None => match tool_art::by_icon(sprite) {
                // Held in the fingers, not by a handle.
                Some(tool) if i.tool().is_some_and(|t| matches!(t.kind, ToolKind::Lighter | ToolKind::Shears)) => (t.layer(tool.model), tool.depth(), false, Hold::Flat),
                Some(tool) => (t.layer(tool.model), tool.depth(), false, Hold::Handle),
                None => (t.layer(sprite), [1.0; 256], false, Hold::Flat),
            },
        };
        let Some(mut px) = t.mips.first().and_then(|m| m.get(layer as usize)).cloned() else { return ItemModel::default() };
        if emissive {
            // Only the wood is solid; the flame is drawn on its own.
            px[..(TORCH_HEAD * TEX_SIZE * 4) as usize].fill(0);
        }
        let flame = emissive.then(|| t.layer("flame_0"));
        let (grip, tip) = anchors(&px);
        ItemModel { voxels: extrude(&px, &depth, layer).into(), emissive, hold, grip, tip, flame }
    }

    fn icon_of(&self, i: ItemId, t: &TextureSet) -> Vec<IconFace> {
        let model = &self.models[i.0 as usize];
        let block = i.shown_block();
        // Nothing of a block is made to look much bigger than it is, but for
        // what's fixed to walls.
        let most = match block.map(|b| b.def().shape) {
            Some(Shape::Fitting(..)) | None => f32::INFINITY,
            _ => 1.25,
        };
        if matches!(model.hold, Hold::Block | Hold::Grip) {
            let mut faces = solid_icon(&model.voxels, most);
            self.turn_front(block, &mut faces);
            return faces;
        }
        match block {
            Some(b) if i.def().texture.is_empty() && b.def().shape == Shape::Cube => {
                let mut faces = solid_icon(&cut_out(&[([0; 3], [16; 3])], self.faces(b)), 1.0);
                self.turn_front(block, &mut faces);
                faces
            }
            Some(b) if i.def().texture.is_empty() => flat_icon(self.faces(b)[2]),
            _ if i.def().texture.is_empty() => Vec::new(),
            _ => flat_icon(t.layer(i.def().texture)),
        }
    }

    /// The side worth seeing shows on the left only.
    fn turn_front(&self, block: Option<BlockId>, faces: &mut [IconFace]) {
        let Some(b) = block else { return };
        let (front, plain) = (self.faces(b)[2], self.sides[b.0 as usize]);
        for f in faces.iter_mut().filter(|f| f.shade < 180 && f.layer == front) {
            f.layer = plain;
        }
    }

    /// The layer of one of [`EXTRA_NAMES`].
    pub fn extra(&self, name: &str) -> u16 {
        self.extra.get(name).copied().unwrap_or_default()
    }

    /// The item's 3D model (empty for cube blocks and unknown items).
    pub fn model(&self, i: ItemId) -> Option<&ItemModel> {
        self.models.get(i.0 as usize).filter(|m| !m.voxels.is_empty())
    }

    pub fn faces(&self, b: BlockId) -> [u16; 3] {
        self.block_faces.get(b.0 as usize).copied().unwrap_or_default()
    }

    /// Draws an item's icon filling `size`.
    pub fn icon(&self, ui: &mut UiBatch, x: f32, y: f32, size: f32, item: ItemId, alpha: u8) {
        let Some(faces) = self.icons.get(item.0 as usize) else { return };
        let solid = faces.len() > 1;
        if solid {
            ui.next_solid();
        }
        for f in faces.iter() {
            ui.textured_quad(f.at.map(|[a, b, near]| [x + a * size, y + b * size, near]), f.uv, [f.shade, f.shade, f.shade, alpha], f.layer);
        }
        if solid {
            ui.next_solid();
        }
    }

    /// An item icon with its stack size and durability bar.
    pub fn stack(&self, ui: &mut UiBatch, x: f32, y: f32, size: f32, s: f32, stack: &ItemStack) {
        self.icon(ui, x, y, size, stack.item, 255);
        if let Some(tool) = stack.item.tool()
            && stack.damage > 0
        {
            let left = 1.0 - stack.damage as f32 / tool.durability as f32;
            let (bx, by, bw) = (x + s, y + size - 2.0 * s, size - 2.0 * s);
            ui.rect(bx, by, bw, 2.0 * s, [16, 16, 16, 255]);
            let worn = [((1.0 - left) * 255.0) as u8, (left * 230.0) as u8 + 25, 40, 255];
            let color = if tool.kind.is_charged() { [118, 190, 224, 255] } else { worn };
            ui.rect(bx, by, (bw * left).max(s), s, color);
        }
        if stack.count > 1 {
            let text = stack.count.to_string();
            let tw = UiBatch::text_width(&text, s);
            // A dark edge all round, so that it stands out from anything.
            let (tx, ty) = (x + size - tw + s, y + size - 6.0 * s);
            for (dx, dy) in [(-s, 0.0), (s, 0.0), (0.0, -s), (0.0, s), (s, s)] {
                ui.text(tx + dx, ty + dy, s, [24, 21, 26, 230], &text);
            }
            ui.text(tx, ty, s, crate::gui::WHITE, &text);
        }
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extrusion_covers_every_opaque_pixel_once() {
        // An L: a 3-wide bar on rows 2..5 and a 6-wide foot on row 5.
        let mut px = vec![0u8; 16 * 16 * 4];
        let mut set = |x: usize, y: usize| px[(y * 16 + x) * 4 + 3] = 255;
        for y in 2..5 {
            for x in 4..7 {
                set(x, y);
            }
        }
        for x in 4..10 {
            set(x, 5);
        }
        let v = extrude(&px, &[2.0; 256], 7);
        assert_eq!(v.len(), 2, "the bar's rows merge into one box: {v:?}");
        let area: f32 = v.iter().map(|b| b.axes[0].x * b.axes[1].y * 4.0 * 256.0).sum();
        assert!((area - 15.0).abs() < 1e-3, "covers the 15 pixels: {area}");
        assert!(v.iter().all(|b| (b.axes[2].z - 1.0 / 16.0).abs() < 1e-6), "2 pixels deep");
        // The bar's box is the 3x3 rectangle at (4, 2).
        assert!(v.contains(&ItemVoxel::upright(
            Vec3::new(5.5 / 16.0 - 0.5, 0.5 - 3.5 / 16.0, 0.0),
            Vec3::new(1.5 / 16.0, 1.5 / 16.0, 1.0 / 16.0),
            [BOX_ITEM, 7, 4 | 2 << 5 | 7 << 10 | 5 << 15, 0],
        )));
        assert!(extrude(&[0u8; 16 * 16 * 4], &[1.0; 256], 7).is_empty());
        // Thicker pixels split a run, and the grip sits near the bottom.
        let mut depth = [2.0; 256];
        depth[5 * 16 + 9] = 1.0;
        assert_eq!(extrude(&px, &depth, 7).len(), 3);
        let (grip, tip) = anchors(&px);
        assert!((grip.y - (0.5 - 2.5 / 16.0)).abs() < 1e-6, "three rows up from row 5: {grip}");
        assert!((tip.y - (0.5 - 2.5 / 16.0)).abs() < 1e-6 && (tip.x - (5.5 / 16.0 - 0.5)).abs() < 1e-6, "{tip}");
    }

    #[test]
    fn every_item_shows_in_its_slot() {
        let art = ItemArt::new(&crate::render::textures::generate());
        for i in ItemId::all() {
            let faces = &art.icons[i.0 as usize];
            assert!(!faces.is_empty(), "{}", i.def().name);
            let inside = |v: f32| (-0.001..=1.001).contains(&v);
            assert!(faces.iter().all(|f| f.at.iter().all(|p| p.iter().all(|&v| inside(v)))), "{}", i.def().name);
        }
        // A block's icon is a true cube: as high as it should be for its width.
        let dirt = &art.icons[ItemId::by_name("dirt").unwrap().0 as usize];
        assert_eq!(dirt.len(), 3);
        let (lo, hi) = dirt.iter().flat_map(|f| f.at).fold((1.0f32, 0.0f32), |(lo, hi), p| (lo.min(p[1]), hi.max(p[1])));
        assert!((0.95..=1.0).contains(&(hi - lo)), "{}", hi - lo);
        let drill = art.model(ItemId::by_name("drill").unwrap()).unwrap();
        assert!(drill.hold == Hold::Grip && drill.voxels.iter().any(|v| v.moves == Moves::Spins));
    }
}
