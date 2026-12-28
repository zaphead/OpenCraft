//! Voxel lighting: flood-fill sky light and coloured block light.
//!
//! Model:
//! * Every voxel stores sky light and red, green and blue block light, each
//!   0..=15 (see [`Light`]).
//! * Sky light *sources* are voxels above their column's heightmap top; they
//!   are fixed at 15. Block light sources are emissive blocks, per channel.
//! * Each channel spreads independently to the six neighbours, losing
//!   `1 + opacity(neighbour)`, so overlapping coloured lights mix.
//!
//! Work is split in two so the expensive part runs off the main thread:
//! 1. [`compute_internal`] lights a single chunk in isolation (worker thread).
//! 2. [`integrate_chunk`] exchanges light across the borders of a newly
//!    inserted chunk; [`relight_block`] / [`on_height_changed`] perform
//!    incremental removal + re-propagation for edits.
//!
//! The incremental algorithm is the classic two-phase BFS: a removal phase
//! darkens every voxel whose light was derived from a removed source, then an
//! add phase re-propagates from all surviving light at the boundary.

use std::collections::VecDeque;
use std::sync::Arc;

use glam::IVec3;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::storage::{Light, pack_light};
use crate::world::VoxelWorld;
use crate::{
    BlockId, BlockStorage, CHUNK_AREA, CHUNK_MASK, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, FACE_DIRS, LightStorage,
    column_index, local_index, local_xyz, split_block,
};

pub const MAX_LIGHT: u8 = 15;

/// Chunks whose mesh must be rebuilt because blocks or light changed.
#[derive(Default, Debug)]
pub struct LightChanges {
    pub chunks: FxHashSet<ChunkPos>,
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
pub enum Channel {
    Sky,
    Red,
    Green,
    Blue,
}

impl Channel {
    pub const ALL: [Channel; 4] = [Channel::Sky, Channel::Red, Channel::Green, Channel::Blue];
    pub const BLOCK: [Channel; 3] = [Channel::Red, Channel::Green, Channel::Blue];

    #[inline(always)]
    const fn shift(self) -> u32 {
        match self {
            Channel::Sky => 12,
            Channel::Red => 8,
            Channel::Green => 4,
            Channel::Blue => 0,
        }
    }

    #[inline(always)]
    pub fn get(self, v: Light) -> u8 {
        ((v >> self.shift()) & 15) as u8
    }

    #[inline(always)]
    pub fn put(self, v: Light, l: u8) -> Light {
        (v & !(15 << self.shift())) | ((l as Light & 15) << self.shift())
    }

