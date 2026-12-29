//! World persistence.
//!
//! ```text
//! <world>/level.json            seed, time, players, block registry names
//! <world>/places.bin            the sea, dry rooms, rafts, machines, what players built
//! <world>/things.bin            chests and lost bags
//! <world>/session.lock          exclusive lock while a server has the world open
//! <world>/chunks/c.X.Y.Z.ocr    8×8×8 chunks per region (edited chunks only)
//! <world>/columns/h.X.Z.ocr     16×16 column heightmaps per region (u.X.Z.ocr: upper layer)
//! ```
//!
//! Only chunks that differ from the generator are saved; everything else is
//! regenerated deterministically. Writes happen on a dedicated I/O thread.
//! Queued-but-unwritten records are served from memory so a chunk unloaded
//! and reloaded quickly never reads stale data.

pub mod region;

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{Context, Result, bail};
use crossbeam_channel::{Receiver, Sender};
use glam::IVec3;
use oc_core::{BlockId, BlockStorage, CHUNK_AREA, ChunkPos, ColumnPos, GameMode, Inventory, ItemId, ItemStack, codec};
use oc_worldgen::WorldKind;
use parking_lot::Mutex;
use region::RegionFile;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

const CHUNK_REGION_BITS: i32 = 3;
const COLUMN_REGION_BITS: i32 = 4;
const CHUNK_SLOTS: usize = 1 << (3 * CHUNK_REGION_BITS);
const COLUMN_SLOTS: usize = 1 << (2 * COLUMN_REGION_BITS);
const MAX_OPEN_REGIONS: usize = 128;
pub const LEVEL_FORMAT: u32 = 1;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SavedPlayer {
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub flying: bool,
    /// Written by older versions, before game modes.
    #[serde(default, skip_serializing)]
    pub spectator: bool,
    #[serde(default)]
    pub mode: Option<GameMode>,
    /// Inventory slots (hotbar first); `None` for empty slots.
    #[serde(default)]
    pub inventory: Vec<Option<SavedStack>>,
    #[serde(default)]
    pub selected: u8,
    /// Health, food and air.
    #[serde(default)]
    pub vitals: Option<[f32; 3]>,
}

impl SavedPlayer {
    pub fn game_mode(&self) -> GameMode {
        match (self.mode, self.spectator) {
            (Some(m), _) => m,
            (None, true) => GameMode::Spectator,
            // Saves from before survival existed: those players were
            // building with unlimited blocks.
            (None, false) => GameMode::Creative,
        }
    }

    pub fn load_inventory(&self) -> Inventory {
        let mut inv = Inventory::default();
        for (slot, saved) in inv.slots.iter_mut().zip(&self.inventory) {
            *slot = saved.as_ref().and_then(SavedStack::load);
        }
        inv.selected = self.selected;
        inv.sanitize();
        inv
    }

    pub fn store_inventory(&mut self, inv: &Inventory) {
        self.inventory = inv.slots.iter().map(|s| s.map(SavedStack::from)).collect();
        while self.inventory.last().is_some_and(Option::is_none) {
            self.inventory.pop();
        }
        self.selected = inv.selected;
    }
}

/// An item stack saved by item name, so item ids can change between versions.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SavedStack {
    pub item: String,
    pub count: u8,
    #[serde(default, skip_serializing_if = "is_zero")]
    pub damage: u16,
}

fn is_zero(v: &u16) -> bool {
    *v == 0
}

impl SavedStack {
    pub fn load(&self) -> Option<ItemStack> {
        let item = ItemId::by_name(&self.item)?;
        (self.count > 0).then_some(ItemStack { item, count: self.count.min(item.def().max_stack), damage: self.damage })
    }
}

impl From<ItemStack> for SavedStack {
    fn from(s: ItemStack) -> Self {
        Self { item: s.item.def().name.to_string(), count: s.count, damage: s.damage }
    }
}

/// A dropped item lying in the world.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SavedItem {
    pub pos: [f64; 3],
    pub stack: SavedStack,
    /// Seconds it has existed (items despawn after a while).
    pub age: f32,
    /// Seconds before it can be picked up.
    #[serde(default)]
    pub pickup_delay: f32,
}


