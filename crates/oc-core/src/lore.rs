//! What the field guide and the tooltips say: what a thing is for, where it
//! comes from, how it's made and what it makes. Everything that can be worked
//! out from the recipes is; the rest is written here.

use crate::ItemId;
use crate::block::ToolKind;
use crate::item::ItemKind;
use crate::power::{self, Role};
use crate::recipe::{self, Recipe};

/// (item, where it's found, what it's for). Either may be empty: then it's
/// worked out, or there's nothing to add.
const LORE: &[(&str, &str, &str)] = &[
    // Ground.
    ("grass", "Covers most islands. Dug up, it's only dirt.", "Spreads over dirt in the light."),
    ("dirt", "Under the grass of most islands.", "Till it with a hoe near water to farm. A heap stands 3 high at most."),
    ("sand", "Shores, and the beds of ponds and rivers.", "Smelts into glass. Won't stand higher than 1."),
    ("gravel", "Paths, river beds and the undersides of islands.", "Hides flint: dig enough and you'll find some."),
    ("clay", "Pale patches under ponds and rivers.", "Smelts into bricks."),
    ("snow", "The heights of Frostpeaks.", "Building. Piles up like earth."),
    ("stone", "Under the dirt everywhere, but it breaks into cobblestone. Smelt that to have it whole.", "Building, and stone bricks."),
    ("cobblestone", "Dig stone with any pickaxe.", "Stone tools, furnaces and rough walls."),
    ("mossy_stone", "Steep banks, springs, boulders and old ruins.", "Building."),
    ("deepstone", "Deep under the stony world, far below.", "Building. The strongest stone there is."),
    ("floatstone", "The pale rock that keeps islands up. Takes an iron pickaxe.", "Building. It needs nothing to hold it up."),
    ("dry_rock", "The stony world, far below.", "Building."),
    ("cracked_earth", "The dust plains of the stony world, far below.", "Building."),
    ("rusty_rock", "Round iron ore. A rusty patch on the ground has iron right under it.", "Building."),
    ("green_rock", "Round copper ore. Green streaks down a cliff lead up to it.", "Building."),
    ("sulfur_crust", "The yellow ground round steam vents, in the stony world.", "Dig it for sulfur."),
    ("steam_vent", "The mouths of cones in the stony world. The steam shows from far off.", "For creative builders."),
    ("coal_ore", "Dark specks in rock, in cliffs and caves.", "Dig it for coal."),
    ("iron_ore", "A little under rusty patches on the islands, and far more in the stony world below.", "Dig it for raw iron."),
    ("copper_ore", "High in the stained terraces of the stony world, above the green streaks.", "Dig it for raw copper."),
    ("emberstone", "The walls of the deep cracks. They glow at night. Takes a steel pickaxe.", "Hot for good. It feeds a generator, and big batteries are made with it."),
    ("spring", "", "Wells up water without end. For creative builders."),
    ("azure_crystal", "Glows blue in deep caves.", "A cool light that never burns out."),
    ("rose_crystal", "Glows pink in deep caves.", "A soft light that never burns out."),
    ("verdant_crystal", "Glows green in deep caves.", "A green light that never burns out."),
    ("leaf_litter", "The floor of the Amberwood. Dug up, it's dirt.", "Building."),
    ("spore_turf", "The ground of the Toadstool Isles. Dug up, it's dirt.", "Building."),
    ("red_sand", "The floors of the Red Mesa's canyons.", "Smelts into glass."),
    ("red_rock", "The tables and arches of the Red Mesa.", "Building, and red rock bricks."),
    ("ochre_rock", "The yellow bands of the Red Mesa.", "Building."),
    ("ice", "The frozen ponds and caves of Frostpeaks.", "Building. Light comes through it."),
    ("marble", "The white pillars of the Crystal Spires.", "Building, and marble bricks."),
    ("sky_quartz", "The points that hang under the Crystal Spires, and geodes.", "Solar panels."),
    ("dawn_quartz", "The points that hang under the Crystal Spires, and geodes.", "Building."),
    ("cloud", "Cloud Isle, higher than anything else.", "Building. It floats, and breaks any fall."),
    ("rose_cloud", "The pink parts of Cloud Isle.", "Building. It floats, and breaks any fall."),
    ("dusk_cloud", "The violet parts of Cloud Isle.", "Building. It floats, and breaks any fall."),
    // Growing things.
    ("log", "Most trees. Bare hands will do.", "Planks. Burns in a furnace, or smelts into charcoal."),
    ("pale_log", "Blossom trees, and slim ones with pale bark.", "Pale planks. Burns in a furnace, or smelts into charcoal."),
    ("hardwood_log", "The big old trees of the Wildwood.", "Hardwood planks, which reach twice as far as others."),
    ("resin_log", "Trunks of the Amberwood's broad trees.", "Use it to take the resin. More gathers in time."),
    ("mushroom_stem", "The giant mushrooms of the Toadstool Isles.", "Building."),
    ("red_cap", "The giant mushrooms of the Toadstool Isles.", "Throws you back up when you land on it."),
    ("violet_cap", "The giant mushrooms of the Toadstool Isles.", "Throws you back up when you land on it."),
    ("glowcap", "Under giant mushroom caps, and in the caves of the Toadstool Isles.", "Building."),
    ("lily_pad", "Still ponds.", "Lies on water."),
    ("reeds", "The banks of ponds and rivers.", "Rope and thatch."),
    ("vine", "Hanging from trees, cliffs and islets.", "Climb it, or make rope of it."),
    ("cactus", "The Red Mesa.", "Grows on sand."),
    ("pumpkin", "The Amberwood.", "Carve it round a torch for a lantern."),
    ("tall_grass", "Meadows. It can't be picked.", "Breaking it may leave seeds, a carrot or a potato."),
    ("fern", "Woods. It can't be picked.", "Breaking it may leave seeds, a carrot or a potato."),
    ("glowshroom", "Damp caves and the Toadstool Isles. Giant snails leave them too.", "A faint light. Giant snails love them."),
    ("toadstool", "The Toadstool Isles, the Wildwood and the Amberwood.", "Giant snails eat them."),
    ("prism_shard", "The Crystal Spires.", "A faint violet light that never burns out."),
    ("starflower", "Cloud Isle.", "Grows on cloud as well as soil."),
    ("frostbell", "Frostpeaks, on the snow.", ""),
    ("dry_shrub", "The Red Mesa. It can't be picked.", ""),
    // Building.
    ("old_brick", "Ruins, and the old mill and lighthouse at home.", "Building. Nobody knows how to make it any more."),
    ("wool", "Shear a sheep, or be less kind. Shorn sheep grow it back.", "Cloth. Soft to build with."),
    ("glass", "", "Windows and lanterns."),
    ("thatch", "", "Roofs. Light, but it holds nothing up and lets water through."),
    ("door", "", "Opens and shuts. Keeps the water out while it's shut."),
    ("fence", "", "Too high for animals, or for you, to jump."),
    ("gate", "", "A way through a fence."),
    ("ladder", "", "Goes up walls, and stands or hangs in the open. Use it on the last one to add another, up or down."),
    ("rope", "", "Hangs down from any block, and you can climb it. Use it on the last one to add more."),
    ("rope_bridge", "", "Lays itself out from an edge, one piece after another, over any gap."),
    ("torch", "", "Light, on the floor or a wall."),
    ("lantern", "", "A steadier, brighter light than a torch, and it lasts four times as long."),
    ("jack_lantern", "", "A torch in a pumpkin. It lasts twice as long as a bare one."),
    ("crafting_table", "", "Makes things that take up to 3 by 3."),
    ("furnace", "", "Smelts ore, sand and clay, and cooks. A bellows beside it makes it hot enough for steel."),
    ("bellows", "", "Put it right beside a furnace that burns coal, and pump it: hot enough, iron turns to steel."),
    ("chest", "", "Keeps things safe at home. Holds 27 stacks."),
    ("water_wheel", "The old mill at home still has one.", "Turns in running water, and turns a generator through a line of logs. Set wheels 4 apart."),
    ("windmill", "", "Turns a generator as a water wheel does. The higher up, the better. Clear 4 blocks round it."),
    ("wire", "", "Carries electricity. Lay it on any face of a block, or hang it between insulators."),
    ("insulator", "", "Holds up hung wire. Use wire on one, then on another within 32 blocks. Goes on fences too."),
    ("generator", "", "Put it at the end of an axle of logs, with a water wheel or windmill at the other, and wire it up."),
    ("solar_panel", "", "Put it under the open sky, and run a wire to its foot. Panels side by side are joined. Rain leaves a quarter."),
    ("emberstone_generator", "", "Use emberstone on it. It burns only for what the grid still needs, and never for batteries."),
    ("small_battery", "", "Takes up power that's left over, and gives it back when it's short. Batteries that touch are joined."),
    ("big_battery", "", "Ten small ones in one, and quick enough for a lift at full speed. Joins any battery it touches."),
    ("electric_lamp", "", "A steady, clear light. Crops grow by it."),
    ("switch", "", "Goes in a line of wire. Off, it cuts everything beyond it."),
    ("timer", "", "A switch that keeps hours. Use it to choose night, day or evening."),
    ("sensor", "", "A switch that's on while somebody is within 5 blocks."),
    ("auto_door", "", "Opens for whoever comes near, if it's wired up. By hand otherwise."),
    ("pump", "", "Takes in the water that touches it and sends it down its pipes, uphill if need be."),
    ("pipe", "", "Leads water from a pump. It pours out wherever a pipe ends."),
    ("electric_furnace", "", "Smelts as well as a blown fire, steel too, with no fuel at all. It draws 150 W."),
    ("skiff_dock", "", "Run a wire to it, and set a hover skiff down on it to charge."),
    ("tool_charger", "", "Use a drill or a saw on it to put it in, and use it again to take it out."),
    ("lift_winch", "", "Hang a platform under it and put cable in. Needs a clear shaft 3 by 3, and up to 1 kW."),
    ("lift_landing", "", "Set it in the ground right below the winch. The lift stops on it, and comes when it's used."),
    ("beacon", "", "Set one where you mean to land. Look its way from a cannon, and the cannon aims at it by itself."),
    ("tilled_soil", "Use a hoe on dirt or grass.", "Seeds go in it. Near water it stays damp, and things grow faster."),
    // Materials.
    ("stick", "Often falls from trees with the leaves.", "Handles, ladders and torches."),
    ("coal", "Dark specks in rock. Any pickaxe will do.", "The best fuel. Torches, and steel."),
    ("charcoal", "", "Does all that coal does, though it burns out sooner."),
    ("flint", "Turns up now and then when you dig gravel.", "Struck on iron or steel, it makes a spark."),
    ("raw_iron", "From iron ore, dug with a stone pickaxe or better.", "Smelt it into iron."),
    ("iron", "", "Tools, buckets, bellows, and steel."),
    ("steel", "Leave iron in a furnace that burns coal, and keep pumping a bellows beside it. Or use an electric furnace.", "The best tools there are."),
    ("raw_copper", "From copper ore, dug with a stone pickaxe or better.", "Smelt it into copper."),
    ("copper", "", "Soft and red. Wire, and everything electric."),
    ("sulfur", "Dig the yellow crust round steam vents.", "Burns fiercely. Half of what goes into powder."),
    ("powder", "", "A cannon takes a piece for every ten percent of its power."),
    ("resin", "Use the oozing trunks of the Amberwood's broad trees. It gathers again in time.", "Sticky, and it keeps the wet out. Cable for a lift, and big batteries."),
    ("cable", "", "Use it on a lift's winch. Each piece lets the platform 16 blocks further down."),
    ("leather", "Cows, goats and foxes.", "Bellows."),
    ("cloth", "", "Parachutes, balloons and cargo bags."),
    ("brick", "", "Four make a block of bricks."),
    // Food, and what it grows from.
    ("wheat_seeds", "Break tall grass. Ripe wheat gives more.", "Grows into wheat on tilled soil. Chickens eat it."),
    ("wheat", "Grow it from seeds, and cut it when it's golden.", "Bread and thatch. Cows, sheep and goats follow it."),
    ("carrot", "Sometimes in tall grass. Plant one to grow more.", "Grows on tilled soil. Pigs eat it."),
    ("potato", "Sometimes in tall grass. Plant one to grow more.", "Grows on tilled soil, and is better baked."),
    ("fruit", "Break the leaves that have fruit in them.", "Pigs and foxes eat it."),
    ("beef", "Cows.", "Cook it first."),
    ("pork", "Pigs.", "Cook it first."),
    ("mutton", "Sheep and goats.", "Cook it first."),
    ("chicken", "Chickens.", "Cook it first."),
    ("egg", "Chickens lay them now and then.", "Fry it."),
    // Tools.
    ("drill", "", "Digs stone and earth faster than steel, 500 blocks to a charge. Fill it in a tool charger."),
    ("saw", "", "Cuts wood faster than steel, 500 blocks to a charge. Fill it in a tool charger."),
    ("shears", "", "Take a sheep's wool without hurting it, and leaves whole."),
    ("flint_and_steel", "", "Use it on a torch or lantern that is dim or out, and it burns like new."),
    ("parachute", "", "Jump in the air to open it, from any height. It lands you gently, and rising air lifts it."),
    ("balloon", "", "Set it down in the open and climb in. It goes up on a coal fire, and drifts with the wind."),
    ("cannon", "", "Fires you or a bag of cargo up to the islands. Load it with powder. Hung under a block, it shoots down."),
    ("hover_skiff", "", "Hovers over land and water, and flies between islands. Seats two. Charge it on a dock."),
    ("electric_cannon", "", "A cannon that needs no powder, only a wire up to it. It charges in 20 seconds."),
    ("cargo_bag", "", "Load it into a cannon. It holds 27 stacks, and comes down by a parachute of its own."),
    ("lift_platform", "", "Use it on a winch to hang it there. It carries whatever stands on it, up and down."),
    ("bucket", "", "Scoops up a block's worth of water."),
    ("water_bucket", "Use a bucket on water.", "Pours out a block's worth of water."),
];

