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
    ("grass", "Covers most islands. Drops dirt.", "Spreads to nearby dirt in the light."),
    ("dirt", "Just under the grass.", "Use a hoe on it to start a farm. Stacks up to 3 high before it slides."),
    ("sand", "Beaches, ponds and riverbeds.", "Smelt it into glass. It slides instead of stacking."),
    ("gravel", "Paths, riverbeds and the undersides of islands.", "Sometimes drops flint."),
    ("clay", "Pale patches at the bottom of ponds and rivers.", "Smelt it into bricks."),
    ("snow", "The top of Frostpeaks.", "A soft building block. Slides like dirt."),
    ("stone", "Under the dirt. Drops cobblestone, which you can smelt back into stone.", "For building, and for stone bricks."),
    ("cobblestone", "Mine stone with any pickaxe.", "For stone tools, furnaces and walls."),
    ("mossy_stone", "Steep banks, springs, boulders and old ruins.", "A building block."),
    ("deepstone", "Deep underground in the stony world below.", "The toughest building stone."),
    ("floatstone", "The pale rock that holds islands up. Needs an iron pickaxe.", "A building block that floats on its own."),
    ("dry_rock", "The stony world below the islands.", "A building block."),
    ("cracked_earth", "The dust plains of the stony world.", "A building block."),
    ("rusty_rock", "Around iron ore. A rusty patch on the ground means there's iron right below.", "A building block."),
    ("green_rock", "Around copper ore. Follow green streaks up a cliff to find it.", "A building block."),
    ("sulfur_crust", "The yellow ground around steam vents in the stony world.", "Dig it up for sulfur."),
    ("steam_vent", "On top of cones in the stony world. Look for the steam.", "Blows steam. Creative only."),
    ("coal_ore", "Dark specks in cliffs and caves.", "Mine it for coal."),
    ("iron_ore", "Under rusty patches on the islands. There's a lot more in the stony world.", "Mine it for raw iron."),
    ("copper_ore", "High on the cliffs of the stony world, above the green streaks.", "Mine it for raw copper."),
    ("emberstone", "Walls of the deepest cracks, where it glows at night. Needs a steel pickaxe.", "Stays hot forever. Powers generators and goes into big batteries."),
    ("spring", "", "Pours out water forever. Creative only."),
    ("azure_crystal", "Deep caves, where it glows blue.", "A blue light that never burns out."),
    ("rose_crystal", "Deep caves, where it glows pink.", "A pink light that never burns out."),
    ("verdant_crystal", "Deep caves, where it glows green.", "A green light that never burns out."),
    ("leaf_litter", "Covers the ground in the Amberwood. Drops dirt.", "A building block."),
    ("spore_turf", "Covers the ground in the Toadstool Isles. Drops dirt.", "A building block."),
    ("red_sand", "Canyon floors in the Red Mesa.", "Smelt it into glass."),
    ("red_rock", "The cliffs and arches of the Red Mesa.", "For building, and for red rock bricks."),
    ("ochre_rock", "The yellow bands in the Red Mesa.", "A building block."),
    ("ice", "Frozen ponds and caves in Frostpeaks.", "A building block that lets light through."),
    ("marble", "The white pillars of the Crystal Spires.", "For building, and for marble bricks."),
    ("sky_quartz", "Hangs under the Crystal Spires. Also in geodes.", "Used to make solar panels."),
    ("dawn_quartz", "Hangs under the Crystal Spires. Also in geodes.", "A building block."),
    ("cloud", "Cloud Isle, the highest island there is.", "Floats on its own and breaks any fall."),
    ("rose_cloud", "The pink parts of Cloud Isle.", "Floats on its own and breaks any fall."),
    ("dusk_cloud", "The violet parts of Cloud Isle.", "Floats on its own and breaks any fall."),
    // Growing things.
    ("log", "Most trees. You can chop it by hand.", "Craft it into planks, burn it, or smelt it into charcoal."),
    ("pale_log", "Blossom trees and slim, pale trees.", "Craft it into planks, burn it, or smelt it into charcoal."),
    ("hardwood_log", "The big old trees in the Wildwood.", "Makes hardwood planks, which reach twice as far without support."),
    ("resin_log", "The trunks of the big Amberwood trees.", "Use it to collect resin. More builds up over time."),
    ("mushroom_stem", "Giant mushrooms in the Toadstool Isles.", "A building block."),
    ("red_cap", "Giant mushrooms in the Toadstool Isles.", "Bouncy. Jump on it."),
    ("violet_cap", "Giant mushrooms in the Toadstool Isles.", "Bouncy. Jump on it."),
    ("glowcap", "Under giant mushrooms, and in Toadstool Isles caves.", "A glowing building block."),
    ("lily_pad", "Still ponds.", "Floats on water."),
    ("reeds", "Next to ponds and rivers.", "Used to make rope and thatch."),
    ("vine", "Hangs from trees, cliffs and small islands.", "Climb it, or make rope from it."),
    ("cactus", "The Red Mesa.", "Grows on sand."),
    ("pumpkin", "The Amberwood.", "Add a torch to make a jack-o'-lantern."),
    ("tall_grass", "Meadows. It can't be picked up.", "Sometimes drops seeds, a carrot or a potato."),
    ("fern", "Forests. It can't be picked up.", "Sometimes drops seeds, a carrot or a potato."),
    ("glowshroom", "Damp caves and the Toadstool Isles. Giant snails drop them too.", "Gives a faint light. Giant snails love them."),
    ("toadstool", "The Toadstool Isles, Wildwood and Amberwood.", "Giant snails eat them."),
    ("prism_shard", "The Crystal Spires.", "A faint violet light that never burns out."),
    ("starflower", "Cloud Isle.", "Grows on clouds as well as soil."),
    ("frostbell", "On the snow in Frostpeaks.", ""),
    ("dry_shrub", "The Red Mesa. It can't be picked up.", ""),
    // Building.
    ("old_brick", "Ruins, and the old mill and lighthouse at home.", "A building block. It can't be crafted."),
    ("wool", "Shear a sheep. The wool grows back.", "Used to make cloth."),
    ("glass", "", "For windows and lanterns."),
    ("thatch", "", "Light roofing. Can't support anything, and lets water through."),
    ("door", "", "Keeps water out when it's closed."),
    ("fence", "", "Too tall to jump over, for animals and for you."),
    ("gate", "", "An opening in a fence."),
    ("ladder", "", "Goes on a wall or stands on its own. Use a ladder on it to extend it up or down."),
    ("rope", "", "Hangs from any block so you can climb it. Use rope on it to make it longer."),
    ("rope_bridge", "", "Place it at an edge, then keep going to cross any gap."),
    ("torch", "", "Goes on floors and walls."),
    ("lantern", "", "Brighter than a torch, and lasts four times as long."),
    ("jack_lantern", "", "Lasts twice as long as a torch."),
    ("crafting_table", "", "Lets you craft bigger recipes, up to 3x3."),
    ("furnace", "", "Smelts ore and cooks food. Put a bellows next to it to make steel."),
    ("bellows", "", "Put it next to a coal furnace and pump it to get hot enough for steel."),
    ("chest", "", "Holds 27 stacks."),
    ("water_wheel", "The old mill at home still has one.", "Turns in flowing water. Connect it to a generator with logs. Space wheels 4 apart."),
    ("windmill", "", "Turns in the wind, faster higher up. Connect it to a generator with logs. Needs 4 clear blocks around it."),
    ("wire", "", "Carries power. Run it along blocks, or hang it between insulators."),
    ("insulator", "", "Holds up hanging wire. Use wire on one, then on another up to 32 blocks away."),
    ("generator", "", "Makes power when a water wheel or windmill turns it. Connect them with a line of logs."),
    ("solar_panel", "", "Makes power in direct sun, and a quarter as much in rain. Panels side by side connect."),
    ("emberstone_generator", "", "Use emberstone on it to fuel it. Only burns what's needed, and never charges batteries."),
    ("small_battery", "", "Stores spare power for later. Batteries that touch connect."),
    ("big_battery", "", "Holds as much as ten small batteries. Batteries that touch connect."),
    ("electric_lamp", "", "Bright and steady. Crops grow under it."),
    ("switch", "", "Turns off everything past it on the wire."),
    ("timer", "", "A switch that follows the time of day. Use it to pick night, day or evening."),
    ("sensor", "", "A switch that turns on when someone is within 5 blocks."),
    ("auto_door", "", "Opens when someone comes near. Without power, open it by hand."),
    ("pump", "", "Moves water through pipes, even uphill. Must touch the water."),
    ("pipe", "", "Carries water from a pump and pours it out at the open end."),
    ("electric_furnace", "", "Smelts without fuel, and it's hot enough for steel."),
    ("skiff_dock", "", "Charges a hover skiff parked on top."),
    ("tool_charger", "", "Charges a drill or saw. Use the tool on it to put it in or take it out."),
    ("lift_winch", "", "Raises and lowers a lift. Add cable, and leave a clear 3x3 shaft below. Use it to call the lift up."),
    ("lift_landing", "", "A stop for the lift. Put it in the ground right under the winch, and use it to call the lift down."),
    ("beacon", "", "Marks a landing spot. Cannons aim at it on their own when you look its way."),
    ("tilled_soil", "Use a hoe on dirt or grass.", "For planting. Crops grow faster near water."),
    // Materials.
    ("stick", "Often drops from leaves.", "For tool handles, ladders and torches."),
    ("coal", "Dark specks in rock. Any pickaxe works.", "The best fuel. Also for torches and steel."),
    ("charcoal", "", "Works like coal, but burns out sooner."),
    ("flint", "Sometimes drops from gravel.", "Makes sparks when struck on iron or steel."),
    ("raw_iron", "Mine iron ore with a stone pickaxe or better.", "Smelt it into iron."),
    ("iron", "", "For tools, buckets, bellows and steel."),
    ("steel", "Smelt iron in an electric furnace, or in a coal furnace while you pump a bellows next to it.", "For the best tools."),
    ("raw_copper", "Mine copper ore with a stone pickaxe or better.", "Smelt it into copper."),
    ("copper", "", "For wire and everything electric."),
    ("sulfur", "Dig the yellow crust around steam vents.", "Used to make powder."),
    ("powder", "", "Fires a cannon. One piece for every 10% of power."),
    ("resin", "Use the oozing trunks in the Amberwood. They refill over time.", "For lift cable and big batteries."),
    ("cable", "", "Use it on a lift winch. Each piece lets the lift go 16 blocks lower."),
    ("leather", "Cows, goats and foxes.", "Used to make bellows."),
    ("cloth", "", "For parachutes, balloons and cargo bags."),
    ("brick", "", "Four make a brick block."),
    // Food, and what it grows from.
    ("wheat_seeds", "Break tall grass, or harvest ripe wheat.", "Plant them in tilled soil. Chickens eat them too."),
    ("wheat", "Plant seeds and harvest when it turns golden.", "For bread and thatch. Cows, sheep and goats follow it."),
    ("carrot", "Sometimes drops from tall grass. Plant one to grow more.", "Grows in tilled soil. Pigs love them."),
    ("potato", "Sometimes drops from tall grass. Plant one to grow more.", "Grows in tilled soil. Better baked."),
    ("fruit", "Break leaves with fruit in them.", "Pigs and foxes eat it too."),
    ("beef", "Cows.", "Cook it first."),
    ("pork", "Pigs.", "Cook it first."),
    ("mutton", "Sheep and goats.", "Cook it first."),
    ("chicken", "Chickens.", "Cook it first."),
    ("egg", "Chickens lay them every so often.", "Fry it."),
    // Tools.
    ("drill", "", "Digs stone and dirt faster than steel. Recharge it in a tool charger."),
    ("saw", "", "Cuts wood faster than steel. Recharge it in a tool charger."),
    ("shears", "", "Shear sheep without hurting them, or cut leaves whole."),
    ("flint_and_steel", "", "Relights torches and lanterns that have burned out."),
    ("parachute", "", "Jump in midair to open it. Ride rising air to go up."),
    ("balloon", "", "Place it in the open and climb in. It burns coal and drifts with the wind."),
    ("cannon", "", "Fires you or a cargo bag at the islands. Needs powder. Hang it from a block to shoot down."),
    ("hover_skiff", "", "Carries two people low over land and water. Charge it on a skiff dock."),
    ("electric_cannon", "", "A cannon that runs on power instead of powder. Takes 20 seconds to charge."),
    ("cargo_bag", "", "Load it in a cannon to send up to 27 stacks. It has its own parachute."),
    ("lift_platform", "", "Use it on a lift winch to hang it. Carries anything standing on it."),
    ("bucket", "", "Picks up one block of water."),
    ("water_bucket", "Use a bucket on water.", "Pours out one block of water."),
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
            ToolKind::Pickaxe => "Mines stone and ore.",
            ToolKind::Axe => "Chops wood.",
            ToolKind::Shovel => "Digs dirt, sand and gravel.",
            ToolKind::Hoe => "Turns dirt into soil for planting.",
            _ => "",
        };
        let more = match (t.kind, t.tier) {
            (ToolKind::Pickaxe, 1) => " Can't mine iron or copper ore.",
            (ToolKind::Pickaxe, 2) => " Can mine iron and copper ore.",
            (ToolKind::Pickaxe, 3) => " Can mine floatstone.",
            (ToolKind::Pickaxe, _) => " Can mine anything.",
            _ => "",
        };
        return format!("{does}{more}");
    }
    if item.food().is_some() {
        return "Something to eat.".into();
    }
    match item.block() {
        Some(b) if b.is_sapling() => "Plant it to grow a tree.".into(),
        Some(b) if b.is_leaves() => "A decoration.".into(),
        Some(b) if b.is_stairs() => "For steps and roofs.".into(),
        Some(b) if b.is_slab() => "Half a block tall. Two make a full block.".into(),
        Some(b) if b.def().shape == crate::block::Shape::Cross => "A decoration.".into(),
        Some(_) => "A building block.".into(),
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
        Some("Sometimes drops from the leaves of its tree.")
    } else if b.is_leaves() {
        Some("Cut leaves with shears.")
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

/// What something electric makes, uses or stores.
pub fn electric(item: ItemId) -> Option<String> {
    let r = power::rating(item.def().name)?;
    let watts = power::watts(r.watts);
    Some(match r.role {
        Role::Source => format!("Makes up to {watts} from {}", r.runs_on),
        Role::Fuel => format!("Makes up to {watts}, and {} per {}", power::watt_hours(r.capacity), r.runs_on),
        Role::Device if r.capacity > 0.0 => format!("Uses {watts} while {}. Stores {}.", r.draws_when, power::watt_hours(r.capacity)),
        Role::Device => format!("Uses {watts} while {}", r.draws_when),
        Role::Battery => format!("Stores {}. Moves up to {}.", power::watt_hours(r.capacity), power::watts(r.most)),
        Role::Vehicle => format!("Stores {}, enough for about {:.0} m", power::watt_hours(r.capacity), crate::skiff::range(r.capacity)),
        Role::Tool => format!("Stores {}", power::watt_hours(r.capacity)),
    })
}

/// The same in a few letters: `+45 W` made, `-150 W` used, or what it stores.
pub fn watts(item: ItemId) -> Option<String> {
    let r = power::rating(item.def().name)?;
    Some(match r.role {
        Role::Source | Role::Fuel => format!("+{}", power::watts(r.watts)),
        Role::Device => format!("-{}", power::watts(r.watts)),
        Role::Battery | Role::Vehicle | Role::Tool => power::watt_hours(r.capacity),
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
