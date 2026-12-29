//! Item registry and mining rules.
//!
//! Items are identified by a dense `u16` id into a static table. Every
//! placeable block has an item with the same name; other items are crafting
//! materials and tools. Saves store item names, so ids can be reordered.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::BlockId;
use crate::block::{Drops, ToolKind};

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Serialize, Deserialize, PartialOrd, Ord)]
#[repr(transparent)]
pub struct ItemId(pub u16);

#[derive(Copy, Clone, PartialEq, Debug)]
pub struct ToolSpec {
    pub kind: ToolKind,
    /// Mining speed multiplier on blocks of this tool's class.
    pub speed: f32,
    /// Harvest level; anything above zero can harvest `needs_tool` blocks.
    pub tier: u8,
    /// Blocks it can break before wearing out.
    pub durability: u16,
}

#[derive(Copy, Clone, PartialEq, Debug)]
pub enum ItemKind {
    /// Places the block with the same name.
    Block,
    Material,
    /// Eaten to restore this much hunger (of 20).
    Food(u8),
    Tool(ToolSpec),
}

#[derive(Debug)]
pub struct ItemDef {
    pub name: &'static str,
    pub display: &'static str,
    pub kind: ItemKind,
    pub max_stack: u8,
    /// Sprite texture for non-block items (block items draw their faces).
    pub texture: &'static str,
}

const fn block(name: &'static str, display: &'static str) -> ItemDef {
    ItemDef { name, display, kind: ItemKind::Block, max_stack: 64, texture: "" }
}

const fn material(name: &'static str, display: &'static str) -> ItemDef {
    ItemDef { name, display, kind: ItemKind::Material, max_stack: 64, texture: name }
}

const fn food(name: &'static str, display: &'static str, restores: u8) -> ItemDef {
    ItemDef { name, display, kind: ItemKind::Food(restores), max_stack: 64, texture: name }
}

const fn tool(name: &'static str, display: &'static str, kind: ToolKind, tier: u8) -> ItemDef {
    let (speed, durability) = match tier {
        1 => (2.0, 60),
        _ => (4.0, 132),
    };
    ItemDef { name, display, kind: ItemKind::Tool(ToolSpec { kind, speed, tier, durability }), max_stack: 1, texture: name }
}

