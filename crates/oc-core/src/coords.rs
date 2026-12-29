//! Coordinate spaces.
//!
//! * Block coordinates are `IVec3` world positions of individual voxels.
//! * The world is split into cubic chunks of `CHUNK_SIZE`³ voxels in all three
//!   dimensions, so the world is unbounded vertically as well as horizontally.
//! * A *column* is a vertical stack of chunks sharing an (x, z) chunk
//!   coordinate and a *layer*. Columns carry the sky-light heightmap. The
//!   world has two layers, one per place: everything from [`UPPER_LAYER_Y`]
//!   up (the islands) and everything below it (the stony world). Each has its
//!   own sky, so an island doesn't black out the world beneath it.

use glam::{IVec2, IVec3};
use serde::{Deserialize, Serialize};

pub const CHUNK_BITS: u32 = 5;
pub const CHUNK_SIZE: i32 = 1 << CHUNK_BITS;
pub const CHUNK_MASK: i32 = CHUNK_SIZE - 1;
pub const CHUNK_AREA: usize = (CHUNK_SIZE * CHUNK_SIZE) as usize;
pub const CHUNK_VOLUME: usize = CHUNK_AREA * CHUNK_SIZE as usize;

/// Lowest block y of the upper layer.
pub const UPPER_LAYER_Y: i32 = 512;
const UPPER_LAYER_CHUNK_Y: i32 = UPPER_LAYER_Y >> CHUNK_BITS;

/// The six axis-aligned face directions, in a fixed order used throughout
/// the engine (meshing, lighting, culling).
pub const FACE_DIRS: [IVec3; 6] = [
    IVec3::new(1, 0, 0),
    IVec3::new(-1, 0, 0),
    IVec3::new(0, 1, 0),
    IVec3::new(0, -1, 0),
    IVec3::new(0, 0, 1),
    IVec3::new(0, 0, -1),
];

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub struct ChunkPos(pub IVec3);

impl ChunkPos {
    #[inline]
    pub const fn new(x: i32, y: i32, z: i32) -> Self {
        Self(IVec3::new(x, y, z))
    }

    /// The chunk containing a block position.
    #[inline]
    pub fn from_block(p: IVec3) -> Self {
        Self(p >> CHUNK_BITS as i32)
    }

    /// World position of this chunk's minimum corner.
    #[inline]
    pub fn origin(self) -> IVec3 {
        self.0 << CHUNK_BITS as i32
    }

    #[inline]
    pub fn column(self) -> ColumnPos {
        ColumnPos(IVec2::new(self.0.x, self.0.z), (self.0.y >= UPPER_LAYER_CHUNK_Y) as u8)
    }

    #[inline]
    pub fn offset(self, d: IVec3) -> Self {
        Self(self.0 + d)
    }

    /// Squared euclidean distance in chunk units.
    #[inline]
    pub fn dist2(self, other: ChunkPos) -> i32 {
        (self.0 - other.0).length_squared()
    }
}

#[derive(Copy, Clone, PartialEq, Eq, Hash, Debug, Default, Serialize, Deserialize)]
pub struct ColumnPos(pub IVec2, pub u8);

impl ColumnPos {
    /// A column of the lower layer.
    #[inline]
    pub const fn new(x: i32, z: i32) -> Self {
        Self(IVec2::new(x, z), 0)
    }

    /// The column holding a block position.
    #[inline]
    pub fn from_block(x: i32, y: i32, z: i32) -> Self {
        Self(IVec2::new(x >> CHUNK_BITS, z >> CHUNK_BITS), (y >= UPPER_LAYER_Y) as u8)
    }

    /// Lowest chunk y in this column's layer.
    #[inline]
    pub const fn min_chunk_y(self) -> i32 {
        if self.1 == 0 { i32::MIN } else { UPPER_LAYER_CHUNK_Y }
    }

    /// Highest chunk y in this column's layer.
    #[inline]
    pub const fn max_chunk_y(self) -> i32 {
        if self.1 == 0 { UPPER_LAYER_CHUNK_Y - 1 } else { i32::MAX }
    }

    #[inline]
    pub fn chunk(self, y: i32) -> ChunkPos {
        ChunkPos::new(self.0.x, y, self.0.y)
    }
}

/// Index of a voxel inside a chunk. Layout is x-fastest, then z, then y.
#[inline(always)]
pub const fn local_index(x: i32, y: i32, z: i32) -> usize {
    (x | (z << CHUNK_BITS) | (y << (2 * CHUNK_BITS))) as usize
}

#[inline(always)]
pub const fn local_xyz(i: usize) -> (i32, i32, i32) {
    let i = i as i32;
    (i & CHUNK_MASK, i >> (2 * CHUNK_BITS), (i >> CHUNK_BITS) & CHUNK_MASK)
}

/// Index of an (x, z) cell inside a column heightmap.
#[inline(always)]
pub const fn column_index(x: i32, z: i32) -> usize {
    (x | (z << CHUNK_BITS)) as usize
}

/// Splits a world block position into its chunk and local index.
#[inline]
pub fn split_block(p: IVec3) -> (ChunkPos, usize) {
    let l = p & CHUNK_MASK;
    (ChunkPos::from_block(p), local_index(l.x, l.y, l.z))
}

/// Euclidean floor division, correct for negative values.
#[inline]
pub fn floor_div(a: i32, b: i32) -> i32 {
    a.div_euclid(b)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn negative_coordinates_map_to_correct_chunk() {
        assert_eq!(ChunkPos::from_block(IVec3::new(-1, -1, -1)), ChunkPos::new(-1, -1, -1));
        assert_eq!(ChunkPos::from_block(IVec3::new(-32, 0, 31)), ChunkPos::new(-1, 0, 0));
        assert_eq!(ChunkPos::from_block(IVec3::new(-33, 32, 0)), ChunkPos::new(-2, 1, 0));
        let (c, i) = split_block(IVec3::new(-1, 5, -32));
        assert_eq!(c, ChunkPos::new(-1, 0, -1));
        assert_eq!(local_xyz(i), (31, 5, 0));
    }

    #[test]
    fn layers_split_columns() {
        let low = ColumnPos::from_block(5, UPPER_LAYER_Y - 1, 5);
        let high = ColumnPos::from_block(5, UPPER_LAYER_Y, 5);
        assert_ne!(low, high);
        assert_eq!(ChunkPos::from_block(IVec3::new(5, UPPER_LAYER_Y - 1, 5)).column(), low);
        assert_eq!(ChunkPos::from_block(IVec3::new(5, UPPER_LAYER_Y, 5)).column(), high);
        assert_eq!((low.max_chunk_y() + 1, high.min_chunk_y()), (16, 16));
    }

    #[test]
    fn local_index_roundtrip() {
        for i in 0..CHUNK_VOLUME {
            let (x, y, z) = local_xyz(i);
            assert_eq!(local_index(x, y, z), i);
        }
    }
}
