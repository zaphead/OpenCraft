//! Block registry.
//!
//! Blocks are identified by a dense `u16` id indexing a static table. Saved
//! worlds store the registry's names alongside the data so ids can be remapped
//! if the table is reordered in the future.

use glam::{IVec3, Vec3};
use serde::{Deserialize, Serialize};

use crate::FACE_DIRS;

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize, PartialOrd, Ord)]
#[repr(transparent)]
pub struct BlockId(pub u16);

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
}

impl FaceTextures {
    pub const fn all(name: &'static str) -> Self {
        Self { top: name, bottom: name, side: name }
    }

    /// Texture for a face direction index (see [`crate::FACE_DIRS`]).
    pub const fn for_face(&self, face: usize) -> &'static str {
        match face {
            2 => self.top,
            3 => self.bottom,
            _ => self.side,
        }
    }
}

/// Tool classes that speed up mining their blocks.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Serialize, Deserialize)]
pub enum ToolKind {
    Pickaxe,
    Axe,
    Shovel,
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
    /// A stick standing on the block below.
    Torch,
    /// A stick against the block in direction `FACE_DIRS[d]` (horizontal).
    WallTorch(u8),
    /// Any set of small boxes (machine parts, plants, cable).
    Model(&'static [SubBox]),
    /// Two crossed sheets standing on the block below (grass, flowers).
    Cross,
    /// A sheet lying on the water below (lily pads).
    Pad,
}

/// A box in block-local sixteenths: (min, max).
pub type SubBox = ([u8; 3], [u8; 3]);

impl Shape {
    /// Visible boxes in block-local sixteenths: (min, max).
    pub fn boxes(self) -> &'static [SubBox] {
        match self {
            Shape::Cube => &[([0, 0, 0], [16, 16, 16])],
            Shape::Torch => &[([7, 0, 7], [9, 10, 9])],
            Shape::WallTorch(0) => &[([14, 3, 7], [16, 13, 9])],
            Shape::WallTorch(1) => &[([0, 3, 7], [2, 13, 9])],
            Shape::WallTorch(4) => &[([7, 3, 14], [9, 13, 16])],
            Shape::WallTorch(_) => &[([7, 3, 0], [9, 13, 2])],
            Shape::Model(b) => b,
            Shape::Cross => &[([2, 0, 2], [14, 13, 14])],
            Shape::Pad => &[([1, 0, 1], [15, 1, 15])],
        }
    }

    /// Drawn from its flat texture rather than as boxes.
    pub fn is_flat(self) -> bool {
        matches!(self, Shape::Cross | Shape::Pad)
    }

    /// Box used for targeting and the selection outline, in block units.
    pub fn bounds(self) -> (Vec3, Vec3) {
        let pad = |(lo, hi): ([u8; 3], [u8; 3])| {
            let lo = Vec3::new(lo[0] as f32, lo[1] as f32, lo[2] as f32) / 16.0;
            let hi = Vec3::new(hi[0] as f32, hi[1] as f32, hi[2] as f32) / 16.0;
            // Thin shapes get a slightly larger target so they're easy to hit.
            let grow = (Vec3::splat(4.0 / 16.0) - (hi - lo)).max(Vec3::ZERO) * 0.5;
            ((lo - grow).max(Vec3::ZERO), (hi + grow).min(Vec3::ONE))
        };
        let boxes = self.boxes();
        let union = boxes.iter().skip(1).fold(boxes[0], |(lo, hi), (l, h)| {
            (std::array::from_fn(|i| lo[i].min(l[i])), std::array::from_fn(|i| hi[i].max(h[i])))
        });
        pad(union)
    }

    /// Where a light-emitting shape's light appears to come from, in block units.
    pub fn light_origin(self) -> Vec3 {
        match self {
            Shape::Cube | Shape::Model(_) | Shape::Cross | Shape::Pad => Vec3::splat(0.5),
            _ => {
                let (lo, hi) = self.boxes()[0];
                Vec3::new((lo[0] + hi[0]) as f32 / 32.0, hi[1] as f32 / 16.0 + 0.05, (lo[2] + hi[2]) as f32 / 32.0)
            }
        }
    }
}

#[derive(Debug)]
pub struct BlockDef {
    pub name: &'static str,
    pub layer: RenderLayer,
    /// Participates in collision.
    pub solid: bool,
    /// How much light is lost passing through, 0..=15. 15 blocks light fully.
    pub opacity: u8,
    /// Block light emitted per colour channel (red, green, blue), 0..=15.
    pub emission: [u8; 3],
    pub shape: Shape,
    /// Faces between two blocks of this same type are culled (glass, water).
    pub cull_same: bool,
    /// Can be targeted by the crosshair.
    pub selectable: bool,
    /// Placing a block into this one replaces it (air, water).
    pub replaceable: bool,
    pub textures: FaceTextures,
    /// Base mining time in seconds; negative means unbreakable in survival.
    pub hardness: f32,
    /// Tool class that mines this block faster.
    pub tool: Option<ToolKind>,
    /// Without the right tool the block breaks slowly and drops nothing.
    pub needs_tool: bool,
    pub drops: Drops,
}

