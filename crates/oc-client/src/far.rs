//! The land seen from beyond the loaded chunks. It is drawn as chunks too,
//! only of bigger cells the further off it is: 1, 2, 4, then 8 blocks a side,
//! so that a cell is never more than a few pixels. A few threads make them
//! from the same terrain as the real thing, nearest first, and only what's
//! new as you travel. Where one size hands over to the next, and where the
//! loaded chunks do, the two dissolve into each other (`dissolved` in
//! common.wgsl).

use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Instant;

use crossbeam_channel::{Receiver, Sender, unbounded};
use glam::{DVec2, DVec3, IVec2, IVec3, Vec3};
use oc_core::blocks::*;
use oc_core::season::{self, Winter};
use oc_core::{BlockId, CHUNK_SIZE, Light, Terrain, codec};
use oc_worldgen::islands::old::{OLD_SIZE, OldLook, layer_of};
use oc_worldgen::islands::sketch::{Layer, SKETCH_SIDE};
use oc_protocol::OldLand;
use oc_worldgen::islands::{ISLAND_Y, Islands, Kind};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

use crate::mesher::{self, BlockTable, MeshData};

/// How far off land is made. The haze has taken it by then.
pub const RANGE: f32 = 3000.0;
/// Blocks to a side of a cell, and how far off that size is used up to; the
/// same as `SIZES` in common.wgsl.
pub const SIZES: [(i32, f32); 5] = [(1, 220.0), (2, 480.0), (4, 960.0), (8, 1560.0), (16, RANGE)];
/// How much further and nearer than that it may still show while dissolving,
/// as a share of the distance.
pub const BLUR: f32 = 0.07;
/// How far you go before looking for new land.
const STEP: f64 = 24.0;
/// How far you go before the falls and landmarks are gathered anew.
const LAND_STEP: f64 = 160.0;
/// How far off steam shows.
const STEAM_RANGE: f64 = 680.0;
/// Land already made is kept this much further out than it's needed.
const KEEP: f32 = 64.0;
/// Land is made this far into the loaded chunks, as a share of their reach,
/// for when they can't keep up with you.
pub const INNER: f32 = 0.55;
/// Chunks of land handed over each frame.
const PER_FRAME: usize = 24;
/// Threads making it.
const THREADS: usize = 3;
/// Parts of the old land that are drawn at once, as they come in.
const OLD_AT_ONCE: usize = 64;
/// More than any world has of them; about a gigabyte.
const OLD_MOST: usize = 12_000;
/// Cells this big and bigger go without soft shading in their corners. The haze
/// hides it, and their faces merge into far fewer.
const PLAIN: i32 = 4;
/// Sky light down the sides of an island and under it, as in oc-core's light.
const UNDER_LIGHT: Light = 11;

/// Least time between one look of the seasons and the next.
const SEASON_LASTS: std::time::Duration = std::time::Duration::from_secs(20);

/// Water falling a long way.
#[derive(Clone, Copy, Debug)]
pub struct FarFall {
    /// Middle of the lip, relative to [`FarLand::origin`].
    pub top: Vec3,
    pub half_width: f32,
}

/// An island in the distance.
#[derive(Clone, Copy, Debug)]
pub struct FarIsle {
    /// At the height of its shore.
    pub middle: DVec3,
    pub radius: f64,
    pub kind: Kind,
}

/// Rising air.
#[derive(Clone, Copy, Debug)]
pub struct FarDraft {
    /// Middle of its foot, relative to [`FarLand::origin`].
    pub foot: Vec3,
    pub tall: f32,
}

/// What there is around you, but for the ground itself.
#[derive(Debug, Default)]
pub struct FarLand {
    /// Goes up with every remaking.
    pub version: u64,
    pub origin: DVec3,
    pub falls: Vec<FarFall>,
    pub drafts: Vec<FarDraft>,
    /// Steam from the vents of the stony world.
    pub steam: Vec<FarDraft>,
    pub isles: Vec<FarIsle>,
}

/// A chunk of far land.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FarChunk {
    /// Blocks to a side of its cells.
    pub cell: i32,
    /// In chunks of such cells.
    pub at: IVec3,
}

