//! The world drawn coarsely, for seeing it from far off: the same ground,
//! trees and ruins, in cells of 1, 2, 4 or 8 blocks a side.

use std::sync::Arc;

use glam::{DVec2, IVec2, IVec3};
use oc_core::block::Shape;
use oc_core::blocks::*;
use oc_core::{BlockId, CHUNK_SIZE};
use rustc_hash::FxHashMap;

use super::{Ground, Islands, Isle, TREE_CELL};
use crate::giants::{GIANT_CELL, GIANT_MAX, GIANT_REACH};
use crate::hash3;
use crate::noise::{hash2, unit};
use crate::trees::{TREE_REACH, grow};

/// Cells along each side of a sketch: a chunk's worth and one more all round,
/// so that whoever draws it knows what its sides touch.
pub const SKETCH_SIDE: i32 = CHUNK_SIZE + 2;
const AREA: usize = (SKETCH_SIDE * SKETCH_SIDE) as usize;

/// Which of the two lands lying over each other.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Layer {
    Stony,
    Islands,
}

/// A column of the world, chunk-wide in cells.
pub struct Sketch {
    /// The lowest layer, in cells.
    pub low: i32,
    /// Layer by layer from the bottom, each `SKETCH_SIDE` rows of as many.
    pub blocks: Vec<BlockId>,
}

impl Sketch {
    pub(super) fn new(low: i32, high: i32) -> Self {
        Self { low, blocks: vec![AIR; (high - low + 1).max(0) as usize * AREA] }
    }

    /// The same with room for more above and below.
    pub(super) fn stretched(self, low: i32, high: i32) -> Self {
        let (low, high) = (low.min(self.low), high.max(self.low + self.layers() - 1));
        let mut out = Self::new(low, high);
        let from = (self.low - low) as usize * AREA;
        out.blocks[from..from + self.blocks.len()].copy_from_slice(&self.blocks);
        out
    }

    pub(super) fn put(&mut self, x: i32, y: i32, z: i32, b: BlockId) {
        if let Some(i) = self.index(x, y, z) {
            self.blocks[i] = b;
        }
    }

    pub fn layers(&self) -> i32 {
        (self.blocks.len() / AREA) as i32
    }

    /// Cells count from -1 across, and in the world's own numbers upwards.
    fn index(&self, x: i32, y: i32, z: i32) -> Option<usize> {
        let across = 0..SKETCH_SIDE;
        let inside = across.contains(&(x + 1)) && across.contains(&(z + 1)) && (0..self.layers()).contains(&(y - self.low));
        inside.then(|| (y - self.low) as usize * AREA + ((z + 1) * SKETCH_SIDE + x + 1) as usize)
    }

    pub fn at(&self, x: i32, y: i32, z: i32) -> BlockId {
        self.index(x, y, z).map_or(AIR, |i| self.blocks[i])
    }
}

/// The layer of cells whose top is nearest the top of block `y`.
fn top_cell(y: i32, cell: i32) -> i32 {
    (y + 1 + cell / 2).div_euclid(cell) - 1
}

/// Which of the blocks in one cell gives it its colour: skin before what it
/// grows on.
pub(super) fn showy(b: BlockId) -> u8 {
    match b {
        LOG | PALE_LOG | HARDWOOD_LOG | MUSHROOM_STEM => 0,
        _ if b.def().emits() => 1,
        _ => 2,
    }
}

impl Islands {
    /// How low and high (in blocks) a square of the world may reach, if
    /// there's anything in it.
    pub fn sketch_span(&self, land: Layer, lo: DVec2, hi: DVec2) -> Option<(i32, i32)> {
        if land == Layer::Stony {
            return Some((-90, 110));
        }
        let isles = self.isles_in(lo, hi);
        let low = isles.iter().map(|i| i.base - i.depth() as i32 - 40).min()?;
        let high = isles.iter().map(|i| i.base + 100 + GIANT_MAX).max()?;
        Some((low, high))
    }

    /// Draws a square of the world `CHUNK_SIZE` cells of `cell` blocks wide.
    pub fn sketch(&self, land: Layer, at: IVec2, cell: i32) -> Option<Sketch> {
        match land {
            Layer::Stony => Some(self.sketch_stony(at, cell)),
            Layer::Islands => self.sketch_islands(at, cell),
        }
    }

