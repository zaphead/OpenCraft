//! World persistence.
//!
//! ```text
//! <world>/level.json            seed, time, players, the world's block numbers
//! <world>/land.json             which land is kept for good (see `land.rs`)
//! <world>/world.bin             what was built and planted, animals, chests, furnaces, lost bags
//! <world>/session.lock          exclusive lock while a server has the world open
//! <world>/chunks/c.X.Y.Z.ocr    8×8×8 chunks per region
//! <world>/columns/h.X.Z.ocr     16×16 column heightmaps per region (u.X.Z.ocr: upper layer)
//! <world>/columns/n.X.Z.ocr     what else the generator knew of those columns (upper layer)
//! <world>/backups/              the world as it was before an update changed it, and now and then if it's shared
//! <world>/server/               for a shared world: its key, and who may join (see `access.rs`)
//! ```
//!
//! Land that people have been to is saved whole, and so is any other chunk
//! that has changed. The rest is generated again when it's needed. Writes
//! happen on a dedicated I/O thread. Queued-but-unwritten records are served
//! from memory so a chunk unloaded and reloaded quickly never reads stale data.
//!
//! Worlds have to survive updates. To change what's saved: add one to
//! `LEVEL_FORMAT`, add a step to `convert` that brings a world up from the
//! format before, and put a sample of the old format in `tests/worlds`.

pub mod backups;
pub mod region;

use std::collections::BTreeMap;
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::thread::JoinHandle;

use anyhow::{Context, Result, anyhow, bail};
use crossbeam_channel::{Receiver, Sender};
use glam::{IVec2, IVec3};
use oc_core::blocks::AIR;
use oc_core::world::Heights;
use oc_worldgen::islands::Nature;
use oc_core::block::Numbering;
use oc_core::{BlockStorage, ChunkPos, ColumnPos, GameMode, Inventory, ItemId, ItemStack, Terrain, codec};
use parking_lot::Mutex;
use region::{Data, RegionFile};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

const CHUNK_REGION_BITS: i32 = 3;
const COLUMN_REGION_BITS: i32 = 4;
const CHUNK_SLOTS: usize = 1 << (3 * CHUNK_REGION_BITS);
const COLUMN_SLOTS: usize = 1 << (2 * COLUMN_REGION_BITS);
const MAX_OPEN_REGIONS: usize = 128;
pub const LEVEL_FORMAT: u32 = 5;
/// The oldest format that can still be brought up to date.
pub const OLDEST_FORMAT: u32 = 3;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct SavedPlayer {
    pub pos: [f64; 3],
    pub yaw: f32,
    pub pitch: f32,
    pub flying: bool,
    pub mode: GameMode,
    /// Inventory slots (hotbar first); `None` for empty slots.
    pub inventory: Vec<Option<SavedStack>>,
    pub selected: u8,
    /// Health, food and air.
    pub vitals: [f32; 3],
    /// Names of everything they've ever held, for the field guide.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub found: Vec<String>,
}

impl SavedPlayer {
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
        let item = ItemId::saved(&self.item)?;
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
    pub pickup_delay: f32,
}


#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LevelMeta {
    pub format: u32,
    pub seed: u64,
    pub generator_version: u32,
    /// Worlds from before there was a choice don't say.
    #[serde(default)]
    pub terrain: Terrain,
    pub time_ticks: u64,
    pub spawn: [f64; 3],
    /// The world's own numbering of blocks: see `Numbering`.
    pub block_names: Vec<String>,
    pub players: BTreeMap<String, SavedPlayer>,
    /// Mode for players joining for the first time.
    pub default_mode: GameMode,
    pub items: Vec<SavedItem>,
}

