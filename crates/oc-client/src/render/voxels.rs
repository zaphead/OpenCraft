//! The GPU's view of the world for ray tracing shadows and light shafts.
//!
//! * A window of 256×128×256 blocks around the camera, one byte per block:
//!   0 lets light by, 1 stops it, and anything else is a shape made of boxes.
//! * The same as one bit per block (does it hold anything?), 64 to a texel,
//!   so a ray crosses 4³ blocks on one read.
//! * For each 4³ brick, how far off the nearest one with anything in it is,
//!   so a ray crosses open air in a few strides.
//! * A 1024×1024 column heightmap that continues rays beyond the window, so
//!   distant mountains still shade valleys.
//!
//! **Shapes** need no work of their own: a block casts the shadow of the very
//! boxes it is drawn with (`BlockId::boxes_at`), joined to its neighbours and
//! all. Each different set of boxes gets a number the first time it turns up.
//! See `Cast` for the few blocks that cast none.
//!
//! All are toroidal: a block lives at its world position modulo the texture
//! size. When the camera crosses a chunk border only the chunks that entered
//! the window are uploaded, over the ones that left it. Chunk and column
//! versions catch edits.

use glam::{IVec2, IVec3};
use oc_core::block::{Shape, SubBox};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, CHUNK_AREA, CHUNK_SIZE, ChunkPos, ColumnPos, RenderLayer, blocks, column_index, local_index};
use rayon::prelude::*;
use rustc_hash::FxHashMap;

/// Window size in chunks; must match `GRID` / `BRICKS` in common.wgsl.
pub const WINDOW: IVec3 = IVec3::new(8, 4, 8);
/// Heightmap window in columns; must match `HEIGHT_SIZE` in common.wgsl.
pub const HEIGHT_COLUMNS: i32 = 32;
const CS: usize = CHUNK_SIZE as usize;
const NB: usize = CS / 4;
const BRICKS_IN_CHUNK: usize = NB * NB * NB;
/// Window size in bricks.
const BRICKS: IVec3 = IVec3::new(WINDOW.x * NB as i32, WINDOW.y * NB as i32, WINDOW.z * NB as i32);
/// The brick is solid through and through; must match common.wgsl.
const FULL_BRICK: u8 = 255;
/// Block values: see the top of this file.
const CLEAR: u8 = 0;
const SOLID: u8 = 1;
const FIRST_SHAPE: usize = 2;
/// Room for the boxes of every shape: a table of where each one's start,
/// then the boxes.
const SHAPE_WORDS: usize = 256 + 4096;
/// Height written for columns we know nothing about: never occludes.
const NO_HEIGHT: i32 = -1_000_000;

pub struct VoxelGrid {
    pub vox_view: wgpu::TextureView,
    pub bricks_view: wgpu::TextureView,
    pub heights_view: wgpu::TextureView,
    pub masks_view: wgpu::TextureView,
    pub shapes_buf: wgpu::Buffer,
    masks: wgpu::Texture,
    vox: wgpu::Texture,
    bricks: wgpu::Texture,
    heights: wgpu::Texture,
    slots: Vec<Option<Slot>>,
    /// How much of each brick is filled, eight a side to a chunk slot.
    fill: Vec<Fill>,
    shapes: Shapes,
    col_slots: Vec<Option<(ColumnPos, u64)>>,
    col_max: Vec<i32>,
    /// Window chunk offsets, nearest first.
    order: Vec<IVec3>,
    col_order: Vec<IVec2>,
    /// By block id.
    casts: Vec<Cast>,
    /// Minimum corner of the window in blocks.
    pub min_block: IVec3,
    /// Minimum corner (x, z) of the heightmap window in blocks.
    pub min_column_block: IVec2,
    /// Highest column top in the heightmap window.
    pub max_height: i32,
    /// Chunks still out of date after the last update.
    pub pending: usize,
}

