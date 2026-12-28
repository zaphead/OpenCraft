//! Chunk meshing.
//!
//! Produces greedy-merged quads with per-vertex ambient occlusion and smooth
//! lighting. Each quad is packed into 12 bytes and expanded on the GPU by
//! vertex pulling (see `render/shaders/world.wgsl`), so vertex memory is a
//! fraction of a conventional vertex buffer.
//!
//! Quad layout (3 × u32):
//! * w0: origin x,y,z (6 bits each, 0..=32) | face (3) | width-1 (5) | height-1 (5) | liquid-top (1)
//! * w1: AO per corner (4 × 2 bits) | texture layer (12) | diagonal flip (1)
//! * w2: light per corner (4 × 8 bits: sky << 4 | block)

use std::sync::Arc;

use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, LightStorage, RenderLayer, local_index};

const N: i32 = CHUNK_SIZE;
const P: i32 = N + 2;
const P2: i32 = P * P;
const PADDED_VOLUME: usize = (P * P * P) as usize;

pub type Quad = [u32; 3];

/// Groups in upload order: six opaque face directions, cutout, translucent.
pub const GROUP_COUNT: usize = 8;
pub const GROUP_CUTOUT: usize = 6;
pub const GROUP_TRANSLUCENT: usize = 7;

#[derive(Default)]
pub struct MeshData {
    pub groups: [Vec<Quad>; GROUP_COUNT],
}

impl MeshData {
    pub fn quad_count(&self) -> usize {
        self.groups.iter().map(|g| g.len()).sum()
    }
    pub fn is_empty(&self) -> bool {
        self.quad_count() == 0
    }
}

/// Snapshot of a chunk and its 26 neighbours, cheap to build (Arc clones).
pub struct MeshInput {
    pub pos: ChunkPos,
    /// Index `(dx+1) + (dy+1)*3 + (dz+1)*9`.
    pub blocks: [Option<Arc<BlockStorage>>; 27],
    pub light: [Option<Arc<LightStorage>>; 27],
}

pub fn neighbor_slot(dx: i32, dy: i32, dz: i32) -> usize {
    ((dx + 1) + (dy + 1) * 3 + (dz + 1) * 9) as usize
}

/// Per-block render properties resolved once at startup.
#[derive(Clone)]
pub struct BlockTable {
    layer: Vec<RenderLayer>,
    kind: Vec<u8>,
    cull_same: Vec<bool>,
    /// Texture layer per face direction.
    textures: Vec<[u16; 6]>,
}

impl BlockTable {
    pub fn new(texture_layer: impl Fn(&str) -> u16) -> Self {
        let mut t = BlockTable { layer: Vec::new(), kind: Vec::new(), cull_same: Vec::new(), textures: Vec::new() };
        for id in BlockId::all() {
            let d = id.def();
            t.layer.push(d.layer);
            t.kind.push(match d.layer {
                RenderLayer::Invisible => KIND_INVISIBLE,
                RenderLayer::Opaque => KIND_OPAQUE,
                RenderLayer::Cutout => 2,
                RenderLayer::Translucent => 3,
            });
            t.cull_same.push(d.cull_same);
            t.textures.push(std::array::from_fn(|f| texture_layer(d.textures.for_face(f))));
        }
        t
    }
}

/// Axis of each face direction and its in-plane (u, v) axes.
/// X faces: u = z, v = y. Y faces: u = x, v = z. Z faces: u = x, v = y.
const FACE_AXES: [(usize, usize, usize); 6] = [(0, 2, 1), (0, 2, 1), (1, 0, 2), (1, 0, 2), (2, 0, 1), (2, 0, 1)];
/// Faces whose (u × v) points against the normal list corners in the order
/// (0,0),(0,1),(1,1),(1,0) so every quad winds counter-clockwise from outside.
pub const FACE_FLIPPED: [bool; 6] = [true, false, true, false, false, true];

