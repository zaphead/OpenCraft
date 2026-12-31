//! The authoritative world: chunk and column residency, edits, heightmaps.

use std::sync::Arc;

use glam::{DVec3, IVec2, IVec3};
use oc_core::blocks::AIR;
use oc_core::world::BlockAccess;
use oc_core::water::Surfaces;
use oc_core::world::Heights;
use oc_core::{
    BlockId, BlockStorage, CHUNK_MASK, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, ColumnPos, UPPER_LAYER_Y, codec, column_index,
    local_index, local_xyz, season,
    split_block,
};
use oc_worldgen::Generator;
use oc_worldgen::biome::Kind;
use rayon::prelude::*;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::jobs::{JobResult, Jobs, LoadedChunk, MAX_COLUMN_SCAN, load_or_generate};
use crate::land::{Land, Whole};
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
    /// Has changed, or is part of land that's kept: must be saved before
    /// unloading.
    pub persistent: bool,
    /// Something has changed it since it was generated.
    touched: bool,
    /// Has changes not yet queued for saving.
    pub dirty: bool,
}

impl ServerChunk {
    fn from_loaded(c: LoadedChunk, kept: bool) -> Self {
        Self {
            blocks: Arc::new(c.blocks),
            encoded: Some(c.encoded),
            persistent: c.from_disk || kept,
            touched: c.touched,
            dirty: kept && !c.from_disk,
        }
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
    /// Columns of kept land being saved at any one time during play.
    land_at_once: usize,
    pub water: Surfaces,
    /// Chunks loaded lately, and whether they had been changed.
    pub arrived: Vec<(ChunkPos, bool)>,
    /// Chunks with blocks changed since anybody last asked.
    pub changed: FxHashSet<ChunkPos>,
    pub land: Land,
    /// The land goes through the seasons.
    pub seasons: bool,
    /// Plants with snow on them for now.
    pub under: FxHashMap<IVec3, BlockId>,
    /// Snow somebody built with. It stays as long as they like.
    pub placed: FxHashSet<IVec3>,
    /// Chunks that have just come in, for snow to be laid on.
    pub fresh: Vec<ChunkPos>,
    /// Ice looks like the water it was, for as long as that is worked on.
    pub thawed: bool,
}

/// How a chunk is written down: as it is in summer, without the snow that
/// fell on it.
fn neutral(c: &mut ServerChunk, pos: ChunkPos, under: &FxHashMap<IVec3, BlockId>, placed: &FxHashSet<IVec3>) -> Arc<[u8]> {
    let seasonal = |b: &BlockId| season::undressed(*b) != *b || season::snow_in(*b).is_some();
    if !c.blocks.palette().iter().any(seasonal) {
        return c.encoded();
    }
    let mut cells = vec![AIR; CHUNK_VOLUME];
    c.blocks.fill_dense(&mut cells);
    for (i, b) in cells.iter_mut().enumerate().filter(|(_, b)| seasonal(b)) {
        *b = season::undressed(*b);
        let p = pos.origin() + IVec3::from(local_xyz(i));
        if season::snow_in(*b).is_some() && !placed.contains(&p) {
            *b = under.get(&p).copied().unwrap_or(AIR);
        }
    }
    codec::encode_blocks(&BlockStorage::from_dense(&cells)).into()
}

impl BlockAccess for ServerWorld {
    #[inline]
    fn block(&self, p: IVec3) -> Option<BlockId> {
        let (c, i) = split_block(p);
        let b = self.chunks.get(&c).and_then(|s| s.ready()).map(|ch| ch.blocks.get(i));
        if self.thawed { b.map(BlockId::thawed) } else { b }
    }

    fn surfaces(&self) -> Option<&Surfaces> {
        Some(&self.water)
    }
}

impl ServerWorld {
    pub fn new(generator: Arc<Generator>, storage: Arc<WorldStorage>, land: Land, threads: usize) -> Self {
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
            land_at_once: (threads / 4).max(1),
            water: Surfaces::default(),
            arrived: Vec::new(),
            changed: FxHashSet::default(),
            land,
            seasons: false,
            under: FxHashMap::default(),
            placed: FxHashSet::default(),
            fresh: Vec::new(),
            thawed: false,
        }
    }

    pub fn generator(&self) -> Arc<Generator> {
        Arc::clone(&self.generator)
    }

