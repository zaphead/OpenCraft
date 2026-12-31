//! Water as it is drawn: one sheet over everything that is joined, and
//! curtains where it goes over an edge.
//!
//! The world says where water stands and falls; what is drawn glides there.
//! Neighbouring columns share the heights of their corners, so a lake or a
//! river is a single surface without steps or seams. None of it is part of a
//! chunk's mesh: water that moves only has its own patch made again.

use bytemuck::{Pod, Zeroable};
use std::cell::RefCell;

use glam::{IVec2, IVec3, Vec2};
use oc_core::block::BlockId;
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{CHUNK_MASK, CHUNK_SIZE, ChunkPos, ColumnPos, Light, blocks, local_index};
use rustc_hash::{FxHashMap, FxHashSet};

/// How quickly what's drawn follows what is (a second).
const FOLLOW: f32 = 9.0;
const FALL_FOLLOW: f32 = 14.0;
const RUN_FOLLOW: f32 = 4.0;
/// How fast falling water lands, at least (blocks a second).
const LAND_SPEED: f32 = 16.0;
/// Surfaces nearer than this in height are one.
const JOINED: f32 = 1.3;
/// Less than this isn't worth drawing.
const DRY: f32 = 0.004;
/// Patches found in newly loaded land, looked through each frame.
const SCANS: usize = 6;
/// Speed (blocks a second) that a corner's full deflection stands for.
const TOP_RUN: f32 = 8.0;
const SIDES: [IVec2; 4] = [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y];

/// The surface over one cell (or, by `kind`, one side of the water under it).
/// Corners go (0,0), (1,0), (0,1), (1,1) along x and z.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct SheetInstance {
    pub cell: [i32; 3],
    /// Heights of the corners over the cell's foot.
    pub heights: [f32; 4],
    pub run_x: [i8; 4],
    pub run_z: [i8; 4],
    pub light: [u16; 4],
    pub foam: [u8; 4],
    /// Depth at the corners, in quarters of a block.
    pub deep: [u8; 4],
    /// How the surface leans at the corners (rise per block, x and z).
    pub lean_x: [i8; 4],
    pub lean_z: [i8; 4],
    /// 0: the top. 1 to 4: the side towards +x, -x, +z, -z.
    pub kind: u32,
    /// How far the bed is below the cell's foot.
    pub bed: f32,
}

/// Water coming over one edge: a curtain between two corners.
#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable, PartialEq)]
pub struct CurtainInstance {
    /// Where the first corner is, rounded down.
    pub at: [i32; 3],
    /// Heights of the lip over that, at both corners.
    pub lip: [f32; 2],
    /// Where the second corner is from the first (x, z), and nothing.
    pub along: [i8; 4],
    /// Which way it leaves at both corners (x, z each).
    pub out: [i8; 4],
    /// It hangs between these heights over `at`.
    pub span: [f32; 2],
    /// Light at the top and the bottom.
    pub light: [u16; 2],
    /// It ends in the open air.
    pub open: u32,
}

#[derive(Clone, Copy, Debug)]
struct Sheet {
    bed: i32,
    now: f32,
    want: f32,
    run: Vec2,
    run_want: Vec2,
}

#[derive(Clone, Copy, Debug)]
struct Lip {
    a: IVec2,
    b: IVec2,
    heights: [f32; 2],
    out: [Vec2; 2],
}

#[derive(Clone, Debug)]
struct Fall {
    top: f32,
    top_want: f32,
    front: f32,
    front_want: f32,
    /// There's something under it to land on.
    lands: bool,
    lips: Vec<Lip>,
}

#[derive(Clone, Debug, Default)]
struct Cell {
    sheets: Vec<Sheet>,
    falls: Vec<Fall>,
}

#[derive(Default)]
pub struct Patch {
    cells: FxHashMap<u16, Cell>,
    moving: bool,
    stale: bool,
    /// Grows whenever the instances are made anew.
    pub version: u64,
    pub sheets: Vec<SheetInstance>,
    pub curtains: Vec<CurtainInstance>,
    /// Lowest and highest point.
    pub reach: (f32, f32),
}

/// What a column's blocks and surfaces say there should be.
#[derive(Default, Debug)]
struct Wanted {
    /// Bed, top and run.
    sheets: Vec<(i32, f32, Vec2)>,
    /// From, up to, and whether it lands.
    falls: Vec<(i32, i32, bool)>,
}

#[derive(Default)]
pub struct Waters {
    pub patches: FxHashMap<IVec2, Patch>,
    touched: FxHashSet<IVec2>,
    scan: FxHashSet<IVec2>,
    versions: u64,
}

/// Where water is hitting something, for spray and mist.
#[derive(Clone, Copy, Debug)]
pub struct Splash {
    pub at: glam::DVec3,
    /// How far it fell.
    pub drop: f32,
}

