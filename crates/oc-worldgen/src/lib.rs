//! Procedural terrain.
//!
//! Generation is a pure function of `(seed, chunk position)`: any chunk can be
//! generated independently, in any order, on any thread, and always produces
//! the same blocks. Features that cross chunk borders (trees) are evaluated
//! analytically from a padded neighbourhood rather than in a second pass, and
//! caves sample a world-aligned lattice so they line up exactly across chunks.

pub mod noise;
pub mod places;

use std::sync::Arc;

use glam::{DVec3, IVec3};
use noise::{Simplex, hash2, lerp, smoothstep, spline, splitmix64, unit};
use oc_core::blocks::*;
use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, ColumnPos, local_index};
use parking_lot::Mutex;
use places::Places;
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

/// Bump when generation output changes, so saves know chunks are not reproducible.
pub const GENERATOR_VERSION: u32 = 3;
pub const SEA_LEVEL: i32 = 0;

const PAD: i32 = 3; // tree leaves reach 2 blocks from the trunk; +1 for slope sampling
const PADDED: i32 = CHUNK_SIZE + 2 * PAD;
const TREE_CELL: i32 = 7;
/// Highest a tree reaches above its root.
pub const TREE_MAX_EXTRA: i32 = 8;
const CAVE_STEP: i32 = 4;
const LATTICE: usize = (CHUNK_SIZE / CAVE_STEP + 1) as usize;
const COLUMN_CACHE_CAPACITY: usize = 8192;
/// Ore veins: each world-aligned cell of this size may hold one blob.
const ORE_CELL: i32 = 6;
/// Crystal clusters: each cell may hold one cluster on its cave surfaces.
const CRYSTAL_CELL: i32 = 12;
/// Crystals only grow below this depth.
const CRYSTAL_MAX_Y: i32 = -24;

/// Which world a save holds.
#[derive(Copy, Clone, PartialEq, Eq, Debug, Default, Serialize, Deserialize)]
pub enum WorldKind {
    /// Endless rolling terrain, from before the two places.
    #[default]
    Classic,
    /// A floating meadow above a flooded world.
    TwoPlaces,
}

