//! The authoritative world: chunk and column residency, edits, heightmaps.

use std::sync::Arc;

use glam::IVec3;
use oc_core::world::BlockAccess;
use oc_core::water::Surfaces;
use oc_core::world::Heights;
use oc_core::{
    BlockId, BlockStorage, CHUNK_MASK, CHUNK_SIZE, ChunkPos, ColumnPos, codec, column_index, local_index,
    split_block,
};
use oc_worldgen::Generator;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::jobs::{JobResult, Jobs, LoadedChunk, MAX_COLUMN_SCAN, load_or_generate};
use crate::storage::WorldStorage;

pub enum Slot<T> {
    Loading,
    Ready(T),
}

impl<T> Slot<T> {
    pub fn ready(&self) -> Option<&T> {
        match self {
            Slot::Ready(t) => Some(t),
            Slot::Loading => None,
        }
    }
    pub fn ready_mut(&mut self) -> Option<&mut T> {
        match self {
            Slot::Ready(t) => Some(t),
            Slot::Loading => None,
        }
    }
}

pub struct ServerChunk {
    pub blocks: Arc<BlockStorage>,
    encoded: Option<Arc<[u8]>>,
    /// Differs from the generator: must be saved before unloading.
    pub persistent: bool,
    /// Has changes not yet queued for saving.
    pub dirty: bool,
}

impl ServerChunk {
    fn from_loaded(c: LoadedChunk) -> Self {
        Self { blocks: Arc::new(c.blocks), encoded: Some(c.encoded), persistent: c.from_disk, dirty: false }
    }

    /// Network/disk encoding, cached until the chunk changes.
    pub fn encoded(&mut self) -> Arc<[u8]> {
        if self.encoded.is_none() {
            self.encoded = Some(codec::encode_blocks(&self.blocks).into());
        }
        Arc::clone(self.encoded.as_ref().unwrap())
    }
}

pub struct ServerColumn {
    pub heights: Heights,
    encoded: Option<Arc<[u8]>>,
    pub dirty: bool,
}

