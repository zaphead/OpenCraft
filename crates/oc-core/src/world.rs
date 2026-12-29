//! A replicated voxel world: chunk blocks + derived light + column heightmaps.
//!
//! The client keeps one of these as its replica of the server's world. Block
//! data is reference counted so mesh jobs can snapshot chunks without copying.

use std::sync::{Arc, OnceLock};

use glam::{DVec3, IVec3};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::light::{self, LightChanges};
use crate::sea::Sea;
use crate::structure::{Structure, StructureId};
use crate::{
    BlockId, BlockStorage, CHUNK_AREA, CHUNK_MASK, CHUNK_SIZE, ChunkPos, ColumnPos, LightStorage, blocks,
    column_index, split_block,
};

/// Read access to blocks for physics and raycasts. `None` means the chunk is
/// not loaded; callers decide how to treat unknown space.
pub trait BlockAccess {
    fn block(&self, p: IVec3) -> Option<BlockId>;

    /// Height of the water in a cell, or negative infinity if it's dry.
    /// Compare with the cell's floor: the sea may stand partway up it.
    fn water_top(&self, p: IVec3) -> f64 {
        match self.block(p) {
            Some(b) if b.is_water() => p.y as f64 + b.water_depth(),
            _ => f64::NEG_INFINITY,
        }
    }

    /// Velocity of moving water at a point.
    fn current(&self, p: DVec3) -> DVec3 {
        block_flow(self, p)
    }

    /// Moving block groups to collide with.
    fn structures(&self) -> &FxHashMap<StructureId, Structure> {
        static NONE: OnceLock<FxHashMap<StructureId, Structure>> = OnceLock::new();
        NONE.get_or_init(FxHashMap::default)
    }
}

/// Rivers run from the island's middle to its edge, falls go straight down,
/// and spilled water runs towards wherever it's shallower.
pub fn block_flow(world: &(impl BlockAccess + ?Sized), p: DVec3) -> DVec3 {
    let c = p.floor().as_ivec3();
    match world.block(c) {
        Some(b) if b.flow_depth().is_some() => {
            let here = b.water_depth();
            let mut run = DVec3::ZERO;
            for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
                if let Some(n) = world.block(c + d)
                    && !n.def().solid
                {
                    run += d.as_dvec3() * (here - n.water_depth());
                }
            }
            run.normalize_or_zero() * 1.6
        }
        Some(blocks::RIVER) => DVec3::new(p.x, 0.0, p.z).normalize_or_zero() * 1.4,
        Some(blocks::WATERFALL) => DVec3::NEG_Y * 14.0,
        _ => DVec3::ZERO,
    }
}

/// Water of a world with a sea: blocks of water, or the sea and its pockets.
#[inline]
pub fn water_top_with_sea(block: Option<BlockId>, sea: &Sea, p: IVec3) -> f64 {
    match block {
        Some(b) if b.is_water() => p.y as f64 + b.water_depth(),
        Some(b) if !b.holds_water() => {
            let top = sea.surface(p);
            if top > p.y as f64 { top } else { f64::NEG_INFINITY }
        }
        _ => f64::NEG_INFINITY,
    }
}

pub struct ChunkData {
    pub blocks: Arc<BlockStorage>,
    pub light: Arc<LightStorage>,
    /// Bumped on every block or light change; used to discard stale meshes.
    pub version: u64,
}

/// Per-column sky heightmap: the y of the highest block with non-zero light
/// opacity in each (x, z) cell. Everything above it receives full sky light.
pub struct ColumnData {
    pub heights: Box<[i32; CHUNK_AREA]>,
    pub version: u64,
    /// Number of loaded chunks in this column.
    pub chunks: u32,
    /// Bounds (chunk y) of chunks loaded while this column has been alive.
    /// Used to bound column-wide relighting; may over-approximate.
    pub chunk_y_min: i32,
    pub chunk_y_max: i32,
}

#[derive(Default)]
pub struct VoxelWorld {
    pub chunks: FxHashMap<ChunkPos, ChunkData>,
    pub columns: FxHashMap<ColumnPos, ColumnData>,
    pub sea: Sea,
    pub structures: FxHashMap<StructureId, Structure>,
}