pub(crate) fn hash3(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    splitmix64(hash2(seed, x, z) ^ (y as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

#[derive(Copy, Clone, PartialEq, Eq, Debug)]
enum Surface {
    Grass,
    Sand,
    Gravel,
    Snow,
    Stone,
}

#[derive(Copy, Clone, Debug)]
struct Tree {
    x: i32,
    z: i32,
    root_y: i32,
    height: i32,
    shape_seed: u64,
}

/// Per chunk-column data shared by every chunk in the column.
struct ColumnInfo {
    /// Surface heights over the padded area, index `(z + PAD) * PADDED + (x + PAD)`.
    heights: Vec<i32>,
    surface: Vec<Surface>,
    trees: Vec<Tree>,
    min_h: i32,
    max_h: i32,
}

impl ColumnInfo {
    #[inline]
    fn idx(lx: i32, lz: i32) -> usize {
        ((lz + PAD) * PADDED + (lx + PAD)) as usize
    }
    #[inline]
    fn height(&self, lx: i32, lz: i32) -> i32 {
        self.heights[Self::idx(lx, lz)]
    }
}

pub struct Generator {
    seed: u64,
    continent: Simplex,
    mountains: Simplex,
    mountain_mask: Simplex,
    hills: Simplex,
    detail: Simplex,
    surface_var: Simplex,
    forest: Simplex,
    cave_a: Simplex,
    cave_b: Simplex,
    cavern: Simplex,
    columns: Mutex<FxHashMap<ColumnPos, Arc<ColumnInfo>>>,
    places: Option<Places>,
}

impl Generator {
    pub fn new(seed: u64) -> Self {
        Self::with_kind(seed, WorldKind::Classic)
    }

    pub fn with_kind(seed: u64, kind: WorldKind) -> Self {
        let s = |k: u64| Simplex::new(splitmix64(seed ^ splitmix64(k)));
        Self {
            seed,
            continent: s(1),
            mountains: s(2),
            mountain_mask: s(3),
            hills: s(4),
            detail: s(5),
            surface_var: s(6),
            forest: s(7),
            cave_a: s(8),
            cave_b: s(9),
            cavern: s(10),
            columns: Mutex::new(FxHashMap::default()),
            places: (kind == WorldKind::TwoPlaces).then(|| Places::new(seed)),
        }
    }

    /// Layout of the two places, in worlds that have them.
    pub fn places(&self) -> Option<&Places> {
        self.places.as_ref()
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Terrain surface height (y of the topmost natural ground block).
    pub fn surface_height(&self, x: i32, z: i32) -> i32 {
        let (xf, zf) = (x as f64, z as f64);
        let c = self.continent.fbm2(xf / 1100.0, zf / 1100.0, 5);
        let base = spline(
            &[(-1.0, -55.0), (-0.38, -24.0), (-0.14, -7.0), (-0.05, 1.0), (0.06, 4.0), (0.35, 14.0), (1.0, 34.0)],
            c,
        );
        let ridge = self.mountains.ridged2(xf / 420.0, zf / 420.0, 5);
        let mask = smoothstep(0.02, 0.42, c) * smoothstep(-0.25, 0.35, self.mountain_mask.fbm2(xf / 900.0, zf / 900.0, 3));
        let hill_amp = 5.0 + 16.0 * smoothstep(-0.05, 0.5, c);
        let hills = self.hills.fbm2(xf / 160.0, zf / 160.0, 4) * hill_amp;
        let fine = self.detail.fbm2(xf / 32.0, zf / 32.0, 2) * 1.6;
        let mountain = (ridge - 0.25).max(0.0) * 220.0 * mask;
        (base + hills + fine + mountain).floor() as i32
    }

    fn column(&self, col: ColumnPos) -> Arc<ColumnInfo> {
        if let Some(c) = self.columns.lock().get(&col) {
            return Arc::clone(c);
        }
        let info = Arc::new(self.compute_column(col));
        let mut cache = self.columns.lock();
        if cache.len() >= COLUMN_CACHE_CAPACITY {
            // Evict an arbitrary quarter; recomputation is cheap and deterministic.
            let victims: Vec<_> = cache.keys().take(COLUMN_CACHE_CAPACITY / 4).copied().collect();
            for v in victims {
                cache.remove(&v);
            }
        }
        cache.insert(col, Arc::clone(&info));
        info
    }

    fn compute_column(&self, col: ColumnPos) -> ColumnInfo {
        let x0 = col.0.x * CHUNK_SIZE;
        let z0 = col.0.y * CHUNK_SIZE;
        let mut heights = vec![0i32; (PADDED * PADDED) as usize];
        for lz in -PAD..CHUNK_SIZE + PAD {
            for lx in -PAD..CHUNK_SIZE + PAD {
                heights[ColumnInfo::idx(lx, lz)] = self.surface_height(x0 + lx, z0 + lz);
            }
        }
        let mut info = ColumnInfo { heights, surface: Vec::new(), trees: Vec::new(), min_h: i32::MAX, max_h: i32::MIN };
        let inner = PAD - 1;
        info.surface = vec![Surface::Stone; (PADDED * PADDED) as usize];
        for lz in -inner..CHUNK_SIZE + inner {
            for lx in -inner..CHUNK_SIZE + inner {
                let s = self.surface_at(&info, x0 + lx, z0 + lz, lx, lz);
                info.surface[ColumnInfo::idx(lx, lz)] = s;
            }
        }
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let h = info.height(lx, lz);
                info.min_h = info.min_h.min(h);
                info.max_h = info.max_h.max(h);
            }
        }
        // Trees whose canopy can reach into this column.
        let reach = 2;
        let cx0 = (x0 - reach).div_euclid(TREE_CELL);
        let cx1 = (x0 + CHUNK_SIZE - 1 + reach).div_euclid(TREE_CELL);
        let cz0 = (z0 - reach).div_euclid(TREE_CELL);
        let cz1 = (z0 + CHUNK_SIZE - 1 + reach).div_euclid(TREE_CELL);
        for cz in cz0..=cz1 {
            for cx in cx0..=cx1 {
                if let Some(t) = self.tree_in_cell(&info, x0, z0, cx, cz) {
                    info.trees.push(t);
                }
            }
        }
        info
    }

    fn surface_at(&self, info: &ColumnInfo, x: i32, z: i32, lx: i32, lz: i32) -> Surface {
        let h = info.height(lx, lz);
        let var = self.surface_var.noise2(x as f64 / 40.0, z as f64 / 40.0);
        if h < SEA_LEVEL - 2 {
            return if var > 0.1 { Surface::Gravel } else { Surface::Sand };
        }
        if h <= SEA_LEVEL + 2 {
            return Surface::Sand;
        }
        let slope = [(1, 0), (-1, 0), (0, 1), (0, -1)]
            .iter()
            .map(|(dx, dz)| (info.height(lx + dx, lz + dz) - h).abs())
            .max()
            .unwrap();
        if h > 105 + (var * 12.0) as i32 {
            return if slope >= 4 { Surface::Stone } else { Surface::Snow };
        }
        if slope >= 4 {
            return Surface::Stone;
        }
        Surface::Grass
    }

    fn tree_in_cell(&self, info: &ColumnInfo, x0: i32, z0: i32, cx: i32, cz: i32) -> Option<Tree> {
        let h = hash2(self.seed ^ 0x7EE5, cx, cz);
        let x = cx * TREE_CELL + 1 + (h % 5) as i32;
        let z = cz * TREE_CELL + 1 + ((h >> 8) % 5) as i32;
        let (lx, lz) = (x - x0, z - z0);
        // Candidate must be inside the area where surfaces are known.
        if !(-(PAD - 1)..CHUNK_SIZE + PAD - 1).contains(&lx) || !(-(PAD - 1)..CHUNK_SIZE + PAD - 1).contains(&lz) {
            return None;
        }
        if info.surface[ColumnInfo::idx(lx, lz)] != Surface::Grass {
            return None;
        }
        let forest = self.forest.fbm2(x as f64 / 300.0, z as f64 / 300.0, 3);
        let density = 0.04 + 0.85 * smoothstep(-0.1, 0.55, forest);
        if unit(splitmix64(h)) >= density {
            return None;
        }
        let root_y = info.height(lx, lz);
        // Don't plant on top of a cave entrance.
        if self.carved(x, root_y, z, root_y) {
            return None;
        }
        Some(Tree { x, z, root_y, height: 4 + ((h >> 16) % 3) as i32, shape_seed: splitmix64(h ^ 0xABCD) })
    }

    // -- caves ---------------------------------------------------------------

    fn cave_lattice_value(&self, which: u8, lx: i32, ly: i32, lz: i32) -> f64 {
        let (x, y, z) = ((lx * CAVE_STEP) as f64, (ly * CAVE_STEP) as f64, (lz * CAVE_STEP) as f64);
        match which {
            0 => self.cave_a.noise3(x / 52.0, y / 34.0, z / 52.0),
            1 => self.cave_b.noise3(x / 52.0, y / 34.0, z / 52.0),
            _ => self.cavern.noise3(x / 96.0, y / 56.0, z / 96.0),
        }
    }

    /// Carving rule given interpolated noise values.
    #[inline]
    fn carve_rule(a: f64, b: f64, c: f64, y: i32, surface: i32) -> bool {
        let depth = surface - y;
        // Columns near or under the sea keep a solid cap so oceans don't drain into caves.
        if surface <= SEA_LEVEL + 3 && depth < 9 {
            return false;
        }
        let tunnel_width = 0.011 + 0.006 * smoothstep(0.0, 60.0, depth as f64);
        if a * a + b * b < tunnel_width {
            return true;
        }
        depth > 24 && c > 0.58
    }

    /// Exact single-voxel evaluation; matches the batched lattice path.
    fn carved(&self, x: i32, y: i32, z: i32, surface: i32) -> bool {
        let (gx, gy, gz) = (x.div_euclid(CAVE_STEP), y.div_euclid(CAVE_STEP), z.div_euclid(CAVE_STEP));
        let (fx, fy, fz) = (
            x.rem_euclid(CAVE_STEP) as f64 / CAVE_STEP as f64,
            y.rem_euclid(CAVE_STEP) as f64 / CAVE_STEP as f64,
            z.rem_euclid(CAVE_STEP) as f64 / CAVE_STEP as f64,
        );
        let mut v = [0.0f64; 3];
        for (w, out) in v.iter_mut().enumerate() {
            let s = |dx: i32, dy: i32, dz: i32| self.cave_lattice_value(w as u8, gx + dx, gy + dy, gz + dz);
            *out = trilerp(
                [s(0, 0, 0), s(1, 0, 0), s(0, 1, 0), s(1, 1, 0), s(0, 0, 1), s(1, 0, 1), s(0, 1, 1), s(1, 1, 1)],
                fx,
                fy,
                fz,
            );
        }
        Self::carve_rule(v[0], v[1], v[2], y, surface)
    }

    // -- chunks ----------------------------------------------------------------

    /// Highest y any generated block can occupy in a column.
    pub fn column_max_y(&self, col: ColumnPos) -> i32 {
        if let Some(p) = &self.places {
            return p.column_max_y(col);
        }
        if col.1 != 0 {
            return i32::MIN;
        }
        let info = self.column(col);
        let tree_top = info.trees.iter().map(|t| t.root_y + t.height + 1).max().unwrap_or(i32::MIN);
        info.max_h.max(SEA_LEVEL).max(tree_top)
    }

    pub fn generate(&self, pos: ChunkPos) -> BlockStorage {
        if let Some(p) = &self.places {
            return p.generate(pos, self);
        }
        if pos.column().1 != 0 {
            return BlockStorage::Uniform(AIR);
        }
        let info = self.column(pos.column());
        let origin = pos.origin();
        let y0 = origin.y;
        let y1 = y0 + CHUNK_SIZE - 1;
        let tree_top = info.trees.iter().map(|t| t.root_y + t.height + 1).max().unwrap_or(i32::MIN);
        if y0 > info.max_h.max(SEA_LEVEL).max(tree_top) {
            return BlockStorage::Uniform(AIR);
        }

        let mut blocks = vec![AIR; CHUNK_VOLUME];
        let needs_caves = y0 <= info.max_h;
        let lattice = if needs_caves { Some(self.cave_lattice(origin)) } else { None };

        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let h = info.height(lx, lz);
                let surface = info.surface[ColumnInfo::idx(lx, lz)];
                let wx = origin.x + lx;
                let wz = origin.z + lz;
                let deep_line = -64 + (hash2(self.seed ^ 0xDEE9, wx, wz) % 4) as i32;
                let filler_depth = 3 + (hash2(self.seed ^ 0xF111, wx, wz) % 2) as i32;
                for ly in 0..CHUNK_SIZE {
                    let wy = y0 + ly;
                    let i = local_index(lx, ly, lz);
                    if wy > h {
                        if wy <= SEA_LEVEL {
                            blocks[i] = WATER;
                        }
                        continue;
                    }
                    if let Some(lat) = &lattice {
                        let (a, b, c) = lat.sample(lx, ly, lz);
                        if Self::carve_rule(a, b, c, wy, h) {
                            continue;
                        }
                    }
                    let depth = h - wy;
                    blocks[i] = if wy < deep_line {
                        DEEPSTONE
                    } else if depth == 0 {
                        match surface {
                            Surface::Grass => GRASS,
                            Surface::Sand => SAND,
                            Surface::Gravel => GRAVEL,
                            Surface::Snow => SNOW,
                            Surface::Stone => STONE,
                        }
                    } else if depth <= filler_depth {
                        match surface {
                            Surface::Grass | Surface::Snow => {
                                if surface == Surface::Snow {
                                    STONE
                                } else {
                                    DIRT
                                }
                            }
                            Surface::Sand => SAND,
                            Surface::Gravel => GRAVEL,
                            Surface::Stone => STONE,
                        }
                    } else {
                        STONE
                    };
                }
            }
        }

        if y1 >= info.min_h {
            for t in &info.trees {
                place_tree(&mut blocks, origin, t);
            }
        }
        if y0 <= info.max_h {
            self.place_ores(&mut blocks, origin);
            if y0 <= CRYSTAL_MAX_Y {
                self.place_crystals(&mut blocks, origin);
            }
        }
        BlockStorage::from_dense(&blocks)
    }

    /// Coal veins: a blob around a random point in some ore cells. Each
    /// voxel only consults its own cell, so veins are seamless across chunks.
    fn place_ores(&self, blocks: &mut [BlockId], origin: IVec3) {
        for (i, b) in blocks.iter_mut().enumerate() {
            if *b != STONE {
                continue;
            }
            let p = origin + IVec3::from(oc_core::local_xyz(i));
            let cell = p.div_euclid(IVec3::splat(ORE_CELL));
            let h = hash3(self.seed ^ 0xC0A1, cell.x, cell.y, cell.z);
            // About one cell in five holds a vein.
            if !h.is_multiple_of(5) {
                continue;
            }
            let c = cell * ORE_CELL + IVec3::new(1 + (h >> 8) as i32 % 4, 1 + (h >> 16) as i32 % 4, 1 + (h >> 24) as i32 % 4);
            let r2 = 1.2 + unit(h >> 32) * 1.6;
            let d = (p - c).as_vec3();
            let jitter = unit(hash3(self.seed ^ 0xC0A2, p.x, p.y, p.z)) as f32 * 0.9;
            if d.length_squared() + jitter <= r2 as f32 {
                *b = COAL_ORE;
            }
        }
    }

    /// Glowing crystal clusters on the walls, floors and ceilings of deep
    /// caves. Exposure is judged inside the chunk, so the result depends only
    /// on the chunk itself.
    fn place_crystals(&self, blocks: &mut [BlockId], origin: IVec3) {
        let n = CHUNK_SIZE;
        let mut exposed = Vec::new();
        for (i, b) in blocks.iter().enumerate() {
            if *b != STONE && *b != DEEPSTONE {
                continue;
            }
            let (lx, ly, lz) = oc_core::local_xyz(i);
            let open = |x: i32, y: i32, z: i32| {
                (0..n).contains(&x) && (0..n).contains(&y) && (0..n).contains(&z) && blocks[local_index(x, y, z)] == AIR
            };
            if open(lx + 1, ly, lz) || open(lx - 1, ly, lz) || open(lx, ly + 1, lz) || open(lx, ly - 1, lz) || open(lx, ly, lz + 1) || open(lx, ly, lz - 1) {
                exposed.push(i);
            }
        }
        for i in exposed {
            let p = origin + IVec3::from(oc_core::local_xyz(i));
            if p.y > CRYSTAL_MAX_Y {
                continue;
            }
            let cell = p.div_euclid(IVec3::splat(CRYSTAL_CELL));
            let h = hash3(self.seed ^ 0xC7A5, cell.x, cell.y, cell.z);
            // Deeper caves glow more often.
            let chance = (0.025 + (CRYSTAL_MAX_Y - p.y) as f64 * 0.0005).min(0.08);
            if unit(h) >= chance {
                continue;
            }
            let c = cell * CRYSTAL_CELL + IVec3::splat(CRYSTAL_CELL / 2);
            let d = (p - c).abs().max_element();
            if d > 2 || unit(hash3(self.seed ^ 0xC7A6, p.x, p.y, p.z)) > 0.45 {
                continue;
            }
            blocks[i] = match (h >> 40) % 3 {
                0 => AZURE_CRYSTAL,
                1 => ROSE_CRYSTAL,
                _ => VERDANT_CRYSTAL,
            };
        }
    }

    fn cave_lattice(&self, origin: IVec3) -> CaveLattice {
        let g = origin / CAVE_STEP;
        let mut v = [[0.0f64; LATTICE * LATTICE * LATTICE]; 3];
        for (w, values) in v.iter_mut().enumerate() {
            for z in 0..LATTICE as i32 {
                for y in 0..LATTICE as i32 {
                    for x in 0..LATTICE as i32 {
                        values[CaveLattice::idx(x, y, z)] =
                            self.cave_lattice_value(w as u8, g.x + x, g.y + y, g.z + z);
                    }
                }
            }
        }
        CaveLattice { v }
    }

    /// A dry, open spot on natural ground near the origin: not in water,
    /// on a tree, or at the bottom of a cave that breaks the surface.
    pub fn find_spawn(&self) -> DVec3 {
        if let Some(p) = &self.places {
            return p.find_spawn(|x, z| self.solid_top(x, p.land_height(x, z) + 24, z));
        }
        let mut fallback = None;
        for r in 0..512 {
            for i in -r..=r {
                for (x, z) in [(i * 8, r * 8), (i * 8, -r * 8), (r * 8, i * 8), (-r * 8, i * 8)] {
                    let h = self.surface_height(x, z);
                    if h <= SEA_LEVEL + 3 || h >= 80 {
                        continue;
                    }
                    let (top, block) = self.solid_top(x, self.column_max_y(ColumnPos::from_block(x, 0, z)), z);
                    fallback.get_or_insert((x, top, z));
                    let natural = matches!(block, GRASS | DIRT | SAND | SNOW | GRAVEL | STONE);
                    if natural && (top - h).abs() <= 1 {
                        return DVec3::new(x as f64 + 0.5, (top + 1) as f64, z as f64 + 0.5);
                    }
                }
            }
        }
        let (x, top, z) = fallback.unwrap_or_else(|| {
            let (top, _) = self.solid_top(0, self.column_max_y(ColumnPos::new(0, 0)), 0);
            (0, top, 0)
        });
        DVec3::new(x as f64 + 0.5, (top + 1) as f64, z as f64 + 0.5)
    }

    /// Highest solid block of a column at or below `top` (trees and caves
    /// included).
    fn solid_top(&self, x: i32, top: i32, z: i32) -> (i32, BlockId) {
        let mut chunk: Option<(ChunkPos, BlockStorage)> = None;
        let mut y = top + 1;
        while y > top - 512 {
            let (c, i) = oc_core::split_block(IVec3::new(x, y, z));
            if chunk.as_ref().is_none_or(|(p, _)| *p != c) {
                chunk = Some((c, self.generate(c)));
            }
            let b = chunk.as_ref().unwrap().1.get(i);
            if b.def().solid {
                return (y, b);
            }
            y -= 1;
        }
        (y, AIR)
    }
}