/// What a chunk slot holds.
#[derive(Clone, Copy, PartialEq)]
struct Slot {
    pos: ChunkPos,
    /// `u64::MAX` for a chunk that was not loaded (uploaded as air).
    version: u64,
    /// Versions of the chunks beside and below, summed, where shapes in this
    /// one depend on them.
    around: Option<u64>,
    /// Some of its shapes may stick out of the top.
    tall: bool,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Fill {
    Empty,
    Part,
    Full,
}

/// How a block stops light.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Cast {
    Nothing,
    Solid,
    /// Dapples: about half of these blocks stop light.
    Leaves,
    /// By its boxes.
    Boxes,
}

impl Cast {
    fn of(b: BlockId) -> Self {
        let d = b.def();
        match (d.shape, d.layer) {
            (Shape::Cube, RenderLayer::Opaque) => Cast::Solid,
            (Shape::Cube, RenderLayer::Cutout) if d.opacity > 0 => Cast::Leaves,
            (Shape::Cube, _) => Cast::Nothing,
            // Small plants would only make noise, and a light would stand in
            // its own. A torch is a mere stick even when it's out.
            (Shape::Torch | Shape::WallTorch(_), _) => Cast::Nothing,
            // Wire and what's fixed along it lies flat, and joins up in more
            // ways than there are numbers for.
            (Shape::Wire(_) | Shape::Fitting(..), _) => Cast::Nothing,
            (s, _) if s.is_flat() || d.emission != [0; 3] => Cast::Nothing,
            _ => Cast::Boxes,
        }
    }

    fn all() -> Vec<Self> {
        BlockId::all().map(Self::of).collect()
    }

    /// Whether part of the block may stand in the one above.
    fn is_tall(b: BlockId) -> bool {
        Self::of(b) == Cast::Boxes && b.shadow_at(|_| blocks::AIR).iter().any(|(_, hi)| hi[1] > 16)
    }
}

/// Every different set of boxes met so far, numbered for the block bytes.
struct Shapes {
    ids: FxHashMap<Vec<u32>, u8>,
    /// As uploaded: for each number, first box | count << 16; then the boxes.
    words: Vec<u32>,
    changed: bool,
}

impl Default for Shapes {
    fn default() -> Self {
        Self { ids: FxHashMap::default(), words: vec![0; 256], changed: true }
    }
}

impl Shapes {
    fn id(&mut self, boxes: &[u32]) -> u8 {
        if let Some(&id) = self.ids.get(boxes) {
            return id;
        }
        let id = FIRST_SHAPE + self.ids.len();
        if id > 255 || self.words.len() + boxes.len() > SHAPE_WORDS {
            tracing::warn!("too many block shapes: one casts no shadow");
            self.ids.insert(boxes.to_vec(), CLEAR);
            return CLEAR;
        }
        self.words[id] = self.words.len() as u32 | (boxes.len() as u32) << 16;
        self.words.extend_from_slice(boxes);
        self.ids.insert(boxes.to_vec(), id as u8);
        self.changed = true;
        id as u8
    }
}

/// The part of a box that's in its own block (`up` 0) or the one above (1),
/// five bits to a coordinate, in sixteenths.
fn pack((lo, hi): SubBox, up: u8) -> Option<u32> {
    let y = |v: u8| v.saturating_sub(up * 16).min(16);
    let (lo, hi) = ([lo[0], y(lo[1]), lo[2]], [hi[0], y(hi[1]), hi[2]]);
    (lo[1] < hi[1]).then(|| lo.into_iter().chain(hi).rev().fold(0, |w, v| w << 5 | v as u32))
}

fn texture(device: &wgpu::Device, label: &str, size: wgpu::Extent3d, dim: wgpu::TextureDimension, format: wgpu::TextureFormat) -> wgpu::Texture {
    device.create_texture(&wgpu::TextureDescriptor {
        label: Some(label),
        size,
        mip_level_count: 1,
        sample_count: 1,
        dimension: dim,
        format,
        usage: wgpu::TextureUsages::TEXTURE_BINDING | wgpu::TextureUsages::COPY_DST,
        view_formats: &[],
        texture_binding_view_dimension: None,
    })
}