#[inline(always)]
fn corner_duv(face: usize, k: usize) -> (i32, i32) {
    const STD: [(i32, i32); 4] = [(0, 0), (1, 0), (1, 1), (0, 1)];
    const FLIP: [(i32, i32); 4] = [(0, 0), (0, 1), (1, 1), (1, 0)];
    if FACE_FLIPPED[face] { FLIP[k] } else { STD[k] }
}

struct Volume {
    blocks: Vec<BlockId>,
    light: Vec<u8>,
    opaque: Vec<bool>,
    /// Render layer class per cell (`KIND_*`), so the face scan reads bytes.
    kind: Vec<u8>,
}

const KIND_INVISIBLE: u8 = 0;
const KIND_OPAQUE: u8 = 1;

#[inline(always)]
fn pidx(x: i32, y: i32, z: i32) -> usize {
    ((y + 1) * P2 + (z + 1) * P + (x + 1)) as usize
}

impl Volume {
    fn build(input: &MeshInput, table: &BlockTable) -> Self {
        let mut blocks = vec![oc_core::blocks::AIR; PADDED_VOLUME];
        let mut light = vec![LightStorage::FULL_SKY; PADDED_VOLUME];

        // Centre chunk: bulk unpack then copy rows.
        let mut dense = vec![oc_core::blocks::AIR; CHUNK_VOLUME];
        let mut dense_light = vec![0u8; CHUNK_VOLUME];
        input.blocks[13].as_ref().expect("centre chunk").fill_dense(&mut dense);
        input.light[13].as_ref().expect("centre light").fill_dense(&mut dense_light);
        for y in 0..N {
            for z in 0..N {
                let src = local_index(0, y, z);
                let dst = pidx(0, y, z);
                blocks[dst..dst + N as usize].copy_from_slice(&dense[src..src + N as usize]);
                light[dst..dst + N as usize].copy_from_slice(&dense_light[src..src + N as usize]);
            }
        }

        // Neighbours: only the one-voxel shell they contribute.
        let range = |d: i32| -> std::ops::Range<i32> {
            match d {
                -1 => N - 1..N,
                0 => 0..N,
                _ => 0..1,
            }
        };
        for dz in -1..=1 {
            for dy in -1..=1 {
                for dx in -1..=1 {
                    if dx == 0 && dy == 0 && dz == 0 {
                        continue;
                    }
                    let slot = neighbor_slot(dx, dy, dz);
                    let (Some(b), l) = (&input.blocks[slot], &input.light[slot]) else { continue };
                    for ly in range(dy) {
                        for lz in range(dz) {
                            for lx in range(dx) {
                                let i = local_index(lx, ly, lz);
                                let p = pidx(lx + dx * N, ly + dy * N, lz + dz * N);
                                blocks[p] = b.get(i);
                                light[p] = l.as_ref().map_or(0, |l| l.get(i));
                            }
                        }
                    }
                }
            }
        }
        let opaque = blocks.iter().map(|b| b.is_opaque()).collect();
        let kind = blocks.iter().map(|b| table.kind[b.0 as usize]).collect();
        Self { blocks, light, opaque, kind }
    }
}