fn split(c: IVec2) -> (IVec2, u16) {
    (c.div_euclid(IVec2::splat(CHUNK_SIZE)), ((c.y & CHUNK_MASK) * CHUNK_SIZE + (c.x & CHUNK_MASK)) as u16)
}

/// The chunks of a column that have water in them, lowest first.
fn wet_chunks(world: &VoxelWorld, c: IVec2) -> Vec<ChunkPos> {
    let mut out = Vec::new();
    for layer in 0..2 {
        let col = ColumnPos(c, layer);
        if let Some(d) = world.columns.get(&col) {
            let wet = |p: &ChunkPos| world.chunks[p].blocks.palette().iter().any(|b| b.is_water());
            out.extend(world.loaded_in_column(col, d.chunk_y_min, d.chunk_y_max).filter(wet));
        }
    }
    out.sort_unstable_by_key(|p| p.0.y);
    out
}

/// The heaps of loose ground in a column.
fn heaps<'a>(world: &'a VoxelWorld, at: IVec2, chunks: &'a [ChunkPos]) -> impl Iterator<Item = i32> + 'a {
    let heap = |b: BlockId| b.heap_heights().is_some();
    let some = chunks.iter().filter(move |c| world.chunks.get(c).is_some_and(|c| c.blocks.palette().iter().any(|b| heap(*b))));
    some.flat_map(move |c| {
        let ys = (0..CHUNK_SIZE).map(|ly| c.origin().y + ly);
        ys.filter(move |y| world.block(IVec3::new(at.x, *y, at.y)).is_some_and(heap))
    })
}

fn wanted(world: &VoxelWorld, at: IVec2, chunks: &[ChunkPos]) -> Wanted {
    let mut out = Wanted::default();
    let (lx, lz) = (at.x & CHUNK_MASK, at.y & CHUNK_MASK);
    let block = |y: i32| world.block(IVec3::new(at.x, y, at.y));
    // Runs of standing and of falling water.
    let mut run: Option<(i32, i32, f32)> = None;
    let mut fall: Option<(i32, i32)> = None;
    let end = |run: &mut Option<(i32, i32, f32)>, fall: &mut Option<(i32, i32)>, y: i32, out: &mut Wanted| {
        if let Some((bed, last, top)) = *run
            && y > last + 1
        {
            out.sheets.push((bed, top, Vec2::ZERO));
            *run = None;
        }
        if let Some((lo, hi)) = *fall
            && y > hi + 1
        {
            let lands = block(lo - 1).is_none_or(|b| b.holds_water() || b.is_water());
            out.falls.push((lo, hi + 1, lands));
            *fall = None;
        }
    };
    for c in chunks {
        let b = &world.chunks[c].blocks;
        let base = c.origin().y;
        for ly in 0..CHUNK_SIZE {
            let here = b.get(local_index(lx, ly, lz));
            let y = base + ly;
            if here == blocks::WATERFALL {
                end(&mut run, &mut fall, y, &mut out);
                fall = Some(fall.map_or((y, y), |f| (f.0, y)));
            } else if here.is_water() {
                end(&mut run, &mut fall, y, &mut out);
                run = Some((run.map_or(y, |r| r.0), y, y as f32 + here.water_depth() as f32));
            } else if let Some(r) = &mut run
                && r.1 == y - 1
                && !here.is_air()
                && !here.holds_water()
                && block(y + 1).is_some_and(|b| b.water_depth() > 0.0)
            {
                // Something standing in it.
                r.1 = y;
            }
        }
    }
    end(&mut run, &mut fall, i32::MAX, &mut out);
    // Water laps over the heaps lying in it, up to the level beside them.
    for y in heaps(world, at, chunks) {
        let level = SIDES.iter().map(|d| world.water_top(IVec3::new(at.x + d.x, y, at.y + d.y))).fold(f64::MIN, f64::max);
        if level > y as f64 && !out.sheets.iter().any(|(bed, _, _)| *bed == y + 1) {
            out.sheets.push((y, level.min(y as f64 + 1.0) as f32, Vec2::ZERO));
        }
    }
    // Better known surfaces take the place of what the blocks say.
    for s in world.water.column(at.x, at.y) {
        // What's frozen is a block like any other.
        if block((s.top - 0.01).floor() as i32).is_some_and(|b| b.is_frozen()) {
            continue;
        }
        out.sheets.retain(|(bed, top, _)| s.bed as f32 > *top || s.top.max(s.bed as f32 + 1.0) <= *bed as f32);
        let [x, z] = s.speed();
        out.sheets.push((s.bed, s.top, Vec2::new(x, z)));
    }
    out
}