fn written(item: ItemId) -> Option<&'static (&'static str, &'static str, &'static str)> {
    let name = item.def().name;
    LORE.iter().find(|l| l.0 == name)
}

/// What something is for, in a sentence or two.
pub fn about(item: ItemId) -> String {
    if let Some(l) = written(item).filter(|l| !l.2.is_empty()) {
        return l.2.into();
    }
    if let Some(t) = item.tool() {
        let does = match t.kind {
            ToolKind::Pickaxe => "Digs stone and ore.",
            ToolKind::Axe => "Cuts wood.",
            ToolKind::Shovel => "Digs earth, sand and gravel.",
            ToolKind::Hoe => "Tills dirt near water for farming.",
            _ => "",
        };
        let more = match (t.kind, t.tier) {
            (ToolKind::Pickaxe, 1) => " Too soft for iron or copper ore.",
            (ToolKind::Pickaxe, 2) => " Hard enough for iron and copper ore.",
            (ToolKind::Pickaxe, 3) => " Hard enough for floatstone.",
            (ToolKind::Pickaxe, _) => " Nothing is too hard for it.",
            _ => "",
        };
        return format!("{does}{more}");
    }
    if item.food().is_some() {
        return "Eat it when you're hungry.".into();
    }
    match item.block() {
        Some(b) if b.is_sapling() => "Plant it, and it grows into a tree.".into(),
        Some(b) if b.is_leaves() => "Decoration.".into(),
        Some(b) if b.is_stairs() => "Steps, and roofs.".into(),
        Some(b) if b.is_slab() => "Half a block. Two make a whole one.".into(),
        Some(b) if b.def().shape == crate::block::Shape::Cross => "Decoration.".into(),
        Some(_) => "Building.".into(),
        None => String::new(),
    }
}