impl BlockDef {
    const fn opaque(name: &'static str, textures: FaceTextures) -> Self {
        Self {
            name,
            layer: RenderLayer::Opaque,
            solid: true,
            opacity: 15,
            emission: [0; 3],
            shape: Shape::Cube,
            cull_same: false,
            selectable: true,
            replaceable: false,
            textures,
            hardness: 1.0,
            tool: None,
            needs_tool: false,
            drops: Drops::Itself,
        }
    }

    /// Unbreakable, unselectable fluid-like block.
    const fn intangible(name: &'static str, layer: RenderLayer, opacity: u8, textures: FaceTextures) -> Self {
        Self {
            name,
            layer,
            solid: false,
            opacity,
            emission: [0; 3],
            shape: Shape::Cube,
            cull_same: true,
            selectable: false,
            replaceable: true,
            textures,
            hardness: -1.0,
            tool: None,
            needs_tool: false,
            drops: Drops::Nothing,
        }
    }

    const fn mined(self, hardness: f32, tool: Option<ToolKind>, needs_tool: bool) -> Self {
        Self { hardness, tool, needs_tool, ..self }
    }

    const fn drops(self, drops: Drops) -> Self {
        Self { drops, ..self }
    }

    const fn glows(self, emission: [u8; 3]) -> Self {
        Self { emission, ..self }
    }

    /// A small light-emitting stick: no collision, breaks instantly.
    const fn torch(name: &'static str, shape: Shape) -> Self {
        Self {
            name,
            layer: RenderLayer::Cutout,
            solid: false,
            opacity: 0,
            emission: [14, 11, 6],
            shape,
            cull_same: false,
            selectable: true,
            replaceable: false,
            textures: FaceTextures::all("torch"),
            hardness: 0.0,
            tool: None,
            needs_tool: false,
            drops: Drops::Item("torch"),
        }
    }

    /// A small part with its own shape: no collision, always drawn.
    const fn part(name: &'static str, texture: &'static str, boxes: &'static [SubBox]) -> Self {
        Self {
            layer: RenderLayer::Cutout,
            solid: false,
            opacity: 0,
            shape: Shape::Model(boxes),
            ..BlockDef::opaque(name, FaceTextures::all(texture))
        }
    }

    /// Something growing: no collision, gone at a touch.
    const fn plant(name: &'static str, shape: Shape) -> Self {
        Self {
            layer: RenderLayer::Cutout,
            solid: false,
            opacity: 0,
            shape,
            ..BlockDef::opaque(name, FaceTextures::all(name)).mined(0.0, None, false)
        }
    }

    /// Greenery that building simply replaces.
    const fn wild(self) -> Self {
        Self { replaceable: true, drops: Drops::Nothing, ..self }
    }

    /// The lower half of a block.
    const fn slab(name: &'static str, textures: FaceTextures) -> Self {
        Self { layer: RenderLayer::Cutout, opacity: 0, shape: Shape::Model(SLAB_BOXES), ..BlockDef::opaque(name, textures) }
    }

    /// Water on its way somewhere, `level` eighths deep.
    const fn flow(name: &'static str) -> Self {
        BlockDef::intangible(name, RenderLayer::Translucent, 0, FaceTextures::all("water"))
    }

    /// Glowing crystal: a coloured light source found in deep caves.
    const fn crystal(name: &'static str, emission: [u8; 3]) -> Self {
        BlockDef::opaque(name, FaceTextures::all(name)).mined(1.2, Some(ToolKind::Pickaxe), false).glows(emission)
    }

    /// Emits any light.
    pub const fn emits(&self) -> bool {
        self.emission[0] > 0 || self.emission[1] > 0 || self.emission[2] > 0
    }
}

