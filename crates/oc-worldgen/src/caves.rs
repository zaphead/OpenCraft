//! What's hollow under the ground. Thin tunnels run everywhere and join
//! everything up; past that, each kind of country is hollowed out in a way of
//! its own. Tunnels are noise sampled on a world-aligned lattice, so that they
//! line up from chunk to chunk.

use glam::{DVec2, DVec3, IVec3};
use oc_core::blocks::*;
use oc_core::{BlockId, CHUNK_SIZE, local_index};

use crate::biome::Kind;
use crate::hash3;
use crate::noise::{Simplex, lerp, smoothstep, splitmix64, unit};

const STEP: i32 = 4;
const SIDE: usize = (CHUNK_SIZE / STEP + 1) as usize;
/// Ore veins: each world-aligned cell of this size may hold one blob.
const ORE_CELL: i32 = 6;
/// Crystal clusters: each cell may hold one cluster on its cave surfaces.
const CRYSTAL_CELL: i32 = 12;
/// One storey of the galleries under the amber woods.
const STOREY: i32 = 12;
/// Sides of the cells that hold one bubble under the toadstools, and one
/// geode under the crystals.
const BUBBLE_CELL: i32 = 27;
const GEODE_CELL: i32 = 40;

pub(crate) struct Caves {
    seed: u64,
    tunnel_a: Simplex,
    tunnel_b: Simplex,
    chamber: Simplex,
}

/// The fields of noise caves are cut from.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    TunnelA,
    TunnelB,
    Chamber,
    Sheet,
    TubeA,
    TubeB,
    Pocket,
}

const FIELDS: usize = 7;

fn fields(kind: Kind) -> &'static [Field] {
    use Field::*;
    match kind {
        Kind::Meadow | Kind::Plains | Kind::Hills | Kind::Sands => &[TunnelA, TunnelB, Chamber],
        Kind::Wildwood => &[TunnelA, TunnelB, Sheet],
        Kind::Frostpeaks => &[TunnelA, TunnelB, TubeA, TubeB],
        Kind::Cloud => &[Pocket],
        _ => &[TunnelA, TunnelB],
    }
}

/// What a place in the rock turns out to be.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hole {
    Rock,
    Open,
    /// The skin of a hollow, where it has one.
    Lined(BlockId),
}

/// What's the same all down one column.
pub(crate) struct Shaft {
    kind: Kind,
    own: f64,
    cracks: [f64; 2],
    storeys: Vec<f64>,
}

/// A hollow, round or drawn out into a passage.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Hollow {
    pub from: DVec3,
    pub to: DVec3,
    pub r: f64,
    /// Lined with crystal.
    pub geode: bool,
}

impl Hollow {
    /// How far a point is from the middle of it.
    pub fn off(&self, p: DVec3) -> f64 {
        let along = self.to - self.from;
        let t = if along == DVec3::ZERO { 0.0 } else { ((p - self.from).dot(along) / along.length_squared()).clamp(0.0, 1.0) };
        p.distance(self.from + along * t)
    }
}

impl Caves {
    pub fn new(seed: u64) -> Self {
        let s = |k: u64| Simplex::new(splitmix64(seed ^ splitmix64(k)));
        Self { seed, tunnel_a: s(8), tunnel_b: s(9), chamber: s(10) }
    }

    fn value(&self, field: Field, p: IVec3) -> f64 {
        let (x, y, z) = (p.x as f64, p.y as f64, p.z as f64);
        match field {
            Field::TunnelA => self.tunnel_a.noise3(x / 52.0, y / 34.0, z / 52.0),
            Field::TunnelB => self.tunnel_b.noise3(x / 52.0, y / 34.0, z / 52.0),
            Field::Chamber => self.chamber.noise3(x / 80.0, y / 44.0, z / 80.0),
            Field::Sheet => self.chamber.noise3(x / 62.0 + 40.0, y / 21.0, z / 62.0),
            Field::TubeA => self.tunnel_a.noise3(x / 88.0 + 70.0, y / 62.0, z / 88.0),
            Field::TubeB => self.tunnel_b.noise3(x / 88.0 + 70.0, y / 62.0, z / 88.0),
            Field::Pocket => self.chamber.noise3(x / 42.0, y / 24.0, z / 42.0 + 90.0),
        }
    }

    /// The noise a chunk's caves need, for the kinds of country in it.
    pub fn lattice(&self, origin: IVec3, kinds: &[Kind]) -> Lattice {
        use Field::*;
        let mut v = std::array::from_fn(|_| Vec::new());
        for f in [TunnelA, TunnelB, Chamber, Sheet, TubeA, TubeB, Pocket] {
            if kinds.iter().any(|k| fields(*k).contains(&f)) {
                let n = SIDE as i32;
                v[f as usize] = (0..n * n * n).map(|i| self.value(f, origin + IVec3::new(i % n, i / n % n, i / (n * n)) * STEP)).collect();
            }
        }
        Lattice { v }
    }