impl VoxelGrid {
    pub fn new(device: &wgpu::Device) -> Self {
        let g = WINDOW * CHUNK_SIZE;
        let h = (HEIGHT_COLUMNS * CHUNK_SIZE) as u32;
        let ext = |v: IVec3| wgpu::Extent3d { width: v.x as u32, height: v.y as u32, depth_or_array_layers: v.z as u32 };
        let vox = texture(device, "voxel grid", ext(g), wgpu::TextureDimension::D3, wgpu::TextureFormat::R8Uint);
        let bricks = texture(device, "voxel bricks", ext(BRICKS), wgpu::TextureDimension::D3, wgpu::TextureFormat::R8Uint);
        let masks = texture(device, "voxel masks", ext(BRICKS), wgpu::TextureDimension::D3, wgpu::TextureFormat::Rg32Uint);
        let shapes_buf = device.create_buffer(&wgpu::BufferDescriptor {
            label: Some("block shapes"),
            size: SHAPE_WORDS as u64 * 4,
            usage: wgpu::BufferUsages::STORAGE | wgpu::BufferUsages::COPY_DST,
            mapped_at_creation: false,
        });
        let heights = texture(
            device,
            "column heights",
            wgpu::Extent3d { width: h, height: h, depth_or_array_layers: 1 },
            wgpu::TextureDimension::D2,
            wgpu::TextureFormat::R32Sint,
        );
        let n = (WINDOW.x * WINDOW.y * WINDOW.z) as usize;
        let mut order: Vec<IVec3> = (0..WINDOW.z)
            .flat_map(|z| (0..WINDOW.y).flat_map(move |y| (0..WINDOW.x).map(move |x| IVec3::new(x, y, z))))
            .collect();
        let centre = WINDOW / 2;
        order.sort_by_key(|o| (*o - centre).length_squared());
        let mut col_order: Vec<IVec2> =
            (0..HEIGHT_COLUMNS).flat_map(|z| (0..HEIGHT_COLUMNS).map(move |x| IVec2::new(x, z))).collect();
        let cc = IVec2::splat(HEIGHT_COLUMNS / 2);
        col_order.sort_by_key(|o| (*o - cc).length_squared());

        Self {
            vox_view: vox.create_view(&Default::default()),
            bricks_view: bricks.create_view(&Default::default()),
            heights_view: heights.create_view(&Default::default()),
            masks_view: masks.create_view(&Default::default()),
            shapes_buf,
            masks,
            vox,
            bricks,
            heights,
            slots: vec![None; n],
            fill: vec![Fill::Empty; n * BRICKS_IN_CHUNK],
            shapes: Shapes::default(),
            col_slots: vec![None; (HEIGHT_COLUMNS * HEIGHT_COLUMNS) as usize],
            col_max: vec![NO_HEIGHT; (HEIGHT_COLUMNS * HEIGHT_COLUMNS) as usize],
            order,
            col_order,
            casts: Cast::all(),
            min_block: IVec3::ZERO,
            min_column_block: IVec2::ZERO,
            max_height: NO_HEIGHT,
            pending: 0,
        }
    }