impl FarChunk {
    pub fn origin(self) -> DVec3 {
        self.at.as_dvec3() * self.size() as f64
    }

    pub fn size(self) -> i32 {
        self.cell * CHUNK_SIZE
    }
}

/// How near and how far from the eye cells of one size show at all.
pub fn shown_between(cell: i32) -> (f32, f32) {
    let i = SIZES.iter().position(|(c, _)| *c == cell).expect("a size there is");
    // Where they overlap they do so by a cell, so that no gap shows through.
    let near = if i == 0 { 0.0 } else { SIZES[i - 1].1 * (1.0 - BLUR) - cell as f32 };
    (near, SIZES[i].1 * (1.0 + BLUR) + 2.0 * cell as f32)
}

/// Whether everything from `nearest` to `furthest` shows in cells of this size
/// and no other.
pub fn whole_between(cell: i32, nearest: f32, furthest: f32) -> bool {
    let i = SIZES.iter().position(|(c, _)| *c == cell).expect("a size there is");
    let begun = i == 0 || nearest > SIZES[i - 1].1 * (1.0 + BLUR);
    begun && (i + 1 == SIZES.len() || furthest < SIZES[i].1 * (1.0 - BLUR))
}

/// Nearest and furthest points of a box from the origin.
pub fn distances(lo: Vec3, hi: Vec3) -> (f32, f32) {
    (Vec3::ZERO.clamp(lo, hi).length(), lo.abs().max(hi.abs()).length())
}

/// A box lies wholly within the upright cylinder of this radius and half height.
fn within(lo: Vec3, hi: Vec3, reach: (f32, f32)) -> bool {
    let far = lo.abs().max(hi.abs());
    far.x.hypot(far.z) < reach.0 && far.y < reach.1
}

/// A column of far chunks, made together.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
struct Pile {
    layer: Layer,
    cell: i32,
    at: IVec2,
}

#[derive(Clone, Copy, Debug)]
struct Ask {
    turn: u64,
    eye: DVec3,
    /// Radius and half height of the loaded chunks.
    loaded: (f32, f32),
}

enum Task {
    Go(Ask),
    /// What old land looks like: see `ServerMsg::OldLook`.
    Old { at: IVec3, data: Arc<[u8]>, left: u32 },
    /// What changed land looks like.
    Now { at: IVec3, data: Arc<[u8]> },
    /// The season it is, as the world's time.
    Season(u64),
}

pub enum FarNews {
    Made(FarChunk, Box<MeshData>),
    Gone(FarChunk),
    Land(FarLand),
}

/// Keeps the far land made around wherever you are.
pub struct FarWatch {
    ask: Sender<Task>,
    news: Receiver<FarNews>,
    asked: Option<Ask>,
    /// The turn being asked for, so that work on an older one can stop.
    turn: Arc<AtomicU64>,
    land: Option<Arc<FarLand>>,
    /// The look it was last given, and when.
    dressed: Option<(u64, Instant)>,
    /// The world's time when last told.
    now: u64,
}

impl FarWatch {
    /// `old`: land that this version's generator has no part in.
    pub fn new(seed: u64, terrain: Terrain, old: OldLand, table: &BlockTable) -> Self {
        let (ask, asks) = unbounded::<Task>();
        let (tell, news) = unbounded();
        let turn = Arc::new(AtomicU64::new(0));
        let (table, latest) = (table.for_far(), Arc::clone(&turn));
        std::thread::Builder::new()
            .name("far-land".into())
            .spawn(move || {
                let mut maker = Maker::new(seed, terrain, old, table, tell, latest);
                let mut here = None;
                while let Ok(task) = asks.recv() {
                    // Only where you are now matters.
                    let mut anew = false;
                    for task in std::iter::once(task).chain(asks.try_iter()) {
                        match task {
                            Task::Go(ask) => (here, anew) = (Some(ask), true),
                            Task::Old { at, data, left } => anew |= maker.learn(at, &data, left),
                            Task::Now { at, data } => anew |= maker.see(at, &data),
                            Task::Season(now) => {
                                maker.dress(now);
                                anew = true;
                            }
                        }
                    }
                    if let Some(ask) = here.filter(|_| anew)
                        && !maker.follow(ask)
                    {
                        break;
                    }
                }
            })
            .expect("far land thread");
        Self { ask, news, asked: None, turn, land: None, dressed: None, now: 0 }
    }