struct CaveLattice {
    v: [[f64; LATTICE * LATTICE * LATTICE]; 3],
}

impl CaveLattice {
    #[inline]
    fn idx(x: i32, y: i32, z: i32) -> usize {
        (x as usize) + (y as usize) * LATTICE + (z as usize) * LATTICE * LATTICE
    }

    #[inline]
    fn sample(&self, lx: i32, ly: i32, lz: i32) -> (f64, f64, f64) {
        let (gx, gy, gz) = (lx / CAVE_STEP, ly / CAVE_STEP, lz / CAVE_STEP);
        let inv = 1.0 / CAVE_STEP as f64;
        let (fx, fy, fz) =
            ((lx % CAVE_STEP) as f64 * inv, (ly % CAVE_STEP) as f64 * inv, (lz % CAVE_STEP) as f64 * inv);
        let s = |w: usize| {
            let c = |dx: i32, dy: i32, dz: i32| self.v[w][Self::idx(gx + dx, gy + dy, gz + dz)];
            trilerp(
                [c(0, 0, 0), c(1, 0, 0), c(0, 1, 0), c(1, 1, 0), c(0, 0, 1), c(1, 0, 1), c(0, 1, 1), c(1, 1, 1)],
                fx,
                fy,
                fz,
            )
        };
        (s(0), s(1), s(2))
    }
}