impl ServerColumn {
    pub fn encoded(&mut self) -> Arc<[u8]> {
        if self.encoded.is_none() {
            self.encoded = Some(codec::encode_heights(&self.heights).into());
        }
        Arc::clone(self.encoded.as_ref().unwrap())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum EditError {
    NotLoaded,
}

/// Result of a successful edit.
pub struct EditOutcome {
    pub old: BlockId,
    /// Heightmap cell that changed: (column, cell index, new top, new bottom).
    pub height: Option<(ColumnPos, u16, i32, i32)>,
}

pub struct ServerWorld {
    pub chunks: FxHashMap<ChunkPos, Slot<ServerChunk>>,
    pub columns: FxHashMap<ColumnPos, Slot<ServerColumn>>,
    jobs: Jobs,
    generator: Arc<Generator>,
    storage: Arc<WorldStorage>,
    max_in_flight: usize,
    pub water: Surfaces,
    /// Chunks loaded lately, and whether they were saved ones.
    pub arrived: Vec<(ChunkPos, bool)>,
}

impl BlockAccess for ServerWorld {
    #[inline]
    fn block(&self, p: IVec3) -> Option<BlockId> {
        let (c, i) = split_block(p);
        self.chunks.get(&c).and_then(|s| s.ready()).map(|ch| ch.blocks.get(i))
    }

    fn surfaces(&self) -> Option<&Surfaces> {
        Some(&self.water)
    }
}

impl ServerWorld {
    pub fn new(generator: Arc<Generator>, storage: Arc<WorldStorage>, threads: usize) -> Self {
        let jobs = Jobs::new(threads, Arc::clone(&generator), Arc::clone(&storage));
        // Deep enough that the pool stays busy between server wake-ups.
        let max_in_flight = threads.max(1) * 16;
        Self {
            chunks: FxHashMap::default(),
            columns: FxHashMap::default(),
            jobs,
            generator,
            storage,
            max_in_flight,
            water: Surfaces::default(),
            arrived: Vec::new(),
        }
    }

    pub fn generator(&self) -> Arc<Generator> {
        Arc::clone(&self.generator)
    }

    pub fn jobs_in_flight(&self) -> usize {
        self.jobs.in_flight()
    }

    pub fn column_ready(&self, col: ColumnPos) -> bool {
        matches!(self.columns.get(&col), Some(Slot::Ready(_)))
    }

    /// Chunk and its column are both ready to send.
    pub fn is_ready(&self, pos: ChunkPos) -> bool {
        matches!(self.chunks.get(&pos), Some(Slot::Ready(_))) && self.column_ready(pos.column())
    }

    /// Ensures a load is underway. Returns false if the job queue is full.
    pub fn request(&mut self, pos: ChunkPos) -> bool {
        if self.chunks.contains_key(&pos) {
            return true;
        }
        let col = pos.column();
        match self.columns.get(&col) {
            Some(Slot::Ready(_)) => {}
            Some(Slot::Loading) => return true,
            None => {
                if self.jobs.in_flight() >= self.max_in_flight {
                    return false;
                }
                self.columns.insert(col, Slot::Loading);
                self.jobs.init_column(col);
                return true;
            }
        }
        if self.jobs.in_flight() >= self.max_in_flight {
            return false;
        }
        self.chunks.insert(pos, Slot::Loading);
        self.jobs.load_chunk(pos);
        true
    }

    /// Sleeps until background work finishes or `deadline` passes.
    pub fn wait_for_jobs(&mut self, deadline: std::time::Instant) -> bool {
        self.jobs.wait(deadline)
    }

    /// Installs finished background work.
    pub fn apply_job_results(&mut self) -> usize {
        let mut n = 0;
        while let Some(r) = self.jobs.try_recv() {
            n += 1;
            match r {
                JobResult::Chunk(c) => self.install_chunk(c),
                JobResult::Column { pos, heights, from_disk, chunks } => {
                    for c in chunks {
                        self.install_chunk(c);
                    }
                    self.columns.insert(pos, Slot::Ready(ServerColumn { heights, encoded: None, dirty: !from_disk }));
                }
                JobResult::ChunkFailed(pos) => {
                    tracing::error!(?pos, "chunk job panicked; substituting air");
                    self.chunks.insert(
                        pos,
                        Slot::Ready(ServerChunk {
                            blocks: Arc::new(BlockStorage::default()),
                            encoded: None,
                            persistent: false,
                            dirty: false,
                        }),
                    );
                }
                JobResult::ColumnFailed(pos) => {
                    tracing::error!(?pos, "column job panicked; using a flat heightmap");
                    self.columns.insert(
                        pos,
                        Slot::Ready(ServerColumn { heights: Heights::flat(0), encoded: None, dirty: false }),
                    );
                }
            }
        }
        n
    }

    fn install_chunk(&mut self, c: LoadedChunk) {
        match self.chunks.get(&c.pos) {
            // Already installed (e.g. by a column scan or a synchronous load).
            Some(Slot::Ready(_)) => {}
            _ => {
                self.arrived.push((c.pos, c.from_disk));
                self.chunks.insert(c.pos, Slot::Ready(ServerChunk::from_loaded(c)));
            }
        }
    }

    /// Loads a chunk on the calling thread if needed (rare: heightmap scans).
    fn ensure_chunk_sync(&mut self, pos: ChunkPos) -> &mut ServerChunk {
        if !matches!(self.chunks.get(&pos), Some(Slot::Ready(_))) {
            let c = load_or_generate(&self.generator, &self.storage, pos);
            self.arrived.push((pos, c.from_disk));
            self.chunks.insert(pos, Slot::Ready(ServerChunk::from_loaded(c)));
        }
        self.chunks.get_mut(&pos).and_then(|s| s.ready_mut()).unwrap()
    }

    pub fn set_block(&mut self, p: IVec3, b: BlockId) -> Result<EditOutcome, EditError> {
        let (cpos, i) = split_block(p);
        let col = cpos.column();
        if !self.column_ready(col) {
            return Err(EditError::NotLoaded);
        }
        let chunk = self.chunks.get_mut(&cpos).and_then(|s| s.ready_mut()).ok_or(EditError::NotLoaded)?;
        let old = chunk.blocks.get(i);
        if old == b {
            return Ok(EditOutcome { old, height: None });
        }
        Arc::make_mut(&mut chunk.blocks).set(i, b);
        chunk.encoded = None;
        chunk.persistent = true;
        chunk.dirty = true;

        let ci = column_index(p.x & CHUNK_MASK, p.z & CHUNK_MASK);
        let (top, bottom) = self.columns[&col].ready().unwrap().heights.span(ci);
        let (mut new_top, mut new_bottom) = (top, bottom);
        if b.opacity() > 0 {
            new_top = top.max(p.y);
            new_bottom = bottom.min(p.y);
        } else {
            if p.y == top {
                new_top = self.scan_down(p.x, p.y - 1, p.z);
            }
            if p.y == bottom {
                new_bottom = self.scan_up(p, new_top);
            }
        }
        let mut height = None;
        if (new_top, new_bottom) != (top, bottom) {
            let column = self.columns.get_mut(&col).and_then(|s| s.ready_mut()).unwrap();
            column.heights.top[ci] = new_top;
            column.heights.bottom[ci] = new_bottom;
            column.encoded = None;
            column.dirty = true;
            height = Some((col, ci as u16, new_top, new_bottom));
        }
        Ok(EditOutcome { old, height })
    }

    /// Highest light-blocking block at or below `y`.
    fn scan_down(&mut self, x: i32, y: i32, z: i32) -> i32 {
        let (lx, lz) = (x & CHUNK_MASK, z & CHUNK_MASK);
        let mut cpos = ChunkPos::from_block(IVec3::new(x, y, z));
        let mut ly = y & CHUNK_MASK;
        let floor = cpos.column().min_chunk_y();
        for _ in 0..MAX_COLUMN_SCAN {
            if cpos.0.y < floor {
                break;
            }
            let base = cpos.origin().y;
            let chunk = self.ensure_chunk_sync(cpos);
            while ly >= 0 {
                if chunk.blocks.get(local_index(lx, ly, lz)).opacity() > 0 {
                    return base + ly;
                }
                ly -= 1;
            }
            cpos = cpos.offset(IVec3::NEG_Y);
            ly = CHUNK_MASK;
        }
        cpos.origin().y + CHUNK_SIZE - 1
    }

    /// Lowest light-blocking block above `p`, up to `top`.
    fn scan_up(&mut self, p: IVec3, top: i32) -> i32 {
        for y in p.y + 1..=top {
            let (cpos, i) = split_block(IVec3::new(p.x, y, p.z));
            if self.ensure_chunk_sync(cpos).blocks.get(i).opacity() > 0 {
                return y;
            }
        }
        i32::MAX
    }

    /// Unloads chunks and columns that are no longer wanted, saving edits.
    pub fn sweep(&mut self, wanted: impl Fn(ChunkPos) -> bool, column_pinned: impl Fn(ColumnPos) -> bool) -> usize {
        let victims: Vec<ChunkPos> = self
            .chunks
            .iter()
            .filter(|(p, s)| matches!(s, Slot::Ready(_)) && !wanted(**p))
            .map(|(p, _)| *p)
            .collect();
        for p in &victims {
            if let Some(Slot::Ready(mut c)) = self.chunks.remove(p)
                && c.persistent && c.dirty {
                    self.storage.save_chunk(*p, c.encoded());
                }
        }
        let live_columns: FxHashSet<ColumnPos> = self.chunks.keys().map(|p| p.column()).collect();
        let dead_columns: Vec<ColumnPos> = self
            .columns
            .iter()
            .filter(|(c, s)| matches!(s, Slot::Ready(_)) && !live_columns.contains(c) && !column_pinned(**c))
            .map(|(c, _)| *c)
            .collect();
        for c in dead_columns {
            if let Some(Slot::Ready(col)) = self.columns.remove(&c)
                && col.dirty {
                    self.storage.save_column(c, &col.heights);
                }
        }
        victims.len()
    }

    /// Queues every unsaved change for writing.
    pub fn save_all(&mut self) -> (usize, usize) {
        let mut nc = 0;
        for (p, s) in self.chunks.iter_mut() {
            if let Slot::Ready(c) = s
                && c.persistent && c.dirty {
                    self.storage.save_chunk(*p, c.encoded());
                    c.dirty = false;
                    nc += 1;
                }
        }
        let mut ncol = 0;
        for (p, s) in self.columns.iter_mut() {
            if let Slot::Ready(c) = s
                && c.dirty {
                    self.storage.save_column(*p, &c.heights);
                    c.dirty = false;
                    ncol += 1;
                }
        }
        (nc, ncol)
    }

    pub fn loaded_counts(&self) -> (usize, usize) {
        (self.chunks.len(), self.columns.len())
    }

    pub fn chunk_mut(&mut self, pos: ChunkPos) -> Option<&mut ServerChunk> {
        self.chunks.get_mut(&pos).and_then(|s| s.ready_mut())
    }

    pub fn column_mut(&mut self, pos: ColumnPos) -> Option<&mut ServerColumn> {
        self.columns.get_mut(&pos).and_then(|s| s.ready_mut())
    }
}
