//! Block registry.
//!
//! Blocks are identified by a dense `u16` id indexing a static table. Saved
//! worlds store the registry's names alongside the data so ids can be remapped
//! if the table is reordered in the future.
//!
//! Blocks that face a way, or have stages, are a run of ids whose first is
//! the *family*: the block its item places. The four sides are numbered as
//! in [`SIDES`].

use std::ops::Deref;

use glam::{IVec3, Vec3};
use serde::{Deserialize, Serialize};

use crate::FACE_DIRS;
use crate::power::Hours;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize, PartialOrd, Ord)]
#[repr(transparent)]
pub struct BlockId(pub u16);

/// The four sides a block can face, as indices into [`FACE_DIRS`]:
/// +X, -X, +Z, -Z.
pub const SIDES: [usize; 4] = [0, 1, 4, 5];

/// Outward direction of a side.
pub fn side_dir(side: u8) -> IVec3 {
    FACE_DIRS[SIDES[side as usize & 3]]
}

/// The side across from this one.
pub const fn opposite(side: u8) -> u8 {
    side ^ 1
}

/// The side a player looking along `yaw` faces.
pub fn side_from_yaw(yaw: f32) -> u8 {
    let (x, z) = (-yaw.sin(), -yaw.cos());
    if x.abs() > z.abs() { (x < 0.0) as u8 } else { 2 + (z < 0.0) as u8 }
}

/// How a block is rendered. Determines which pass draws it and how faces cull.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum RenderLayer {
    /// Not rendered at all (air).
    Invisible,
    /// Fully opaque cube: hides neighbouring faces and casts ambient occlusion.
    Opaque,
    /// Alpha-tested (leaves, glass): drawn in the opaque pass with discard.
    Cutout,
    /// Alpha-blended (water): drawn after opaque geometry, back to front.
    Translucent,
}

/// Texture names per face group. Names are resolved by the client's texture
/// atlas, which procedurally generates each one.
#[derive(Copy, Clone, Debug)]
pub struct FaceTextures {
    pub top: &'static str,
    pub bottom: &'static str,
    pub side: &'static str,
    /// A side that looks different, and how.
    pub front: Option<(u8, &'static str)>,
    /// Both sides along x (0) or z (1), and how they look.
    pub ends: Option<(u8, &'static str)>,
}

const fn all(name: &'static str) -> FaceTextures {
    faces(name, name, name)
}

const fn faces(top: &'static str, bottom: &'static str, side: &'static str) -> FaceTextures {
    FaceTextures { top, bottom, side, front: None, ends: None }
}

impl FaceTextures {
    const fn front(self, side: u8, name: &'static str) -> Self {
        Self { front: Some((side, name)), ..self }
    }

    /// Texture for a face direction index (see [`crate::FACE_DIRS`]).
    pub const fn for_face(&self, face: usize) -> &'static str {
        match (face, self.front, self.ends) {
            (2, ..) => self.top,
            (3, ..) => self.bottom,
            (_, Some((s, name)), _) if SIDES[s as usize] == face => name,
            (_, _, Some((a, name))) if face / 4 == a as usize => name,
            _ => self.side,
        }
    }

    /// The side worth showing when only one can be.
    pub const fn face(&self) -> &'static str {
        match self.front {
            Some((_, name)) => name,
            None => self.side,
        }
    }
}

/// Tool classes that speed up mining their blocks.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ToolKind {
    Pickaxe,
    Axe,
    Shovel,
    Hoe,
    Shears,
    /// Strikes a light rather than digging anything.
    Lighter,
    /// These two work as long as they have a charge.
    Drill,
    Saw,
}

impl ToolKind {
    /// Whether it's good for what's dug with a `wanted`.
    pub fn digs(self, wanted: ToolKind) -> bool {
        match self {
            ToolKind::Drill => matches!(wanted, ToolKind::Pickaxe | ToolKind::Shovel),
            ToolKind::Saw => wanted == ToolKind::Axe,
            _ => self == wanted,
        }
    }

    /// Whether it runs flat instead of wearing out.
    pub fn is_charged(self) -> bool {
        matches!(self, ToolKind::Drill | ToolKind::Saw)
    }
}

/// How far down a light that burns up its fuel is.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Burn {
    Bright,
    /// Nearly out.
    Low,
    /// Dark, until somebody lights it again.
    Out,
}