impl BlockAccess for VoxelWorld {
    #[inline]
    fn block(&self, p: IVec3) -> Option<BlockId> {
        let (c, i) = split_block(p);
        self.chunks.get(&c).map(|ch| ch.blocks.get(i))
    }

    fn water_top(&self, p: IVec3) -> f64 {
        water_top_with_sea(self.block(p), &self.sea, p)
    }

    fn current(&self, p: DVec3) -> DVec3 {
        block_flow(self, p) + self.sea.current(p)
    }

    fn structures(&self) -> &FxHashMap<StructureId, Structure> {
        &self.structures
    }
}

impl VoxelWorld {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn light(&self, p: IVec3) -> Option<crate::Light> {
        let (c, i) = split_block(p);
        self.chunks.get(&c).map(|ch| ch.light.get(i))
    }

    /// Heightmap top of the column cell above or below `y` in its layer.
    pub fn column_top(&self, x: i32, y: i32, z: i32) -> Option<i32> {
        let col = ColumnPos::from_block(x, y, z);
        self.columns.get(&col).map(|c| c.heights[column_index(x & CHUNK_MASK, z & CHUNK_MASK)])
    }

    pub fn has_chunk(&self, pos: ChunkPos) -> bool {
        self.chunks.contains_key(&pos)
    }

    /// Installs or replaces a column heightmap. Existing chunks in the column
    /// are re-lit where exposure changed.
    pub fn set_column(&mut self, col: ColumnPos, heights: Box<[i32; CHUNK_AREA]>, changes: &mut LightChanges) {
        if let Some(existing) = self.columns.get(&col) {
            let old = existing.heights.clone();
            for z in 0..CHUNK_SIZE {
                for x in 0..CHUNK_SIZE {
                    let i = column_index(x, z);
                    if old[i] != heights[i] {
                        let wx = col.0.x * CHUNK_SIZE + x;
                        let wz = col.0.y * CHUNK_SIZE + z;
                        self.set_column_top(col, wx, wz, heights[i], changes);
                    }
                }
            }
        } else {
            self.columns.insert(
                col,
                ColumnData { heights, version: 0, chunks: 0, chunk_y_min: i32::MAX, chunk_y_max: i32::MIN },
            );
        }
    }

    /// Inserts a chunk whose light has already been computed internally (see
    /// [`light::compute_internal`]) and propagates light across its borders.
    /// Its column must already be present.
    pub fn insert_chunk(
        &mut self,
        pos: ChunkPos,
        blocks: Arc<BlockStorage>,
        light: Arc<LightStorage>,
        changes: &mut LightChanges,
    ) {
        let existed = self.chunks.remove(&pos).is_some();
        if let Some(c) = self.columns.get_mut(&pos.column()) {
            if !existed {
                c.chunks += 1;
            }
            c.chunk_y_min = c.chunk_y_min.min(pos.0.y);
            c.chunk_y_max = c.chunk_y_max.max(pos.0.y);
        }
        self.chunks.insert(pos, ChunkData { blocks, light, version: 0 });
        light::integrate_chunk(self, pos, changes);
        changes.mark_with_neighbors(pos);
    }

    /// Removes a chunk. Columns are dropped separately ([`Self::remove_column`])
    /// because their lifetime follows the protocol, not local residency.
    pub fn remove_chunk(&mut self, pos: ChunkPos) -> bool {
        if self.chunks.remove(&pos).is_none() {
            return false;
        }
        if let Some(c) = self.columns.get_mut(&pos.column()) {
            c.chunks = c.chunks.saturating_sub(1);
        }
        true
    }

    pub fn remove_column(&mut self, col: ColumnPos) {
        self.columns.remove(&col);
    }

    /// Changes a block, updating the heightmap estimate and light. Returns
    /// the previous block, or `None` if the chunk is not loaded.
    pub fn set_block(&mut self, p: IVec3, block: BlockId, changes: &mut LightChanges) -> Option<BlockId> {
        let (cpos, i) = split_block(p);
        let chunk = self.chunks.get_mut(&cpos)?;
        let old = chunk.blocks.get(i);
        if old == block {
            return Some(old);
        }
        Arc::make_mut(&mut chunk.blocks).set(i, block);
        chunk.version += 1;
        changes.mark_block(p);

        // Heightmap maintenance (client-side estimate; the server's value wins
        // when it arrives).
        if let Some(top) = self.column_top(p.x, p.y, p.z) {
            let mut new_top = top;
            if block.opacity() > 0 && p.y > top {
                new_top = p.y;
            } else if p.y == top && block.opacity() == 0 {
                new_top = self.scan_down_for_top(p.x, p.y - 1, p.z);
            }
            if new_top != top {
                self.set_column_top(cpos.column(), p.x, p.z, new_top, changes);
            }
        }

        light::relight_block(self, p, old, block, changes);
        Some(old)
    }