    /// Emission of `block` on this channel (sky light has no emitters).
    #[inline(always)]
    fn emission(self, block: BlockId) -> u8 {
        match self {
            Channel::Sky => 0,
            Channel::Red => block.def().emission[0],
            Channel::Green => block.def().emission[1],
            Channel::Blue => block.def().emission[2],
        }
    }
}

/// Level a voxel holds regardless of its surroundings.
#[inline(always)]
fn fixed_level(ch: Channel, block: BlockId, wy: i32, top: i32) -> u8 {
    match ch {
        Channel::Sky => {
            if wy > top && block.opacity() == 0 {
                MAX_LIGHT
            } else {
                0
            }
        }
        _ => ch.emission(block),
    }
}

// ---------------------------------------------------------------------------
// Phase 1: single chunk, no neighbours. Pure function, safe on any thread.
// ---------------------------------------------------------------------------

/// Lights a chunk using only its own blocks and its column heightmap.
/// Cross-border light is added later by [`integrate_chunk`].
pub fn compute_internal(pos: ChunkPos, blocks: &BlockStorage, heights: &[i32; CHUNK_AREA]) -> LightStorage {
    let base = pos.origin().y;
    let top_y = base + CHUNK_MASK;
    let (min_top, max_top) = heights.iter().fold((i32::MAX, i32::MIN), |(lo, hi), &h| (lo.min(h), hi.max(h)));
    let has_emitters = blocks.palette().iter().any(|b| b.def().emits());

    if let Some(u) = blocks.uniform() {
        if u.opacity() >= MAX_LIGHT && !u.def().emits() {
            return LightStorage::Uniform(0);
        }
        if u.opacity() == 0 && base > max_top {
            return LightStorage::Uniform(LightStorage::FULL_SKY);
        }
        if !u.def().emits() && top_y <= min_top {
            return LightStorage::Uniform(0);
        }
    }

    let mut dense = vec![crate::blocks::AIR; CHUNK_VOLUME];
    blocks.fill_dense(&mut dense);
    let opacity: Vec<u8> = dense.iter().map(|b| b.opacity()).collect();

    let mut sky = vec![0u8; CHUNK_VOLUME];
    let mut queue: VecDeque<u16> = VecDeque::new();

    if top_y > min_top {
        for z in 0..CHUNK_SIZE {
            for x in 0..CHUNK_SIZE {
                let top = heights[column_index(x, z)];
                let first = (top + 1 - base).max(0);
                if first > CHUNK_MASK {
                    continue;
                }
                for ly in first..CHUNK_SIZE {
                    let i = local_index(x, ly, z);
                    if opacity[i] == 0 {
                        sky[i] = MAX_LIGHT;
                    }
                }
                // Seeds: exposed voxels next to an unexposed in-chunk column,
                // plus the lowest exposed voxel (light flows down into it).
                let mut seed_hi = first;
                for (dx, dz) in [(1, 0), (-1, 0), (0, 1), (0, -1)] {
                    let (nx, nz) = (x + dx, z + dz);
                    if (0..CHUNK_SIZE).contains(&nx) && (0..CHUNK_SIZE).contains(&nz) {
                        seed_hi = seed_hi.max(heights[column_index(nx, nz)] - base);
                    }
                }
                for ly in first..=seed_hi.min(CHUNK_MASK) {
                    let i = local_index(x, ly, z);
                    if sky[i] == MAX_LIGHT {
                        queue.push_back(i as u16);
                    }
                }
            }
        }
        flood_local(&mut sky, &opacity, &mut queue);
    }

    let mut out: Box<[Light]> = sky.iter().map(|&s| pack_light(s, [0; 3])).collect();
    if has_emitters {
        let mut channel = vec![0u8; CHUNK_VOLUME];
        for ch in Channel::BLOCK {
            channel.fill(0);
            for (i, b) in dense.iter().enumerate() {
                let e = ch.emission(*b);
                if e > 0 {
                    channel[i] = e;
                    queue.push_back(i as u16);
                }
            }
            if queue.is_empty() {
                continue;
            }
            flood_local(&mut channel, &opacity, &mut queue);
            for (o, &l) in out.iter_mut().zip(channel.iter()) {
                *o = ch.put(*o, l);
            }
        }
    }

    let first = out[0];
    if out.iter().all(|&v| v == first) {
        return LightStorage::Uniform(first);
    }
    LightStorage::Dense(out)
}

fn flood_local(light: &mut [u8], opacity: &[u8], queue: &mut VecDeque<u16>) {
    while let Some(i) = queue.pop_front() {
        let i = i as usize;
        let l = light[i];
        if l <= 1 {
            continue;
        }
        let (x, y, z) = local_xyz(i);
        let mut visit = |n: usize| {
            let op = opacity[n];
            if op >= MAX_LIGHT {
                return;
            }
            let nl = (l - 1).saturating_sub(op);
            if nl > light[n] {
                light[n] = nl;
                queue.push_back(n as u16);
            }
        };
        if x < CHUNK_MASK {
            visit(i + 1);
        }
        if x > 0 {
            visit(i - 1);
        }
        if z < CHUNK_MASK {
            visit(i + CHUNK_SIZE as usize);
        }
        if z > 0 {
            visit(i - CHUNK_SIZE as usize);
        }
        if y < CHUNK_MASK {
            visit(i + CHUNK_AREA);
        }
        if y > 0 {
            visit(i - CHUNK_AREA);
        }
    }
}

// ---------------------------------------------------------------------------
// Phase 2: cross-chunk propagation on the main thread.
// ---------------------------------------------------------------------------

const SOURCE: u8 = 0xFF;

/// A queued unit of work for one voxel.
/// * add queue: `val` is a candidate level arriving at the voxel (before its
///   own opacity is subtracted), or `SOURCE` to spread the voxel's own level.
/// * removal queue: `val` is the old level of a darkened neighbour.
#[derive(Copy, Clone)]
struct Entry {
    idx: u16,
    val: u8,
}

struct Propagator {
    ch: Channel,
    add: FxHashMap<ChunkPos, VecDeque<Entry>>,
    remove: FxHashMap<ChunkPos, VecDeque<Entry>>,
}

/// Neighbour of local voxel `i` in direction `d` (0..6, see FACE_DIRS):
/// returns the chunk offset (zero if inside) and the neighbour's local index.
#[inline(always)]
fn neighbor(i: usize, d: usize) -> (bool, usize) {
    let (x, y, z) = local_xyz(i);
    let (dx, dy, dz) = (FACE_DIRS[d].x, FACE_DIRS[d].y, FACE_DIRS[d].z);
    let (nx, ny, nz) = (x + dx, y + dy, z + dz);
    let inside = (0..CHUNK_SIZE).contains(&nx) && (0..CHUNK_SIZE).contains(&ny) && (0..CHUNK_SIZE).contains(&nz);
    (inside, local_index(nx & CHUNK_MASK, ny & CHUNK_MASK, nz & CHUNK_MASK))
}

/// Accumulates which neighbouring meshes sample a changed voxel.
#[derive(Default)]
struct TouchMask(u32);

impl TouchMask {
    #[inline(always)]
    fn touch(&mut self, i: usize) {
        let (x, y, z) = local_xyz(i);
        let b = |v: i32| -> i32 {
            if v == 0 {
                0
            } else if v == CHUNK_MASK {
                2
            } else {
                1
            }
        };
        self.0 |= 1 << (b(x) + b(y) * 3 + b(z) * 9);
    }