/// Corners ordered (x, y, z) = 000, 100, 010, 110, 001, 101, 011, 111.
#[inline]
fn trilerp(c: [f64; 8], fx: f64, fy: f64, fz: f64) -> f64 {
    let x00 = lerp(c[0], c[1], fx);
    let x10 = lerp(c[2], c[3], fx);
    let x01 = lerp(c[4], c[5], fx);
    let x11 = lerp(c[6], c[7], fx);
    lerp(lerp(x00, x10, fy), lerp(x01, x11, fy), fz)
}

fn place_tree(blocks: &mut [BlockId], origin: IVec3, t: &Tree) {
    let mut put = |x: i32, y: i32, z: i32, b: BlockId| {
        let l = IVec3::new(x, y, z) - origin;
        if l.cmplt(IVec3::ZERO).any() || l.cmpge(IVec3::splat(CHUNK_SIZE)).any() {
            return;
        }
        let i = local_index(l.x, l.y, l.z);
        let cur = blocks[i];
        // Trunks override air and leaves; leaves only fill air. This makes
        // overlapping trees order-independent.
        let ok = if b == LOG { cur == AIR || cur == LEAVES } else { cur == AIR };
        if ok {
            blocks[i] = b;
        }
    };
    let top = t.root_y + t.height;
    for dy in (t.height - 2)..=(t.height + 1) {
        let y = t.root_y + dy;
        let r: i32 = if dy >= t.height { 1 } else { 2 };
        for dz in -r..=r {
            for dx in -r..=r {
                let corner = dx.abs() == r && dz.abs() == r;
                if corner {
                    if r == 1 && dy == t.height + 1 {
                        continue;
                    }
                    let k = splitmix64(t.shape_seed ^ ((dx + 3) as u64) ^ (((dz + 3) as u64) << 8) ^ ((dy as u64) << 16));
                    if r == 2 && k.is_multiple_of(3) {
                        continue;
                    }
                }
                put(t.x + dx, y, t.z + dz, LEAVES);
            }
        }
    }
    for y in (t.root_y + 1)..=top {
        put(t.x, y, t.z, LOG);
    }
    // The block under a trunk becomes dirt (grass doesn't grow under logs).
    put(t.x, t.root_y, t.z, DIRT);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_deterministic() {
        let a = Generator::new(1234);
        let b = Generator::new(1234);
        for pos in [ChunkPos::new(0, 0, 0), ChunkPos::new(-3, -1, 7), ChunkPos::new(100, 2, -50)] {
            assert_eq!(a.generate(pos), b.generate(pos));
        }
    }

    #[test]
    fn single_voxel_carve_matches_batched() {
        let g = Generator::new(99);
        let pos = ChunkPos::new(2, -2, -1);
        let info = g.column(pos.column());
        let origin = pos.origin();
        let lat = g.cave_lattice(origin);
        let mut carved_count = 0;
        for lz in (0..CHUNK_SIZE).step_by(3) {
            for ly in (0..CHUNK_SIZE).step_by(3) {
                for lx in (0..CHUNK_SIZE).step_by(3) {
                    let h = info.height(lx, lz);
                    let (a, b, c) = lat.sample(lx, ly, lz);
                    let batched = Generator::carve_rule(a, b, c, origin.y + ly, h);
                    let single = g.carved(origin.x + lx, origin.y + ly, origin.z + lz, h);
                    assert_eq!(batched, single);
                    carved_count += batched as u32;
                }
            }
        }
        assert!(carved_count < 3000);
    }

    #[test]
    fn trees_are_seamless_across_chunks() {
        // Generate a 3x3 block of chunks around a forested area and check every
        // log column is continuous across chunk borders.
        let g = Generator::new(7);
        let mut found_tree = false;
        for cx in -3..3 {
            for cz in -3..3 {
                let col = ColumnPos::new(cx, cz);
                let info = g.column(col);
                for t in &info.trees {
                    found_tree = true;
                    for y in t.root_y + 1..=t.root_y + t.height {
                        let p = IVec3::new(t.x, y, t.z);
                        let (c, i) = oc_core::split_block(p);
                        assert_eq!(g.generate(c).get(i), LOG, "trunk gap at {p:?}");
                    }
                }
            }
        }
        assert!(found_tree);
    }

    #[test]
    fn chunks_above_terrain_are_empty_and_deep_ones_solid() {
        let g = Generator::new(5);
        assert_eq!(g.generate(ChunkPos::new(0, 40, 0)), BlockStorage::Uniform(AIR));
        let deep = g.generate(ChunkPos::new(0, -20, 0));
        let solid = (0..CHUNK_VOLUME).filter(|&i| deep.get(i) == DEEPSTONE).count();
        assert!(solid > CHUNK_VOLUME / 2);
    }

    #[test]
    fn coal_and_crystals_generate_deterministically() {
        let g = Generator::new(42);
        let (mut coal, mut crystals) = (0usize, 0usize);
        for cy in -6..=0 {
            for cz in -2..=2 {
                for cx in -2..=2 {
                    let pos = ChunkPos::new(cx, cy, cz);
                    let a = g.generate(pos);
                    assert_eq!(a, g.generate(pos));
                    for i in 0..CHUNK_VOLUME {
                        let b = a.get(i);
                        coal += (b == COAL_ORE) as usize;
                        if b.def().emits() {
                            crystals += 1;
                            assert!(pos.origin().y + oc_core::local_xyz(i).1 <= CRYSTAL_MAX_Y);
                        }
                    }
                }
            }
        }
        assert!(coal > 500, "{coal} coal");
        assert!(crystals > 20, "{crystals} crystals");
    }

    #[test]
    fn spawn_is_on_open_dry_land() {
        let block = |g: &Generator, p: IVec3| {
            let (c, i) = oc_core::split_block(p);
            g.generate(c).get(i)
        };
        // 99 used to spawn at the bottom of a cave mouth.
        for seed in [2024, 99, 7, 42, 1, 123_456_789] {
            let g = Generator::new(seed);
            let s = g.find_spawn();
            let feet = IVec3::new(s.x.floor() as i32, s.y as i32, s.z.floor() as i32);
            assert!(feet.y > SEA_LEVEL, "seed {seed}: spawn below sea level at {feet}");
            assert!(block(&g, feet - IVec3::Y).def().solid, "seed {seed}: nothing underfoot");
            for dy in 0..2 {
                let b = block(&g, feet + IVec3::Y * dy);
                assert!(b == AIR, "seed {seed}: {} at head/feet", b.def().name);
            }
            assert!((feet.y - 1 - g.surface_height(feet.x, feet.z)).abs() <= 1, "seed {seed}: not on the surface");
        }
    }
}
