//! Procedural terrain: endless floating islands above a stony world.
//!
//! Generation is a pure function of `(seed, chunk position)`: any chunk can be
//! generated independently, in any order, on any thread, and always produces
//! the same blocks. Features that cross chunk borders (trees) are evaluated
//! analytically from a padded neighbourhood rather than in a second pass, and
//! caves sample a world-aligned lattice so they line up exactly across chunks.

pub mod biome;
pub mod boughs;
mod builders;
mod caves;
mod giants;
pub mod growth;
pub mod islands;
mod lodes;
pub mod noise;
mod relief;
pub mod stony;
pub mod surface;
pub mod trees;
mod way;

use glam::{DVec3, IVec2, IVec3};
use caves::Caves;
use islands::{Islands, Terrain};
use noise::{hash2, splitmix64};
use oc_core::blocks::*;
use oc_core::{BlockId, BlockStorage, ChunkPos, ColumnPos, UPPER_LAYER_Y};
use rustc_hash::FxHashSet;

/// Bump when generation output changes. Worlds keep the land people have been
/// to, and new islands stay clear of it: see `oc-server`'s `land` module.
pub const GENERATOR_VERSION: u32 = 10;

pub(crate) fn hash3(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    splitmix64(hash2(seed, x, z) ^ (y as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

pub struct Generator {
    seed: u64,
    caves: Caves,
    islands: Islands,
}

impl Generator {
    pub fn new(seed: u64) -> Self {
        Self::around(seed, Terrain::Cells, FxHashSet::default())
    }

    /// As `new`, but with no islands over some columns of chunks: ones that
    /// hold land an earlier generator made.
    pub fn around(seed: u64, terrain: Terrain, taken: FxHashSet<IVec2>) -> Self {
        Self { seed, caves: Caves::new(seed), islands: Islands::around(seed, terrain, taken) }
    }

    /// Where everything is.
    pub fn islands(&self) -> &Islands {
        &self.islands
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Highest y any generated block that stops light can occupy in a column.
    pub fn column_max_y(&self, col: ColumnPos) -> i32 {
        self.islands.column_max_y(col)
    }

    pub fn generate(&self, pos: ChunkPos) -> BlockStorage {
        if pos.origin().y >= UPPER_LAYER_Y { self.islands.generate(pos, &self.caves) } else { self.islands.below().generate(pos, &self.caves) }
    }

    /// Where a new player wakes: on grass, beside the home island's river.
    pub fn find_spawn(&self) -> DVec3 {
        self.islands.find_spawn(|x, top, z| self.solid_top(x, top, z))
    }

    /// Highest solid block of a column at or below `top` (trees and caves
    /// included).
    fn solid_top(&self, x: i32, top: i32, z: i32) -> (i32, BlockId) {
        let mut chunk: Option<(ChunkPos, BlockStorage)> = None;
        let mut y = top + 1;
        while y > top - 512 {
            let (c, i) = oc_core::split_block(IVec3::new(x, y, z));
            if chunk.as_ref().is_none_or(|(p, _)| *p != c) {
                chunk = Some((c, self.generate(c)));
            }
            let b = chunk.as_ref().unwrap().1.get(i);
            if b.def().solid {
                return (y, b);
            }
            y -= 1;
        }
        (y, AIR)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_deterministic() {
        let (a, b) = (Generator::new(1234), Generator::new(1234));
        for pos in [ChunkPos::new(0, 31, 0), ChunkPos::new(-3, 0, 7), ChunkPos::new(20, 30, -11), ChunkPos::new(1, 29, 2)] {
            assert_eq!(a.generate(pos), b.generate(pos));
        }
    }

    #[test]
    fn ground_below_is_solid_and_the_air_between_is_empty() {
        let g = Generator::new(5);
        assert_eq!(g.generate(ChunkPos::new(0, 18, 0)), BlockStorage::Uniform(AIR));
        assert_eq!(g.generate(ChunkPos::new(0, 60, 0)), BlockStorage::Uniform(AIR));
        assert_eq!(g.generate(ChunkPos::new(0, -20, 0)), BlockStorage::Uniform(DEEPSTONE));
    }
}