/// Where something turns up, unless it can only be made.
pub fn found(item: ItemId) -> Option<&'static str> {
    if let Some(l) = written(item).filter(|l| !l.1.is_empty()) {
        return Some(l.1);
    }
    let b = item.block()?;
    if b.is_sapling() {
        Some("Falls from its own kind of tree now and then, with the leaves.")
    } else if b.is_leaves() {
        Some("Cut with shears. By hand there's nothing left.")
    } else if b.def().shape == crate::block::Shape::Cross {
        Some("Grows wild.")
    } else {
        None
    }
}

/// Minutes a light burns once it's up.
pub fn burns(item: ItemId) -> Option<u32> {
    Some(item.block()?.burn_secs()? / 60)
}

/// What something electric makes, draws or holds.
pub fn electric(item: ItemId) -> Option<String> {
    let r = power::rating(item.def().name)?;
    let watts = power::watts(r.watts);
    Some(match r.role {
        Role::Source => format!("Makes up to {watts} from {}", r.runs_on),
        Role::Fuel => format!("Makes up to {watts}, and {} out of each piece of {}", power::watt_hours(r.capacity), r.runs_on),
        Role::Device if r.capacity > 0.0 => format!("Draws {watts} while {}, and holds {}", r.draws_when, power::watt_hours(r.capacity)),
        Role::Device => format!("Draws {watts} while {}", r.draws_when),
        Role::Battery => format!("Holds {}, {} in or out", power::watt_hours(r.capacity), power::watts(r.most)),
        Role::Vehicle => format!("Holds {}, for {:.0} blocks on the level", power::watt_hours(r.capacity), crate::skiff::range(r.capacity)),
        Role::Tool => format!("Holds {}", power::watt_hours(r.capacity)),
    })
}

