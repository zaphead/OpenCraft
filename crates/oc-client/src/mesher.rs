//! Chunk meshing.
//!
//! Produces greedy-merged quads with per-vertex ambient occlusion and smooth
//! coloured lighting. Each quad is packed into 16 bytes and expanded on the
//! GPU by vertex pulling (see `render/shaders/world.wgsl`), so vertex memory
//! is a fraction of a conventional vertex buffer.
//!
//! Quad layout (4 × u32), block quads:
//! * w0: origin x,y,z (6 bits each, 0..=32) | face (3) | width-1 (5) | height-1 (5)
//! * w1: AO per corner (4 × 2 bits) | texture layer (12) | diagonal flip (1) | fine = 0 (1) | emissive (1)
//!   | tinted (1) | shuffled (1)
//!
//! Water isn't in here: it moves too much (see `waters.rs`).
//!
//! Fine quads (small shapes such as torches, and plants), in sixteenths of a block:
//! * w0: origin x,y,z (10 bits each; rails reach into the block above)
//! * w1: width-1 (4) | height-1 (4) | texture layer (12) | flip (1) | fine = 1 (1) | face (3) | emissive (1)
//!   | back side (1) | texture by place in the block (1) | rooted (1) | tinted (1) | leaning (1) at 31
//! * w0's top two bits: which way it leans (-x, +x, -z, +z)
//!
//! Faces 6 and 7 are the two crossed sheets of a plant, or when emissive of a
//! torch's flame.
//!
//! All: w2 = light of corners 0, 1 and w3 = corners 2, 3, 16 bits each
//! (sky << 12 | red << 8 | green << 4 | blue).

use std::sync::Arc;

use oc_core::block::Shape;
use oc_core::{BlockId, BlockStorage, Burn, blocks, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, Light, LightStorage, RenderLayer, local_index, wire};

const N: i32 = CHUNK_SIZE;
const P: i32 = N + 2;
const P2: i32 = P * P;
const PADDED_VOLUME: usize = (P * P * P) as usize;

pub type Quad = [u32; 4];

/// A light-emitting block in a chunk: local x, y, z (5 bits each) | block id << 15.
pub type Emitter = u32;

pub fn pack_emitter(x: i32, y: i32, z: i32, b: BlockId) -> Emitter {
    (x as u32) | (y as u32) << 5 | (z as u32) << 10 | (b.0 as u32) << 15
}

pub fn unpack_emitter(e: Emitter) -> (glam::IVec3, BlockId) {
    (glam::IVec3::new((e & 31) as i32, ((e >> 5) & 31) as i32, ((e >> 10) & 31) as i32), BlockId((e >> 15) as u16))
}

/// Groups in upload order: six opaque face directions, cutout, plants
/// (cutout too, but not drawn far off).
pub const GROUP_COUNT: usize = 8;
pub const GROUP_CUTOUT: usize = 6;
pub const GROUP_PLANTS: usize = 7;

#[derive(Default)]
pub struct MeshData {
    pub groups: [Vec<Quad>; GROUP_COUNT],
    /// Light sources, for the renderer's point lights.
    pub emitters: Vec<Emitter>,
    /// Parts that may turn, drawn apart from the mesh (packed the same way).
    pub turners: Vec<Emitter>,
}