/// Builds the mesh for one chunk.
pub fn mesh_chunk(input: &MeshInput, table: &BlockTable) -> MeshData {
    let mut out = MeshData::default();
    // Fast exits for chunks that can't produce faces.
    if let Some(b) = input.blocks[13].as_ref().and_then(|b| b.uniform()) {
        if b.is_air() {
            return out;
        }
        if b.is_opaque() {
            let enclosed = oc_core::FACE_DIRS.iter().all(|d| {
                input.blocks[neighbor_slot(d.x, d.y, d.z)]
                    .as_ref()
                    .and_then(|n| n.uniform())
                    .is_some_and(|n| n.is_opaque())
            });
            if enclosed {
                return out;
            }
        }
    }

    let vol = Volume::build(input, table);
    let mut mask = vec![0u64; (N * N) as usize];

    for face in 0..6 {
        let (axis, ua, va) = FACE_AXES[face];
        let positive = face % 2 == 0;
        let dir = oc_core::FACE_DIRS[face];
        let normal_off = dir.x + dir.z * P + dir.y * P2;
        let mut uvec = [0i32; 3];
        uvec[ua] = 1;
        let mut vvec = [0i32; 3];
        vvec[va] = 1;
        let u_off = uvec[0] + uvec[2] * P + uvec[1] * P2;
        let v_off = vvec[0] + vvec[2] * P + vvec[1] * P2;

        // Index of cell (u=0, v=0) on slice s, stepping by u_off / v_off.
        let mut sc = [0i32; 3];
        sc[axis] = 1;
        let s_off = sc[0] + sc[2] * P + sc[1] * P2;
        let base0 = pidx(0, 0, 0) as i32;
        for s in 0..N {
            let mut any = false;
            let slice_base = base0 + s * s_off;
            for v in 0..N {
                let row_base = slice_base + v * v_off;
                let mrow = (v * N) as usize;
                for u in 0..N {
                    let ci = (row_base + u * u_off) as usize;
                    let kind = vol.kind[ci];
                    let mut key = 0u64;
                    if kind != KIND_INVISIBLE {
                        let fi = (ci as i32 + normal_off) as usize;
                        let nk = vol.kind[fi];
                        let visible = match nk {
                            KIND_OPAQUE => false,
                            KIND_INVISIBLE => true,
                            _ => {
                                let b = vol.blocks[ci];
                                !(vol.blocks[fi] == b && table.cull_same[b.0 as usize])
                            }
                        };
                        if visible {
                            let b = vol.blocks[ci];
                            key = face_key(&vol, table, b, table.layer[b.0 as usize], face, fi, u_off, v_off, ci);
                            any = true;
                        }
                    }
                    mask[mrow + u as usize] = key;
                }
            }
            if !any {
                continue;
            }
            let plane = s + positive as i32;
            greedy(&mut mask, |u, v, w, h, key| {
                let mut origin = [0i32; 3];
                origin[axis] = plane;
                origin[ua] = u;
                origin[va] = v;
                let quad = pack_quad(origin, face, w, h, key);
                let layer = ((key >> KEY_LAYER_SHIFT) & 3) as u8;
                let group = match layer {
                    LAYER_CUTOUT => GROUP_CUTOUT,
                    LAYER_TRANSLUCENT => GROUP_TRANSLUCENT,
                    _ => face,
                };
                out.groups[group].push(quad);
            });
        }
    }
    out
}

// Face key bit layout (u64):
//  0..32  light per corner
// 32..40  ao per corner
// 40..52  texture layer
// 52      liquid top
// 53..55  render layer
// 55      mergeable (all corners equal)
// 56      flip diagonal
// 63      present
const KEY_AO_SHIFT: u32 = 32;
const KEY_TEX_SHIFT: u32 = 40;
const KEY_LIQUID: u64 = 1 << 52;
const KEY_LAYER_SHIFT: u32 = 53;
const KEY_MERGEABLE: u64 = 1 << 55;
const KEY_FLIP: u64 = 1 << 56;
const KEY_PRESENT: u64 = 1 << 63;
const LAYER_OPAQUE: u8 = 0;
const LAYER_CUTOUT: u8 = 1;
const LAYER_TRANSLUCENT: u8 = 2;

