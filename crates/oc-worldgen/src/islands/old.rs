//! Land that an earlier generator made, or that somebody has changed, seen
//! from far off. This one can't draw it, so it's made from the blocks
//! themselves: once in cells of two blocks, a chunk's worth at a time, and
//! from those in bigger ones.

use std::borrow::Borrow;
use std::sync::LazyLock;

use glam::{DVec2, IVec2, IVec3};
use oc_core::block::{RenderLayer, Shape};
use oc_core::blocks::*;
use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, CHUNK_VOLUME, UPPER_LAYER_Y, local_index};
use rustc_hash::FxHashMap;

use super::sketch::{Layer, SKETCH_SIDE, Sketch, showy};

/// Blocks to a side of the cells it's handed on in.
pub const OLD_CELL: i32 = 2;
/// Blocks to a side of a chunk of those.
pub const OLD_SIZE: i32 = OLD_CELL * CHUNK_SIZE;

fn spot(p: IVec3) -> usize {
    local_index(p.x, p.y, p.z)
}

/// Whether it's of a part of the world among the islands, or below them.
pub fn layer_of(at: IVec3) -> Layer {
    if at.y * OLD_SIZE >= UPPER_LAYER_Y { Layer::Islands } else { Layer::Stony }
}

/// How a block shows from afar: not at all, as ground and what grows on it
/// does, or as something somebody built.
#[derive(Clone, Copy, PartialEq)]
enum Shows {
    Not,
    Grown,
    Built,
}

static SHOWS: LazyLock<Vec<Shows>> = LazyLock::new(|| {
    let shows = |b: BlockId| {
        let d = b.def();
        match d.shape {
            _ if b.is_water() => Shows::Grown,
            _ if d.layer == RenderLayer::Invisible => Shows::Not,
            // They're numbered in that order.
            Shape::Cube if b != COBBLESTONE && b.0 <= CACTUS.0 => Shows::Grown,
            Shape::Cube | Shape::Bridge(_) => Shows::Built,
            // Slabs, stairs and machines, but no doors, posts or wires.
            Shape::Model(boxes) => {
                let size = |i: usize| boxes.iter().map(move |(lo, hi)| (lo[i] as u32, hi[i] as u32));
                let volume: u32 = size(0).zip(size(1)).zip(size(2)).map(|((x, y), z)| (x.1 - x.0) * (y.1 - y.0) * (z.1 - z.0)).sum();
                if volume * 4 >= 16 * 16 * 16 && !b.is_heap() { Shows::Built } else { Shows::Not }
            }
            _ => Shows::Not,
        }
    };
    BlockId::all().map(shows).collect()
});

/// Something that shows as a whole cell.
fn seen(b: &BlockId) -> bool {
    SHOWS[b.0 as usize] != Shows::Not
}

fn built(b: &BlockId) -> bool {
    SHOWS[b.0 as usize] == Shows::Built
}

/// What some cells look like as a single one, and whether they fill it. They
/// come in layers of `layer`, from the bottom. If what's there is only low
/// ground, it's as far as the skin of whatever is below. Of what's built,
/// `thin` things fill it as well: a wall, a bridge, a post.
fn one_of(cells: &[BlockId], layer: usize, thin: bool) -> (BlockId, bool) {
    let full = cells.iter().filter(|b| seen(b)).count() * 2 >= cells.len() || thin && cells.iter().filter(|b| built(b)).count() * 4 >= cells.len();
    // From above is how it's mostly seen.
    let shows = |l: &&[BlockId]| if full { l.iter().any(seen) } else { l.iter().filter(|b| seen(b)).count() * 2 >= l.len() };
    let grounded = full || shows(&&cells[..layer]);
    let Some(top) = cells.rchunks(layer).find(shows).filter(|_| grounded) else { return (AIR, false) };
    let b = top.iter().copied().filter(seen).max_by_key(|b| showy(*b)).unwrap_or(AIR);
    (if b.is_water() { WATER } else { b }, full)
}

