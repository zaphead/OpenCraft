//! Item registry and mining rules.
//!
//! Items are identified by a dense `u16` id into a static table. Every
//! placeable block has an item with the same name; other items are crafting
//! materials and tools. Saves store item names, so ids can be reordered.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};

use crate::block::{Drops, ToolKind};
use crate::inventory::ItemStack;
use crate::{BlockId, blocks};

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
    /// Blocks it can break before it's worn out, or flat.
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
    /// Takes up a block's worth of water, or holds one to pour out.
    Bucket { full: bool },
}

#[derive(Debug)]
pub struct ItemDef {
    pub name: &'static str,
    pub display: &'static str,
    pub kind: ItemKind,
    pub max_stack: u8,
    /// What it's drawn with, on its own. Empty for what looks as it does in
    /// the world.
    pub texture: &'static str,
    /// The block this puts down ("" for none).
    pub places: &'static str,
}

/// How many of anything go in one slot, but for what takes up a whole one.
pub const STACK: u8 = 100;

const fn block(name: &'static str, display: &'static str) -> ItemDef {
    ItemDef { name, display, kind: ItemKind::Block, max_stack: STACK, texture: "", places: name }
}

const fn material(name: &'static str, display: &'static str) -> ItemDef {
    ItemDef { name, display, kind: ItemKind::Material, max_stack: STACK, texture: name, places: "" }
}

/// A material drawn as what it is in the world, without a texture of its own.
const fn solid(name: &'static str, display: &'static str) -> ItemDef {
    ItemDef { texture: "", ..material(name, display) }
}

const fn food(name: &'static str, display: &'static str, restores: u8) -> ItemDef {
    ItemDef { kind: ItemKind::Food(restores), ..material(name, display) }
}

const fn tool(name: &'static str, display: &'static str, kind: ToolKind, tier: u8) -> ItemDef {
    let (speed, durability) = match tier {
        1 => (2.0, 60),
        2 => (4.0, 140),
        3 => (6.0, 400),
        _ => (9.0, 1500),
    };
    ItemDef { kind: ItemKind::Tool(ToolSpec { kind, speed, tier, durability }), max_stack: 1, ..material(name, display) }
}

/// A tool with a charge in it: better than steel, till it's flat.
const fn charged(name: &'static str, display: &'static str, kind: ToolKind) -> ItemDef {
    ItemDef { kind: ItemKind::Tool(ToolSpec { kind, speed: 14.0, tier: 4, durability: 500 }), max_stack: 1, ..solid(name, display) }
}

/// Strikes this many lights.
const LIGHTER_STRIKES: u16 = 120;

const fn lighter(name: &'static str, display: &'static str) -> ItemDef {
    ItemDef { kind: ItemKind::Tool(ToolSpec { kind: ToolKind::Lighter, speed: 1.0, tier: 0, durability: LIGHTER_STRIKES }), max_stack: 1, ..material(name, display) }
}

const fn bucket(name: &'static str, display: &'static str, full: bool) -> ItemDef {
    ItemDef { kind: ItemKind::Bucket { full }, max_stack: 1, ..solid(name, display) }
}

/// Something put into the ground to grow into `places`.
const fn planted(def: ItemDef, places: &'static str) -> ItemDef {
    ItemDef { places, ..def }
}