    /// Brings the window up to date around `cam` (a block position),
    /// uploading at most `budget` chunks and `budget * 2` columns.
    pub fn update(&mut self, queue: &wgpu::Queue, world: &VoxelWorld, cam: IVec3, budget: usize) {
        let cam_chunk = ChunkPos::from_block(cam).0;
        let min_chunk = cam_chunk - WINDOW / 2;
        let moved = self.min_block != min_chunk * CHUNK_SIZE;
        self.min_block = min_chunk * CHUNK_SIZE;

        // --- chunks ------------------------------------------------------------
        let version = |pos: ChunkPos| world.chunks.get(&pos).map_or(u64::MAX, |c| c.version);
        let around = |pos: ChunkPos| BESIDE.iter().fold(0u64, |s, d| s.wrapping_mul(31).wrapping_add(version(ChunkPos(pos.0 + *d))));
        let mut jobs: Vec<ChunkPos> = Vec::new();
        self.pending = 0;
        for o in &self.order {
            let pos = ChunkPos(min_chunk + *o);
            let current = self.slots[slot_index(pos.0)]
                .is_some_and(|s| s.pos == pos && s.version == version(pos) && s.around.is_none_or(|a| a == around(pos)));
            if !current {
                if jobs.len() < budget {
                    jobs.push(pos);
                } else {
                    self.pending += 1;
                }
            }
        }
        let casts = &self.casts;
        let built: Vec<(ChunkPos, Occupancy)> = jobs.par_iter().map(|&pos| (pos, occupancy(world, pos, casts))).collect();
        let any = !built.is_empty();
        for (pos, mut o) in built {
            for (at, boxes) in &o.shapes {
                o.vox[*at as usize] = self.shapes.id(boxes);
            }
            let index = slot_index(pos.0);
            let was_tall = self.slots[index].is_some_and(|s| s.pos == pos && s.tall);
            self.slots[index] = Some(Slot { pos, version: version(pos), around: o.depends.then(|| around(pos)), tall: o.tall });
            // What sticks out of the top belongs to the chunk above.
            let above = &mut self.slots[slot_index(pos.0 + IVec3::Y)];
            if (o.tall || was_tall) && above.is_some_and(|s| s.pos.0 == pos.0 + IVec3::Y && s.around.is_none()) {
                *above = None;
            }
            self.fill[index * BRICKS_IN_CHUNK..][..BRICKS_IN_CHUNK].copy_from_slice(&o.fill);
            let origin = |scale: i32, size: IVec3| {
                let o = (pos.0 * scale).rem_euclid(size);
                wgpu::Origin3d { x: o.x as u32, y: o.y as u32, z: o.z as u32 }
            };
            write3d(queue, &self.vox, origin(CHUNK_SIZE, WINDOW * CHUNK_SIZE), IVec3::splat(CHUNK_SIZE), &o.vox);
            write3d(queue, &self.masks, origin(NB as i32, BRICKS), IVec3::splat(NB as i32), bytemuck::cast_slice(&o.masks));
        }
        if self.shapes.changed {
            self.shapes.changed = false;
            queue.write_buffer(&self.shapes_buf, 0, bytemuck::cast_slice(&self.shapes.words));
        }
        if any || moved {
            write3d(queue, &self.bricks, wgpu::Origin3d::ZERO, BRICKS, &strides(&self.fill, min_chunk));
        }

        // --- columns -----------------------------------------------------------
        let cam_col = IVec2::new(cam_chunk.x, cam_chunk.z);
        let min_col = cam_col - IVec2::splat(HEIGHT_COLUMNS / 2);
        // Sunlight belongs to the place the camera is in.
        let layer = ChunkPos(cam_chunk).column().1;
        self.min_column_block = min_col * CHUNK_SIZE;
        let mut uploads = 0;
        let mut max_height = NO_HEIGHT;
        for o in &self.col_order {
            let col = ColumnPos(min_col + *o, layer);
            let slot = (col.0.y.rem_euclid(HEIGHT_COLUMNS) * HEIGHT_COLUMNS + col.0.x.rem_euclid(HEIGHT_COLUMNS)) as usize;
            let data = world.columns.get(&col);
            let want = (col, data.map_or(u64::MAX, |c| c.version));
            if self.col_slots[slot] != Some(want) && uploads < budget * 2 {
                uploads += 1;
                self.col_slots[slot] = Some(want);
                let mut cells = vec![NO_HEIGHT; CHUNK_AREA];
                let mut top = NO_HEIGHT;
                if let Some(c) = data {
                    for z in 0..CHUNK_SIZE {
                        for x in 0..CHUNK_SIZE {
                            let h = c.heights.top[column_index(x, z)].max(NO_HEIGHT);
                            cells[(z * CHUNK_SIZE + x) as usize] = h;
                            top = top.max(h);
                        }
                    }
                }
                self.col_max[slot] = top;
                let o = (col.0 * CHUNK_SIZE).rem_euclid(IVec2::splat(HEIGHT_COLUMNS * CHUNK_SIZE));
                queue.write_texture(
                    wgpu::TexelCopyTextureInfo {
                        texture: &self.heights,
                        mip_level: 0,
                        origin: wgpu::Origin3d { x: o.x as u32, y: o.y as u32, z: 0 },
                        aspect: wgpu::TextureAspect::All,
                    },
                    bytemuck::cast_slice(&cells),
                    wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(CS as u32 * 4), rows_per_image: Some(CS as u32) },
                    wgpu::Extent3d { width: CS as u32, height: CS as u32, depth_or_array_layers: 1 },
                );
            }
            if self.col_slots[slot].is_some_and(|(c, _)| c == col) {
                max_height = max_height.max(self.col_max[slot]);
            }
        }
        self.max_height = max_height;
    }
}