#[allow(clippy::too_many_arguments)]
#[inline(always)]
fn face_key(
    vol: &Volume,
    table: &BlockTable,
    b: BlockId,
    layer: RenderLayer,
    face: usize,
    front: usize,
    u_off: i32,
    v_off: i32,
    cell: usize,
) -> u64 {
    let translucent = layer == RenderLayer::Translucent;
    let mut ao = [3u8; 4];
    let mut light = [0u8; 4];
    let f = front as i32;
    for k in 0..4 {
        let (du, dv) = corner_duv(face, k);
        let su = if du == 1 { u_off } else { -u_off };
        let sv = if dv == 1 { v_off } else { -v_off };
        let side1 = (f + su) as usize;
        let side2 = (f + sv) as usize;
        let corner = (f + su + sv) as usize;
        let o1 = vol.opaque[side1];
        let o2 = vol.opaque[side2];
        let oc = vol.opaque[corner];
        if !translucent {
            ao[k] = if o1 && o2 { 0 } else { 3 - (o1 as u8 + o2 as u8 + oc as u8) };
        }
        // Smooth light: average the non-opaque cells around the vertex.
        let lf = vol.light[front];
        let (mut sky, mut blk, mut n) = ((lf >> 4) as u32, (lf & 15) as u32, 1u32);
        let mut add = |i: usize| {
            let l = vol.light[i];
            sky += (l >> 4) as u32;
            blk += (l & 15) as u32;
            n += 1;
        };
        if !o1 {
            add(side1);
        }
        if !o2 {
            add(side2);
        }
        if !(oc || o1 && o2) {
            add(corner);
        }
        let s = ((sky + n / 2) / n) as u8;
        let bl = ((blk + n / 2) / n) as u8;
        light[k] = (s << 4) | bl;
    }

    let tex = table.textures[b.0 as usize][face] as u64;
    let layer_bits = match layer {
        RenderLayer::Cutout => LAYER_CUTOUT,
        RenderLayer::Translucent => LAYER_TRANSLUCENT,
        _ => LAYER_OPAQUE,
    } as u64;
    let mut key = KEY_PRESENT | (tex << KEY_TEX_SHIFT) | (layer_bits << KEY_LAYER_SHIFT);
    for k in 0..4 {
        key |= (light[k] as u64) << (k * 8);
        key |= (ao[k] as u64) << (KEY_AO_SHIFT + k as u32 * 2);
    }
    if translucent && face != 3 {
        let above = cell + P2 as usize;
        if vol.blocks[above] != b {
            key |= KEY_LIQUID;
        }
    }
    let uniform = ao.iter().all(|&a| a == ao[0]) && light.iter().all(|&l| l == light[0]);
    if uniform {
        key |= KEY_MERGEABLE;
    } else {
        let bright = |k: usize| ao[k] as u32 * 15 + (light[k] >> 4) as u32 + (light[k] & 15) as u32;
        if bright(0) + bright(2) < bright(1) + bright(3) {
            key |= KEY_FLIP;
        }
    }
    key
}

/// 2D greedy merge over a 32×32 key mask. Clears the mask.
fn greedy(mask: &mut [u64], mut emit: impl FnMut(i32, i32, i32, i32, u64)) {
    for v in 0..N {
        let mut u = 0;
        while u < N {
            let k = mask[(v * N + u) as usize];
            if k == 0 {
                u += 1;
                continue;
            }
            if k & KEY_MERGEABLE == 0 {
                emit(u, v, 1, 1, k);
                mask[(v * N + u) as usize] = 0;
                u += 1;
                continue;
            }
            let mut w = 1;
            while u + w < N && mask[(v * N + u + w) as usize] == k {
                w += 1;
            }
            let mut h = 1;
            'grow: while v + h < N {
                let row = ((v + h) * N) as usize;
                for i in 0..w {
                    if mask[row + (u + i) as usize] != k {
                        break 'grow;
                    }
                }
                h += 1;
            }
            for dv in 0..h {
                let row = ((v + dv) * N) as usize;
                mask[row + u as usize..row + (u + w) as usize].fill(0);
            }
            emit(u, v, w, h, k);
            u += w;
        }
    }
}