#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LevelMeta {
    pub format: u32,
    pub seed: u64,
    pub generator_version: u32,
    pub time_ticks: u64,
    pub spawn: [f64; 3],
    pub block_names: Vec<String>,
    #[serde(default)]
    pub players: BTreeMap<String, SavedPlayer>,
    /// Mode for players joining for the first time.
    #[serde(default)]
    pub default_mode: GameMode,
    #[serde(default)]
    pub items: Vec<SavedItem>,
    /// Worlds from before the two places are classic.
    #[serde(default)]
    pub kind: WorldKind,
}

impl LevelMeta {
    /// The two places were laid out differently when this world was made:
    /// land not yet saved won't meet what is.
    pub fn outdated(&self) -> bool {
        self.kind == WorldKind::TwoPlaces && self.generator_version != oc_worldgen::GENERATOR_VERSION
    }
}

/// Reads a world's `level.json` without opening (or locking) the world,
/// for world lists.
pub fn read_level_meta(dir: &Path) -> Result<LevelMeta> {
    let path = dir.join("level.json");
    let text = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    serde_json::from_slice(&text).context("parsing level.json")
}

enum IoCmd {
    Chunk(ChunkPos, Arc<[u8]>),
    Column(ColumnPos, Arc<[u8]>),
    Level(Vec<u8>),
    /// A file of its own, by name.
    Side(&'static str, Vec<u8>),
    Flush(Sender<()>),
}

type RegionMap<K> = Mutex<FxHashMap<K, Arc<Mutex<RegionFile>>>>;

struct Shared {
    dir: PathBuf,
    chunk_regions: RegionMap<IVec3>,
    column_regions: RegionMap<IVec3>,
    pending_chunks: Mutex<FxHashMap<ChunkPos, Arc<[u8]>>>,
    pending_columns: Mutex<FxHashMap<ColumnPos, Arc<[u8]>>>,
    /// Saved block id -> current id; `None` if the registry is unchanged.
    remap: Option<Vec<BlockId>>,
}

pub struct WorldStorage {
    shared: Arc<Shared>,
    io_tx: Option<Sender<IoCmd>>,
    io_thread: Option<JoinHandle<()>>,
    _lock: File,
}

fn chunk_region(pos: ChunkPos) -> (IVec3, usize) {
    let r = pos.0 >> CHUNK_REGION_BITS;
    let l = pos.0 & ((1 << CHUNK_REGION_BITS) - 1);
    let slot = (l.x | (l.z << CHUNK_REGION_BITS) | (l.y << (2 * CHUNK_REGION_BITS))) as usize;
    (r, slot)
}

/// Region key (x, z, layer) and slot of a column.
fn column_region(pos: ColumnPos) -> (IVec3, usize) {
    let r = pos.0 >> COLUMN_REGION_BITS;
    let l = pos.0 & ((1 << COLUMN_REGION_BITS) - 1);
    (IVec3::new(r.x, r.y, pos.1 as i32), (l.x | (l.y << COLUMN_REGION_BITS)) as usize)
}

impl Shared {
    fn region<K: Copy + Eq + std::hash::Hash>(
        map: &RegionMap<K>,
        key: K,
        path: impl FnOnce() -> PathBuf,
        slots: usize,
        create: bool,
    ) -> std::io::Result<Option<Arc<Mutex<RegionFile>>>> {
        let mut m = map.lock();
        if let Some(r) = m.get(&key) {
            return Ok(Some(Arc::clone(r)));
        }
        let path = path();
        if !create && !path.exists() {
            return Ok(None);
        }
        if m.len() >= MAX_OPEN_REGIONS {
            // Close regions nobody else is holding.
            let idle: Vec<K> = m.iter().filter(|(_, r)| Arc::strong_count(r) == 1).map(|(k, _)| *k).collect();
            for k in idle.into_iter().take(MAX_OPEN_REGIONS / 2) {
                m.remove(&k);
            }
        }
        let r = Arc::new(Mutex::new(RegionFile::open(&path, slots)?));
        m.insert(key, Arc::clone(&r));
        Ok(Some(r))
    }

