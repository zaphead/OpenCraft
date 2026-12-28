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
}

impl Shape {
    /// Visible boxes in block-local sixteenths: (min, max).
    pub fn boxes(self) -> &'static [([u8; 3], [u8; 3])] {
        match self {
            Shape::Cube => &[([0, 0, 0], [16, 16, 16])],
            Shape::Torch => &[([7, 0, 7], [9, 10, 9])],
            Shape::WallTorch(0) => &[([14, 3, 7], [16, 13, 9])],
            Shape::WallTorch(1) => &[([0, 3, 7], [2, 13, 9])],
            Shape::WallTorch(4) => &[([7, 3, 14], [9, 13, 16])],
            Shape::WallTorch(_) => &[([7, 3, 0], [9, 13, 2])],
        }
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
        pad(self.boxes()[0])
    }

    /// Where a light-emitting shape's light appears to come from, in block units.
    pub fn light_origin(self) -> Vec3 {
        match self {
            Shape::Cube => Vec3::splat(0.5),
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
}

static BLOCKS: [BlockDef; 26] = [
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

    /// Direction to the block this one rests on, if it needs support.
    pub fn support(self) -> Option<IVec3> {
        match self.def().shape {
            Shape::Cube => None,
            Shape::Torch => Some(IVec3::NEG_Y),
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
        match self.def().shape {
            Shape::WallTorch(_) => blocks::TORCH,
            _ => self,
        }
    }

    /// Whether this block can stay given what's next to it; `at` looks up
    /// neighbouring blocks by offset.
    pub fn is_supported(self, at: impl Fn(IVec3) -> BlockId) -> bool {
        self.support().is_none_or(|d| at(d).is_opaque())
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