impl Cell {
    /// Takes on what the world wants. `at_once`: it has always been so.
    fn steer(&mut self, w: Wanted, at_once: bool) {
        for s in &mut self.sheets {
            s.want = s.bed as f32;
            s.run_want = Vec2::ZERO;
        }
        for (bed, top, run) in w.sheets {
            let same = self.sheets.iter_mut().find(|s| s.want == s.bed as f32 && s.bed as f32 <= top && bed as f32 <= s.now + 0.01);
            match same {
                Some(s) => {
                    (s.bed, s.want, s.run_want) = (bed, top, run);
                    if at_once {
                        (s.now, s.run) = (top, run);
                    }
                }
                None => self.sheets.push(Sheet { bed, now: if at_once { top } else { bed as f32 }, want: top, run, run_want: run }),
            }
        }
        for f in &mut self.falls {
            f.top_want = f32::MIN;
        }
        for (lo, hi, lands) in w.falls {
            let (lo, hi) = (lo as f32, hi as f32);
            match self.falls.iter_mut().find(|f| f.top_want == f32::MIN && f.front <= hi + 1.0 && lo <= f.top + 1.0) {
                Some(f) => {
                    (f.top_want, f.front_want, f.lands) = (hi, lo, lands);
                    if at_once {
                        (f.top, f.front) = (hi, lo);
                    }
                }
                None => self.falls.push(Fall { top: hi, top_want: hi, front: if at_once { lo } else { hi - 0.5 }, front_want: lo, lands, lips: Vec::new() }),
            }
        }
        for f in &mut self.falls {
            if f.top_want == f32::MIN {
                // Its tail drops away.
                f.top_want = f.front_want;
            }
        }
    }

    /// Glides on; returns whether anything moved, and whether more will.
    fn ease(&mut self, dt: f32) -> (bool, bool) {
        let step = |rate: f32| 1.0 - (-dt * rate).exp();
        let (k, kf, kr) = (step(FOLLOW), step(FALL_FOLLOW), step(RUN_FOLLOW));
        let (mut moved, mut more) = (false, false);
        // `least`: never slower than this, for what falls doesn't drift in.
        let mut go = |now: &mut f32, want: f32, k: f32, near: f32, least: f32| {
            if *now != want {
                moved = true;
                let left = want - *now;
                *now += left.signum() * (left * k).abs().max(least);
                if (want - *now) * left.signum() < near {
                    *now = want;
                } else {
                    more = true;
                }
            }
        };
        for s in &mut self.sheets {
            go(&mut s.now, s.want, k, 0.001, 0.0);
            go(&mut s.run.x, s.run_want.x, kr, 0.02, 0.0);
            go(&mut s.run.y, s.run_want.y, kr, 0.02, 0.0);
        }
        for f in &mut self.falls {
            go(&mut f.top, f.top_want, kf, 0.02, 0.0);
            go(&mut f.front, f.front_want, kf, 0.02, LAND_SPEED * dt);
        }
        self.sheets.retain(|s| s.now > s.bed as f32 || s.want > s.bed as f32);
        self.falls.retain(|f| f.top > f.front + 0.02 || f.top_want > f.front_want);
        (moved, more)
    }
}

const PAD: i32 = 2;
const SPAN: i32 = CHUNK_SIZE + PAD * 2;

/// A patch with the edges of those around it, to work out corners from.
struct View<'a> {
    world: &'a VoxelWorld,
    origin: IVec2,
    cells: Vec<Option<&'a Cell>>,
    /// Corners worked out so far, and the height each was begun from: up to
    /// four cells ask for the same.
    corners: RefCell<Vec<(f32, Corner)>>,
}

/// Everything about one corner of a surface.
#[derive(Clone, Copy, Default)]
struct Corner {
    height: f32,
    run: Vec2,
    light: Light,
    foam: f32,
    deep: f32,
    lean: Vec2,
}