    fn flush(&self, pos: ChunkPos, changes: &mut LightChanges) {
        if self.0 == 0 {
            return;
        }
        changes.chunks.insert(pos);
        for bit in 0..27 {
            if self.0 & (1 << bit) == 0 {
                continue;
            }
            let (bx, by, bz) = (bit % 3 - 1, (bit / 3) % 3 - 1, bit / 9 - 1);
            for dy in span(by) {
                for dz in span(bz) {
                    for dx in span(bx) {
                        if dx != 0 || dy != 0 || dz != 0 {
                            changes.chunks.insert(pos.offset(IVec3::new(dx, dy, dz)));
                        }
                    }
                }
            }
        }
    }
}

#[inline]
fn span(b: i32) -> std::ops::RangeInclusive<i32> {
    if b < 0 { b..=0 } else { 0..=b }
}

impl Propagator {
    fn new(ch: Channel) -> Self {
        Self { ch, add: FxHashMap::default(), remove: FxHashMap::default() }
    }

    fn push_add(&mut self, pos: ChunkPos, idx: usize, val: u8) {
        self.add.entry(pos).or_default().push_back(Entry { idx: idx as u16, val });
    }

    fn push_remove(&mut self, pos: ChunkPos, idx: usize, val: u8) {
        self.remove.entry(pos).or_default().push_back(Entry { idx: idx as u16, val });
    }

    fn run(&mut self, world: &mut VoxelWorld, changes: &mut LightChanges) {
        while let Some(&pos) = self.remove.keys().next() {
            let entries = self.remove.remove(&pos).unwrap();
            self.process_remove(world, pos, entries, changes);
        }
        while let Some(&pos) = self.add.keys().next() {
            let entries = self.add.remove(&pos).unwrap();
            self.process_add(world, pos, entries, changes);
        }
    }