/// Turns a cube of `side` cells into one of cells `n` times as big (2 or 4).
fn shrunk(side: i32, n: i32, at: impl Fn(IVec3) -> BlockId) -> impl Iterator<Item = (IVec3, (BlockId, bool))> {
    let big = side / n;
    (0..big * big * big).map(move |i| {
        let p = IVec3::new(i % big, i / big / big, i / big % big);
        let mut cells = [AIR; 64];
        let cells = &mut cells[..(n * n * n) as usize];
        for (j, c) in (0..).zip(cells.iter_mut()) {
            *c = at(p * n + IVec3::new(j % n, j / n / n, j / n % n));
        }
        (p, one_of(cells, (n * n) as usize, n == 2))
    })
}

/// Makes a chunk of [`OLD_CELL`]s from the eight real ones it covers, lowest
/// first, then by z, then x. `None` if there's nothing to see.
pub fn coarse<B: Borrow<BlockStorage>>(eight: &[Option<B>; 8]) -> Option<BlockStorage> {
    let mut out = vec![AIR; CHUNK_VOLUME];
    for (i, blocks) in eight.iter().enumerate() {
        let Some(blocks) = blocks.as_ref().map(B::borrow).filter(|b| b.uniform() != Some(AIR)) else { continue };
        let corner = IVec3::new(i as i32 & 1, i as i32 >> 2, i as i32 >> 1 & 1) * (CHUNK_SIZE / 2);
        for (p, (b, full)) in shrunk(CHUNK_SIZE, 2, |p| blocks.get(spot(p))) {
            out[spot(corner + p)] = if full { b } else { AIR };
        }
    }
    if out.iter().all(|b| *b == AIR) {
        return None;
    }
    // What's inside is never seen, and is smaller to send if it's all alike.
    let solid: Vec<bool> = out.iter().map(|b| b.is_opaque()).collect();
    let inner = 1..CHUNK_SIZE - 1;
    for (y, z, x) in inner.clone().flat_map(|y| inner.clone().flat_map(move |z| (1..CHUNK_SIZE - 1).map(move |x| (y, z, x)))) {
        let p = IVec3::new(x, y, z);
        if [IVec3::X, IVec3::Y, IVec3::Z].into_iter().all(|d| solid[spot(p - d)] && solid[spot(p + d)]) && solid[spot(p)] {
            out[spot(p)] = STONE;
        }
    }
    Some(BlockStorage::from_dense(&out))
}

struct Part {
    /// It's all there is there, and not only what the generator leaves out.
    whole: bool,
    twos: BlockStorage,
    fours: Vec<(BlockId, bool)>,
    eights: Vec<(BlockId, bool)>,
}

/// All that's known of it.
#[derive(Default)]
pub struct OldLook {
    parts: FxHashMap<IVec3, Part>,
    /// The lowest and highest part over each place.
    spans: FxHashMap<IVec2, (i32, i32)>,
}

impl OldLook {
    /// `at` counts in chunks of [`OLD_CELL`]s. `whole`: it's everything there
    /// is there now, whatever the generator would make of it.
    pub fn add(&mut self, at: IVec3, twos: BlockStorage, whole: bool) {
        if !whole && self.parts.get(&at).is_some_and(|p| p.whole) {
            return;
        }
        // Each straight from the smallest, or the ground would creep up.
        let [fours, eights] = [2, 4].map(|n| shrunk(CHUNK_SIZE, n, |p| twos.get(spot(p))).map(|(_, b)| b).collect());
        self.parts.insert(at, Part { whole, twos, fours, eights });
        let span = self.spans.entry(IVec2::new(at.x, at.z)).or_insert((at.y, at.y));
        *span = (span.0.min(at.y), span.1.max(at.y));
    }

    pub fn len(&self) -> usize {
        self.parts.len()
    }

    pub fn is_empty(&self) -> bool {
        self.parts.is_empty()
    }

    /// How low and high (in blocks) it reaches in a square of the world, if
    /// there's any there.
    pub fn span(&self, lo: DVec2, hi: DVec2) -> Option<(i32, i32)> {
        if self.parts.is_empty() {
            return None;
        }
        let (a, b) = ((lo / OLD_SIZE as f64).floor().as_ivec2(), (hi / OLD_SIZE as f64).ceil().as_ivec2());
        (a.y..b.y)
            .flat_map(|z| (a.x..b.x).map(move |x| IVec2::new(x, z)))
            .filter_map(|c| self.spans.get(&c))
            .copied()
            .reduce(|p, q| (p.0.min(q.0), p.1.max(q.1)))
            .map(|(l, h)| (l * OLD_SIZE, (h + 1) * OLD_SIZE))
    }

