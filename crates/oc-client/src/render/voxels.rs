//! The GPU's view of the world for ray tracing shadows and light shafts.
//!
//! * A window of 256×128×256 blocks around the camera, one byte per block
//!   (0 empty, 1 opaque, 2 leaves), in a 3D texture.
//! * A brick level with one byte per 4³ blocks (0 empty, 1 partly filled,
//!   2 completely opaque) so rays skip open air four blocks at a time.
//! * A 1024×1024 column heightmap that continues rays beyond the window, so
//!   distant mountains still shade valleys.
//!
//! All three are toroidal: a block lives at its world position modulo the
//! texture size. When the camera crosses a chunk border only the chunks that
//! entered the window are uploaded, over the ones that left it. Chunk and
//! column versions catch edits.

use glam::{IVec2, IVec3};
use oc_core::world::VoxelWorld;
use oc_core::{BlockId, CHUNK_AREA, CHUNK_SIZE, ChunkPos, ColumnPos, RenderLayer, column_index, local_index};
use rayon::prelude::*;

/// Window size in chunks; must match `GRID` / `BRICKS` in common.wgsl.
pub const WINDOW: IVec3 = IVec3::new(8, 4, 8);
/// Heightmap window in columns; must match `HEIGHT_SIZE` in common.wgsl.
pub const HEIGHT_COLUMNS: i32 = 32;
const CS: usize = CHUNK_SIZE as usize;
const BRICKS_PER_CHUNK: usize = CS / 4;
/// Height written for columns we know nothing about: never occludes.
const NO_HEIGHT: i32 = -1_000_000;

pub struct VoxelGrid {
    pub vox_view: wgpu::TextureView,
    pub bricks_view: wgpu::TextureView,
    pub heights_view: wgpu::TextureView,
    vox: wgpu::Texture,
    bricks: wgpu::Texture,
    heights: wgpu::Texture,
    /// What each chunk slot holds: (chunk, version), version `u64::MAX` for
    /// a chunk that was not loaded (uploaded as air).
    slots: Vec<Option<(ChunkPos, u64)>>,
    col_slots: Vec<Option<(ColumnPos, u64)>>,
    col_max: Vec<i32>,
    /// Window chunk offsets, nearest first.
    order: Vec<IVec3>,
    col_order: Vec<IVec2>,
    lut: [u8; 256],
    pub active: bool,
    /// Minimum corner of the window in blocks.
    pub min_block: IVec3,
    /// Minimum corner (x, z) of the heightmap window in blocks.
    pub min_column_block: IVec2,
    /// Highest column top in the heightmap window.
    pub max_height: i32,
    /// Chunks still out of date after the last update.
    pub pending: usize,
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
    /// An inactive grid is a few bytes of placeholder textures, for when no
    /// technique traces rays.
    pub fn new(device: &wgpu::Device, active: bool) -> Self {
        let (g, b, h) = if active {
            let g = WINDOW * CHUNK_SIZE;
            (g, g / 4, (HEIGHT_COLUMNS * CHUNK_SIZE) as u32)
        } else {
            (IVec3::ONE, IVec3::ONE, 1)
        };
        let ext = |v: IVec3| wgpu::Extent3d { width: v.x as u32, height: v.y as u32, depth_or_array_layers: v.z as u32 };
        let vox = texture(device, "voxel grid", ext(g), wgpu::TextureDimension::D3, wgpu::TextureFormat::R8Uint);
        let bricks = texture(device, "voxel bricks", ext(b), wgpu::TextureDimension::D3, wgpu::TextureFormat::R8Uint);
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

        let lut = occupancy_lut();
        Self {
            vox_view: vox.create_view(&Default::default()),
            bricks_view: bricks.create_view(&Default::default()),
            heights_view: heights.create_view(&Default::default()),
            vox,
            bricks,
            heights,
            slots: vec![None; n],
            col_slots: vec![None; (HEIGHT_COLUMNS * HEIGHT_COLUMNS) as usize],
            col_max: vec![NO_HEIGHT; (HEIGHT_COLUMNS * HEIGHT_COLUMNS) as usize],
            order,
            col_order,
            lut,
            active,
            min_block: IVec3::ZERO,
            min_column_block: IVec2::ZERO,
            max_height: NO_HEIGHT,
            pending: 0,
        }
    }