    fn process_remove(
        &mut self,
        world: &mut VoxelWorld,
        pos: ChunkPos,
        mut queue: VecDeque<Entry>,
        changes: &mut LightChanges,
    ) {
        let VoxelWorld { chunks, columns } = world;
        let Some(chunk) = chunks.get_mut(&pos) else { return };
        let heights = columns.get(&pos.column()).map(|c| &c.heights);
        let base_y = pos.origin().y;
        let blocks = Arc::clone(&chunk.blocks);
        let light = Arc::make_mut(&mut chunk.light);
        let ch = self.ch;
        let mut touched = TouchMask::default();
        let mut respread: Vec<usize> = Vec::new();

        while let Some(e) = queue.pop_front() {
            let i = e.idx as usize;
            let v = light.get(i);
            let cur = ch.get(v);
            if cur == 0 {
                continue;
            }
            let (x, y, z) = local_xyz(i);
            let top = heights.map_or(i32::MAX, |h| h[column_index(x, z)]);
            let fixed = fixed_level(ch, blocks.get(i), base_y + y, top);
            if cur < e.val && cur > fixed {
                light.set(i, ch.put(v, fixed));
                touched.touch(i);
                if fixed > 0 {
                    respread.push(i);
                }
                for d in 0..6 {
                    let (inside, n) = neighbor(i, d);
                    if inside {
                        queue.push_back(Entry { idx: n as u16, val: cur });
                    } else {
                        self.push_remove(pos.offset(FACE_DIRS[d]), n, cur);
                    }
                }
            } else {
                respread.push(i);
            }
        }
        for i in respread {
            self.push_add(pos, i, SOURCE);
        }
        touched.flush(pos, changes);
        chunk.version += 1;
    }