    /// `loaded`: radius and half height of the chunks loaded around you.
    /// `now`: the world's time, if it has seasons. Gives some of what's new to
    /// `take`.
    pub fn update(&mut self, eye: DVec3, loaded: (f32, f32), now: Option<u64>, mut take: impl FnMut(FarNews)) {
        // When somebody sets the clock, it doesn't wait.
        let jumped = now.is_some_and(|n| n.abs_diff(std::mem::replace(&mut self.now, n)) > season::DAY / 2);
        if let Some(now) = now
            && self.dressed.is_none_or(|(look, at)| look != season::look_from_afar(now) && (jumped || at.elapsed() > SEASON_LASTS))
        {
            self.dressed = Some((season::look_from_afar(now), Instant::now()));
            let _ = self.ask.send(Task::Season(now));
        }
        if self.asked.is_none_or(|a| a.eye.distance(eye) > STEP || a.loaded != loaded) {
            let turn = self.turn.fetch_add(1, Ordering::Relaxed) + 1;
            let ask = Ask { turn, eye, loaded };
            self.asked = Some(ask);
            // The thread only ends with us.
            let _ = self.ask.send(Task::Go(ask));
        }
        let mut made = 0;
        while made < PER_FRAME
            && let Ok(news) = self.news.try_recv()
        {
            match news {
                FarNews::Land(land) => self.land = Some(Arc::new(land)),
                news => {
                    made += matches!(news, FarNews::Made(..)) as usize;
                    take(news);
                }
            }
        }
    }

    /// A part of the old land arrived.
    pub fn old_look(&self, at: IVec3, data: Arc<[u8]>, left: u32) {
        let _ = self.ask.send(Task::Old { at, data, left });
    }

    /// Something was built or dug there.
    pub fn look(&self, at: IVec3, data: Arc<[u8]>) {
        let _ = self.ask.send(Task::Now { at, data });
    }

    pub fn land(&self) -> Option<&Arc<FarLand>> {
        self.land.as_ref()
    }
}

impl Drop for FarWatch {
    fn drop(&mut self) {
        // Nobody is waiting for the rest.
        self.turn.fetch_add(1, Ordering::Relaxed);
    }
}

struct Maker {
    islands: Islands,
    old: OldLand,
    /// Old and changed land in the stony world, and among the islands.
    looks: [OldLook; 2],
    /// Parts of the old land that aren't drawn yet.
    fresh: Vec<IVec3>,
    /// What was drawn without them, and stays until it's drawn anew.
    stale: FxHashMap<Pile, Vec<FarChunk>>,
    table: BlockTable,
    pool: rayon::ThreadPool,
    /// What's been made, and the chunks that came of it.
    made: FxHashMap<Pile, Vec<FarChunk>>,
    tell: Sender<FarNews>,
    latest: Arc<AtomicU64>,
    land_at: Option<DVec2>,
    version: u64,
    seed: u64,
    dress: Option<Dress>,
}

/// What the season does to land seen from afar.
struct Dress {
    now: u64,
    day: f64,
    winter: Winter,
    snowy: bool,
}

impl Dress {
    fn on(&self, b: BlockId, p: IVec3, cell: i32) -> BlockId {
        match season::dressed(b, p, self.day) {
            // Thin enough to see the sky through, and brown.
            b if b.is_bare() => if cell > 2 && (p.x / cell * 5 + p.y / cell * 3 + p.z / cell * 7).rem_euclid(9) < 3 { LOG } else { AIR },
            b if b.is_water() && season::frozen(p.x, p.z, self.day) => ICE,
            b => b,
        }
    }