impl MeshData {
    pub fn quad_count(&self) -> usize {
        self.groups.iter().map(|g| g.len()).sum()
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
    /// `KEY_TINT | KEY_SHUFFLE` per block, by whether it's a top face.
    marks: Vec<[Key; 2]>,
    /// Fine-quad flags that depend only on the block.
    fine: Vec<u32>,
    /// The first of a flame's frames, burning well and burning low.
    flames: [u16; 2],
    /// What the steps of a slope of turf show, by the turf.
    runs: [(BlockId, u16); 3],
    /// The wire that runs up to small electric parts.
    wire: u16,
    /// What wire is plugged into machines with.
    plug: u16,
}

impl BlockTable {
    pub fn new(texture_layer: impl Fn(&str) -> u16) -> Self {
        let mut t = BlockTable {
            layer: Vec::new(),
            kind: Vec::new(),
            cull_same: Vec::new(),
            textures: Vec::new(),
            marks: Vec::new(),
            fine: Vec::new(),
            flames: [texture_layer("flame_0"), texture_layer("low_flame_0")],
            runs: Default::default(),
            wire: texture_layer("wire"),
            plug: texture_layer("gunmetal"),
        };
        // Turf whose sides show earth, and what they show down a slope.
        t.runs = [(blocks::GRASS, "grass_run"), (blocks::LEAF_LITTER, "leaf_litter"), (blocks::SPORE_TURF, "spore_turf")]
            .map(|(b, name)| (b, texture_layer(name)));
        for id in BlockId::all() {
            let d = id.def();
            t.layer.push(d.layer);
            t.kind.push(match d.layer {
                _ if d.shape != Shape::Cube && d.layer != RenderLayer::Invisible => KIND_MODEL,
                RenderLayer::Invisible | RenderLayer::Translucent => KIND_INVISIBLE,
                RenderLayer::Opaque => KIND_OPAQUE,
                RenderLayer::Cutout => KIND_CUTOUT,
            });
            t.cull_same.push(d.cull_same);
            let tint = if id.is_tinted() { KEY_TINT } else { 0 };
            let ground = matches!(
                id,
                blocks::GRASS | blocks::DIRT | blocks::SAND | blocks::GRAVEL | blocks::SNOW | blocks::STONE | blocks::DRY_ROCK | blocks::CRACKED_EARTH
                    | blocks::LEAF_LITTER | blocks::SPORE_TURF | blocks::RED_SAND | blocks::MARBLE | blocks::ICE
            ) || id.is_cloud();
            t.marks.push([tint, tint | if ground { KEY_SHUFFLE } else { 0 }]);
            let whole = d.whole || matches!(d.shape, Shape::Pad | Shape::Torch | Shape::WallTorch(_));
            let tinted = matches!(id, blocks::TALL_GRASS | blocks::FERN | blocks::LILY_PAD | blocks::REEDS);
            // Plants that glow do so without burning like a flame.
            let glowing = d.shape == Shape::Cross && d.emits();
            t.fine.push((whole as u32) << 27 | (tinted as u32) << 29 | (glowing as u32) << 30);
            t.textures.push(std::array::from_fn(|f| texture_layer(d.textures.for_face(f))));
        }
        t
    }

    /// The same for far land: from there leaves, water and small shapes are
    /// as good as solid.
    pub fn for_far(&self) -> Self {
        let mut t = self.clone();
        for id in BlockId::all().filter(|b| !b.is_air()) {
            t.kind[id.0 as usize] = KIND_OPAQUE;
            t.layer[id.0 as usize] = RenderLayer::Opaque;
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
    light: Vec<Light>,
    opaque: Vec<bool>,
    /// Render layer class per cell (`KIND_*`), so the face scan reads bytes.
    kind: Vec<u8>,
    /// Shade corners and blend light between cells.
    soft: bool,
    /// Branches hidden in leaves, which stand in for them at first.
    clad: Vec<(usize, BlockId)>,
}

const KIND_INVISIBLE: u8 = 0;
const KIND_OPAQUE: u8 = 1;
const KIND_CUTOUT: u8 = 2;
/// Small shapes: never hide neighbours, meshed separately as fine quads.
const KIND_MODEL: u8 = 4;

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
        let mut dense_light: Vec<Light> = vec![0; CHUNK_VOLUME];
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
        let mut kind: Vec<u8> = blocks.iter().map(|b| table.kind[b.0 as usize]).collect();
        let mut clad = Vec::new();
        if input.blocks[13].as_ref().is_some_and(|c| c.palette().iter().any(|b| b.grows_from().is_some())) {
            for (y, z, x) in (0..N).flat_map(|y| (0..N).flat_map(move |z| (0..N).map(move |x| (y, z, x)))) {
                let i = pidx(x, y, z);
                if kind[i] == KIND_MODEL
                    && let Some(leaf) = blocks[i].clad(|d| blocks[pidx(x + d.x, y + d.y, z + d.z)])
                {
                    clad.push((i, leaf));
                }
            }
            for (i, leaf) in &mut clad {
                std::mem::swap(&mut blocks[*i], leaf);
                kind[*i] = KIND_CUTOUT;
            }
        }
        Self { blocks, light, opaque, kind, soft: true, clad }
    }

