//! Block registry.
//!
//! Blocks are identified by a dense `u16` id indexing a static table. Saved
//! worlds store the registry's names alongside the data so ids can be remapped
//! if the table is reordered in the future.

use serde::{Deserialize, Serialize};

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

#[derive(Debug)]
pub struct BlockDef {
    pub name: &'static str,
    pub layer: RenderLayer,
    /// Participates in collision.
    pub solid: bool,
    /// How much light is lost passing through, 0..=15. 15 blocks light fully.
    pub opacity: u8,
    /// Block light emitted, 0..=15.
    pub emission: u8,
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
            emission: 0,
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
            emission: 0,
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
}

static BLOCKS: [BlockDef; 17] = [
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
    BlockDef { emission: 15, ..BlockDef::opaque("lamp", FaceTextures::all("lamp")).mined(0.3, None, false) },
    BlockDef::opaque("bricks", FaceTextures::all("bricks")).mined(2.0, Some(ToolKind::Pickaxe), true),
    BlockDef::opaque("deepstone", FaceTextures::all("deepstone")).mined(3.0, Some(ToolKind::Pickaxe), true),
    BlockDef::opaque("crafting_table", FaceTextures { top: "table_top", bottom: "planks", side: "table_side" })
        .mined(2.5, Some(ToolKind::Axe), false),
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
        assert_eq!(blocks::LAMP.def().emission, 15);
        assert_eq!(blocks::CRAFTING_TABLE.def().name, "crafting_table");
        assert_eq!(blocks::WATER.def().layer, RenderLayer::Translucent);
        assert!(!blocks::WATER.def().selectable && blocks::GLASS.def().cull_same);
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