impl<'a> View<'a> {
    fn new(world: &'a VoxelWorld, patches: &'a FxHashMap<IVec2, Patch>, at: IVec2) -> Self {
        let mut cells = vec![None; (SPAN * SPAN) as usize];
        let mut put = |p: &'a Patch, i: u16, d: IVec2| {
            let l = IVec2::new(i as i32 % CHUNK_SIZE, i as i32 / CHUNK_SIZE) + d * CHUNK_SIZE + PAD;
            cells[(l.y * SPAN + l.x) as usize] = p.cells.get(&i);
        };
        for dz in -1..=1 {
            for dx in -1..=1 {
                let d = IVec2::new(dx, dz);
                let Some(p) = patches.get(&(at + d)) else { continue };
                if d == IVec2::ZERO {
                    p.cells.keys().for_each(|i| put(p, *i, d));
                    continue;
                }
                // Only the strip along this one.
                let strip = |d: i32| match d {
                    -1 => CHUNK_SIZE - PAD..CHUNK_SIZE,
                    0 => 0..CHUNK_SIZE,
                    _ => 0..PAD,
                };
                for z in strip(dz) {
                    strip(dx).for_each(|x| put(p, (z * CHUNK_SIZE + x) as u16, d));
                }
            }
        }
        let corners = RefCell::new(vec![(f32::NAN, Corner::default()); (SPAN * SPAN) as usize]);
        Self { world, origin: at * CHUNK_SIZE, cells, corners }
    }

    fn cell(&self, c: IVec2) -> Option<&'a Cell> {
        let l = c - self.origin + PAD;
        let inside = (0..SPAN).contains(&l.x) && (0..SPAN).contains(&l.y);
        inside.then(|| self.cells[(l.y * SPAN + l.x) as usize]).flatten()
    }

    /// The sheet of a cell that is one with a surface at `top`.
    fn joined(&self, c: IVec2, top: f32) -> Option<&'a Sheet> {
        let near = |s: &&Sheet| s.now > s.bed as f32 + DRY && (s.now - top).abs() < JOINED;
        self.cell(c)?.sheets.iter().filter(near).min_by(|a, b| (a.now - top).abs().total_cmp(&(b.now - top).abs()))
    }

    fn block(&self, c: IVec2, y: i32) -> Option<BlockId> {
        self.world.block(IVec3::new(c.x, y, c.y))
    }

    /// A fall at a cell that a surface at `top` goes over into.
    fn fall(&self, c: IVec2, top: f32) -> Option<&'a Fall> {
        self.cell(c)?.falls.iter().find(|f| f.front < top - 0.3 && f.top > top - JOINED && f.top < top + JOINED + 0.4)
    }

    /// The corner at `v`, which the cells around it share, of a surface at
    /// about `top`.
    fn corner(&self, v: IVec2, top: f32) -> Corner {
        let place = v - self.origin + PAD;
        let place = (place.y * SPAN + place.x) as usize;
        let around = [IVec2::new(-1, -1), IVec2::new(0, -1), IVec2::new(-1, 0), IVec2::ZERO].map(|d| v + d);
        // Begin from the highest, so every cell comes to the same answer.
        let mut from = top;
        for _ in 0..2 {
            from = around.iter().filter_map(|c| self.joined(*c, from)).map(|s| s.now).fold(from, f32::max);
        }
        let (known, corner) = self.corners.borrow()[place];
        if known == from {
            return corner;
        }
        let corner = self.corner_from(around, top, from);
        self.corners.borrow_mut()[place] = (from, corner);
        corner
    }

    fn corner_from(&self, around: [IVec2; 4], top: f32, from: f32) -> Corner {
        let (mut n, mut sum, mut bed, mut light) = (0.0, Corner::default(), f32::MIN, [0u32; 4]);
        let mut open: [Option<IVec2>; 4] = [None; 4];
        let mut tops = [None; 4];
        for (i, c) in around.into_iter().enumerate() {
            match self.joined(c, from) {
                Some(s) => {
                    n += 1.0;
                    tops[i] = Some(s.now);
                    sum.height += s.now;
                    sum.run += s.run;
                    sum.deep += s.now - s.bed as f32;
                    bed = bed.max(s.bed as f32);
                    let y = (s.now + 0.02).ceil() as i32 - 1;
                    let l = self.world.light(IVec3::new(c.x, y + 1, c.y)).or_else(|| self.world.light(IVec3::new(c.x, y, c.y))).unwrap_or(0xF000);
                    for (k, sum) in light.iter_mut().enumerate() {
                        *sum += (l as u32 >> (k * 4)) & 15;
                    }
                    if self.cell(c).is_some_and(|c| c.falls.iter().any(|f| f.lands && f.front < s.now + 1.0 && f.top > s.now + 1.0)) {
                        sum.foam = 1.0;
                    }
                }
                None => open[i] = Some(c),
            }
        }
        if n == 0.0 {
            return Corner { height: top, light: 0xF000, ..Default::default() };
        }
        let mut out = Corner { height: sum.height / n, run: sum.run / n, deep: sum.deep / n, foam: sum.foam, light: 0, lean: Vec2::ZERO };
        let rise = |pairs: [(usize, usize); 2]| {
            let both = pairs.map(|(a, b)| tops[a].zip(tops[b]).map_or(0.0, |(a, b)| b - a));
            (both[0] + both[1]) / 2.0
        };
        out.lean = Vec2::new(rise([(0, 1), (2, 3)]), rise([(0, 2), (1, 3)]));
        for (k, sum) in light.iter().enumerate() {
            out.light |= ((*sum as f32 / n).round() as Light) << (k * 4);
        }
        // Where it ends in the open, it runs out thin over the ground, or
        // bends over the edge.
        for c in open.into_iter().flatten() {
            let y = bed as i32;
            // What stands there may leave a gap further down; the surface
            // still ends against it.
            let surface = (sum.height / n - 0.05).floor().max(bed) as i32;
            if [y, surface].iter().any(|y| self.block(c, *y).is_none_or(|b| b.holds_water())) {
                continue;
            }
            if self.block(c, y - 1).is_some_and(|b| b.holds_water()) {
                out.height = out.height.min(bed + 0.005);
            } else {
                out.height = out.height.min(bed + (sum.height / n - bed) * 0.72);
            }
        }
        out
    }

    /// Which way water leaves at a corner of the edge it goes over.
    fn leaving(&self, v: IVec2, top: f32) -> Vec2 {
        let mut out = Vec2::ZERO;
        let around = [IVec2::new(-1, -1), IVec2::new(0, -1), IVec2::new(-1, 0), IVec2::ZERO];
        for (i, a) in around.iter().enumerate() {
            for b in &around[i + 1..] {
                let d = *b - *a;
                if d.x.abs() + d.y.abs() != 1 {
                    continue;
                }
                for (from, to, d) in [(v + *a, v + *b, d), (v + *b, v + *a, -d)] {
                    if self.joined(from, top).is_some() && self.joined(to, top).is_none() && self.fall(to, top).is_some() {
                        out += d.as_vec2();
                    }
                }
            }
        }
        out.clamp_length_max(1.0)
    }

    /// The edges water comes over into a fall at `c`.
    fn lips(&self, c: IVec2, f: &Fall) -> Vec<Lip> {
        let mut out = Vec::new();
        for d in SIDES {
            let from = c + d;
            let near = |s: &&Sheet| s.now > s.bed as f32 + DRY && s.now > f.front + 0.3 && (s.now - f.top).abs() < JOINED + 0.4;
            let Some(s) = self.cell(from).and_then(|c| c.sheets.iter().find(near)) else { continue };
            // The two corners between them, so that the water faces out.
            let (a, b) = match (d.x, d.y) {
                (1, _) => (c + IVec2::X, c + IVec2::ONE),
                (-1, _) => (c + IVec2::Y, c),
                (_, 1) => (c + IVec2::ONE, c + IVec2::Y),
                _ => (c, c + IVec2::X),
            };
            out.push(Lip { a, b, heights: [a, b].map(|v| self.corner(v, s.now).height), out: [a, b].map(|v| self.leaving(v, s.now)) });
        }
        out
    }
}