/// Reads a world's `level.json` without opening (or locking) the world,
/// for world lists.
pub fn read_level_meta(dir: &Path) -> Result<LevelMeta> {
    #[derive(Deserialize)]
    struct Format {
        format: u32,
    }
    let path = dir.join("level.json");
    let text = std::fs::read(&path).with_context(|| format!("reading {}", path.display()))?;
    let Format { format } = serde_json::from_slice(&text).context("parsing level.json")?;
    if format > LEVEL_FORMAT {
        bail!("this world was last played in a newer version of the game");
    }
    if format < OLDEST_FORMAT {
        bail!("this world is from a version of the game that's too old to open");
    }
    serde_json::from_slice(&text).context("parsing level.json")
}

/// Brings a world's files up to this version's format, one step at a time.
/// It may be stopped at any point and started over, so nothing here may
/// depend on being done only once. `level.json` is written last, by the
/// caller; until then the world still counts as being of the old format.
fn convert(meta: &mut LevelMeta) {
    if meta.format == 3 {
        // Chunks and `world.bin` can be told apart from the older kind, and
        // `land.json` is made from what was saved when it isn't there.
        meta.format = 4;
    }
    if meta.format == 4 {
        // Only so that older versions don't open worlds whose land they
        // couldn't make.
        meta.format = 5;
    }
    debug_assert_eq!(meta.format, LEVEL_FORMAT);
}

/// Keeps anybody else from opening a world for as long as it's held.
fn lock(dir: &Path) -> Result<File> {
    let lock = File::create(dir.join("session.lock"))?;
    match lock.try_lock() {
        Ok(()) => Ok(lock),
        Err(std::fs::TryLockError::WouldBlock) => bail!("world {} is already open in another process", dir.display()),
        Err(std::fs::TryLockError::Error(e)) => Err(e.into()),
    }
}

/// Copies a world into its own `backups` folder before an update changes it.
fn back_up(dir: &Path, name: &str) -> Result<String> {
    let backups = dir.join("backups");
    let name = (1..).map(|n| if n == 1 { name.to_string() } else { format!("{name}-{n}") }).find(|n| !backups.join(n).exists()).unwrap();
    let to = backups.join(&name);
    let part = backups.join("unfinished");
    if part.exists() {
        std::fs::remove_dir_all(&part)?;
    }
    for sub in ["", "chunks", "columns"] {
        std::fs::create_dir_all(part.join(sub))?;
        let Ok(files) = std::fs::read_dir(dir.join(sub)) else { continue };
        for f in files {
            let f = f?;
            if f.file_type()?.is_file() && f.file_name() != "session.lock" {
                std::fs::copy(f.path(), part.join(sub).join(f.file_name()))?;
            }
        }
    }
    std::fs::rename(&part, &to)?;
    tracing::info!(to = %to.display(), "backed the world up");
    Ok(name)
}