    /// The same for one with nothing over it.
    fn on_top(&self, b: BlockId, p: IVec3) -> BlockId {
        if !self.snowy || b.is_leaves() && b != NEEDLES || b == ICE || !b.def().solid || b.is_log() || self.winter.lies(self.now, 0.4, (p.x, p.z)) < 2 {
            return b;
        }
        if b == NEEDLES { SNOWY_NEEDLES } else { SNOW }
    }
}

impl Maker {
    fn new(seed: u64, terrain: Terrain, old: OldLand, table: BlockTable, tell: Sender<FarNews>, latest: Arc<AtomicU64>) -> Self {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(THREADS)
            .thread_name(|i| format!("far-land-{i}"))
            .build()
            .expect("far land pool");
        let islands = Islands::around(seed, terrain, old.columns.iter().copied().collect());
        let (looks, fresh, stale) = Default::default();
        Self { islands, old, looks, fresh, stale, table, pool, made: FxHashMap::default(), tell, latest, land_at: None, version: 0, seed, dress: None }
    }

    /// Has everything drawn anew for another season.
    fn dress(&mut self, now: u64) {
        let winter = Winter::at(self.seed, now);
        let snowy = winter.depth(now, 1.0) > 0.5;
        self.dress = Some(Dress { now, day: season::day_of_year(now as f64), winter, snowy });
        for (p, chunks) in std::mem::take(&mut self.made) {
            self.stale.entry(p).or_default().extend(chunks);
        }
    }

    /// Takes in a part of the old land. True once there's enough of it, or
    /// all, to draw.
    fn learn(&mut self, at: IVec3, data: &[u8], left: u32) -> bool {
        match codec::decode_blocks(data, None) {
            Ok(b) if self.looks.iter().map(OldLook::len).sum::<usize>() < OLD_MOST => {
                self.looks[layer_of(at) as usize].add(at, b, false);
                self.fresh.push(at);
            }
            Ok(_) => {}
            Err(e) => tracing::warn!("old land that can't be read: {e}"),
        }
        if self.fresh.is_empty() || left > 0 && self.fresh.len() < OLD_AT_ONCE {
            return false;
        }
        let fresh = std::mem::take(&mut self.fresh);
        self.outdated(&fresh);
        true
    }

    /// Takes in what a part of the land looks like now. True if it has to be
    /// drawn.
    fn see(&mut self, at: IVec3, data: &[u8]) -> bool {
        match codec::decode_blocks(data, None) {
            Ok(b) => {
                self.looks[layer_of(at) as usize].add(at, b, true);
                self.outdated(&[at]);
                true
            }
            Err(e) => {
                tracing::warn!("changed land that can't be read: {e}");
                false
            }
        }
    }

    /// Has everything drawn anew that shows any of these parts.
    fn outdated(&mut self, parts: &[IVec3]) {
        // A cell more all round, for the sides that show.
        let new: Vec<(Layer, IVec2, IVec2)> = parts.iter().map(|p| (layer_of(*p), IVec2::new(p.x, p.z) * OLD_SIZE)).map(|(l, o)| (l, o, o + OLD_SIZE)).collect();
        let touched = |p: &Pile| {
            let (lo, size) = (p.at * p.cell * CHUNK_SIZE - p.cell, (CHUNK_SIZE + 2) * p.cell);
            new.iter().any(|(l, a, b)| *l == p.layer && lo.cmplt(*b).all() && (lo + size).cmpgt(*a).all())
        };
        let old: Vec<Pile> = self.made.keys().filter(|p| touched(p)).copied().collect();
        for p in old {
            let chunks = self.made.remove(&p).unwrap_or_default();
            self.stale.entry(p).or_default().extend(chunks);
        }
    }

