//! Procedural terrain: endless floating islands above a stony world.
//!
//! Generation is a pure function of `(seed, chunk position)`: any chunk can be
//! generated independently, in any order, on any thread, and always produces
//! the same blocks. Features that cross chunk borders (trees) are evaluated
//! analytically from a padded neighbourhood rather than in a second pass, and
//! caves sample a world-aligned lattice so they line up exactly across chunks.

mod builders;
pub mod islands;
pub mod noise;
pub mod trees;

use glam::{DVec3, IVec3};
use islands::Islands;
use noise::{Simplex, hash2, lerp, smoothstep, splitmix64, unit};
use oc_core::blocks::*;
use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, ChunkPos, ColumnPos, UPPER_LAYER_Y, local_index};

/// Bump when generation output changes, so saves know chunks are not reproducible.
pub const GENERATOR_VERSION: u32 = 5;

const CAVE_STEP: i32 = 4;
const LATTICE: usize = (CHUNK_SIZE / CAVE_STEP + 1) as usize;
/// Ore veins: each world-aligned cell of this size may hold one blob.
const ORE_CELL: i32 = 6;
/// Crystal clusters: each cell may hold one cluster on its cave surfaces.
const CRYSTAL_CELL: i32 = 12;

pub(crate) fn hash3(seed: u64, x: i32, y: i32, z: i32) -> u64 {
    splitmix64(hash2(seed, x, z) ^ (y as u32 as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

pub struct Generator {
    seed: u64,
    caves: Caves,
    islands: Islands,
}

impl Generator {
    pub fn new(seed: u64) -> Self {
        Self { seed, caves: Caves::new(seed), islands: Islands::new(seed) }
    }

    /// Where everything is.
    pub fn islands(&self) -> &Islands {
        &self.islands
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    /// Highest y any generated block that stops light can occupy in a column.
    pub fn column_max_y(&self, col: ColumnPos) -> i32 {
        self.islands.column_max_y(col)
    }

    pub fn generate(&self, pos: ChunkPos) -> BlockStorage {
        if pos.origin().y >= UPPER_LAYER_Y { self.islands.generate(pos, &self.caves) } else { self.islands.generate_stony(pos) }
    }

    /// Where a new player wakes: on grass, beside the home island's river.
    pub fn find_spawn(&self) -> DVec3 {
        self.islands.find_spawn(|x, top, z| self.solid_top(x, top, z))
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

/// Tunnels and chambers, as noise sampled on a lattice.
pub(crate) struct Caves {
    seed: u64,
    tunnel_a: Simplex,
    tunnel_b: Simplex,
    chamber: Simplex,
}

impl Caves {
    fn new(seed: u64) -> Self {
        let s = |k: u64| Simplex::new(splitmix64(seed ^ splitmix64(k)));
        Self { seed, tunnel_a: s(8), tunnel_b: s(9), chamber: s(10) }
    }

    fn lattice_value(&self, which: usize, x: i32, y: i32, z: i32) -> f64 {
        let (x, y, z) = ((x * CAVE_STEP) as f64, (y * CAVE_STEP) as f64, (z * CAVE_STEP) as f64);
        match which {
            0 => self.tunnel_a.noise3(x / 52.0, y / 34.0, z / 52.0),
            1 => self.tunnel_b.noise3(x / 52.0, y / 34.0, z / 52.0),
            _ => self.chamber.noise3(x / 80.0, y / 44.0, z / 80.0),
        }
    }

    /// Whether noise values `depth` blocks down make a hole.
    #[inline]
    fn open((a, b, c): (f64, f64, f64), depth: i32) -> bool {
        let tunnel_width = 0.011 + 0.006 * smoothstep(0.0, 60.0, depth as f64);
        a * a + b * b < tunnel_width || depth > 22 && c > 0.56
    }

    fn lattice(&self, origin: IVec3) -> CaveLattice {
        let g = origin / CAVE_STEP;
        let mut v = [[0.0f64; LATTICE * LATTICE * LATTICE]; 3];
        for (w, values) in v.iter_mut().enumerate() {
            for z in 0..LATTICE as i32 {
                for y in 0..LATTICE as i32 {
                    for x in 0..LATTICE as i32 {
                        values[CaveLattice::idx(x, y, z)] =
                            self.lattice_value(w, g.x + x, g.y + y, g.z + z);
                    }
                }
            }
        }
        CaveLattice { v }
    }

    /// Veins: a blob around a random point in some cells. Each voxel only
    /// consults its own cell, so veins are seamless across chunks. `iron`
    /// says how rich in iron the ground is at a block, if any.
    fn place_ores(&self, blocks: &mut [BlockId], origin: IVec3, iron: impl Fn(IVec3) -> f64) {
        for (i, b) in blocks.iter_mut().enumerate() {
            if *b != STONE {
                continue;
            }
            let p = origin + IVec3::from(oc_core::local_xyz(i));
            let cell = p.div_euclid(IVec3::splat(ORE_CELL));
            let h = hash3(self.seed ^ 0xC0A1, cell.x, cell.y, cell.z);
            let share = unit(h);
            let ore = if share < 0.17 {
                COAL_ORE
            } else if share > 0.75 && 1.0 - share < iron(p) {
                IRON_ORE
            } else {
                continue;
            };
            let k = splitmix64(h);
            let c = cell * ORE_CELL + IVec3::new(1 + (k >> 8 & 0xFFFF) as i32 % 4, 1 + (k >> 16 & 0xFFFF) as i32 % 4, 1 + (k >> 24 & 0xFFFF) as i32 % 4);
            let r2 = 1.2 + unit(splitmix64(k)) * 1.6;
            let jitter = unit(hash3(self.seed ^ 0xC0A2, p.x, p.y, p.z)) * 0.9;
            if (p - c).as_dvec3().length_squared() + jitter <= r2 {
                *b = ore;
            }
        }
    }

    /// Glowing crystal clusters on the walls, floors and ceilings of deep
    /// caves. Exposure is judged inside the chunk, so the result depends only
    /// on the chunk itself.
    fn place_crystals(&self, blocks: &mut [BlockId], origin: IVec3, top: i32) {
        let n = CHUNK_SIZE;
        let mut exposed = Vec::new();
        for (i, b) in blocks.iter().enumerate() {
            if *b != STONE {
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
            if p.y > top {
                continue;
            }
            let cell = p.div_euclid(IVec3::splat(CRYSTAL_CELL));
            let h = hash3(self.seed ^ 0xC7A5, cell.x, cell.y, cell.z);
            // Deeper caves glow more often.
            let chance = (0.03 + (top - p.y) as f64 * 0.001).min(0.1);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generation_is_deterministic() {
        let (a, b) = (Generator::new(1234), Generator::new(1234));
        for pos in [ChunkPos::new(0, 31, 0), ChunkPos::new(-3, 0, 7), ChunkPos::new(20, 30, -11), ChunkPos::new(1, 29, 2)] {
            assert_eq!(a.generate(pos), b.generate(pos));
        }
    }

    #[test]
    fn ground_below_is_solid_and_the_air_between_is_empty() {
        let g = Generator::new(5);
        assert_eq!(g.generate(ChunkPos::new(0, 18, 0)), BlockStorage::Uniform(AIR));
        assert_eq!(g.generate(ChunkPos::new(0, 60, 0)), BlockStorage::Uniform(AIR));
        assert_eq!(g.generate(ChunkPos::new(0, -20, 0)), BlockStorage::Uniform(DEEPSTONE));
    }
}