enum IoCmd {
    /// Copies the world aside, then says what the copy is called.
    BackUp(Box<dyn FnOnce(Result<String>) + Send>),
    /// Marked if the generator would make the same again.
    Chunk(ChunkPos, Arc<[u8]>, bool),
    Column(ColumnPos, Arc<[u8]>),
    /// As generated, for where there's nothing yet.
    NewChunk(ChunkPos, Arc<[u8]>),
    NewColumn(ColumnPos, Arc<[u8]>),
    Nature(ColumnPos, Arc<[u8]>),
    Level(Vec<u8>),
    /// A file of its own, by name.
    Side(&'static str, Vec<u8>),
    Flush(Sender<()>),
}

type Region = Arc<Mutex<RegionFile>>;

/// Records of one sort, by position, in region files.
struct Store<P> {
    dir: PathBuf,
    slots: usize,
    /// Region key and slot of a position, and back.
    place: fn(P) -> (IVec3, usize),
    find: fn(IVec3, usize) -> P,
    /// File name of a region, and back.
    name: fn(IVec3) -> String,
    parse: fn(&str) -> Option<IVec3>,
    regions: Mutex<FxHashMap<IVec3, Region>>,
    pending: Mutex<FxHashMap<P, Arc<[u8]>>>,
    /// Regions written to since they were last synced.
    touched: Mutex<FxHashMap<IVec3, Region>>,
}

/// Where a record was found.
enum Found {
    /// Still to be written, as today's blocks.
    Pending(Arc<[u8]>),
    Disk(region::Record),
}

impl<P: Copy + Eq + std::hash::Hash + std::fmt::Debug> Store<P> {
    fn region(&self, key: IVec3, create: bool) -> std::io::Result<Option<Region>> {
        let mut m = self.regions.lock();
        if let Some(r) = m.get(&key) {
            return Ok(Some(Arc::clone(r)));
        }
        let path = self.dir.join((self.name)(key));
        if !create && !path.exists() {
            return Ok(None);
        }
        if m.len() >= MAX_OPEN_REGIONS {
            // Close regions nobody else is holding.
            let idle: Vec<IVec3> = m.iter().filter(|(_, r)| Arc::strong_count(r) == 1).map(|(k, _)| *k).collect();
            for k in idle.into_iter().take(MAX_OPEN_REGIONS / 2) {
                m.remove(&k);
            }
        }
        let r = Arc::new(Mutex::new(RegionFile::open(&path, self.slots)?));
        m.insert(key, Arc::clone(&r));
        Ok(Some(r))
    }

    fn has(&self, pos: P) -> bool {
        self.pending.lock().contains_key(&pos) || self.on_disk(pos)
    }

    fn on_disk(&self, pos: P) -> bool {
        let (r, slot) = (self.place)(pos);
        self.region(r, false).ok().flatten().is_some_and(|r| r.lock().contains(slot))
    }

    /// A damaged record is logged, a copy of its file is put aside, and it
    /// counts as missing.
    fn get(&self, pos: P) -> Option<Found> {
        if let Some(b) = self.pending.lock().get(&pos).cloned() {
            return Some(Found::Pending(b));
        }
        let (r, slot) = (self.place)(pos);
        let read = self.region(r, false).and_then(|region| region.map_or(Ok(None), |region| region.lock().read(slot)));
        read.unwrap_or_else(|e| {
            self.damaged(pos, &e.to_string());
            None
        })
        .map(Found::Disk)
    }

    fn damaged(&self, pos: P, why: &str) {
        let path = self.dir.join((self.name)((self.place)(pos).0));
        let aside = path.with_extension("damaged");
        tracing::error!(?pos, "reading {}: {why}", path.display());
        if !aside.exists()
            && let Err(e) = std::fs::copy(&path, &aside)
        {
            tracing::error!("keeping a copy of it: {e}");
        }
    }

    fn write(&self, pos: P, bytes: &Arc<[u8]>, put: impl FnOnce(&mut RegionFile, usize) -> std::io::Result<()>) {
        let (r, slot) = (self.place)(pos);
        match self.region(r, true) {
            Ok(Some(region)) => {
                if let Err(e) = put(&mut region.lock(), slot) {
                    tracing::error!(?pos, "writing record: {e}");
                }
                self.touched.lock().insert(r, region);
            }
            Ok(None) => {}
            Err(e) => tracing::error!(?pos, "opening region for write: {e}"),
        }
        let mut p = self.pending.lock();
        if p.get(&pos).is_some_and(|b| Arc::ptr_eq(b, bytes)) {
            p.remove(&pos);
        }
    }

    fn sync(&self) {
        for (_, r) in self.touched.lock().drain() {
            if let Err(e) = r.lock().sync() {
                tracing::error!("syncing region: {e}");
            }
        }
    }

    /// Every record on disk.
    fn all(&self) -> std::io::Result<Vec<P>> {
        self.all_that(RegionFile::contains)
    }