#[inline(always)]
fn pack_quad(origin: [i32; 3], face: usize, w: i32, h: i32, key: u64) -> Quad {
    let w0 = (origin[0] as u32)
        | (origin[1] as u32) << 6
        | (origin[2] as u32) << 12
        | (face as u32) << 18
        | ((w - 1) as u32) << 21
        | ((h - 1) as u32) << 26
        | (((key & KEY_LIQUID) != 0) as u32) << 31;
    let ao = ((key >> KEY_AO_SHIFT) & 0xFF) as u32;
    let tex = ((key >> KEY_TEX_SHIFT) & 0xFFF) as u32;
    let flip = ((key & KEY_FLIP) != 0) as u32;
    let w1 = ao | tex << 8 | flip << 20;
    let w2 = (key & 0xFFFF_FFFF) as u32;
    [w0, w1, w2]
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;

    fn table() -> BlockTable {
        BlockTable::new(|_| 0)
    }

    fn input_with(f: impl Fn(&mut BlockStorage)) -> MeshInput {
        let mut b = BlockStorage::Uniform(AIR);
        f(&mut b);
        let mut blocks: [Option<Arc<BlockStorage>>; 27] = Default::default();
        let mut light: [Option<Arc<LightStorage>>; 27] = Default::default();
        blocks[13] = Some(Arc::new(b));
        light[13] = Some(Arc::new(LightStorage::Uniform(LightStorage::FULL_SKY)));
        MeshInput { pos: ChunkPos::new(0, 0, 0), blocks, light }
    }

    fn unpack(q: &Quad) -> ([u32; 3], usize, u32, u32) {
        let w0 = q[0];
        ([w0 & 63, (w0 >> 6) & 63, (w0 >> 12) & 63], ((w0 >> 18) & 7) as usize, ((w0 >> 21) & 31) + 1, ((w0 >> 26) & 31) + 1)
    }

    #[test]
    fn single_block_has_six_faces() {
        let m = mesh_chunk(&input_with(|b| b.set(local_index(5, 5, 5), STONE)), &table());
        assert_eq!(m.quad_count(), 6);
        for face in 0..6 {
            assert_eq!(m.groups[face].len(), 1);
            let (origin, f, w, h) = unpack(&m.groups[face][0]);
            assert_eq!(f, face);
            assert_eq!((w, h), (1, 1));
            let axis = FACE_AXES[face].0;
            assert_eq!(origin[axis], if face % 2 == 0 { 6 } else { 5 });
        }
    }

    #[test]
    fn adjacent_blocks_cull_shared_face() {
        let m = mesh_chunk(
            &input_with(|b| {
                b.set(local_index(5, 5, 5), STONE);
                b.set(local_index(6, 5, 5), STONE);
            }),
            &table(),
        );
        // +X / -X: one each. Others: merged 2x1 strips (uniform light, AO differs? no: open air).
        assert_eq!(m.groups[0].len(), 1);
        assert_eq!(m.groups[1].len(), 1);
        let faces: usize = m.groups[..6].iter().map(|g| g.len()).sum();
        assert_eq!(faces, 6);
    }

    #[test]
    fn flat_floor_merges_to_one_quad_per_side() {
        let m = mesh_chunk(
            &input_with(|b| {
                for z in 0..N {
                    for x in 0..N {
                        b.set(local_index(x, 0, z), STONE);
                    }
                }
            }),
            &table(),
        );
        assert_eq!(m.groups[2].len(), 1, "top should be a single 32x32 quad");
        let (_, _, w, h) = unpack(&m.groups[2][0]);
        assert_eq!((w, h), (32, 32));
        // Missing neighbours count as air, so the bottom is a single quad too.
        assert_eq!(m.groups[3].len(), 1);
    }

    #[test]
    fn ao_darkens_inner_corner() {
        // An L-shape: floor plus a wall; the floor face next to the wall gets AO.
        let m = mesh_chunk(
            &input_with(|b| {
                b.set(local_index(5, 5, 5), STONE);
                b.set(local_index(6, 6, 5), STONE);
            }),
            &table(),
        );
        let top = m.groups[2].iter().find(|q| unpack(q).0 == [5, 6, 5]).expect("top face of first block");
        let ao = top[1] & 0xFF;
        assert_ne!(ao, 0xFF, "expected some occluded corners");
    }

    #[test]
    fn water_surface_is_flagged_and_translucent() {
        let m = mesh_chunk(
            &input_with(|b| {
                b.set(local_index(1, 1, 1), WATER);
                b.set(local_index(1, 2, 1), WATER);
            }),
            &table(),
        );
        assert!(m.groups[..6].iter().all(|g| g.is_empty()));
        let t = &m.groups[GROUP_TRANSLUCENT];
        // Shared face between the two water blocks is culled.
        assert_eq!(t.len(), 10);
        let flagged = t.iter().filter(|q| q[0] >> 31 == 1).count();
        // Top face + 4 sides of the upper block carry the liquid flag.
        assert_eq!(flagged, 5);
    }

    /// Throughput benchmark of the full chunk pipeline on real terrain:
    /// `cargo test -p oc-client --release -- --ignored --nocapture pipeline_throughput`
    #[test]
    #[ignore]
    fn pipeline_throughput() {
        use oc_core::{CHUNK_AREA, ColumnPos, column_index, light};
        use rustc_hash::FxHashMap;
        use std::time::Instant;

        let generator = oc_worldgen::Generator::new(42);
        let (r, y0, y1) = (6, -3, 3);
        let mut blocks = FxHashMap::default();
        let t = Instant::now();
        for z in -r..=r {
            for y in y0..=y1 {
                for x in -r..=r {
                    let p = ChunkPos::new(x, y, z);
                    blocks.insert(p, Arc::new(generator.generate(p)));
                }
            }
        }
        let n = blocks.len();
        let gen_t = t.elapsed();

        let mut heights: FxHashMap<ColumnPos, Box<[i32; CHUNK_AREA]>> = FxHashMap::default();
        for (p, b) in &blocks {
            let h = heights.entry(p.column()).or_insert_with(|| Box::new([i32::MIN; CHUNK_AREA]));
            for z in 0..CHUNK_SIZE {
                for x in 0..CHUNK_SIZE {
                    for ly in (0..CHUNK_SIZE).rev() {
                        if b.get(local_index(x, ly, z)).opacity() > 0 {
                            let ci = column_index(x, z);
                            h[ci] = h[ci].max(p.0.y * CHUNK_SIZE + ly);
                            break;
                        }
                    }
                }
            }
        }
        let t = Instant::now();
        let lights: FxHashMap<_, _> = blocks
            .iter()
            .map(|(p, b)| (*p, Arc::new(light::compute_internal(*p, b, &heights[&p.column()]))))
            .collect();
        let light_t = t.elapsed();

        let table = table();
        let t = Instant::now();
        let mut quads = 0;
        let mut meshed = 0;
        for (p, b) in &blocks {
            if b.uniform().is_some() {
                continue;
            }
            let mut nb: [Option<Arc<BlockStorage>>; 27] = Default::default();
            let mut nl: [Option<Arc<LightStorage>>; 27] = Default::default();
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        let q = p.offset(glam::IVec3::new(dx, dy, dz));
                        nb[neighbor_slot(dx, dy, dz)] = blocks.get(&q).cloned();
                        nl[neighbor_slot(dx, dy, dz)] = lights.get(&q).cloned();
                    }
                }
            }
            quads += mesh_chunk(&MeshInput { pos: *p, blocks: nb, light: nl }, &table).quad_count();
            meshed += 1;
        }
        let mesh_t = t.elapsed();
        let per = |d: std::time::Duration, k: usize| d.as_secs_f64() * 1e6 / k.max(1) as f64;
        println!("generate: {n} chunks, {:.0} us/chunk (single thread)", per(gen_t, n));
        println!("light:    {n} chunks, {:.0} us/chunk", per(light_t, n));
        println!("mesh:     {meshed} non-uniform chunks, {:.0} us/chunk, {:.0} quads/chunk", per(mesh_t, meshed), quads as f64 / meshed.max(1) as f64);
    }
}