    /// Finds the highest light-blocking block at or below `y` using only
    /// loaded chunks. If loaded data runs out, returns the y just below the
    /// lowest loaded voxel scanned.
    fn scan_down_for_top(&self, x: i32, mut y: i32, z: i32) -> i32 {
        let floor = ColumnPos::from_block(x, y, z).min_chunk_y();
        loop {
            let (c, _) = split_block(IVec3::new(x, y, z));
            if c.0.y < floor {
                return y;
            }
            let Some(chunk) = self.chunks.get(&c) else { return y };
            let lx = x & CHUNK_MASK;
            let lz = z & CHUNK_MASK;
            let base = c.origin().y;
            let mut ly = y - base;
            while ly >= 0 {
                if chunk.blocks.get(crate::local_index(lx, ly, lz)).opacity() > 0 {
                    return base + ly;
                }
                ly -= 1;
            }
            y = base - 1;
        }
    }

    /// Sets one heightmap cell and re-lights the affected voxels.
    pub fn set_column_top(&mut self, col: ColumnPos, x: i32, z: i32, new_top: i32, changes: &mut LightChanges) {
        let Some(c) = self.columns.get_mut(&col) else { return };
        let idx = column_index(x & CHUNK_MASK, z & CHUNK_MASK);
        let old_top = c.heights[idx];
        if old_top == new_top {
            return;
        }
        c.heights[idx] = new_top;
        c.version += 1;
        light::on_height_changed(self, col, x, z, old_top, new_top, changes);
    }

    /// Chunk positions currently loaded in a column.
    pub fn loaded_in_column(&self, col: ColumnPos, y_min: i32, y_max: i32) -> impl Iterator<Item = ChunkPos> + '_ {
        (y_min..=y_max).map(move |y| col.chunk(y)).filter(|p| self.chunks.contains_key(p))
    }

    pub fn heap_bytes(&self) -> usize {
        self.chunks.values().map(|c| c.blocks.heap_bytes() + c.light.heap_bytes()).sum::<usize>()
            + self.columns.len() * CHUNK_AREA * 4
    }
}

impl LightChanges {
    pub fn new() -> Self {
        Self { chunks: FxHashSet::default() }
    }

    /// Marks the chunk containing `p` dirty, plus any neighbour whose mesh
    /// samples this voxel (it lies on a chunk border).
    pub fn mark_block(&mut self, p: IVec3) {
        let (c, i) = split_block(p);
        self.mark_local(c, i);
    }

    #[inline]
    pub fn mark_local(&mut self, c: ChunkPos, i: usize) {
        let (x, y, z) = crate::local_xyz(i);
        let bx = border(x);
        let by = border(y);
        let bz = border(z);
        self.chunks.insert(c);
        if bx == 0 && by == 0 && bz == 0 {
            return;
        }
        for dy in range_with(by) {
            for dz in range_with(bz) {
                for dx in range_with(bx) {
                    if dx != 0 || dy != 0 || dz != 0 {
                        self.chunks.insert(c.offset(IVec3::new(dx, dy, dz)));
                    }
                }
            }
        }
    }

    pub fn mark_with_neighbors(&mut self, c: ChunkPos) {
        for dy in -1..=1 {
            for dz in -1..=1 {
                for dx in -1..=1 {
                    self.chunks.insert(c.offset(IVec3::new(dx, dy, dz)));
                }
            }
        }
    }
}

#[inline]
fn border(v: i32) -> i32 {
    if v == 0 {
        -1
    } else if v == CHUNK_MASK {
        1
    } else {
        0
    }
}

#[inline]
fn range_with(b: i32) -> impl Iterator<Item = i32> {
    let (lo, hi) = if b < 0 { (b, 0) } else { (0, b) };
    lo..=hi
}