/// In the order that inventories and the creative screen keep them, one kind
/// of thing after another.
static ITEMS: &[ItemDef] = &[
    // Ground.
    block("grass", "Grass"),
    block("dirt", "Dirt"),
    block("sand", "Sand"),
    block("gravel", "Gravel"),
    block("clay", "Clay"),
    block("snow", "Snow"),
    block("stone", "Stone"),
    block("cobblestone", "Cobblestone"),
    block("mossy_stone", "Mossy Stone"),
    block("deepstone", "Deepstone"),
    block("floatstone", "Floatstone"),
    block("dry_rock", "Dry Rock"),
    block("cracked_earth", "Cracked Earth"),
    block("rusty_rock", "Rusty Rock"),
    block("green_rock", "Green Rock"),
    block("sulfur_crust", "Sulfur Crust"),
    block("steam_vent", "Steam Vent"),
    block("coal_ore", "Coal Ore"),
    block("iron_ore", "Iron Ore"),
    block("copper_ore", "Copper Ore"),
    block("emberstone", "Emberstone"),
    block("spring", "Spring"),
    block("azure_crystal", "Azure Crystal"),
    block("rose_crystal", "Rose Crystal"),
    block("verdant_crystal", "Verdant Crystal"),
    block("leaf_litter", "Leaf Litter"),
    block("spore_turf", "Spore Turf"),
    block("red_sand", "Red Sand"),
    block("red_rock", "Red Rock"),
    block("ochre_rock", "Ochre Rock"),
    block("ice", "Ice"),
    block("marble", "Marble"),
    block("sky_quartz", "Sky Quartz"),
    block("dawn_quartz", "Dawn Quartz"),
    block("cloud", "Cloud"),
    block("rose_cloud", "Rose Cloud"),
    block("dusk_cloud", "Dusk Cloud"),
    // Growing things.
    block("log", "Log"),
    block("pale_log", "Pale Log"),
    block("hardwood_log", "Hardwood Log"),
    block("resin_log", "Resin Log"),
    block("leaves", "Leaves"),
    block("hardwood_leaves", "Hardwood Leaves"),
    block("fruit_leaves", "Fruit Leaves"),
    block("blossom_leaves", "Blossom"),
    block("amber_leaves", "Amber Leaves"),
    block("scarlet_leaves", "Scarlet Leaves"),
    block("golden_leaves", "Golden Leaves"),
    block("needles", "Fir Needles"),
    block("snowy_needles", "Snowy Needles"),
    block("mushroom_stem", "Mushroom Stem"),
    block("red_cap", "Red Mushroom Cap"),
    block("violet_cap", "Violet Mushroom Cap"),
    block("glowcap", "Glowcap"),
    block("sapling", "Sapling"),
    block("pale_sapling", "Blossom Sapling"),
    block("hardwood_sapling", "Hardwood Sapling"),
    block("fruit_sapling", "Fruit Sapling"),
    block("amber_sapling", "Amber Sapling"),
    block("fir_sapling", "Fir Sapling"),
    block("tall_grass", "Tall Grass"),
    block("fern", "Fern"),
    block("poppy", "Poppy"),
    block("daisy", "Daisy"),
    block("cornflower", "Cornflower"),
    block("buttercup", "Buttercup"),
    block("lily_pad", "Lily Pad"),
    block("reeds", "Reeds"),
    block("toadstool", "Toadstool"),
    block("glowshroom", "Glowshroom"),
    block("dry_shrub", "Dry Shrub"),
    block("frostbell", "Frostbell"),
    block("starflower", "Starflower"),
    block("prism_shard", "Prism Shard"),
    block("vine", "Vine"),
    block("cactus", "Cactus"),
    block("pumpkin", "Pumpkin"),
    // Building.
    block("planks", "Planks"),
    block("pale_planks", "Pale Planks"),
    block("hardwood_planks", "Hardwood Planks"),
    block("stone_bricks", "Stone Bricks"),
    block("bricks", "Bricks"),
    block("old_brick", "Old Brick"),
    block("red_bricks", "Red Rock Bricks"),
    block("marble_bricks", "Marble Bricks"),
    block("thatch", "Thatch"),
    block("wool", "Wool"),
    block("glass", "Glass"),
    block("plank_slab", "Plank Slab"),
    block("pale_slab", "Pale Slab"),
    block("hardwood_slab", "Hardwood Slab"),
    block("cobblestone_slab", "Cobblestone Slab"),
    block("stone_brick_slab", "Stone Brick Slab"),
    block("brick_slab", "Brick Slab"),
    block("old_brick_slab", "Old Brick Slab"),
    block("thatch_slab", "Thatch Slab"),
    block("red_brick_slab", "Red Rock Slab"),
    block("marble_brick_slab", "Marble Slab"),
    block("plank_stairs", "Plank Stairs"),
    block("pale_stairs", "Pale Stairs"),
    block("hardwood_stairs", "Hardwood Stairs"),
    block("cobblestone_stairs", "Cobblestone Stairs"),
    block("stone_brick_stairs", "Stone Brick Stairs"),
    block("brick_stairs", "Brick Stairs"),
    block("old_brick_stairs", "Old Brick Stairs"),
    block("thatch_stairs", "Thatch Stairs"),
    block("red_brick_stairs", "Red Rock Stairs"),
    block("marble_brick_stairs", "Marble Stairs"),
    block("door", "Door"),
    block("fence", "Fence"),
    block("gate", "Gate"),
    block("ladder", "Ladder"),
    block("rope", "Rope"),
    block("rope_bridge", "Rope Bridge"),
    ItemDef { texture: "torch", ..block("torch", "Torch") },
    block("lantern", "Lantern"),
    block("jack_lantern", "Pumpkin Lantern"),
    block("crafting_table", "Crafting Table"),
    block("furnace", "Furnace"),
    block("bellows", "Bellows"),
    block("chest", "Chest"),
    block("water_wheel", "Water Wheel"),
    block("windmill", "Windmill"),
    // Electric.
    block("wire", "Wire"),
    block("insulator", "Insulator"),
    block("generator", "Generator"),
    block("solar_panel", "Solar Panel"),
    block("emberstone_generator", "Emberstone Generator"),
    block("small_battery", "Small Battery"),
    block("big_battery", "Big Battery"),
    block("electric_lamp", "Electric Lamp"),
    block("switch", "Switch"),
    block("timer", "Timer"),
    block("sensor", "Sensor"),
    block("auto_door", "Automatic Door"),
    block("pump", "Pump"),
    block("pipe", "Pipe"),
    block("electric_furnace", "Electric Furnace"),
    block("tool_charger", "Tool Charger"),
    block("skiff_dock", "Skiff Dock"),
    block("lift_winch", "Lift Winch"),
    block("lift_landing", "Lift Landing"),
    block("beacon", "Beacon"),
    block("tilled_soil", "Tilled Soil"),
    // Materials.
    material("stick", "Stick"),
    material("coal", "Coal"),
    material("charcoal", "Charcoal"),
    material("flint", "Flint"),
    material("raw_iron", "Raw Iron"),
    material("iron", "Iron"),
    material("steel", "Steel"),
    material("raw_copper", "Raw Copper"),
    material("copper", "Copper"),
    material("sulfur", "Sulfur"),
    material("powder", "Powder"),
    material("resin", "Resin"),
    material("cable", "Cable"),
    material("leather", "Leather"),
    material("cloth", "Cloth"),
    material("brick", "Brick"),
    // Food, and what it grows from.
    planted(material("wheat_seeds", "Wheat Seeds"), "wheat"),
    material("wheat", "Wheat"),
    planted(food("carrot", "Carrot", 3), "carrots"),
    planted(food("potato", "Potato", 1), "potatoes"),
    food("fruit", "Fruit", 4),
    food("bread", "Bread", 6),
    food("baked_potato", "Baked Potato", 6),
    food("beef", "Raw Beef", 2),
    food("steak", "Steak", 9),
    food("pork", "Raw Pork", 2),
    food("cooked_pork", "Cooked Pork", 9),
    food("mutton", "Raw Mutton", 2),
    food("cooked_mutton", "Cooked Mutton", 7),
    food("chicken", "Raw Chicken", 1),
    food("cooked_chicken", "Cooked Chicken", 6),
    material("egg", "Egg"),
    food("fried_egg", "Fried Egg", 4),
    // Tools.
    tool("wooden_pickaxe", "Wooden Pickaxe", ToolKind::Pickaxe, 1),
    tool("wooden_axe", "Wooden Axe", ToolKind::Axe, 1),
    tool("wooden_shovel", "Wooden Shovel", ToolKind::Shovel, 1),
    tool("wooden_hoe", "Wooden Hoe", ToolKind::Hoe, 1),
    tool("stone_pickaxe", "Stone Pickaxe", ToolKind::Pickaxe, 2),
    tool("stone_axe", "Stone Axe", ToolKind::Axe, 2),
    tool("stone_shovel", "Stone Shovel", ToolKind::Shovel, 2),
    tool("stone_hoe", "Stone Hoe", ToolKind::Hoe, 2),
    tool("iron_pickaxe", "Iron Pickaxe", ToolKind::Pickaxe, 3),
    tool("iron_axe", "Iron Axe", ToolKind::Axe, 3),
    tool("iron_shovel", "Iron Shovel", ToolKind::Shovel, 3),
    tool("iron_hoe", "Iron Hoe", ToolKind::Hoe, 3),
    tool("steel_pickaxe", "Steel Pickaxe", ToolKind::Pickaxe, 4),
    tool("steel_axe", "Steel Axe", ToolKind::Axe, 4),
    tool("steel_shovel", "Steel Shovel", ToolKind::Shovel, 4),
    tool("steel_hoe", "Steel Hoe", ToolKind::Hoe, 4),
    charged("drill", "Drill", ToolKind::Drill),
    charged("saw", "Saw", ToolKind::Saw),
    tool("shears", "Shears", ToolKind::Shears, 3),
    lighter("flint_and_steel", "Flint and Steel"),
    ItemDef { max_stack: 1, ..solid("parachute", "Parachute") },
    ItemDef { max_stack: 1, ..solid("balloon", "Balloon") },
    ItemDef { max_stack: 1, ..solid("cannon", "Cannon") },
    ItemDef { max_stack: 1, ..solid("electric_cannon", "Electric Cannon") },
    ItemDef { max_stack: 1, ..solid("hover_skiff", "Hover Skiff") },
    solid("cargo_bag", "Cargo Bag"),
    ItemDef { max_stack: 1, ..solid("lift_platform", "Lift Platform") },
    bucket("bucket", "Bucket", false),
    bucket("water_bucket", "Water Bucket", true),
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
            .map(|d| (!d.places.is_empty()).then(|| BlockId::by_name(d.places).unwrap_or_else(|| panic!("item {} has no block", d.name))))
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

/// Items that have been renamed or taken out, as for blocks. One that is gone
/// for good needs something to stand in for it.
const RENAMED: &[(&str, &str)] = &[("lamp", "lantern"), ("glider", "parachute")];

impl ItemId {
    pub const COUNT: usize = ITEMS.len();

    pub fn def(self) -> &'static ItemDef {
        ITEMS.get(self.0 as usize).unwrap_or(&ITEMS[0])
    }

    pub fn is_valid(self) -> bool {
        (self.0 as usize) < ITEMS.len()
    }

    /// The item a save means by a name.
    pub fn saved(name: &str) -> Option<ItemId> {
        ItemId::by_name(crate::block::todays_name(RENAMED, name))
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

    /// The block to draw this item as: none for seeds, which have a sprite.
    pub fn shown_block(self) -> Option<BlockId> {
        self.block().filter(|_| self.def().kind == ItemKind::Block)
    }

    /// The item for a block (none for air and water, a stick for a branch).
    pub fn for_block(b: BlockId) -> Option<ItemId> {
        if b.grows_from().is_some() {
            return ItemId::by_name("stick");
        }
        tables().block_item.get(b.0 as usize).copied().flatten()
    }

    /// Hunger restored by eating this.
    pub fn food(self) -> Option<u8> {
        match self.def().kind {
            ItemKind::Food(n) => Some(n),
            _ => None,
        }
    }

    /// Whether this is a bucket, and then whether it's a full one.
    pub fn bucket(self) -> Option<bool> {
        match self.def().kind {
            ItemKind::Bucket { full } => Some(full),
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
    let matching = tool.filter(|t| d.tool.is_some_and(|k| t.kind.digs(k)));
    let speed = matching.map_or(1.0, |t| t.speed);
    let factor = if can_harvest(block, tool) { 1.5 } else { 5.0 };
    Some(d.hardness * factor / speed)
}

/// Whether breaking `block` with `tool` yields its drop.
pub fn can_harvest(block: BlockId, tool: Option<ToolSpec>) -> bool {
    let d = block.def();
    !d.needs_tool || tool.is_some_and(|t| d.tool.is_some_and(|k| t.kind.digs(k)) && t.tier >= d.tier)
}

/// The item dropped by breaking `block` with `tool` in survival, leaving
/// luck out of it.
pub fn drop_for(block: BlockId, tool: Option<ToolSpec>) -> Option<ItemId> {
    if !can_harvest(block, tool) {
        return None;
    }
    // Shears bring leaves down whole.
    if block.is_leaves() && tool.is_some_and(|t| t.kind == ToolKind::Shears) {
        return ItemId::for_block(block);
    }
    match block.def().drops {
        Drops::Itself => ItemId::for_block(block),
        Drops::Item(name) => ItemId::by_name(name),
        Drops::Nothing => None,
    }
}

/// How much of the gravel dug up turns out to be flint.
const FLINT_CHANCE: f32 = 0.14;

/// Everything breaking `block` yields; `roll` gives even chances in 0..1.
pub fn drops(block: BlockId, tool: Option<ToolSpec>, mut roll: impl FnMut() -> f32) -> Vec<ItemStack> {
    let some = |name: &str, n: u8| ItemStack::new(ItemId::by_name(name).expect("a known item"), n);
    let mut out: Vec<ItemStack> = drop_for(block, tool).map(|i| ItemStack::new(i, 1)).into_iter().collect();
    match block {
        // Now and then there's a flint among the stones.
        _ if block.family() == blocks::GRAVEL && !out.is_empty() => {
            if roll() < FLINT_CHANCE {
                out[0] = some("flint", 1);
            }
        }
        // A piece for each face it was on.
        _ if block.family() == blocks::WIRE && !out.is_empty() => out[0].count = crate::wire::faces(block).count_ones() as u8,
        // Cut down with the resin still in it.
        blocks::RESIN_LOG => out.push(some("resin", 1 + (roll() * 2.0) as u8)),
        blocks::WHEAT_3 => {
            out[0].count += (roll() * 3.0) as u8;
            out.push(some("wheat", 1));
        }
        blocks::CARROTS_3 | blocks::POTATOES_3 => out[0].count += 1 + (roll() * 3.0) as u8,
        blocks::TALL_GRASS | blocks::FERN => match roll() {
            r if r < 0.14 => out.push(some("wheat_seeds", 1)),
            r if r < 0.17 => out.push(some("carrot", 1)),
            r if r < 0.20 => out.push(some("potato", 1)),
            _ => {}
        },
        _ if block.is_leaves() && tool.is_none_or(|t| t.kind != ToolKind::Shears) => {
            let sapling = match block.family() {
                blocks::HARDWOOD_LEAVES => "hardwood_sapling",
                blocks::FRUIT_LEAVES => "fruit_sapling",
                blocks::BLOSSOM_LEAVES => "pale_sapling",
                blocks::AMBER_LEAVES | blocks::SCARLET_LEAVES | blocks::GOLDEN_LEAVES => "amber_sapling",
                blocks::NEEDLES | blocks::SNOWY_NEEDLES => "fir_sapling",
                _ => "sapling",
            };
            if roll() < 0.07 {
                out.push(some(sapling, 1));
            }
            if roll() < 0.05 {
                out.push(some("stick", 1));
            }
        }
        _ => {}
    }
    out
}

/// How hard a blow lands on an animal, in its health.
pub fn strike(tool: Option<ToolSpec>) -> f32 {
    match tool {
        Some(t) if t.kind == ToolKind::Axe => 3.0 + t.tier as f32 * 1.5,
        Some(t) => 2.0 + t.tier as f32 * 0.5,
        None => 2.0,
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
            if let Some(b) = id.block() {
                assert_eq!(ItemId::for_block(b), Some(id));
                assert_eq!(b.family(), b, "items place a family's base block");
            }
        }
        assert!(ItemId::for_block(AIR).is_none() && ItemId::for_block(WATER).is_none());
        // Every selectable block has an item (so pick-block and drops work).
        for b in BlockId::all().filter(|b| b.def().selectable) {
            assert!(ItemId::for_block(b).is_some(), "{} has no item", b.def().name);
        }
        // Nobody carries off a spring: those are for creative builders.
        assert_eq!(SPRING.def().drops, Drops::Nothing);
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
        // Iron wants stone tools, floating rock wants iron ones.
        assert_eq!(drop_for(IRON_ORE, pick), None);
        assert_eq!(drop_for(IRON_ORE, stone_pick), ItemId::by_name("raw_iron"));
        assert_eq!(drop_for(FLOATSTONE, stone_pick), None);
        assert_eq!(drop_for(FLOATSTONE, ItemId::by_name("iron_pickaxe").unwrap().tool()), ItemId::by_name("floatstone"));
        // A drill does for a pickaxe and a shovel, and beats steel at both.
        let of = |n: &str| ItemId::by_name(n).unwrap().tool();
        for (b, steel, charged) in [(STONE, "steel_pickaxe", "drill"), (DIRT, "steel_shovel", "drill"), (LOG, "steel_axe", "saw")] {
            assert!(break_time(b, of(charged)) < break_time(b, of(steel)), "{}", b.def().name);
        }
        assert_eq!(drop_for(EMBERSTONE, of("drill")), ItemId::by_name("emberstone"));
        assert_eq!(drop_for(EMBERSTONE, of("iron_pickaxe")), None);
        assert_eq!(break_time(LOG, of("drill")), break_time(LOG, None));
        assert!(break_time(WATER, None).is_none() && break_time(AIR, None).is_none());
        assert!(break_time(LEAVES, None).unwrap() < break_time(DIRT, None).unwrap());
    }

    #[test]
    fn gravel_hides_flint_and_spent_lights_leave_what_didnt_burn() {
        let name = |b, r: f32| drops(b, None, || r)[0].item.def().name;
        assert_eq!((name(GRAVEL, 0.0), name(GRAVEL, 0.9)), ("flint", "gravel"));
        for (b, whole, left) in [(TORCH, "torch", "stick"), (WALL_TORCH_NZ, "torch", "stick"), (LANTERN, "lantern", "glass"), (JACK_LANTERN_S, "jack_lantern", "pumpkin")] {
            use crate::block::Burn;
            assert_eq!([Burn::Bright, Burn::Low, Burn::Out].map(|how| name(b.burning(how), 0.5)), [whole, whole, left]);
        }
        let lighter = ItemId::by_name("flint_and_steel").unwrap().tool();
        assert_eq!(break_time(STONE, lighter), break_time(STONE, None), "it digs no better than a hand");
        // The lamp of older worlds.
        assert_eq!((ItemId::saved("lamp"), BlockId::saved("lamp")), (ItemId::by_name("lantern"), Some(LANTERN)));
    }

    #[test]
    fn harvests_give_more_than_was_planted() {
        let count = |b, r: f32| drops(b, None, || r).iter().map(|s| (s.item.def().name, s.count)).collect::<Vec<_>>();
        assert_eq!(count(WHEAT_3, 0.0), [("wheat_seeds", 1), ("wheat", 1)]);
        assert_eq!(count(WHEAT_3, 0.99), [("wheat_seeds", 3), ("wheat", 1)]);
        assert_eq!(count(WHEAT_1, 0.99), [("wheat_seeds", 1)]);
        assert_eq!(count(CARROTS_3, 0.0), [("carrot", 2)]);
        assert_eq!(count(LEAVES, 0.01), [("sapling", 1), ("stick", 1)]);
        assert!(count(LEAVES, 0.5).is_empty());
        let shears = ItemId::by_name("shears").unwrap().tool();
        assert_eq!(drops(FRUIT_LEAVES, shears, || 0.0)[0].item, ItemId::by_name("fruit_leaves").unwrap());
    }
}