    /// What a column needs worked out once; `crack` is how far off the
    /// nearest edge of a crystal pillar is, if it's a cracked one.
    pub fn shaft(&self, kind: Kind, own: f64, x: i32, z: i32, crack: Option<f64>, origin_y: i32) -> Shaft {
        let (fx, fz) = (x as f64, z as f64);
        let cracks = match kind {
            // Two families of slots, one across the other.
            Kind::Mesa => [
                self.tunnel_a.noise2(fx / 95.0, fz / 60.0).abs(),
                self.tunnel_b.noise2(fx / 66.0, fz / 130.0 + 50.0).abs(),
            ],
            Kind::Crystal => [crack.unwrap_or(f64::MAX), f64::MAX],
            _ => [f64::MAX; 2],
        };
        let storeys = if kind == Kind::Amberwood {
            (origin_y.div_euclid(STOREY)..=(origin_y + CHUNK_SIZE).div_euclid(STOREY)).map(|n| self.chamber.noise3(fx / 47.0, n as f64 * 7.3, fz / 47.0)).collect()
        } else {
            Vec::new()
        };
        Shaft { kind, own, cracks, storeys }
    }

    /// Whether there's a hole `depth` blocks down.
    #[inline]
    pub fn hole(&self, l: &Lattice, s: &Shaft, lp: IVec3, y: i32, depth: i32, origin_y: i32) -> Hole {
        let deep = depth as f64;
        if s.kind == Kind::Cloud {
            return if l.at(Field::Pocket, lp) > 0.5 { Hole::Open } else { Hole::Rock };
        }
        let (a, b) = (l.at(Field::TunnelA, lp), l.at(Field::TunnelB, lp));
        let torn = matches!(s.kind, Kind::Plains | Kind::Hills | Kind::Sands);
        let mut width = if torn { 0.016 + 0.01 * smoothstep(0.0, 50.0, deep) } else { 0.011 + 0.006 * smoothstep(0.0, 60.0, deep) };
        if !torn && s.kind != Kind::Meadow {
            // Passages between bigger things.
            width *= 1.0 - 0.45 * s.own;
        }
        if a * a + b * b < width {
            return Hole::Open;
        }
        let open = match s.kind {
            Kind::Meadow => deep > 22.0 && l.at(Field::Chamber, lp) > 0.56,
            Kind::Plains | Kind::Hills | Kind::Sands => deep > 16.0 && l.at(Field::Chamber, lp) > 0.5,
            // Low, wide warrens that wind up and down, propped by pillars.
            Kind::Wildwood => deep > 9.0 && l.at(Field::Sheet, lp).abs() < 0.13 * s.own && a > -0.22,
            // Galleries one above another, each with a level floor.
            Kind::Amberwood => {
                let n = s.storeys[(y.div_euclid(STOREY) - origin_y.div_euclid(STOREY)) as usize];
                let tall = ((n - 0.22) * 42.0 * s.own).min(8.0);
                deep > 8.0 && tall >= 2.0 && (y.rem_euclid(STOREY) as f64) < tall
            }
            // Slots as tall as a tower and no wider than a cart.
            Kind::Mesa => {
                let tall = smoothstep(5.0, 13.0, deep) * (1.0 - smoothstep(44.0, 62.0, deep));
                s.cracks[0] < 0.062 * tall * s.own || s.cracks[1] < 0.05 * tall * s.own * smoothstep(12.0, 20.0, deep)
            }
            // Smooth pipes bored through old ice.
            Kind::Frostpeaks => {
                let (c, d) = (l.at(Field::TubeA, lp), l.at(Field::TubeB, lp));
                let v = c * c + d * d;
                if v >= 0.024 * s.own && v < 0.041 * s.own && deep > 5.0 {
                    return Hole::Lined(ICE);
                }
                v < 0.024 * s.own && deep > 5.0
            }
            Kind::Crystal => deep > 9.0 && s.cracks[0] < 1.7 * s.own,
            Kind::Toadstool | Kind::Cloud => false,
        };
        if open { Hole::Open } else { Hole::Rock }
    }