/// One way to come by something.
#[derive(Clone, Copy, Debug)]
pub enum Way {
    Craft(&'static Recipe),
    /// In a furnace; `hot` if only over a fire blown by a bellows.
    Smelt { from: ItemId, hot: bool },
}

impl Way {
    /// Whether somebody who has seen only these things could go about it.
    pub fn within(&self, seen: impl Fn(ItemId) -> bool) -> bool {
        match self {
            Way::Craft(r) => r.within(seen),
            Way::Smelt { from, .. } => seen(*from),
        }
    }
}

/// Every way to make something.
pub fn ways(item: ItemId) -> Vec<Way> {
    let crafts = recipe::recipes().iter().filter(|r| r.result.item == item).map(Way::Craft);
    // Ore broken up, as it comes from the rock, before ore cut whole.
    let mut from: Vec<ItemId> = ItemId::all().collect();
    from.sort_by_key(|i| i.def().kind == ItemKind::Block);
    let smelts = from.into_iter().filter_map(|from| recipe::smelt(from).filter(|s| s.result == item).map(|s| Way::Smelt { from, hot: s.hot }));
    crafts.chain(smelts).collect()
}

/// Everything it goes into.
pub fn makes(item: ItemId) -> Vec<ItemId> {
    let mut out: Vec<ItemId> = recipe::smelt(item).map(|s| s.result).into_iter().collect();
    out.extend(recipe::recipes().iter().filter(|r| r.uses(item)).map(|r| r.result.item));
    let mut seen = Vec::new();
    out.retain(|i| !seen.contains(i) && { seen.push(*i); true });
    out
}

/// Things that belong only to creative builders.
pub fn is_creative(item: ItemId) -> bool {
    item.def().kind == ItemKind::Block && item.block().is_some_and(|b| matches!(b, crate::blocks::SPRING | crate::blocks::STEAM_VENT))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: &str) -> ItemId {
        ItemId::by_name(n).unwrap_or_else(|| panic!("no item {n}"))
    }

