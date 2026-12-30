//! Crafting recipes. Shaped recipes match anywhere in the grid (and
//! mirrored); shapeless recipes match any arrangement of their ingredients.
//! And what a furnace makes of things.

use std::sync::OnceLock;

use crate::inventory::{ItemStack, Slot};
use crate::item::ItemId;

struct RecipeDef {
    /// Rows of the pattern; spaces are empty cells. Empty for shapeless.
    pattern: &'static [&'static str],
    key: &'static [(char, &'static str)],
    /// Ingredients of a shapeless recipe.
    shapeless: &'static [&'static str],
    result: &'static str,
    count: u8,
}

const fn shaped(pattern: &'static [&'static str], key: &'static [(char, &'static str)], result: &'static str, count: u8) -> RecipeDef {
    RecipeDef { pattern, key, shapeless: &[], result, count }
}

const fn shapeless(ingredients: &'static [&'static str], result: &'static str, count: u8) -> RecipeDef {
    RecipeDef { pattern: &[], key: &[], shapeless: ingredients, result, count }
}

static RECIPES: &[RecipeDef] = &[
    shapeless(&["log"], "planks", 4),
    shapeless(&["pale_log"], "pale_planks", 4),
    shapeless(&["hardwood_log"], "hardwood_planks", 4),
    shaped(&["P", "P"], &[('P', "#planks")], "stick", 4),
    shaped(&["PP", "PP"], &[('P', "#planks")], "crafting_table", 1),
    // Tools.
    shaped(&["XXX", " S ", " S "], &[('X', "#planks"), ('S', "stick")], "wooden_pickaxe", 1),
    shaped(&["XX", "XS", " S"], &[('X', "#planks"), ('S', "stick")], "wooden_axe", 1),
    shaped(&["X", "S", "S"], &[('X', "#planks"), ('S', "stick")], "wooden_shovel", 1),
    shaped(&["XX", " S", " S"], &[('X', "#planks"), ('S', "stick")], "wooden_hoe", 1),
    shaped(&["XXX", " S ", " S "], &[('X', "cobblestone"), ('S', "stick")], "stone_pickaxe", 1),
    shaped(&["XX", "XS", " S"], &[('X', "cobblestone"), ('S', "stick")], "stone_axe", 1),
    shaped(&["X", "S", "S"], &[('X', "cobblestone"), ('S', "stick")], "stone_shovel", 1),
    shaped(&["XX", " S", " S"], &[('X', "cobblestone"), ('S', "stick")], "stone_hoe", 1),
    shaped(&["XXX", " S ", " S "], &[('X', "iron"), ('S', "stick")], "iron_pickaxe", 1),
    shaped(&["XX", "XS", " S"], &[('X', "iron"), ('S', "stick")], "iron_axe", 1),
    shaped(&["X", "S", "S"], &[('X', "iron"), ('S', "stick")], "iron_shovel", 1),
    shaped(&["XX", " S", " S"], &[('X', "iron"), ('S', "stick")], "iron_hoe", 1),
    shaped(&["XXX", " S ", " S "], &[('X', "steel"), ('S', "stick")], "steel_pickaxe", 1),
    shaped(&["XX", "XS", " S"], &[('X', "steel"), ('S', "stick")], "steel_axe", 1),
    shaped(&["X", "S", "S"], &[('X', "steel"), ('S', "stick")], "steel_shovel", 1),
    shaped(&["XX", " S", " S"], &[('X', "steel"), ('S', "stick")], "steel_hoe", 1),
    shaped(&[" I", "I "], &[('I', "iron")], "shears", 1),
    shaped(&["I I", " I "], &[('I', "iron")], "bucket", 1),
    // Light and heat.
    shaped(&["C", "S"], &[('C', "#coal"), ('S', "stick")], "torch", 4),
    shapeless(&["torch", "glass"], "lantern", 1),
    shaped(&["P", "T"], &[('P', "pumpkin"), ('T', "torch")], "jack_lantern", 1),
    // Iron strikes a spark as well as steel does.
    shapeless(&["flint", "iron"], "flint_and_steel", 1),
    shapeless(&["flint", "steel"], "flint_and_steel", 1),
    shaped(&["V", "V", "V"], &[('V', "vine")], "rope", 2),
    shaped(&["CCC", "C C", "CCC"], &[('C', "cobblestone")], "furnace", 1),
    shaped(&["PPP", "LLL", "PIP"], &[('P', "#planks"), ('L', "leather"), ('I', "iron")], "bellows", 1),
    // Keeping things, and getting about.
    shaped(&["PPP", "P P", "PPP"], &[('P', "#planks")], "chest", 1),
    shaped(&["S S", "SSS", "S S"], &[('S', "stick")], "ladder", 4),
    shaped(&["R", "R", "R"], &[('R', "reeds")], "rope", 3),
    shaped(&["R R", "PPP"], &[('R', "rope"), ('P', "#planks")], "rope_bridge", 8),
    shapeless(&["wool"], "cloth", 2),
    shaped(&["CCC", "R R"], &[('C', "cloth"), ('R', "rope")], "parachute", 1),
    shaped(&["CCC", "CIC", "RBR"], &[('C', "cloth"), ('I', "iron"), ('R', "rope"), ('B', "chest")], "balloon", 1),
    shaped(&["S", "C"], &[('S', "sulfur"), ('C', "#coal")], "powder", 4),
    shaped(&["SS ", "HSS", "H H"], &[('S', "steel"), ('H', "hardwood_log")], "cannon", 1),
    shaped(&["R R", "C C", "CCC"], &[('C', "cloth"), ('R', "rope")], "cargo_bag", 1),
    shaped(&[" G ", "CSC"], &[('G', "glass"), ('C', "copper"), ('S', "sulfur")], "beacon", 1),
    // Electric.
    shapeless(&["copper"], "wire", 4),
    shapeless(&["glass", "stick"], "insulator", 4),
    shaped(&["PSP", "SLS", "PSP"], &[('P', "#planks"), ('S', "stick"), ('L', "#log")], "water_wheel", 1),
    shaped(&["IWI", "WCW", "IWI"], &[('I', "iron"), ('W', "wire"), ('C', "copper")], "generator", 1),
    shaped(&["CSC", "SLS", "CSC"], &[('C', "cloth"), ('S', "stick"), ('L', "#log")], "windmill", 1),
    shaped(&["GGG", "QQQ", "WCW"], &[('G', "glass"), ('Q', "sky_quartz"), ('W', "wire"), ('C', "copper")], "solar_panel", 1),
    shaped(&["SCS", "EGE", "SCS"], &[('S', "steel"), ('C', "copper"), ('E', "emberstone"), ('G', "generator")], "emberstone_generator", 1),
    shaped(&["WIW", "CSC", "CIC"], &[('W', "wire"), ('I', "iron"), ('C', "copper"), ('S', "sulfur")], "small_battery", 1),
    shaped(&["RSR", "BEB", "RSR"], &[('R', "resin"), ('S', "steel"), ('B', "small_battery"), ('E', "emberstone")], "big_battery", 1),
    shapeless(&["glass", "wire", "copper"], "electric_lamp", 2),
    shapeless(&["stick", "wire", "copper"], "switch", 1),
    shapeless(&["switch", "iron", "glass"], "timer", 1),
    shapeless(&["switch", "copper", "glass"], "sensor", 1),
    shapeless(&["door", "iron", "iron", "wire", "wire"], "auto_door", 1),
    shaped(&["III"], &[('I', "copper")], "pipe", 6),
    shaped(&["IPI", "WCW", "IPI"], &[('I', "iron"), ('P', "pipe"), ('W', "wire"), ('C', "copper")], "pump", 1),
    shaped(&["SCS", "WFW", "SCS"], &[('S', "steel"), ('C', "copper"), ('W', "wire"), ('F', "furnace")], "electric_furnace", 1),
    shaped(&["I I", "WCW", "III"], &[('I', "iron"), ('W', "wire"), ('C', "copper")], "tool_charger", 1),
    // A motor is a generator the other way round.
    shaped(&["SSG", "  B"], &[('S', "steel"), ('G', "generator"), ('B', "small_battery")], "drill", 1),
    shaped(&["SSG", "S B"], &[('S', "steel"), ('G', "generator"), ('B', "small_battery")], "saw", 1),
    shaped(&["CCC", "WKW", " B "], &[('C', "copper"), ('W', "wire"), ('K', "cannon"), ('B', "small_battery")], "electric_cannon", 1),
    // The skiff.
    shaped(&["G S", "BHB", "FFF"], &[('G', "generator"), ('S', "steel"), ('B', "small_battery"), ('H', "hardwood_planks"), ('F', "floatstone")], "hover_skiff", 1),
    shaped(&["CWC", "III"], &[('C', "copper"), ('W', "wire"), ('I', "iron")], "skiff_dock", 1),
    // The lift.
    shaped(&["HFH", "SGS", "HCH"], &[('H', "hardwood_log"), ('F', "floatstone"), ('S', "steel"), ('G', "generator"), ('C', "copper")], "lift_winch", 1),
    shaped(&["S S", "HHH", "HHH"], &[('S', "steel"), ('H', "hardwood_planks")], "lift_platform", 1),
    shaped(&["WCW", "HHH"], &[('W', "wire"), ('C', "copper"), ('H', "hardwood_planks")], "lift_landing", 1),
    shaped(&["IRI"], &[('I', "iron"), ('R', "resin")], "cable", 8),
    // Building.
    shaped(&["SS", "SS"], &[('S', "stone")], "stone_bricks", 4),
    shaped(&["SS", "SS"], &[('S', "red_rock")], "red_bricks", 4),
    shaped(&["SS", "SS"], &[('S', "marble")], "marble_bricks", 4),
    shaped(&["BB", "BB"], &[('B', "brick")], "bricks", 1),
    shaped(&["RR", "RR"], &[('R', "reeds")], "thatch", 2),
    shaped(&["WW", "WW"], &[('W', "wheat")], "thatch", 2),
    shaped(&["XXX"], &[('X', "planks")], "plank_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "planks")], "plank_stairs", 8),
    shaped(&["XXX"], &[('X', "pale_planks")], "pale_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "pale_planks")], "pale_stairs", 8),
    shaped(&["XXX"], &[('X', "hardwood_planks")], "hardwood_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "hardwood_planks")], "hardwood_stairs", 8),
    shaped(&["XXX"], &[('X', "cobblestone")], "cobblestone_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "cobblestone")], "cobblestone_stairs", 8),
    shaped(&["XXX"], &[('X', "stone_bricks")], "stone_brick_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "stone_bricks")], "stone_brick_stairs", 8),
    shaped(&["XXX"], &[('X', "bricks")], "brick_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "bricks")], "brick_stairs", 8),
    shaped(&["XXX"], &[('X', "old_brick")], "old_brick_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "old_brick")], "old_brick_stairs", 8),
    shaped(&["XXX"], &[('X', "thatch")], "thatch_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "thatch")], "thatch_stairs", 8),
    shaped(&["XXX"], &[('X', "red_bricks")], "red_brick_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "red_bricks")], "red_brick_stairs", 8),
    shaped(&["XXX"], &[('X', "marble_bricks")], "marble_brick_slab", 6),
    shaped(&["X  ", "XX ", "XXX"], &[('X', "marble_bricks")], "marble_brick_stairs", 8),
    shaped(&["PP", "PP", "PP"], &[('P', "#planks")], "door", 2),
    shaped(&["PSP", "PSP"], &[('P', "#planks"), ('S', "stick")], "fence", 4),
    shaped(&["SPS", "SPS"], &[('P', "#planks"), ('S', "stick")], "gate", 1),
    // Food.
    shaped(&["WWW"], &[('W', "wheat")], "bread", 1),
];

/// Names starting with `#`: any of these will do.
fn choices(name: &'static str) -> &'static [&'static str] {
    match name {
        "#planks" => &["planks", "pale_planks", "hardwood_planks"],
        "#coal" => &["coal", "charcoal"],
        "#log" => &["log", "pale_log", "hardwood_log"],
        _ => &[],
    }
}

/// Any one of these will do.
pub type Ingredient = Vec<ItemId>;

/// A recipe resolved to item ids.
#[derive(Debug)]
pub struct Recipe {
    pub w: usize,
    pub h: usize,
    /// Row-major cells for shaped recipes.
    pub cells: Vec<Option<Ingredient>>,
    /// Sorted ingredients for shapeless recipes.
    pub ingredients: Vec<ItemId>,
    pub result: ItemStack,
}

impl Recipe {
    /// Whether it takes this.
    pub fn uses(&self, item: ItemId) -> bool {
        self.ingredients.contains(&item) || self.cells.iter().flatten().any(|c| c.contains(&item))
    }

    /// Whether somebody who has seen only these things could make it.
    pub fn within(&self, seen: impl Fn(ItemId) -> bool) -> bool {
        self.ingredients.iter().all(|i| seen(*i)) && self.cells.iter().flatten().all(|c| c.iter().any(|i| seen(*i)))
    }
}

pub fn recipes() -> &'static [Recipe] {
    static R: OnceLock<Vec<Recipe>> = OnceLock::new();
    R.get_or_init(|| {
        let item = |name: &str| ItemId::by_name(name).unwrap_or_else(|| panic!("recipe uses unknown item {name}"));
        let any = |name: &'static str| -> Ingredient {
            match choices(name) {
                [] => vec![item(name)],
                list => list.iter().map(|n| item(n)).collect(),
            }
        };
        RECIPES
            .iter()
            .map(|r| {
                let result = ItemStack::new(item(r.result), r.count);
                if r.pattern.is_empty() {
                    let mut ingredients: Vec<ItemId> = r.shapeless.iter().map(|n| item(n)).collect();
                    ingredients.sort();
                    return Recipe { w: 0, h: 0, cells: Vec::new(), ingredients, result };
                }
                let h = r.pattern.len();
                let w = r.pattern.iter().map(|row| row.len()).max().unwrap_or(0);
                let mut cells = vec![None; w * h];
                for (y, row) in r.pattern.iter().enumerate() {
                    for (x, ch) in row.chars().enumerate() {
                        if ch != ' ' {
                            let name = r.key.iter().find(|(k, _)| *k == ch).map(|(_, n)| *n).expect("pattern key");
                            cells[y * w + x] = Some(any(name));
                        }
                    }
                }
                Recipe { w, h, cells, ingredients: Vec::new(), result }
            })
            .collect()
    })
}

/// The output of a `width`-wide crafting grid, if it matches a recipe.
pub fn craft(grid: &[Slot], width: usize) -> Option<ItemStack> {
    let height = grid.len() / width.max(1);
    let item_at = |x: usize, y: usize| grid[y * width + x].map(|s| s.item);
    // Bounding box of occupied cells.
    let (mut x0, mut y0, mut x1, mut y1) = (usize::MAX, usize::MAX, 0, 0);
    let mut items: Vec<ItemId> = Vec::new();
    for y in 0..height {
        for x in 0..width {
            if let Some(i) = item_at(x, y) {
                x0 = x0.min(x);
                y0 = y0.min(y);
                x1 = x1.max(x);
                y1 = y1.max(y);
                items.push(i);
            }
        }
    }
    if items.is_empty() {
        return None;
    }
    items.sort();
    let (bw, bh) = (x1 - x0 + 1, y1 - y0 + 1);
    recipes()
        .iter()
        .find(|r| {
            if r.cells.is_empty() {
                return r.ingredients == items;
            }
            if r.w != bw || r.h != bh {
                return false;
            }
            let matches = |mirror: bool| {
                (0..bh).all(|y| {
                    (0..bw).all(|x| {
                        let rx = if mirror { bw - 1 - x } else { x };
                        match (&r.cells[y * r.w + rx], item_at(x0 + x, y0 + y)) {
                            (None, None) => true,
                            (Some(want), Some(have)) => want.contains(&have),
                            _ => false,
                        }
                    })
                })
            };
            matches(false) || matches(true)
        })
        .map(|r| r.result)
}

// ----------------------------------------------------------------------------
// The furnace
// ----------------------------------------------------------------------------

/// Seconds to smelt one thing.
pub const SMELT_SECS: f32 = 8.0;
/// Steel takes longer, and a fire kept hot.
pub const STEEL_SECS: f32 = 12.0;

/// What a furnace makes of an item.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Smelt {
    pub result: ItemId,
    pub secs: f32,
    /// Only over a fire blown hot by bellows.
    pub hot: bool,
}

/// `(from, to)`; steel is apart.
const SMELTS: &[(&str, &str)] = &[
    ("raw_iron", "iron"),
    ("iron_ore", "iron"),
    ("raw_copper", "copper"),
    ("copper_ore", "copper"),
    ("cobblestone", "stone"),
    ("sand", "glass"),
    ("red_sand", "glass"),
    ("clay", "brick"),
    ("log", "charcoal"),
    ("pale_log", "charcoal"),
    ("hardwood_log", "charcoal"),
    ("resin_log", "charcoal"),
    ("beef", "steak"),
    ("pork", "cooked_pork"),
    ("mutton", "cooked_mutton"),
    ("chicken", "cooked_chicken"),
    ("potato", "baked_potato"),
    ("egg", "fried_egg"),
];

/// Seconds each fuel burns. Coal burns hot enough for steel.
const FUELS: &[(&str, f32)] = &[
    ("coal", 80.0),
    ("charcoal", 64.0),
    ("log", 16.0),
    ("pale_log", 16.0),
    ("hardwood_log", 24.0),
    ("resin_log", 24.0),
    ("planks", 6.0),
    ("pale_planks", 6.0),
    ("hardwood_planks", 8.0),
    ("stick", 3.0),
    ("thatch", 3.0),
    ("ladder", 4.0),
    ("fence", 4.0),
];

pub fn smelt(item: ItemId) -> Option<Smelt> {
    static T: OnceLock<Vec<Option<Smelt>>> = OnceLock::new();
    T.get_or_init(|| {
        let id = |n: &str| ItemId::by_name(n).unwrap_or_else(|| panic!("smelting uses unknown item {n}"));
        let mut t = vec![None; ItemId::COUNT];
        for (from, to) in SMELTS {
            t[id(from).0 as usize] = Some(Smelt { result: id(to), secs: SMELT_SECS, hot: false });
        }
        t[id("iron").0 as usize] = Some(Smelt { result: id("steel"), secs: STEEL_SECS, hot: true });
        t
    })
    .get(item.0 as usize)
    .copied()
    .flatten()
}

/// Seconds an item burns in a furnace.
pub fn fuel(item: ItemId) -> Option<f32> {
    static T: OnceLock<Vec<Option<f32>>> = OnceLock::new();
    T.get_or_init(|| ItemId::all().map(|i| FUELS.iter().find(|(n, _)| *n == i.def().name).map(|(_, s)| *s)).collect())
        .get(item.0 as usize)
        .copied()
        .flatten()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn grid(width: usize, cells: &[&str]) -> Vec<Slot> {
        let mut g = vec![None; width * width];
        for (i, name) in cells.iter().enumerate() {
            if !name.is_empty() {
                g[i] = Some(ItemStack::new(ItemId::by_name(name).unwrap(), 1));
            }
        }
        g
    }

    fn name(s: Option<ItemStack>) -> Option<(&'static str, u8)> {
        s.map(|s| (s.item.def().name, s.count))
    }

    #[test]
    fn shapeless_and_shaped_match_anywhere() {
        assert_eq!(name(craft(&grid(2, &["", "", "", "log"]), 2)), Some(("planks", 4)));
        assert_eq!(name(craft(&grid(3, &["", "", "", "", "log", "", "", "", ""]), 3)), Some(("planks", 4)));
        assert_eq!(name(craft(&grid(2, &["", "planks", "", "planks"]), 2)), Some(("stick", 4)));
        assert_eq!(name(craft(&grid(2, &["planks", "planks", "planks", "planks"]), 2)), Some(("crafting_table", 1)));
        // Extra items break the match.
        assert_eq!(craft(&grid(2, &["log", "log", "", ""]), 2), None);
        assert_eq!(craft(&grid(2, &[]), 2), None);
    }

    #[test]
    fn tools_need_the_big_grid_and_mirror() {
        let pick = ["planks", "planks", "planks", "", "stick", "", "", "stick", ""];
        assert_eq!(name(craft(&grid(3, &pick), 3)), Some(("wooden_pickaxe", 1)));
        let axe = ["cobblestone", "cobblestone", "", "cobblestone", "stick", "", "", "stick", ""];
        assert_eq!(name(craft(&grid(3, &axe), 3)), Some(("stone_axe", 1)));
        let mirrored = ["", "cobblestone", "cobblestone", "", "stick", "cobblestone", "", "stick", ""];
        assert_eq!(name(craft(&grid(3, &mirrored), 3)), Some(("stone_axe", 1)));
        let shovel = ["", "planks", "", "", "stick", "", "", "stick", ""];
        assert_eq!(name(craft(&grid(3, &shovel), 3)), Some(("wooden_shovel", 1)));
    }

    #[test]
    fn any_planks_do_and_every_age_leads_to_the_next() {
        assert_eq!(name(craft(&grid(2, &["pale_planks", "planks", "hardwood_planks", "planks"]), 2)), Some(("crafting_table", 1)));
        assert_eq!(name(craft(&grid(2, &["charcoal", "", "stick", ""]), 2)), Some(("torch", 4)));
        // Everything that can be made or found, starting from bare hands.
        let mut have: Vec<ItemId> = Vec::new();
        for b in crate::BlockId::all().filter(|b| b.def().hardness >= 0.0) {
            let easy = !b.def().needs_tool;
            have.extend(crate::item::drop_for(b, None).filter(|_| easy && !matches!(b.def().name, "wool" | "tilled_soil")));
        }
        for n in ["cobblestone", "raw_iron", "raw_copper", "sulfur", "leather", "wool", "wheat", "flint", "floatstone", "resin", "emberstone", "sky_quartz"] {
            have.push(ItemId::by_name(n).unwrap());
        }
        for i in have.clone() {
            have.extend(smelt(i).filter(|s| !s.hot).map(|s| s.result));
        }
        let steel = smelt(ItemId::by_name("iron").unwrap()).unwrap();
        assert!(steel.hot && steel.result.def().name == "steel");
        have.push(steel.result);
        for _ in 0..4 {
            for r in recipes() {
                if r.within(|i| have.contains(&i)) && !have.contains(&r.result.item) {
                    have.push(r.result.item);
                }
            }
        }
        for want in ["steel_pickaxe", "parachute", "balloon", "cannon", "powder", "cargo_bag", "beacon", "lift_platform", "lift_landing", "cable", "bucket", "bellows", "rope_bridge", "door", "gate", "lantern", "flint_and_steel", "brick_stairs", "bread"] {
            assert!(have.contains(&ItemId::by_name(want).unwrap()), "no way to make {want}");
        }
        for r in crate::power::RATINGS {
            assert!(have.contains(&ItemId::by_name(r.name).unwrap()), "no way to make {}", r.name);
        }
        assert!(!have.contains(&ItemId::by_name("spring").unwrap()), "springs are for creative builders");
    }

    #[test]
    fn furnaces_know_their_fuels() {
        let id = |n: &str| ItemId::by_name(n).unwrap();
        assert!(fuel(id("coal")) > fuel(id("log")) && fuel(id("stone")).is_none());
        assert_eq!(smelt(id("clay")).unwrap().result, id("brick"));
        assert!(smelt(id("steel")).is_none());
    }
}