pub mod blocks {
    use super::BlockId;
    pub const AIR: BlockId = BlockId(0);
    pub const STONE: BlockId = BlockId(1);
    pub const DIRT: BlockId = BlockId(2);
    pub const GRASS: BlockId = BlockId(3);
    pub const SAND: BlockId = BlockId(4);
    pub const GRAVEL: BlockId = BlockId(5);
    pub const WATER: BlockId = BlockId(6);
    pub const LOG: BlockId = BlockId(7);
    pub const LEAVES: BlockId = BlockId(8);
    pub const PLANKS: BlockId = BlockId(9);
    pub const GLASS: BlockId = BlockId(10);
    pub const COBBLESTONE: BlockId = BlockId(11);
    pub const SNOW: BlockId = BlockId(12);
    pub const LAMP: BlockId = BlockId(13);
    pub const BRICKS: BlockId = BlockId(14);
    pub const DEEPSTONE: BlockId = BlockId(15);
    pub const CRAFTING_TABLE: BlockId = BlockId(16);
    pub const COAL_ORE: BlockId = BlockId(17);
    pub const TORCH: BlockId = BlockId(18);
    /// Wall torches, indexed like `FACE_DIRS` (+X, -X, +Z, -Z walls).
    pub const WALL_TORCH_PX: BlockId = BlockId(19);
    pub const WALL_TORCH_NX: BlockId = BlockId(20);
    pub const WALL_TORCH_PZ: BlockId = BlockId(21);
    pub const WALL_TORCH_NZ: BlockId = BlockId(22);
    pub const AZURE_CRYSTAL: BlockId = BlockId(23);
    pub const ROSE_CRYSTAL: BlockId = BlockId(24);
    pub const VERDANT_CRYSTAL: BlockId = BlockId(25);
    pub const FLOATSTONE: BlockId = BlockId(26);
    pub const CLAY: BlockId = BlockId(27);
    pub const HARDWOOD_LOG: BlockId = BlockId(28);
    pub const HARDWOOD_PLANKS: BlockId = BlockId(29);
    pub const THATCH: BlockId = BlockId(30);
    pub const BLACK_STONE: BlockId = BlockId(31);
    pub const MUD: BlockId = BlockId(32);
    pub const SHELL_ROCK: BlockId = BlockId(33);
    pub const COPPER_ORE: BlockId = BlockId(34);
    pub const LODESTONE: BlockId = BlockId(35);
    pub const IRON_ORE: BlockId = BlockId(36);
    pub const MANGROVE_LOG: BlockId = BlockId(37);
    pub const DRIFTWOOD: BlockId = BlockId(38);
    pub const REEDS: BlockId = BlockId(39);
    pub const KELP: BlockId = BlockId(40);
    pub const FRUIT_LEAVES: BlockId = BlockId(41);
    pub const WATERFALL: BlockId = BlockId(42);
    pub const RIVER: BlockId = BlockId(43);
    pub const OLD_BRICK: BlockId = BlockId(44);
    pub const RELIC_CABLE: BlockId = BlockId(45);
    pub const SEALED_BRICKS: BlockId = BlockId(46);
    pub const SEALED_PLANKS: BlockId = BlockId(47);
    pub const CHEST: BlockId = BlockId(48);
    pub const RESIN_KNOT: BlockId = BlockId(49);
    pub const SHAFT: BlockId = BlockId(50);
    pub const GEAR: BlockId = BlockId(51);
    pub const CRANK: BlockId = BlockId(52);
    pub const WATER_WHEEL: BlockId = BlockId(53);
    pub const BLADES: BlockId = BlockId(54);
    pub const MOTOR_GENERATOR: BlockId = BlockId(55);
    pub const WIRE: BlockId = BlockId(56);
    pub const SWITCH_OFF: BlockId = BlockId(57);
    pub const SWITCH_ON: BlockId = BlockId(58);
    pub const PIPE: BlockId = BlockId(59);
    pub const VALVE_SHUT: BlockId = BlockId(60);
    pub const VALVE_OPEN: BlockId = BlockId(61);
    pub const FLOAT: BlockId = BlockId(62);
    pub const ELECTRIC_LAMP: BlockId = BlockId(63);
    pub const ELECTRIC_LAMP_LIT: BlockId = BlockId(64);
    pub const LIFT_CONTROL: BlockId = BlockId(65);
    pub const WINCH: BlockId = BlockId(66);
    pub const DRAIN_GATE: BlockId = BlockId(67);
    pub const DRAIN_CONTROL: BlockId = BlockId(68);
    /// Climbable; hangs from a block or more rope.
    pub const ROPE: BlockId = BlockId(69);
    // Plants.
    pub const TALL_GRASS: BlockId = BlockId(70);
    pub const FERN: BlockId = BlockId(71);
    pub const POPPY: BlockId = BlockId(72);
    pub const DAISY: BlockId = BlockId(73);
    pub const CORNFLOWER: BlockId = BlockId(74);
    pub const BUTTERCUP: BlockId = BlockId(75);
    pub const LILY_PAD: BlockId = BlockId(76);
    pub const SEA_GRASS: BlockId = BlockId(77);
    pub const ROSE_CORAL: BlockId = BlockId(78);
    pub const GOLD_CORAL: BlockId = BlockId(79);
    pub const PALE_LOG: BlockId = BlockId(80);
    pub const BLOSSOM_LEAVES: BlockId = BlockId(81);
    pub const MOSSY_STONE: BlockId = BlockId(82);
    pub const THATCH_SLAB: BlockId = BlockId(83);
    pub const PLANK_SLAB: BlockId = BlockId(84);
    pub const HARDWOOD_SLAB: BlockId = BlockId(85);
    pub const OLD_BRICK_SLAB: BlockId = BlockId(86);
    pub const COBBLESTONE_SLAB: BlockId = BlockId(87);
    pub const LANTERN: BlockId = BlockId(88);
    /// Flowing water, one to seven eighths deep: `FLOW_1.0 + depth - 1`.
    pub const FLOW_1: BlockId = BlockId(89);
    pub const FLOW_7: BlockId = BlockId(95);
}