    /// Whether all of the cell of this size there is known.
    fn knows(&self, cell: i32, p: IVec3) -> bool {
        self.parts.get(&p.div_euclid(IVec3::splat(OLD_SIZE / cell))).is_some_and(|p| p.whole)
    }

    /// The cell of this size there, counting in cells, and if it's a full one.
    fn at(&self, cell: i32, p: IVec3) -> (BlockId, bool) {
        let side = OLD_SIZE / cell;
        let Some(part) = self.parts.get(&p.div_euclid(IVec3::splat(side))) else { return (AIR, false) };
        let q = p.rem_euclid(IVec3::splat(side));
        let i = || ((q.y * side + q.z) * side + q.x) as usize;
        match cell {
            1 => (part.twos.get(spot(q / 2)), true),
            2 => (part.twos.get(spot(q)), true),
            4 => part.fours[i()],
            _ => part.eights[i()],
        }
    }

    /// Whether there's anything at a block.
    pub fn full(&self, p: IVec3) -> bool {
        self.at(1, p).0 != AIR
    }

    /// Adds what there is of it to a sketch of the same square. `ground`: under
    /// the sketch it's all rock.
    pub fn draw_over(&self, sketch: Option<Sketch>, at: IVec2, cell: i32, ground: bool) -> Option<Sketch> {
        let o = at * CHUNK_SIZE;
        let (lo, hi) = (((o - 1) * cell).as_dvec2(), ((o + CHUNK_SIZE + 1) * cell).as_dvec2());
        let Some((low, high)) = self.span(lo, hi) else { return sketch };
        let (low, high) = (low / cell, high / cell - 1);
        let mut out = match sketch {
            Some(s) => {
                let was = s.low;
                let mut out = s.stretched(low - 1, high + 1);
                if ground {
                    let deeper = (was - out.low) as usize * (SKETCH_SIDE * SKETCH_SIDE) as usize;
                    out.blocks[..deeper].fill(STONE);
                }
                out
            }
            None => Sketch::new(low - 1, high + 1),
        };
        for y in low..=high {
            for z in 0..SKETCH_SIDE {
                for x in 0..SKETCH_SIDE {
                    let p = IVec3::new(o.x + x - 1, y, o.y + z - 1);
                    let (b, full) = self.at(cell, p);
                    if self.knows(cell, p) {
                        out.put(x - 1, y, z - 1, AIR);
                    }
                    if b != AIR && full {
                        out.put(x - 1, y, z - 1, b);
                    } else if b != AIR && self.at(cell, p - IVec3::Y).1 {
                        out.put(x - 1, y - 1, z - 1, b);
                    }
                }
            }
        }
        Some(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A plain of grass on stone, its top at `top`, with a wall on it.
    fn plain(top: i32, chunk_y: i32) -> BlockStorage {
        let mut b = BlockStorage::default();
        for i in 0..CHUNK_VOLUME as i32 {
            let p = IVec3::new(i % 32, i / 1024, i / 32 % 32);
            let y = p.y + chunk_y * CHUNK_SIZE;
            let what = if y < top { STONE } else if y == top { GRASS } else if p.x == 8 && y < top + 6 { PLANKS } else { AIR };
            b.set(spot(p), what);
        }
        b
    }

    #[test]
    fn saved_land_looks_the_same_in_every_size() {
        // Around the seam of two chunks, on the far side of zero.
        let eight = std::array::from_fn(|i| Some(plain(33, i as i32 >> 2)));
        let mut look = OldLook::default();
        look.add(IVec3::new(-1, 0, 0), coarse(&eight).unwrap(), false);
        assert_eq!(look.span(DVec2::splat(-10.0), DVec2::splat(10.0)), Some((0, 64)));
        assert_eq!(look.span(DVec2::splat(1.0), DVec2::splat(10.0)), None);
        for cell in [1, 2, 4, 8] {
            let s = look.draw_over(None, IVec2::new(-1, 0), cell, false).unwrap();
            let column = |x: i32| (s.low..s.low + s.layers()).rev().find(|y| s.at(x, *y, 0) != AIR).map(|y| ((y + 1) * cell, s.at(x, y, 0)));
            let (top, b) = column(CHUNK_SIZE - 1).unwrap();
            assert!((top - 34).abs() <= cell / 2 && b == GRASS, "cells of {cell}: {top}, {b:?}");
            // The wall, from the end nearest zero: 24 blocks in, or 56.
            // Too thin to show in the biggest.
            let wall = column(CHUNK_SIZE - 1 - 23 / cell).unwrap();
            assert!(cell == 8 || wall.1 == PLANKS && (wall.0 - 39).abs() < cell.max(2) + 1, "cells of {cell}: {wall:?}");
            assert_eq!(s.at(CHUNK_SIZE, 33 / cell, 0), AIR, "nothing beyond");
        }
        assert!(coarse::<BlockStorage>(&std::array::from_fn(|_| None)).is_none());
    }

    #[test]
    fn what_people_change_takes_the_place_of_what_was_there() {
        // Level stone, as the generator would have it, in every size.
        let sketch = |cell: i32| {
            let mut s = Sketch::new(0, 40 / cell - 1);
            s.blocks.fill(STONE);
            Some(s)
        };
        // A pit, a hut with thin walls and a roof of slabs, a post and a bridge.
        let mut b = plain(40, 1);
        for (x, z) in (0..32).flat_map(|z| (0..32).map(move |x| (x, z))) {
            for y in 0..32 {
                let there = match (x, y, z) {
                    (20..30, _, 20..30) => AIR,
                    _ if y < 8 => STONE,
                    (2..8, 8..12, 2 | 7) | (2 | 7, 8..12, 2..8) => BRICKS,
                    (2..8, 12, 2..8) => BRICK_SLAB,
                    (14, 8..20, 4) | (16..32, 20, 10) => HARDWOOD_PLANKS,
                    (2..8, 8, 20..26) => TALL_GRASS,
                    _ => AIR,
                };
                b.set(spot(IVec3::new(x, y, z)), there);
            }
        }
        let mut eight: [Option<BlockStorage>; 8] = std::array::from_fn(|i| (i < 4).then_some(BlockStorage::Uniform(STONE)));
        for i in 5..8 {
            let mut plain = BlockStorage::default();
            (0..CHUNK_VOLUME).filter(|j| j / 1024 < 8).for_each(|j| plain.set(j, STONE));
            eight[i] = Some(plain);
        }
        eight[4] = Some(b);
        let mut look = OldLook::default();
        look.add(IVec3::ZERO, coarse(&eight).unwrap(), true);
        // What's known of older land has to give way.
        look.add(IVec3::ZERO, BlockStorage::Uniform(ICE), false);
        for cell in [1, 2, 4] {
            let s = look.draw_over(sketch(cell), IVec2::ZERO, cell, true).unwrap();
            let at = |x: i32, y: i32, z: i32| s.at(x / cell, y / cell, z / cell);
            assert!(at(24, 36, 24) == AIR && at(12, 36, 24) == STONE && at(12, 40, 24) == AIR, "the pit in cells of {cell}");
            assert!(at(2, 41, 5) == BRICKS && at(4, 44, 4) == BRICK_SLAB, "the hut in cells of {cell}");
            assert!(at(14, 48, 4) == HARDWOOD_PLANKS && at(24, 52, 10) == HARDWOOD_PLANKS, "thin things in cells of {cell}");
            assert_eq!(at(4, 40, 22), AIR, "grass is too small");
        }
        // Taken down again, it's gone. Rock goes on below the sketch.
        look.add(IVec3::ZERO, BlockStorage::Uniform(AIR), true);
        let s = look.draw_over(sketch(2), IVec2::ZERO, 2, true).unwrap();
        assert!(s.at(5, 5, 5) == AIR && s.at(5, -1, 5) == STONE);
    }
}
