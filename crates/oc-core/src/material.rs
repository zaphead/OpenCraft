//! What blocks are made of: how heavy, how strong, and how far they reach
//! without support.
//!
//! Weights are relative to water (1.0).

use crate::BlockId;
use crate::blocks::*;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Material {
    /// Density relative to water.
    pub weight: f32,
    /// Blocks it can reach sideways from its support, laid flat.
    pub reach: u8,
    /// Reach when every step also rises (an arch); at least `reach`.
    pub arch: u8,
    /// Weight it can carry from above, in blocks of water.
    pub strength: f32,
    /// Highest face it holds without support, for loose ground.
    pub loose: Option<u8>,
}

const fn m(weight: f32, reach: u8, arch: u8, strength: f32) -> Material {
    Material { weight, reach, arch, strength, loose: None }
}

const fn loose(weight: f32, face: u8) -> Material {
    Material { weight, reach: 0, arch: 0, strength: 80.0, loose: Some(face) }
}

/// Fittings and trim: light, and fixed to whatever they touch.
const PART: Material = m(0.5, 4, 4, 6.0);

impl BlockId {
    pub fn material(self) -> Material {
        match self.family() {
            // Loose ground. Dirt stands a little; sand and gravel slide.
            DIRT | GRASS | LEAF_LITTER | SPORE_TURF | TILLED_SOIL | SNOW => loose(1.5, 3),
            SAND | RED_SAND | GRAVEL => loose(1.6, 1),
            CLAY | CRACKED_EARTH => loose(1.7, 4),
            // Wood reaches furthest.
            LOG | PALE_LOG | RESIN_LOG | PLANKS | PALE_PLANKS | PLANK_SLAB | PALE_SLAB | PLANK_STAIRS | PALE_STAIRS | CRAFTING_TABLE => m(0.6, 4, 4, 40.0),
            HARDWOOD_LOG | HARDWOOD_PLANKS | HARDWOOD_SLAB | HARDWOOD_STAIRS => m(0.8, 8, 8, 80.0),
            BRANCH | PALE_BRANCH | HARDWOOD_BRANCH => m(0.2, 3, 3, 2.0),
            CHEST => m(0.3, 4, 4, 20.0),
            // Pipes hold themselves up a good way.
            PIPE => m(0.3, 16, 16, 20.0),
            // Hung from its two ends.
            ROPE_BRIDGE => m(0.1, 48, 48, 12.0),
            // No strength at all.
            THATCH | THATCH_SLAB | THATCH_STAIRS | WOOL | LEAVES | HARDWOOD_LEAVES | FRUIT_LEAVES | BLOSSOM_LEAVES | AMBER_LEAVES | SCARLET_LEAVES
            | GOLDEN_LEAVES | NEEDLES | SNOWY_NEEDLES => m(0.2, 3, 3, 1.0),
            // Clouds float, and hold up whatever stands on them.
            CLOUD | ROSE_CLOUD | DUSK_CLOUD => m(0.1, 255, 255, 1e9),
            MUSHROOM_STEM | RED_CAP | VIOLET_CAP | GLOWCAP => m(0.4, 6, 6, 40.0),
            GLASS | ICE | SKY_QUARTZ | DAWN_QUARTZ => m(2.4, 2, 2, 4.0),
            // Stone: poor flat, good as an arch, strong upright.
            RED_ROCK | OCHRE_ROCK | MARBLE | RED_BRICKS | MARBLE_BRICKS | RED_BRICK_SLAB | MARBLE_BRICK_SLAB | RED_BRICK_STAIRS
            | MARBLE_BRICK_STAIRS | STONE | COBBLESTONE | MOSSY_STONE | STONE_BRICKS | BRICKS | OLD_BRICK | COBBLESTONE_SLAB | STONE_BRICK_SLAB | BRICK_SLAB
            | OLD_BRICK_SLAB | COBBLESTONE_STAIRS | STONE_BRICK_STAIRS | BRICK_STAIRS | OLD_BRICK_STAIRS | COAL_ORE | IRON_ORE | COPPER_ORE | EMBERSTONE | RUSTY_ROCK
            | GREEN_ROCK | SULFUR_CRUST | STEAM_VENT | FURNACE | SPRING => {
                m(2.5, 2, 10, 150.0)
            }
            DEEPSTONE | DRY_ROCK => m(3.0, 2, 10, 220.0),
            FLOATSTONE | LIFT_WINCH => m(0.9, 255, 255, 1e9),
            _ => PART,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wood_reaches_stone_carries_and_bridges_span_gaps() {
        assert_eq!((PLANKS.material().reach, HARDWOOD_PLANKS.material().reach), (4, 8));
        assert_eq!((STONE.material().reach, STONE.material().arch), (2, 10));
        assert_eq!(DIRT.material().loose, Some(3));
        // A tower of about 60 stone blocks is the most its foot can carry.
        let tallest = STONE.material().strength / STONE.material().weight;
        assert_eq!(tallest as i32, 60);
        // Variants behave like the rest of their family.
        assert_eq!(PLANK_STAIRS_N.material(), PLANKS.material());
        assert!(ROPE_BRIDGE_Z.material().reach > 40);
    }
}