static BLOCKS: [BlockDef; 96] = [
    BlockDef::intangible("air", RenderLayer::Invisible, 0, FaceTextures::all("missing")),
    BlockDef::opaque("stone", FaceTextures::all("stone"))
        .mined(1.5, Some(ToolKind::Pickaxe), true)
        .drops(Drops::Item("cobblestone")),
    BlockDef::opaque("dirt", FaceTextures::all("dirt")).mined(0.5, Some(ToolKind::Shovel), false),
    BlockDef::opaque("grass", FaceTextures { top: "grass_top", bottom: "dirt", side: "grass_side" })
        .mined(0.6, Some(ToolKind::Shovel), false)
        .drops(Drops::Item("dirt")),
    BlockDef::opaque("sand", FaceTextures::all("sand")).mined(0.5, Some(ToolKind::Shovel), false),
    BlockDef::opaque("gravel", FaceTextures::all("gravel")).mined(0.6, Some(ToolKind::Shovel), false),
    BlockDef::intangible("water", RenderLayer::Translucent, 1, FaceTextures::all("water")),
    BlockDef::opaque("log", FaceTextures { top: "log_top", bottom: "log_top", side: "log_side" })
        .mined(2.0, Some(ToolKind::Axe), false),
    BlockDef {
        name: "leaves",
        layer: RenderLayer::Cutout,
        opacity: 1,
        ..BlockDef::opaque("leaves", FaceTextures::all("leaves")).mined(0.2, None, false).drops(Drops::Nothing)
    },
    BlockDef::opaque("planks", FaceTextures::all("planks")).mined(2.0, Some(ToolKind::Axe), false),
    BlockDef {
        layer: RenderLayer::Cutout,
        opacity: 0,
        cull_same: true,
        ..BlockDef::opaque("glass", FaceTextures::all("glass")).mined(0.3, None, false).drops(Drops::Nothing)
    },
    BlockDef::opaque("cobblestone", FaceTextures::all("cobblestone")).mined(2.0, Some(ToolKind::Pickaxe), true),
    BlockDef::opaque("snow", FaceTextures { top: "snow", bottom: "dirt", side: "snow_side" })
        .mined(0.3, Some(ToolKind::Shovel), false),
    BlockDef::opaque("lamp", FaceTextures::all("lamp")).mined(0.3, None, false).glows([15, 14, 11]),
    BlockDef::opaque("bricks", FaceTextures::all("bricks")).mined(2.0, Some(ToolKind::Pickaxe), true),
    BlockDef::opaque("deepstone", FaceTextures::all("deepstone")).mined(3.0, Some(ToolKind::Pickaxe), true),
    BlockDef::opaque("crafting_table", FaceTextures { top: "table_top", bottom: "planks", side: "table_side" })
        .mined(2.5, Some(ToolKind::Axe), false),
    BlockDef::opaque("coal_ore", FaceTextures::all("coal_ore"))
        .mined(2.0, Some(ToolKind::Pickaxe), true)
        .drops(Drops::Item("coal")),
    BlockDef::torch("torch", Shape::Torch),
    BlockDef::torch("wall_torch_px", Shape::WallTorch(0)),
    BlockDef::torch("wall_torch_nx", Shape::WallTorch(1)),
    BlockDef::torch("wall_torch_pz", Shape::WallTorch(4)),
    BlockDef::torch("wall_torch_nz", Shape::WallTorch(5)),
    BlockDef::crystal("azure_crystal", [2, 6, 11]),
    BlockDef::crystal("rose_crystal", [11, 3, 8]),
    BlockDef::crystal("verdant_crystal", [3, 11, 5]),
    // Ground of the two places.
    BlockDef::opaque("floatstone", FaceTextures::all("floatstone")).mined(-1.0, None, true),
    BlockDef::opaque("clay", FaceTextures::all("clay")).mined(0.6, Some(ToolKind::Shovel), false),
    BlockDef::opaque("hardwood_log", FaceTextures { top: "hardwood_top", bottom: "hardwood_top", side: "hardwood_side" })
        .mined(3.0, Some(ToolKind::Axe), false),
    BlockDef::opaque("hardwood_planks", FaceTextures::all("hardwood_planks")).mined(3.0, Some(ToolKind::Axe), false),
    BlockDef::opaque("thatch", FaceTextures::all("thatch")).mined(0.4, None, false),
    BlockDef::opaque("black_stone", FaceTextures::all("black_stone")).mined(2.0, Some(ToolKind::Pickaxe), true),
    BlockDef::opaque("mud", FaceTextures::all("mud")).mined(0.5, Some(ToolKind::Shovel), false),
    BlockDef::opaque("shell_rock", FaceTextures::all("shell_rock")).mined(1.0, Some(ToolKind::Pickaxe), false),
    BlockDef::opaque("copper_ore", FaceTextures::all("copper_ore")).mined(2.0, Some(ToolKind::Pickaxe), true).drops(Drops::Item("copper")),
    BlockDef::opaque("lodestone", FaceTextures::all("lodestone")).mined(2.0, Some(ToolKind::Pickaxe), true),
    BlockDef::opaque("iron_ore", FaceTextures::all("iron_ore")).mined(2.5, Some(ToolKind::Pickaxe), true).drops(Drops::Item("iron")),
    BlockDef::opaque("mangrove_log", FaceTextures { top: "mangrove_top", bottom: "mangrove_top", side: "mangrove_side" })
        .mined(2.0, Some(ToolKind::Axe), false),
    BlockDef::opaque("driftwood", FaceTextures::all("driftwood")).mined(1.0, Some(ToolKind::Axe), false),
    BlockDef::plant("reeds", Shape::Cross).mined(0.1, None, false),
    BlockDef::plant("kelp", Shape::Cross).mined(0.1, None, false),
    BlockDef {
        layer: RenderLayer::Cutout,
        opacity: 1,
        ..BlockDef::opaque("fruit_leaves", FaceTextures::all("fruit_leaves")).mined(0.2, None, false).drops(Drops::Item("fruit"))
    },
    BlockDef::intangible("waterfall", RenderLayer::Translucent, 0, FaceTextures::all("waterfall")),
    BlockDef::intangible("river", RenderLayer::Translucent, 1, FaceTextures::all("water")),
    // What the people before you built.
    BlockDef::opaque("old_brick", FaceTextures::all("old_brick")).mined(6.0, Some(ToolKind::Pickaxe), true),
    BlockDef::part("relic_cable", "relic_cable", CABLE_BOXES).mined(-1.0, None, true),
    BlockDef::opaque("sealed_bricks", FaceTextures::all("sealed_bricks")).mined(3.0, Some(ToolKind::Pickaxe), true),
    BlockDef::opaque("sealed_planks", FaceTextures::all("sealed_planks")).mined(2.0, Some(ToolKind::Axe), false),
    BlockDef::opaque("chest", FaceTextures { top: "chest_top", bottom: "planks", side: "chest_side" }).mined(2.0, Some(ToolKind::Axe), false),
    BlockDef::opaque("resin_knot", FaceTextures { top: "mangrove_top", bottom: "mangrove_top", side: "resin_knot" })
        .mined(1.0, Some(ToolKind::Axe), false)
        .drops(Drops::Item("resin")),
    // Machine parts.
    BlockDef::part("shaft", "shaft", SHAFT_BOXES).mined(0.6, Some(ToolKind::Axe), false),
    BlockDef::part("gear", "gear", GEAR_BOXES).mined(0.6, Some(ToolKind::Axe), false),
    BlockDef::part("crank", "gear", CRANK_BOXES).mined(0.6, Some(ToolKind::Axe), false),
    BlockDef::part("water_wheel", "water_wheel", WHEEL_BOXES).mined(1.0, Some(ToolKind::Axe), false),
    BlockDef::opaque("blades", FaceTextures { top: "copper_plate", bottom: "copper_plate", side: "blades" }).mined(1.5, None, false),
    BlockDef::opaque("motor_generator", FaceTextures { top: "motor_top", bottom: "motor_top", side: "motor_side" }).mined(1.5, None, false),
    BlockDef::part("wire", "wire", WIRE_BOXES).mined(0.2, None, false),
    BlockDef::part("switch", "switch_off", SWITCH_BOXES).mined(0.4, None, false),
    BlockDef::part("switch_on", "switch_on", SWITCH_BOXES).mined(0.4, None, false).drops(Drops::Item("switch")),
    BlockDef::opaque("pipe", FaceTextures::all("pipe")).mined(1.0, None, false),
    BlockDef::opaque("valve", FaceTextures::all("valve_shut")).mined(1.0, None, false),
    BlockDef::opaque("valve_open", FaceTextures::all("valve_open")).mined(1.0, None, false).drops(Drops::Item("valve")),
    BlockDef::part("float", "float", FLOAT_BOXES).mined(0.5, None, false),
    BlockDef::opaque("electric_lamp", FaceTextures::all("electric_lamp")).mined(0.4, None, false),
    BlockDef::opaque("electric_lamp_lit", FaceTextures::all("lamp")).mined(0.4, None, false).glows([15, 13, 9]).drops(Drops::Item("electric_lamp")),
    BlockDef::opaque("lift_control", FaceTextures { top: "copper_plate", bottom: "copper_plate", side: "lift_control" }).mined(-1.0, None, true),
    BlockDef::opaque("winch", FaceTextures { top: "motor_top", bottom: "motor_top", side: "winch" }).mined(-1.0, None, true),
    BlockDef::opaque("drain_gate", FaceTextures::all("drain_gate")).mined(-1.0, None, true),
    BlockDef::opaque("drain_control", FaceTextures { top: "copper_plate", bottom: "copper_plate", side: "drain_control" }).mined(-1.0, None, true),
    BlockDef::part("rope", "rope", CABLE_BOXES).mined(0.2, None, false),
    BlockDef::plant("tall_grass", Shape::Cross).wild(),
    BlockDef::plant("fern", Shape::Cross).wild(),
    BlockDef::plant("poppy", Shape::Cross),
    BlockDef::plant("daisy", Shape::Cross),
    BlockDef::plant("cornflower", Shape::Cross),
    BlockDef::plant("buttercup", Shape::Cross),
    BlockDef::plant("lily_pad", Shape::Pad),
    BlockDef::plant("sea_grass", Shape::Cross).wild(),
    BlockDef::plant("rose_coral", Shape::Cross),
    BlockDef::plant("gold_coral", Shape::Cross),
    BlockDef::opaque("pale_log", FaceTextures { top: "pale_top", bottom: "pale_top", side: "pale_side" })
        .mined(2.0, Some(ToolKind::Axe), false),
    BlockDef {
        layer: RenderLayer::Cutout,
        opacity: 1,
        ..BlockDef::opaque("blossom_leaves", FaceTextures::all("blossom_leaves")).mined(0.2, None, false).drops(Drops::Nothing)
    },
    BlockDef::opaque("mossy_stone", FaceTextures { top: "moss", bottom: "stone", side: "mossy_stone" })
        .mined(1.5, Some(ToolKind::Pickaxe), true)
        .drops(Drops::Item("cobblestone")),
    BlockDef::slab("thatch_slab", FaceTextures::all("thatch")).mined(0.3, None, false),
    BlockDef::slab("plank_slab", FaceTextures::all("planks")).mined(1.2, Some(ToolKind::Axe), false),
    BlockDef::slab("hardwood_slab", FaceTextures::all("hardwood_planks")).mined(1.8, Some(ToolKind::Axe), false),
    BlockDef::slab("old_brick_slab", FaceTextures::all("old_brick")).mined(3.0, Some(ToolKind::Pickaxe), true),
    BlockDef::slab("cobblestone_slab", FaceTextures::all("cobblestone")).mined(1.2, Some(ToolKind::Pickaxe), true),
    BlockDef::part("lantern", "lantern", LANTERN_BOXES).mined(0.3, None, false).glows([15, 11, 5]),
    BlockDef::flow("flow_1"),
    BlockDef::flow("flow_2"),
    BlockDef::flow("flow_3"),
    BlockDef::flow("flow_4"),
    BlockDef::flow("flow_5"),
    BlockDef::flow("flow_6"),
    BlockDef::flow("flow_7"),
];