/// Chunks whose blocks can change the shapes in one.
const BESIDE: [IVec3; 5] = [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::NEG_Y];

/// How far a ray may stride from each brick, in texture order: the distance
/// in bricks to the nearest one with anything in it or outside the window,
/// 0 for a brick that's partly filled and [`FULL_BRICK`] for a solid one.
fn strides(fill: &[Fill], min_chunk: IVec3) -> Vec<u8> {
    let (w, h, d) = (BRICKS.x as usize, BRICKS.y as usize, BRICKS.z as usize);
    let nb = NB as i32;
    // The brick of the window at each texel.
    let turn = (min_chunk * nb).rem_euclid(BRICKS);
    let texel = |x: usize, y: usize, z: usize| {
        let p = (IVec3::new(x as i32, y as i32, z as i32) + turn).rem_euclid(BRICKS);
        (p.x + BRICKS.x * (p.y + BRICKS.y * p.z)) as usize
    };
    let mut out = vec![0u8; w * h * d];
    // One bit per brick, a word per row along x (64 bricks).
    const { assert!(WINDOW.x as usize * NB == 64) };
    let mut rows = vec![0u64; h * d];
    for z in 0..d {
        for y in 0..h {
            for x in 0..w {
                let t = texel(x, y, z);
                let p = IVec3::new((t % w) as i32, (t / w % h) as i32, (t / (w * h)) as i32);
                let c = p / nb;
                let l = p % nb;
                let slot = (c.x + WINDOW.x * (c.y + WINDOW.y * c.z)) as usize;
                let f = fill[slot * BRICKS_IN_CHUNK + (l.x + nb * (l.y + nb * l.z)) as usize];
                if f != Fill::Empty {
                    rows[z * h + y] |= 1 << x;
                    out[t] = if f == Fill::Full { FULL_BRICK } else { 0 };
                }
            }
        }
    }
    // Grow what's filled by a brick a turn, noting when each one is reached.
    for step in 1..=BRICKS.max_element() as u8 {
        let wide: Vec<u64> = rows.iter().map(|r| r | r << 1 | r >> 1 | 1 | 1 << 63).collect();
        let row = |r: &[u64], y: i32, z: i32| if y < 0 || z < 0 || y >= h as i32 || z >= d as i32 { u64::MAX } else { r[z as usize * h + y as usize] };
        let tall: Vec<u64> = (0..h * d)
            .map(|i| {
                let (y, z) = ((i % h) as i32, (i / h) as i32);
                wide[i] | row(&wide, y - 1, z) | row(&wide, y + 1, z)
            })
            .collect();
        let mut done = true;
        for i in 0..h * d {
            let (y, z) = ((i % h) as i32, (i / h) as i32);
            let grown = tall[i] | row(&tall, y, z - 1) | row(&tall, y, z + 1);
            let mut fresh = grown & !rows[i];
            rows[i] = grown;
            done &= grown == u64::MAX;
            while fresh != 0 {
                out[texel(fresh.trailing_zeros() as usize, y as usize, z as usize)] = step;
                fresh &= fresh - 1;
            }
        }
        if done {
            break;
        }
    }
    out
}