    fn sketch_islands(&self, at: IVec2, cell: i32) -> Option<Sketch> {
        let o = at * CHUNK_SIZE * cell;
        let wide = CHUNK_SIZE * cell;
        // Crowns lean in from outside.
        let reach = GIANT_REACH + cell;
        let isles = self.isles_in((o - reach).as_dvec2(), (o + wide + reach).as_dvec2());
        if isles.is_empty() {
            return None;
        }
        let spot = |v: i32, o: i32| o + v * cell + cell / 2;
        let mut ground: Vec<Option<Ground>> = Vec::with_capacity(AREA);
        for z in -1..=CHUNK_SIZE {
            for x in -1..=CHUNK_SIZE {
                ground.push(self.ground(&isles, spot(x, o.x), spot(z, o.y)));
            }
        }
        // Lakes are drawn as their surface.
        let top = |g: &Ground| top_cell(g.water.map_or(g.top, |w| w.cell()), cell);
        let bottom = |g: &Ground| (g.bottom + cell / 2).div_euclid(cell).min(top(g));
        let grown = self.sketch_growth(&isles, o, cell);
        let lows = ground.iter().flatten().map(bottom).chain(grown.iter().map(|(p, _)| p.y));
        let highs = ground.iter().flatten().map(top).chain(grown.iter().map(|(p, _)| p.y));
        let (low, high) = (lows.min()?, highs.max()?);
        let ruins = self.sketch_ruins(o, cell);
        let high = ruins.iter().map(|(p, _)| p.y).max().map_or(high, |h| h.max(high));
        let mut out = Sketch::new(low - 1, high + 1);
        let column = |x: i32, z: i32| {
            let across = 0..SKETCH_SIDE;
            let inside = across.contains(&(x + 1)) && across.contains(&(z + 1));
            inside.then(|| ground[((z + 1) * SKETCH_SIDE + x + 1) as usize]).flatten()
        };
        // What's solid first, as only what shows needs a colour.
        let inside = |g: &Ground, y: i32| y == top(g) || !g.gap(y * cell + cell / 2);
        for z in -1..=CHUNK_SIZE {
            for x in -1..=CHUNK_SIZE {
                let Some(g) = column(x, z) else { continue };
                for y in bottom(&g)..=top(&g) {
                    if inside(&g, y) {
                        let i = out.index(x, y, z).expect("within its span");
                        out.blocks[i] = STONE;
                    }
                }
            }
        }
        let solid: Vec<bool> = out.blocks.iter().map(|b| *b != AIR).collect();
        for z in 0..CHUNK_SIZE {
            for x in 0..CHUNK_SIZE {
                let Some(g) = column(x, z) else { continue };
                let isle = &isles[g.isle as usize];
                let (wx, wz) = (spot(x, o.x), spot(z, o.y));
                let steps = [(1, 0), (0, 1), (-1, 0), (0, -1)].map(|(dx, dz)| column(x + dx, z + dz).map_or(0, |n| n.top - g.top));
                let (up, down) = (steps.iter().max().unwrap(), -steps.iter().min().unwrap());
                let slope = if g.bank { 0 } else { ((*up).min(down).max(0) + cell / 2) / cell };
                let sandy = g.bank && self.sandbank(wx, wz);
                let highest = top(&g);
                for y in bottom(&g)..=highest {
                    let i = out.index(x, y, z).expect("within its span");
                    let hidden = [1, SKETCH_SIDE as usize, AREA].iter().all(|d| solid[i - d] && solid[i + d]);
                    if !solid[i] || hidden {
                        continue;
                    }
                    let block = if y == highest { g.top } else { (y * cell + cell / 2).clamp(g.bottom, g.top) };
                    let surface = g.surface(block);
                    out.blocks[i] = match g.water {
                        Some(_) if y == highest => WATER,
                        _ => self.earth(isle, wx, block, wz, g, surface, sandy, if surface == g.top { slope } else { 0 }),
                    };
                }
            }
        }
        for (p, b) in ruins {
            if let Some(i) = out.index(p.x, p.y, p.z) {
                out.blocks[i] = b;
            }
        }
        for (p, b) in grown {
            if let Some(i) = out.index(p.x, p.y, p.z)
                && out.blocks[i] == AIR
            {
                out.blocks[i] = b;
            }
        }
        Some(out)
    }

