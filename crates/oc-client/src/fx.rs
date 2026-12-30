//! Client-side visuals for gameplay: dropped items, pickup animations,
//! block particles, crack overlays, and item icons for the UI.

use std::sync::Arc;
use std::time::Instant;

use glam::{DVec3, IVec3, Quat, Vec3};
use glam::Affine3A;
use oc_core::block::{Boxes, Shape, SubBox, ToolKind};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, CHUNK_SIZE, ChunkPos, ItemId, ItemStack, blocks};
use oc_protocol::EntityId;
use rustc_hash::FxHashMap;

use crate::render::textures::{CRACK_NAMES, CRACK_STAGES, TextureSet};
use crate::mesher::{Emitter, unpack_emitter};
use crate::render::ui::UiBatch;
use crate::render::textures::{TEX_SIZE, TORCH_HEAD};
use crate::render::tool_art;
use std::f32::consts::FRAC_PI_4;
use crate::render::{BOX_EMISSIVE, BOX_ITEM, BOX_PART, BoxInstance, MODEL_BILLBOARD, MODEL_CUBE, ModelBatch, ModelInstance};

/// One box of an item's 3D model: a run of pixels from its sprite, extruded.
/// Positions are in item space, where the sprite spans -0.5..0.5.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ItemVoxel {
    pub center: Vec3,
    pub half: Vec3,
    /// A sprite's pixel rectangle, x0 | y0 << 5 | x1 << 10 | y1 << 15 (ends
    /// exclusive); or for a piece of a block its [`part_tex`].
    pub tex: [u32; 2],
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