fn slot_index(c: IVec3) -> usize {
    let s = c.rem_euclid(WINDOW);
    (s.x + WINDOW.x * (s.y + WINDOW.y * s.z)) as usize
}

fn write3d(queue: &wgpu::Queue, tex: &wgpu::Texture, origin: wgpu::Origin3d, size: IVec3, data: &[u8]) {
    let (w, h, d) = (size.x as u32, size.y as u32, size.z as u32);
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(data.len() as u32 / (h * d)), rows_per_image: Some(h) },
        wgpu::Extent3d { width: w, height: h, depth_or_array_layers: d },
    );
}

/// What the rays see of one chunk, in texture order (x fastest, then y, z).
struct Occupancy {
    vox: Vec<u8>,
    masks: Vec<[u32; 2]>,
    fill: Vec<Fill>,
    /// Blocks made of boxes, to be numbered.
    shapes: Vec<(u32, Vec<u32>)>,
    /// Its shapes depend on the chunks around it.
    depends: bool,
    tall: bool,
}

/// Leaves that stop light: a scattering of about half of them.
fn leaf_stops(p: IVec3) -> bool {
    let h = (p.x as u32).wrapping_mul(0x9E37_79B1) ^ (p.y as u32).wrapping_mul(0x85EB_CA77) ^ (p.z as u32).wrapping_mul(0xC2B2_AE3D);
    let h = (h ^ h >> 15).wrapping_mul(0x2C1B_3C6D);
    (h ^ h >> 13) % 100 < 55
}