// Shapes of small blocks, in sixteenths.
const CABLE_BOXES: &[SubBox] = &[([7, 0, 7], [9, 16, 9])];
const SLAB_BOXES: &[SubBox] = &[([0, 0, 0], [16, 8, 16])];
/// A glass box with a cap and a loop, standing or hanging.
const LANTERN_BOXES: &[SubBox] = &[([5, 0, 5], [11, 8, 11]), ([6, 8, 6], [10, 10, 10]), ([7, 10, 7], [9, 16, 9])];
const SHAFT_BOXES: &[SubBox] = &[([6, 0, 6], [10, 16, 10]), ([0, 6, 6], [16, 10, 10]), ([6, 6, 0], [10, 10, 16])];
const GEAR_BOXES: &[SubBox] = &[([2, 6, 2], [14, 10, 14]), ([0, 7, 6], [16, 9, 10]), ([6, 7, 0], [10, 9, 16]), ([6, 0, 6], [10, 16, 10])];
const CRANK_BOXES: &[SubBox] = &[([6, 0, 6], [10, 9, 10]), ([6, 9, 6], [15, 11, 10]), ([12, 11, 6], [15, 16, 9])];
const WHEEL_BOXES: &[SubBox] = &[
    ([5, 5, 5], [11, 11, 11]),
    ([7, 0, 0], [9, 16, 3]),
    ([7, 0, 13], [9, 16, 16]),
    ([7, 0, 3], [9, 3, 13]),
    ([7, 13, 3], [9, 16, 13]),
    ([0, 7, 7], [16, 9, 9]),
    ([4, 7, 0], [12, 9, 5]),
    ([4, 7, 11], [12, 9, 16]),
];
const WIRE_BOXES: &[SubBox] = &[([7, 7, 0], [9, 9, 16]), ([0, 7, 7], [16, 9, 9]), ([7, 0, 7], [9, 16, 9])];
const SWITCH_BOXES: &[SubBox] = &[([4, 0, 4], [12, 4, 12]), ([7, 4, 7], [9, 12, 9])];
const FLOAT_BOXES: &[SubBox] = &[([3, 2, 3], [13, 9, 13]), ([7, 9, 7], [9, 16, 9])];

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

    /// Direction to the block this one rests on, if it needs support.
    pub fn support(self) -> Option<IVec3> {
        match self.def().shape {
            Shape::Cube | Shape::Model(_) => None,
            Shape::Torch | Shape::Cross | Shape::Pad => Some(IVec3::NEG_Y),
            Shape::WallTorch(d) => Some(FACE_DIRS[d as usize]),
        }
    }

    /// The block an item places when used on a face with outward `normal`
    /// (torches turn into wall torches on walls). `None` if it can't go there.
    pub fn placed_variant(self, normal: IVec3) -> Option<BlockId> {
        if self != blocks::TORCH {
            return Some(self);
        }
        match normal {
            IVec3 { x: 0, y: 1, z: 0 } => Some(blocks::TORCH),
            IVec3 { x: -1, y: 0, z: 0 } => Some(blocks::WALL_TORCH_PX),
            IVec3 { x: 1, y: 0, z: 0 } => Some(blocks::WALL_TORCH_NX),
            IVec3 { x: 0, y: 0, z: -1 } => Some(blocks::WALL_TORCH_PZ),
            IVec3 { x: 0, y: 0, z: 1 } => Some(blocks::WALL_TORCH_NZ),
            _ => None,
        }
    }

    /// The block whose item places this one (wall torches come from torches).
    pub fn family(self) -> BlockId {
        match self {
            blocks::SWITCH_ON => blocks::SWITCH_OFF,
            blocks::VALVE_OPEN => blocks::VALVE_SHUT,
            blocks::ELECTRIC_LAMP_LIT => blocks::ELECTRIC_LAMP,
            _ if matches!(self.def().shape, Shape::WallTorch(_)) => blocks::TORCH,
            _ => self,
        }
    }

    /// Still or moving water stored as a block (rivers, lakes, falls).
    #[inline(always)]
    pub fn is_water(self) -> bool {
        matches!(self, blocks::WATER | blocks::RIVER | blocks::WATERFALL) || self.flow_depth().is_some()
    }

    /// Depth of flowing water in eighths of a block, 1..=7.
    #[inline(always)]
    pub fn flow_depth(self) -> Option<u8> {
        (blocks::FLOW_1.0..=blocks::FLOW_7.0).contains(&self.0).then(|| (self.0 - blocks::FLOW_1.0) as u8 + 1)
    }

    /// Flowing water `depth` eighths deep (1..=7).
    pub fn flowing(depth: u8) -> BlockId {
        BlockId(blocks::FLOW_1.0 + depth.clamp(1, 7) as u16 - 1)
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

    /// Height of the part you can stand on: half for slabs.
    #[inline(always)]
    pub fn solid_height(self) -> f64 {
        let d = self.def();
        match d.shape {
            _ if !d.solid => 0.0,
            Shape::Model(b) => b[0].1[1] as f64 / 16.0,
            _ => 1.0,
        }
    }

    pub fn is_slab(self) -> bool {
        (blocks::THATCH_SLAB.0..=blocks::COBBLESTONE_SLAB.0).contains(&self.0)
    }

    /// Any kind of leaves.
    pub fn is_leaves(self) -> bool {
        matches!(self, blocks::LEAVES | blocks::FRUIT_LEAVES | blocks::BLOSSOM_LEAVES)
    }

    /// Ground that plants take root in.
    pub fn is_soil(self) -> bool {
        matches!(self, blocks::GRASS | blocks::DIRT | blocks::MUD | blocks::CLAY)
    }

    /// Keeps the sea out. Leaves and thatch let it straight through.
    #[inline(always)]
    pub fn holds_water(self) -> bool {
        let d = self.def();
        d.solid && d.shape == Shape::Cube && !self.is_leaves() && self != blocks::THATCH
    }

    /// Part of a shaft, wire or pipe network, or something they drive.
    pub fn is_machine(self) -> bool {
        self.turns() || self.conducts() || self.pipes() || matches!(self, blocks::SWITCH_OFF | blocks::VALVE_SHUT | blocks::FLOAT | blocks::WINCH | blocks::LIFT_CONTROL)
    }

    /// Passes rotation to the parts it touches.
    pub fn turns(self) -> bool {
        matches!(
            self,
            blocks::SHAFT | blocks::GEAR | blocks::CRANK | blocks::WATER_WHEEL | blocks::BLADES | blocks::MOTOR_GENERATOR
        )
    }

    /// Passes electricity to the parts it touches.
    pub fn conducts(self) -> bool {
        matches!(
            self,
            blocks::WIRE
                | blocks::SWITCH_ON
                | blocks::ELECTRIC_LAMP
                | blocks::ELECTRIC_LAMP_LIT
                | blocks::MOTOR_GENERATOR
                | blocks::DRAIN_CONTROL
        )
    }

    /// Carries water inside it.
    pub fn pipes(self) -> bool {
        matches!(self, blocks::PIPE | blocks::BLADES | blocks::VALVE_OPEN)
    }

    /// Does something when used.
    pub fn usable(self) -> bool {
        matches!(
            self,
            blocks::CRANK
                | blocks::SWITCH_OFF
                | blocks::SWITCH_ON
                | blocks::VALVE_SHUT
                | blocks::VALVE_OPEN
                | blocks::LIFT_CONTROL
                | blocks::DRAIN_CONTROL
        )
    }

    /// Whether this block can stay given what's next to it; `at` looks up
    /// neighbouring blocks by offset.
    pub fn is_supported(self, at: impl Fn(IVec3) -> BlockId) -> bool {
        let Some(d) = self.support() else { return true };
        let b = at(d);
        match self {
            blocks::LILY_PAD => matches!(b, blocks::WATER | blocks::RIVER),
            blocks::KELP => b == self || b.is_opaque(),
            blocks::REEDS => b == self || b.is_soil() || b == blocks::SAND,
            blocks::SEA_GRASS | blocks::ROSE_CORAL | blocks::GOLD_CORAL => b.is_opaque(),
            _ if self.def().shape == Shape::Cross => b.is_soil(),
            _ => b.is_opaque(),
        }
    }

    pub fn by_name(name: &str) -> Option<BlockId> {
        BLOCKS.iter().position(|b| b.name == name).map(|i| BlockId(i as u16))
    }

    pub fn all() -> impl Iterator<Item = BlockId> {
        (0..BLOCKS.len() as u16).map(BlockId)
    }
}