    #[test]
    fn everything_is_explained() {
        for l in LORE {
            id(l.0);
        }
        for i in ItemId::all() {
            let name = i.def().name;
            assert!(LORE.iter().filter(|l| l.0 == name).count() <= 1, "{name} is there twice");
            assert!(!about(i).is_empty(), "what is {name} for?");
            assert!(found(i).is_some() || !ways(i).is_empty() || is_creative(i), "where is {name} from?");
            for text in [about(i), found(i).unwrap_or_default().to_string(), electric(i).unwrap_or_default()] {
                assert!(text.is_ascii() && text.len() < 120, "{name}: the font has only ASCII, and room for little: {text}");
            }
        }
    }

    #[test]
    fn one_thing_leads_to_the_next_as_far_as_steel() {
        let has = |list: Vec<ItemId>, n: &str| list.contains(&id(n));
        assert!(has(makes(id("raw_iron")), "iron") && has(makes(id("iron")), "steel") && has(makes(id("iron")), "bellows"));
        assert!(matches!(ways(id("steel"))[..], [Way::Smelt { hot: true, .. }]));
        assert!(found(id("steel")).unwrap().contains("bellows"));
        // Any planks will do for a chest, and rope can be made two ways.
        assert!(has(makes(id("hardwood_planks")), "chest"));
        assert_eq!(ways(id("rope")).len(), 2);
        let seen = [id("iron"), id("flint")];
        assert!(ways(id("flint_and_steel")).iter().any(|w| w.within(|i| seen.contains(&i))));
        assert_eq!((burns(id("torch")), burns(id("lantern")), burns(id("stone"))), (Some(10), Some(40), None));
    }
}