    fn chunk_region_file(&self, r: IVec3, create: bool) -> std::io::Result<Option<Arc<Mutex<RegionFile>>>> {
        Self::region(
            &self.chunk_regions,
            r,
            || self.dir.join("chunks").join(format!("c.{}.{}.{}.ocr", r.x, r.y, r.z)),
            CHUNK_SLOTS,
            create,
        )
    }

    fn column_region_file(&self, r: IVec3, create: bool) -> std::io::Result<Option<Arc<Mutex<RegionFile>>>> {
        Self::region(
            &self.column_regions,
            r,
            || self.dir.join("columns").join(format!("{}.{}.{}.ocr", if r.z == 0 { "h" } else { "u" }, r.x, r.y)),
            COLUMN_SLOTS,
            create,
        )
    }
}

impl WorldStorage {
    /// Opens (or creates) a world directory. Returns the storage and the
    /// level metadata; `new_meta` builds metadata for a fresh world.
    pub fn open(dir: &Path, new_meta: impl FnOnce() -> LevelMeta) -> Result<(Self, LevelMeta)> {
        std::fs::create_dir_all(dir.join("chunks"))?;
        std::fs::create_dir_all(dir.join("columns"))?;
        let lock = File::create(dir.join("session.lock"))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => bail!("world {} is already open in another process", dir.display()),
            Err(std::fs::TryLockError::Error(e)) => return Err(e.into()),
        }

        let level_path = dir.join("level.json");
        let meta = if level_path.exists() {
            let text = std::fs::read(&level_path).with_context(|| format!("reading {}", level_path.display()))?;
            let mut meta: LevelMeta = serde_json::from_slice(&text).context("parsing level.json")?;
            if meta.format != LEVEL_FORMAT {
                bail!("unsupported level format {}", meta.format);
            }
            // New blocks only ever go on the end, so older saves' ids still
            // hold; from now on this world may contain the new ones too.
            let current = oc_core::block::registry_names();
            if current.starts_with(&meta.block_names) {
                meta.block_names = current;
            }
            meta
        } else {
            let meta = new_meta();
            write_atomic(&level_path, &serde_json::to_vec_pretty(&meta)?)?;
            meta
        };

        let current = oc_core::block::registry_names();
        let remap = if meta.block_names == current { None } else { Some(oc_core::block::build_remap(&meta.block_names)) };
        if remap.is_some() {
            tracing::info!("block registry changed since this world was saved; remapping ids");
        }

        let shared = Arc::new(Shared {
            dir: dir.to_path_buf(),
            chunk_regions: Mutex::new(FxHashMap::default()),
            column_regions: Mutex::new(FxHashMap::default()),
            pending_chunks: Mutex::new(FxHashMap::default()),
            pending_columns: Mutex::new(FxHashMap::default()),
            remap,
        });
        let (io_tx, io_rx) = crossbeam_channel::unbounded();
        let io_shared = Arc::clone(&shared);
        let io_thread = std::thread::Builder::new()
            .name("world-io".into())
            .spawn(move || io_loop(io_shared, io_rx))
            .context("spawning world I/O thread")?;
        Ok((Self { shared, io_tx: Some(io_tx), io_thread: Some(io_thread), _lock: lock }, meta))
    }

    pub fn dir(&self) -> &Path {
        &self.shared.dir
    }

    /// Loads a saved chunk. Corrupt data is logged and treated as absent.
    pub fn load_chunk(&self, pos: ChunkPos) -> Option<BlockStorage> {
        let pending = self.shared.pending_chunks.lock().get(&pos).cloned();
        let bytes: Vec<u8> = match pending {
            Some(b) => {
                // Pending writes are already in the current id space.
                return decode_logged(pos, &b, None);
            }
            None => {
                let (r, slot) = chunk_region(pos);
                let region = match self.shared.chunk_region_file(r, false) {
                    Ok(Some(r)) => r,
                    Ok(None) => return None,
                    Err(e) => {
                        tracing::error!(?pos, "opening chunk region: {e}");
                        return None;
                    }
                };
                let res = region.lock().read(slot);
                match res {
                    Ok(Some(b)) => b,
                    Ok(None) => return None,
                    Err(e) => {
                        tracing::error!(?pos, "reading chunk: {e}; regenerating");
                        return None;
                    }
                }
            }
        };
        decode_logged(pos, &bytes, self.shared.remap.as_deref())
    }