    /// Makes what's missing around a place and drops what's left behind.
    /// False once nobody is listening.
    fn follow(&mut self, ask: Ask) -> bool {
        let here = DVec2::new(ask.eye.x, ask.eye.z);
        if self.land_at.is_none_or(|a| a.distance(here) > LAND_STEP) {
            self.land_at = Some(here);
            let land = self.gather(here);
            if self.tell.send(FarNews::Land(land)).is_err() {
                return false;
            }
        }
        let gone: Vec<Pile> = self.made.keys().chain(self.stale.keys()).filter(|p| self.needed(p, &ask, KEEP).is_none()).copied().collect();
        for pile in gone {
            for c in self.made.remove(&pile).or_else(|| self.stale.remove(&pile)).into_iter().flatten() {
                let _ = self.tell.send(FarNews::Gone(c));
            }
        }
        let t = Instant::now();
        let missing = self.missing(&ask);
        let (islands, looks, table, tell, latest, dress) = (&self.islands, &self.looks, &self.table, &self.tell, &self.latest, self.dress.as_ref());
        // In small groups, so the nearest do come first.
        let mut count = (0, 0);
        for some in missing.chunks(THREADS * 8) {
            if latest.load(Ordering::Relaxed) != ask.turn {
                break;
            }
            let made: Vec<(Pile, Vec<FarChunk>)> = self.pool.install(|| {
                some.par_iter()
                    .map(|&pile| {
                        let chunks = build(islands, &looks[pile.layer as usize], table, dress.filter(|_| pile.layer == Layer::Islands), pile);
                        let names = chunks.iter().map(|(c, _)| *c).collect();
                        for (c, mesh) in chunks {
                            let _ = tell.send(FarNews::Made(c, mesh));
                        }
                        (pile, names)
                    })
                    .collect()
            });
            count.0 += made.len();
            count.1 += made.iter().map(|(_, c)| c.len()).sum::<usize>();
            for (pile, chunks) in &made {
                for c in self.stale.remove(pile).into_iter().flatten().filter(|c| !chunks.contains(c)) {
                    let _ = tell.send(FarNews::Gone(c));
                }
            }
            self.made.extend(made);
        }
        tracing::debug!(piles = count.0, chunks = count.1, ms = t.elapsed().as_millis() as u64, "made far land");
        true
    }

    /// How far off a pile is, if any of it may show from around there.
    fn needed(&self, pile: &Pile, ask: &Ask, spare: f32) -> Option<f32> {
        let size = (pile.cell * CHUNK_SIZE) as f64;
        let lo = pile.at.as_dvec2() * size;
        let (near, far) = shown_between(pile.cell);
        let spare = spare + STEP as f32;
        // Its height takes longer to find out than whether it's near enough.
        let across = |low: f64, high: f64| {
            let lo = (DVec3::new(lo.x, low, lo.y) - ask.eye).as_vec3();
            (lo, lo + Vec3::new(size as f32, (high - low) as f32, size as f32))
        };
        let (a, b) = across(ask.eye.y, ask.eye.y);
        if distances(a, b).0 > far + spare {
            return None;
        }
        let new = self.islands.sketch_span(pile.layer, lo, lo + size);
        let old = self.looks[pile.layer as usize].span(lo, lo + size);
        let (low, high) = new.into_iter().chain(old).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))?;
        let (a, b) = across(low as f64, high as f64);
        let (nearest, furthest) = distances(a, b);
        let hidden = within(a, b, (ask.loaded.0 * INNER - spare, ask.loaded.1 * INNER - spare * 0.5));
        (nearest < far + spare && furthest > near - spare && !hidden).then_some(nearest)
    }

    /// Nearest first.
    fn missing(&self, ask: &Ask) -> Vec<Pile> {
        let mut all: Vec<Pile> = Vec::new();
        for (cell, _) in SIZES {
            let size = (cell * CHUNK_SIZE) as f64;
            let here = (DVec2::new(ask.eye.x, ask.eye.z) / size).floor().as_ivec2();
            let n = ((shown_between(cell).1 as f64 + STEP) / size).ceil() as i32;
            for (z, x) in (-n..=n).flat_map(|z| (-n..=n).map(move |x| (z, x))) {
                for layer in [Layer::Islands, Layer::Stony] {
                    all.push(Pile { layer, cell, at: here + IVec2::new(x, z) });
                }
            }
        }
        all.retain(|p| !self.made.contains_key(p));
        // Finding out what there is somewhere new takes a while.
        let mut out: Vec<(f32, Pile)> = self.pool.install(|| all.into_par_iter().filter_map(|p| self.needed(&p, ask, 0.0).map(|d| (d, p))).collect());
        out.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.into_iter().map(|(_, p)| p).collect()
    }

    fn gather(&mut self, at: DVec2) -> FarLand {
        self.version += 1;
        let origin = DVec3::new(at.x.round(), ISLAND_Y as f64, at.y.round());
        let mut out = FarLand { version: self.version, origin, ..Default::default() };
        let range = RANGE as f64;
        // Laying out whole groups of islands takes a while, so it's shared out.
        const PARTS: i32 = 8;
        let part = DVec2::splat(range * 2.0 / PARTS as f64);
        let islands = &self.islands;
        let isles: Vec<_> = self.pool.install(|| {
            (0..PARTS * PARTS).into_par_iter().for_each(|i| {
                let lo = at - range + IVec2::new(i % PARTS, i / PARTS).as_dvec2() * part;
                islands.isles_in(lo, lo + part);
            });
            let near = islands.isles_in(at - range, at + range).into_par_iter().filter(|i| i.center.distance(at) - i.radius <= range);
            near.map(|i| (islands.falls(&i).collect::<Vec<_>>(), i)).collect()
        });
        for (falls, isle) in isles {
            out.falls.extend(falls.into_iter().map(|(c, w)| FarFall { top: (c - origin).as_vec3(), half_width: w as f32 }));
            let middle = DVec3::new(isle.center.x, isle.base as f64, isle.center.y);
            out.isles.push(FarIsle { middle, radius: isle.radius, kind: isle.kind });
        }
        for isle in &self.old.isles {
            let kind = Kind::named(&isle.kind).filter(|_| (isle.middle - origin).with_y(0.0).length() - isle.radius < range);
            out.isles.extend(kind.map(|kind| FarIsle { middle: isle.middle, radius: isle.radius, kind }));
        }
        out.drafts = self
            .islands
            .drafts_in(at - range, at + range)
            .iter()
            .map(|d| FarDraft { foot: (DVec3::new(d.center.x, d.low as f64, d.center.y) - origin).as_vec3(), tall: (d.high - d.low) as f32 })
            .collect();
        out.steam = self
            .islands
            .below()
            .steam_in(at - STEAM_RANGE, at + STEAM_RANGE)
            .iter()
            .map(|p| FarDraft { foot: (*p - origin).as_vec3(), tall: 26.0 + (p.x * 7.3 + p.z * 3.1).rem_euclid(18.0) as f32 })
            .collect();
        out
    }
}

