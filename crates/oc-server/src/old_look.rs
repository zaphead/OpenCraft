//! Works out what land from an earlier generator looks like from afar, for
//! players' games, which can't generate it (see `oc_worldgen`'s `old.rs`).

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;

use glam::{IVec2, IVec3};
use oc_core::{ChunkPos, codec};
use oc_protocol::{Connection, ServerMsg};
use oc_worldgen::islands::old::{OLD_SIZE, coarse};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::Server;
use crate::storage::WorldStorage;

/// How many parts of it a player is sent each tick.
const PER_TICK: usize = 8;

type Looks = Vec<(IVec3, Arc<[u8]>)>;

/// It takes a moment, so a thread sees to it.
pub(crate) struct OldLooks {
    all: Arc<OnceLock<Looks>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl OldLooks {
    /// `None` if there's no such land.
    pub fn start(storage: &Arc<WorldStorage>, columns: &FxHashSet<IVec2>) -> Option<Self> {
        if columns.is_empty() {
            return None;
        }
        let (all, stop) = (Arc::new(OnceLock::new()), Arc::new(AtomicBool::new(false)));
        let (to, stopped, storage, columns) = (Arc::clone(&all), Arc::clone(&stop), Arc::clone(storage), columns.clone());
        let thread = std::thread::Builder::new().name("old-look".into()).spawn(move || {
            let t = std::time::Instant::now();
            if let Some(looks) = draw(&storage, &columns, &stopped) {
                let bytes: usize = looks.iter().map(|l| l.1.len()).sum();
                tracing::info!(parts = looks.len(), bytes, ms = t.elapsed().as_millis() as u64, "drew the old land for seeing it from afar");
                let _ = to.set(looks);
            }
        });
        match thread {
            Ok(t) => Some(Self { all, stop, thread: Some(t) }),
            Err(e) => {
                tracing::error!("the old land won't be seen from afar: {e}");
                None
            }
        }
    }
}

impl Drop for OldLooks {
    fn drop(&mut self) {
        // It holds on to the world's files.
        self.stop.store(true, Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn draw(storage: &WorldStorage, columns: &FxHashSet<IVec2>, stop: &AtomicBool) -> Option<Looks> {
    let chunks = storage.all_chunks().inspect_err(|e| tracing::error!("listing the old land: {e}")).ok()?;
    let mut parts: FxHashMap<IVec3, Vec<ChunkPos>> = FxHashMap::default();
    for c in chunks {
        let col = c.column();
        if col.1 == 1 && columns.contains(&col.0) {
            parts.entry(c.0.div_euclid(IVec3::splat(2))).or_default().push(c);
        }
    }
    let mut out = Vec::with_capacity(parts.len());
    for (at, chunks) in parts {
        if stop.load(Ordering::Relaxed) {
            return None;
        }
        let mut eight = [const { None }; 8];
        for c in chunks {
            let q = c.0 - at * 2;
            eight[(q.y * 4 + q.z * 2 + q.x) as usize] = storage.load_chunk(c).map(|c| c.blocks);
        }
        out.extend(coarse(&eight).map(|b| (at, codec::encode_blocks(&b).into())));
    }
    Some(out)
}

impl Server {
    /// Sends a player some more of it, nearest first.
    pub(crate) fn send_old_look(&mut self, ci: usize) {
        let Some(all) = self.old_look.as_ref().and_then(|o| o.all.get()) else { return };
        let c = &mut self.clients[ci];
        let left = c.old_looks_left.get_or_insert_with(|| {
            let here = c.state.pos;
            let mut order: Vec<u32> = (0..all.len() as u32).collect();
            let far = |i: &u32| ((all[*i as usize].0.as_dvec3() + 0.5) * OLD_SIZE as f64).distance_squared(here);
            order.sort_by(|a, b| far(b).total_cmp(&far(a)));
            order
        });
        for _ in 0..PER_TICK {
            let Some(i) = left.pop() else { break };
            let (at, data) = &all[i as usize];
            if let Some(f) = &c.flow {
                f.wait(data.len());
            }
            c.conn.send(ServerMsg::OldLook { at: *at, data: Arc::clone(data), left: left.len() as u32 });
        }
    }
}