    fn process_add(
        &mut self,
        world: &mut VoxelWorld,
        pos: ChunkPos,
        mut queue: VecDeque<Entry>,
        changes: &mut LightChanges,
    ) {
        let Some(chunk) = world.chunks.get_mut(&pos) else { return };
        let blocks = Arc::clone(&chunk.blocks);
        let ch = self.ch;
        // Check for work before forcing a copy-on-write of the light array.
        let light_ro = &*chunk.light;
        let any = queue.iter().any(|e| {
            e.val == SOURCE || {
                let op = blocks.get(e.idx as usize).opacity();
                op < MAX_LIGHT && e.val.saturating_sub(op) > ch.get(light_ro.get(e.idx as usize))
            }
        });
        if !any {
            return;
        }
        let light = Arc::make_mut(&mut chunk.light);
        let mut touched = TouchMask::default();

        while let Some(e) = queue.pop_front() {
            let i = e.idx as usize;
            let v = light.get(i);
            let cur = ch.get(v);
            let l = if e.val == SOURCE {
                cur
            } else {
                let op = blocks.get(i).opacity();
                if op >= MAX_LIGHT {
                    continue;
                }
                let nl = e.val.saturating_sub(op);
                if nl <= cur {
                    continue;
                }
                light.set(i, ch.put(v, nl));
                touched.touch(i);
                nl
            };
            if l <= 1 {
                continue;
            }
            for d in 0..6 {
                let (inside, n) = neighbor(i, d);
                if inside {
                    queue.push_back(Entry { idx: n as u16, val: l - 1 });
                } else {
                    self.push_add(pos.offset(FACE_DIRS[d]), n, l - 1);
                }
            }
        }
        if touched.0 != 0 {
            chunk.version += 1;
        }
        touched.flush(pos, changes);
    }
}

/// Exchanges light between a freshly inserted chunk (already lit internally)
/// and its six face neighbours.
pub fn integrate_chunk(world: &mut VoxelWorld, pos: ChunkPos, changes: &mut LightChanges) {
    for ch in Channel::ALL {
        let mut prop = Propagator::new(ch);
        let Some(me) = world.chunks.get(&pos) else { return };
        for (d, dir) in FACE_DIRS.iter().enumerate() {
            let npos = pos.offset(*dir);
            let Some(nb) = world.chunks.get(&npos) else { continue };
            let axis = d / 2;
            let positive = d % 2 == 0;
            let (mine, theirs) = if positive { (CHUNK_MASK, 0) } else { (0, CHUNK_MASK) };
            for a in 0..CHUNK_SIZE {
                for b in 0..CHUNK_SIZE {
                    let (mi, ti) = match axis {
                        0 => (local_index(mine, a, b), local_index(theirs, a, b)),
                        1 => (local_index(a, mine, b), local_index(a, theirs, b)),
                        _ => (local_index(a, b, mine), local_index(a, b, theirs)),
                    };
                    let nl = ch.get(nb.light.get(ti));
                    if nl > 1 {
                        prop.push_add(pos, mi, nl - 1);
                    }
                    let ml = ch.get(me.light.get(mi));
                    if ml > 1 {
                        prop.push_add(npos, ti, ml - 1);
                    }
                }
            }
        }
        prop.run(world, changes);
    }
}

/// Incremental update after the block at `p` changed from `old` to `new`.
/// The heightmap must already reflect the change.
pub fn relight_block(world: &mut VoxelWorld, p: IVec3, _old: BlockId, new: BlockId, changes: &mut LightChanges) {
    let (cpos, i) = split_block(p);
    let top = world.column_top(p.x, p.z).unwrap_or(i32::MAX);
    for ch in Channel::ALL {
        let mut prop = Propagator::new(ch);
        let Some(chunk) = world.chunks.get_mut(&cpos) else { return };
        let v = chunk.light.get(i);
        let old_l = ch.get(v);
        let fixed = fixed_level(ch, new, p.y, top);
        if old_l != fixed {
            Arc::make_mut(&mut chunk.light).set(i, ch.put(v, fixed));
            chunk.version += 1;
        }
        if old_l > fixed {
            for d in 0..6 {
                let (inside, n) = neighbor(i, d);
                let np = if inside { cpos } else { cpos.offset(FACE_DIRS[d]) };
                prop.push_remove(np, n, old_l);
            }
        }
        if fixed > 0 {
            prop.push_add(cpos, i, SOURCE);
        }
        for d in 0..6 {
            let (inside, n) = neighbor(i, d);
            let np = if inside { cpos } else { cpos.offset(FACE_DIRS[d]) };
            prop.push_add(np, n, SOURCE);
        }
        prop.run(world, changes);
    }
}

/// Re-lights a column after its heightmap top moved from `old_top` to
/// `new_top`. Only loaded chunks are touched.
pub fn on_height_changed(
    world: &mut VoxelWorld,
    x: i32,
    z: i32,
    old_top: i32,
    new_top: i32,
    changes: &mut LightChanges,
) {
    let col = crate::ColumnPos::from_block(x, z);
    let Some(c) = world.columns.get(&col) else { return };
    let (lo_chunk, hi_chunk) = (c.chunk_y_min, c.chunk_y_max);
    if lo_chunk > hi_chunk {
        return;
    }
    let (lx, lz) = (x & CHUNK_MASK, z & CHUNK_MASK);
    let mut prop = Propagator::new(Channel::Sky);
    let covering = new_top > old_top;
    // Voxels whose exposure flips: (min, max] in world y.
    let (y0, y1) = if covering { (old_top, new_top) } else { (new_top, old_top) };
    let cy0 = ((y0 as i64 + 1) >> 5).max(lo_chunk as i64) as i32;
    let cy1 = ((y1 as i64) >> 5).min(hi_chunk as i64) as i32;
    let mut darkened: Vec<(ChunkPos, usize)> = Vec::new();
    for cy in cy0..=cy1 {
        let cpos = col.chunk(cy);
        let Some(chunk) = world.chunks.get_mut(&cpos) else { continue };
        let base = cy * CHUNK_SIZE;
        let ly0 = (y0 + 1 - base).max(0);
        let ly1 = (y1 - base).min(CHUNK_MASK);
        if ly0 > ly1 {
            continue;
        }
        let light = Arc::make_mut(&mut chunk.light);
        chunk.version += 1;
        changes.chunks.insert(cpos);
        for ly in ly0..=ly1 {
            let i = local_index(lx, ly, lz);
            let v = light.get(i);
            if covering {
                if Channel::Sky.get(v) > 0 {
                    light.set(i, Channel::Sky.put(v, 0));
                    darkened.push((cpos, i));
                }
            } else if chunk.blocks.get(i).opacity() == 0 {
                light.set(i, Channel::Sky.put(v, MAX_LIGHT));
                prop.push_add(cpos, i, SOURCE);
            }
        }
    }
    // Every darkened voxel previously held full sky light.
    for (cpos, i) in darkened {
        changes.mark_local(cpos, i);
        for d in 0..6 {
            let (inside, n) = neighbor(i, d);
            let np = if inside { cpos } else { cpos.offset(FACE_DIRS[d]) };
            prop.push_remove(np, n, MAX_LIGHT);
        }
    }
    prop.run(world, changes);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;
    use crate::{ColumnPos, LightStorage};

    /// Builds a world of loaded chunks in [-r, r]³ with a flat floor at y = floor_y.
    fn flat_world(r: i32, floor_y: i32) -> (VoxelWorld, LightChanges) {
        let mut world = VoxelWorld::new();
        let mut changes = LightChanges::default();
        for cz in -r..=r {
            for cx in -r..=r {
                let heights = Box::new([floor_y; CHUNK_AREA]);
                world.set_column(ColumnPos::new(cx, cz), heights, &mut changes);
            }
        }
        for cy in -r..=r {
            for cz in -r..=r {
                for cx in -r..=r {
                    let pos = ChunkPos::new(cx, cy, cz);
                    let mut blocks = BlockStorage::Uniform(AIR);
                    for ly in 0..CHUNK_SIZE {
                        let wy = cy * CHUNK_SIZE + ly;
                        if wy <= floor_y {
                            for lz in 0..CHUNK_SIZE {
                                for lx in 0..CHUNK_SIZE {
                                    blocks.set(local_index(lx, ly, lz), STONE);
                                }
                            }
                        }
                    }
                    blocks.compact();
                    let heights = world.columns[&pos.column()].heights.clone();
                    let light = compute_internal(pos, &blocks, &heights);
                    world.insert_chunk(pos, Arc::new(blocks), Arc::new(light), &mut changes);
                }
            }
        }
        (world, changes)
    }

    fn sky(world: &VoxelWorld, p: IVec3) -> u8 {
        Channel::Sky.get(world.light(p).unwrap())
    }
    fn blk(world: &VoxelWorld, p: IVec3) -> u8 {
        Channel::Red.get(world.light(p).unwrap())
    }
    fn rgb(world: &VoxelWorld, p: IVec3) -> [u8; 3] {
        crate::storage::light_rgb(world.light(p).unwrap())
    }

    #[test]
    fn open_sky_is_full() {
        let (world, _) = flat_world(1, 0);
        assert_eq!(sky(&world, IVec3::new(0, 1, 0)), 15);
        assert_eq!(sky(&world, IVec3::new(-20, 40, 17)), 15);
        assert_eq!(sky(&world, IVec3::new(0, 0, 0)), 0);
        assert_eq!(world.light(IVec3::new(0, 1, 0)).unwrap(), LightStorage::FULL_SKY);
    }

    #[test]
    fn lamp_spreads_and_is_removed() {
        let (mut world, mut ch) = flat_world(1, 0);
        // Roof everything so sky light doesn't interfere at the probe points.
        let lamp = IVec3::new(31, 5, 0); // on a chunk border to exercise cross-chunk propagation
        world.set_block(lamp, LAMP, &mut ch);
        assert_eq!(blk(&world, lamp), 15);
        assert_eq!(blk(&world, lamp + IVec3::X), 14);
        assert_eq!(blk(&world, lamp + IVec3::new(3, 0, 0)), 12);
        assert_eq!(blk(&world, lamp + IVec3::new(-2, 2, 1)), 10);
        assert_eq!(blk(&world, lamp + IVec3::new(14, 0, 0)), 1);
        assert_eq!(blk(&world, lamp + IVec3::new(15, 0, 0)), 0);
        // Green and blue fall off from their own (lower) emission.
        assert_eq!(rgb(&world, lamp + IVec3::new(3, 0, 0)), [12, 11, 8]);
        world.set_block(lamp, AIR, &mut ch);
        for d in [IVec3::ZERO, IVec3::X, IVec3::new(3, 0, 0), IVec3::new(-2, 2, 1)] {
            assert_eq!(rgb(&world, lamp + d), [0, 0, 0], "residual light at {:?}", lamp + d);
        }
    }

    #[test]
    fn coloured_lights_mix_and_remove_independently() {
        let (mut world, mut ch) = flat_world(1, 0);
        let rose = IVec3::new(0, 4, 0);
        let azure = IVec3::new(6, 4, 0);
        world.set_block(rose, ROSE_CRYSTAL, &mut ch);
        world.set_block(azure, AZURE_CRYSTAL, &mut ch);
        // Halfway: red from the rose crystal, blue from both, green mostly azure.
        let mid = IVec3::new(3, 4, 0);
        assert_eq!(rgb(&world, mid), [8, 3, 8]);
        // Removing the rose crystal leaves exactly the azure light.
        world.set_block(rose, AIR, &mut ch);
        assert_eq!(rgb(&world, mid), [0, 3, 8]);
        assert_eq!(rgb(&world, rose), [0, 0, 5]);
        // And the internal (worker) lighting agrees with incremental edits.
        let pos = ChunkPos::new(0, 0, 0);
        let internal = compute_internal(pos, &world.chunks[&pos].blocks, &world.columns[&pos.column()].heights);
        assert_eq!(internal.get(local_index(3, 4, 0)), world.light(mid).unwrap());
    }

    #[test]
    fn covering_column_shadows_and_uncovering_restores() {
        let (mut world, mut ch) = flat_world(1, 0);
        let p = IVec3::new(5, 10, 5);
        world.set_block(p, STONE, &mut ch);
        assert_eq!(world.column_top(5, 5), Some(10));
        // Directly below the new block: lit from the sides only.
        assert_eq!(sky(&world, IVec3::new(5, 9, 5)), 14);
        assert_eq!(sky(&world, IVec3::new(5, 1, 5)), 14);
        // Build a 5x5 roof at y=10 and check the centre underneath darkens further.
        for dz in -2..=2 {
            for dx in -2..=2 {
                world.set_block(IVec3::new(5 + dx, 10, 5 + dz), STONE, &mut ch);
            }
        }
        assert_eq!(sky(&world, IVec3::new(5, 9, 5)), 12);
        assert_eq!(sky(&world, IVec3::new(5, 1, 5)), 12);
        // Remove the roof: back to full sky.
        for dz in -2..=2 {
            for dx in -2..=2 {
                world.set_block(IVec3::new(5 + dx, 10, 5 + dz), AIR, &mut ch);
            }
        }
        assert_eq!(world.column_top(5, 5), Some(0));
        assert_eq!(sky(&world, IVec3::new(5, 9, 5)), 15);
        assert_eq!(sky(&world, IVec3::new(5, 1, 5)), 15);
    }

    #[test]
    fn digging_down_lets_light_in() {
        let (mut world, mut ch) = flat_world(1, 0);
        // Dig a 1x1 shaft down to y = -5, then a side tunnel at y = -5.
        for y in -5..=0 {
            world.set_block(IVec3::new(3, y, 3), AIR, &mut ch);
        }
        assert_eq!(world.column_top(3, 3), Some(-6));
        assert_eq!(sky(&world, IVec3::new(3, -5, 3)), 15);
        world.set_block(IVec3::new(4, -5, 3), AIR, &mut ch);
        world.set_block(IVec3::new(5, -5, 3), AIR, &mut ch);
        assert_eq!(sky(&world, IVec3::new(4, -5, 3)), 14);
        assert_eq!(sky(&world, IVec3::new(5, -5, 3)), 13);
        // Seal the shaft: the tunnel goes dark.
        world.set_block(IVec3::new(3, 0, 3), STONE, &mut ch);
        assert_eq!(sky(&world, IVec3::new(3, -5, 3)), 0);
        assert_eq!(sky(&world, IVec3::new(5, -5, 3)), 0);
    }

    #[test]
    fn internal_matches_incremental() {
        // A chunk with an overhang lit internally must equal lighting reached
        // by editing the same shape into an existing world.
        let (mut world, mut ch) = flat_world(1, 0);
        for x in 2..12 {
            for z in 2..12 {
                world.set_block(IVec3::new(x, 6, z), STONE, &mut ch);
            }
        }
        let pos = ChunkPos::new(0, 0, 0);
        let blocks = world.chunks[&pos].blocks.clone();
        let heights = world.columns[&pos.column()].heights.clone();
        let internal = compute_internal(pos, &blocks, &heights);
        // Inside the chunk, away from borders, internal lighting is exact.
        for x in 4..10 {
            for z in 4..10 {
                for y in 1..6 {
                    let i = local_index(x, y, z);
                    assert_eq!(
                        internal.get(i),
                        world.chunks[&pos].light.get(i),
                        "mismatch at {x},{y},{z}"
                    );
                }
            }
        }
    }
}
