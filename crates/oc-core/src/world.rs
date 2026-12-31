//! A replicated voxel world: chunk blocks + derived light + column heightmaps.
//!
//! The client keeps one of these as its replica of the server's world. Block
//! data is reference counted so mesh jobs can snapshot chunks without copying.

use std::sync::Arc;

use glam::{DVec3, IVec3};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::light::{self, LightChanges};
use crate::water::Surfaces;
use crate::{
    BlockId, BlockStorage, CHUNK_AREA, CHUNK_MASK, CHUNK_SIZE, ChunkPos, ColumnPos, LightStorage, blocks,
    column_index, split_block,
};

/// Read access to blocks for physics and raycasts. `None` means the chunk is
/// not loaded; callers decide how to treat unknown space.
pub trait BlockAccess {
    fn block(&self, p: IVec3) -> Option<BlockId>;

    /// Water surfaces known better than blocks tell.
    fn surfaces(&self) -> Option<&Surfaces> {
        None
    }

    /// Height of the water in a cell, or negative infinity if it's dry.
    fn water_top(&self, p: IVec3) -> f64 {
        let Some(b) = self.block(p) else { return f64::NEG_INFINITY };
        if b == blocks::WATERFALL {
            return p.y as f64 + 1.0;
        }
        if b.holds_water() {
            return f64::NEG_INFINITY;
        }
        match self.surfaces().and_then(|s| s.over(p)) {
            Some(s) => (s.top as f64).min(p.y as f64 + 1.0),
            None if b.is_water() => p.y as f64 + b.water_depth(),
            None => f64::NEG_INFINITY,
        }
    }
}

/// How fast falling water carries you down.
pub const FALL_SPEED: f64 = 9.0;

/// Velocity of moving water at a point.
pub fn current(world: &(impl BlockAccess + ?Sized), p: DVec3) -> DVec3 {
    let c = p.floor().as_ivec3();
    if world.block(c) == Some(blocks::WATERFALL) {
        return DVec3::NEG_Y * FALL_SPEED;
    }
    world.surfaces().and_then(|s| s.over(c)).map_or(DVec3::ZERO, |s| {
        let [x, z] = s.speed();
        DVec3::new(x as f64, 0.0, z as f64)
    })
}

pub struct ChunkData {
    pub blocks: Arc<BlockStorage>,
    pub light: Arc<LightStorage>,
    /// Bumped on every block or light change; used to discard stale meshes.
    pub version: u64,
}

/// Where a column of the world sees the sky, for each (x, z) cell.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Heights {
    /// The y of the highest block that stops light. Everything above it is in
    /// full sky light.
    pub top: Box<[i32; CHUNK_AREA]>,
    /// The y nothing below which stops light: an island's underside. The air
    /// under it is lit by the open sky below. `i32::MIN` where the ground
    /// goes all the way down, `i32::MAX` where there is nothing at all.
    pub bottom: Box<[i32; CHUNK_AREA]>,
}

impl Heights {
    /// The same top everywhere, over ground without an underside.
    pub fn flat(top: i32) -> Self {
        Self { top: Box::new([top; CHUNK_AREA]), bottom: Box::new([i32::MIN; CHUNK_AREA]) }
    }

    /// Top and bottom of one cell.
    #[inline]
    pub fn span(&self, cell: usize) -> (i32, i32) {
        (self.top[cell], self.bottom[cell])
    }
}

/// A loaded column.
pub struct ColumnData {
    pub heights: Heights,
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
    pub water: Surfaces,
}

impl BlockAccess for VoxelWorld {
    #[inline]
    fn block(&self, p: IVec3) -> Option<BlockId> {
        let (c, i) = split_block(p);
        self.chunks.get(&c).map(|ch| ch.blocks.get(i))
    }

    fn surfaces(&self) -> Option<&Surfaces> {
        Some(&self.water)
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
        self.column_span(x, y, z).map(|s| s.0)
    }

    /// Heightmap top and bottom of the column cell above or below `y` in its
    /// layer.
    pub fn column_span(&self, x: i32, y: i32, z: i32) -> Option<(i32, i32)> {
        let col = ColumnPos::from_block(x, y, z);
        self.columns.get(&col).map(|c| c.heights.span(column_index(x & CHUNK_MASK, z & CHUNK_MASK)))
    }

    pub fn has_chunk(&self, pos: ChunkPos) -> bool {
        self.chunks.contains_key(&pos)
    }

    /// Installs or replaces a column heightmap. Existing chunks in the column
    /// are re-lit where exposure changed.
    pub fn set_column(&mut self, col: ColumnPos, heights: Heights, changes: &mut LightChanges) {
        if let Some(existing) = self.columns.get(&col) {
            let old = existing.heights.clone();
            for z in 0..CHUNK_SIZE {
                for x in 0..CHUNK_SIZE {
                    let i = column_index(x, z);
                    if old.span(i) != heights.span(i) {
                        let wx = col.0.x * CHUNK_SIZE + x;
                        let wz = col.0.y * CHUNK_SIZE + z;
                        self.set_column_span(col, wx, wz, heights.span(i), changes);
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
        if let Some((top, bottom)) = self.column_span(p.x, p.y, p.z) {
            let (mut new_top, mut new_bottom) = (top, bottom);
            if block.opacity() > 0 {
                new_top = top.max(p.y);
                new_bottom = bottom.min(p.y);
            } else {
                if p.y == top {
                    new_top = self.scan_down_for_top(p.x, p.y - 1, p.z);
                }
                if p.y == bottom {
                    new_bottom = self.scan_up_for_bottom(p, new_top);
                }
            }
            self.set_column_span(cpos.column(), p.x, p.z, (new_top, new_bottom), changes);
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

    /// Finds the lowest light-blocking block above `p`, up to `top`, using
    /// only loaded chunks: what isn't loaded counts as blocking.
    fn scan_up_for_bottom(&self, p: IVec3, top: i32) -> i32 {
        (p.y + 1..=top)
            .find(|&y| {
                let (c, i) = split_block(IVec3::new(p.x, y, p.z));
                self.chunks.get(&c).is_none_or(|ch| ch.blocks.get(i).opacity() > 0)
            })
            .unwrap_or(i32::MAX)
    }

    /// Sets one heightmap cell and re-lights the affected voxels.
    pub fn set_column_span(&mut self, col: ColumnPos, x: i32, z: i32, new: (i32, i32), changes: &mut LightChanges) {
        let Some(c) = self.columns.get_mut(&col) else { return };
        let idx = column_index(x & CHUNK_MASK, z & CHUNK_MASK);
        let old = c.heights.span(idx);
        if old == new {
            return;
        }
        c.heights.top[idx] = new.0;
        c.heights.bottom[idx] = new.1;
        c.version += 1;
        light::on_height_changed(self, col, x, z, old, new, changes);
    }

    /// Chunk positions currently loaded in a column.
    pub fn loaded_in_column(&self, col: ColumnPos, y_min: i32, y_max: i32) -> impl Iterator<Item = ChunkPos> + '_ {
        (y_min..=y_max).map(move |y| col.chunk(y)).filter(|p| self.chunks.contains_key(p))
    }

    pub fn heap_bytes(&self) -> usize {
        self.chunks.values().map(|c| c.blocks.heap_bytes() + c.light.heap_bytes()).sum::<usize>()
            + self.columns.len() * CHUNK_AREA * 8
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

/// Which rules a world's islands are made by. It's settled when the world is
/// new, and never changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Terrain {
    /// Eight kinds of island, one to a cell, strung together.
    #[default]
    Cells,
    /// Torn out of the surface, in groups.
    Torn,
}