    /// Brings the window up to date around `cam` (a block position),
    /// uploading at most `budget` chunks and `budget * 2` columns.
    pub fn update(&mut self, queue: &wgpu::Queue, world: &VoxelWorld, cam: IVec3, budget: usize) {
        if !self.active {
            return;
        }
        let cam_chunk = ChunkPos::from_block(cam).0;
        let min_chunk = cam_chunk - WINDOW / 2;
        self.min_block = min_chunk * CHUNK_SIZE;

        // --- chunks ------------------------------------------------------------
        let mut jobs: Vec<(usize, ChunkPos)> = Vec::new();
        self.pending = 0;
        for o in &self.order {
            let pos = ChunkPos(min_chunk + *o);
            let slot = slot_index(pos.0);
            let want = (pos, world.chunks.get(&pos).map_or(u64::MAX, |c| c.version));
            if self.slots[slot] != Some(want) {
                if jobs.len() < budget {
                    jobs.push((slot, pos));
                    self.slots[slot] = Some(want);
                } else {
                    self.pending += 1;
                }
            }
        }
        let lut = &self.lut;
        let built: Vec<(ChunkPos, Vec<u8>, Vec<u8>)> = jobs
            .par_iter()
            .map(|&(_, pos)| {
                let (v, b) = match world.chunks.get(&pos) {
                    Some(c) => occupancy(&c.blocks, lut),
                    None => (vec![0; CS * CS * CS], vec![0; BRICKS_PER_CHUNK.pow(3)]),
                };
                (pos, v, b)
            })
            .collect();
        for (pos, v, b) in built {
            let origin = |scale: i32, size: IVec3| {
                let o = (pos.0 * scale).rem_euclid(size);
                wgpu::Origin3d { x: o.x as u32, y: o.y as u32, z: o.z as u32 }
            };
            write3d(queue, &self.vox, origin(CHUNK_SIZE, WINDOW * CHUNK_SIZE), CS as u32, &v);
            write3d(queue, &self.bricks, origin(BRICKS_PER_CHUNK as i32, WINDOW * BRICKS_PER_CHUNK as i32), BRICKS_PER_CHUNK as u32, &b);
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
                            let h = c.heights[column_index(x, z)].max(NO_HEIGHT);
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

/// Occupancy class of every block id.
fn occupancy_lut() -> [u8; 256] {
    let mut lut = [0u8; 256];
    for id in BlockId::all() {
        let d = id.def();
        let cube = matches!(d.shape, oc_core::block::Shape::Cube);
        lut[id.0 as usize] = match d.layer {
            RenderLayer::Opaque if cube => 1,
            RenderLayer::Cutout if cube && d.opacity > 0 => 2,
            _ => 0,
        };
    }
    lut
}

fn slot_index(c: IVec3) -> usize {
    let s = c.rem_euclid(WINDOW);
    (s.x + WINDOW.x * (s.y + WINDOW.y * s.z)) as usize
}

fn write3d(queue: &wgpu::Queue, tex: &wgpu::Texture, origin: wgpu::Origin3d, n: u32, data: &[u8]) {
    queue.write_texture(
        wgpu::TexelCopyTextureInfo { texture: tex, mip_level: 0, origin, aspect: wgpu::TextureAspect::All },
        data,
        wgpu::TexelCopyBufferLayout { offset: 0, bytes_per_row: Some(n), rows_per_image: Some(n) },
        wgpu::Extent3d { width: n, height: n, depth_or_array_layers: n },
    );
}

/// Per-block occupancy in texture order (x fastest, then y, then z) and the
/// 4³ brick summary of one chunk.
fn occupancy(blocks: &oc_core::BlockStorage, lut: &[u8; 256]) -> (Vec<u8>, Vec<u8>) {
    let mut v = vec![0u8; CS * CS * CS];
    let nb = BRICKS_PER_CHUNK;
    let mut bricks = vec![0u8; nb * nb * nb];
    if let Some(b) = blocks.uniform() {
        let k = lut[b.0 as usize];
        v.fill(k);
        bricks.fill(match k {
            0 => 0,
            1 => 2,
            _ => 1,
        });
        return (v, bricks);
    }
    let mut dense = vec![BlockId(0); CS * CS * CS];
    blocks.fill_dense(&mut dense);
    // Count opaque and non-empty blocks per brick.
    let mut solid = vec![0u8; nb * nb * nb];
    let mut filled = vec![0u8; nb * nb * nb];
    for z in 0..CS {
        for y in 0..CS {
            let row = (z * CS + y) * CS;
            for x in 0..CS {
                let k = lut[dense[local_index(x as i32, y as i32, z as i32)].0 as usize];
                v[row + x] = k;
                if k != 0 {
                    let bi = (z / 4 * nb + y / 4) * nb + x / 4;
                    filled[bi] += 1;
                    solid[bi] += (k == 1) as u8;
                }
            }
        }
    }
    for i in 0..bricks.len() {
        bricks[i] = if solid[i] == 64 {
            2
        } else if filled[i] > 0 {
            1
        } else {
            0
        };
    }
    (v, bricks)
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::{AIR, LEAVES, STONE};

    #[test]
    fn occupancy_layout_and_bricks() {
        let mut dense = vec![AIR; CS * CS * CS];
        // A full opaque brick at brick (0, 0, 0) and one leaf at (5, 9, 13).
        for z in 0..4 {
            for y in 0..4 {
                for x in 0..4 {
                    dense[local_index(x, y, z)] = STONE;
                }
            }
        }
        dense[local_index(5, 9, 13)] = LEAVES;
        let storage = oc_core::BlockStorage::from_dense(&dense);
        let (v, b) = occupancy(&storage, &occupancy_lut());
        assert_eq!(v[0], 1);
        assert_eq!(v[(13 * CS + 9) * CS + 5], 2);
        assert_eq!(v[(13 * CS + 9) * CS + 6], 0);
        let nb = BRICKS_PER_CHUNK;
        assert_eq!(b[0], 2);
        assert_eq!(b[(3 * nb + 2) * nb + 1], 1);
        assert_eq!(b[1], 0);
    }

    #[test]
    fn slots_wrap_toroidally() {
        assert_eq!(slot_index(IVec3::new(0, 0, 0)), slot_index(IVec3::new(8, 4, -8)));
        assert_ne!(slot_index(IVec3::new(1, 0, 0)), slot_index(IVec3::new(0, 0, 0)));
    }
}