    pub fn load_column(&self, pos: ColumnPos) -> Option<Box<[i32; CHUNK_AREA]>> {
        if let Some(b) = self.shared.pending_columns.lock().get(&pos).cloned() {
            return codec::decode_heights(&b).ok();
        }
        let (r, slot) = column_region(pos);
        let region = self.shared.column_region_file(r, false).ok().flatten()?;
        let res = region.lock().read(slot);
        match res {
            Ok(Some(b)) => match codec::decode_heights(&b) {
                Ok(h) => Some(h),
                Err(e) => {
                    tracing::error!(?pos, "decoding column: {e}");
                    None
                }
            },
            Ok(None) => None,
            Err(e) => {
                tracing::error!(?pos, "reading column: {e}");
                None
            }
        }
    }

    /// Queues an encoded chunk (see `codec::encode_blocks`) for writing.
    pub fn save_chunk(&self, pos: ChunkPos, encoded: Arc<[u8]>) {
        self.shared.pending_chunks.lock().insert(pos, Arc::clone(&encoded));
        self.send(IoCmd::Chunk(pos, encoded));
    }

    pub fn save_column(&self, pos: ColumnPos, heights: &[i32]) {
        let encoded: Arc<[u8]> = codec::encode_heights(heights).into();
        self.shared.pending_columns.lock().insert(pos, Arc::clone(&encoded));
        self.send(IoCmd::Column(pos, encoded));
    }

    pub fn save_level(&self, meta: &LevelMeta) {
        match serde_json::to_vec_pretty(meta) {
            Ok(bytes) => self.send(IoCmd::Level(bytes)),
            Err(e) => tracing::error!("serialising level: {e}"),
        }
    }

    /// Writes one of the world's other files.
    pub fn save_side(&self, name: &'static str, bytes: Vec<u8>) {
        self.send(IoCmd::Side(name, bytes));
    }

    pub fn load_side(&self, name: &str) -> Option<Vec<u8>> {
        std::fs::read(self.shared.dir.join(name)).ok()
    }

    /// Blocks until every queued write is on disk.
    pub fn flush(&self) {
        let (tx, rx) = crossbeam_channel::bounded(1);
        self.send(IoCmd::Flush(tx));
        let _ = rx.recv();
    }

    fn send(&self, cmd: IoCmd) {
        if let Some(tx) = &self.io_tx
            && tx.send(cmd).is_err() {
                tracing::error!("world I/O thread is gone; data was not saved");
            }
    }
}

impl Drop for WorldStorage {
    fn drop(&mut self) {
        self.io_tx.take();
        if let Some(t) = self.io_thread.take() {
            let _ = t.join();
        }
    }
}