impl Patch {
    /// Makes the instances, into what held them before; returns how far up
    /// and down they reach.
    fn build(&self, view: &View, sheets: &mut Vec<SheetInstance>, curtains: &mut Vec<CurtainInstance>) -> (f32, f32) {
        sheets.clear();
        curtains.clear();
        let (mut lo, mut hi) = (f32::MAX, f32::MIN);
        let small = |v: f32| (v * 127.0).round().clamp(-127.0, 127.0) as i8;
        for (i, cell) in &self.cells {
            let c = view.origin + IVec2::new(*i as i32 % CHUNK_SIZE, *i as i32 / CHUNK_SIZE);
            for s in &cell.sheets {
                if s.now <= s.bed as f32 + DRY {
                    continue;
                }
                let k = [IVec2::ZERO, IVec2::X, IVec2::Y, IVec2::ONE].map(|d| view.corner(c + d, s.now));
                let y = s.now.ceil() as i32 - 1;
                let top = SheetInstance {
                    cell: [c.x, y, c.y],
                    heights: k.map(|k| k.height - y as f32),
                    run_x: k.map(|k| small(k.run.x / TOP_RUN)),
                    run_z: k.map(|k| small(k.run.y / TOP_RUN)),
                    light: k.map(|k| k.light),
                    foam: k.map(|k| (k.foam * 255.0) as u8),
                    deep: k.map(|k| (k.deep * 64.0).clamp(0.0, 255.0) as u8),
                    lean_x: k.map(|k| small(k.lean.x)),
                    lean_z: k.map(|k| small(k.lean.y)),
                    kind: 0,
                    bed: (y - s.bed) as f32,
                };
                sheets.push(top);
                lo = lo.min(s.bed as f32);
                hi = hi.max(s.now + 1.0);
                // Seen from the side through glass and the like.
                for (d, side) in SIDES.iter().enumerate() {
                    let clear = |y: i32| view.block(c + *side, y).is_some_and(|b| b.holds_water() && !b.is_opaque());
                    if view.joined(c + *side, s.now).is_none() && (s.bed..=y).any(clear) {
                        sheets.push(SheetInstance { kind: d as u32 + 1, ..top });
                    }
                }
            }
            for f in &cell.falls {
                let light = |y: f32| view.world.light(IVec3::new(c.x, y.floor() as i32, c.y)).unwrap_or(0xF000);
                // Down to the water it lands in, wherever that has got to.
                let pool = cell.sheets.iter().map(|s| s.now).filter(|t| *t < f.top && *t > f.front - 1.5).fold(f32::MIN, f32::max);
                // The rest of the way as it gets there, for a thin pool lies
                // well below the last block of falling water.
                let left = ((f.front - f.front_want) * 2.0).clamp(0.0, 1.0);
                let front = if pool > f32::MIN { pool + (f.front.max(pool) - pool) * left } else { f.front };
                for l in &f.lips {
                    let y = l.heights[0].floor();
                    curtains.push(CurtainInstance {
                        at: [l.a.x, y as i32, l.a.y],
                        lip: l.heights.map(|h| h - y),
                        along: [(l.b.x - l.a.x) as i8, (l.b.y - l.a.y) as i8, 0, 0],
                        out: [l.out[0].x, l.out[0].y, l.out[1].x, l.out[1].y].map(small),
                        span: [f.top.max(front) + 0.2 - y, front - y],
                        light: [light(f.top - 0.5), light(f.front)],
                        open: !f.lands as u32,
                    });
                }
                lo = lo.min(f.front - 1.0);
                hi = hi.max(f.top + 1.0);
            }
        }
        (lo, hi)
    }
}