fn occupancy(world: &VoxelWorld, pos: ChunkPos, casts: &[Cast]) -> Occupancy {
    let all = |v: u8, m: u32, f: Fill| Occupancy {
        vox: vec![v; CS * CS * CS],
        masks: vec![[m; 2]; BRICKS_IN_CHUNK],
        fill: vec![f; BRICKS_IN_CHUNK],
        shapes: Vec::new(),
        depends: false,
        tall: false,
    };
    let mut o = all(CLEAR, 0, Fill::Empty);
    let chunk = world.chunks.get(&pos);
    let below = world.chunks.get(&ChunkPos(pos.0 - IVec3::Y)).filter(|c| c.blocks.palette().iter().any(|b| Cast::is_tall(*b)));
    if chunk.is_none() && below.is_none() {
        return o;
    }
    let origin = pos.origin();
    let cast = |b: BlockId| casts[b.0 as usize];
    if let Some(c) = chunk {
        match c.blocks.uniform() {
            Some(b) if cast(b) == Cast::Solid => return all(SOLID, u32::MAX, Fill::Full),
            Some(b) if cast(b) == Cast::Nothing && below.is_none() => return o,
            _ => {}
        }
    }
    let near = |p: IVec3| world.block(p).unwrap_or(blocks::AIR);
    let mut boxes: FxHashMap<u32, Vec<u32>> = FxHashMap::default();
    let index = |x: i32, y: i32, z: i32| ((z * CHUNK_SIZE + y) * CHUNK_SIZE + x) as u32;
    if let Some(c) = chunk {
        o.depends = c.blocks.palette().iter().any(|b| b.joins());
        o.tall = c.blocks.palette().iter().any(|b| Cast::is_tall(*b));
        let mut dense = vec![blocks::AIR; CS * CS * CS];
        c.blocks.fill_dense(&mut dense);
        for z in 0..CHUNK_SIZE {
            for y in 0..CHUNK_SIZE {
                for x in 0..CHUNK_SIZE {
                    let b = dense[local_index(x, y, z)];
                    let i = index(x, y, z);
                    match cast(b) {
                        Cast::Nothing => {}
                        Cast::Solid => o.vox[i as usize] = SOLID,
                        Cast::Leaves => o.vox[i as usize] = if leaf_stops(origin + IVec3::new(x, y, z)) { SOLID } else { CLEAR },
                        Cast::Boxes => {
                            let p = origin + IVec3::new(x, y, z);
                            if b.clad(|d| near(p + d)).is_some() {
                                o.vox[i as usize] = if leaf_stops(p) { SOLID } else { CLEAR };
                                continue;
                            }
                            let shape = b.shadow_at(|d| near(p + d));
                            boxes.entry(i).or_default().extend(shape.iter().filter_map(|s| pack(*s, 0)));
                            if o.tall && y + 1 < CHUNK_SIZE {
                                let over: Vec<u32> = shape.iter().filter_map(|s| pack(*s, 1)).collect();
                                if !over.is_empty() {
                                    boxes.entry(index(x, y + 1, z)).or_default().extend(over);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    if let Some(c) = below {
        o.depends = true;
        for z in 0..CHUNK_SIZE {
            for x in 0..CHUNK_SIZE {
                let b = c.blocks.get(local_index(x, CHUNK_SIZE - 1, z));
                if cast(b) == Cast::Boxes {
                    let p = origin + IVec3::new(x, -1, z);
                    let over = b.shadow_at(|d| near(p + d));
                    boxes.entry(index(x, 0, z)).or_default().extend(over.iter().filter_map(|s| pack(*s, 1)));
                }
            }
        }
    }
    boxes.retain(|i, b| !b.is_empty() && o.vox[*i as usize] == CLEAR);
    o.shapes = boxes.into_iter().collect();
    // Any order would do, but the same one every time.
    o.shapes.sort_unstable();
    for (i, _) in &o.shapes {
        o.vox[*i as usize] = FIRST_SHAPE as u8;
    }
    let mut solid = [0u8; BRICKS_IN_CHUNK];
    for (i, &v) in o.vox.iter().enumerate() {
        if v != CLEAR {
            let (x, y, z) = (i % CS, i / CS % CS, i / (CS * CS));
            let brick = (z / 4 * NB + y / 4) * NB + x / 4;
            let bit = x % 4 + 4 * (y % 4) + 16 * (z % 4);
            o.masks[brick][bit / 32] |= 1 << (bit % 32);
            solid[brick] += (v == SOLID) as u8;
        }
    }
    for (f, (m, n)) in o.fill.iter_mut().zip(o.masks.iter().zip(solid)) {
        *f = match n {
            64 => Fill::Full,
            _ if *m != [0; 2] => Fill::Part,
            _ => Fill::Empty,
        };
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::{AIR, COBBLESTONE_STAIRS, FENCE, ROPE_BRIDGE, STONE, TALL_GRASS, TORCH};
    use oc_core::light::LightChanges;

    fn world(set: &[(IVec3, BlockId)]) -> VoxelWorld {
        let mut w = VoxelWorld::new();
        for y in 0..2 {
            w.chunks.insert(
                ChunkPos(IVec3::new(0, y, 0)),
                oc_core::world::ChunkData {
                    blocks: std::sync::Arc::new(oc_core::BlockStorage::Uniform(AIR)),
                    light: std::sync::Arc::new(oc_core::LightStorage::Uniform(Default::default())),
                    version: 0,
                },
            );
        }
        for &(p, b) in set {
            w.set_block(p, b, &mut LightChanges::new());
        }
        w
    }

    fn at(p: IVec3) -> usize {
        ((p.z * CHUNK_SIZE + p.y) * CHUNK_SIZE + p.x) as usize
    }

    #[test]
    fn blocks_masks_and_bricks_agree() {
        let mut set: Vec<(IVec3, BlockId)> =
            (0..64).map(|i| (IVec3::new(i % 4, i / 4 % 4, i / 16), STONE)).collect();
        set.push((IVec3::new(5, 9, 14), STONE));
        let o = occupancy(&world(&set), ChunkPos(IVec3::ZERO), &Cast::all());
        assert_eq!((o.vox[0], o.vox[at(IVec3::new(5, 9, 14))], o.vox[at(IVec3::new(6, 9, 14))]), (SOLID, SOLID, CLEAR));
        assert_eq!((o.fill[0], o.fill[1]), (Fill::Full, Fill::Empty));
        let brick = (3 * NB + 2) * NB + 1;
        assert_eq!(o.fill[brick], Fill::Part);
        assert_eq!(o.masks[brick], [0, 1 << (1 + 4 + 32 - 32)]);
    }

    /// Whatever boxes a block is drawn with, light meets the same ones.
    #[test]
    fn every_shape_casts_the_shadow_of_its_boxes() {
        let mut shapes = Shapes::default();
        for b in BlockId::all() {
            let d = b.def();
            let thin = matches!(d.shape, Shape::Torch | Shape::WallTorch(_) | Shape::Wire(_) | Shape::Fitting(..));
            let small = d.shape != Shape::Cube && !thin && !d.shape.is_flat() && d.emission == [0; 3];
            assert_eq!(Cast::of(b) == Cast::Boxes, small, "{}", d.name);
            if small {
                let boxes: Vec<u32> = b.shadow_at(|_| AIR).iter().filter_map(|s| pack(*s, 0)).collect();
                assert_ne!(shapes.id(&boxes), CLEAR, "{}", d.name);
            }
        }
        // Blocks of the same shape share a number; there's room for 250 or so.
        assert!(shapes.ids.len() < 160, "{}", shapes.ids.len());
        assert_eq!((Cast::of(TORCH), Cast::of(TALL_GRASS)), (Cast::Nothing, Cast::Nothing));
        assert_eq!(Cast::of(COBBLESTONE_STAIRS), Cast::Boxes);
    }

    #[test]
    fn shapes_follow_their_neighbours_and_stick_out_of_their_block() {
        let p = IVec3::new(4, 31, 4);
        let w = world(&[(p, ROPE_BRIDGE), (IVec3::new(8, 0, 8), FENCE), (IVec3::new(9, 0, 8), FENCE)]);
        let low = occupancy(&w, ChunkPos(IVec3::ZERO), &Cast::all());
        assert!(low.depends && low.tall);
        let fence = low.shapes.iter().find(|s| s.0 as usize == at(IVec3::new(8, 0, 8))).unwrap();
        assert_eq!(fence.1.len(), 3, "a post and two rails");
        // The handrail is in the chunk above, over an empty block.
        let high = occupancy(&w, ChunkPos(IVec3::Y), &Cast::all());
        assert!(high.depends);
        assert_eq!(high.shapes[0].0 as usize, at(IVec3::new(4, 0, 4)));
    }

    #[test]
    fn strides_never_pass_anything() {
        let n = (WINDOW.x * WINDOW.y * WINDOW.z) as usize;
        let mut fill = vec![Fill::Empty; n * BRICKS_IN_CHUNK];
        // One brick, at the start of the slot of chunk (4, 2, 4).
        fill[slot_index(IVec3::new(4, 2, 4)) * BRICKS_IN_CHUNK] = Fill::Part;
        for min_chunk in [IVec3::ZERO, IVec3::new(3, 1, -2)] {
            let s = strides(&fill, min_chunk);
            let filled = IVec3::new(4, 2, 4).rem_euclid(WINDOW) * NB as i32;
            // Where the brick is in the window.
            let at = (filled - min_chunk * NB as i32).rem_euclid(BRICKS);
            for p in [IVec3::ZERO, IVec3::new(20, 10, 20), at + IVec3::X, at + IVec3::new(-3, 2, 1), IVec3::new(40, 16, 30)] {
                let t = (p + min_chunk * NB as i32).rem_euclid(BRICKS);
                let got = s[(t.x + BRICKS.x * (t.y + BRICKS.y * t.z)) as usize] as i32;
                let edge = (p + 1).min(BRICKS - p).min_element();
                let want = (p - at).abs().max_element().min(edge);
                assert_eq!(got, want, "{p} from {at}");
            }
        }
    }

    #[test]
    fn slots_wrap_toroidally() {
        assert_eq!(slot_index(IVec3::new(0, 0, 0)), slot_index(IVec3::new(8, 4, -8)));
        assert_ne!(slot_index(IVec3::new(1, 0, 0)), slot_index(IVec3::new(0, 0, 0)));
    }
}