/// What breaking a block yields (when it is harvestable).
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Drops {
    /// The block's own item.
    Itself,
    /// Another item, by name.
    Item(&'static str),
    Nothing,
}

/// Geometry of a block. Everything but `Cube` is drawn as small boxes.
#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Shape {
    Cube,
    /// A stick with a wrapped head, standing on the block below. Its flame
    /// is drawn on top of these boxes.
    Torch,
    /// The same with its foot against the block in direction `FACE_DIRS[d]`
    /// (horizontal). Its boxes stand upright: see [`TORCH_LEAN`].
    WallTorch(u8),
    /// Any set of small boxes.
    Model(&'static [SubBox]),
    /// Two crossed sheets standing on the block below (grass, flowers).
    Cross,
    /// A sheet lying on the water below (lily pads).
    Pad,
    /// A post, with rails to the fences and walls beside it.
    Fence,
    /// Slats on ropes along x (0) or z (1), with a handrail on open sides.
    Bridge(u8),
    /// Wire along some faces of its cell, as bits by `FACE_DIRS`, running on
    /// to whatever it meets (see [`crate::wire`]).
    Wire(u8),
    /// Small boxes fixed to the block in direction `FACE_DIRS[d]`, with wire
    /// to whatever that meets.
    Fitting(u8, &'static [SubBox]),
    /// Runs on into pipes and pumps on any side.
    Pipe,
    /// A branch: which of [`branch_dir`]s it grows from, and how thick it is,
    /// 0..=2. Those that grow from it take its place in the middle.
    Branch(u8, u8),
}

/// The ways a branch can grow from what's next to it, sideways, up, down and
/// across corners.
pub const BRANCH_WAYS: u8 = 26;

pub const fn branch_dir(i: u8) -> IVec3 {
    let i = if i < 13 { i } else { i + 1 } as i32;
    IVec3::new(i % 3 - 1, i / 3 % 3 - 1, i / 9 - 1)
}

/// Which of them this is.
pub fn branch_way(d: IVec3) -> Option<u8> {
    if d.abs().max_element() != 1 {
        return None;
    }
    let i = (d.x + 1 + (d.y + 1) * 3 + (d.z + 1) * 9) as u8;
    Some(if i < 13 { i } else { i - 1 })
}

/// How far a wall torch leans out from its wall for each step up from its
/// foot, which touches the wall: about 22 degrees.
pub const TORCH_LEAN: f32 = 0.4;
/// Height of a wall torch's foot, and how far its upright boxes stand off
/// the wall, in sixteenths.
const TORCH_FOOT: f32 = 2.0;
const TORCH_GAP: f32 = 1.0;

/// A box in block-local sixteenths: (min, max). Fences and handrails reach
/// above the block they stand in.
pub type SubBox = ([u8; 3], [u8; 3]);

/// The box round all of these, in block units. Thin shapes get a slightly
/// larger one so they're easy to hit.
pub fn bounds_of(boxes: &[SubBox]) -> (Vec3, Vec3) {
    let Some(&first) = boxes.first() else { return (Vec3::ZERO, Vec3::ONE) };
    let (lo, hi) = boxes.iter().fold(first, |(lo, hi), (l, h)| {
        (std::array::from_fn(|i| lo[i].min(l[i])), std::array::from_fn(|i| hi[i].max(h[i])))
    });
    let at = |v: [u8; 3]| Vec3::from(v.map(|v| v as f32 / 16.0));
    let (lo, hi) = (at(lo), at(hi));
    let grow = (Vec3::splat(4.0 / 16.0) - (hi - lo)).max(Vec3::ZERO) * 0.5;
    ((lo - grow).max(Vec3::ZERO), (hi + grow).min(Vec3::ONE))
}

/// A short list of boxes, for shapes that depend on their neighbours.
#[derive(Clone, Copy, Debug)]
pub struct Boxes {
    len: u8,
    boxes: [SubBox; MOST_BOXES],
}

const MOST_BOXES: usize = 28;

impl Boxes {
    const EMPTY: Self = Self { len: 0, boxes: [([0; 3], [0; 3]); MOST_BOXES] };

    pub fn of(list: &[SubBox]) -> Self {
        let mut b = Self::EMPTY;
        list.iter().for_each(|x| b.push(*x));
        b
    }

    pub(crate) fn push(&mut self, b: SubBox) {
        self.boxes[self.len as usize] = b;
        self.len += 1;
    }

    /// The same, but for what can be done without once the list is full.
    pub(crate) fn add(&mut self, b: SubBox) {
        if (self.len as usize) < self.boxes.len() {
            self.push(b);
        }
    }
}

impl Deref for Boxes {
    type Target = [SubBox];
    fn deref(&self) -> &[SubBox] {
        &self.boxes[..self.len as usize]
    }
}

const FULL: SubBox = ([0, 0, 0], [16, 16, 16]);
/// How high fences and handrails stop you, above their own floor.
const FENCE_TOP: u8 = 24;
const RAIL_TOP: u8 = 36;

impl Shape {
    /// Visible boxes in block-local sixteenths: (min, max), as the block
    /// looks on its own.
    pub fn boxes(self) -> &'static [SubBox] {
        match self {
            Shape::Cube => &[FULL],
            Shape::Torch => &[([7, 0, 7], [9, 7, 9]), ([6, 7, 6], [10, 10, 10])],
            Shape::WallTorch(0) => &[([13, 2, 7], [15, 9, 9]), ([12, 9, 6], [16, 12, 10])],
            Shape::WallTorch(1) => &[([1, 2, 7], [3, 9, 9]), ([0, 9, 6], [4, 12, 10])],
            Shape::WallTorch(4) => &[([7, 2, 13], [9, 9, 15]), ([6, 9, 12], [10, 12, 16])],
            Shape::WallTorch(_) => &[([7, 2, 1], [9, 9, 3]), ([6, 9, 0], [10, 12, 4])],
            Shape::Model(b) => b,
            Shape::Cross => &[([2, 0, 2], [14, 13, 14])],
            Shape::Pad => &[([1, 0, 1], [15, 1, 15])],
            Shape::Fence => &POST_BOXES,
            Shape::Bridge(a) => &DECK_BOXES[a as usize],
            Shape::Wire(mask) => std::slice::from_ref(&WIRE_BOXES[mask.trailing_zeros() as usize % 6]),
            Shape::Fitting(_, b) => b,
            Shape::Pipe => &PIPE_BOXES,
            Shape::Branch(_, thick) => std::slice::from_ref(&KNOTS[thick as usize % 3]),
        }
    }

    /// Drawn from its flat texture rather than as boxes.
    pub fn is_flat(self) -> bool {
        matches!(self, Shape::Cross | Shape::Pad)
    }

    /// Drawn as solid pieces of its texture.
    pub fn is_model(self) -> bool {
        matches!(self, Shape::Model(_) | Shape::Fence | Shape::Bridge(_) | Shape::Wire(_) | Shape::Fitting(..) | Shape::Pipe | Shape::Branch(..))
    }

    /// The parts of it that can be pointed at, one by one.
    pub fn targets(self) -> impl Iterator<Item = (Vec3, Vec3)> {
        let mask = if let Shape::Wire(m) = self { m } else { 0 };
        // A branch from where it grows to its middle, and on as far again.
        let limbs = if let Shape::Branch(from, thick) = self {
            [1, -1].map(|on| Some(bounds_of(&[KNOTS[thick as usize % 3], reach(branch_dir(from) * on, 1 + thick)])))
        } else {
            [None; 2]
        };
        let whole = (mask == 0 && limbs[0].is_none()).then(|| self.bounds());
        limbs.into_iter().flatten().chain(whole).chain((0..6).filter(move |f| mask & 1 << f != 0).map(|f| bounds_of(std::slice::from_ref(&WIRE_BOXES[f]))))
    }

    /// Box used for targeting and the selection outline, in block units.
    pub fn bounds(self) -> (Vec3, Vec3) {
        if let Shape::WallTorch(d) = self {
            // From the wall to where the head ends up.
            let out = -FACE_DIRS[d as usize].as_vec3();
            let middle = Vec3::new(0.5, 7.0 / 16.0, 0.5) - out * 5.0 / 16.0;
            let half = out.abs() * 3.0 / 16.0 + (Vec3::ONE - out.abs()) * Vec3::new(2.0, 5.0, 2.0) / 16.0;
            return (middle - half, middle + half);
        }
        if let Shape::Wire(_) | Shape::Branch(..) = self {
            return self.targets().reduce(|a, b| (a.0.min(b.0), a.1.max(b.1))).unwrap_or_default();
        }
        bounds_of(self.boxes())
    }

    /// Where a light-emitting shape's light appears to come from, in block units.
    pub fn light_origin(self) -> Vec3 {
        match self {
            // The middle of the flame.
            Shape::Torch | Shape::WallTorch(_) => {
                let (lo, hi) = self.boxes()[1];
                let foot = Vec3::new((lo[0] + hi[0]) as f32, hi[1] as f32 * 2.0, (lo[2] + hi[2]) as f32) / 32.0;
                let lean = match self {
                    Shape::WallTorch(d) => {
                        FACE_DIRS[d as usize].as_vec3() * (TORCH_GAP - TORCH_LEAN * (hi[1] as f32 - TORCH_FOOT)) / 16.0
                    }
                    _ => Vec3::ZERO,
                };
                foot + lean + Vec3::Y * 3.0 / 16.0
            }
            _ => Vec3::splat(0.5),
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct BlockDef {
    pub name: &'static str,
    pub layer: RenderLayer,
    /// Participates in collision.
    pub solid: bool,
    /// How much light is lost passing through, 0..=15. 15 blocks light fully.
    pub opacity: u8,
    /// Block light emitted per colour channel (red, green, blue), 0..=15.
    pub emission: [u8; 3],
    /// Its texture glows by itself, though it lights nothing around it.
    pub shines: bool,
    pub shape: Shape,
    /// Faces between two blocks of this same type are culled (glass, water).
    pub cull_same: bool,
    /// Can be targeted by the crosshair.
    pub selectable: bool,
    /// Placing a block into this one replaces it (air, water).
    pub replaceable: bool,
    pub textures: FaceTextures,
    /// Its texture shows whole, cut to shape, rather than a stick's worth.
    pub whole: bool,
    /// Base mining time in seconds; negative means unbreakable in survival.
    pub hardness: f32,
    /// Tool class that mines this block faster.
    pub tool: Option<ToolKind>,
    /// Without the right tool the block breaks slowly and drops nothing.
    pub needs_tool: bool,
    /// The least tool that will do, where one is needed.
    pub tier: u8,
    pub drops: Drops,
    /// Which of its family this is; 0 is the one its item places.
    pub variant: u8,
}

const PICK: Option<ToolKind> = Some(ToolKind::Pickaxe);
const AXE: Option<ToolKind> = Some(ToolKind::Axe);
const SHOVEL: Option<ToolKind> = Some(ToolKind::Shovel);

/// An ordinary opaque block.
const fn cube(textures: FaceTextures) -> BlockDef {
    BlockDef {
        name: "",
        layer: RenderLayer::Opaque,
        solid: true,
        opacity: 15,
        emission: [0; 3],
        shines: false,
        shape: Shape::Cube,
        cull_same: false,
        selectable: true,
        replaceable: false,
        textures,
        whole: false,
        hardness: 1.0,
        tool: None,
        needs_tool: false,
        tier: 1,
        drops: Drops::Itself,
        variant: 0,
    }
}

/// Unbreakable, unselectable fluid-like block.
const fn intangible(layer: RenderLayer, opacity: u8, textures: FaceTextures) -> BlockDef {
    BlockDef {
        layer,
        solid: false,
        opacity,
        cull_same: true,
        selectable: false,
        replaceable: true,
        hardness: -1.0,
        drops: Drops::Nothing,
        ..cube(textures)
    }
}

/// Water never stops light, so none has to be worked out again as it moves.
const fn water() -> BlockDef {
    intangible(RenderLayer::Translucent, 0, all("water"))
}

/// A small light-emitting stick: no collision, breaks instantly.
const fn torch(shape: Shape, side: &'static str) -> BlockDef {
    BlockDef { layer: RenderLayer::Cutout, solid: false, opacity: 0, shape, ..cube(faces("torch_top", "torch_side", side)) }.mined(0.0, None, false).glows([12, 7, 2])
}

/// A torch about to go out.
const fn low_torch(shape: Shape, side: &'static str) -> BlockDef {
    torch(shape, side).glows([7, 3, 1])
}

/// A torch that has: only its stick is any good.
const fn dead_torch(shape: Shape, side: &'static str) -> BlockDef {
    BlockDef { textures: faces("torch_out_top", "torch_out_side", side), ..torch(shape, side) }.glows([0; 3]).drops(Drops::Item("stick"))
}

const fn lantern(texture: &'static str) -> BlockDef {
    shaped(texture, &LANTERN_BOXES).mined(0.3, None, false).no_body()
}

/// A light for finding a place by from far off. It never burns out.
const fn beacon() -> BlockDef {
    BlockDef { textures: faces("beacon_top", "beacon_top", "beacon"), ..shaped("beacon", &BEACON_BOXES) }.glows([12, 13, 15]).mined(1.0, PICK, false)
}

/// Something growing: no collision, gone at a touch.
const fn plant(texture: &'static str, shape: Shape) -> BlockDef {
    BlockDef { layer: RenderLayer::Cutout, solid: false, opacity: 0, shape, ..cube(all(texture)) }.mined(0.0, None, false)
}

/// Pieces cut from a block of `texture`.
const fn shaped(texture: &'static str, boxes: &'static [SubBox]) -> BlockDef {
    BlockDef { layer: RenderLayer::Cutout, opacity: 0, shape: Shape::Model(boxes), whole: true, ..cube(all(texture)) }
}

const fn bellows_of(side: &'static str, boxes: &'static [SubBox]) -> BlockDef {
    BlockDef { textures: faces("bellows_top", "planks", side), ..shaped(side, boxes) }
}

const fn leaves(texture: &'static str) -> BlockDef {
    BlockDef { layer: RenderLayer::Cutout, opacity: 1, ..cube(all(texture)) }.mined(0.2, None, false).drops(Drops::Nothing)
}

const fn glass() -> BlockDef {
    BlockDef { layer: RenderLayer::Cutout, opacity: 0, cull_same: true, ..cube(all("glass")) }.mined(0.3, None, false)
}

const fn jack_lantern(side: u8, face: &'static str) -> BlockDef {
    cube(faces("pumpkin_top", "pumpkin_top", "pumpkin_side").front(side, face)).mined(1.0, AXE, false).variant(side)
}

const fn lit_jack(side: u8) -> BlockDef {
    jack_lantern(side, "jack_lantern").glows([12, 8, 3])
}

const fn low_jack(side: u8) -> BlockDef {
    jack_lantern(side, "jack_lantern_low").glows([7, 3, 1]).variant(side + 4)
}

const fn dead_jack(side: u8) -> BlockDef {
    jack_lantern(side, "jack_lantern_out").drops(Drops::Item("pumpkin")).variant(side + 8)
}

/// Glowing crystal: a coloured light source found in deep caves.
const fn crystal(texture: &'static str, emission: [u8; 3]) -> BlockDef {
    cube(all(texture)).mined(1.2, PICK, false).glows(emission)
}

/// A trunk on its side, along x (0) or z (1).
const fn lying(top: &'static str, side: &'static str, flat: &'static str, axis: u8) -> BlockDef {
    let along = if axis == 0 { flat } else { side };
    cube(FaceTextures { ends: Some((axis, top)), ..faces(along, along, flat) }).variant(axis + 1)
}

/// Branches break by themselves once what they grow from is gone.
const fn branch(bark: &'static str, v: u8) -> BlockDef {
    let (from, thick) = (v % BRANCH_WAYS, v / BRANCH_WAYS);
    BlockDef { shape: Shape::Branch(from, thick), ..shaped(bark, &KNOTS) }.mined(0.35, AXE, false).drops(Drops::Item("stick"))
}

impl BlockDef {
    const fn mined(self, hardness: f32, tool: Option<ToolKind>, needs_tool: bool) -> Self {
        Self { hardness, tool, needs_tool, ..self }
    }

    const fn tier(self, tier: u8) -> Self {
        Self { tier, ..self }
    }

    const fn drops(self, drops: Drops) -> Self {
        Self { drops, ..self }
    }

    const fn glows(self, emission: [u8; 3]) -> Self {
        Self { emission, ..self }
    }

    const fn variant(self, variant: u8) -> Self {
        Self { variant, ..self }
    }

    /// Shaped by what's next to it.
    const fn joined(self, shape: Shape) -> Self {
        Self { shape, ..self }
    }

    /// You walk straight through it.
    const fn no_body(self) -> Self {
        Self { solid: false, ..self }
    }

    /// Textured like a torch, from the middle of its drawing.
    const fn stick(self) -> Self {
        Self { whole: false, ..self }
    }

    /// Greenery that building simply replaces.
    const fn wild(self) -> Self {
        Self { replaceable: true, drops: Drops::Nothing, ..self }
    }

    /// Bright in the dark, without lighting anything else.
    const fn shines(self) -> Self {
        Self { shines: true, ..self }
    }

    /// Emits any light.
    pub const fn emits(&self) -> bool {
        self.emission[0] > 0 || self.emission[1] > 0 || self.emission[2] > 0
    }
}

const LAMP_LOOKS: [&str; 3] = ["electric_lamp_out", "electric_lamp_dim", "electric_lamp"];

/// The clearest light there is, in nine steps from nothing.
const fn electric_lamp(face: u8, step: u8) -> BlockDef {
    const fn at(full: u8, step: u8) -> u8 {
        (full * step + 4) / 8
    }
    fitting(LAMP_LOOKS[(step as usize).div_ceil(4)], face, &LAMP_BOXES).glows([at(15, step), at(14, step), at(12, step)])
}

/// Something small fixed to a face.
const fn fitting(texture: &'static str, face: u8, boxes: &'static [[SubBox; 3]; 6]) -> BlockDef {
    let mut b = shaped(texture, &boxes[face as usize]).no_body().mined(0.2, None, false);
    b.shape = Shape::Fitting(face, &boxes[face as usize]);
    b
}

const TIMER_LOOKS: [[&str; 2]; 3] = [["timer_night", "timer_night_on"], ["timer_day", "timer_day_on"], ["timer_evening", "timer_evening_on"]];
const GAUGES: [&str; 5] = ["battery_0", "battery_1", "battery_2", "battery_3", "battery_4"];

/// Electric parts have too many forms to list one by one. Each is a run of
/// ids after those of the heaps: its name, how many, and which is which.
const RUNS: [(&str, usize); 21] = [
    // By the faces it's on.
    ("wire", 63),
    // By face, and then by brightness, whether they're on, and hours.
    ("insulator", 6),
    ("electric_lamp", 6 * 9),
    ("switch", 6 * 2),
    ("timer", 6 * 2 * 3),
    ("sensor", 6 * 2),
    // By the way through, how far open, and which half.
    ("auto_door", 2 * 4 * 2),
    // By side, and how full.
    ("small_battery", 4 * 5),
    // By side, and whether it's at work.
    ("electric_furnace", 4 * 2),
    ("big_battery", 4 * 5),
    ("emberstone_generator", 4 * 2),
    // By side, and what's in it: nothing, a drill, a full one, or a saw, or a
    // full one of those.
    ("tool_charger", 4 * 5),
    // With nothing on it, and at work, and done.
    ("skiff_dock", 3),
    // By what they grow from, and how thick.
    ("branch", BRANCH_WAYS as usize * 3),
    ("pale_branch", BRANCH_WAYS as usize * 3),
    ("hardwood_branch", BRANCH_WAYS as usize * 3),
    // What the seasons make of things (see [`crate::season`]). Leaves by which
    // of `LEAF_KINDS` they are, and what colour they've turned.
    ("turned_leaves", LEAF_KINDS.len() * 3),
    ("green_leaves", LEAF_KINDS.len()),
    // Where they'll be again in spring.
    ("bare_leaves", LEAF_KINDS.len()),
    // One to three eighths deep; from there on it's heaps.
    ("snow_cover", 3),
    // By what water it was.
    ("frozen", (blocks::FLOW_7.0 - blocks::WATER.0) as usize + 1),
];
/// Leaves that come and go with the seasons.
pub(crate) const LEAF_KINDS: [BlockId; 7] = [
    blocks::LEAVES,
    blocks::HARDWOOD_LEAVES,
    blocks::FRUIT_LEAVES,
    blocks::BLOSSOM_LEAVES,
    blocks::AMBER_LEAVES,
    blocks::SCARLET_LEAVES,
    blocks::GOLDEN_LEAVES,
];
const TURNED: [&str; 3] = ["amber_leaves", "scarlet_leaves", "golden_leaves"];
static COVERS: [[SubBox; 1]; 3] = [[([0, 0, 0], [16, 2, 16])], [([0, 0, 0], [16, 4, 16])], [([0, 0, 0], [16, 6, 16])]];
/// Ice as high as the water was, and a fall caught as it fell.
static FROZEN_BOXES: [[SubBox; 1]; 8] = {
    let mut out = [[([2, 0, 2], [14, 16, 14])]; 8];
    let mut i = 1;
    while i < 8 {
        out[i] = [([0, 0, 0], [16, i as u8 * 2, 16])];
        i += 1;
    }
    out
};
const BIG_GAUGES: [&str; 5] = ["big_battery_0", "big_battery_1", "big_battery_2", "big_battery_3", "big_battery_4"];
const DOCKS: [&str; 3] = ["skiff_dock", "skiff_dock_busy", "skiff_dock_full"];
const CHARGERS: [&str; 3] = ["tool_charger", "tool_charger_busy", "tool_charger_full"];

const fn run_form(run: usize, v: u8) -> BlockDef {
    let (face, on) = (v % 6, v / 6 % 2);
    match run {
        0 => {
            let mut b = shaped("wire", &WIRE_BOXES).no_body().mined(0.0, None, false);
            b.shape = Shape::Wire(v + 1);
            b
        }
        1 => fitting("insulator", face, &INSULATOR_BOXES),
        2 => electric_lamp(face, v / 6),
        3 => fitting(if on == 1 { "switch_on" } else { "switch" }, face, if on == 1 { &SWITCH_ON_BOXES } else { &SWITCH_BOXES }),
        4 => fitting(TIMER_LOOKS[v as usize / 12][on as usize], face, &TIMER_BOXES),
        5 => fitting(if on == 1 { "sensor_on" } else { "sensor" }, face, &SENSOR_BOXES),
        6 => shaped(if v < 8 { "auto_door_lower" } else { "auto_door_upper" }, &LEAF_BOXES[v as usize % 2][v as usize / 2 % 4]).mined(2.0, PICK, false),
        7 => cube(faces("battery_top", "battery_top", "battery_side").front(v % 4, GAUGES[v as usize / 4])).mined(2.0, PICK, false),
        9 => cube(faces("big_battery_top", "big_battery_top", "big_battery_side").front(v % 4, BIG_GAUGES[v as usize / 4])).mined(3.0, PICK, false),
        10 => {
            let b = cube(faces("ember_generator_top", "ember_generator_top", "ember_generator_side").front(v % 4, if v < 4 { "ember_generator" } else { "ember_generator_lit" }));
            b.mined(3.0, PICK, false).glows(if v < 4 { [0; 3] } else { [11, 6, 2] })
        }
        11 => {
            let front = CHARGERS[if v < 4 { 0 } else { 2 - v as usize / 4 % 2 }];
            let textures = faces("tool_charger_top", "electric_furnace_side", "tool_charger_side").front(v % 4, front);
            BlockDef { textures, ..shaped("tool_charger_side", &CHARGER_BOXES[v as usize % 4 / 2]) }.mined(2.0, PICK, false)
        }
        12 => {
            let b = BlockDef { textures: faces(DOCKS[v as usize], "skiff_dock_side", "skiff_dock_side"), ..shaped("skiff_dock_side", &DOCK_BOXES) };
            b.mined(2.0, PICK, false).glows([[0; 3], [9, 6, 3], [4, 9, 4]][v as usize])
        }
        13 => branch("log_side", v),
        14 => branch("pale_side", v),
        15 => branch("hardwood_side", v),
        16 => leaves(TURNED[v as usize % 3]),
        17 => leaves("leaves"),
        // As dark under them as ever, so that no light has to be worked out
        // again as they fall.
        18 => intangible(RenderLayer::Invisible, 1, all("log_side")),
        19 => BlockDef { replaceable: true, ..shaped("snow", &COVERS[v as usize]) }.no_body().mined(0.1, SHOVEL, false).drops(Drops::Nothing),
        // Ice, but it stops light no more than the water did.
        20 => {
            let ice = if v == 0 { BlockDef { layer: RenderLayer::Cutout, opacity: 0, cull_same: true, ..cube(all("ice")) } } else { shaped("ice", &FROZEN_BOXES[v as usize - 1]) };
            ice.mined(0.6, PICK, false).drops(Drops::Item("ice"))
        }
        _ => {
            let b = cube(faces("electric_furnace_top", "electric_furnace_top", "electric_furnace_side").front(v % 4, if v < 4 { "electric_furnace" } else { "electric_furnace_lit" }));
            b.mined(2.0, PICK, false).glows(if v < 4 { [0; 3] } else { [10, 7, 4] })
        }
    }
}

/// Where a run starts, counted from the first of them.
const fn run_start(run: usize) -> usize {
    let (mut i, mut at) = (0, 0);
    while i < run {
        at += RUNS[i].1;
        i += 1;
    }
    at
}

const RUN_FORMS: usize = run_start(RUNS.len());

/// "wire" for the first of a run, then "wire_01" and so on.
static RUN_NAMES: [([u8; 24], usize); RUN_FORMS] = {
    let mut out = [([0; 24], 0); RUN_FORMS];
    let (mut run, mut i) = (0, 0);
    while run < RUNS.len() {
        let name = RUNS[run].0.as_bytes();
        let mut v = 0;
        while v < RUNS[run].1 {
            let mut k = 0;
            while k < name.len() {
                out[i].0[k] = name[k];
                k += 1;
            }
            if v > 0 {
                out[i].0[k] = b'_';
                out[i].0[k + 1] = b'0' + (v / 10) as u8;
                out[i].0[k + 2] = b'0' + (v % 10) as u8;
                k += 3;
            }
            out[i].1 = k;
            v += 1;
            i += 1;
        }
        run += 1;
    }
    out
};

const fn run_def(i: usize) -> BlockDef {
    let mut run = 0;
    while run_start(run + 1) <= i {
        run += 1;
    }
    let v = (i - run_start(run)) as u8;
    let (name, n) = &RUN_NAMES[i];
    BlockDef {
        name: match std::str::from_utf8(name.split_at(*n).0) {
            Ok(name) => name,
            Err(_) => unreachable!(),
        },
        variant: v,
        ..run_form(run, v)
    }
}

const fn run_id(run: usize) -> BlockId {
    BlockId((LISTED.len() + HEAPS + run_start(run)) as u16)
}

/// The first of each run.
mod runs {
    use super::{BlockId, run_id};
    pub const WIRE: BlockId = run_id(0);
    pub const INSULATOR: BlockId = run_id(1);
    pub const ELECTRIC_LAMP: BlockId = run_id(2);
    pub const SWITCH: BlockId = run_id(3);
    pub const TIMER: BlockId = run_id(4);
    pub const SENSOR: BlockId = run_id(5);
    pub const AUTO_DOOR: BlockId = run_id(6);
    pub const SMALL_BATTERY: BlockId = run_id(7);
    pub const ELECTRIC_FURNACE: BlockId = run_id(8);
    pub const BIG_BATTERY: BlockId = run_id(9);
    pub const EMBERSTONE_GENERATOR: BlockId = run_id(10);
    pub const TOOL_CHARGER: BlockId = run_id(11);
    pub const SKIFF_DOCK: BlockId = run_id(12);
    pub const BRANCH: BlockId = run_id(13);
    pub const PALE_BRANCH: BlockId = run_id(14);
    pub const HARDWOOD_BRANCH: BlockId = run_id(15);
    pub const TURNED_LEAVES: BlockId = run_id(16);
    pub const GREEN_LEAVES: BlockId = run_id(17);
    pub const BARE_LEAVES: BlockId = run_id(18);
    pub const SNOW_COVER: BlockId = run_id(19);
    pub const FROZEN: BlockId = run_id(20);
}

/// Defines the table and a constant per block, numbered in order.
macro_rules! registry {
    ($($(#[$doc:meta])* $id:ident = $name:literal, $def:expr;)*) => {
        #[allow(non_camel_case_types, clippy::upper_case_acronyms)]
        enum Index { $($id),* }

        pub mod blocks {
            use super::{BlockId, Index};
            pub use super::runs::*;
            $($(#[$doc])* pub const $id: BlockId = BlockId(Index::$id as u16);)*
        }

        const LISTED: [BlockDef; [$($name),*].len()] = [$(BlockDef { name: $name, ..$def }),*];
    };
}

registry! {
    AIR = "air", intangible(RenderLayer::Invisible, 0, all("missing"));
    STONE = "stone", cube(all("stone")).mined(1.5, PICK, true).drops(Drops::Item("cobblestone"));
    DIRT = "dirt", cube(all("dirt")).mined(0.5, SHOVEL, false);
    GRASS = "grass", cube(faces("grass_top", "dirt", "grass_side")).mined(0.6, SHOVEL, false).drops(Drops::Item("dirt"));
    SAND = "sand", cube(all("sand")).mined(0.5, SHOVEL, false);
    GRAVEL = "gravel", cube(all("gravel")).mined(0.6, SHOVEL, false);
    CLAY = "clay", cube(all("clay")).mined(0.6, SHOVEL, false);
    SNOW = "snow", cube(all("snow")).mined(0.3, SHOVEL, false);
    COBBLESTONE = "cobblestone", cube(all("cobblestone")).mined(2.0, PICK, true);
    MOSSY_STONE = "mossy_stone", cube(faces("moss", "stone", "mossy_stone")).mined(1.5, PICK, true).drops(Drops::Item("cobblestone"));
    DEEPSTONE = "deepstone", cube(all("deepstone")).mined(3.0, PICK, true);
    COAL_ORE = "coal_ore", cube(all("coal_ore")).mined(2.0, PICK, true).drops(Drops::Item("coal"));
    IRON_ORE = "iron_ore", cube(all("iron_ore")).mined(2.5, PICK, true).tier(2).drops(Drops::Item("raw_iron"));
    /// The rock islands hang from. It stays wherever it is put.
    FLOATSTONE = "floatstone", cube(all("floatstone")).mined(5.0, PICK, true).tier(3);
    /// Ground of the stony world.
    DRY_ROCK = "dry_rock", cube(faces("dry_rock_top", "dry_rock_top", "dry_rock")).mined(2.0, PICK, true);
    CRACKED_EARTH = "cracked_earth", cube(all("cracked_earth")).mined(1.0, SHOVEL, false);
    /// Rock that ore has coloured: where there's some, there's ore near.
    RUSTY_ROCK = "rusty_rock", cube(all("rusty_rock")).mined(2.0, PICK, true);
    GREEN_ROCK = "green_rock", cube(all("green_rock")).mined(2.0, PICK, true);
    COPPER_ORE = "copper_ore", cube(all("copper_ore")).mined(2.5, PICK, true).tier(2).drops(Drops::Item("raw_copper"));
    /// What steam leaves behind.
    SULFUR_CRUST = "sulfur_crust", cube(all("sulfur_crust")).mined(1.0, PICK, true).drops(Drops::Item("sulfur"));
    STEAM_VENT = "steam_vent", cube(faces("steam_vent", "dry_rock_top", "sulfur_crust")).mined(2.0, PICK, true).drops(Drops::Nothing);
    /// Hot for good. Only steel gets it out.
    EMBERSTONE = "emberstone", cube(all("emberstone")).mined(4.0, PICK, true).tier(4).glows([11, 5, 1]);
    AZURE_CRYSTAL = "azure_crystal", crystal("azure_crystal", [2, 6, 11]);
    ROSE_CRYSTAL = "rose_crystal", crystal("rose_crystal", [11, 3, 8]);
    VERDANT_CRYSTAL = "verdant_crystal", crystal("verdant_crystal", [3, 11, 5]);
    /// Ground of the other kinds of island.
    LEAF_LITTER = "leaf_litter", cube(faces("leaf_litter", "dirt", "leaf_litter_side")).mined(0.6, SHOVEL, false).drops(Drops::Item("dirt"));
    SPORE_TURF = "spore_turf", cube(faces("spore_turf", "dirt", "spore_turf_side")).mined(0.6, SHOVEL, false).drops(Drops::Item("dirt"));
    RED_SAND = "red_sand", cube(all("red_sand")).mined(0.5, SHOVEL, false);
    RED_ROCK = "red_rock", cube(all("red_rock")).mined(1.5, PICK, true);
    OCHRE_ROCK = "ochre_rock", cube(all("ochre_rock")).mined(1.5, PICK, true);
    ICE = "ice", cube(all("ice")).mined(0.6, PICK, false);
    MARBLE = "marble", cube(all("marble")).mined(1.5, PICK, true);
    /// Great crystals shine by themselves but light nothing around them.
    SKY_QUARTZ = "sky_quartz", cube(all("sky_quartz")).mined(1.2, PICK, false).shines();
    DAWN_QUARTZ = "dawn_quartz", cube(all("dawn_quartz")).mined(1.2, PICK, false).shines();
    /// Firm enough to walk on, soft enough to fall onto.
    CLOUD = "cloud", cube(all("cloud")).mined(0.3, None, false);
    ROSE_CLOUD = "rose_cloud", cube(all("rose_cloud")).mined(0.3, None, false);
    DUSK_CLOUD = "dusk_cloud", cube(all("dusk_cloud")).mined(0.3, None, false);
    /// Giant mushrooms.
    MUSHROOM_STEM = "mushroom_stem", cube(faces("mushroom_flesh", "mushroom_flesh", "mushroom_stem")).mined(1.0, AXE, false);
    RED_CAP = "red_cap", cube(all("red_cap")).mined(0.6, AXE, false);
    VIOLET_CAP = "violet_cap", cube(all("violet_cap")).mined(0.6, AXE, false);
    GLOWCAP = "glowcap", cube(all("glowcap")).mined(0.6, AXE, false).glows([4, 11, 9]);
    /// Trees.
    LOG = "log", cube(faces("log_top", "log_top", "log_side")).mined(2.0, AXE, false);
    LOG_X = "log_x", lying("log_top", "log_side", "log_flat", 0).mined(2.0, AXE, false);
    LOG_Z = "log_z", lying("log_top", "log_side", "log_flat", 1).mined(2.0, AXE, false);
    PALE_LOG = "pale_log", cube(faces("pale_top", "pale_top", "pale_side")).mined(2.0, AXE, false);
    PALE_LOG_X = "pale_log_x", lying("pale_top", "pale_side", "pale_flat", 0).mined(2.0, AXE, false);
    PALE_LOG_Z = "pale_log_z", lying("pale_top", "pale_side", "pale_flat", 1).mined(2.0, AXE, false);
    HARDWOOD_LOG = "hardwood_log", cube(faces("hardwood_top", "hardwood_top", "hardwood_side")).mined(3.0, AXE, false);
    HARDWOOD_LOG_X = "hardwood_log_x", lying("hardwood_top", "hardwood_side", "hardwood_flat", 0).mined(3.0, AXE, false);
    HARDWOOD_LOG_Z = "hardwood_log_z", lying("hardwood_top", "hardwood_side", "hardwood_flat", 1).mined(3.0, AXE, false);
    /// An amber tree's trunk where resin gathers, and one that's been emptied.
    RESIN_LOG = "resin_log", cube(faces("log_top", "log_top", "resin_log")).mined(2.0, AXE, false).drops(Drops::Item("log"));
    RESIN_LOG_DRY = "resin_log_dry", cube(faces("log_top", "log_top", "resin_log_dry")).mined(2.0, AXE, false).drops(Drops::Item("log")).variant(1);
    LEAVES = "leaves", leaves("leaves");
    HARDWOOD_LEAVES = "hardwood_leaves", leaves("hardwood_leaves");
    FRUIT_LEAVES = "fruit_leaves", leaves("fruit_leaves").drops(Drops::Item("fruit"));
    BLOSSOM_LEAVES = "blossom_leaves", leaves("blossom_leaves");
    AMBER_LEAVES = "amber_leaves", leaves("amber_leaves");
    SCARLET_LEAVES = "scarlet_leaves", leaves("scarlet_leaves");
    GOLDEN_LEAVES = "golden_leaves", leaves("golden_leaves");
    NEEDLES = "needles", leaves("needles");
    SNOWY_NEEDLES = "snowy_needles", leaves("snowy_needles");
    SAPLING = "sapling", plant("sapling", Shape::Cross);
    PALE_SAPLING = "pale_sapling", plant("pale_sapling", Shape::Cross);
    HARDWOOD_SAPLING = "hardwood_sapling", plant("hardwood_sapling", Shape::Cross);
    FRUIT_SAPLING = "fruit_sapling", plant("fruit_sapling", Shape::Cross);
    AMBER_SAPLING = "amber_sapling", plant("amber_sapling", Shape::Cross);
    FIR_SAPLING = "fir_sapling", plant("fir_sapling", Shape::Cross);
    /// Plants.
    TALL_GRASS = "tall_grass", plant("tall_grass", Shape::Cross).wild();
    FERN = "fern", plant("fern", Shape::Cross).wild();
    POPPY = "poppy", plant("poppy", Shape::Cross);
    DAISY = "daisy", plant("daisy", Shape::Cross);
    CORNFLOWER = "cornflower", plant("cornflower", Shape::Cross);
    BUTTERCUP = "buttercup", plant("buttercup", Shape::Cross);
    LILY_PAD = "lily_pad", plant("lily_pad", Shape::Pad);
    REEDS = "reeds", plant("reeds", Shape::Cross).mined(0.1, None, false);
    TOADSTOOL = "toadstool", plant("toadstool", Shape::Cross);
    GLOWSHROOM = "glowshroom", plant("glowshroom", Shape::Cross).glows([3, 9, 7]);
    DRY_SHRUB = "dry_shrub", plant("dry_shrub", Shape::Cross).wild();
    FROSTBELL = "frostbell", plant("frostbell", Shape::Cross);
    STARFLOWER = "starflower", plant("starflower", Shape::Cross);
    PRISM_SHARD = "prism_shard", plant("prism_shard", Shape::Cross).mined(0.3, None, false).glows([6, 5, 9]);
    /// Climbable, and hangs from whatever is above.
    VINE = "vine", plant("vine", Shape::Cross).mined(0.2, None, false);
    CACTUS = "cactus", shaped("cactus", &CACTUS_BOXES).mined(0.5, None, false);
    PUMPKIN = "pumpkin", cube(faces("pumpkin_top", "pumpkin_top", "pumpkin_side")).mined(1.0, AXE, false);
    /// Carved, with a torch in it. Burns down as torches do.
    JACK_LANTERN = "jack_lantern", lit_jack(0);
    JACK_LANTERN_W = "jack_lantern_w", lit_jack(1);
    JACK_LANTERN_S = "jack_lantern_s", lit_jack(2);
    JACK_LANTERN_N = "jack_lantern_n", lit_jack(3);
    JACK_LANTERN_LOW = "jack_lantern_low", low_jack(0);
    JACK_LANTERN_LOW_W = "jack_lantern_low_w", low_jack(1);
    JACK_LANTERN_LOW_S = "jack_lantern_low_s", low_jack(2);
    JACK_LANTERN_LOW_N = "jack_lantern_low_n", low_jack(3);
    JACK_LANTERN_OUT = "jack_lantern_out", dead_jack(0);
    JACK_LANTERN_OUT_W = "jack_lantern_out_w", dead_jack(1);
    JACK_LANTERN_OUT_S = "jack_lantern_out_s", dead_jack(2);
    JACK_LANTERN_OUT_N = "jack_lantern_out_n", dead_jack(3);
    /// Farming. Crops ripen from stage 0 to 3.
    TILLED_SOIL = "tilled_soil", cube(faces("tilled_soil", "dirt", "dirt")).mined(0.6, SHOVEL, false).drops(Drops::Item("dirt"));
    WET_SOIL = "wet_soil", cube(faces("wet_soil", "dirt", "dirt")).mined(0.6, SHOVEL, false).drops(Drops::Item("dirt")).variant(1);
    WHEAT = "wheat", plant("wheat_0", Shape::Cross).drops(Drops::Item("wheat_seeds")).variant(0);
    WHEAT_1 = "wheat_1", plant("wheat_1", Shape::Cross).drops(Drops::Item("wheat_seeds")).variant(1);
    WHEAT_2 = "wheat_2", plant("wheat_2", Shape::Cross).drops(Drops::Item("wheat_seeds")).variant(2);
    WHEAT_3 = "wheat_3", plant("wheat_3", Shape::Cross).drops(Drops::Item("wheat_seeds")).variant(3);
    CARROTS = "carrots", plant("carrots_0", Shape::Cross).drops(Drops::Item("carrot")).variant(0);
    CARROTS_1 = "carrots_1", plant("carrots_1", Shape::Cross).drops(Drops::Item("carrot")).variant(1);
    CARROTS_2 = "carrots_2", plant("carrots_2", Shape::Cross).drops(Drops::Item("carrot")).variant(2);
    CARROTS_3 = "carrots_3", plant("carrots_3", Shape::Cross).drops(Drops::Item("carrot")).variant(3);
    POTATOES = "potatoes", plant("potatoes_0", Shape::Cross).drops(Drops::Item("potato")).variant(0);
    POTATOES_1 = "potatoes_1", plant("potatoes_1", Shape::Cross).drops(Drops::Item("potato")).variant(1);
    POTATOES_2 = "potatoes_2", plant("potatoes_2", Shape::Cross).drops(Drops::Item("potato")).variant(2);
    POTATOES_3 = "potatoes_3", plant("potatoes_3", Shape::Cross).drops(Drops::Item("potato")).variant(3);
    /// What you build with.
    PLANKS = "planks", cube(all("planks")).mined(2.0, AXE, false);
    PALE_PLANKS = "pale_planks", cube(all("pale_planks")).mined(2.0, AXE, false);
    HARDWOOD_PLANKS = "hardwood_planks", cube(all("hardwood_planks")).mined(3.0, AXE, false);
    STONE_BRICKS = "stone_bricks", cube(all("stone_bricks")).mined(2.0, PICK, true);
    BRICKS = "bricks", cube(all("bricks")).mined(2.0, PICK, true);
    OLD_BRICK = "old_brick", cube(all("old_brick")).mined(3.0, PICK, true);
    RED_BRICKS = "red_bricks", cube(all("red_bricks")).mined(2.0, PICK, true);
    MARBLE_BRICKS = "marble_bricks", cube(all("marble_bricks")).mined(2.0, PICK, true);
    THATCH = "thatch", cube(all("thatch")).mined(0.4, None, false);
    WOOL = "wool", cube(all("wool")).mined(0.6, None, false);
    GLASS = "glass", glass();
    /// Half blocks and stairs, in the same order.
    PLANK_SLAB = "plank_slab", shaped("planks", &SLAB_BOXES).mined(1.2, AXE, false);
    PALE_SLAB = "pale_slab", shaped("pale_planks", &SLAB_BOXES).mined(1.2, AXE, false);
    HARDWOOD_SLAB = "hardwood_slab", shaped("hardwood_planks", &SLAB_BOXES).mined(1.8, AXE, false);
    COBBLESTONE_SLAB = "cobblestone_slab", shaped("cobblestone", &SLAB_BOXES).mined(1.2, PICK, true);
    STONE_BRICK_SLAB = "stone_brick_slab", shaped("stone_bricks", &SLAB_BOXES).mined(1.2, PICK, true);
    BRICK_SLAB = "brick_slab", shaped("bricks", &SLAB_BOXES).mined(1.2, PICK, true);
    OLD_BRICK_SLAB = "old_brick_slab", shaped("old_brick", &SLAB_BOXES).mined(2.0, PICK, true);
    THATCH_SLAB = "thatch_slab", shaped("thatch", &SLAB_BOXES).mined(0.3, None, false);
    RED_BRICK_SLAB = "red_brick_slab", shaped("red_bricks", &SLAB_BOXES).mined(1.2, PICK, true);
    MARBLE_BRICK_SLAB = "marble_brick_slab", shaped("marble_bricks", &SLAB_BOXES).mined(1.2, PICK, true);
    PLANK_STAIRS = "plank_stairs", shaped("planks", &STAIR_BOXES[0]).mined(1.50, AXE, false).variant(0);
    PLANK_STAIRS_W = "plank_stairs_w", shaped("planks", &STAIR_BOXES[1]).mined(1.50, AXE, false).variant(1);
    PLANK_STAIRS_S = "plank_stairs_s", shaped("planks", &STAIR_BOXES[2]).mined(1.50, AXE, false).variant(2);
    PLANK_STAIRS_N = "plank_stairs_n", shaped("planks", &STAIR_BOXES[3]).mined(1.50, AXE, false).variant(3);
    PALE_STAIRS = "pale_stairs", shaped("pale_planks", &STAIR_BOXES[0]).mined(1.50, AXE, false).variant(0);
    PALE_STAIRS_W = "pale_stairs_w", shaped("pale_planks", &STAIR_BOXES[1]).mined(1.50, AXE, false).variant(1);
    PALE_STAIRS_S = "pale_stairs_s", shaped("pale_planks", &STAIR_BOXES[2]).mined(1.50, AXE, false).variant(2);
    PALE_STAIRS_N = "pale_stairs_n", shaped("pale_planks", &STAIR_BOXES[3]).mined(1.50, AXE, false).variant(3);
    HARDWOOD_STAIRS = "hardwood_stairs", shaped("hardwood_planks", &STAIR_BOXES[0]).mined(2.25, AXE, false).variant(0);
    HARDWOOD_STAIRS_W = "hardwood_stairs_w", shaped("hardwood_planks", &STAIR_BOXES[1]).mined(2.25, AXE, false).variant(1);
    HARDWOOD_STAIRS_S = "hardwood_stairs_s", shaped("hardwood_planks", &STAIR_BOXES[2]).mined(2.25, AXE, false).variant(2);
    HARDWOOD_STAIRS_N = "hardwood_stairs_n", shaped("hardwood_planks", &STAIR_BOXES[3]).mined(2.25, AXE, false).variant(3);
    COBBLESTONE_STAIRS = "cobblestone_stairs", shaped("cobblestone", &STAIR_BOXES[0]).mined(1.50, PICK, true).variant(0);
    COBBLESTONE_STAIRS_W = "cobblestone_stairs_w", shaped("cobblestone", &STAIR_BOXES[1]).mined(1.50, PICK, true).variant(1);
    COBBLESTONE_STAIRS_S = "cobblestone_stairs_s", shaped("cobblestone", &STAIR_BOXES[2]).mined(1.50, PICK, true).variant(2);
    COBBLESTONE_STAIRS_N = "cobblestone_stairs_n", shaped("cobblestone", &STAIR_BOXES[3]).mined(1.50, PICK, true).variant(3);
    STONE_BRICK_STAIRS = "stone_brick_stairs", shaped("stone_bricks", &STAIR_BOXES[0]).mined(1.50, PICK, true).variant(0);
    STONE_BRICK_STAIRS_W = "stone_brick_stairs_w", shaped("stone_bricks", &STAIR_BOXES[1]).mined(1.50, PICK, true).variant(1);
    STONE_BRICK_STAIRS_S = "stone_brick_stairs_s", shaped("stone_bricks", &STAIR_BOXES[2]).mined(1.50, PICK, true).variant(2);
    STONE_BRICK_STAIRS_N = "stone_brick_stairs_n", shaped("stone_bricks", &STAIR_BOXES[3]).mined(1.50, PICK, true).variant(3);
    BRICK_STAIRS = "brick_stairs", shaped("bricks", &STAIR_BOXES[0]).mined(1.50, PICK, true).variant(0);
    BRICK_STAIRS_W = "brick_stairs_w", shaped("bricks", &STAIR_BOXES[1]).mined(1.50, PICK, true).variant(1);
    BRICK_STAIRS_S = "brick_stairs_s", shaped("bricks", &STAIR_BOXES[2]).mined(1.50, PICK, true).variant(2);
    BRICK_STAIRS_N = "brick_stairs_n", shaped("bricks", &STAIR_BOXES[3]).mined(1.50, PICK, true).variant(3);
    OLD_BRICK_STAIRS = "old_brick_stairs", shaped("old_brick", &STAIR_BOXES[0]).mined(2.50, PICK, true).variant(0);
    OLD_BRICK_STAIRS_W = "old_brick_stairs_w", shaped("old_brick", &STAIR_BOXES[1]).mined(2.50, PICK, true).variant(1);
    OLD_BRICK_STAIRS_S = "old_brick_stairs_s", shaped("old_brick", &STAIR_BOXES[2]).mined(2.50, PICK, true).variant(2);
    OLD_BRICK_STAIRS_N = "old_brick_stairs_n", shaped("old_brick", &STAIR_BOXES[3]).mined(2.50, PICK, true).variant(3);
    THATCH_STAIRS = "thatch_stairs", shaped("thatch", &STAIR_BOXES[0]).mined(0.38, None, false).variant(0);
    THATCH_STAIRS_W = "thatch_stairs_w", shaped("thatch", &STAIR_BOXES[1]).mined(0.38, None, false).variant(1);
    THATCH_STAIRS_S = "thatch_stairs_s", shaped("thatch", &STAIR_BOXES[2]).mined(0.38, None, false).variant(2);
    THATCH_STAIRS_N = "thatch_stairs_n", shaped("thatch", &STAIR_BOXES[3]).mined(0.38, None, false).variant(3);
    RED_BRICK_STAIRS = "red_brick_stairs", shaped("red_bricks", &STAIR_BOXES[0]).mined(1.50, PICK, true).variant(0);
    RED_BRICK_STAIRS_W = "red_brick_stairs_w", shaped("red_bricks", &STAIR_BOXES[1]).mined(1.50, PICK, true).variant(1);
    RED_BRICK_STAIRS_S = "red_brick_stairs_s", shaped("red_bricks", &STAIR_BOXES[2]).mined(1.50, PICK, true).variant(2);
    RED_BRICK_STAIRS_N = "red_brick_stairs_n", shaped("red_bricks", &STAIR_BOXES[3]).mined(1.50, PICK, true).variant(3);
    MARBLE_BRICK_STAIRS = "marble_brick_stairs", shaped("marble_bricks", &STAIR_BOXES[0]).mined(1.50, PICK, true).variant(0);
    MARBLE_BRICK_STAIRS_W = "marble_brick_stairs_w", shaped("marble_bricks", &STAIR_BOXES[1]).mined(1.50, PICK, true).variant(1);
    MARBLE_BRICK_STAIRS_S = "marble_brick_stairs_s", shaped("marble_bricks", &STAIR_BOXES[2]).mined(1.50, PICK, true).variant(2);
    MARBLE_BRICK_STAIRS_N = "marble_brick_stairs_n", shaped("marble_bricks", &STAIR_BOXES[3]).mined(1.50, PICK, true).variant(3);
    /// Doors: 8 for the lower half, 8 for the upper; of each, 4 shut and 4 open.
    DOOR = "door", shaped("door_lower", &DOOR_BOXES[0]).mined(1.5, AXE, false).variant(0);
    DOOR_W = "door_w", shaped("door_lower", &DOOR_BOXES[1]).mined(1.5, AXE, false).variant(1);
    DOOR_S = "door_s", shaped("door_lower", &DOOR_BOXES[2]).mined(1.5, AXE, false).variant(2);
    DOOR_N = "door_n", shaped("door_lower", &DOOR_BOXES[3]).mined(1.5, AXE, false).variant(3);
    DOOR_OPEN_E = "door_open_e", shaped("door_lower", &DOOR_BOXES[2]).mined(1.5, AXE, false).variant(4);
    DOOR_OPEN_W = "door_open_w", shaped("door_lower", &DOOR_BOXES[3]).mined(1.5, AXE, false).variant(5);
    DOOR_OPEN_S = "door_open_s", shaped("door_lower", &DOOR_BOXES[0]).mined(1.5, AXE, false).variant(6);
    DOOR_OPEN_N = "door_open_n", shaped("door_lower", &DOOR_BOXES[1]).mined(1.5, AXE, false).variant(7);
    DOOR_UPPER_E = "door_upper_e", shaped("door_upper", &DOOR_BOXES[0]).mined(1.5, AXE, false).variant(8);
    DOOR_UPPER_W = "door_upper_w", shaped("door_upper", &DOOR_BOXES[1]).mined(1.5, AXE, false).variant(9);
    DOOR_UPPER_S = "door_upper_s", shaped("door_upper", &DOOR_BOXES[2]).mined(1.5, AXE, false).variant(10);
    DOOR_UPPER_N = "door_upper_n", shaped("door_upper", &DOOR_BOXES[3]).mined(1.5, AXE, false).variant(11);
    DOOR_UPPER_OPEN_E = "door_upper_open_e", shaped("door_upper", &DOOR_BOXES[2]).mined(1.5, AXE, false).variant(12);
    DOOR_UPPER_OPEN_W = "door_upper_open_w", shaped("door_upper", &DOOR_BOXES[3]).mined(1.5, AXE, false).variant(13);
    DOOR_UPPER_OPEN_S = "door_upper_open_s", shaped("door_upper", &DOOR_BOXES[0]).mined(1.5, AXE, false).variant(14);
    DOOR_UPPER_OPEN_N = "door_upper_open_n", shaped("door_upper", &DOOR_BOXES[1]).mined(1.5, AXE, false).variant(15);
    GATE = "gate", shaped("planks", GATES[0]).mined(1.2, AXE, false).variant(0);
    GATE_Z = "gate_z", shaped("planks", GATES[1]).mined(1.2, AXE, false).variant(1);
    GATE_OPEN = "gate_open", shaped("planks", GATES[2]).mined(1.2, AXE, false).variant(2);
    GATE_OPEN_Z = "gate_open_z", shaped("planks", GATES[3]).mined(1.2, AXE, false).variant(3);
    FENCE = "fence", shaped("planks", &POST_BOXES).joined(Shape::Fence).mined(1.2, AXE, false);
    LADDER = "ladder", shaped("planks", &LADDER_BOXES[0]).no_body().mined(0.4, AXE, false).variant(0);
    LADDER_W = "ladder_w", shaped("planks", &LADDER_BOXES[1]).no_body().mined(0.4, AXE, false).variant(1);
    LADDER_S = "ladder_s", shaped("planks", &LADDER_BOXES[2]).no_body().mined(0.4, AXE, false).variant(2);
    LADDER_N = "ladder_n", shaped("planks", &LADDER_BOXES[3]).no_body().mined(0.4, AXE, false).variant(3);
    /// Planks slung from ropes, running along x or z.
    ROPE_BRIDGE = "rope_bridge", shaped("planks", &DECK_BOXES[0]).joined(Shape::Bridge(0)).mined(0.5, AXE, false);
    ROPE_BRIDGE_Z = "rope_bridge_z", shaped("planks", &DECK_BOXES[1]).joined(Shape::Bridge(1)).mined(0.5, AXE, false).variant(1);
    /// Climbable; hangs from a block or more rope.
    ROPE = "rope", shaped("rope", &ROPE_BOXES).no_body().stick().mined(0.2, None, false);
    TORCH = "torch", torch(Shape::Torch, "torch_side");
    /// Wall torches, by the side of their wall.
    WALL_TORCH_PX = "wall_torch_px", torch(Shape::WallTorch(0), "wall_torch_side").variant(1);
    WALL_TORCH_NX = "wall_torch_nx", torch(Shape::WallTorch(1), "wall_torch_side").variant(2);
    WALL_TORCH_PZ = "wall_torch_pz", torch(Shape::WallTorch(4), "wall_torch_side").variant(3);
    WALL_TORCH_NZ = "wall_torch_nz", torch(Shape::WallTorch(5), "wall_torch_side").variant(4);
    /// The same five, burning low and then out (see [`Burn`]).
    TORCH_LOW = "torch_low", low_torch(Shape::Torch, "torch_side").variant(5);
    WALL_TORCH_LOW_PX = "wall_torch_low_px", low_torch(Shape::WallTorch(0), "wall_torch_side").variant(6);
    WALL_TORCH_LOW_NX = "wall_torch_low_nx", low_torch(Shape::WallTorch(1), "wall_torch_side").variant(7);
    WALL_TORCH_LOW_PZ = "wall_torch_low_pz", low_torch(Shape::WallTorch(4), "wall_torch_side").variant(8);
    WALL_TORCH_LOW_NZ = "wall_torch_low_nz", low_torch(Shape::WallTorch(5), "wall_torch_side").variant(9);
    TORCH_OUT = "torch_out", dead_torch(Shape::Torch, "torch_out_side").variant(10);
    WALL_TORCH_OUT_PX = "wall_torch_out_px", dead_torch(Shape::WallTorch(0), "wall_torch_out_side").variant(11);
    WALL_TORCH_OUT_NX = "wall_torch_out_nx", dead_torch(Shape::WallTorch(1), "wall_torch_out_side").variant(12);
    WALL_TORCH_OUT_PZ = "wall_torch_out_pz", dead_torch(Shape::WallTorch(4), "wall_torch_out_side").variant(13);
    WALL_TORCH_OUT_NZ = "wall_torch_out_nz", dead_torch(Shape::WallTorch(5), "wall_torch_out_side").variant(14);
    LANTERN = "lantern", lantern("lantern").glows([15, 13, 10]);
    LANTERN_LOW = "lantern_low", lantern("lantern_low").glows([9, 7, 5]).variant(1);
    LANTERN_OUT = "lantern_out", lantern("lantern_out").drops(Drops::Item("glass")).variant(2);
    BEACON = "beacon", beacon();
    /// Things you use.
    CRAFTING_TABLE = "crafting_table", cube(faces("table_top", "planks", "table_side")).mined(2.5, AXE, false);
    CHEST = "chest", cube(faces("chest_top", "planks", "chest_side").front(0, "chest_front")).mined(2.0, AXE, false).variant(0);
    CHEST_W = "chest_w", cube(faces("chest_top", "planks", "chest_side").front(1, "chest_front")).mined(2.0, AXE, false).variant(1);
    CHEST_S = "chest_s", cube(faces("chest_top", "planks", "chest_side").front(2, "chest_front")).mined(2.0, AXE, false).variant(2);
    CHEST_N = "chest_n", cube(faces("chest_top", "planks", "chest_side").front(3, "chest_front")).mined(2.0, AXE, false).variant(3);
    FURNACE = "furnace", cube(faces("furnace_top", "furnace_top", "furnace_side").front(0, "furnace_front")).mined(3.0, PICK, true).variant(0);
    FURNACE_W = "furnace_w", cube(faces("furnace_top", "furnace_top", "furnace_side").front(1, "furnace_front")).mined(3.0, PICK, true).variant(1);
    FURNACE_S = "furnace_s", cube(faces("furnace_top", "furnace_top", "furnace_side").front(2, "furnace_front")).mined(3.0, PICK, true).variant(2);
    FURNACE_N = "furnace_n", cube(faces("furnace_top", "furnace_top", "furnace_side").front(3, "furnace_front")).mined(3.0, PICK, true).variant(3);
    FURNACE_LIT = "furnace_lit", cube(faces("furnace_top", "furnace_top", "furnace_side").front(0, "furnace_lit")).mined(3.0, PICK, true).variant(4).glows([13, 7, 2]);
    FURNACE_LIT_W = "furnace_lit_w", cube(faces("furnace_top", "furnace_top", "furnace_side").front(1, "furnace_lit")).mined(3.0, PICK, true).variant(5).glows([13, 7, 2]);
    FURNACE_LIT_S = "furnace_lit_s", cube(faces("furnace_top", "furnace_top", "furnace_side").front(2, "furnace_lit")).mined(3.0, PICK, true).variant(6).glows([13, 7, 2]);
    FURNACE_LIT_N = "furnace_lit_n", cube(faces("furnace_top", "furnace_top", "furnace_side").front(3, "furnace_lit")).mined(3.0, PICK, true).variant(7).glows([13, 7, 2]);
    BELLOWS = "bellows", bellows_of("bellows", &BELLOWS_BOXES[0]).mined(1.5, AXE, false).variant(0);
    BELLOWS_W = "bellows_w", bellows_of("bellows", &BELLOWS_BOXES[1]).mined(1.5, AXE, false).variant(1);
    BELLOWS_S = "bellows_s", bellows_of("bellows", &BELLOWS_BOXES[2]).mined(1.5, AXE, false).variant(2);
    BELLOWS_N = "bellows_n", bellows_of("bellows", &BELLOWS_BOXES[3]).mined(1.5, AXE, false).variant(3);
    BELLOWS_DOWN = "bellows_down", bellows_of("bellows_down", &BELLOWS_BOXES[4]).mined(1.5, AXE, false).variant(4);
    BELLOWS_DOWN_W = "bellows_down_w", bellows_of("bellows_down", &BELLOWS_BOXES[5]).mined(1.5, AXE, false).variant(5);
    BELLOWS_DOWN_S = "bellows_down_s", bellows_of("bellows_down", &BELLOWS_BOXES[6]).mined(1.5, AXE, false).variant(6);
    BELLOWS_DOWN_N = "bellows_down_n", bellows_of("bellows_down", &BELLOWS_BOXES[7]).mined(1.5, AXE, false).variant(7);
    WATER_WHEEL = "water_wheel", shaped("water_wheel", &WHEEL_BOXES).no_body().mined(1.0, AXE, false);
    /// The hub of one; its sails are far bigger than it is.
    WINDMILL = "windmill", shaped("windmill", &MILL_BOXES).no_body().mined(1.0, AXE, false);
    SOLAR_PANEL = "solar_panel", BlockDef { textures: faces("solar_panel", "solar_panel_side", "solar_panel_side"), ..shaped("solar_panel", &PANEL_BOXES) }.mined(1.0, PICK, false);
    /// Turned by the axle that runs into it. The other electric parts are in
    /// [`RUNS`].
    GENERATOR = "generator", BlockDef { textures: faces("generator_top", "generator_top", "generator"), ..shaped("generator", &GENERATOR_BOXES) }.mined(2.0, PICK, false);
    PUMP = "pump", cube(faces("pump_top", "pump_top", "pump")).mined(2.0, PICK, false);
    /// One that has power, and water to move.
    PUMP_ON = "pump_on", cube(faces("pump_top", "pump_top", "pump")).mined(2.0, PICK, false).drops(Drops::Item("pump")).variant(1);
    PIPE = "pipe", shaped("pipe", &PIPE_BOXES).joined(Shape::Pipe).mined(0.6, PICK, false);
    /// Lets a platform down on a cable and draws it up again. With floatstone
    /// in it, it can hang as far out as you like.
    LIFT_WINCH = "lift_winch", BlockDef { textures: faces("lift_winch_top", "lift_winch_top", "lift_winch"), ..shaped("lift_winch", &WINCH_BOXES) }.mined(3.0, PICK, true);
    LIFT_LANDING = "lift_landing", cube(faces("lift_landing", "hardwood_planks", "lift_landing_side")).mined(2.0, PICK, false);
    /// What a platform is to stand on while it stands still. What's seen of
    /// it is the platform itself.
    LIFT_FLOOR = "lift_floor", BlockDef { layer: RenderLayer::Invisible, selectable: false, drops: Drops::Nothing, ..shaped("hardwood_planks", &[([0, 0, 0], [16, 4, 16])]) }.mined(-1.0, None, false);
    /// Wet, cracked rock that water wells up from. Broken, it's gone for good.
    SPRING = "spring", cube(all("spring")).mined(3.0, PICK, false).drops(Drops::Nothing);
    /// Rising air. Nothing to touch or to build around, but it lifts a parachute.
    UPDRAFT = "updraft", intangible(RenderLayer::Invisible, 0, all("missing"));
    /// Heavy air at the bottom of the deep cracks. No flame burns in it.
    BAD_AIR = "bad_air", intangible(RenderLayer::Invisible, 0, all("missing"));
    /// Water: a full block, falling, and one to seven eighths deep.
    WATER = "water", water();
    WATERFALL = "waterfall", water();
    FLOW_1 = "flow_1", water();
    FLOW_2 = "flow_2", water();
    FLOW_3 = "flow_3", water();
    FLOW_4 = "flow_4", water();
    FLOW_5 = "flow_5", water();
    FLOW_6 = "flow_6", water();
    FLOW_7 = "flow_7", water();
}

/// Loose ground that heaps up in pieces (see [`crate::rubble`]). Every way
/// of filling part of a cell with it is a block of its own, numbered after
/// those listed above.
pub(crate) const HEAP_BASES: [BlockId; 7] = [blocks::DIRT, blocks::SAND, blocks::GRAVEL, blocks::CLAY, blocks::SNOW, blocks::CRACKED_EARTH, blocks::RED_SAND];
/// Zero to two pieces in each quarter, but not none and not all.
pub(crate) const HEAP_KINDS: usize = 79;
const HEAPS: usize = HEAP_BASES.len() * HEAP_KINDS;

/// "heap_0_01": which base, and which of its kinds.
static HEAP_NAMES: [[u8; 9]; HEAPS] = {
    let mut out = [*b"heap_0_00"; HEAPS];
    let mut i = 0;
    while i < HEAPS {
        let (base, code) = (i / HEAP_KINDS, i % HEAP_KINDS + 1);
        out[i][5] += base as u8;
        out[i][7] += (code / 10) as u8;
        out[i][8] += (code % 10) as u8;
        i += 1;
    }
    out
};

/// The boxes of every kind, and how many: a layer at a time, neighbouring
/// pieces joined.
static HEAP_BOXES: [([SubBox; 4], usize); HEAP_KINDS] = {
    let mut out = [([FULL; 4], 0); HEAP_KINDS];
    let mut i = 0;
    while i < HEAP_KINDS {
        let code = i + 1;
        let h = [code % 3, code / 3 % 3, code / 9 % 3, code / 27];
        let mut up = 0;
        while up < 2 {
            let y = up as u8 * 8;
            // How far each row reaches along x, then one box for both if
            // they're alike.
            let mut z = 0;
            while z < 2 {
                let (a, b) = (h[z * 2] > up, h[z * 2 + 1] > up);
                let alike = z == 0 && a == (h[2] > up) && b == (h[3] > up);
                if a || b {
                    let (x0, x1) = (if a { 0 } else { 8 }, if b { 16 } else { 8 });
                    let z1 = if alike { 16 } else { z as u8 * 8 + 8 };
                    let n = out[i].1;
                    out[i].0[n] = ([x0, y, z as u8 * 8], [x1, y + 8, z1]);
                    out[i].1 = n + 1;
                }
                z += if alike { 2 } else { 1 };
            }
            up += 1;
        }
        i += 1;
    }
    out
};

const fn heap_def(i: usize) -> BlockDef {
    let base = LISTED[HEAP_BASES[i / HEAP_KINDS].0 as usize];
    let code = i % HEAP_KINDS + 1;
    let pieces = code % 3 + code / 3 % 3 + code / 9 % 3 + code / 27;
    let (boxes, n) = &HEAP_BOXES[i % HEAP_KINDS];
    BlockDef {
        name: match std::str::from_utf8(&HEAP_NAMES[i]) {
            Ok(name) => name,
            Err(_) => unreachable!(),
        },
        layer: RenderLayer::Cutout,
        opacity: 0,
        shape: Shape::Model(boxes.split_at(*n).0),
        whole: true,
        // Sides show the ground itself, not what grows or lies on it.
        textures: all(base.textures.top),
        hardness: base.hardness * pieces as f32 / 8.0,
        // Too little isn't worth picking up.
        drops: if pieces >= 4 { Drops::Item(base.name) } else { Drops::Nothing },
        ..base
    }
}

static BLOCKS: [BlockDef; LISTED.len() + HEAPS + RUN_FORMS] = {
    let mut out = [LISTED[0]; LISTED.len() + HEAPS + RUN_FORMS];
    let mut i = 0;
    while i < out.len() {
        out[i] = match i {
            _ if i < LISTED.len() => LISTED[i],
            _ if i < LISTED.len() + HEAPS => heap_def(i - LISTED.len()),
            _ => run_def(i - LISTED.len() - HEAPS),
        };
        i += 1;
    }
    out
};

// Shapes of small blocks, in sixteenths. Those with a side are drawn facing
// +X and turned to the others.

/// Turns a box made for side 0 (+X) to another side.
const fn turned(b: SubBox, side: u8) -> SubBox {
    let ([x0, y0, z0], [x1, y1, z1]) = b;
    match side {
        0 => b,
        1 => ([16 - x1, y0, 16 - z1], [16 - x0, y1, 16 - z0]),
        2 => ([16 - z1, y0, x0], [16 - z0, y1, x1]),
        _ => ([z0, y0, 16 - x1], [z1, y1, 16 - x0]),
    }
}

const fn turn_all<const N: usize>(b: [SubBox; N], side: u8) -> [SubBox; N] {
    let mut out = b;
    let mut i = 0;
    while i < N {
        out[i] = turned(b[i], side);
        i += 1;
    }
    out
}

const fn four<const N: usize>(b: [SubBox; N]) -> [[SubBox; N]; 4] {
    [b, turn_all(b, 1), turn_all(b, 2), turn_all(b, 3)]
}

/// Lays a box made for the floor against another face (see [`FACE_DIRS`]).
/// On a wall, what lay towards +z hangs down.
const fn mounted(b: SubBox, face: usize) -> SubBox {
    let ([x0, y0, z0], [x1, y1, z1]) = b;
    match face {
        0 => ([16 - y1, 16 - z1, x0], [16 - y0, 16 - z0, x1]),
        1 => ([y0, 16 - z1, x0], [y1, 16 - z0, x1]),
        2 => ([x0, 16 - y1, z0], [x1, 16 - y0, z1]),
        3 => b,
        4 => ([x0, 16 - z1, 16 - y1], [x1, 16 - z0, 16 - y0]),
        _ => ([x0, 16 - z1, y0], [x1, 16 - z0, y1]),
    }
}

const fn on_faces(b: [SubBox; 3]) -> [[SubBox; 3]; 6] {
    let mut out = [b; 6];
    let mut f = 0;
    while f < 6 {
        out[f] = [mounted(b[0], f), mounted(b[1], f), mounted(b[2], f)];
        f += 1;
    }
    out
}

static WIRE_BOXES: [SubBox; 6] = {
    let b: SubBox = ([6, 0, 6], [10, 1, 10]);
    [mounted(b, 0), mounted(b, 1), mounted(b, 2), b, mounted(b, 4), mounted(b, 5)]
};
/// A stack of glazed rings.
static INSULATOR_BOXES: [[SubBox; 3]; 6] = on_faces([([6, 0, 6], [10, 3, 10]), ([7, 3, 7], [9, 5, 9]), ([6, 5, 6], [10, 8, 10])]);
/// A plate, and a round glass on it.
static LAMP_BOXES: [[SubBox; 3]; 6] = on_faces([([4, 0, 4], [12, 1, 12]), ([5, 1, 5], [11, 3, 11]), ([6, 3, 6], [10, 4, 10])]);
static SWITCH_BOXES: [[SubBox; 3]; 6] = on_faces([([4, 0, 4], [12, 2, 12]), ([6, 2, 6], [10, 3, 10]), ([7, 2, 9], [9, 6, 11])]);
static SWITCH_ON_BOXES: [[SubBox; 3]; 6] = on_faces([([4, 0, 4], [12, 2, 12]), ([6, 2, 6], [10, 3, 10]), ([7, 2, 5], [9, 6, 7])]);
static TIMER_BOXES: [[SubBox; 3]; 6] = on_faces([([4, 0, 4], [12, 3, 12]), ([5, 3, 5], [11, 4, 11]), ([7, 1, 12], [9, 2, 13])]);
static SENSOR_BOXES: [[SubBox; 3]; 6] = on_faces([([4, 0, 4], [12, 1, 12]), ([5, 1, 5], [11, 3, 11]), ([6, 3, 6], [10, 5, 10])]);
/// Two leaves that part in the middle: shut, two steps between, and open.
/// For walking through along x, and along z.
static LEAF_BOXES: [[[SubBox; 2]; 4]; 2] = {
    const fn leaves(w: u8) -> [SubBox; 2] {
        [([6, 0, 0], [10, 16, w]), ([6, 0, 16 - w], [10, 16, 16])]
    }
    let x = [leaves(8), leaves(5), leaves(3), leaves(1)];
    [x, [turn_all(x[0], 2), turn_all(x[1], 2), turn_all(x[2], 2), turn_all(x[3], 2)]]
};
static PIPE_BOXES: [SubBox; 1] = [([5, 5, 5], [11, 11, 11])];

static SLAB_BOXES: [SubBox; 1] = [([0, 0, 0], [16, 8, 16])];
/// Rising towards their side.
static STAIR_BOXES: [[SubBox; 2]; 4] = four([([0, 0, 0], [16, 8, 16]), ([8, 8, 0], [16, 16, 16])]);
/// A leaf along each side of the block.
static DOOR_BOXES: [[SubBox; 1]; 4] = four([([13, 0, 0], [16, 16, 16])]);
static POST_BOXES: [SubBox; 1] = [([6, 0, 6], [10, 16, 10])];
const GATE_SHUT: [SubBox; 6] = [
    ([6, 3, 0], [10, 15, 2]),
    ([6, 3, 14], [10, 15, 16]),
    ([7, 5, 2], [9, 7, 14]),
    ([7, 11, 2], [9, 13, 14]),
    ([7, 7, 5], [9, 11, 7]),
    ([7, 7, 9], [9, 11, 11]),
];
const GATE_SWUNG: [SubBox; 6] = [
    ([6, 3, 0], [10, 15, 2]),
    ([6, 3, 14], [10, 15, 16]),
    ([10, 5, 0], [16, 7, 2]),
    ([10, 11, 0], [16, 13, 2]),
    ([10, 5, 14], [16, 7, 16]),
    ([10, 11, 14], [16, 13, 16]),
];
/// Across x and z shut, then open. The first stops you walking along x.
static GATE_BOXES: [[SubBox; 6]; 4] = [GATE_SHUT, turn_all(GATE_SHUT, 2), GATE_SWUNG, turn_all(GATE_SWUNG, 2)];
static GATES: [&[SubBox]; 4] = [&GATE_BOXES[0], &GATE_BOXES[1], &GATE_BOXES[2], &GATE_BOXES[3]];
static CACTUS_BOXES: [SubBox; 1] = [([2, 0, 2], [14, 16, 14])];
/// Hung on the wall at their side.
static LADDER_BOXES: [[SubBox; 6]; 4] = four([
    ([14, 0, 2], [16, 16, 4]),
    ([14, 0, 12], [16, 16, 14]),
    ([14, 1, 4], [15, 3, 12]),
    ([14, 5, 4], [15, 7, 12]),
    ([14, 9, 4], [15, 11, 12]),
    ([14, 13, 4], [15, 15, 12]),
]);
const DECK: [SubBox; 6] = [
    ([0, 14, 1], [3, 16, 15]),
    ([4, 14, 1], [7, 16, 15]),
    ([8, 14, 1], [11, 16, 15]),
    ([12, 14, 1], [15, 16, 15]),
    ([0, 13, 2], [16, 14, 3]),
    ([0, 13, 13], [16, 14, 14]),
];
static DECK_BOXES: [[SubBox; 6]; 2] = [DECK, turn_all(DECK, 2)];
static ROPE_BOXES: [SubBox; 1] = [([7, 0, 7], [9, 16, 9])];
/// A glass box with a cap and a loop, standing or hanging.
static LANTERN_BOXES: [SubBox; 3] = [([5, 0, 5], [11, 8, 11]), ([6, 8, 6], [10, 10, 10]), ([7, 10, 7], [9, 16, 9])];
/// A copper foot, and a ball of glass on a stem.
static BEACON_BOXES: [SubBox; 3] = [([3, 0, 3], [13, 3, 13]), ([6, 3, 6], [10, 6, 10]), ([4, 6, 4], [12, 14, 12])];
/// Two cheeks on a beam, and the drum between them.
/// An open frame, and what turns in it.
static GENERATOR_BOXES: [SubBox; 7] = [
    ([0, 0, 0], [16, 3, 16]),
    ([0, 13, 0], [16, 16, 16]),
    ([0, 3, 0], [3, 13, 3]),
    ([13, 3, 0], [16, 13, 3]),
    ([0, 3, 13], [3, 13, 16]),
    ([13, 3, 13], [16, 13, 16]),
    ([4, 4, 4], [12, 12, 12]),
];
static WINCH_BOXES: [SubBox; 6] = [
    ([0, 0, 1], [3, 16, 15]),
    ([13, 0, 1], [16, 16, 15]),
    ([3, 13, 4], [13, 16, 12]),
    ([3, 3, 4], [13, 11, 12]),
    ([3, 0, 1], [13, 2, 3]),
    ([3, 0, 13], [13, 2, 15]),
];
/// A board, a leather bag, a lid with a handle, and a nozzle to its side.
const fn bellows(top: u8) -> [SubBox; 5] {
    [
        ([1, 0, 1], [14, 2, 15]),
        ([2, 2, 2], [13, top, 14]),
        ([1, top, 1], [14, top + 2, 15]),
        ([0, top, 6], [3, top + 3, 10]),
        ([14, 1, 6], [16, 4, 10]),
    ]
}
const UP: [[SubBox; 5]; 4] = four(bellows(11));
const DOWN: [[SubBox; 5]; 4] = four(bellows(5));
static BELLOWS_BOXES: [[SubBox; 5]; 8] = [UP[0], UP[1], UP[2], UP[3], DOWN[0], DOWN[1], DOWN[2], DOWN[3]];
/// A boss, and the roots of four sails.
static MILL_BOXES: [SubBox; 4] = [([4, 4, 4], [12, 12, 12]), ([6, 0, 6], [10, 16, 10]), ([6, 6, 0], [10, 10, 16]), ([0, 6, 6], [16, 10, 10])];
/// Two rails to join it to wire on any side, a post, and the panel.
static PANEL_BOXES: [SubBox; 4] = [([0, 0, 7], [16, 2, 9]), ([7, 0, 0], [9, 2, 16]), ([6, 2, 6], [10, 10, 10]), ([0, 10, 0], [16, 13, 16])];
/// A low case, with two rests on it for a tool to lie across.
static CHARGER_BOXES: [[SubBox; 3]; 2] = [
    [([0, 0, 0], [16, 9, 16]), ([5, 9, 2], [11, 12, 4]), ([5, 9, 12], [11, 12, 14])],
    [([0, 0, 0], [16, 9, 16]), ([2, 9, 5], [4, 12, 11]), ([12, 9, 5], [14, 12, 11])],
];
/// A plate to set a skiff down on.
static DOCK_BOXES: [SubBox; 2] = [([0, 0, 0], [16, 3, 16]), ([4, 3, 4], [12, 4, 12])];
static WHEEL_BOXES: [SubBox; 8] = [
    ([5, 5, 5], [11, 11, 11]),
    ([7, 0, 0], [9, 16, 3]),
    ([7, 0, 13], [9, 16, 16]),
    ([7, 0, 3], [9, 3, 13]),
    ([7, 13, 3], [9, 16, 13]),
    ([0, 7, 7], [16, 9, 9]),
    ([4, 7, 0], [12, 9, 5]),
    ([4, 7, 11], [12, 9, 16]),
];

impl BlockId {
    /// Number of registered blocks; valid ids are `0..COUNT`.
    pub const COUNT: usize = BLOCKS.len();

    #[inline(always)]
    pub fn def(self) -> &'static BlockDef {
        match BLOCKS.get(self.0 as usize) {
            Some(d) => d,
            None => &BLOCKS[0],
        }
    }

    #[inline(always)]
    pub fn is_air(self) -> bool {
        self.0 == 0
    }

    #[inline(always)]
    pub fn is_valid(self) -> bool {
        (self.0 as usize) < BLOCKS.len()
    }

    /// Fully opaque cube: occludes neighbouring faces and contributes AO.
    #[inline(always)]
    pub fn is_opaque(self) -> bool {
        self.def().layer == RenderLayer::Opaque
    }

    #[inline(always)]
    pub fn opacity(self) -> u8 {
        self.def().opacity
    }

    // --- families ----------------------------------------------------------

    /// The block whose item places this one (wall torches come from torches).
    #[inline(always)]
    pub fn family(self) -> BlockId {
        if let Some(i) = self.heap_index() {
            return HEAP_BASES[i / HEAP_KINDS];
        }
        if self.0 >= blocks::TURNED_LEAVES.0 {
            // The season's doing: underneath it's something else.
            return match self.leaf_kind() {
                Some(k) => LEAF_KINDS[k],
                None if self.is_snow_cover() => blocks::SNOW,
                None => blocks::ICE,
            };
        }
        BlockId(self.0 - self.def().variant as u16)
    }

    /// Which of the heaps this is, if it's part of a cell of loose ground.
    #[inline(always)]
    pub(crate) fn heap_index(self) -> Option<usize> {
        (self.0 as usize).checked_sub(LISTED.len()).filter(|i| *i < HEAPS)
    }

    /// Loose ground lying about in less than a whole block.
    pub fn is_heap(self) -> bool {
        self.heap_index().is_some()
    }

    pub(crate) fn heap(index: usize) -> BlockId {
        BlockId((LISTED.len() + index) as u16)
    }

    /// Another of this block's family.
    pub fn with_variant(self, variant: u8) -> BlockId {
        BlockId(self.family().0 + variant as u16)
    }

    pub fn is_stairs(self) -> bool {
        (blocks::PLANK_STAIRS.0..=blocks::MARBLE_BRICK_STAIRS_N.0).contains(&self.0)
    }

    pub fn is_slab(self) -> bool {
        (blocks::PLANK_SLAB.0..=blocks::MARBLE_BRICK_SLAB.0).contains(&self.0)
    }

    /// Any door, two cells high.
    pub fn is_door(self) -> bool {
        matches!(self.family(), blocks::DOOR | blocks::AUTO_DOOR)
    }

    /// The upper half of one.
    pub fn is_door_top(self) -> bool {
        self.is_door() && self.def().variant & 8 != 0
    }

    /// Whether these make a door between them, open or shut.
    pub fn is_half_of(self, other: BlockId) -> bool {
        self.is_door() && self.family() == other.family() && self.is_door_top() != other.is_door_top()
    }

    pub fn is_chest(self) -> bool {
        self.family() == blocks::CHEST
    }

    pub fn is_furnace(self) -> bool {
        self.family() == blocks::FURNACE
    }

    /// One that a wire heats.
    pub fn is_electric_furnace(self) -> bool {
        self.family() == blocks::ELECTRIC_FURNACE
    }

    pub fn is_bellows(self) -> bool {
        self.family() == blocks::BELLOWS
    }

    pub fn is_bridge(self) -> bool {
        self.family() == blocks::ROPE_BRIDGE
    }

    // --- electric parts -------------------------------------------------------

    /// Wire on these faces of its cell, as bits by [`FACE_DIRS`].
    pub fn wire(faces: u8) -> BlockId {
        if faces & 63 == 0 { blocks::AIR } else { blocks::WIRE.with_variant((faces & 63) - 1) }
    }

    /// Which face a fitting is fixed to.
    fn fixed_to(self) -> Option<u8> {
        if let Shape::Fitting(face, _) = self.def().shape { Some(face) } else { None }
    }

    /// Brightness of an electric lamp, 0..=8.
    pub fn lamp_step(self) -> Option<u8> {
        (self.family() == blocks::ELECTRIC_LAMP).then(|| self.def().variant / 6)
    }

    pub fn with_lamp_step(self, step: u8) -> BlockId {
        self.with_variant(self.def().variant % 6 + step.min(8) * 6)
    }

    /// Whether a switch, timer or sensor lets current through; `None` for
    /// everything else.
    pub fn switched_on(self) -> Option<bool> {
        matches!(self.family(), blocks::SWITCH | blocks::TIMER | blocks::SENSOR).then(|| self.def().variant / 6 % 2 == 1)
    }

    pub fn switched(self, on: bool) -> BlockId {
        match self.switched_on() {
            Some(now) if now != on => BlockId(self.0.wrapping_add_signed(if on { 6 } else { -6 })),
            _ => self,
        }
    }

    /// The hours a timer keeps.
    pub fn hours(self) -> Option<Hours> {
        (self.family() == blocks::TIMER).then(|| Hours::ALL[self.def().variant as usize / 12])
    }

    /// How far open an automatic door is, 0..=3.
    pub fn door_step(self) -> Option<u8> {
        (self.family() == blocks::AUTO_DOOR).then(|| self.def().variant / 2 % 4)
    }

    pub fn with_door_step(self, step: u8) -> BlockId {
        self.with_variant(self.def().variant & 9 | (step.min(3) * 2))
    }

    /// Its gauge showing this much, 0..=1.
    pub fn with_charge(self, full: f32) -> BlockId {
        let step = if full <= 0.01 { 0 } else { (full * 4.0).ceil() as u8 };
        self.with_variant(self.def().variant % 4 + step.min(4) * 4)
    }

    /// How much a battery's gauge shows, 0..=1.
    pub fn gauge(self) -> f32 {
        if matches!(self.family(), blocks::SMALL_BATTERY | blocks::BIG_BATTERY) { (self.def().variant / 4) as f32 / 4.0 } else { 0.0 }
    }

    /// A generator that burns something, at it or not.
    pub fn at_work(self, busy: bool) -> BlockId {
        self.with_variant(self.def().variant % 4 + busy as u8 * 4)
    }

    /// A charger with this in it, and whether that's full.
    pub fn with_tool(self, tool: Option<(ToolKind, bool)>) -> BlockId {
        let holds = tool.map_or(0, |(k, full)| if k == ToolKind::Saw { 3 } else { 1 } + full as u8);
        self.with_variant(self.def().variant % 4 + holds * 4)
    }

    /// What lies on a charger.
    pub fn charging(self) -> Option<ToolKind> {
        match (self.family() == blocks::TOOL_CHARGER, self.def().variant / 4) {
            (false, _) | (_, 0) => None,
            (_, 1 | 2) => Some(ToolKind::Drill),
            _ => Some(ToolKind::Saw),
        }
    }

    /// A dock with nothing on it, or with a skiff, and whether that's full.
    pub fn with_skiff(self, full: Option<bool>) -> BlockId {
        self.with_variant(full.map_or(0, |f| 1 + f as u8))
    }

    // --- lights that burn down -----------------------------------------------

    /// How many ways round a light that burns down can be placed.
    fn burn_ways(self) -> Option<u8> {
        match self.family() {
            blocks::TORCH => Some(5),
            blocks::LANTERN => Some(1),
            blocks::JACK_LANTERN => Some(4),
            _ => None,
        }
    }

    /// How a light that burns down is doing; `None` for everything else.
    pub fn burn(self) -> Option<Burn> {
        let ways = self.burn_ways()?;
        Some([Burn::Bright, Burn::Low, Burn::Out][(self.def().variant / ways) as usize])
    }

    /// The same light, the same way round, burning like this.
    pub fn burning(self, how: Burn) -> BlockId {
        match self.burn_ways() {
            Some(ways) => self.with_variant(self.def().variant % ways + how as u8 * ways),
            None => self,
        }
    }

    /// Seconds a light burns once somebody has put it up.
    pub fn burn_secs(self) -> Option<u32> {
        match self.family() {
            blocks::TORCH => Some(10 * 60),
            blocks::JACK_LANTERN => Some(20 * 60),
            blocks::LANTERN => Some(40 * 60),
            _ => None,
        }
    }

    /// What it becomes under flint and steel, if there's any need.
    pub fn relit(self) -> Option<BlockId> {
        self.burn().filter(|b| *b != Burn::Bright).map(|_| self.burning(Burn::Bright))
    }

    /// How ripe a crop is (0..=3), if this is one.
    pub fn crop_stage(self) -> Option<u8> {
        matches!(self.family(), blocks::WHEAT | blocks::CARROTS | blocks::POTATOES).then(|| self.def().variant)
    }

    pub fn is_sapling(self) -> bool {
        (blocks::SAPLING.0..=blocks::FIR_SAPLING.0).contains(&self.0)
    }

    pub fn is_tilled(self) -> bool {
        matches!(self, blocks::TILLED_SOIL | blocks::WET_SOIL)
    }

    /// Any kind of tree trunk, standing or lying.
    pub fn is_log(self) -> bool {
        matches!(self.family(), blocks::LOG | blocks::PALE_LOG | blocks::HARDWOOD_LOG | blocks::RESIN_LOG)
    }

    /// Part of a trunk that stands.
    pub fn is_trunk(self) -> bool {
        self.is_log() && self.def().textures.ends.is_none()
    }

    /// A trunk's wood lying along x (0) or z (1).
    pub fn laid(self, axis: u8) -> BlockId {
        match self.family() {
            blocks::RESIN_LOG => blocks::LOG.with_variant(axis + 1),
            _ if self.is_log() => self.with_variant(axis + 1),
            _ => self,
        }
    }

    /// The branches of a trunk like this one.
    pub fn branches(self) -> BlockId {
        match self.family() {
            blocks::PALE_LOG => blocks::PALE_BRANCH,
            blocks::HARDWOOD_LOG => blocks::HARDWOOD_BRANCH,
            _ => blocks::BRANCH,
        }
    }

    /// One of these, grown from what's in direction `from`.
    pub fn grown(self, from: IVec3, thick: u8) -> Option<BlockId> {
        Some(self.with_variant(branch_way(from)? + thick.min(2) * BRANCH_WAYS))
    }

    /// Which way what a branch grows from is, if this is one.
    pub fn grows_from(self) -> Option<IVec3> {
        if let Shape::Branch(from, _) = self.def().shape { Some(branch_dir(from)) } else { None }
    }

    /// The leaves a branch is hidden in: it looks and feels like one of them.
    pub fn clad(self, near: impl Fn(IVec3) -> BlockId) -> Option<BlockId> {
        self.grows_from()?;
        let mut leaves = FACE_DIRS.iter().map(|d| near(*d)).filter(|b| b.is_leaves());
        let first = leaves.next()?;
        (leaves.count() >= 2).then_some(first)
    }

    /// Any kind of leaves.
    #[inline]
    pub fn is_leaves(self) -> bool {
        (blocks::LEAVES.0..=blocks::SNOWY_NEEDLES.0).contains(&self.0) || (blocks::TURNED_LEAVES.0..blocks::BARE_LEAVES.0).contains(&self.0)
    }

    /// Where there were leaves, and will be again.
    #[inline]
    pub fn is_bare(self) -> bool {
        (blocks::BARE_LEAVES.0..blocks::SNOW_COVER.0).contains(&self.0)
    }

    pub fn is_foliage(self) -> bool {
        self.is_leaves() || self.is_bare()
    }

    /// Leaves in their fall colours.
    pub fn is_turned(self) -> bool {
        (blocks::TURNED_LEAVES.0..blocks::GREEN_LEAVES.0).contains(&self.0)
    }

    /// Which of the leaves that change with the seasons these are.
    pub(crate) fn leaf_kind(self) -> Option<usize> {
        let of = |first: BlockId| (self.0 - first.0) as usize;
        match self {
            _ if (blocks::LEAVES.0..=blocks::GOLDEN_LEAVES.0).contains(&self.0) => LEAF_KINDS.iter().position(|b| *b == self),
            _ if self.is_turned() => Some(of(blocks::TURNED_LEAVES) / 3),
            _ if (blocks::GREEN_LEAVES.0..blocks::BARE_LEAVES.0).contains(&self.0) => Some(of(blocks::GREEN_LEAVES)),
            _ if self.is_bare() => Some(of(blocks::BARE_LEAVES)),
            _ => None,
        }
    }

    /// Turns with the grass.
    pub fn is_tinted(self) -> bool {
        matches!(self, blocks::GRASS | blocks::LEAVES | blocks::HARDWOOD_LEAVES | blocks::FRUIT_LEAVES) || (blocks::GREEN_LEAVES.0..blocks::BARE_LEAVES.0).contains(&self.0)
    }

    /// A thin layer of snow.
    #[inline]
    pub fn is_snow_cover(self) -> bool {
        (blocks::SNOW_COVER.0..blocks::FROZEN.0).contains(&self.0)
    }

    /// Water that has frozen for the winter.
    #[inline]
    pub fn is_frozen(self) -> bool {
        self.0 >= blocks::FROZEN.0 && self.is_valid()
    }

    /// Water, or the ice it becomes; anything else stays as it is.
    pub fn iced(self) -> BlockId {
        if self.is_water() { BlockId(blocks::FROZEN.0 + self.0 - blocks::WATER.0) } else { self }
    }

    pub fn thawed(self) -> BlockId {
        if self.is_frozen() { BlockId(blocks::WATER.0 + self.0 - blocks::FROZEN.0) } else { self }
    }

    /// Ground that plants take root in.
    pub fn is_soil(self) -> bool {
        matches!(self, blocks::GRASS | blocks::DIRT | blocks::CLAY | blocks::LEAF_LITTER | blocks::SPORE_TURF | blocks::SNOW) || self.is_tilled()
    }

    /// Living ground with dirt under it: loose, it's only dirt.
    pub fn is_turf(self) -> bool {
        matches!(self, blocks::GRASS | blocks::LEAF_LITTER | blocks::SPORE_TURF)
    }

    /// Soft to land on, from any height.
    pub fn is_cloud(self) -> bool {
        matches!(self, blocks::CLOUD | blocks::ROSE_CLOUD | blocks::DUSK_CLOUD)
    }

    /// Throws you back up when you land on it.
    pub fn bounces(self) -> bool {
        matches!(self, blocks::RED_CAP | blocks::VIOLET_CAP)
    }

    /// Hangs free, held on to from any side.
    pub fn hangs(self) -> bool {
        matches!(self, blocks::ROPE | blocks::VINE)
    }

    /// Holds you as you go up and down it.
    pub fn climbable(self) -> bool {
        self.hangs() || self.family() == blocks::LADDER
    }

    /// Does something when used.
    pub fn usable(self) -> bool {
        self.is_door() || matches!(self.family(), blocks::GATE | blocks::SWITCH | blocks::TIMER | blocks::LIFT_WINCH | blocks::LIFT_LANDING) || self.is_bellows() || self.tapped().is_some()
    }

    /// What's left once somebody has taken the resin out of it.
    pub fn tapped(self) -> Option<BlockId> {
        (self == blocks::RESIN_LOG).then_some(blocks::RESIN_LOG_DRY)
    }

    /// What a door, gate, switch or timer becomes when used.
    pub fn toggled(self) -> Option<BlockId> {
        let v = self.def().variant;
        match self.family() {
            blocks::DOOR => Some(self.with_variant(v ^ 4)),
            blocks::GATE => Some(self.with_variant(v ^ 2)),
            blocks::AUTO_DOOR => Some(self.with_door_step(if (v / 2).is_multiple_of(4) { 3 } else { 0 })),
            blocks::SWITCH => Some(self.with_variant((v + 6) % 12)),
            // On to the next hours.
            blocks::TIMER => Some(self.with_variant((v + 12) % 36)),
            _ => None,
        }
    }

    /// The other half of a door: where, and what it is.
    pub fn other_half(self) -> Option<(IVec3, BlockId)> {
        self.is_door().then(|| {
            let v = self.def().variant;
            (if v & 8 == 0 { IVec3::Y } else { IVec3::NEG_Y }, self.with_variant(v ^ 8))
        })
    }

    /// The whole block two of these slabs make.
    pub fn doubled(self) -> Option<BlockId> {
        use blocks::*;
        const WHOLE: [BlockId; 10] = [PLANKS, PALE_PLANKS, HARDWOOD_PLANKS, COBBLESTONE, STONE_BRICKS, BRICKS, OLD_BRICK, THATCH, RED_BRICKS, MARBLE_BRICKS];
        self.is_slab().then(|| WHOLE[(self.0 - PLANK_SLAB.0) as usize])
    }

    // --- shape -------------------------------------------------------------

    /// Its boxes depend on what's beside it.
    pub fn joins(self) -> bool {
        matches!(self.def().shape, Shape::Fence | Shape::Bridge(_) | Shape::Wire(_) | Shape::Fitting(..) | Shape::Pipe | Shape::Branch(..))
    }

    /// The boxes it is drawn as, given its neighbours (by offset, up to one
    /// off every way).
    pub fn boxes_at(self, near: impl Fn(IVec3) -> BlockId) -> Boxes {
        match self.def().shape {
            Shape::Fence => fence(near, false),
            Shape::Bridge(axis) => bridge(axis, near, false),
            Shape::Wire(mask) => crate::wire::boxes(mask, near),
            Shape::Fitting(face, own) => crate::wire::fitting(face, own, near),
            Shape::Pipe => pipe(near),
            Shape::Branch(from, thick) => limb(branch_dir(from), thick, near),
            s => Boxes::of(s.boxes()),
        }
    }

    /// The boxes light meets. A branch casts the shadow of a straight one, as
    /// there's no end to the ways they join.
    pub fn shadow_at(self, near: impl Fn(IVec3) -> BlockId) -> Boxes {
        let Shape::Branch(from, _) = self.def().shape else { return self.boxes_at(near) };
        let d = branch_dir(from);
        // The same whichever end it grows from.
        let d = if branch_way(d) > branch_way(-d) { -d } else { d };
        let mut out = Boxes::EMPTY;
        arm(&mut out, d, 2);
        arm(&mut out, -d, 2);
        out
    }

    /// Which of its boxes turns while it's at work, if one does.
    pub fn rotor(self) -> Option<usize> {
        match self {
            blocks::GENERATOR => Some(6),
            blocks::LIFT_WINCH => Some(3),
            _ => None,
        }
    }

    /// Whether a pipe runs on into this.
    pub fn takes_pipe(self) -> bool {
        self == blocks::PIPE || self.family() == blocks::PUMP
    }

    /// The boxes that stop you, given its neighbours (by offset).
    pub fn body_at(self, near: impl Fn(IVec3) -> BlockId) -> Boxes {
        let d = self.def();
        if !d.solid {
            return Boxes::EMPTY;
        }
        match d.shape {
            Shape::Cube => Boxes::of(&[FULL]),
            Shape::Fence => fence(near, true),
            Shape::Bridge(axis) => bridge(axis, near, true),
            Shape::Pipe => pipe(near),
            Shape::Branch(_, thick) => match self.clad(&near) {
                Some(_) => Boxes::of(&[FULL]),
                // You brush twigs aside.
                None if thick == 0 => Boxes::EMPTY,
                None => self.boxes_at(near),
            },
            // Nobody squeezes through one that's still on the move.
            _ if self.family() == blocks::AUTO_DOOR => match self.door_step() {
                Some(3) => Boxes::EMPTY,
                _ => Boxes::of(&LEAF_BOXES[d.variant as usize % 2][0]),
            },
            _ if self.family() == blocks::GATE => match d.variant {
                0 => Boxes::of(&[([6, 0, 0], [10, FENCE_TOP, 16])]),
                1 => Boxes::of(&[([0, 0, 6], [16, FENCE_TOP, 10])]),
                _ => Boxes::EMPTY,
            },
            s => Boxes::of(s.boxes()),
        }
    }

    /// How much of its cell it fills all the way across, from the bottom up,
    /// in sixteenths.
    pub fn fills(self) -> u8 {
        match self.heap_heights() {
            Some(h) => h.into_iter().min().unwrap_or(0) * 8,
            None if self.is_snow_cover() || self.is_frozen() && self.thawed() != blocks::WATERFALL => {
                self.def().shape.boxes().first().map_or(0, |b| b.1[1])
            }
            None => if self.is_opaque() { 16 } else { 0 },
        }
    }

    /// Whether something in this block can stop you above it.
    #[inline(always)]
    pub fn stands_tall(self) -> bool {
        matches!(self.def().shape, Shape::Fence | Shape::Bridge(_)) || self.family() == blocks::GATE
    }

    /// Fills its cell: things stand on it and hang from it.
    pub fn is_full(self) -> bool {
        self.def().solid && self.def().shape == Shape::Cube
    }

    // --- placing -------------------------------------------------------------

    /// Direction to the block this one rests on, if it needs support.
    pub fn support(self) -> Option<IVec3> {
        match self.def().shape {
            _ if self == blocks::VINE => Some(IVec3::Y),
            _ if self == blocks::CACTUS => Some(IVec3::NEG_Y),
            _ if self.is_snow_cover() => Some(IVec3::NEG_Y),
            Shape::Torch | Shape::Cross | Shape::Pad => Some(IVec3::NEG_Y),
            Shape::WallTorch(d) | Shape::Fitting(d, _) => Some(FACE_DIRS[d as usize]),
            Shape::Branch(from, _) => Some(branch_dir(from)),
            _ if self.is_door() && !self.is_door_top() => Some(IVec3::NEG_Y),
            _ => None,
        }
    }

    /// The block an item places when used on a face with outward `normal` by
    /// someone facing `look` (a side). `None` if it can't go there.
    pub fn placed_variant(self, normal: IVec3, look: u8) -> Option<BlockId> {
        // The side the block was put against, if it was one.
        let wall = (0..4u8).find(|s| side_dir(*s) == -normal);
        match self {
            blocks::TORCH if normal == IVec3::Y => Some(self),
            blocks::TORCH => wall.map(|s| self.with_variant(s + 1)),
            // On the floor, or under something, it faces whoever puts it there.
            blocks::LADDER => Some(self.with_variant(wall.unwrap_or(look))),
            // Fronts turn to whoever puts them down; stairs climb away.
            blocks::CHEST | blocks::FURNACE | blocks::DOOR | blocks::JACK_LANTERN => Some(self.with_variant(opposite(look))),
            blocks::BELLOWS => Some(self.with_variant(look)),
            blocks::GATE | blocks::ROPE_BRIDGE | blocks::AUTO_DOOR => Some(self.with_variant(look / 2)),
            blocks::SMALL_BATTERY | blocks::BIG_BATTERY | blocks::ELECTRIC_FURNACE | blocks::EMBERSTONE_GENERATOR | blocks::TOOL_CHARGER => Some(self.with_variant(opposite(look))),
            blocks::WIRE => Some(BlockId::wire(1 << face_of(-normal)?)),
            _ if self.fixed_to().is_some() => Some(self.with_variant(face_of(-normal)?)),
            _ if self.is_stairs() => Some(self.with_variant(look)),
            // Against a wall, a log lies the way it points out of it.
            blocks::LOG | blocks::PALE_LOG | blocks::HARDWOOD_LOG => Some(wall.map_or(self, |s| self.laid(s / 2))),
            _ => Some(self),
        }
    }

    /// Whether this block can stay given what's next to it; `at` looks up
    /// neighbouring blocks by offset.
    pub fn is_supported(self, at: impl Fn(IVec3) -> BlockId) -> bool {
        if let Shape::Wire(mask) = self.def().shape {
            return self.held_wire(at) == mask;
        }
        let Some(d) = self.support() else { return true };
        let b = at(d);
        if self.fixed_to().is_some() {
            // Insulators go on posts too.
            return b.holds_fittings() || self.family() == blocks::INSULATOR && d == IVec3::NEG_Y && b == blocks::FENCE;
        }
        if self.grows_from().is_some() {
            return b.is_log() || b.grows_from().is_some_and(|back| back != -d);
        }
        if self == blocks::VINE {
            // From above, or clinging to a wall.
            return b == self || b.is_full() || (0..4).any(|s| at(side_dir(s)).is_full());
        }
        match self {
            blocks::LILY_PAD => b != blocks::WATERFALL && b.water_depth() > 0.4,
            blocks::REEDS => b == self || b.is_soil() || b == blocks::SAND,
            blocks::CACTUS => b == self || matches!(b, blocks::SAND | blocks::RED_SAND),
            blocks::DRY_SHRUB => b.is_soil() || matches!(b, blocks::SAND | blocks::RED_SAND),
            // These grow where nothing else will.
            blocks::STARFLOWER => b.is_soil() || b.is_cloud(),
            blocks::PRISM_SHARD | blocks::TOADSTOOL | blocks::GLOWSHROOM => b.is_opaque(),
            _ if self.crop_stage().is_some() => b.is_tilled(),
            _ if self.def().shape == Shape::Cross => b.is_soil(),
            _ => b.is_opaque(),
        }
    }

    /// Has faces to fix wire and small parts to.
    pub fn holds_fittings(self) -> bool {
        self.is_full()
    }

    /// The faces of a wire that still have something behind them.
    pub fn held_wire(self, at: impl Fn(IVec3) -> BlockId) -> u8 {
        let Shape::Wire(mask) = self.def().shape else { return 0 };
        (0..6).filter(|f| mask & 1 << f != 0 && at(FACE_DIRS[*f]).holds_fittings()).fold(0, |m, f| m | 1 << f)
    }

    // --- water ---------------------------------------------------------------

    /// Any water: standing, running or falling.
    #[inline(always)]
    pub fn is_water(self) -> bool {
        (blocks::WATER.0..=blocks::FLOW_7.0).contains(&self.0)
    }

    /// Eighths of a block of water, where it isn't a whole one.
    #[inline(always)]
    pub fn flow_depth(self) -> Option<u8> {
        (blocks::FLOW_1.0..=blocks::FLOW_7.0).contains(&self.0).then(|| (self.0 - blocks::FLOW_1.0) as u8 + 1)
    }

    /// Standing or running water so many eighths of a block deep; none at
    /// all, or a whole block, at either end.
    pub fn water(eighths: i32) -> BlockId {
        match eighths {
            ..=0 => blocks::AIR,
            1..=7 => BlockId(blocks::FLOW_1.0 + eighths as u16 - 1),
            _ => blocks::WATER,
        }
    }

    /// How deep water stands in this block, in blocks.
    #[inline(always)]
    pub fn water_depth(self) -> f64 {
        match self.flow_depth() {
            Some(n) => n as f64 / 8.0,
            None if self.is_water() => 1.0,
            None => 0.0,
        }
    }

    /// Keeps water out. Leaves and thatch let it straight through.
    #[inline(always)]
    pub fn holds_water(self) -> bool {
        self.is_full() && !self.is_leaves() && self != blocks::THATCH || self.heap_index().is_some() || self.is_frozen()
    }

    // --- the table -------------------------------------------------------------

    pub fn by_name(name: &str) -> Option<BlockId> {
        BLOCKS.iter().position(|b| b.name == name).map(|i| BlockId(i as u16))
    }

    pub fn all() -> impl Iterator<Item = BlockId> {
        (0..BLOCKS.len() as u16).map(BlockId)
    }
}

/// A fence joins others, gates, and anything solid.
fn fence(near: impl Fn(IVec3) -> BlockId, body: bool) -> Boxes {
    let mut out = Boxes::EMPTY;
    let top = if body { FENCE_TOP } else { 16 };
    out.push(([6, 0, 6], [10, top, 10]));
    for side in 0..4u8 {
        let n = near(side_dir(side));
        if !(n == blocks::FENCE || n.family() == blocks::GATE || n.is_opaque()) {
            continue;
        }
        if body {
            out.push(turned(([10, 0, 7], [16, FENCE_TOP, 9]), side));
        } else {
            out.push(turned(([10, 6, 7], [16, 9, 9]), side));
            out.push(turned(([10, 12, 7], [16, 15, 9]), side));
        }
    }
    out
}

/// Which of [`FACE_DIRS`] this is.
pub fn face_of(d: IVec3) -> Option<u8> {
    FACE_DIRS.iter().position(|f| *f == d).map(|f| f as u8)
}

/// The middle of a branch, by how thick it is.
static KNOTS: [SubBox; 3] = [([7, 7, 7], [9, 9, 9]), ([6, 6, 6], [10, 10, 10]), ([5, 5, 5], [11, 11, 11])];

/// The end of a branch half as thick as `half`, `d` out from the middle.
fn reach(d: IVec3, half: u8) -> SubBox {
    let at = |a: usize, s: i32| (8 + d[a] * 8 + s * half as i32).clamp(0, 16) as u8;
    (std::array::from_fn(|a| at(a, -1)), std::array::from_fn(|a| at(a, 1)))
}

/// From the middle of a cell out to its side, edge or corner: straight, or in
/// small steps.
fn arm(out: &mut Boxes, d: IVec3, half: u8) {
    let h = half as i32;
    let on = |a: usize| d[a] != 0;
    let steps = if d.abs().element_sum() == 1 { 1 } else { 4 };
    // It climbs in steps along whichever way is level.
    let climbs = if on(1) { 1 } else { 2 };
    for k in 1..=steps {
        let (was, is) = ((k - 1) * 8 / steps, k * 8 / steps);
        let span = |a: usize| {
            let (from, to) = (8 + d[a] * if steps > 1 && a == climbs { is } else { was }, 8 + d[a] * is);
            ((from.min(to) - h).max(0) as u8, (from.max(to) + h).min(16) as u8)
        };
        let s = [span(0), span(1), span(2)];
        out.add((s.map(|s| s.0), s.map(|s| s.1)));
    }
}

/// A branch, and the beginnings of those that grow from it.
fn limb(d: IVec3, thick: u8, near: impl Fn(IVec3) -> BlockId) -> Boxes {
    let mut out = Boxes::of(&[KNOTS[thick as usize % 3]]);
    arm(&mut out, d, 1 + thick);
    let mut tip = true;
    for i in 0..BRANCH_WAYS {
        let to = branch_dir(i);
        if to != d
            && let Shape::Branch(from, t) = near(to).def().shape
            && branch_dir(from) == -to
        {
            arm(&mut out, to, 1 + t.min(thick));
            tip = false;
        }
    }
    if tip {
        arm(&mut out, -d, thick.max(1));
    }
    out
}

/// A pipe reaches out to those beside it.
fn pipe(near: impl Fn(IVec3) -> BlockId) -> Boxes {
    let mut out = Boxes::of(&PIPE_BOXES);
    for (f, d) in FACE_DIRS.iter().enumerate() {
        if near(*d).takes_pipe() {
            out.push(mounted(([5, 0, 5], [11, 5, 11]), f));
        }
    }
    out
}

/// A handrail runs along each side that has nothing to step onto.
fn bridge(axis: u8, near: impl Fn(IVec3) -> BlockId, body: bool) -> Boxes {
    let mut out = if body { Boxes::of(&[([0, 13, 0], [16, 16, 16])]) } else { Boxes::of(&DECK_BOXES[axis as usize]) };
    // The sides across the way it runs.
    for side in if axis == 0 { [2u8, 3] } else { [0, 1] } {
        let n = near(side_dir(side));
        if n.is_full() || n.is_bridge() || n.is_stairs() {
            continue;
        }
        if body {
            out.push(turned(([15, 16, 0], [16, RAIL_TOP, 16]), side));
        } else {
            out.push(turned(([15, 14, 7], [16, 30, 9]), side));
            out.push(turned(([15, 27, 0], [16, 29, 16]), side));
            out.push(turned(([15, 21, 0], [16, 22, 16]), side));
        }
    }
    out
}

/// Registry names in id order, stored in world saves for id remapping.
pub fn registry_names() -> Vec<String> {
    BLOCKS.iter().map(|b| b.name.to_string()).collect()
}

/// Blocks that have been renamed or taken out: the name saves may hold, and
/// what it's read as today. No block may leave the list without a line here,
/// even if that only says "air": worlds with unknown blocks don't open.
const RENAMED: &[(&str, &str)] = &[
    // Glass lamps gave the best light there was for next to nothing.
    ("lamp", "lantern"),
];

/// Follows a saved name to the one it goes by today.
pub(crate) fn todays_name<'a>(renamed: &[(&'a str, &'a str)], mut name: &'a str) -> &'a str {
    // Renamed more than once, perhaps, but never in a circle.
    for _ in 0..renamed.len() {
        match renamed.iter().find(|(old, _)| *old == name) {
            Some((_, new)) => name = new,
            None => break,
        }
    }
    name
}

impl BlockId {
    /// The block a save means by a name.
    pub fn saved(name: &str) -> Option<BlockId> {
        BlockId::by_name(todays_name(RENAMED, name))
    }
}

/// A world's own numbers for blocks, which never change once given out, and
/// how they go with today's.
#[derive(Clone, Debug)]
pub struct Numbering {
    /// Block names by the world's numbers. New blocks go on the end.
    pub names: Vec<String>,
    /// Today's block for each of the world's numbers.
    pub load: Vec<BlockId>,
    /// The world's number for each of today's blocks.
    pub store: Vec<BlockId>,
}

impl Numbering {
    /// Fails with the name of a block that isn't known.
    pub fn new(saved: &[String]) -> Result<Self, String> {
        let mut names = saved.to_vec();
        let mut load = saved.iter().map(|n| BlockId::saved(n).ok_or_else(|| n.clone())).collect::<Result<Vec<_>, _>>()?;
        let store = BlockId::all()
            .map(|b| {
                let named = names.iter().position(|n| n == b.def().name);
                let at = named.or_else(|| load.iter().position(|l| *l == b)).unwrap_or_else(|| {
                    names.push(b.def().name.to_string());
                    load.push(b);
                    load.len() - 1
                });
                BlockId(at as u16)
            })
            .collect();
        Ok(Self { names, load, store })
    }

    /// Whether the world's numbers are today's.
    pub fn is_todays(&self) -> bool {
        self.load.len() == BlockId::COUNT && self.load.iter().enumerate().all(|(i, b)| b.0 as usize == i)
    }
}

#[cfg(test)]
mod tests {
    use super::blocks::*;
    use super::*;

    #[test]
    fn names_are_unique_and_families_line_up() {
        for id in BlockId::all() {
            assert_eq!(BlockId::by_name(id.def().name), Some(id));
            let f = id.family();
            assert_eq!(f.def().variant, 0, "{}", id.def().name);
            if id.heap_heights().is_none() && id.0 < TURNED_LEAVES.0 {
                assert_eq!(f.def().hardness, id.def().hardness, "{}", id.def().name);
            }
        }
        assert_eq!(WALL_TORCH_NZ.family(), TORCH);
        assert_eq!((DOOR.def().variant, DOOR_UPPER_OPEN_N.def().variant), (0, 15));
        assert_eq!((THATCH_STAIRS_N.family(), FURNACE_LIT_N.family(), BELLOWS_DOWN_N.family()), (THATCH_STAIRS, FURNACE, BELLOWS));
        assert_eq!((POTATOES_3.crop_stage(), POTATOES.crop_stage(), STONE.crop_stage()), (Some(3), Some(0), None));
        for b in BlockId::all().filter(|b| b.is_slab()) {
            assert_eq!(b.doubled().unwrap().def().textures.side, b.def().textures.side);
        }
    }

    #[test]
    fn lights_burn_down_where_they_are() {
        for b in [TORCH, WALL_TORCH_PX, WALL_TORCH_NX, WALL_TORCH_PZ, WALL_TORCH_NZ, LANTERN, JACK_LANTERN, JACK_LANTERN_N] {
            let bright = |b: BlockId| b.def().emission.iter().map(|e| *e as u32).sum::<u32>();
            let (low, out) = (b.burning(Burn::Low), b.burning(Burn::Out));
            assert_eq!((b.burn(), low.burn(), out.burn()), (Some(Burn::Bright), Some(Burn::Low), Some(Burn::Out)));
            assert!(bright(b) > bright(low) && bright(low) > 0 && bright(out) == 0, "{}", b.def().name);
            for d in [low, out] {
                assert_eq!((d.family(), d.def().shape, d.support(), d.def().textures.front.map(|f| f.0)), (b.family(), b.def().shape, b.support(), b.def().textures.front.map(|f| f.0)));
                assert_eq!(d.relit(), Some(b), "{}", d.def().name);
            }
            assert_eq!(b.relit(), None);
        }
        assert!(STONE.burn().is_none() && FURNACE_LIT.burn().is_none() && AZURE_CRYSTAL.burn_secs().is_none());
    }

    #[test]
    fn torches_and_ladders_hang_on_the_wall_they_are_put_against() {
        assert_eq!(TORCH.placed_variant(IVec3::Y, 0), Some(TORCH));
        assert_eq!(TORCH.placed_variant(IVec3::NEG_Y, 0), None);
        for (n, w) in [(IVec3::NEG_X, WALL_TORCH_PX), (IVec3::X, WALL_TORCH_NX), (IVec3::NEG_Z, WALL_TORCH_PZ), (IVec3::Z, WALL_TORCH_NZ)] {
            assert_eq!(TORCH.placed_variant(n, 0), Some(w));
            for b in [w, LADDER.placed_variant(n, 0).unwrap()] {
                // Placed on the face with normal n, so the wall is behind: -n.
                assert_eq!(b.support(), (b == w).then_some(-n), "{}", b.def().name);
                let (lo, hi) = b.def().shape.bounds();
                let d = -n;
                let touches = (0..3).any(|a| (d[a] > 0 && hi[a] == 1.0) || (d[a] < 0 && lo[a] == 0.0));
                assert!(touches, "{}", b.def().name);
            }
        }
        // A ladder stands by itself, too.
        assert_eq!(LADDER.placed_variant(IVec3::Y, 2), Some(LADDER.with_variant(2)));
        assert!(LADDER.is_supported(|_| AIR));
        assert!(TORCH.is_supported(|d| if d == IVec3::NEG_Y { STONE } else { AIR }));
        assert!(!TORCH.is_supported(|d| if d == IVec3::NEG_Y { GLASS } else { STONE }));
        assert!(STONE.is_supported(|_| AIR));
    }

    #[test]
    fn electric_parts_have_all_their_forms() {
        assert_eq!((BlockId::by_name("wire"), BlockId::by_name("wire_62")), (Some(WIRE), Some(BlockId::wire(63))));
        assert_eq!((BlockId::wire(0), BlockId::wire(5).def().shape), (AIR, Shape::Wire(5)));
        for (d, dir) in FACE_DIRS.iter().enumerate() {
            for b in [WIRE, INSULATOR, ELECTRIC_LAMP, SWITCH, TIMER, SENSOR] {
                let there = b.placed_variant(-*dir, 0).unwrap();
                assert!(there.is_supported(|o| if o == *dir { STONE } else { AIR }), "{} on {dir}", there.def().name);
                assert!(!there.is_supported(|_| AIR));
                // It touches what it's fixed to.
                let (lo, hi) = there.def().shape.bounds();
                assert!(if d % 2 == 0 { hi[d / 2] == 1.0 } else { lo[d / 2] == 0.0 }, "{} on {dir}", there.def().name);
            }
        }
        for v in 0..36 {
            let b = TIMER.with_variant(v);
            for on in [true, false] {
                let t = b.switched(on);
                assert_eq!((t.switched_on(), t.hours(), t.support()), (Some(on), b.hours(), b.support()));
            }
            assert_ne!(b.toggled().unwrap().hours(), b.hours());
        }
        assert_eq!(SWITCH.toggled().unwrap().switched_on(), Some(true));
        let lamp = ELECTRIC_LAMP.with_variant(4);
        let light = |s| lamp.with_lamp_step(s).def().emission[0];
        assert!((0..8).all(|s| light(s) < light(s + 1)) && light(0) == 0 && light(8) == 15);
        let b = SMALL_BATTERY.with_variant(2);
        assert_eq!([0.0, 0.1, 0.5, 1.0].map(|c| b.with_charge(c).def().variant), [2, 6, 10, 18]);
        let c = TOOL_CHARGER.with_variant(1);
        for tool in [None, Some((ToolKind::Drill, false)), Some((ToolKind::Drill, true)), Some((ToolKind::Saw, false)), Some((ToolKind::Saw, true))] {
            let with = c.with_tool(tool);
            assert_eq!((with.charging(), with.def().variant % 4, with.with_tool(None)), (tool.map(|t| t.0), 1, c));
            let front = with.def().textures.face();
            assert_eq!(front, tool.map_or("tool_charger", |t| if t.1 { "tool_charger_full" } else { "tool_charger_busy" }));
        }
        assert!(INSULATOR.with_variant(3).is_supported(|d| if d == IVec3::NEG_Y { FENCE } else { AIR }));
    }

    #[test]
    fn automatic_doors_part_in_the_middle() {
        let d = AUTO_DOOR.placed_variant(IVec3::Y, 2).unwrap();
        let open = d.toggled().unwrap();
        assert_eq!((d.door_step(), open.door_step(), open.toggled()), (Some(0), Some(3), Some(d)));
        assert!(!d.body_at(|_| AIR).is_empty() && !d.with_door_step(2).body_at(|_| AIR).is_empty() && open.body_at(|_| AIR).is_empty());
        let (up, top) = d.other_half().unwrap();
        assert_eq!((up, top.is_door_top(), top.is_half_of(open), d.is_half_of(open), top.is_half_of(DOOR)), (IVec3::Y, true, true, false, false));
    }

    #[test]
    fn facing_blocks_face_the_right_way() {
        // Yaw 0 looks north, along -Z.
        assert_eq!(side_dir(side_from_yaw(0.0)), IVec3::NEG_Z);
        assert_eq!(side_dir(side_from_yaw(std::f32::consts::FRAC_PI_2)), IVec3::NEG_X);
        let look = side_from_yaw(0.0);
        // A furnace shows its mouth to the one who put it down.
        let f = FURNACE.placed_variant(IVec3::Y, look).unwrap();
        assert_eq!(f.def().textures.for_face(4), "furnace_front");
        assert_eq!(f.def().textures.for_face(5), "furnace_side");
        // Stairs rise away from them.
        let s = PLANK_STAIRS.placed_variant(IVec3::Y, look).unwrap();
        assert_eq!(s.def().shape.boxes()[1], ([0, 8, 0], [16, 16, 8]));
        // A bridge runs the way they look.
        assert_eq!(ROPE_BRIDGE.placed_variant(IVec3::NEG_Z, look), Some(ROPE_BRIDGE_Z));
    }

    #[test]
    fn doors_open_and_know_their_other_half() {
        let shut = DOOR.with_variant(2);
        let open = shut.toggled().unwrap();
        assert_ne!(shut.def().shape, open.def().shape);
        assert_eq!(open.toggled(), Some(shut));
        let (d, top) = shut.other_half().unwrap();
        assert_eq!((d, top.def().shape), (IVec3::Y, shut.def().shape));
        assert_eq!(top.other_half(), Some((IVec3::NEG_Y, shut)));
    }

    #[test]
    fn fences_and_bridges_shape_themselves_to_their_neighbours() {
        let alone = FENCE.boxes_at(|_| AIR);
        let joined = FENCE.boxes_at(|d| if d.x != 0 { FENCE } else { AIR });
        assert_eq!((alone.len(), joined.len()), (1, 5));
        assert!(FENCE.body_at(|_| AIR)[0].1[1] > 16, "too high to jump");
        // Handrails on the two open sides, none where another deck lies.
        let one = ROPE_BRIDGE.body_at(|_| AIR);
        let wide = ROPE_BRIDGE.body_at(|d| if d.z > 0 { ROPE_BRIDGE } else { AIR });
        assert_eq!((one.len(), wide.len()), (3, 2));
        assert!(GATE.with_variant(2).body_at(|_| AIR).is_empty());
    }

    #[test]
    fn water_comes_in_eighths() {
        assert_eq!((BlockId::water(0), BlockId::water(8), BlockId::water(3)), (AIR, WATER, FLOW_3));
        assert!((1..=8).all(|n| BlockId::water(n).water_depth() == n as f64 / 8.0));
        assert!(BlockId::all().filter(|b| b.is_water()).count() == 9 && !SPRING.is_water());
    }

    #[test]
    fn opaque_blocks_block_light() {
        for id in BlockId::all() {
            if id.is_opaque() {
                assert_eq!(id.opacity(), 15, "{}", id.def().name);
            }
        }
    }
}
