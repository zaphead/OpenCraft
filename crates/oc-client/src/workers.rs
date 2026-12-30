//! Client background work: decoding + lighting incoming chunks and meshing.
//! The main thread keeps the number of jobs in flight small and dispatches
//! nearest-first, so priorities stay responsive.

use std::sync::Arc;
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender};
use oc_core::world::Heights;
use oc_core::{BlockStorage, ChunkPos, LightStorage, codec, light};

use crate::mesher::{self, BlockTable, MeshData, MeshInput};

pub enum WorkResult {
    Prepared {
        id: u64,
        pos: ChunkPos,
        blocks: Arc<BlockStorage>,
        light: Arc<LightStorage>,
        heights_version: u64,
    },
    PrepareFailed {
        id: u64,
        pos: ChunkPos,
        error: String,
    },
    Meshed {
        pos: ChunkPos,
        mesh: Box<MeshData>,
        micros: u32,
    },
}

pub struct Workers {
    pool: rayon::ThreadPool,
    tx: Sender<WorkResult>,
    rx: Receiver<WorkResult>,
    table: Arc<BlockTable>,
}

impl Workers {
    pub fn new(threads: usize, table: BlockTable) -> Self {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads.max(1))
            .thread_name(|i| format!("client-worker-{i}"))
            .build()
            .expect("client worker pool");
        let (tx, rx) = crossbeam_channel::unbounded();
        Self { pool, tx, rx, table: Arc::new(table) }
    }

    pub fn table(&self) -> &BlockTable {
        &self.table
    }

    pub fn threads(&self) -> usize {
        self.pool.current_num_threads()
    }

    /// Decodes a chunk payload and lights it in isolation.
    pub fn prepare(&self, id: u64, pos: ChunkPos, data: Arc<[u8]>, heights: Heights, heights_version: u64) {
        let tx = self.tx.clone();
        self.pool.spawn(move || {
            let r = match codec::decode_blocks(&data, None) {
                Ok(blocks) => {
                    let light = light::compute_internal(pos, &blocks, &heights);
                    WorkResult::Prepared { id, pos, blocks: Arc::new(blocks), light: Arc::new(light), heights_version }
                }
                Err(e) => WorkResult::PrepareFailed { id, pos, error: e.to_string() },
            };
            let _ = tx.send(r);
        });
    }

    pub fn mesh(&self, input: MeshInput) {
        let tx = self.tx.clone();
        let table = Arc::clone(&self.table);
        self.pool.spawn(move || {
            let t = Instant::now();
            let mesh = Box::new(mesher::mesh_chunk(&input, &table));
            let micros = t.elapsed().as_micros() as u32;
            let _ = tx.send(WorkResult::Meshed { pos: input.pos, mesh, micros });
        });
    }

    pub fn try_recv(&self) -> Option<WorkResult> {
        self.rx.try_recv().ok()
    }
}