/// Draws a pile and meshes what there is of it.
fn build(islands: &Islands, look: &OldLook, table: &BlockTable, dress: Option<&Dress>, pile: Pile) -> Vec<(FarChunk, Box<MeshData>)> {
    let sketch = islands.sketch(pile.layer, pile.at, pile.cell);
    let sketch = look.draw_over(sketch, pile.at, pile.cell, pile.layer == Layer::Stony);
    let Some(sketch) = sketch else { return Vec::new() };
    let (low, high) = (sketch.low, sketch.low + sketch.layers());
    let at = |x: i32, y: i32, z: i32| IVec3::new(pile.at.x * CHUNK_SIZE + x, y, pile.at.y * CHUNK_SIZE + z) * pile.cell;
    let there = |x: i32, y: i32, z: i32| {
        let b = sketch.at(x, y, z);
        dress.filter(|_| !b.is_air()).map_or(b, |d| d.on(b, at(x, y, z), pile.cell))
    };
    // Open to the sky above the top of each column; below that, a softer
    // light from all round.
    let tops: Vec<i32> = (0..SKETCH_SIDE * SKETCH_SIDE)
        .map(|i| (low..high).rev().find(|y| there(i % SKETCH_SIDE - 1, *y, i / SKETCH_SIDE - 1) != AIR).unwrap_or(i32::MIN))
        .collect();
    let stony = pile.layer == Layer::Stony;
    (low.div_euclid(CHUNK_SIZE)..=(high - 1).div_euclid(CHUNK_SIZE))
        .filter_map(|cy| {
            let base = cy * CHUNK_SIZE;
            let cell = |x: i32, y: i32, z: i32| {
                let y = base + y;
                // The stony ground goes on down.
                let b = there(x, if stony { y.max(low) } else { y }, z);
                let top = tops[((z + 1) * SKETCH_SIDE + x + 1) as usize];
                let b = dress.filter(|_| y == top).map_or(b, |d| d.on_top(b, at(x, y, z)));
                let open = y > top;
                (b, if open { 15 } else { UNDER_LIGHT } << 12)
            };
            let mesh = mesher::mesh_cells(cell, table, pile.cell < PLAIN);
            let at = IVec3::new(pile.at.x, cy, pile.at.y);
            (mesh.quad_count() > 0).then(|| (FarChunk { cell: pile.cell, at }, Box::new(mesh)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustc_hash::FxHashSet;

    const LOADED: (f32, f32) = (352.0, 112.0);

    /// The chunks there are, and how many quads each has.
    type There = FxHashMap<FarChunk, usize>;

    /// Follows someone along, keeping up with what's there.
    fn walk(maker: &mut Maker, news: &Receiver<FarNews>, there: &mut There, places: &[DVec3]) -> Vec<FarLand> {
        let mut lands = Vec::new();
        for &eye in places {
            let turn = maker.latest.load(Ordering::Relaxed);
            assert!(maker.follow(Ask { turn, eye, loaded: LOADED }));
            for n in news.try_iter() {
                match n {
                    FarNews::Made(c, m) => assert!(there.insert(c, m.quad_count()).is_none(), "{c:?} made twice"),
                    FarNews::Gone(c) => assert!(there.remove(&c).is_some(), "{c:?} was never there"),
                    FarNews::Land(l) => lands.push(l),
                }
            }
        }
        lands
    }

    fn maker(seed: u64) -> (Maker, Receiver<FarNews>) {
        maker_of(seed, Terrain::Cells)
    }

    fn maker_of(seed: u64, terrain: Terrain) -> (Maker, Receiver<FarNews>) {
        let (tell, news) = unbounded();
        (Maker::new(seed, terrain, OldLand::default(), BlockTable::new(|_| 0).for_far(), tell, Arc::default()), news)
    }

    #[test]
    fn far_land_is_modest_and_follows_you() {
        let (start, end) = (DVec3::new(0.0, 1060.0, 0.0), DVec3::new(700.0, 1060.0, 0.0));
        let (mut m, news) = maker(7);
        let mut there = There::default();
        let lands = walk(&mut m, &news, &mut there, &[start]);
        assert!(lands[0].isles.len() > 5 && !lands[0].falls.is_empty());
        let quads: usize = there.values().sum();
        // At 16 bytes each, under 32 MB.
        assert!((50_000..2_000_000).contains(&quads), "{quads} quads");
        // Ground below, everywhere.
        assert!(there.keys().any(|c| c.origin().y < 200.0 && c.origin().x < -700.0));
        // Going there bit by bit leaves the same as starting there, but for
        // what's kept a while.
        walk(&mut m, &news, &mut there, &[DVec3::new(300.0, 1060.0, 0.0), end]);
        let (mut fresh, fresh_news) = maker(7);
        let mut wanted = There::default();
        walk(&mut fresh, &fresh_news, &mut wanted, &[end]);
        assert!(wanted.iter().all(|(c, n)| there.get(c) == Some(n)));
        let now: FxHashSet<_> = m.made.values().flatten().collect();
        assert!(now.len() == there.len() && there.keys().all(|c| now.contains(c)));
        assert!(now.len() < wanted.len() * 2, "{} kept, {} wanted", now.len(), wanted.len());
    }

    #[test]
    fn old_land_is_drawn_as_it_comes_in() {
        use oc_core::blocks::STONE;
        let eye = DVec3::new(0.0, 1060.0, 0.0);
        let (mut m, news) = maker(7);
        let mut there = There::default();
        walk(&mut m, &news, &mut there, &[eye]);
        let before = there.clone();
        // A block of stone where there was nothing but air, and one that
        // can't be read.
        let at = IVec3::new(5, 40, 5);
        assert!(!m.learn(at, &codec::encode_blocks(&oc_core::BlockStorage::Uniform(STONE)), 1), "there's more to come");
        assert!(m.learn(IVec3::ZERO, &[9, 9], 0));
        let turn = m.latest.load(Ordering::Relaxed);
        assert!(m.follow(Ask { turn, eye, loaded: LOADED }));
        for n in news.try_iter() {
            match n {
                FarNews::Made(c, mesh) => drop(there.insert(c, mesh.quad_count())),
                FarNews::Gone(c) => drop(there.remove(&c)),
                FarNews::Land(_) => {}
            }
        }
        let (lo, hi) = ((at * OLD_SIZE).as_dvec3(), ((at + 1) * OLD_SIZE).as_dvec3());
        let covers = |c: &FarChunk| c.origin().cmplt(hi).all() && (c.origin() + c.size() as f64).cmpgt(lo).all();
        assert!(!before.keys().any(covers) && there.keys().any(covers));
        assert!(before.iter().all(|(c, n)| there.get(c) == Some(n)), "the rest is as it was");
        assert!(m.stale.is_empty());
    }

    #[test]
    fn what_is_built_and_dug_shows_from_afar() {
        use oc_core::blocks::STONE;
        let eye = DVec3::new(0.0, 1060.0, 0.0);
        let (mut m, news) = maker(7);
        let mut there = There::default();
        walk(&mut m, &news, &mut there, &[eye]);
        let before = there.clone();
        let mut see = |m: &mut Maker, at: IVec3, b| {
            assert!(m.see(at, &codec::encode_blocks(&oc_core::BlockStorage::Uniform(b))));
            let turn = m.latest.load(Ordering::Relaxed);
            assert!(m.follow(Ask { turn, eye, loaded: LOADED }) && m.stale.is_empty());
            for n in news.try_iter() {
                match n {
                    FarNews::Made(c, mesh) => drop(there.insert(c, mesh.quad_count())),
                    FarNews::Gone(c) => drop(there.remove(&c)),
                    FarNews::Land(_) => {}
                }
            }
            there.clone()
        };
        // A tower up in the sky, and one in the stony world, and both gone again.
        for at in [IVec3::new(6, 20, 6), IVec3::new(6, 5, 6)] {
            let lo = (at * OLD_SIZE).as_dvec3();
            let covers = |c: &FarChunk| c.origin().cmplt(lo + OLD_SIZE as f64).all() && (c.origin() + c.size() as f64).cmpgt(lo).all();
            let was: usize = before.iter().filter(|(c, _)| covers(c)).map(|(_, n)| n).sum();
            let now = see(&mut m, at, STONE);
            assert!(now.iter().filter(|(c, _)| covers(c)).map(|(_, n)| n).sum::<usize>() > was, "{at}");
            assert_eq!(see(&mut m, at, AIR), before);
        }
        // Dug away, there's a hole where the ground was.
        let ground = IVec3::new(6, 0, 6);
        assert_ne!(see(&mut m, ground, AIR), before);
    }

    #[test]
    fn sizes_hand_over_without_a_gap() {
        for w in SIZES.windows(2) {
            assert!(shown_between(w[1].0).0 < shown_between(w[0].0).1);
        }
    }

    #[test]
    #[ignore = "timing; run with --release -- --ignored --nocapture"]
    fn far_land_speed() {
        let (mut m, news) = maker_of(7, Terrain::Torn);
        let mut there = There::default();
        for x in [0.0, 24.0, 48.0, 800.0, 9000.0] {
            let (t, before) = (Instant::now(), there.clone());
            walk(&mut m, &news, &mut there, &[DVec3::new(x, 1060.0, 0.0)]);
            let mut made = there.clone();
            made.retain(|c, _| !before.contains_key(c));
            let quads: usize = made.values().sum();
            println!("at {x}: {:.0} ms, {} new chunks, {quads} new quads", t.elapsed().as_secs_f64() * 1e3, made.len());
            for (cell, _) in SIZES {
                let of: Vec<usize> = made.iter().filter(|(c, _)| c.cell == cell).map(|(_, n)| *n).collect();
                println!("   cells of {cell}: {} chunks, {} quads", of.len(), of.iter().sum::<usize>());
            }
        }
    }
}
