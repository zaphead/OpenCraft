//! Background chunk work: loading from disk, generation, column heightmap
//! initialisation. Runs on a dedicated thread pool; results are drained by
//! the tick thread.

use std::panic::AssertUnwindSafe;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crossbeam_channel::{Receiver, Sender};
use oc_core::{BlockStorage, CHUNK_AREA, CHUNK_SIZE, ChunkPos, ColumnPos, codec, column_index, local_index};
use oc_core::world::Heights;
use oc_worldgen::Generator;

use crate::land::{Whole, whole_column};
use crate::storage::WorldStorage;

/// How many chunks downward a heightmap scan may look before giving up.
pub const MAX_COLUMN_SCAN: i32 = 16;

pub struct LoadedChunk {
    pub pos: ChunkPos,
    pub blocks: BlockStorage,
    pub encoded: Arc<[u8]>,
    /// Came from the save file.
    pub from_disk: bool,
    /// Something has changed it since it was generated.
    pub touched: bool,
}

pub enum JobResult {
    Chunk(LoadedChunk),
    Column { pos: ColumnPos, heights: Heights, from_disk: bool, chunks: Vec<LoadedChunk> },
    ChunkFailed(ChunkPos),
    ColumnFailed(ColumnPos),
    /// A column to be kept for good. `None` if that failed.
    Whole(ColumnPos, Option<Whole>),
}

pub struct Jobs {
    pool: rayon::ThreadPool,
    tx: Sender<JobResult>,
    rx: Receiver<JobResult>,
    generator: Arc<Generator>,
    storage: Arc<WorldStorage>,
    in_flight: usize,
    /// Set when the world closes: queued work is skipped.
    closing: Arc<AtomicBool>,
    /// A result received by `wait` and not yet handed out.
    stash: Option<JobResult>,
}

/// Loads a chunk from disk, or generates it.
pub fn load_or_generate(generator: &Generator, storage: &WorldStorage, pos: ChunkPos) -> LoadedChunk {
    let (blocks, from_disk, touched) = match storage.load_chunk(pos) {
        Some(c) => (c.blocks, true, c.touched),
        None => (generator.generate(pos), false, false),
    };
    let encoded = codec::encode_blocks(&blocks).into();
    LoadedChunk { pos, blocks, encoded, from_disk, touched }
}

fn init_column(generator: &Generator, storage: &WorldStorage, col: ColumnPos) -> JobResult {
    if let Some(heights) = storage.load_column(col) {
        return JobResult::Column { pos: col, heights, from_disk: true, chunks: Vec::new() };
    }
    let mut chunks = Vec::new();
    let heights = scan_heights(generator, col, |pos| {
        chunks.push(load_or_generate(generator, storage, pos));
        chunks.last().unwrap().blocks.clone()
    });
    JobResult::Column { pos: col, heights, from_disk: false, chunks }
}

/// Computes a column's sky heightmap by scanning chunks downward from the
/// highest point the generator can produce.
pub fn scan_heights(generator: &Generator, col: ColumnPos, mut chunk: impl FnMut(ChunkPos) -> BlockStorage) -> Heights {
    let mut heights = Box::new([i32::MIN; CHUNK_AREA]);
    let mut remaining = CHUNK_AREA;
    let mut cy = generator.column_max_y(col).div_euclid(CHUNK_SIZE).min(col.max_chunk_y());
    let mut lowest = cy + 1;
    for _ in 0..MAX_COLUMN_SCAN {
        if cy < col.min_chunk_y() {
            lowest = col.min_chunk_y();
            break;
        }
        let pos = col.chunk(cy);
        let blocks = chunk(pos);
        let base = cy * CHUNK_SIZE;
        if blocks.uniform().is_none_or(|b| b.opacity() > 0) {
            for z in 0..CHUNK_SIZE {
                for x in 0..CHUNK_SIZE {
                    let ci = column_index(x, z);
                    if heights[ci] != i32::MIN {
                        continue;
                    }
                    for ly in (0..CHUNK_SIZE).rev() {
                        if blocks.get(local_index(x, ly, z)).opacity() > 0 {
                            heights[ci] = base + ly;
                            remaining -= 1;
                            break;
                        }
                    }
                }
            }
        }
        lowest = cy;
        if remaining == 0 {
            break;
        }
        cy -= 1;
    }
    if remaining > 0 {
        let floor = lowest * CHUNK_SIZE - 1;
        for h in heights.iter_mut().filter(|h| **h == i32::MIN) {
            *h = floor;
        }
    }
    Heights { top: heights, bottom: generator.islands().undersides(col) }
}