static ITEMS: &[ItemDef] = &[
    block("grass", "Grass"),
    block("dirt", "Dirt"),
    block("stone", "Stone"),
    block("cobblestone", "Cobblestone"),
    block("deepstone", "Deepstone"),
    block("sand", "Sand"),
    block("gravel", "Gravel"),
    block("snow", "Snow"),
    block("log", "Log"),
    block("planks", "Planks"),
    block("leaves", "Leaves"),
    block("glass", "Glass"),
    block("bricks", "Bricks"),
    block("lamp", "Lamp"),
    block("crafting_table", "Crafting Table"),
    block("coal_ore", "Coal Ore"),
    block("azure_crystal", "Azure Crystal"),
    block("rose_crystal", "Rose Crystal"),
    block("verdant_crystal", "Verdant Crystal"),
    ItemDef { name: "torch", display: "Torch", kind: ItemKind::Block, max_stack: 64, texture: "torch" },
    block("floatstone", "Floating Rock"),
    block("clay", "Clay"),
    block("hardwood_log", "Hardwood Log"),
    block("hardwood_planks", "Hardwood Planks"),
    block("thatch", "Thatch"),
    block("black_stone", "Black Stone"),
    block("mud", "Mud"),
    block("shell_rock", "Shell Rock"),
    block("copper_ore", "Copper Ore"),
    block("lodestone", "Lodestone"),
    block("iron_ore", "Iron Ore"),
    block("mangrove_log", "Mangrove Log"),
    block("driftwood", "Driftwood"),
    block("reeds", "Reeds"),
    block("kelp", "Kelp"),
    block("fruit_leaves", "Fruit Leaves"),
    block("old_brick", "Old Brick"),
    block("relic_cable", "Old Lift Cable"),
    block("mossy_stone", "Mossy Stone"),
    block("pale_log", "Pale Log"),
    block("blossom_leaves", "Blossom"),
    block("tall_grass", "Tall Grass"),
    block("fern", "Fern"),
    block("poppy", "Poppy"),
    block("daisy", "Daisy"),
    block("cornflower", "Cornflower"),
    block("buttercup", "Buttercup"),
    block("lily_pad", "Lily Pad"),
    block("sea_grass", "Sea Grass"),
    block("rose_coral", "Rose Coral"),
    block("gold_coral", "Gold Coral"),
    block("thatch_slab", "Thatch Slab"),
    block("plank_slab", "Plank Slab"),
    block("hardwood_slab", "Hardwood Slab"),
    block("cobblestone_slab", "Cobblestone Slab"),
    block("old_brick_slab", "Old Brick Slab"),
    block("lantern", "Lantern"),
    block("sealed_bricks", "Sealed Bricks"),
    block("sealed_planks", "Sealed Planks"),
    block("chest", "Chest"),
    block("rope", "Rope"),
    block("resin_knot", "Resin Knot"),
    block("shaft", "Shaft"),
    block("gear", "Gear"),
    block("crank", "Crank"),
    block("water_wheel", "Water Wheel"),
    block("blades", "Blades"),
    block("motor_generator", "Motor Generator"),
    block("wire", "Wire"),
    block("switch", "Switch"),
    block("pipe", "Pipe"),
    block("valve", "Valve"),
    block("float", "Float"),
    block("electric_lamp", "Electric Lamp"),
    block("lift_control", "Lift Control"),
    block("winch", "Winch"),
    block("drain_gate", "Drain Gate"),
    block("drain_control", "Drain Control"),
    material("stick", "Stick"),
    material("copper", "Copper"),
    material("iron", "Iron"),
    material("resin", "Resin"),
    food("fruit", "Fruit", 5),
    food("shellfish", "Shellfish", 6),
    material("coal", "Coal"),
    tool("wooden_pickaxe", "Wooden Pickaxe", ToolKind::Pickaxe, 1),
    tool("wooden_axe", "Wooden Axe", ToolKind::Axe, 1),
    tool("wooden_shovel", "Wooden Shovel", ToolKind::Shovel, 1),
    tool("stone_pickaxe", "Stone Pickaxe", ToolKind::Pickaxe, 2),
    tool("stone_axe", "Stone Axe", ToolKind::Axe, 2),
    tool("stone_shovel", "Stone Shovel", ToolKind::Shovel, 2),
];

struct Tables {
    /// Item -> block it places.
    item_block: Vec<Option<BlockId>>,
    /// Block -> its item.
    block_item: Vec<Option<ItemId>>,
}

fn tables() -> &'static Tables {
    static T: OnceLock<Tables> = OnceLock::new();
    T.get_or_init(|| {
        let item_block: Vec<Option<BlockId>> = ITEMS
            .iter()
            .map(|d| match d.kind {
                ItemKind::Block => Some(BlockId::by_name(d.name).unwrap_or_else(|| panic!("item {} has no block", d.name))),
                _ => None,
            })
            .collect();
        let mut block_item = vec![None; BlockId::COUNT];
        for (i, b) in item_block.iter().enumerate() {
            if let Some(b) = b {
                block_item[b.0 as usize] = Some(ItemId(i as u16));
            }
        }
        // Variants (wall torches) share their family's item.
        for b in BlockId::all() {
            if b.family() != b {
                block_item[b.0 as usize] = block_item[b.family().0 as usize];
            }
        }
        Tables { item_block, block_item }
    })
}

impl ItemId {
    pub const COUNT: usize = ITEMS.len();