    /// Puts the branches back.
    fn bare(&mut self) {
        for (i, branch) in std::mem::take(&mut self.clad) {
            self.blocks[i] = branch;
            self.kind[i] = KIND_MODEL;
        }
    }
}

/// Builds the mesh for one chunk.
pub fn mesh_chunk(input: &MeshInput, table: &BlockTable) -> MeshData {
    let mut out = MeshData::default();
    // Fast exits for chunks that can't produce faces.
    let centre = input.blocks[13].as_ref().expect("centre chunk");
    let has_special = centre.palette().iter().any(|b| b.def().emits() || b.def().shape != Shape::Cube);
    if let Some(b) = centre.uniform()
        && !has_special
    {
        if b.is_air() || b.is_water() {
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

    let mut vol = Volume::build(input, table);
    mesh_faces(&vol, table, &mut out);
    vol.bare();
    if has_special {
        special_blocks(input.pos, &vol, table, &mut out);
    }
    out
}

/// Meshes a chunk's worth of bare cells: far land, whose cells may each stand
/// for many blocks. `cell` gives what's at a place from -1 to 32 and its light;
/// `soft` shades their corners.
pub fn mesh_cells(cell: impl Fn(i32, i32, i32) -> (BlockId, Light), table: &BlockTable, soft: bool) -> MeshData {
    let mut vol = Volume { blocks: Vec::new(), light: Vec::new(), opaque: Vec::new(), kind: Vec::new(), soft, clad: Vec::new() };
    vol.blocks.reserve(PADDED_VOLUME);
    vol.light.reserve(PADDED_VOLUME);
    for y in -1..=N {
        for z in -1..=N {
            for x in -1..=N {
                let (b, l) = cell(x, y, z);
                vol.blocks.push(b);
                vol.light.push(l);
            }
        }
    }
    vol.kind = vol.blocks.iter().map(|b| table.kind[b.0 as usize]).collect();
    vol.opaque = vol.kind.iter().map(|k| *k == KIND_OPAQUE).collect();
    let mut out = MeshData::default();
    mesh_faces(&vol, table, &mut out);
    out
}

fn mesh_faces(vol: &Volume, table: &BlockTable, out: &mut MeshData) {
    let mut mask = vec![0u128; (N * N) as usize];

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
                    let mut key = 0u128;
                    if kind != KIND_INVISIBLE && kind < KIND_MODEL {
                        let fi = (ci as i32 + normal_off) as usize;
                        let nk = vol.kind[fi];
                        let visible = match nk {
                            KIND_OPAQUE => false,
                            KIND_INVISIBLE | KIND_MODEL => true,
                            _ => {
                                let (b, n) = (vol.blocks[ci], vol.blocks[fi]);
                                !(n == b && table.cull_same[b.0 as usize])
                            }
                        };
                        if visible {
                            let b = vol.blocks[ci];
                            key = face_key(vol, table, b, table.layer[b.0 as usize], face, fi, u_off, v_off);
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
                let group = if key & KEY_CUTOUT != 0 { GROUP_CUTOUT } else { face };
                out.groups[group].push(quad);
            });
        }
    }
}

/// Emitters and small shapes (torches) of the centre chunk.
fn special_blocks(pos: ChunkPos, vol: &Volume, table: &BlockTable, out: &mut MeshData) {
    let base = pos.origin();
    for y in 0..N {
        for z in 0..N {
            for x in 0..N {
                let ci = pidx(x, y, z);
                let b = vol.blocks[ci];
                let def = b.def();
                if def.emits() {
                    out.emitters.push(pack_emitter(x, y, z, b));
                }
                if wire::is_electric(b) {
                    let near = |d: glam::IVec3| vol.blocks[pidx(x + d.x, y + d.y, z + d.z)];
                    // A machine's are on top of it.
                    let l = vol.light[if wire::is_body(b) { pidx(x, y + 1, z) } else { ci }];
                    for (boxes, tex, l) in [(wire::plugs(b, near), table.plug, l), (wire::leads(b, near), table.wire, vol.light[ci])] {
                        for piece in boxes.iter() {
                            small_box(vol, [x, y, z], *piece, [tex; 6], l, 0, (0, 0), out);
                        }
                    }
                }
                if b.charging().is_some() || crate::moving::has_wheels(b) {
                    out.turners.push(pack_emitter(x, y, z, b));
                }
                if vol.kind[ci] != KIND_MODEL {
                    continue;
                }
                if crate::moving::turns_visibly(b) {
                    out.turners.push(pack_emitter(x, y, z, b));
                    continue;
                }
                let l = vol.light[ci];
                let tex = table.textures[b.0 as usize];
                let flags = table.fine[b.0 as usize];
                if def.shape == Shape::Cross {
                    let stacked = vol.blocks[ci - P2 as usize] == b;
                    cross(base.x + x, base.z + z, [x, y, z], tex[0], flags | (!stacked as u32) << 28, l, out);
                    continue;
                }
                let near = |d: glam::IVec3| vol.blocks[pidx(x + d.x, y + d.y, z + d.z)];
                let (lean0, lean1) = match def.shape {
                    Shape::WallTorch(d) => ((d as u32 % 4 + d as u32 / 4 * 2) << 30, 1 << 31),
                    _ => (0, 0),
                };
                if let (Shape::Torch | Shape::WallTorch(_), true) = (def.shape, def.emits()) {
                    let tex = table.flames[(b.burn() == Some(Burn::Low)) as usize];
                    flame([x, y, z], def.shape.boxes()[1], tex, (lean0, lean1), l, out);
                }
                for (part, piece) in b.boxes_at(near).iter().enumerate().filter(|(i, _)| b.rotor() != Some(*i)) {
                    // A lamp's plate doesn't glow, nor does the wire to it.
                    let (tex, emissive) = match def.shape {
                        Shape::Fitting(_, own) => (if part < own.len() { tex } else { [table.wire; 6] }, def.emits() && (1..own.len()).contains(&part)),
                        _ => (tex, def.emits()),
                    };
                    small_box(vol, [x, y, z], *piece, tex, l, flags | (emissive as u32) << 25, (lean0, lean1), out);
                }
            }
        }
    }
}

/// One small box of the block in a cell.
#[allow(clippy::too_many_arguments)]
fn small_box(vol: &Volume, cell: [i32; 3], (lo, hi): oc_core::block::SubBox, tex: [u16; 6], l: Light, flags: u32, (lean0, lean1): (u32, u32), out: &mut MeshData) {
    let near = |d: glam::IVec3| vol.blocks[pidx(cell[0] + d.x, cell[1] + d.y, cell[2] + d.z)];
    let b = near(glam::IVec3::ZERO);
    for face in 0..6 {
        let (axis, ua, va) = FACE_AXES[face];
        let positive = face % 2 == 0;
        let plane = if positive { hi[axis] } else { lo[axis] };
        // Faces flush with the cell boundary against an opaque
        // neighbour are hidden (a floor torch's foot), as are
        // the ends of a rail that runs on into the next.
        // Leaning shapes leave the wall behind them.
        if lean1 == 0 && plane == if positive { 16 } else { 0 } {
            let d = oc_core::FACE_DIRS[face];
            let next = near(d);
            let runs_on = d.y == 0 && next == b && b.joins();
            // Snow beside snow, and ice beside ice.
            if d.y == 0 && b.fills() > 0 && next.fills() >= hi[1] {
                continue;
            }
            if runs_on || vol.opaque[pidx(cell[0] + d.x, cell[1] + d.y, cell[2] + d.z)] {
                continue;
            }
        }
        let mut origin = [0u32; 3];
        for a in 0..3 {
            origin[a] = (cell[a] * 16) as u32 + lo[a] as u32;
        }
        origin[axis] = (cell[axis] * 16) as u32 + plane as u32;
        let w = (hi[ua] - lo[ua]) as u32;
        let h = (hi[va] - lo[va]) as u32;
        debug_assert!(w <= 16 && h <= 16, "{} has too long a part", b.def().name);
        let w0 = origin[0] | origin[1] << 10 | origin[2] << 20 | lean0;
        let w1 = (w - 1) | (h - 1) << 4 | (tex[face] as u32) << 8 | 1 << 21 | (face as u32) << 22 | flags | lean1;
        let lw = l as u32 | (l as u32) << 16;
        out.groups[GROUP_CUTOUT].push([w0, w1, lw, lw]);
    }
}

/// A plant: two crossed sheets seen from both sides, a little off the
/// middle of the block so rows of them don't line up.
fn cross(wx: i32, wz: i32, cell: [i32; 3], tex: u16, flags: u32, l: Light, out: &mut MeshData) {
    let h = (wx.wrapping_mul(0x2F0B_4C47) ^ wz.wrapping_mul(0x1B87_3593)) as u32;
    let h = (h ^ (h >> 15)).wrapping_mul(0x85EB_CA6B) >> 8;
    let off = [(h % 7) as i32 - 3, (h / 7 % 7) as i32 - 3];
    let at = |c: i32, o: i32| (c * 16 + o).max(0) as u32;
    let (x, y, z) = (at(cell[0], off[0]), at(cell[1], 0), at(cell[2], off[1]));
    let lw = l as u32 | (l as u32) << 16;
    for (face, z) in [(6u32, z), (7, z + 16)] {
        for back in 0..2u32 {
            let w0 = x | y << 10 | z << 20;
            let w1 = 0xFF | (tex as u32) << 8 | 1 << 21 | face << 22 | back << 26 | flags;
            out.groups[GROUP_PLANTS].push([w0, w1, lw, lw]);
        }
    }
}

/// A torch's flame: two crossed sheets out of the top of its `head`.
fn flame(cell: [i32; 3], (lo, hi): oc_core::block::SubBox, tex: u16, lean: (u32, u32), l: Light, out: &mut MeshData) {
    const W: u32 = 6;
    const H: u32 = 8;
    let at = |a: usize| cell[a] as u32 * 16 + (lo[a] + hi[a]) as u32 / 2 - W / 2;
    let (x, y, z) = (at(0), cell[1] as u32 * 16 + hi[1] as u32 - 1, at(2));
    let lw = l as u32 | (l as u32) << 16;
    for (face, z) in [(6u32, z), (7, z + W)] {
        for back in 0..2u32 {
            let w0 = x | y << 10 | z << 20 | lean.0;
            let w1 = (W - 1) | (H - 1) << 4 | (tex as u32) << 8 | 1 << 21 | face << 22 | 1 << 25 | back << 26 | lean.1;
            out.groups[GROUP_CUTOUT].push([w0, w1, lw, lw]);
        }
    }
}

// Face key bit layout (u128):
//  0..64  light per corner (16 bits each)
// 64..72  ao per corner
// 72..84  texture layer
// 85      cutout
// 87      mergeable (all corners equal)
// 88      flip diagonal
// 89      emissive
// 90      tinted
// 91      shuffled
// 127     present
type Key = u128;
const KEY_AO_SHIFT: u32 = 64;
const KEY_TEX_SHIFT: u32 = 72;
const KEY_CUTOUT: Key = 1 << 85;
const KEY_MERGEABLE: Key = 1 << 87;
const KEY_FLIP: Key = 1 << 88;
const KEY_EMISSIVE: Key = 1 << 89;
const KEY_TINT: Key = 1 << 90;
const KEY_SHUFFLE: Key = 1 << 91;
const KEY_MARKS: u32 = 90;
const KEY_PRESENT: Key = 1 << 127;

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
) -> Key {
    let mut ao = [3u8; 4];
    let mut light: [Light; 4] = [0; 4];
    let f = front as i32;
    if !vol.soft {
        light = [vol.light[front]; 4];
    }
    for k in 0..if vol.soft { 4 } else { 0 } {
        let (du, dv) = corner_duv(face, k);
        let su = if du == 1 { u_off } else { -u_off };
        let sv = if dv == 1 { v_off } else { -v_off };
        let side1 = (f + su) as usize;
        let side2 = (f + sv) as usize;
        let corner = (f + su + sv) as usize;
        let o1 = vol.opaque[side1];
        let o2 = vol.opaque[side2];
        let oc = vol.opaque[corner];
        ao[k] = if o1 && o2 { 0 } else { 3 - (o1 as u8 + o2 as u8 + oc as u8) };
        // Smooth light: average the non-opaque cells around the vertex,
        // each channel on its own. Channels are 4-bit fields, so summing up
        // to four values in a spread-out u64 cannot carry between them.
        let spread = |l: Light| -> u64 {
            let l = l as u64;
            (l & 0xF) | (l & 0xF0) << 12 | (l & 0xF00) << 24 | (l & 0xF000) << 36
        };
        let mut sum = spread(vol.light[front]);
        let mut n = 1u64;
        let mut add = |i: usize| {
            sum += spread(vol.light[i]);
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
        let avg = |shift: u32| (((sum >> shift) & 0xFFFF) + n / 2) / n;
        light[k] = (avg(0) | avg(16) << 4 | avg(32) << 8 | avg(48) << 12) as Light;
    }

    let mut tex = table.textures[b.0 as usize][face] as Key;
    if face != 2 && face != 3 && vol.blocks[front - P2 as usize] == b {
        // A step in a grassy slope is grass all the way down.
        if let Some((_, run)) = table.runs.iter().find(|(turf, _)| *turf == b) {
            tex = *run as Key;
        }
    }
    let mut key = table.marks[b.0 as usize][(face == 2) as usize] | KEY_PRESENT | (tex << KEY_TEX_SHIFT);
    if layer == RenderLayer::Cutout {
        key |= KEY_CUTOUT;
    }
    if b.def().emits() || b.def().shines {
        key |= KEY_EMISSIVE;
    }
    for k in 0..4 {
        key |= (light[k] as Key) << (k * 16);
        key |= (ao[k] as Key) << (KEY_AO_SHIFT + k as u32 * 2);
    }
    let uniform = ao.iter().all(|&a| a == ao[0]) && light.iter().all(|&l| l == light[0]);
    if uniform {
        key |= KEY_MERGEABLE;
    } else {
        let bright = |k: usize| {
            let l = light[k] as u32;
            ao[k] as u32 * 15 + (l >> 12) + ((l >> 8) & 15).max((l >> 4) & 15).max(l & 15)
        };
        if bright(0) + bright(2) < bright(1) + bright(3) {
            key |= KEY_FLIP;
        }
    }
    key
}

/// 2D greedy merge over a 32×32 key mask. Clears the mask.
fn greedy(mask: &mut [Key], mut emit: impl FnMut(i32, i32, i32, i32, Key)) {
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
fn pack_quad(origin: [i32; 3], face: usize, w: i32, h: i32, key: Key) -> Quad {
    let w0 = (origin[0] as u32)
        | (origin[1] as u32) << 6
        | (origin[2] as u32) << 12
        | (face as u32) << 18
        | ((w - 1) as u32) << 21
        | ((h - 1) as u32) << 26;
    let ao = ((key >> KEY_AO_SHIFT) & 0xFF) as u32;
    let tex = ((key >> KEY_TEX_SHIFT) & 0xFFF) as u32;
    let flip = ((key & KEY_FLIP) != 0) as u32;
    let emissive = ((key & KEY_EMISSIVE) != 0) as u32;
    let marks = ((key >> KEY_MARKS) & 3) as u32;
    let w1 = ao | tex << 8 | flip << 20 | emissive << 22 | marks << 23;
    let w2 = (key & 0xFFFF_FFFF) as u32;
    let w3 = ((key >> 32) & 0xFFFF_FFFF) as u32;
    [w0, w1, w2, w3]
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

    #[test]
    fn torches_become_fine_quads_and_emitters() {
        let m = mesh_chunk(
            &input_with(|b| {
                b.set(local_index(5, 5, 5), STONE);
                b.set(local_index(5, 6, 5), TORCH);
                b.set(local_index(4, 5, 5), WALL_TORCH_PX);
            }),
            &table(),
        );
        // The stone keeps all six faces: torches don't hide neighbours.
        assert_eq!(m.groups[..6].iter().map(|g| g.len()).sum::<usize>(), 6);
        let fine: Vec<_> = m.groups[GROUP_CUTOUT].iter().filter(|q| (q[1] >> 21) & 1 == 1).collect();
        // A stick, a head and a flame of four sheets each; the floor torch's
        // bottom is hidden by the stone.
        assert_eq!(fine.len(), 5 + 6 + 4 + 6 + 6 + 4);
        let top = fine.iter().find(|q| (q[1] >> 22) & 7 == 2 && (q[0] >> 10) & 1023 == 6 * 16 + 10).expect("torch top");
        assert_eq!((top[0] & 1023, (top[0] >> 20) & 1023), (5 * 16 + 6, 5 * 16 + 6));
        assert_eq!((top[1] & 15, (top[1] >> 4) & 15), (3, 3), "4x4 sixteenths");
        // Only the wall torch leans, away from the wall at +x.
        assert_eq!(fine.iter().filter(|q| q[1] >> 31 == 1).count(), 16);
        assert!(fine.iter().all(|q| q[0] >> 30 == 0));
        let mut e: Vec<_> = m.emitters.iter().map(|&e| unpack_emitter(e)).collect();
        e.sort_by_key(|(p, _)| p.x);
        assert_eq!(e, [(glam::IVec3::new(4, 5, 5), WALL_TORCH_PX), (glam::IVec3::new(5, 6, 5), TORCH)]);
    }

    #[test]
    fn a_lifts_floor_isnt_seen() {
        let m = mesh_chunk(&input_with(|b| b.set(local_index(5, 6, 5), LIFT_FLOOR)), &table());
        assert!(m.groups.iter().all(|g| g.is_empty()));
    }

    #[test]
    fn a_torch_that_has_gone_out_is_only_a_stick() {
        let m = mesh_chunk(&input_with(|b| b.set(local_index(5, 6, 5), TORCH.burning(Burn::Out))), &table());
        assert!(m.emitters.is_empty());
        assert_eq!(m.groups[GROUP_CUTOUT].len(), 6 + 6);
        assert!(m.groups[GROUP_CUTOUT].iter().all(|q| q[1] >> 25 & 1 == 0), "nothing on it glows");
    }

    #[test]
    fn corner_light_averages_each_colour_channel() {
        let mut input = input_with(|b| b.set(local_index(5, 5, 5), STONE));
        let mut l = LightStorage::Uniform(oc_core::pack_light(15, [0, 0, 0]));
        // Above the block: red on one side, blue on the other.
        l.set(local_index(5, 6, 5), oc_core::pack_light(15, [12, 0, 0]));
        l.set(local_index(6, 6, 5), oc_core::pack_light(15, [0, 0, 8]));
        input.light[13] = Some(Arc::new(l));
        let m = mesh_chunk(&input, &table());
        let top = m.groups[2][0];
        let corners = [top[2] & 0xFFFF, top[2] >> 16, top[3] & 0xFFFF, top[3] >> 16];
        // Every corner averages the cell above with its neighbours: some red
        // everywhere, blue only on the +X side.
        assert!(corners.iter().all(|c| (c >> 12) == 15 && (c >> 8) & 15 > 0), "{corners:x?}");
        assert!(corners.iter().any(|c| c & 15 > 0) && corners.iter().any(|c| c & 15 == 0), "{corners:x?}");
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
    fn water_is_left_out_but_not_the_ground_under_it() {
        let m = mesh_chunk(
            &input_with(|b| {
                b.set(local_index(1, 0, 1), STONE);
                b.set(local_index(1, 1, 1), WATER);
                b.set(local_index(1, 2, 1), FLOW_4);
            }),
            &table(),
        );
        assert_eq!(m.quad_count(), 6, "the stone keeps all its faces");
    }

    /// Throughput benchmark of the full chunk pipeline on real terrain:
    /// `cargo test -p oc-client --release -- --ignored --nocapture pipeline_throughput`
    #[test]
    #[ignore]
    fn pipeline_throughput() {
        use oc_core::{ColumnPos, column_index, light};
        use rustc_hash::FxHashMap;
        use std::time::Instant;

        let generator = oc_worldgen::Generator::new(42);
        let (r, y0, y1) = (6, 28, 34);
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

        let mut heights: FxHashMap<ColumnPos, oc_core::world::Heights> = FxHashMap::default();
        for (p, b) in &blocks {
            let h = heights.entry(p.column()).or_insert_with(|| oc_core::world::Heights {
                bottom: generator.islands().undersides(p.column()),
                ..oc_core::world::Heights::flat(i32::MIN)
            });
            for z in 0..CHUNK_SIZE {
                for x in 0..CHUNK_SIZE {
                    for ly in (0..CHUNK_SIZE).rev() {
                        if b.get(local_index(x, ly, z)).opacity() > 0 {
                            let ci = column_index(x, z);
                            h.top[ci] = h.top[ci].max(p.0.y * CHUNK_SIZE + ly);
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
