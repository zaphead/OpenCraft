//! What changed land looks like from afar. Players' games draw distant land
//! from the seed, which knows nothing of what anybody has built or dug, so
//! they're sent small pictures of wherever that is (see `oc_worldgen`'s
//! `old.rs`). A thread draws them, some moments after things have changed.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;

use crossbeam_channel::{Receiver, Sender, unbounded};
use glam::IVec3;
use oc_core::blocks::AIR;
use oc_core::{BlockId, BlockStorage, CHUNK_VOLUME, ChunkPos, codec, season};
use oc_protocol::{Connection, ServerMsg};
use oc_worldgen::Generator;
use oc_worldgen::islands::old::{OLD_SIZE, coarse, layer_of};
use oc_worldgen::islands::sketch::Layer;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::storage::WorldStorage;
use crate::{Server, TICK_RATE};

/// How long after a change a part is drawn, for more to come along with it.
const AFTER: u64 = 3 * TICK_RATE as u64;
/// How many parts may be on their way to be drawn at once.
const AT_ONCE: usize = 8;
/// How many a player is sent each tick.
const PER_TICK: usize = 8;
/// Parts of the stony world lower than this are under all there is to see.
const LOWEST: i32 = -3;

/// The chunks of a part that are loaded, as they are.
type Eight = [Option<Arc<BlockStorage>>; 8];