    /// Trees and giants, as cells counted from the corner of the square.
    fn sketch_growth(&self, isles: &[Arc<Isle>], o: IVec2, cell: i32) -> Vec<(IVec3, BlockId)> {
        let wide = CHUNK_SIZE * cell;
        let around = |size: i32, reach: i32| {
            let lo = (o - reach - cell).div_euclid(IVec2::splat(size));
            let hi = (o + wide + reach + cell).div_euclid(IVec2::splat(size));
            (lo.y..=hi.y).flat_map(move |z| (lo.x..=hi.x).map(move |x| (x, z)))
        };
        let corner = IVec3::new(o.x, 0, o.y);
        let mut out = Vec::new();
        let mut blocks: Vec<(IVec3, BlockId)> = Vec::new();
        let mut cells = FxHashMap::default();
        let reach = IVec3::new(GIANT_REACH, 6, GIANT_REACH);
        for (x, z) in around(GIANT_CELL, GIANT_REACH) {
            let Some(g) = self.giant_at(isles, x, z) else { continue };
            blocks.clear();
            g.raise(-reach, reach.with_y(GIANT_MAX), |d, b, _| blocks.push((g.root + d - corner, b)));
            coarsen(&blocks, cell, hash2(self.seed ^ 0x5CE7C, x, z), &mut cells, &mut out);
        }
        for (x, z) in around(TREE_CELL, TREE_REACH) {
            let Some(t) = self.tree_at(isles, x, z) else { continue };
            blocks.clear();
            grow(&t, |d, b, _| blocks.push((t.root + d - corner, b)));
            coarsen(&blocks, cell, t.shape, &mut cells, &mut out);
        }
        out
    }

    fn sketch_ruins(&self, o: IVec2, cell: i32) -> Vec<(IVec3, BlockId)> {
        let mut out = Vec::new();
        for (c, r) in [(self.layout.mill, IVec3::new(24, 30, 24)), (self.layout.lighthouse, IVec3::new(9, 40, 9))] {
            let near = |c: i32, o: i32, r: i32| c + r >= o - cell && c - r <= o + (CHUNK_SIZE + 1) * cell;
            // Smaller than a cell or two from any further.
            if cell > 4 || !self.has_home() || !near(c.x, o.x, r.x) || !near(c.z, o.y, r.z) {
                continue;
            }
            let corner = IVec3::new(o.x, 0, o.y);
            let mut found: FxHashMap<IVec3, (i32, BlockId)> = FxHashMap::default();
            for y in -r.y..=r.y {
                for z in -r.z..=r.z {
                    for x in -r.x..=r.x {
                        let p = c + IVec3::new(x, y, z);
                        let Some(b) = self.ruin(p).filter(|b| !b.is_water() && (b.def().shape == Shape::Cube || cell == 1 && b.def().whole)) else { continue };
                        if b != AIR {
                            let e = found.entry((p - corner).div_euclid(IVec3::splat(cell))).or_insert((0, b));
                            e.0 += 1;
                        }
                    }
                }
            }
            // Walls are a block thick.
            out.extend(found.into_iter().filter(|(_, (n, _))| *n * 4 >= cell * cell).map(|(p, (_, b))| (p, b)));
        }
        out
    }

    fn sketch_stony(&self, at: IVec2, cell: i32) -> Sketch {
        let o = at * CHUNK_SIZE * cell;
        let spot = |v: i32, o: i32| o + v * cell + cell / 2;
        let mut tops = Vec::with_capacity(AREA);
        for z in -1..=CHUNK_SIZE {
            for x in -1..=CHUNK_SIZE {
                tops.push(self.stony_height(spot(x, o.x), spot(z, o.y)));
            }
        }
        let low = top_cell(*tops.iter().min().unwrap(), cell) - 1;
        let high = top_cell(*tops.iter().max().unwrap(), cell);
        let mut out = Sketch::new(low, high + 1);
        for z in -1..=CHUNK_SIZE {
            for x in -1..=CHUNK_SIZE {
                let i = ((z + 1) * SKETCH_SIDE + x + 1) as usize;
                let (wx, wz, top) = (spot(x, o.x), spot(z, o.y), tops[i]);
                let level = |j: usize| tops.get(j).is_none_or(|t| (t - top).abs() <= cell);
                let flat = level(i + 1) && level(i + SKETCH_SIDE as usize);
                let patch = self.detail.fbm2(wx as f64 / 37.0, wz as f64 / 37.0, 2);
                let highest = top_cell(top, cell);
                for y in low..=highest {
                    let block = (y * cell + cell / 2).min(top);
                    let depth = if y == highest { 0 } else { top - block };
                    let b = match depth {
                        0..=1 if flat && patch > 0.18 => CRACKED_EARTH,
                        0 if flat && patch < -0.4 => GRAVEL,
                        0..=11 => DRY_ROCK,
                        _ if block > -40 + (hash3(self.seed ^ 0x57, wx, block, wz) % 5) as i32 => STONE,
                        _ => DEEPSTONE,
                    };
                    let i = out.index(x, y, z).expect("within its span");
                    out.blocks[i] = b;
                }
            }
        }
        out
    }
}

