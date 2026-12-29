//! What blocks are made of: how heavy, how strong, how far they reach
//! without support, and how well they keep water out.
//!
//! Weights are relative to water (1.0), so anything lighter floats.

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
    /// Depth of water one block of thickness holds back.
    pub holds_depth: f32,
    /// Water let through each wet face, in blocks per second at 10 deep.
    pub leak: f32,
    /// Highest face it holds without support, for loose ground.
    pub loose: Option<u8>,
}

const fn m(weight: f32, reach: u8, arch: u8, strength: f32, holds_depth: f32, leak: f32) -> Material {
    Material { weight, reach, arch, strength, holds_depth, leak, loose: None }
}

const fn loose(weight: f32, holds_depth: f32, face: u8) -> Material {
    Material { weight, reach: 0, arch: 0, strength: 80.0, holds_depth, leak: 0.004, loose: Some(face) }
}

/// Machine parts and trim: light, and fixed to whatever they touch.
const PART: Material = m(0.5, 3, 3, 6.0, 12.0, 0.0);

impl BlockId {
    pub fn material(self) -> Material {
        match self {
            // Loose ground. Dirt stands a little; sand and gravel slide.
            DIRT | GRASS | MUD | SNOW => loose(1.5, 5.0, 3),
            SAND | GRAVEL => loose(1.6, 2.0, 1),
            CLAY => loose(1.7, 7.0, 4),
            // Wood reaches furthest and floats.
            LOG | PALE_LOG | PLANKS | PLANK_SLAB | CRAFTING_TABLE => m(0.6, 4, 4, 40.0, 5.0, 0.012),
            SEALED_PLANKS => m(0.6, 4, 4, 40.0, 7.0, 0.0),
            HARDWOOD_LOG | HARDWOOD_PLANKS | HARDWOOD_SLAB => m(0.8, 8, 8, 80.0, 7.0, 0.008),
            MANGROVE_LOG => m(0.8, 6, 6, 80.0, 7.0, 0.006),
            DRIFTWOOD => m(0.4, 3, 3, 20.0, 4.0, 0.015),
            CHEST => m(0.3, 3, 3, 20.0, 5.0, 0.0),
            // No strength at all.
            THATCH | THATCH_SLAB | LEAVES | FRUIT_LEAVES | BLOSSOM_LEAVES => m(0.2, 3, 3, 1.0, 0.0, 1.0),
            GLASS | ELECTRIC_LAMP | ELECTRIC_LAMP_LIT | LAMP => m(2.4, 2, 2, 4.0, 6.0, 0.0),
            // Stone: poor flat, good as an arch, strong upright.
            STONE | COBBLESTONE | MOSSY_STONE | BRICKS | OLD_BRICK | COBBLESTONE_SLAB | OLD_BRICK_SLAB | COAL_ORE | IRON_ORE | COPPER_ORE | SHELL_ROCK => m(2.5, 2, 10, 150.0, 10.0, 0.004),
            SEALED_BRICKS => m(2.5, 3, 12, 170.0, 16.0, 0.0),
            BLACK_STONE | DEEPSTONE | LODESTONE => m(3.0, 2, 10, 220.0, 14.0, 0.003),
            FLOATSTONE | DRAIN_GATE => m(0.9, 255, 255, 1e9, 1e9, 0.0),
            _ if self.def().hardness < 0.0 => m(1.0, 255, 255, 1e9, 1e9, 0.0),
            _ => PART,
        }
    }

    /// Light enough to float.
    pub fn floats(self) -> bool {
        self.def().solid && self.material().weight < 1.0 && self.def().hardness >= 0.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_spec_table_holds() {
        assert_eq!((PLANKS.material().reach, HARDWOOD_PLANKS.material().reach), (4, 8));
        assert_eq!((STONE.material().reach, STONE.material().arch), (2, 10));
        assert_eq!(DIRT.material().loose, Some(3));
        // A tower of about 60 stone blocks is the most its foot can carry.
        let tallest = STONE.material().strength / STONE.material().weight;
        assert_eq!(tallest as i32, 60);
        for b in [DRIFTWOOD, PLANKS, CHEST, MANGROVE_LOG] {
            assert!(b.floats(), "{} should float", b.def().name);
        }
        for b in [STONE, COPPER_ORE, SAND, FLOATSTONE] {
            assert!(!b.floats(), "{} should not float", b.def().name);
        }
    }
}