pub(crate) struct Looks {
    ask: Sender<(IVec3, Eight)>,
    news: Receiver<(IVec3, Arc<[u8]>)>,
    /// Every part that anybody has changed.
    all: FxHashMap<IVec3, Arc<[u8]>>,
    /// When parts were changed that haven't been drawn since.
    changed: FxHashMap<IVec3, u64>,
    drawing: usize,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Looks {
    /// Begins with what was changed in earlier sessions.
    pub fn start(storage: &Arc<WorldStorage>, generator: &Arc<Generator>) -> Self {
        let (ask, asks) = unbounded::<(IVec3, Eight)>();
        let (tell, news) = unbounded();
        let stop = Arc::new(AtomicBool::new(false));
        let (storage, generator, stopped) = (Arc::clone(storage), Arc::clone(generator), Arc::clone(&stop));
        let thread = std::thread::Builder::new().name("looks".into()).spawn(move || {
            let draw = |at: IVec3, eight: Eight| tell.send((at, draw(&storage, &generator, at, eight))).is_ok();
            let mut before = before(&storage);
            loop {
                // What has just changed goes first.
                let next = match before.is_empty() {
                    true => asks.recv().ok(),
                    false => asks.try_recv().ok().or_else(|| before.pop().map(|at| (at, Eight::default()))),
                };
                let Some((at, eight)) = next else { break };
                if stopped.load(Ordering::Relaxed) || !draw(at, eight) {
                    break;
                }
            }
        });
        let thread = thread.inspect_err(|e| tracing::error!("nothing built will be seen from afar: {e}")).ok();
        Self { ask, news, all: FxHashMap::default(), changed: FxHashMap::default(), drawing: 0, stop, thread }
    }
}

impl Drop for Looks {
    fn drop(&mut self) {
        // It holds on to the world's files, and ends with its last question.
        self.stop.store(true, Ordering::Relaxed);
        self.ask = unbounded().0;
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn part_of(c: ChunkPos) -> Option<IVec3> {
    let at = c.0.div_euclid(IVec3::splat(2));
    (layer_of(at) == Layer::Islands || at.y >= LOWEST).then_some(at)
}

fn chunks_of(at: IVec3) -> [ChunkPos; 8] {
    std::array::from_fn(|i| ChunkPos(at * 2 + IVec3::new(i as i32 & 1, i as i32 >> 2, i as i32 >> 1 & 1)))
}

/// The parts with something in them that isn't as it was generated.
fn before(storage: &WorldStorage) -> Vec<IVec3> {
    match storage.changed_chunks() {
        Ok(all) => all.into_iter().filter_map(part_of).collect::<FxHashSet<_>>().into_iter().collect(),
        Err(e) => {
            tracing::error!("listing what has been built: {e}");
            Vec::new()
        }
    }
}

fn draw(storage: &WorldStorage, generator: &Generator, at: IVec3, eight: Eight) -> Arc<[u8]> {
    let mut whole = eight;
    for (blocks, pos) in whole.iter_mut().zip(chunks_of(at)) {
        blocks.get_or_insert_with(|| Arc::new(storage.load_chunk(pos).map_or_else(|| generator.generate(pos), |c| c.blocks)));
    }
    // Even nothing at all is worth telling: something may have been there.
    codec::encode_blocks(&coarse(&whole).unwrap_or(BlockStorage::Uniform(AIR))).into()
}

/// Whoever draws it from afar puts the season on it themselves.
fn out_of_season(blocks: &Arc<BlockStorage>) -> Arc<BlockStorage> {
    let plain = |b: BlockId| if season::snow_in(b).is_some() { AIR } else { season::undressed(b) };
    if blocks.palette().iter().all(|b| plain(*b) == *b) {
        return Arc::clone(blocks);
    }
    let mut cells = vec![AIR; CHUNK_VOLUME];
    blocks.fill_dense(&mut cells);
    cells.iter_mut().for_each(|b| *b = plain(*b));
    Arc::new(BlockStorage::from_dense(&cells))
}

impl Server {
    /// Has what changed drawn anew, and hands it to everybody.
    pub(crate) fn tick_looks(&mut self) {
        let looks = &mut self.looks;
        for c in self.world.changed.drain() {
            if let Some(at) = part_of(c) {
                looks.changed.entry(at).or_insert(self.tick);
            }
        }
        let room = AT_ONCE.saturating_sub(looks.drawing);
        let due: Vec<IVec3> = looks.changed.iter().filter(|(_, t)| self.tick >= **t + AFTER).map(|(at, _)| *at).take(room).collect();
        for at in due {
            looks.changed.remove(&at);
            let eight = chunks_of(at).map(|c| self.world.chunks.get(&c).and_then(|s| s.ready()).map(|c| if self.world.seasons { out_of_season(&c.blocks) } else { Arc::clone(&c.blocks) }));
            looks.drawing += looks.ask.send((at, eight)).is_ok() as usize;
        }
        while let Ok((at, data)) = looks.news.try_recv() {
            looks.drawing = looks.drawing.saturating_sub(1);
            if looks.all.get(&at) != Some(&data) {
                looks.all.insert(at, data);
                for c in self.clients.iter_mut().filter(|c| !c.looks_left.contains(&at)) {
                    c.looks_left.push(at);
                }
            }
        }
    }

    /// Everything there is to send to somebody new, the nearest last.
    pub(crate) fn looks_from(&self, here: glam::DVec3) -> Vec<IVec3> {
        let mut all: Vec<IVec3> = self.looks.all.keys().copied().collect();
        let far = |at: &IVec3| ((at.as_dvec3() + 0.5) * OLD_SIZE as f64).distance_squared(here);
        all.sort_by(|a, b| far(b).total_cmp(&far(a)));
        all
    }

    /// Sends a player some of what they don't have.
    pub(crate) fn send_looks(&mut self, ci: usize) {
        let c = &mut self.clients[ci];
        for _ in 0..PER_TICK {
            let Some(at) = c.looks_left.pop() else { break };
            let Some(data) = self.looks.all.get(&at) else { continue };
            if let Some(f) = &c.flow {
                f.wait(data.len());
            }
            c.conn.send(ServerMsg::Look { at, data: Arc::clone(data) });
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::{Duration, Instant};

    use glam::DVec3;
    use oc_core::blocks::PLANKS;
    use oc_core::local_index;

    use super::*;
    use crate::play_tests::{Game, server};

    /// Waits till a player has been sent this block, in cells of two.
    fn shown(g: &mut Game, p: IVec3, wants: oc_core::BlockId) {
        let (part, cell) = (p.div_euclid(IVec3::splat(OLD_SIZE)), p.rem_euclid(IVec3::splat(OLD_SIZE)) / 2);
        let looks = |d: &Arc<[u8]>| codec::decode_blocks(d, None).unwrap().get(local_index(cell.x, cell.y, cell.z));
        let start = Instant::now();
        while g.s.looks.all.get(&part).map(looks) != Some(wants) || g.s.clients[0].looks_left.contains(&part) {
            assert!(start.elapsed() < Duration::from_secs(20), "{p} never came to be {}", wants.def().name);
            g.tick(1);
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn what_is_built_is_shown_to_whoever_is_far_away_and_after_coming_back() {
        let dir = tempfile::tempdir().unwrap();
        let mut g = Game::join(server(dir.path()), None);
        let c = g.floor();
        let p = c + IVec3::Y * 8;
        let bridge: Vec<_> = (0..12).map(|x| (p + IVec3::X * x, PLANKS)).collect();
        assert_eq!(g.s.set_blocks(&bridge), 12);
        // Off somewhere else before it's even been drawn.
        g.go(c.as_dvec3() + DVec3::new(900.0, 40.0, 0.0));
        shown(&mut g, p + IVec3::X * 4, PLANKS);
        g.s.shutdown();
        drop(g);
        let mut g = Game::join(server(dir.path()), None);
        shown(&mut g, p + IVec3::X * 4, PLANKS);
        // Taken down again it goes from sight.
        g.go(p.as_dvec3());
        let gone: Vec<_> = bridge.iter().map(|(p, _)| (*p, AIR)).collect();
        assert_eq!(g.s.set_blocks(&gone), 12);
        shown(&mut g, p + IVec3::X * 4, AIR);
    }
}