    /// The bubbles, passages and geodes that reach into a box.
    pub fn hollows(&self, kind: Kind, lo: IVec3, hi: IVec3) -> Vec<Hollow> {
        let size = match kind {
            Kind::Toadstool => BUBBLE_CELL,
            Kind::Crystal => GEODE_CELL,
            _ => return Vec::new(),
        };
        let node = |c: IVec3| {
            let k = hash3(self.seed ^ 0xB0B ^ size as u64, c.x, c.y, c.z);
            let u = |i: u64| unit(splitmix64(k ^ splitmix64(i)));
            let at = (c.as_dvec3() + 0.24 + DVec3::new(u(1), u(2), u(3)) * 0.52) * size as f64;
            let r = if kind == Kind::Crystal { 5.0 + 7.5 * u(4) } else { 4.5 + 7.0 * u(4) * u(4) };
            (at, r, u(5), u(6))
        };
        let mut out = Vec::new();
        let (a, b) = (lo.div_euclid(IVec3::splat(size)) - 1, hi.div_euclid(IVec3::splat(size)) + 1);
        for z in a.z..=b.z {
            for y in a.y..=b.y {
                for x in a.x..=b.x {
                    let c = IVec3::new(x, y, z);
                    let (at, r, there, way) = node(c);
                    if kind == Kind::Crystal {
                        if there < 0.5 {
                            out.push(Hollow { from: at, to: at, r, geode: true });
                        }
                        continue;
                    }
                    out.push(Hollow { from: at, to: at, r, geode: false });
                    // Each leads on to one or two of the next.
                    for (i, d) in [IVec3::X, IVec3::Z, IVec3::Y].into_iter().enumerate() {
                        if (way * 3.0) as usize != i {
                            out.push(Hollow { from: at, to: node(c + d).0, r: 1.9, geode: false });
                        }
                    }
                }
            }
        }
        let (lo, hi) = (lo.as_dvec3(), hi.as_dvec3() + 1.0);
        out.retain(|h| (h.from.min(h.to) - h.r - 2.0).cmple(hi).all() && (h.from.max(h.to) + h.r + 2.0).cmpge(lo).all());
        out
    }

    /// Coal: a blob around a random point in some cells. Each voxel only
    /// consults its own cell, so blobs are seamless across chunks.
    pub fn place_coal(&self, blocks: &mut [BlockId], origin: IVec3) {
        for (i, b) in blocks.iter_mut().enumerate() {
            if *b != STONE {
                continue;
            }
            let p = origin + IVec3::from(oc_core::local_xyz(i));
            let cell = p.div_euclid(IVec3::splat(ORE_CELL));
            let h = hash3(self.seed ^ 0xC0A1, cell.x, cell.y, cell.z);
            if unit(h) >= 0.17 {
                continue;
            }
            let k = splitmix64(h);
            let c = cell * ORE_CELL + IVec3::new(1 + (k >> 8 & 0xFFFF) as i32 % 4, 1 + (k >> 16 & 0xFFFF) as i32 % 4, 1 + (k >> 24 & 0xFFFF) as i32 % 4);
            let r2 = 1.2 + unit(splitmix64(k)) * 1.6;
            let jitter = unit(hash3(self.seed ^ 0xC0A2, p.x, p.y, p.z)) * 0.9;
            if (p - c).as_dvec3().length_squared() + jitter <= r2 {
                *b = COAL_ORE;
            }
        }
    }

    /// Glowing crystal clusters on the walls, floors and ceilings of deep
    /// caves. Exposure is judged inside the chunk, so the result depends only
    /// on the chunk itself.
    pub fn place_crystals(&self, blocks: &mut [BlockId], origin: IVec3, top: i32) {
        let n = CHUNK_SIZE;
        let mut exposed = Vec::new();
        for (i, b) in blocks.iter().enumerate() {
            if !matches!(*b, STONE | ICE | RED_ROCK | OCHRE_ROCK) {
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

    /// Smooth noise over the floors of caves, for scattering things.
    pub fn drift(&self, p: DVec2, scale: f64, off: f64) -> f64 {
        self.chamber.noise2(p.x / scale + off, p.y / scale - off)
    }
}

pub(crate) struct Lattice {
    v: [Vec<f64>; FIELDS],
}

impl Lattice {
    #[inline]
    fn at(&self, field: Field, l: IVec3) -> f64 {
        let v = &self.v[field as usize];
        let g = l / STEP;
        let f = (l % STEP).as_dvec3() / STEP as f64;
        let i = g.x as usize + g.y as usize * SIDE + g.z as usize * SIDE * SIDE;
        let edge = |i: usize| lerp(v[i], v[i + 1], f.x);
        let face = |i: usize| lerp(edge(i), edge(i + SIDE), f.y);
        lerp(face(i), face(i + SIDE * SIDE), f.z)
    }
}