impl Jobs {
    pub fn new(threads: usize, generator: Arc<Generator>, storage: Arc<WorldStorage>) -> Self {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads.max(1))
            .thread_name(|i| format!("chunkgen-{i}"))
            .build()
            .expect("building chunk worker pool");
        let (tx, rx) = crossbeam_channel::unbounded();
        Self { pool, tx, rx, generator, storage, in_flight: 0, closing: Arc::default(), stash: None }
    }

    pub fn in_flight(&self) -> usize {
        self.in_flight
    }

    pub fn load_chunk(&mut self, pos: ChunkPos) {
        self.in_flight += 1;
        let (g, s, tx) = (Arc::clone(&self.generator), Arc::clone(&self.storage), self.tx.clone());
        let closing = Arc::clone(&self.closing);
        self.pool.spawn(move || {
            if closing.load(Ordering::Relaxed) {
                drop(s);
                let _ = tx.send(JobResult::ChunkFailed(pos));
                return;
            }
            let r = std::panic::catch_unwind(AssertUnwindSafe(|| load_or_generate(&g, &s, pos)));
            drop(s);
            let _ = tx.send(match r {
                Ok(c) => JobResult::Chunk(c),
                Err(_) => JobResult::ChunkFailed(pos),
            });
        });
    }

    pub fn init_column(&mut self, col: ColumnPos) {
        self.in_flight += 1;
        let (g, s, tx) = (Arc::clone(&self.generator), Arc::clone(&self.storage), self.tx.clone());
        let closing = Arc::clone(&self.closing);
        self.pool.spawn(move || {
            if closing.load(Ordering::Relaxed) {
                drop(s);
                let _ = tx.send(JobResult::ColumnFailed(col));
                return;
            }
            let r = std::panic::catch_unwind(AssertUnwindSafe(|| init_column(&g, &s, col)));
            drop(s);
            let _ = tx.send(r.unwrap_or(JobResult::ColumnFailed(col)));
        });
    }

    /// Makes what's missing of a column that is to be kept.
    pub fn whole_column(&mut self, col: ColumnPos) {
        self.in_flight += 1;
        let (g, s, tx) = (Arc::clone(&self.generator), Arc::clone(&self.storage), self.tx.clone());
        let closing = Arc::clone(&self.closing);
        self.pool.spawn(move || {
            let whole = (!closing.load(Ordering::Relaxed))
                .then(|| std::panic::catch_unwind(AssertUnwindSafe(|| whole_column(&g, &s, col))).ok())
                .flatten();
            drop(s);
            let _ = tx.send(JobResult::Whole(col, whole));
        });
    }

    /// Blocks until a result is available or `deadline` passes. Returns
    /// whether one is available; it is handed out by the next `try_recv`.
    pub fn wait(&mut self, deadline: std::time::Instant) -> bool {
        if self.stash.is_none() {
            self.stash = self.rx.recv_deadline(deadline).ok();
        }
        self.stash.is_some()
    }

    pub fn try_recv(&mut self) -> Option<JobResult> {
        let r = self.stash.take().or_else(|| self.rx.try_recv().ok());
        if r.is_some() {
            self.in_flight -= 1;
        }
        r
    }
}

/// Waits for running work to let go of the world's files, so that it can be
/// opened again right away.
impl Drop for Jobs {
    fn drop(&mut self) {
        self.closing.store(true, Ordering::Relaxed);
        while self.in_flight > 0 {
            if self.try_recv().is_none() && !self.wait(std::time::Instant::now() + std::time::Duration::from_secs(5)) {
                break;
            }
        }
    }
}