    pub fn def(self) -> &'static ItemDef {
        ITEMS.get(self.0 as usize).unwrap_or(&ITEMS[0])
    }

    pub fn is_valid(self) -> bool {
        (self.0 as usize) < ITEMS.len()
    }

    pub fn by_name(name: &str) -> Option<ItemId> {
        ITEMS.iter().position(|d| d.name == name).map(|i| ItemId(i as u16))
    }

    pub fn all() -> impl Iterator<Item = ItemId> {
        (0..ITEMS.len() as u16).map(ItemId)
    }

    /// The block this item places, if any.
    pub fn block(self) -> Option<BlockId> {
        tables().item_block.get(self.0 as usize).copied().flatten()
    }

    /// The item for a block (none for air and water).
    pub fn for_block(b: BlockId) -> Option<ItemId> {
        tables().block_item.get(b.0 as usize).copied().flatten()
    }

    /// Hunger restored by eating this. Kelp is a food you can also plant.
    pub fn food(self) -> Option<u8> {
        match self.def().kind {
            ItemKind::Food(n) => Some(n),
            _ if self.block() == Some(crate::blocks::KELP) => Some(2),
            _ => None,
        }
    }

    pub fn tool(self) -> Option<ToolSpec> {
        match self.def().kind {
            ItemKind::Tool(t) => Some(t),
            _ => None,
        }
    }
}

/// Seconds to break `block` with `tool` in survival, or `None` if it can't
/// be broken.
pub fn break_time(block: BlockId, tool: Option<ToolSpec>) -> Option<f32> {
    let d = block.def();
    if d.hardness < 0.0 || !d.selectable {
        return None;
    }
    let matching = tool.filter(|t| Some(t.kind) == d.tool);
    let speed = matching.map_or(1.0, |t| t.speed);
    let factor = if can_harvest(block, tool) { 1.5 } else { 5.0 };
    Some(d.hardness * factor / speed)
}

/// Whether breaking `block` with `tool` yields its drop.
pub fn can_harvest(block: BlockId, tool: Option<ToolSpec>) -> bool {
    let d = block.def();
    !d.needs_tool || tool.is_some_and(|t| Some(t.kind) == d.tool && t.tier > 0)
}

/// The item dropped by breaking `block` with `tool` in survival.
pub fn drop_for(block: BlockId, tool: Option<ToolSpec>) -> Option<ItemId> {
    if !can_harvest(block, tool) {
        return None;
    }
    match block.def().drops {
        Drops::Itself => ItemId::for_block(block),
        Drops::Item(name) => ItemId::by_name(name),
        Drops::Nothing => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;

    #[test]
    fn every_block_item_resolves_and_names_are_unique() {
        for id in ItemId::all() {
            assert_eq!(ItemId::by_name(id.def().name), Some(id));
            if id.def().kind == ItemKind::Block {
                let b = id.block().unwrap();
                assert_eq!(ItemId::for_block(b), Some(id));
                assert_eq!(b.family(), b, "items place a family's base block");
            }
        }
        assert!(ItemId::for_block(AIR).is_none() && ItemId::for_block(WATER).is_none());
        // Every selectable block has an item (so pick-block and drops work).
        for b in BlockId::all().filter(|b| b.def().selectable) {
            assert!(ItemId::for_block(b).is_some(), "{} has no item", b.def().name);
        }
        // Named drops exist.
        for b in BlockId::all() {
            if let Drops::Item(name) = b.def().drops {
                assert!(ItemId::by_name(name).is_some(), "{name}");
            }
        }
    }

    #[test]
    fn tools_speed_up_and_gate_harvesting() {
        let pick = ItemId::by_name("wooden_pickaxe").unwrap().tool();
        let stone_pick = ItemId::by_name("stone_pickaxe").unwrap().tool();
        let axe = ItemId::by_name("wooden_axe").unwrap().tool();
        let hand = break_time(STONE, None).unwrap();
        let wood = break_time(STONE, pick).unwrap();
        let fast = break_time(STONE, stone_pick).unwrap();
        assert!(hand > wood && wood > fast, "{hand} {wood} {fast}");
        // The wrong tool is no better than a hand.
        assert_eq!(break_time(STONE, axe), Some(hand));
        assert_eq!(drop_for(STONE, None), None);
        assert_eq!(drop_for(STONE, pick), ItemId::by_name("cobblestone"));
        assert_eq!(drop_for(GRASS, None), ItemId::by_name("dirt"));
        assert_eq!(drop_for(LEAVES, None), None);
        assert!(break_time(WATER, None).is_none() && break_time(AIR, None).is_none());
        assert!(break_time(LEAVES, None).unwrap() < break_time(DIRT, None).unwrap());
    }
}