/// Registry names in id order, stored in world saves for id remapping.
pub fn registry_names() -> Vec<String> {
    BLOCKS.iter().map(|b| b.name.to_string()).collect()
}

/// Builds a table mapping saved ids to current ids. Unknown names map to air.
pub fn build_remap(saved_names: &[String]) -> Vec<BlockId> {
    saved_names.iter().map(|n| BlockId::by_name(n).unwrap_or(blocks::AIR)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_match_table() {
        for id in BlockId::all() {
            assert_eq!(BlockId::by_name(id.def().name), Some(id));
        }
        assert_eq!(blocks::DEEPSTONE.def().name, "deepstone");
        assert_eq!(blocks::LAMP.def().emission, [15, 14, 11]);
        assert_eq!(blocks::WALL_TORCH_NZ.def().name, "wall_torch_nz");
        assert_eq!(blocks::VERDANT_CRYSTAL.def().name, "verdant_crystal");
        assert_eq!(blocks::CRAFTING_TABLE.def().name, "crafting_table");
        assert_eq!(blocks::WATER.def().layer, RenderLayer::Translucent);
        assert!(!blocks::WATER.def().selectable && blocks::GLASS.def().cull_same);
    }

    #[test]
    fn torches_turn_into_wall_torches_facing_their_support() {
        use blocks::*;
        assert_eq!(TORCH.placed_variant(IVec3::Y), Some(TORCH));
        assert_eq!(TORCH.placed_variant(IVec3::NEG_Y), None);
        for (n, w) in [(IVec3::NEG_X, WALL_TORCH_PX), (IVec3::X, WALL_TORCH_NX), (IVec3::NEG_Z, WALL_TORCH_PZ), (IVec3::Z, WALL_TORCH_NZ)] {
            assert_eq!(TORCH.placed_variant(n), Some(w));
            // Placed on the face with normal n, so the wall is behind: -n.
            assert_eq!(w.support(), Some(-n), "{}", w.def().name);
            assert_eq!(w.family(), TORCH);
            // The stick touches the wall it hangs on.
            let (lo, hi) = w.def().shape.boxes()[0];
            let d = -n;
            let touches = (0..3).any(|a| (d[a] > 0 && hi[a] == 16) || (d[a] < 0 && lo[a] == 0));
            assert!(touches, "{}", w.def().name);
        }
        assert_eq!(STONE.placed_variant(IVec3::NEG_Y), Some(STONE));
        assert!(TORCH.is_supported(|d| if d == IVec3::NEG_Y { STONE } else { AIR }));
        assert!(!TORCH.is_supported(|d| if d == IVec3::NEG_Y { GLASS } else { STONE }));
        assert!(STONE.is_supported(|_| AIR));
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