/// Turns the blocks of one tree into cells: the fullest ones, as many as hold
/// about as much as it does, so woods look as dense from any distance.
fn coarsen(blocks: &[(IVec3, BlockId)], cell: i32, luck: u64, cells: &mut FxHashMap<IVec3, (i32, BlockId)>, out: &mut Vec<(IVec3, BlockId)>) {
    let seen = |b: BlockId| b.def().shape == Shape::Cube;
    if cell == 1 {
        out.extend(blocks.iter().filter(|(_, b)| seen(*b)));
        return;
    }
    cells.clear();
    let mut all = 0;
    for &(p, b) in blocks.iter().filter(|(_, b)| seen(*b)) {
        let e = cells.entry(p.div_euclid(IVec3::splat(cell))).or_insert((0, b));
        e.0 += 1;
        all += 1;
        if showy(b) > showy(e.1) {
            e.1 = b;
        }
    }
    let most = (all as f64 / (cell * cell * cell) as f64 + unit(luck)) as usize;
    let most = if cell <= 4 { most.max(1) } else { most };
    let from = out.len();
    let mut full: Vec<_> = cells.iter().map(|(p, (n, b))| (-n, p.to_array(), *b)).collect();
    full.sort_unstable_by_key(|(n, p, _)| (*n, *p));
    out.extend(full.into_iter().take(most).map(|(_, p, b)| (IVec3::from(p), b)));
    debug_assert!(out.len() - from <= most);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Generator;
    use oc_core::{ChunkPos, local_index};

    fn far(seed: u64) -> Islands {
        Islands::new(seed)
    }

    #[test]
    fn at_full_size_it_is_the_ground_itself() {
        let g = Generator::new(7);
        let at = IVec2::new(1, 1);
        let s = g.islands().sketch(Layer::Islands, at, 1).unwrap();
        let (mut same, mut all) = (0, 0);
        for cy in (s.low.div_euclid(32))..=(s.low + s.layers()).div_euclid(32) {
            let chunk = g.generate(ChunkPos::new(at.x, cy, at.y));
            for (y, z, x) in (0..32).flat_map(|y| (0..32).flat_map(move |z| (0..32).map(move |x| (y, z, x)))) {
                let real = chunk.get(local_index(x, y, z));
                let drawn = s.at(x, cy * 32 + y, z);
                if real.is_opaque() || drawn.is_opaque() {
                    all += 1;
                    same += (real.is_opaque() == drawn.is_opaque()) as i32;
                }
            }
        }
        // Caves aside.
        assert!(all > 10_000 && same * 100 > all * 85, "{same} of {all}");
    }

    #[test]
    fn neighbours_agree_about_their_border() {
        let w = far(7);
        for cell in [2, 4, 8] {
            let (a, b) = (w.sketch(Layer::Islands, IVec2::ZERO, cell).unwrap(), w.sketch(Layer::Islands, IVec2::X, cell).unwrap());
            for y in a.low.min(b.low)..a.low + a.layers() {
                for z in 0..32 {
                    assert_eq!(a.at(32, y, z) == AIR, b.at(0, y, z) == AIR, "cell {cell} at {y} {z}");
                }
            }
        }
    }

    #[test]
    fn coarse_land_keeps_its_bulk() {
        let w = far(7);
        let bulk = |cell: i32| {
            let n = 8 / cell;
            let mut all = 0i64;
            for at in (-n..n).flat_map(|z| (-n..n).map(move |x| IVec2::new(x, z))) {
                let Some(s) = w.sketch(Layer::Islands, at, cell) else { continue };
                for y in s.low..s.low + s.layers() {
                    for z in 0..32 {
                        all += (0..32).filter(|x| s.at(*x, y, z) != AIR).count() as i64;
                    }
                }
            }
            (all * (cell as i64).pow(3)) as f64
        };
        let real = bulk(1);
        for cell in [2, 4, 8] {
            let k = bulk(cell) / real;
            assert!((0.93..1.07).contains(&k), "cells of {cell} hold {k:.3} of it");
        }
    }
}