/// An item drawn in 3D: its sprite extruded into a solid of pixel boxes.
#[derive(Clone, Debug, Default)]
pub struct ItemModel {
    pub layer: u16,
    /// For pieces of a block: its packed top, bottom and side layers.
    pub faces: Option<u32>,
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
    pub fn push(&self, out: &mut Vec<BoxInstance>, frame: Affine3A, light: u32, flags: u32) {
        let flags = flags | if self.emissive { BOX_EMISSIVE } else { 0 };
        for v in self.voxels.iter() {
            let center = frame.transform_point3(v.center);
            let axes = [
                frame.transform_vector3(Vec3::X * v.half.x),
                frame.transform_vector3(Vec3::Y * v.half.y),
                frame.transform_vector3(Vec3::Z * v.half.z),
            ];
            let tex = match self.faces {
                Some(faces) => [BOX_PART | flags, faces, v.tex[0], v.tex[1]],
                None => [BOX_ITEM | flags, self.layer as u32, v.tex[0], 0],
            };
            out.push(BoxInstance::new(center, axes, light, tex));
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
pub fn extrude(rgba: &[u8], depth: &[f32; 256]) -> Vec<ItemVoxel> {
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
        .map(|(x0, x1, y0, y1, d)| ItemVoxel {
            center: Vec3::new((x0 + x1) as f32 * 0.5 * px - 0.5, 0.5 - (y0 + y1) as f32 * 0.5 * px, 0.0),
            half: Vec3::new((x1 - x0) as f32 * 0.5 * px, (y1 - y0) as f32 * 0.5 * px, d * 0.5 * px),
            tex: [x0 as u32 | (y0 as u32) << 5 | (x1 as u32) << 10 | (y1 as u32) << 15, 0],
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

/// A small-part block's own boxes as an item model.
fn part_model(b: BlockId, [top, bottom, side]: [u16; 3]) -> ItemModel {
    let boxes = shown_boxes(b);
    let voxels = boxes.iter().map(|&(lo, hi)| {
        let at = |v: [u8; 3]| Vec3::from(v.map(|v| v as f32 / 16.0));
        let (l, h) = (at(lo), at(hi));
        ItemVoxel { center: (l + h) * 0.5 - 0.5, half: (h - l) * 0.5, tex: part_tex((lo, hi)) }
    });
    let faces = Some(ModelInstance::pack_layers(top, bottom, side));
    let emissive = b.def().emits() || b.def().shines;
    ItemModel { layer: side, faces, voxels: voxels.collect(), emissive, hold: Hold::Block, grip: Vec3::ZERO, tip: Vec3::ZERO, flame: None }
}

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
const EXTRA_NAMES: [&str; 28] = [
    "flame_0", "smoke", "spark", "spray", "sail", "cow_hide", "cow_face", "pig_hide", "snout", "sheep_skin", "feathers", "beak", "comb", "dark", "wool", "fox_hide",
    "goat_hide", "horn", "snail_skin", "snail_shell", "shell_dark", "wing_blue", "wing_gold", "gunmetal", "canvas", "warning", "charge", "mill_cloth",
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
    /// Per item: its sprite layer (block items use their faces instead).
    pub sprites: Vec<u16>,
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
        let sprites = ItemId::all().map(|i| if i.def().texture.is_empty() { 0 } else { t.layer(i.def().texture) }).collect();
        let models = ItemId::all()
            .map(|i| {
                // A torch is a square stick; tools are extruded from their
                // upright profiles, thicker at the head; materials are flat.
                let sprite = i.def().texture;
                let (layer, depth, emissive, hold) = match i.shown_block() {
                    Some(b) if matches!(b.def().shape, Shape::Torch) => (t.layer("torch"), torch_depth(), true, Hold::Handle),
                    Some(_) if !sprite.is_empty() => (t.layer(sprite), [1.0; 256], false, Hold::Flat),
                    Some(b) if b.def().shape.is_flat() => (t.layer(b.def().textures.side), [1.0; 256], false, Hold::Flat),
                    Some(b) if b.def().shape == Shape::Cube => return ItemModel::default(),
                    Some(b) => return part_model(b, block_faces[b.0 as usize]),
                    None => match tool_art::by_icon(sprite) {
                        // Held in the fingers, not by a handle.
                        Some(tool) if i.tool().is_some_and(|t| t.kind == ToolKind::Lighter) => (t.layer(tool.model), tool.depth(), false, Hold::Flat),
                        Some(tool) if i.tool().is_some_and(|t| t.kind.is_charged()) => (t.layer(tool.model), tool.depth(), false, Hold::Grip),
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
                ItemModel { layer, faces: None, voxels: extrude(&px, &depth).into(), emissive, hold, grip, tip, flame }
            })
            .collect();
        let extra = EXTRA_NAMES.into_iter().map(|n| (n, t.layer(n))).collect();
        Self { block_faces, sides, colours, extra, sprites, cracks: CRACK_NAMES.map(|n| t.layer(n)), skin: t.layer("skin_0"), models }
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

    pub fn sprite(&self, i: ItemId) -> u16 {
        self.sprites.get(i.0 as usize).copied().unwrap_or_default()
    }

    /// Draws an item icon filling `size`: block items as small isometric
    /// cubes, everything else as its flat sprite.
    pub fn icon(&self, ui: &mut UiBatch, x: f32, y: f32, size: f32, item: ItemId, alpha: u8) {
        match item.shown_block().filter(|_| item.def().texture.is_empty()) {
            Some(b) if b.def().shape.is_model() => self.part_icon(ui, x, y, size, b, alpha),
            Some(b) if b.def().shape.is_flat() => ui.icon(x, y, size, self.faces(b)[2], [255, 255, 255, alpha]),
            Some(b) => {
                let [top, _, side] = self.faces(b);
                let plain = self.sides.get(b.0 as usize).copied().unwrap_or(side);
                let (cx, s) = (x + size / 2.0, size);
                let uv = [[0.0, 0.0], [1.0, 0.0], [1.0, 1.0], [0.0, 1.0]];
                // Top, left and right faces of a cube seen from above.
                ui.textured_quad(
                    [[cx, y], [x + s, y + s * 0.25], [cx, y + s * 0.5], [x, y + s * 0.25]],
                    uv,
                    [255, 255, 255, alpha],
                    top,
                );
                ui.textured_quad(
                    [[x, y + s * 0.25], [cx, y + s * 0.5], [cx, y + s], [x, y + s * 0.75]],
                    uv,
                    [200, 200, 200, alpha],
                    side,
                );
                ui.textured_quad(
                    [[cx, y + s * 0.5], [x + s, y + s * 0.25], [x + s, y + s * 0.75], [cx, y + s]],
                    uv,
                    [158, 158, 158, alpha],
                    plain,
                );
            }
            None => ui.icon(x, y, size, self.sprite(item), [255, 255, 255, alpha]),
        }
    }

    /// A machine part or plant from the same angle as the cubes: the three
    /// near faces of each of its boxes, back to front. Small things that are
    /// fixed to walls are brought closer.
    fn part_icon(&self, ui: &mut UiBatch, x: f32, y: f32, size: f32, b: BlockId, alpha: u8) {
        let [top, _, side] = self.faces(b);
        let mut boxes = shown_boxes(b).to_vec();
        let spot = |p: [u8; 3]| {
            let [a, h, c] = p.map(|v| v as f32 / 16.0);
            [0.5 + (a - c) * 0.5, 0.5 + (a + c) * 0.25 - h * 0.5]
        };
        let (zoom, mid) = if matches!(b.def().shape, Shape::Fitting(..)) {
            let (mut lo, mut hi) = ([1.0f32; 2], [0.0f32; 2]);
            for p in boxes.iter().flat_map(|(l, h)| (0..8).map(|i| std::array::from_fn(|a| if i >> a & 1 == 0 { l[a] } else { h[a] }))) {
                let q = spot(p);
                (lo, hi) = ([lo[0].min(q[0]), lo[1].min(q[1])], [hi[0].max(q[0]), hi[1].max(q[1])]);
            }
            (0.95 / (hi[0] - lo[0]).max(hi[1] - lo[1]), [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0])
        } else {
            (1.0, [0.5; 2])
        };
        let at = |p: [u8; 3]| {
            let q = spot(p);
            [x + size * (0.5 + (q[0] - mid[0]) * zoom), y + size * (0.5 + (q[1] - mid[1]) * zoom)]
        };
        boxes.sort_by_key(|(lo, hi)| (0..3).map(|i| lo[i] as i32 + hi[i] as i32).sum::<i32>());
        for (l, h) in boxes {
            // Each face shows its own part of the texture.
            let uv = |u0: u8, u1: u8, v0: u8, v1: u8| {
                let [u0, u1, v0, v1] = [u0, u1, v0, v1].map(|v| v as f32 / 16.0);
                [[u0, v0], [u1, v0], [u1, v1], [u0, v1]]
            };
            let up = [[l[0], h[1], l[2]], [h[0], h[1], l[2]], [h[0], h[1], h[2]], [l[0], h[1], h[2]]].map(at);
            ui.textured_quad(up, uv(l[0], h[0], l[2], h[2]), [255, 255, 255, alpha], top);
            let left = [[l[0], h[1], h[2]], [h[0], h[1], h[2]], [h[0], l[1], h[2]], [l[0], l[1], h[2]]].map(at);
            ui.textured_quad(left, uv(l[0], h[0], 16 - h[1], 16 - l[1]), [200, 200, 200, alpha], side);
            let right = [[h[0], h[1], h[2]], [h[0], h[1], l[2]], [h[0], l[1], l[2]], [h[0], l[1], h[2]]].map(at);
            ui.textured_quad(right, uv(16 - h[2], 16 - l[2], 16 - h[1], 16 - l[1]), [158, 158, 158, alpha], side);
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

/// Light at a world position, packed for a model instance.
pub fn light_at(world: &VoxelWorld, p: DVec3) -> u32 {
    world.light(p.floor().as_ivec3()).unwrap_or(oc_core::pack_light(15, [0, 0, 0])) as u32
}

// ----------------------------------------------------------------------------
// Dropped items
// ----------------------------------------------------------------------------

struct DroppedItem {
    stack: ItemStack,
    /// Latest position from the server.
    target: DVec3,
    /// Smoothed position drawn.
    pos: DVec3,
    born: Instant,
    phase: f32,
}

struct Pickup {
    stack: ItemStack,
    from: DVec3,
    started: Instant,
}

const PICKUP_SECS: f32 = 0.18;

#[derive(Default)]
pub struct DroppedItems {
    items: FxHashMap<EntityId, DroppedItem>,
    pickups: Vec<Pickup>,
}

impl DroppedItems {
    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn spawn(&mut self, id: EntityId, stack: ItemStack, pos: DVec3) {
        match self.items.get_mut(&id) {
            // A re-spawn updates the stack (merges, partial pickups).
            Some(e) => {
                e.stack = stack;
                e.target = pos;
            }
            None => {
                let phase = (id.wrapping_mul(0x9E37_79B9) % 628) as f32 / 100.0;
                self.items.insert(id, DroppedItem { stack, target: pos, pos, born: Instant::now(), phase });
            }
        }
    }

    pub fn moved(&mut self, id: EntityId, pos: DVec3) {
        if let Some(e) = self.items.get_mut(&id) {
            e.target = pos;
        }
    }

    /// Puts one right where it's shown, for riding along on a lift.
    pub fn put(&mut self, id: EntityId, pos: DVec3) {
        if let Some(e) = self.items.get_mut(&id) {
            (e.pos, e.target) = (pos, pos);
        }
    }

    /// Removes an item; if we collected it, it flies to us first.
    pub fn remove(&mut self, id: EntityId, collected_by_me: bool) {
        if let Some(e) = self.items.remove(&id)
            && collected_by_me
        {
            self.pickups.push(Pickup { stack: e.stack, from: e.pos, started: Instant::now() });
        }
    }

    pub fn update(&mut self, dt: f32) {
        // Server updates arrive at 20 Hz; ease towards them.
        let k = 1.0 - (-dt as f64 * 18.0).exp();
        for e in self.items.values_mut() {
            if e.pos.distance_squared(e.target) > 64.0 {
                e.pos = e.target;
            } else {
                e.pos += (e.target - e.pos) * k;
            }
        }
        self.pickups.retain(|p| p.started.elapsed().as_secs_f32() < PICKUP_SECS);
    }

    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3, collector: DVec3) {
        let now = Instant::now();
        for e in self.items.values() {
            let age = (now - e.born).as_secs_f32();
            let bob = ((age * 2.6 + e.phase).sin() * 0.5 + 0.5) * 0.12 + 0.04;
            let rot = age * 1.7 + e.phase;
            push_item(out, art, &e.stack, e.pos + DVec3::Y * bob as f64, rot, 1.0, light_at(world, e.pos), eye);
        }
        for p in &self.pickups {
            let t = (p.started.elapsed().as_secs_f32() / PICKUP_SECS).clamp(0.0, 1.0);
            let ease = t * t;
            let pos = p.from.lerp(collector, ease as f64);
            push_item(out, art, &p.stack, pos, t * 4.0, 1.0 - 0.6 * t, light_at(world, pos), eye);
        }
    }
}

/// A dropped stack as a few small spinning cubes or 3D item models.
fn push_item(out: &mut ModelBatch, art: &ItemArt, stack: &ItemStack, pos: DVec3, rot: f32, scale: f32, light: u32, eye: DVec3) {
    let copies = match stack.count {
        0..=1 => 1,
        2..=16 => 2,
        _ => 3,
    };
    if let Some(model) = art.model(stack.item) {
        let size = if model.hold == Hold::Block { 0.25 } else { 0.44 } * scale;
        // Tools lie at the slant of their icons, handle down to the left.
        let tilt = if model.hold == Hold::Handle { -FRAC_PI_4 } else { 0.0 };
        for k in 0..copies.min(2) {
            // A second copy fanned out behind the first.
            let offset = DVec3::new(k as f64 * 0.06, k as f64 * 0.04, 0.0);
            let center = (pos + offset + DVec3::Y * (size * 0.62) as f64 - eye).as_vec3();
            let frame = Affine3A::from_translation(center)
                * Affine3A::from_rotation_y(rot + k as f32 * 0.5)
                * Affine3A::from_translation(Vec3::Z * k as f32 * -0.05)
                * Affine3A::from_rotation_z(tilt)
                * Affine3A::from_scale(Vec3::splat(size));
            model.push(&mut out.boxes, frame, light, 0);
        }
        return;
    }
    let Some(b) = stack.item.shown_block() else { return };
    let [top, bottom, side] = art.faces(b);
    let half = 0.125 * scale;
    for k in 0..copies {
        let offset = DVec3::new(k as f64 * 0.07, k as f64 * 0.05, -(k as f64) * 0.06);
        let center = (pos + offset + DVec3::Y * half as f64 - eye).as_vec3();
        out.cubes.push(ModelInstance {
            center: center.to_array(),
            size: half,
            rot,
            kind: MODEL_CUBE,
            layers: ModelInstance::pack_layers(top, bottom, side),
            light,
            uv_rect: [0.0, 0.0, 1.0, 1.0],
        });
    }
}

/// Crack overlay for a block being mined (`stage` 0..=9).
pub fn push_crack(out: &mut ModelBatch, art: &ItemArt, pos: DVec3, stage: u8, eye: DVec3) {
    let layer = art.cracks[(stage as usize).min(CRACK_STAGES - 1)];
    let center = (pos + DVec3::splat(0.5) - eye).as_vec3();
    out.cracks.push(ModelInstance {
        center: center.to_array(),
        size: 0.5025,
        rot: 0.0,
        kind: MODEL_CUBE,
        layers: ModelInstance::pack_layers(layer, layer, layer),
        light: 0,
        uv_rect: [0.0, 0.0, 1.0, 1.0],
    });
}

// ----------------------------------------------------------------------------
// Particles
// ----------------------------------------------------------------------------

struct Particle {
    pos: DVec3,
    vel: Vec3,
    age: f32,
    life: f32,
    size: f32,
    layer: u16,
    uv: [f32; 4],
    kind: Kind,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Bits of a block, falling.
    Chip,
    /// Thrown up by a flame, glowing until it's gone.
    Spark,
    /// Rises and spreads.
    Smoke,
    /// What tumbling earth leaves hanging in the air.
    Dust,
    /// Thrown up where water lands.
    Drop,
    /// Drifts off from there.
    Mist,
    /// Hangs in the air around you.
    Drift(Drift),
}

/// What drifts about on some islands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Drift {
    Leaf,
    Flake,
    Spore,
    Glint,
    Sand,
    Wisp,
    Firefly,
    /// Rising from the deep cracks.
    Ember,
    /// Fine dust on the wind of the plains.
    Dust,
}

impl Drift {
    fn glows(self) -> bool {
        matches!(self, Drift::Spore | Drift::Glint | Drift::Firefly | Drift::Ember)
    }
}

const MAX_PARTICLES: usize = 4096;
const GRAVITY: f32 = 16.0;

pub struct Particles {
    list: Vec<Particle>,
    rng: u64,
}

impl Default for Particles {
    fn default() -> Self {
        Self { list: Vec::new(), rng: 0x2545_F491_4F6C_DD1D }
    }
}

impl Particles {
    pub fn len(&self) -> usize {
        self.list.len()
    }

    fn rand(&mut self) -> f32 {
        // xorshift64*
        self.rng ^= self.rng >> 12;
        self.rng ^= self.rng << 25;
        self.rng ^= self.rng >> 27;
        ((self.rng.wrapping_mul(0x2545_F491_4F6C_DD1D) >> 40) as f32) / (1u64 << 24) as f32
    }

    /// A random patch of the texture, so fragments look like bits of it.
    fn patch(&mut self) -> [f32; 4] {
        let size = 0.25;
        let u = (self.rand() * 12.0).floor() / 16.0;
        let v = (self.rand() * 12.0).floor() / 16.0;
        [u, v, u + size, v + size]
    }

    fn push(&mut self, p: Particle) {
        if self.list.len() >= MAX_PARTICLES {
            self.list.swap_remove(0);
        }
        self.list.push(p);
    }

    /// Fragments bursting out of a broken block.
    pub fn burst(&mut self, pos: IVec3, block: BlockId, art: &ItemArt) {
        let layer = art.faces(block)[2];
        let center = pos.as_dvec3() + DVec3::splat(0.5);
        const N: i32 = 4;
        for x in 0..N {
            for y in 0..N {
                for z in 0..N {
                    let cell = (Vec3::new(x as f32, y as f32, z as f32) + 0.5) / N as f32 - 0.5;
                    let jitter = Vec3::new(self.rand(), self.rand(), self.rand()) - 0.5;
                    let offset = cell + jitter * (0.5 / N as f32);
                    let speed = 1.2 + self.rand() * 2.2;
                    let vel = offset.normalize_or(Vec3::Y) * speed + Vec3::Y * (1.5 + self.rand() * 1.5);
                    let uv = self.patch();
                    let p = Particle {
                        pos: center + offset.as_dvec3(),
                        vel,
                        age: 0.0,
                        life: 0.55 + self.rand() * 0.6,
                        size: 0.045 + self.rand() * 0.04,
                        layer,
                        uv,
                        kind: Kind::Chip,
                    };
                    self.push(p);
                }
            }
        }
    }

    /// A few chips flying off the face being mined.
    pub fn chips(&mut self, pos: IVec3, normal: IVec3, block: BlockId, art: &ItemArt) {
        let layer = art.faces(block)[2];
        let n = normal.as_vec3();
        let face = pos.as_dvec3() + DVec3::splat(0.5) + (n * 0.51).as_dvec3();
        for _ in 0..3 {
            let mut spread = Vec3::new(self.rand(), self.rand(), self.rand()) - 0.5;
            spread -= n * spread.dot(n); // stay on the face
            let vel = n * (0.8 + self.rand()) + spread * 1.5 + Vec3::Y * self.rand();
            let uv = self.patch();
            let p = Particle {
                pos: face + (spread * 0.9).as_dvec3(),
                vel,
                age: 0.0,
                life: 0.3 + self.rand() * 0.35,
                size: 0.03 + self.rand() * 0.03,
                layer,
                uv,
                kind: Kind::Chip,
            };
            self.push(p);
        }
    }

    pub fn update(&mut self, dt: f32, world: &impl BlockAccess) {
        let solid = |p: DVec3| {
            let (c, q) = oc_core::rubble::cell((p * 2.0).floor().as_ivec3());
            let up = (p.y * 2.0).floor() as i32 & 1;
            world.block(c).is_some_and(|b| b.heap_heights().map_or(b.def().solid, |n| n[q] as i32 > up))
        };
        for p in &mut self.list {
            p.age += dt;
            let (fall, drag) = match p.kind {
                Kind::Chip => (GRAVITY, 0.98f32),
                Kind::Spark => (1.6, 0.97),
                Kind::Smoke => (-0.25, 0.975),
                Kind::Dust => (0.12, 0.93),
                Kind::Drop => (11.0, 0.99),
                Kind::Mist => (-0.05, 0.96),
                Kind::Drift(_) => (0.0, 1.0),
            };
            if let Kind::Drift(d) = p.kind {
                // Each sways in its own time.
                let t = p.age * 1.7 + p.life * 40.0;
                let sway = Vec3::new(t.sin(), 0.0, (t * 0.83 + 1.0).cos());
                p.vel = match d {
                    Drift::Leaf => sway * 0.55 + Vec3::new(0.25, -0.75 - (t * 2.0).sin() * 0.25, 0.1),
                    Drift::Flake => sway * 0.4 + Vec3::new(1.5, -1.5, 0.5),
                    Drift::Spore => sway * 0.2 + Vec3::Y * 0.22,
                    Drift::Glint => sway * 0.1 + Vec3::Y * 0.1,
                    Drift::Sand => sway * 0.2 + Vec3::new(2.6, 0.05, 0.9),
                    Drift::Wisp => sway * 0.1 + Vec3::new(0.7, 0.05, 0.25),
                    Drift::Firefly => sway * 0.5 + Vec3::Y * (t * 0.6).sin() * 0.3,
                    Drift::Ember => sway * 0.35 + Vec3::Y * 0.9,
                    Drift::Dust => sway * 0.3 + Vec3::new(1.9, 0.02, 0.7),
                };
            }
            p.vel.y -= fall * dt;
            p.vel *= drag.powf(dt * 60.0);
            // Axis-separated collision against solid blocks.
            for axis in 0..3 {
                let mut next = p.pos;
                next[axis] += (p.vel[axis] * dt) as f64;
                if solid(next) {
                    p.vel[axis] = if axis == 1 { 0.0 } else { -p.vel[axis] * 0.2 };
                    if axis == 1 {
                        // Friction while resting.
                        p.vel.x *= 0.7;
                        p.vel.z *= 0.7;
                    }
                } else {
                    p.pos = next;
                }
            }
        }
        self.list.retain(|p| p.age < p.life && !solid(p.pos));
    }

    pub fn draw(&self, out: &mut ModelBatch, world: &VoxelWorld, eye: DVec3) {
        for p in &self.list {
            // Shrink away at the end of life rather than pop.
            let fade = match p.kind {
                Kind::Chip | Kind::Drop => ((p.life - p.age) / 0.2).clamp(0.0, 1.0),
                Kind::Drift(d) => {
                    let ends = (p.age * 2.0).min(1.0) * ((p.life - p.age) / 0.6).clamp(0.0, 1.0);
                    // Fireflies and crystal dust come and go.
                    let blink = if matches!(d, Drift::Firefly | Drift::Glint | Drift::Ember) { ((p.age * 2.2 + p.life * 9.0).sin() * 1.6 + 0.7).clamp(0.0, 1.0) } else { 1.0 };
                    // Nothing right in your face.
                    let off = ((p.pos.distance(eye) as f32 - 1.0) / 3.5).clamp(0.0, 1.0);
                    ends * blink * off
                }
                Kind::Spark => (1.0 - p.age / p.life).sqrt(),
                // Swells as it thins out.
                Kind::Smoke | Kind::Dust | Kind::Mist => (p.age * 6.0).min(1.0) * (0.6 + p.age / p.life) * ((p.life - p.age) / 0.5).clamp(0.0, 1.0),
            };
            let light = if p.kind == Kind::Spark || matches!(p.kind, Kind::Drift(d) if d.glows()) { oc_core::pack_light(15, [15; 3]) as u32 } else { light_at(world, p.pos) };
            out.sprites.push(ModelInstance {
                center: (p.pos - eye).as_vec3().to_array(),
                size: p.size * fade,
                rot: 0.0,
                kind: MODEL_BILLBOARD,
                layers: ModelInstance::pack_layers(p.layer, p.layer, p.layer),
                light,
                uv_rect: p.uv,
            });
        }
    }

    /// 0 to 1.
    pub fn unit(&mut self) -> f32 {
        self.rand()
    }

    pub fn chance(&mut self, p: f32) -> bool {
        self.rand() < p
    }

    /// Somewhere within `reach` of a point.
    pub fn near(&mut self, p: DVec3, reach: DVec3) -> DVec3 {
        p + self.scatter().as_dvec3() * 2.0 * reach
    }

    pub fn drift(&mut self, pos: DVec3, what: Drift, layer: u16) {
        let (size, life) = match what {
            Drift::Leaf => (0.05, 7.0),
            Drift::Flake => (0.022, 5.0),
            Drift::Spore => (0.02, 7.0),
            Drift::Glint => (0.018, 4.0),
            Drift::Sand => (0.02, 3.5),
            Drift::Wisp => (0.035, 5.0),
            Drift::Firefly => (0.034, 8.0),
            Drift::Ember => (0.022, 6.0),
            Drift::Dust => (0.017, 4.5),
        };
        let p = Particle {
            pos,
            vel: Vec3::ZERO,
            age: 0.0,
            life: life * (0.7 + self.rand() * 0.6),
            size: size * (0.7 + self.rand() * 0.6),
            layer,
            uv: self.patch(),
            kind: Kind::Drift(what),
        };
        self.push(p);
    }

    fn scatter(&mut self) -> Vec3 {
        Vec3::new(self.rand(), self.rand(), self.rand()) - 0.5
    }

    /// Crumbs and dust off a piece of ground whose middle is at `pos`.
    pub fn crumble(&mut self, pos: DVec3, crumbs: u32, dust: u32, block: BlockId, art: &ItemArt) {
        let layer = art.faces(block)[1];
        for i in 0..crumbs + dust {
            let off = self.scatter();
            let falls = i < crumbs;
            let p = Particle {
                pos: pos + (off * 0.5).as_dvec3(),
                vel: if falls { off * 2.2 + Vec3::Y * 0.8 } else { off * Vec3::new(1.6, 0.5, 1.6) + Vec3::Y * 0.25 },
                age: 0.0,
                life: if falls { 0.35 + self.rand() * 0.4 } else { 0.6 + self.rand() * 0.6 },
                size: if falls { 0.022 + self.rand() * 0.03 } else { 0.05 + self.rand() * 0.05 },
                layer,
                uv: self.patch(),
                kind: if falls { Kind::Chip } else { Kind::Dust },
            };
            self.push(p);
        }
    }

    /// Spray and mist for `dt` seconds of water coming down at `pos`, having
    /// fallen `drop` blocks; `share` of the usual.
    pub fn splash(&mut self, pos: DVec3, drop: f32, dt: f32, share: f32, art: &ItemArt) {
        let force = (drop / 6.0).clamp(0.25, 1.0).sqrt();
        for (rate, kind) in [(if drop < 1.0 { 2.5 } else { 22.0 }, Kind::Drop), (12.0 * force, Kind::Mist)] {
            if self.rand() >= rate * dt * share || kind == Kind::Mist && drop < 1.0 {
                continue;
            }
            let off = self.scatter();
            let falls = kind == Kind::Drop;
            let p = Particle {
                pos: pos + DVec3::new(off.x as f64 * 0.9, 0.06, off.z as f64 * 0.9),
                vel: if falls { Vec3::new(off.x * 2.4, 1.0 + self.rand() * 2.6, off.z * 2.4) * force } else { Vec3::new(off.x * 1.3, 0.3 + self.rand() * 0.5, off.z * 1.3) },
                age: 0.0,
                life: if falls { 0.35 + self.rand() * 0.35 } else { 1.0 + self.rand() * 1.0 },
                size: if falls { 0.022 + self.rand() * 0.026 } else { 0.022 + self.rand() * 0.022 },
                layer: art.extra("spray"),
                uv: self.patch(),
                kind,
            };
            self.push(p);
        }
    }

    /// A light at `pos` going out in a puff of smoke, or struck in a shower
    /// of sparks.
    pub fn kindle(&mut self, pos: DVec3, lit: bool, art: &ItemArt) {
        for _ in 0..if lit { 9 } else { 7 } {
            let off = Vec3::new(self.rand() - 0.5, self.rand() - 0.5, self.rand() - 0.5);
            let out = off.with_y(0.0);
            let p = Particle {
                pos: pos + (off * 0.18).as_dvec3(),
                vel: if lit { out * 3.4 + Vec3::Y * (0.8 + self.rand() * 1.4) } else { out * 0.35 + Vec3::Y * (0.25 + self.rand() * 0.4) },
                age: 0.0,
                life: if lit { 0.25 + self.rand() * 0.4 } else { 1.2 + self.rand() * 1.2 },
                size: if lit { 0.012 + self.rand() * 0.008 } else { 0.03 + self.rand() * 0.035 },
                layer: art.extra(if lit { "spark" } else { "smoke" }),
                uv: self.patch(),
                kind: if lit { Kind::Spark } else { Kind::Smoke },
            };
            self.push(p);
        }
    }

    /// A cannon going off.
    pub fn bang(&mut self, pos: DVec3, along: Vec3, electric: bool, art: &ItemArt) {
        // One without powder only throws sparks.
        for i in (0..90).step_by(if electric { 3 } else { 1 }) {
            let off = Vec3::new(self.rand() - 0.5, self.rand() - 0.5, self.rand() - 0.5);
            let fire = i % 3 == 0;
            let fast = if fire { 9.0 + self.rand() * 8.0 } else { 1.5 + self.rand() * 7.0 };
            let p = Particle {
                pos: pos + (off * 0.3).as_dvec3(),
                vel: along * fast + off * if fire { 7.0 } else { 3.4 },
                age: 0.0,
                life: if fire { 0.25 + self.rand() * 0.35 } else { 1.6 + self.rand() * 2.2 },
                size: if fire { 0.03 + self.rand() * 0.03 } else { 0.12 + self.rand() * 0.16 },
                layer: art.extra(if electric { "charge" } else if fire { "spark" } else { "smoke" }),
                uv: self.patch(),
                kind: if fire { Kind::Spark } else { Kind::Smoke },
            };
            self.push(p);
        }
    }

    /// Smoke left hanging between two places something flew through.
    pub fn trail(&mut self, from: DVec3, to: DVec3, art: &ItemArt) {
        let n = (from.distance(to) * 0.6).ceil().min(12.0);
        for i in 0..n as i32 {
            let off = Vec3::new(self.rand() - 0.5, self.rand() - 0.5, self.rand() - 0.5);
            let p = Particle {
                pos: from.lerp(to, (i as f64 + self.rand() as f64) / n) + (off * 0.4).as_dvec3(),
                vel: off * 0.6,
                age: 0.0,
                life: 1.2 + self.rand() * 1.4,
                size: 0.08 + self.rand() * 0.1,
                layer: art.extra("smoke"),
                uv: self.patch(),
                kind: Kind::Smoke,
            };
            self.push(p);
        }
    }

    /// What a flame at `pos` gives off in `dt` seconds: smoke, and now and
    /// then a spark.
    fn burn(&mut self, pos: DVec3, dt: f32, art: &ItemArt) {
        if self.rand() < dt * 2.4 {
            let drift = Vec3::new(self.rand() - 0.5, 0.0, self.rand() - 0.5);
            let p = Particle {
                pos: pos + (drift * 0.12).as_dvec3() + DVec3::Y * 0.2,
                vel: drift * 0.22 + Vec3::Y * (0.35 + self.rand() * 0.25),
                age: 0.0,
                life: 1.1 + self.rand() * 0.9,
                size: 0.025 + self.rand() * 0.025,
                layer: art.extra("smoke"),
                uv: self.patch(),
                kind: Kind::Smoke,
            };
            self.push(p);
        }
        if self.rand() < dt * 0.9 {
            let fling = Vec3::new(self.rand() - 0.5, 0.0, self.rand() - 0.5);
            let p = Particle {
                pos: pos + (fling * 0.15).as_dvec3(),
                vel: fling * 1.1 + Vec3::Y * (0.7 + self.rand() * 0.7),
                age: 0.0,
                life: 0.45 + self.rand() * 0.6,
                size: 0.010 + self.rand() * 0.006,
                layer: art.extra("spark"),
                uv: self.patch(),
                kind: Kind::Spark,
            };
            self.push(p);
        }
    }
}

/// How far off torches still smoke.
const BURN_RANGE: f64 = 24.0;

/// Where torches burn, chunk by chunk.
#[derive(Default)]
pub struct Flames {
    chunks: FxHashMap<ChunkPos, Vec<DVec3>>,
    /// Torches in players' hands, as seen from outside.
    pub held: Vec<DVec3>,
}

impl Flames {
    /// Takes note of the torches among a chunk's lights.
    pub fn set(&mut self, chunk: ChunkPos, lights: &[Emitter]) {
        let list: Vec<DVec3> = lights
            .iter()
            .map(|&e| unpack_emitter(e))
            .filter(|(_, b)| b.family() == blocks::TORCH)
            .map(|(p, b)| (chunk.origin() + p).as_dvec3() + b.def().shape.light_origin().as_dvec3())
            .collect();
        if list.is_empty() {
            self.chunks.remove(&chunk);
        } else {
            self.chunks.insert(chunk, list);
        }
    }

    pub fn forget(&mut self, chunk: ChunkPos) {
        self.chunks.remove(&chunk);
    }

    pub fn burn(&self, dt: f32, eye: DVec3, particles: &mut Particles, art: &ItemArt) {
        let reach = BURN_RANGE + CHUNK_SIZE as f64;
        for (c, list) in &self.chunks {
            let middle = c.origin().as_dvec3() + DVec3::splat(CHUNK_SIZE as f64 * 0.5);
            if (middle - eye).abs().max_element() > reach {
                continue;
            }
            for &p in list.iter().filter(|p| p.distance_squared(eye) < BURN_RANGE * BURN_RANGE) {
                particles.burn(p, dt, art);
            }
        }
        for &p in &self.held {
            particles.burn(p, dt, art);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;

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
        let v = extrude(&px, &[2.0; 256]);
        assert_eq!(v.len(), 2, "the bar's rows merge into one box: {v:?}");
        let area: f32 = v.iter().map(|b| b.half.x * b.half.y * 4.0 * 256.0).sum();
        assert!((area - 15.0).abs() < 1e-3, "covers the 15 pixels: {area}");
        assert!(v.iter().all(|b| (b.half.z - 1.0 / 16.0).abs() < 1e-6), "2 pixels deep");
        // The bar's box is the 3x3 rectangle at (4, 2).
        assert!(v.contains(&ItemVoxel {
            center: Vec3::new(5.5 / 16.0 - 0.5, 0.5 - 3.5 / 16.0, 0.0),
            half: Vec3::new(1.5 / 16.0, 1.5 / 16.0, 1.0 / 16.0),
            tex: [4 | 2 << 5 | 7 << 10 | 5 << 15, 0],
        }));
        assert!(extrude(&[0u8; 16 * 16 * 4], &[1.0; 256]).is_empty());
        // Thicker pixels split a run, and the grip sits near the bottom.
        let mut depth = [2.0; 256];
        depth[5 * 16 + 9] = 1.0;
        assert_eq!(extrude(&px, &depth).len(), 3);
        let (grip, tip) = anchors(&px);
        assert!((grip.y - (0.5 - 2.5 / 16.0)).abs() < 1e-6, "three rows up from row 5: {grip}");
        assert!((tip.y - (0.5 - 2.5 / 16.0)).abs() < 1e-6 && (tip.x - (5.5 / 16.0 - 0.5)).abs() < 1e-6, "{tip}");
    }

    struct Floor;
    impl BlockAccess for Floor {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(if p.y < 0 { STONE } else { AIR })
        }
    }

    #[test]
    fn particles_burst_fall_settle_and_expire() {
        let mut ps = Particles::default();
        ps.burst(IVec3::new(0, 2, 0), DIRT, &ItemArt::default());
        assert_eq!(ps.len(), 64);
        for _ in 0..30 {
            ps.update(1.0 / 60.0, &Floor);
        }
        assert!(ps.list.iter().all(|p| p.pos.y >= 0.0), "nothing falls through the floor");
        for _ in 0..120 {
            ps.update(1.0 / 60.0, &Floor);
        }
        assert_eq!(ps.len(), 0, "particles expire");
    }

    #[test]
    fn water_throws_up_spray_and_long_falls_mist() {
        let mut ps = Particles::default();
        let count = |ps: &Particles, k| ps.list.iter().filter(|p| p.kind == k).count();
        for _ in 0..240 {
            ps.splash(DVec3::new(0.5, 2.0, 0.5), 0.3, 1.0 / 60.0, 1.0, &ItemArt::default());
        }
        let small = count(&ps, Kind::Drop);
        assert!(small > 2 && count(&ps, Kind::Mist) == 0);
        for _ in 0..240 {
            ps.splash(DVec3::new(0.5, 2.0, 0.5), 20.0, 1.0 / 60.0, 1.0, &ItemArt::default());
        }
        assert!(count(&ps, Kind::Drop) > small * 3 && count(&ps, Kind::Mist) > 20);
        for _ in 0..180 {
            ps.update(1.0 / 60.0, &Floor);
        }
        assert_eq!(ps.len(), 0, "and it's gone once the water rests");
    }

    #[test]
    fn torches_smoke_and_spark_only_nearby() {
        use crate::mesher::pack_emitter;
        let mut f = Flames::default();
        let c = ChunkPos::new(0, 0, 0);
        f.set(c, &[pack_emitter(3, 3, 3, WALL_TORCH_PX), pack_emitter(9, 3, 3, LANTERN)]);
        let burn = |f: &Flames, eye: DVec3| {
            let mut ps = Particles::default();
            let (mut smoke, mut sparks, mut most) = (0, 0, 0);
            for _ in 0..1200 {
                f.burn(1.0 / 60.0, eye, &mut ps, &ItemArt::default());
                let new = |k| ps.list.iter().filter(|p| p.kind == k && p.age == 0.0).count();
                (smoke, sparks) = (smoke + new(Kind::Smoke), sparks + new(Kind::Spark));
                most = most.max(ps.len());
                ps.update(1.0 / 60.0, &Floor);
                assert!(ps.list.iter().all(|p| p.pos.distance(DVec3::new(3.7, 4.0, 3.5)) < 2.0), "the lamp doesn't burn");
            }
            (smoke, sparks, most)
        };
        let (smoke, sparks, most) = burn(&f, DVec3::ZERO);
        assert!((25..80).contains(&smoke) && (6..40).contains(&sparks) && most < 16, "{smoke} {sparks} {most}");
        assert_eq!(burn(&f, DVec3::X * 60.0), (0, 0, 0));
        f.forget(c);
        assert_eq!(burn(&f, DVec3::ZERO), (0, 0, 0));
    }

    #[test]
    fn dropped_items_ease_towards_server_positions_and_fly_to_collector() {
        let mut items = DroppedItems::default();
        let stack = ItemStack::new(ItemId::by_name("dirt").unwrap(), 3);
        items.spawn(1, stack, DVec3::ZERO);
        items.moved(1, DVec3::new(1.0, 0.0, 0.0));
        for _ in 0..30 {
            items.update(1.0 / 60.0);
        }
        assert!((items.items[&1].pos.x - 1.0).abs() < 0.01);
        items.remove(1, true);
        assert_eq!((items.len(), items.pickups.len()), (0, 1));
        items.spawn(2, stack, DVec3::ZERO);
        items.remove(2, false);
        assert_eq!(items.pickups.len(), 1, "others' pickups just vanish");
    }
}