    fn all_that(&self, counts: impl Fn(&RegionFile, usize) -> bool) -> std::io::Result<Vec<P>> {
        let mut out = Vec::new();
        for f in std::fs::read_dir(&self.dir)? {
            let Some(key) = f?.file_name().to_str().and_then(self.parse) else { continue };
            let Some(region) = self.region(key, false)? else { continue };
            let region = region.lock();
            out.extend((0..self.slots).filter(|i| counts(&region, *i)).map(|i| (self.find)(key, i)));
        }
        Ok(out)
    }

    fn remove(&self, pos: P) -> std::io::Result<()> {
        let (r, slot) = (self.place)(pos);
        if let Some(region) = self.region(r, false)? {
            region.lock().remove(slot)?;
            self.touched.lock().insert(r, region);
        }
        Ok(())
    }
}

struct Shared {
    dir: PathBuf,
    chunks: Store<ChunkPos>,
    columns: Store<ColumnPos>,
    natures: Store<ColumnPos>,
    numbers: Numbering,
    /// Whether the world's numbers are not today's.
    renumber: bool,
}

pub struct WorldStorage {
    shared: Arc<Shared>,
    io_tx: Option<Sender<IoCmd>>,
    io_thread: Option<JoinHandle<()>>,
    _lock: File,
}

/// Reads whole numbers out of a file name such as `c.-1.3.0.ocr`.
fn numbers<const N: usize>(name: &str, letter: &str) -> Option<[i32; N]> {
    let list: Vec<i32> = name.strip_prefix(letter)?.strip_prefix('.')?.strip_suffix(".ocr")?.split('.').map(|n| n.parse().ok()).collect::<Option<_>>()?;
    list.try_into().ok()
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

fn chunk_at(r: IVec3, slot: usize) -> ChunkPos {
    let (s, m) = (slot as i32, (1 << CHUNK_REGION_BITS) - 1);
    ChunkPos((r << CHUNK_REGION_BITS) + IVec3::new(s & m, s >> (2 * CHUNK_REGION_BITS), (s >> CHUNK_REGION_BITS) & m))
}

fn column_at(r: IVec3, slot: usize) -> ColumnPos {
    let s = slot as i32;
    ColumnPos((r.truncate() << COLUMN_REGION_BITS) + IVec2::new(s & ((1 << COLUMN_REGION_BITS) - 1), s >> COLUMN_REGION_BITS), r.z as u8)
}

impl Shared {
    fn new(dir: &Path, numbering: Numbering) -> Self {
        let columns = |name: fn(IVec3) -> String, parse: fn(&str) -> Option<IVec3>| Store {
            dir: dir.join("columns"),
            slots: COLUMN_SLOTS,
            place: column_region,
            find: column_at,
            name,
            parse,
            regions: Default::default(),
            pending: Default::default(),
            touched: Default::default(),
        };
        Self {
            dir: dir.to_path_buf(),
            chunks: Store {
                dir: dir.join("chunks"),
                slots: CHUNK_SLOTS,
                place: chunk_region,
                find: chunk_at,
                name: |r| format!("c.{}.{}.{}.ocr", r.x, r.y, r.z),
                parse: |s| numbers(s, "c").map(IVec3::from_array),
                regions: Default::default(),
                pending: Default::default(),
                touched: Default::default(),
            },
            columns: columns(
                |r| format!("{}.{}.{}.ocr", if r.z == 0 { "h" } else { "u" }, r.x, r.y),
                |s| numbers(s, "h").map(|[x, z]| IVec3::new(x, z, 0)).or_else(|| numbers(s, "u").map(|[x, z]| IVec3::new(x, z, 1))),
            ),
            natures: columns(|r| format!("n.{}.{}.ocr", r.x, r.y), |s| numbers(s, "n").map(|[x, z]| IVec3::new(x, z, 1))),
            renumber: !numbering.is_todays(),
            numbers: numbering,
        }
    }

    fn sync(&self) {
        self.chunks.sync();
        self.columns.sync();
        self.natures.sync();
    }

    /// Writes a chunk under the world's own block numbers.
    fn write_chunk(&self, pos: ChunkPos, bytes: &Arc<[u8]>, as_made: bool) {
        self.chunks.write(pos, bytes, |region, slot| {
            // One block all through, as most chunks of sky are.
            if bytes.len() < 32
                && let Ok(BlockStorage::Uniform(b)) = codec::decode_blocks(bytes, None)
            {
                return region.write_tiny(slot, self.numbers.store[b.0 as usize].0, as_made);
            }
            if self.renumber {
                let bytes = codec::renumber(bytes, &self.numbers.store).map_err(std::io::Error::other)?;
                return region.write(slot, &bytes, as_made);
            }
            region.write(slot, bytes, as_made)
        });
    }
}

/// A chunk from the save.
pub struct SavedChunk {
    pub blocks: BlockStorage,
    /// Whether anything has changed it since it was generated.
    pub touched: bool,
}

impl WorldStorage {
    /// Opens (or creates) a world directory. Returns the storage and the
    /// level metadata; `new_meta` builds metadata for a fresh world.
    pub fn open(dir: &Path, new_meta: impl FnOnce() -> LevelMeta) -> Result<(Self, LevelMeta)> {
        // Before anything is touched: is it one of ours?
        let level_path = dir.join("level.json");
        let known = level_path.exists();
        if known {
            read_level_meta(dir)?;
        }
        std::fs::create_dir_all(dir.join("chunks"))?;
        std::fs::create_dir_all(dir.join("columns"))?;
        let lock = lock(dir)?;

        let mut meta = if known { read_level_meta(dir)? } else { new_meta() };
        let numbers = Numbering::new(&meta.block_names)
            .map_err(|name| anyhow!("this world has blocks this version of the game doesn't support ({name})"))?;
        if known && meta.format < LEVEL_FORMAT {
            back_up(dir, &format!("format-{}", meta.format)).context("backing the world up before updating it")?;
            convert(&mut meta);
        }
        // New blocks get their numbers here, before anything is saved with them.
        meta.block_names.clone_from(&numbers.names);
        let bytes = serde_json::to_vec_pretty(&meta)?;
        if !std::fs::read(&level_path).is_ok_and(|old| old == bytes) {
            write_atomic(&level_path, &bytes)?;
        }

        let shared = Arc::new(Shared::new(dir, numbers));
        if shared.renumber {
            tracing::info!("the list of blocks has changed since this world was made; it keeps its own numbers");
        }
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

    /// Copies the world aside, under a name, before changing it for good.
    pub fn back_up(&self, name: &str) -> Result<()> {
        self.flush();
        back_up(&self.shared.dir, name).map(drop)
    }

    /// The same in the background, under today's date; older ones make room.
    pub fn back_up_dated(&self, done: impl FnOnce(Result<String>) + Send + 'static) {
        self.send(IoCmd::BackUp(Box::new(done)));
    }

    /// Loads a saved chunk. Damaged ones count as missing.
    pub fn load_chunk(&self, pos: ChunkPos) -> Option<SavedChunk> {
        let s = &self.shared;
        let (blocks, touched) = match s.chunks.get(pos)? {
            // Queued chunks have today's numbers already. They count as
            // changed, which at worst has their water looked over once.
            Found::Pending(b) => (codec::decode_blocks(&b, None), true),
            Found::Disk(r) => {
                let blocks = match r.data {
                    Data::Tiny(id) => Ok(BlockStorage::Uniform(s.numbers.load.get(id as usize).copied().unwrap_or(AIR))),
                    Data::Bytes(b) => codec::decode_blocks(&b, s.renumber.then_some(&s.numbers.load)),
                };
                (blocks, !r.mark)
            }
        };
        match blocks {
            Ok(blocks) => Some(SavedChunk { blocks, touched }),
            Err(e) => {
                s.chunks.damaged(pos, &e.to_string());
                None
            }
        }
    }

    pub fn has_chunk(&self, pos: ChunkPos) -> bool {
        self.shared.chunks.has(pos)
    }

    pub fn load_column(&self, pos: ColumnPos) -> Option<Heights> {
        let decoded = match self.shared.columns.get(pos)? {
            Found::Pending(b) => codec::decode_heights(&b),
            Found::Disk(region::Record { data: Data::Bytes(b), .. }) => codec::decode_heights(&b),
            Found::Disk(_) => return None,
        };
        decoded.map_err(|e| self.shared.columns.damaged(pos, &e.to_string())).ok()
    }

    pub fn has_column(&self, pos: ColumnPos) -> bool {
        self.shared.columns.has(pos)
    }

    /// What was written down of the generator that made a column.
    pub fn load_nature(&self, pos: ColumnPos) -> Option<Nature> {
        let bytes = match self.shared.natures.get(pos)? {
            Found::Pending(b) => b.to_vec(),
            Found::Disk(region::Record { data: Data::Bytes(b), .. }) => b,
            Found::Disk(_) => return None,
        };
        // Its first byte says how the rest is laid out.
        let read = match bytes.split_first() {
            Some((1, rest)) => postcard::from_bytes(rest).map_err(|e| e.to_string()),
            _ => Err("of an unknown kind".into()),
        };
        read.map_err(|e| self.shared.natures.damaged(pos, &e)).ok()
    }

    pub fn save_nature(&self, pos: ColumnPos, nature: &Nature) {
        match postcard::to_extend(nature, vec![1u8]) {
            Ok(b) => {
                let encoded: Arc<[u8]> = b.into();
                self.shared.natures.pending.lock().insert(pos, Arc::clone(&encoded));
                self.send(IoCmd::Nature(pos, encoded));
            }
            Err(e) => tracing::error!(?pos, "writing down a column's nature: {e}"),
        }
    }

    /// Queues an encoded chunk (see `codec::encode_blocks`) for writing.
    /// `touched`: something has changed it since it was generated.
    pub fn save_chunk(&self, pos: ChunkPos, encoded: Arc<[u8]>, touched: bool) {
        self.shared.chunks.pending.lock().insert(pos, Arc::clone(&encoded));
        self.send(IoCmd::Chunk(pos, encoded, !touched));
    }

    pub fn save_column(&self, pos: ColumnPos, heights: &Heights) {
        let encoded: Arc<[u8]> = codec::encode_heights(heights).into();
        self.shared.columns.pending.lock().insert(pos, Arc::clone(&encoded));
        self.send(IoCmd::Column(pos, encoded));
    }

    /// Queues a chunk just as it was generated, unless there's one already.
    /// Finding that out may have to wait for the disk, so it's left to the I/O
    /// thread. Anyone who asks before then has it generated again.
    pub fn save_new_chunk(&self, pos: ChunkPos, encoded: Arc<[u8]>) {
        self.send(IoCmd::NewChunk(pos, encoded));
    }

    pub fn save_new_column(&self, pos: ColumnPos, heights: &Heights) {
        self.send(IoCmd::NewColumn(pos, codec::encode_heights(heights).into()));
    }

    /// Everything on disk; what is still queued doesn't count.
    pub fn all_chunks(&self) -> std::io::Result<Vec<ChunkPos>> {
        self.shared.chunks.all()
    }

    /// Those that something has changed since they were generated.
    pub fn changed_chunks(&self) -> std::io::Result<Vec<ChunkPos>> {
        self.shared.chunks.all_that(RegionFile::unmarked)
    }

    pub fn all_columns(&self) -> std::io::Result<Vec<ColumnPos>> {
        self.shared.columns.all()
    }

    /// Forgets a chunk, so that it's generated again.
    pub fn remove_chunk(&self, pos: ChunkPos) -> std::io::Result<()> {
        self.shared.chunks.remove(pos)
    }

    /// Forgets a column's heights and nature.
    pub fn remove_column(&self, pos: ColumnPos) -> std::io::Result<()> {
        self.shared.columns.remove(pos)?;
        if pos.1 == 1 { self.shared.natures.remove(pos) } else { Ok(()) }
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

    /// Reads one of them; `None` if there is none.
    pub fn load_side(&self, name: &str) -> Result<Option<Vec<u8>>> {
        match std::fs::read(self.shared.dir.join(name)) {
            Ok(b) => Ok(Some(b)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e).with_context(|| format!("reading {name}")),
        }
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

pub(crate) fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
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
    for cmd in rx {
        match cmd {
            IoCmd::Chunk(pos, bytes, as_made) => shared.write_chunk(pos, &bytes, as_made),
            IoCmd::Column(pos, bytes) => shared.columns.write(pos, &bytes, |r, slot| r.write(slot, &bytes, false)),
            IoCmd::NewChunk(pos, bytes) => {
                if !shared.chunks.on_disk(pos) {
                    shared.write_chunk(pos, &bytes, true);
                }
            }
            IoCmd::NewColumn(pos, bytes) => {
                if !shared.columns.on_disk(pos) {
                    shared.columns.write(pos, &bytes, |r, slot| r.write(slot, &bytes, false));
                }
            }
            IoCmd::Nature(pos, bytes) => shared.natures.write(pos, &bytes, |r, slot| r.write(slot, &bytes, false)),
            IoCmd::Level(bytes) => {
                // Region data first, so level.json never references unsaved state.
                shared.sync();
                if let Err(e) = write_atomic(&shared.dir.join("level.json"), &bytes) {
                    tracing::error!("writing level.json: {e}");
                }
            }
            IoCmd::Side(name, bytes) => {
                shared.sync();
                if let Err(e) = write_atomic(&shared.dir.join(name), &bytes) {
                    tracing::error!("writing {name}: {e}");
                }
            }
            IoCmd::BackUp(done) => {
                shared.sync();
                // Nothing else is written meanwhile, so the copy is of one moment.
                done(backups::make(&shared.dir));
            }
            IoCmd::Flush(done) => {
                shared.sync();
                let _ = done.send(());
            }
        }
    }
    shared.sync();
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;

    pub(super) fn meta() -> LevelMeta {
        LevelMeta {
            format: LEVEL_FORMAT,
            seed: 1,
            generator_version: 1,
            terrain: Terrain::default(),
            time_ticks: 0,
            spawn: [0.0; 3],
            block_names: oc_core::block::registry_names(),
            players: BTreeMap::new(),
            default_mode: GameMode::Survival,
            items: Vec::new(),
        }
    }

    #[test]
    fn chunks_and_columns_persist_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let pos = ChunkPos::new(-9, 3, 17);
        let sky = ChunkPos::new(-10, 40, 17);
        let col = ColumnPos(IVec2::new(-40, 7), 1);
        let mut blocks = BlockStorage::Uniform(STONE);
        blocks.set(5, LANTERN);
        let mut heights = Heights::flat(3);
        heights.bottom[7] = -40;
        {
            let (s, _) = WorldStorage::open(dir.path(), meta).unwrap();
            s.save_chunk(pos, codec::encode_blocks(&blocks).into(), true);
            s.save_chunk(sky, codec::encode_blocks(&BlockStorage::Uniform(AIR)).into(), false);
            s.save_column(col, &heights);
            // Served from the pending map even before the I/O thread writes.
            assert_eq!(s.load_chunk(pos).unwrap().blocks.get(5), LANTERN);
            s.flush();
        }
        let (s, m) = WorldStorage::open(dir.path(), || panic!("should load existing meta")).unwrap();
        assert_eq!(m.seed, 1);
        let loaded = s.load_chunk(pos).unwrap();
        assert!(loaded.touched);
        assert_eq!(loaded.blocks.get(5), LANTERN);
        assert_eq!(loaded.blocks.get(6), STONE);
        let air = s.load_chunk(sky).unwrap();
        assert!(!air.touched && air.blocks == BlockStorage::Uniform(AIR));
        let mut all = s.all_chunks().unwrap();
        all.sort_by_key(|p| p.0.y);
        assert_eq!((all, s.all_columns().unwrap()), (vec![pos, sky], vec![col]));
        s.remove_chunk(sky).unwrap();
        assert!(!s.has_chunk(sky) && s.has_chunk(pos));
        assert_eq!(s.load_column(col).unwrap(), heights);
        assert!(s.load_chunk(ChunkPos::new(0, 0, 0)).is_none());
    }

    #[test]
    fn worlds_of_another_format_are_left_alone() {
        let dir = tempfile::tempdir().unwrap();
        let old = br#"{ "format": 1, "seed": 5, "kind": "TwoPlaces" }"#;
        std::fs::write(dir.path().join("level.json"), old).unwrap();
        let e = WorldStorage::open(dir.path(), meta).err().expect("refused").to_string();
        assert!(e.contains("too old"), "{e}");
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read(dir.path().join("level.json")).unwrap(), old);
    }

    #[test]
    fn blocks_stay_themselves_however_the_list_changes() {
        // Saved when glass and planks had each other's numbers, and before
        // there was a lamp.
        let dir = tempfile::tempdir().unwrap();
        let mut names = oc_core::block::registry_names();
        let at = |n: &str| names.iter().position(|m| m == n).unwrap();
        let (glass, planks, lamp) = (at("glass"), at("planks"), at("lantern"));
        names.swap(glass, planks);
        names.remove(lamp);
        let old = LevelMeta { block_names: names, ..meta() };
        let mut blocks = BlockStorage::Uniform(GLASS);
        blocks.set(1, PLANKS);
        blocks.set(2, LANTERN);
        let (mixed, plain) = (ChunkPos::new(0, 0, 0), ChunkPos::new(1, 0, 0));
        drop(WorldStorage::open(dir.path(), || old).unwrap());
        // Over and over: what one version saves, the next reads the same.
        for round in 0..3 {
            let (s, m) = WorldStorage::open(dir.path(), || panic!("it's there")).unwrap();
            if round > 0 {
                let b = s.load_chunk(mixed).unwrap().blocks;
                assert_eq!((b.get(0), b.get(1), b.get(2)), (GLASS, PLANKS, LANTERN), "round {round}");
                assert_eq!(s.load_chunk(plain).unwrap().blocks, BlockStorage::Uniform(PLANKS));
            }
            assert_eq!(m.block_names.last().unwrap(), "lantern", "new ones go on the end");
            s.save_chunk(mixed, codec::encode_blocks(&blocks).into(), true);
            s.save_chunk(plain, codec::encode_blocks(&BlockStorage::Uniform(PLANKS)).into(), true);
            s.save_level(&m);
        }
    }

    #[test]
    fn worlds_from_the_future_are_left_alone() {
        for change in [|m: &mut LevelMeta| m.format += 1, |m: &mut LevelMeta| m.block_names.push("jetpack_block".into())] {
            let dir = tempfile::tempdir().unwrap();
            let mut m = meta();
            change(&mut m);
            let bytes = serde_json::to_vec(&m).unwrap();
            std::fs::write(dir.path().join("level.json"), &bytes).unwrap();
            assert!(WorldStorage::open(dir.path(), meta).is_err());
            assert_eq!(std::fs::read(dir.path().join("level.json")).unwrap(), bytes);
        }
    }

    #[test]
    fn second_open_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let (_a, _) = WorldStorage::open(dir.path(), meta).unwrap();
        assert!(WorldStorage::open(dir.path(), meta).is_err());
    }
}