impl Waters {
    /// A block changed between water and none, or beside water.
    pub fn touch(&mut self, p: IVec3) {
        self.touched.insert(IVec2::new(p.x, p.z));
    }

    /// Land was loaded, let go, or lit anew here.
    pub fn look(&mut self, c: IVec2) {
        self.scan.insert(c);
    }

    pub fn relight(&mut self, c: IVec2) {
        if let Some(p) = self.patches.get_mut(&c) {
            p.stale = true;
        }
    }

    pub fn update(&mut self, dt: f32, world: &VoxelWorld) {
        let mut wake: FxHashSet<IVec2> = FxHashSet::default();
        for at in self.scan.iter().take(SCANS).copied().collect::<Vec<_>>() {
            self.scan.remove(&at);
            let chunks = wet_chunks(world, at);
            let known = world.water.in_chunk(at).next().is_some();
            if chunks.is_empty() && !known {
                self.patches.remove(&at);
                continue;
            }
            let p = self.patches.entry(at).or_default();
            for i in 0..(CHUNK_SIZE * CHUNK_SIZE) as u16 {
                let c = at * CHUNK_SIZE + IVec2::new(i as i32 % CHUNK_SIZE, i as i32 / CHUNK_SIZE);
                let w = wanted(world, c, &chunks);
                let new = !p.cells.contains_key(&i);
                if new && w.sheets.is_empty() && w.falls.is_empty() {
                    continue;
                }
                p.cells.entry(i).or_default().steer(w, new);
            }
            p.moving = true;
            for d in -1..=1 {
                wake.extend((-1..=1).map(|e| at + IVec2::new(d, e)));
            }
        }
        let mut chunks: FxHashMap<IVec2, Vec<ChunkPos>> = FxHashMap::default();
        let mut touched = std::mem::take(&mut self.touched);
        for c in touched.clone() {
            // Water beside a heap reaches onto it.
            for n in SIDES.map(|d| c + d) {
                let list = chunks.entry(split(n).0).or_insert_with(|| wet_chunks(world, split(n).0));
                if heaps(world, n, list).next().is_some() {
                    touched.insert(n);
                }
            }
        }
        for c in touched {
            let (at, i) = split(c);
            let list = chunks.entry(at).or_insert_with(|| wet_chunks(world, at));
            let w = wanted(world, c, list);
            let p = self.patches.entry(at).or_default();
            if p.cells.contains_key(&i) || !w.sheets.is_empty() || !w.falls.is_empty() {
                p.cells.entry(i).or_default().steer(w, false);
                p.moving = true;
            }
            // Whatever changed, corners around it may be others now.
            for d in SIDES {
                wake.insert(split(c + d).0);
            }
            wake.insert(at);
        }
        for (at, p) in &mut self.patches {
            if !p.moving {
                continue;
            }
            p.moving = false;
            p.cells.retain(|i, c| {
                let (moved, more) = c.ease(dt);
                p.moving |= more;
                if moved {
                    let l = IVec2::new(*i as i32 % CHUNK_SIZE, *i as i32 / CHUNK_SIZE);
                    // Those sharing this corner of land have it to draw too.
                    let near = |v: i32| -> &'static [i32] {
                        match v {
                            0 | 1 => &[-1, 0],
                            v if v >= CHUNK_SIZE - 2 => &[0, 1],
                            _ => &[0],
                        }
                    };
                    for dx in near(l.x) {
                        for dz in near(l.y) {
                            wake.insert(*at + IVec2::new(*dx, *dz));
                        }
                    }
                }
                !c.sheets.is_empty() || !c.falls.is_empty()
            });
        }
        for at in wake {
            if let Some(p) = self.patches.get_mut(&at) {
                p.stale = true;
            }
        }
        let stale: Vec<IVec2> = self.patches.iter().filter(|(_, p)| p.stale).map(|(at, _)| *at).collect();
        for at in stale {
            let view = View::new(world, &self.patches, at);
            let mut lips: Vec<(u16, usize, Vec<Lip>)> = Vec::new();
            for (i, cell) in self.patches[&at].cells.iter() {
                let c = view.origin + IVec2::new(*i as i32 % CHUNK_SIZE, *i as i32 / CHUNK_SIZE);
                for (n, f) in cell.falls.iter().enumerate() {
                    let l = view.lips(c, f);
                    if !l.is_empty() || f.lips.is_empty() {
                        lips.push((*i, n, l));
                    }
                }
            }
            drop(view);
            let p = self.patches.get_mut(&at).unwrap();
            for (i, n, l) in lips {
                p.cells.get_mut(&i).unwrap().falls[n].lips = l;
            }
            let (mut sheets, mut curtains) = (std::mem::take(&mut p.sheets), std::mem::take(&mut p.curtains));
            let reach = self.patches[&at].build(&View::new(world, &self.patches, at), &mut sheets, &mut curtains);
            self.versions += 1;
            let p = self.patches.get_mut(&at).unwrap();
            (p.sheets, p.curtains, p.reach, p.version, p.stale) = (sheets, curtains, reach, self.versions, false);
        }
    }

    /// Where falls come down near a point, and where water is breaking new
    /// ground.
    pub fn splashes(&self, eye: glam::DVec3, reach: f64) -> Vec<Splash> {
        let mut out = Vec::new();
        for (at, p) in &self.patches {
            let mid = (*at * CHUNK_SIZE + CHUNK_SIZE / 2).as_dvec2();
            if p.curtains.is_empty() && !p.moving || (mid - glam::DVec2::new(eye.x, eye.z)).length() > reach + 24.0 {
                continue;
            }
            for (i, c) in &p.cells {
                for s in c.sheets.iter().filter(|s| s.want - s.now > 0.04 && s.now - (s.bed as f32) < 0.4) {
                    let c = *at * CHUNK_SIZE + IVec2::new(*i as i32 % CHUNK_SIZE, *i as i32 / CHUNK_SIZE);
                    let s = glam::DVec3::new(c.x as f64 + 0.5, s.now as f64, c.y as f64 + 0.5);
                    if s.distance(eye) < reach {
                        out.push(Splash { at: s, drop: 0.3 });
                    }
                }
                for f in c.falls.iter().filter(|f| f.lands && f.front <= f.front_want + 0.5 && !f.lips.is_empty()) {
                    let c = *at * CHUNK_SIZE + IVec2::new(*i as i32 % CHUNK_SIZE, *i as i32 / CHUNK_SIZE);
                    let s = glam::DVec3::new(c.x as f64 + 0.5, f.front as f64, c.y as f64 + 0.5);
                    if s.distance(eye) < reach {
                        out.push(Splash { at: s, drop: f.top - f.front });
                    }
                }
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;
    use oc_core::light::LightChanges;
    use oc_core::water::Surface;
    use oc_core::{BlockStorage, LightStorage};
    use std::sync::Arc;

    /// A stone floor at y = 0 with whatever is put on it.
    fn world(cells: &[(IVec3, BlockId)]) -> VoxelWorld {
        let mut w = VoxelWorld::new();
        let mut changes = LightChanges::default();
        for (cx, cz) in [(0, 0), (1, 0)] {
            let pos = ChunkPos::new(cx, 0, cz);
            w.set_column(pos.column(), oc_core::world::Heights::flat(0), &mut changes);
            let mut b = BlockStorage::Uniform(AIR);
            for i in 0..CHUNK_SIZE * CHUNK_SIZE {
                b.set(local_index(i % CHUNK_SIZE, 0, i / CHUNK_SIZE), STONE);
            }
            for (p, id) in cells.iter().filter(|(p, _)| p.x.div_euclid(CHUNK_SIZE) == cx) {
                b.set(local_index(p.x & CHUNK_MASK, p.y, p.z), *id);
            }
            w.insert_chunk(pos, Arc::new(b), Arc::new(LightStorage::Uniform(LightStorage::FULL_SKY)), &mut changes);
        }
        w
    }

    fn loaded(w: &VoxelWorld) -> Waters {
        let mut s = Waters::default();
        s.look(IVec2::ZERO);
        s.look(IVec2::X);
        s.update(0.01, w);
        s
    }

    fn top(s: &Waters, x: i32, z: i32) -> Vec<f32> {
        let (at, _) = split(IVec2::new(x, z));
        let i = s.patches[&at].sheets.iter().find(|i| i.cell[0] == x && i.cell[2] == z && i.kind == 0).expect("water there");
        i.heights.iter().map(|h| h + i.cell[1] as f32).collect()
    }

    #[test]
    fn neighbours_share_their_corners_across_patches_too() {
        // Uneven water over the border between two chunks.
        let mut cells = Vec::new();
        for z in 4..8 {
            for x in 28..36 {
                cells.push((IVec3::new(x, 1, z), BlockId::water(3 + (x * 7 + z * 5) % 5)));
            }
        }
        let w = world(&cells);
        let s = loaded(&w);
        for z in 4..8 {
            for x in 28..35 {
                let (a, b) = (top(&s, x, z), top(&s, x + 1, z));
                assert_eq!((a[1], a[3]), (b[0], b[2]), "a seam at {x}, {z}");
            }
        }
        // It runs out over open ground.
        assert!(top(&s, 28, 5)[0] < 1.01);
    }

    #[test]
    fn a_surface_glides_to_its_new_level_and_then_rests() {
        let cells: Vec<_> = (0..36).map(|i| (IVec3::new(10 + i % 6, 1, 10 + i / 6), WATER)).collect();
        let mut w = world(&cells);
        let mut s = loaded(&w);
        let before = s.patches[&IVec2::ZERO].version;
        s.update(0.01, &w);
        assert_eq!(s.patches[&IVec2::ZERO].version, before, "still water is left alone");
        for (p, _) in &cells {
            w.water.set(Surface { x: p.x, z: p.z, bed: 1, top: 1.5, flow: [0; 2] });
            s.touch(*p);
        }
        let mut last = top(&s, 12, 12)[0];
        assert_eq!(last, 2.0);
        for _ in 0..200 {
            s.update(1.0 / 120.0, &w);
            let now = top(&s, 12, 12)[0];
            assert!(now <= last && last - now < 0.05, "a jump from {last} to {now}");
            last = now;
        }
        assert!((last - 1.5).abs() < 0.002 && !s.patches[&IVec2::ZERO].moving);
    }

    #[test]
    fn water_goes_over_an_edge_as_a_curtain_that_starts_at_the_surface() {
        // A shelf three up, with water on it and a fall beside it.
        let mut cells = Vec::new();
        for z in 10..13 {
            for x in 10..14 {
                cells.extend((1..4).map(|y| (IVec3::new(x, y, z), STONE)));
                cells.push((IVec3::new(x, 4, z), FLOW_4));
            }
            cells.extend((1..5).map(|y| (IVec3::new(14, y, z), WATERFALL)));
        }
        let w = world(&cells);
        let s = loaded(&w);
        let p = &s.patches[&IVec2::ZERO];
        assert_eq!(p.curtains.len(), 3);
        let lip = top(&s, 13, 11);
        let c = p.curtains.iter().find(|c| c.at[2] == 11 || c.at[2] + c.along[1] as i32 == 11).unwrap();
        assert!(c.open == 0 && c.out[0] > 100 && c.out[2] > 100);
        assert!((c.lip[0] + c.at[1] as f32 - lip[1]).abs() < 1e-4, "the curtain hangs from the surface's own edge");
        assert!(lip[1] < lip[0], "and the surface bends over it");
        assert_eq!(s.splashes(glam::DVec3::new(14.0, 1.0, 11.0), 20.0).len(), 3);
        // Over a thin pool it comes all the way down.
        cells.extend((10..13).map(|z| (IVec3::new(14, 1, z), FLOW_4)));
        let s = loaded(&world(&cells));
        let c = s.patches[&IVec2::ZERO].curtains[0];
        assert!((c.span[1] + c.at[1] as f32 - 1.5).abs() < 1e-3, "it ends at {}", c.span[1] + c.at[1] as f32);
    }

    /// `cargo test -p oc-client --release -- --ignored --nocapture moving_water`
    #[test]
    #[ignore]
    fn moving_water_throughput() {
        let cells: Vec<_> = (0..64 * 32).map(|i| (IVec3::new(i % 64, 1, i / 64), WATER)).collect();
        let mut w = world(&cells);
        let mut s = loaded(&w);
        let mut spent = std::time::Duration::ZERO;
        let rounds = 300;
        for i in 0..rounds {
            // A tenth of it is told of anew each tick.
            for (p, _) in cells.iter().skip(i % 10).step_by(10) {
                w.water.set(Surface { x: p.x, z: p.z, bed: 1, top: 1.5 + ((i * 7 + p.x as usize) % 10) as f32 * 0.04, flow: [0; 2] });
                s.touch(*p);
            }
            let t = std::time::Instant::now();
            s.update(1.0 / 120.0, &w);
            spent += t.elapsed();
        }
        println!("{:.3} ms a frame for {} cells on the move", spent.as_secs_f64() * 1000.0 / rounds as f64, cells.len());
    }
}