fn decode_logged(pos: ChunkPos, bytes: &[u8], remap: Option<&[BlockId]>) -> Option<BlockStorage> {
    match codec::decode_blocks(bytes, remap) {
        Ok(b) => Some(b),
        Err(e) => {
            tracing::error!(?pos, "decoding saved chunk: {e}; regenerating");
            None
        }
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("json.tmp");
    {
        let mut f = File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

fn io_loop(shared: Arc<Shared>, rx: Receiver<IoCmd>) {
    let mut touched_chunks: FxHashMap<IVec3, Arc<Mutex<RegionFile>>> = FxHashMap::default();
    let mut touched_columns: FxHashMap<IVec3, Arc<Mutex<RegionFile>>> = FxHashMap::default();
    let sync_all = |c: &mut FxHashMap<IVec3, Arc<Mutex<RegionFile>>>, h: &mut FxHashMap<IVec3, Arc<Mutex<RegionFile>>>| {
        for r in c.values().map(|r| r.lock().sync()).chain(h.values().map(|r| r.lock().sync())) {
            if let Err(e) = r {
                tracing::error!("syncing region: {e}");
            }
        }
        c.clear();
        h.clear();
    };
    for cmd in rx {
        match cmd {
            IoCmd::Chunk(pos, bytes) => {
                let (r, slot) = chunk_region(pos);
                match shared.chunk_region_file(r, true) {
                    Ok(Some(region)) => {
                        if let Err(e) = region.lock().write(slot, &bytes) {
                            tracing::error!(?pos, "writing chunk: {e}");
                        }
                        touched_chunks.insert(r, region);
                    }
                    Ok(None) => {}
                    Err(e) => tracing::error!(?pos, "opening chunk region for write: {e}"),
                }
                let mut p = shared.pending_chunks.lock();
                if p.get(&pos).is_some_and(|b| Arc::ptr_eq(b, &bytes)) {
                    p.remove(&pos);
                }
            }
            IoCmd::Column(pos, bytes) => {
                let (r, slot) = column_region(pos);
                match shared.column_region_file(r, true) {
                    Ok(Some(region)) => {
                        if let Err(e) = region.lock().write(slot, &bytes) {
                            tracing::error!(?pos, "writing column: {e}");
                        }
                        touched_columns.insert(r, region);
                    }
                    Ok(None) => {}
                    Err(e) => tracing::error!(?pos, "opening column region for write: {e}"),
                }
                let mut p = shared.pending_columns.lock();
                if p.get(&pos).is_some_and(|b| Arc::ptr_eq(b, &bytes)) {
                    p.remove(&pos);
                }
            }
            IoCmd::Level(bytes) => {
                // Region data first, so level.json never references unsaved state.
                sync_all(&mut touched_chunks, &mut touched_columns);
                if let Err(e) = write_atomic(&shared.dir.join("level.json"), &bytes) {
                    tracing::error!("writing level.json: {e}");
                }
            }
            IoCmd::Side(name, bytes) => {
                if let Err(e) = write_atomic(&shared.dir.join(name), &bytes) {
                    tracing::error!("writing {name}: {e}");
                }
            }
            IoCmd::Flush(done) => {
                sync_all(&mut touched_chunks, &mut touched_columns);
                let _ = done.send(());
            }
        }
    }
    sync_all(&mut touched_chunks, &mut touched_columns);
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;

    fn meta() -> LevelMeta {
        LevelMeta {
            format: LEVEL_FORMAT,
            seed: 1,
            generator_version: 1,
            time_ticks: 0,
            spawn: [0.0; 3],
            block_names: oc_core::block::registry_names(),
            players: BTreeMap::new(),
            default_mode: GameMode::Survival,
            items: Vec::new(),
            kind: WorldKind::Classic,
        }
    }

    #[test]
    fn chunks_and_columns_persist_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let pos = ChunkPos::new(-9, 3, 17);
        let col = ColumnPos::new(-40, 7);
        let mut blocks = BlockStorage::Uniform(STONE);
        blocks.set(5, LAMP);
        let heights: Vec<i32> = (0..CHUNK_AREA as i32).collect();
        {
            let (s, _) = WorldStorage::open(dir.path(), meta).unwrap();
            s.save_chunk(pos, codec::encode_blocks(&blocks).into());
            s.save_column(col, &heights);
            // Served from the pending map even before the I/O thread writes.
            assert_eq!(s.load_chunk(pos).unwrap().get(5), LAMP);
            s.flush();
        }
        let (s, m) = WorldStorage::open(dir.path(), || panic!("should load existing meta")).unwrap();
        assert_eq!(m.seed, 1);
        let loaded = s.load_chunk(pos).unwrap();
        assert_eq!(loaded.get(5), LAMP);
        assert_eq!(loaded.get(6), STONE);
        assert_eq!(&s.load_column(col).unwrap()[..], &heights[..]);
        assert!(s.load_chunk(ChunkPos::new(0, 0, 0)).is_none());
    }

    #[test]
    fn second_open_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (_a, _) = WorldStorage::open(dir.path(), meta).unwrap();
        assert!(WorldStorage::open(dir.path(), meta).is_err());
    }
}
