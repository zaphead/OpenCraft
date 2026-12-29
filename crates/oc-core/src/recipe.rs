//! Crafting recipes. Shaped recipes match anywhere in the grid (and
//! mirrored); shapeless recipes match any arrangement of their ingredients.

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
    shaped(&["P", "P"], &[('P', "planks")], "stick", 4),
    shaped(&["PP", "PP"], &[('P', "planks")], "crafting_table", 1),
    shaped(&["XXX", " S ", " S "], &[('X', "planks"), ('S', "stick")], "wooden_pickaxe", 1),
    shaped(&["XX", "XS", " S"], &[('X', "planks"), ('S', "stick")], "wooden_axe", 1),
    shaped(&["X", "S", "S"], &[('X', "planks"), ('S', "stick")], "wooden_shovel", 1),
    shaped(&["XXX", " S ", " S "], &[('X', "cobblestone"), ('S', "stick")], "stone_pickaxe", 1),
    shaped(&["XX", "XS", " S"], &[('X', "cobblestone"), ('S', "stick")], "stone_axe", 1),
    shaped(&["X", "S", "S"], &[('X', "cobblestone"), ('S', "stick")], "stone_shovel", 1),
    shaped(&["C", "S"], &[('C', "coal"), ('S', "stick")], "torch", 4),
    // The water world's own way to the same tools.
    shapeless(&["driftwood"], "stick", 4),
    shaped(&["DD", "DD"], &[('D', "driftwood")], "crafting_table", 1),
    shapeless(&["mangrove_log"], "planks", 4),
    shapeless(&["hardwood_log"], "hardwood_planks", 4),
    shaped(&["XXX", " S ", " S "], &[('X', "black_stone"), ('S', "stick")], "stone_pickaxe", 1),
    shaped(&["XX", "XS", " S"], &[('X', "black_stone"), ('S', "stick")], "stone_axe", 1),
    shaped(&["X", "S", "S"], &[('X', "black_stone"), ('S', "stick")], "stone_shovel", 1),
    shaped(&["XXX", " S ", " S "], &[('X', "driftwood"), ('S', "stick")], "wooden_pickaxe", 1),
    shaped(&["R", "S"], &[('R', "resin"), ('S', "stick")], "torch", 4),
    shapeless(&["pale_log"], "planks", 4),
    // Building.
    shaped(&["XXX"], &[('X', "thatch")], "thatch_slab", 6),
    shaped(&["XXX"], &[('X', "planks")], "plank_slab", 6),
    shaped(&["XXX"], &[('X', "hardwood_planks")], "hardwood_slab", 6),
    shaped(&["XXX"], &[('X', "cobblestone")], "cobblestone_slab", 6),
    shaped(&["XXX"], &[('X', "old_brick")], "old_brick_slab", 6),
    shapeless(&["torch", "glass"], "lantern", 1),
    shaped(&["RR", "RR"], &[('R', "reeds")], "thatch", 2),
    shaped(&["R", "R", "R"], &[('R', "reeds")], "rope", 2),
    shapeless(&["sand", "coal"], "glass", 1),
    shapeless(&["sand", "resin"], "glass", 1),
    shaped(&["CC", "CC"], &[('C', "clay")], "bricks", 4),
    shaped(&["MM", "MS"], &[('M', "mud"), ('S', "shell_rock")], "bricks", 3),
    shaped(&["CC", "SR"], &[('C', "clay"), ('S', "shell_rock"), ('R', "resin")], "sealed_bricks", 4),
    shaped(&["MM", "SR"], &[('M', "mud"), ('S', "shell_rock"), ('R', "resin")], "sealed_bricks", 3),
    shapeless(&["planks", "planks", "resin"], "sealed_planks", 2),
    shaped(&["PPP", "P P", "PPP"], &[('P', "planks")], "chest", 1),
    shaped(&["DDD", "D D", "DDD"], &[('D', "driftwood")], "chest", 1),
    // Machine parts: each one step from raw materials.
    shaped(&["L", "L"], &[('L', "log")], "shaft", 4),
    shaped(&["L", "L"], &[('L', "mangrove_log")], "shaft", 4),
    shaped(&[" L ", "L L", " L "], &[('L', "log")], "gear", 2),
    shaped(&[" L ", "L L", " L "], &[('L', "mangrove_log")], "gear", 2),
    shaped(&["I", "L"], &[('I', "iron"), ('L', "log")], "crank", 1),
    shaped(&["I", "L"], &[('I', "copper"), ('L', "mangrove_log")], "crank", 1),
    shaped(&["LLL", "L L", "LLL"], &[('L', "log")], "water_wheel", 1),
    shaped(&["LLL", "L L", "LLL"], &[('L', "mangrove_log")], "water_wheel", 1),
    shaped(&[" C ", "CCC", " C "], &[('C', "copper")], "blades", 1),
    shaped(&[" C ", "CLC", " C "], &[('C', "copper"), ('L', "lodestone")], "motor_generator", 1),
    shapeless(&["copper", "resin"], "wire", 6),
    shaped(&["CR", "CR"], &[('C', "copper"), ('R', "resin")], "switch", 2),
    shaped(&["CCC", "   ", "CCC"], &[('C', "copper")], "pipe", 6),
    shaped(&["CCC", " C ", "CCC"], &[('C', "copper")], "valve", 2),
    shapeless(&["driftwood", "resin"], "float", 1),
    shapeless(&["glass", "copper"], "electric_lamp", 2),
];

/// A recipe resolved to item ids.
struct Recipe {
    w: usize,
    h: usize,
    /// Row-major cells for shaped recipes.
    cells: Vec<Option<ItemId>>,
    /// Sorted ingredients for shapeless recipes.
    ingredients: Vec<ItemId>,
    result: ItemStack,
}

fn recipes() -> &'static [Recipe] {
    static R: OnceLock<Vec<Recipe>> = OnceLock::new();
    R.get_or_init(|| {
        let item = |name: &str| ItemId::by_name(name).unwrap_or_else(|| panic!("recipe uses unknown item {name}"));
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
                            cells[y * w + x] = Some(item(name));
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
                        r.cells[y * r.w + rx] == item_at(x0 + x, y0 + y)
                    })
                })
            };
            matches(false) || matches(true)
        })
        .map(|r| r.result)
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
}