    /// Tells the workers what time it is.
    pub fn set_clock(&self, now: u64) {
        self.jobs.clock().store(now, std::sync::atomic::Ordering::Relaxed);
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
                    self.columns.insert(pos, Slot::Ready(ServerColumn { heights, encoded: None, dirty: !from_disk && self.land.keeps(pos) }));
                }
                JobResult::Whole(col, whole) => self.install_whole(col, whole),
                JobResult::ChunkFailed(pos) => {
                    tracing::error!(?pos, "chunk job panicked; substituting air");
                    self.chunks.insert(
                        pos,
                        Slot::Ready(ServerChunk {
                            blocks: Arc::new(BlockStorage::default()),
                            encoded: None,
                            persistent: false,
                            touched: false,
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
        // Few at a time: it can wait, and people's surroundings can't.
        if self.jobs.in_flight() < self.max_in_flight / 2 {
            self.save_land(self.land_at_once);
        }
        n
    }

    /// Sets workers to saving land that's to be kept, up to `most` columns at
    /// a time.
    fn save_land(&mut self, most: usize) {
        while let Some(col) = self.land.next(most) {
            self.jobs.whole_column(col);
        }
    }

    /// Saves what has been made of a column that's to be kept. Whatever is
    /// loaded or on disk by now may have changed meanwhile, so that goes first.
    fn install_whole(&mut self, col: ColumnPos, whole: Option<Whole>) {
        self.land.saved(col);
        let Some(whole) = whole else {
            tracing::error!(?col, "a column of land couldn't be saved");
            return;
        };
        for (pos, encoded) in whole.chunks {
            match self.chunks.get_mut(&pos) {
                Some(Slot::Ready(c)) => {
                    c.dirty |= !c.persistent;
                    c.persistent = true;
                }
                // It'll be marked when it comes in.
                Some(Slot::Loading) => {}
                None => self.storage.save_new_chunk(pos, encoded),
            }
        }
        if let Some(h) = whole.heights {
            match self.columns.get_mut(&col) {
                Some(Slot::Ready(c)) => c.dirty = true,
                Some(Slot::Loading) => {}
                None => self.storage.save_new_column(col, &h),
            }
        }
        if let Some(n) = whole.nature {
            self.storage.save_nature(col, &n);
        }
    }

    /// Finishes saving the land that's to be kept, or gives up in time.
    pub fn finish_land(&mut self, deadline: std::time::Instant) {
        while self.land.left() > 0 && std::time::Instant::now() < deadline {
            // Nobody is playing any more, so all hands to it.
            self.save_land(self.max_in_flight);
            self.jobs.wait(deadline);
            self.apply_job_results();
        }
    }

    /// Somebody is here.
    pub fn visit(&mut self, pos: DVec3) {
        self.land.visit(self.generator.islands(), pos);
    }

    /// Somebody has changed a block here.
    pub fn claim(&mut self, p: IVec3) {
        let col = ColumnPos::from_block(p.x, p.y, p.z);
        if self.column_ready(col) {
            self.land.claim(self.generator.islands(), col);
        }
    }

    /// The top of the ground among the islands, going by the save alone.
    pub fn saved_top(&self, x: i32, z: i32) -> Option<i32> {
        let h = self.storage.load_column(ColumnPos::from_block(x, UPPER_LAYER_Y, z))?;
        Some(h.top[column_index(x & CHUNK_MASK, z & CHUNK_MASK)]).filter(|y| *y > UPPER_LAYER_Y + CHUNK_SIZE)
    }

    /// Where the lakes in a column of chunks were first filled to.
    pub fn lakes_in(&self, at: IVec2) -> Vec<(IVec2, f32)> {
        self.land.old_nature(&self.storage, at).map_or_else(|| self.generator.islands().lakes_in(at), |n| n.lakes)
    }

    /// The rivers in a column of chunks, and how fast they run.
    pub fn rivers_in(&self, at: IVec2) -> Vec<(IVec3, [f32; 2])> {
        self.land.old_nature(&self.storage, at).map_or_else(|| self.generator.islands().rivers_in(at), |n| n.rivers)
    }

    /// What a natural spring gives: see `Islands::spring`.
    pub fn spring(&self, x: i32, z: i32) -> Option<(f32, f32, f32)> {
        match self.land.old_nature(&self.storage, IVec2::new(x, z).div_euclid(IVec2::splat(CHUNK_SIZE))) {
            Some(n) => n.springs.iter().find(|s| s.0 == IVec2::new(x, z)).map(|s| s.1),
            None => self.generator.islands().spring(x, z),
        }
    }

    /// The kind of the island at a point, if there is one.
    pub fn kind_at(&self, x: i32, z: i32) -> Option<Kind> {
        let Some(n) = self.land.old_nature(&self.storage, IVec2::new(x, z).div_euclid(IVec2::splat(CHUNK_SIZE))) else {
            return self.generator.islands().kind_at(x, z);
        };
        let owner = *n.owner.get(column_index(x & CHUNK_MASK, z & CHUNK_MASK))?;
        self.land.old_kind(*n.isles.get((owner as usize).checked_sub(1)?)?)
    }

    fn install_chunk(&mut self, c: LoadedChunk) {
        match self.chunks.get(&c.pos) {
            // Already installed (e.g. by a column scan or a synchronous load).
            Some(Slot::Ready(_)) => {}
            _ => {
                self.arrived.push((c.pos, c.touched));
                if self.seasons {
                    self.fresh.push(c.pos);
                }
                let kept = self.land.keeps(c.pos.column());
                self.chunks.insert(c.pos, Slot::Ready(ServerChunk::from_loaded(c, kept)));
            }
        }
    }

    /// Loads a chunk on the calling thread if needed (rare: heightmap scans).
    fn ensure_chunk_sync(&mut self, pos: ChunkPos) -> &mut ServerChunk {
        if !matches!(self.chunks.get(&pos), Some(Slot::Ready(_))) {
            let c = load_or_generate(&self.generator, &self.storage, self.jobs.clock(), pos);
            self.arrived.push((pos, c.touched));
            if self.seasons {
                self.fresh.push(pos);
            }
            let kept = self.land.keeps(pos.column());
            self.chunks.insert(pos, Slot::Ready(ServerChunk::from_loaded(c, kept)));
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
        chunk.touched = true;
        chunk.dirty = true;
        self.changed.insert(cpos);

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

    /// Changes a block as the seasons do. Snow never counts for the top of a
    /// column, so that light stays as it is; but where some has slid, or was
    /// built with, that's put right as it goes.
    pub fn quiet_set(&mut self, p: IVec3, b: BlockId) -> Option<(ColumnPos, u16, i32, i32)> {
        let (cpos, i) = split_block(p);
        let chunk = self.chunks.get_mut(&cpos).and_then(|s| s.ready_mut())?;
        Arc::make_mut(&mut chunk.blocks).set(i, b);
        chunk.encoded = None;
        let col = cpos.column();
        let ci = column_index(p.x & CHUNK_MASK, p.z & CHUNK_MASK);
        let (top, bottom) = self.columns.get(&col)?.ready()?.heights.span(ci);
        if b.opacity() > 0 || p.y != top {
            return None;
        }
        let new = self.scan_down(p.x, p.y - 1, p.z);
        let column = self.columns.get_mut(&col).and_then(|s| s.ready_mut())?;
        column.heights.top[ci] = new;
        column.encoded = None;
        column.dirty = true;
        Some((col, ci as u16, new, bottom))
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
                    let data = if self.seasons { neutral(&mut c, *p, &self.under, &self.placed) } else { c.encoded() };
                    self.storage.save_chunk(*p, data, c.touched);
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
        // Side by side, as writing down a whole view of winter takes a while.
        let (seasons, under, placed) = (self.seasons, &self.under, &self.placed);
        let dirty: Vec<(ChunkPos, &mut ServerChunk)> =
            self.chunks.iter_mut().filter_map(|(p, s)| if let Slot::Ready(c) = s { (c.persistent && c.dirty).then_some((*p, c)) } else { None }).collect();
        let written: Vec<(ChunkPos, Arc<[u8]>, bool)> = dirty
            .into_par_iter()
            .map(|(p, c)| {
                c.dirty = false;
                (p, if seasons { neutral(c, p, under, placed) } else { c.encoded() }, c.touched)
            })
            .collect();
        let nc = written.len();
        for (p, data, touched) in written {
            self.storage.save_chunk(p, data, touched);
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

    /// The highest block of the column `at` is in. `None` if there's nothing
    /// there, or that isn't known yet.
    pub fn column_top(&self, at: IVec3) -> Option<i32> {
        let Some(Slot::Ready(c)) = self.columns.get(&ColumnPos::from_block(at.x, at.y, at.z)) else { return None };
        let (top, bottom) = c.heights.span(column_index(at.x & CHUNK_MASK, at.z & CHUNK_MASK));
        (bottom != i32::MAX).then_some(top)
    }

    pub fn column_mut(&mut self, pos: ColumnPos) -> Option<&mut ServerColumn> {
        self.columns.get_mut(&pos).and_then(|s| s.ready_mut())
    }
}
