//! The land seen from beyond the loaded chunks: a coarse mesh of the islands
//! around you and of the stony ground far below, made on a thread of its own
//! and remade as you travel.

use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};

use bytemuck::{Pod, Zeroable};
use glam::{DVec2, DVec3, IVec2, Vec3};
use oc_worldgen::islands::{ISLAND_Y, Islands, Isle};
use rustc_hash::FxHashMap;

use crate::guide::{Mark, Place};

/// How far off land is made. The haze has taken it by then.
const RANGE: f64 = 1500.0;
/// Beyond this, islands are made of bigger cells.
const NEAR: f64 = 650.0;
/// How far you go before the land is made anew.
const STEP: f64 = 160.0;
/// Blocks per cell of the ground below.
const GROUND_CELL: i32 = 30;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct FarVertex {
    /// Relative to [`FarLand::origin`].
    pub pos: [f32; 3],
    pub normal: [i8; 4],
    pub color: [u8; 4],
}

/// Water falling a long way.
#[derive(Clone, Copy, Debug)]
pub struct FarFall {
    /// Middle of the lip, relative like the vertices.
    pub top: Vec3,
    pub half_width: f32,
}

/// An island in the distance.
#[derive(Clone, Copy, Debug)]
pub struct FarIsle {
    pub middle: DVec3,
    pub radius: f64,
}

#[derive(Debug, Default)]
pub struct FarLand {
    /// Goes up with every remaking.
    pub version: u64,
    pub origin: DVec3,
    pub vertices: Vec<FarVertex>,
    pub indices: Vec<u32>,
    pub falls: Vec<FarFall>,
    pub isles: Vec<FarIsle>,
    /// The landmarks of the first island.
    pub marks: Vec<Mark>,
}

const GRASS: [u8; 3] = [109, 144, 72];
const FOREST: [u8; 3] = [72, 108, 58];
const EARTH: [u8; 3] = [115, 89, 65];
const ROCK: [u8; 3] = [122, 122, 128];
const WATER: [u8; 3] = [70, 120, 190];
const DRY: [[u8; 3]; 3] = [[132, 119, 103], [148, 135, 118], [163, 150, 132]];

/// Keeps the far land made around wherever you are.
pub struct FarWatch {
    ask: Sender<DVec2>,
    made: Receiver<FarLand>,
    asked: Option<DVec2>,
    land: Option<Arc<FarLand>>,
}

impl FarWatch {
    pub fn new(seed: u64) -> Self {
        let (ask, asks) = channel::<DVec2>();
        let (give, made) = channel();
        std::thread::spawn(move || {
            let mut maker = Maker::new(seed);
            while let Ok(mut at) = asks.recv() {
                // Only where you are now matters.
                while let Ok(newer) = asks.try_recv() {
                    at = newer;
                }
                if give.send(maker.make(at)).is_err() {
                    break;
                }
            }
        });
        Self { ask, made, asked: None, land: None }
    }

    pub fn update(&mut self, pos: DVec3) {
        let here = DVec2::new(pos.x, pos.z);
        if self.asked.is_none_or(|a| a.distance(here) > STEP) {
            self.asked = Some(here);
            // The thread only ends with us.
            let _ = self.ask.send(here);
        }
        while let Ok(land) = self.made.try_recv() {
            self.land = Some(Arc::new(land));
        }
    }

    pub fn land(&self) -> Option<&Arc<FarLand>> {
        self.land.as_ref()
    }
}

/// Coarse surfaces, positioned in the world.
#[derive(Default)]
struct Mesh {
    quads: Vec<([DVec3; 4], [i8; 4], [u8; 4])>,
}

impl Mesh {
    fn quad(&mut self, corners: [DVec3; 4], normal: [i8; 4], rgb: [u8; 3], k: f32) {
        let c = rgb.map(|c| (c as f32 * k).min(255.0) as u8);
        self.quads.push((corners, normal, [c[0], c[1], c[2], 255]));
    }
}

struct Maker {
    islands: Islands,
    version: u64,
    /// Islands already made, by id and cell size.
    made: FxHashMap<(u64, i32), Arc<Mesh>>,
    ground: FxHashMap<IVec2, f64>,
}

impl Maker {
    fn new(seed: u64) -> Self {
        Self { islands: Islands::new(seed), version: 0, made: FxHashMap::default(), ground: FxHashMap::default() }
    }

    fn make(&mut self, at: DVec2) -> FarLand {
        self.version += 1;
        let origin = DVec3::new(at.x.round(), ISLAND_Y as f64, at.y.round());
        let mut out = FarLand { version: self.version, origin, ..Default::default() };
        let isles = self.islands.isles_in(at - RANGE, at + RANGE);
        let mut kept = FxHashMap::default();
        for isle in &isles {
            let away = isle.center.distance(at) - isle.radius;
            if away > RANGE {
                continue;
            }
            let cell = if away < NEAR { 8 } else { 16 };
            let key = (isle.id, cell);
            let mesh = self.made.remove(&key).unwrap_or_else(|| Arc::new(isle_mesh(&self.islands, isle, cell)));
            append(&mut out, &mesh);
            kept.insert(key, mesh);
            out.falls.extend(
                self.islands.falls(isle).map(|(c, w)| FarFall { top: (c - origin).as_vec3(), half_width: w as f32 }),
            );
            out.isles.push(FarIsle { middle: DVec3::new(isle.center.x, isle.base as f64, isle.center.y), radius: isle.radius });
        }
        self.made = kept;
        let ground = self.ground_mesh(at);
        append(&mut out, &ground);
        let l = &self.islands.layout;
        out.marks = [(Place::Mill, l.mill), (Place::Orchard, l.orchard), (Place::Lighthouse, l.lighthouse)]
            .map(|(place, at)| Mark { place, pos: at.as_dvec3() + 0.5 })
            .to_vec();
        out.marks.push(Mark { place: Place::Home, pos: DVec3::new(0.0, ISLAND_Y as f64, 0.0) });
        out
    }

    /// The stony ground, a little under the real one, which wins wherever
    /// it's loaded.
    fn ground_mesh(&mut self, at: DVec2) -> Mesh {
        let mid = (at / GROUND_CELL as f64).floor().as_ivec2();
        let n = (RANGE / GROUND_CELL as f64) as i32;
        let far = |c: &IVec2| (*c - mid).abs().max_element() > n + 1;
        self.ground.retain(|c, _| !far(c));
        let mut mesh = Mesh::default();
        for j in -n..=n {
            for i in -n..=n {
                if i * i + j * j > n * n {
                    continue;
                }
                let c = mid + IVec2::new(i, j);
                let mut corner = |dx: i32, dz: i32| {
                    let c = c + IVec2::new(dx, dz);
                    let (x, z) = (c.x * GROUND_CELL, c.y * GROUND_CELL);
                    let y = *self.ground.entry(c).or_insert_with(|| self.islands.stony_height(x, z) as f64 - 4.0);
                    DVec3::new(x as f64, y, z as f64)
                };
                let quad = [corner(0, 0), corner(0, 1), corner(1, 1), corner(1, 0)];
                let up = (quad[2] - quad[0]).cross(quad[3] - quad[1]).normalize();
                let normal = [(up.x * 127.0) as i8, (up.y * 127.0) as i8, (up.z * 127.0) as i8, 0];
                let bed = (quad[0].y / 9.0).round() as i32;
                mesh.quad(quad, normal, DRY[bed.rem_euclid(3) as usize], 0.92 + speckle(c.x, c.y) * 0.16);
            }
        }
        mesh
    }
}

fn append(out: &mut FarLand, mesh: &Mesh) {
    for (corners, normal, color) in &mesh.quads {
        let base = out.vertices.len() as u32;
        out.vertices.extend(corners.map(|c| FarVertex { pos: (c - out.origin).as_vec3().to_array(), normal: *normal, color: *color }));
        out.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    }
}

fn speckle(x: i32, z: i32) -> f32 {
    let h = (x.wrapping_mul(374_761_393) ^ z.wrapping_mul(668_265_263)) as u32;
    ((h ^ (h >> 13)).wrapping_mul(1_274_126_177) >> 24) as f32 / 255.0
}

/// An island's top, underside and edges.
fn isle_mesh(islands: &Islands, isle: &Isle, cell: i32) -> Mesh {
    let mut out = Mesh::default();
    let size = cell as f64;
    let mid = (isle.center / size).floor().as_ivec2();
    let n = ((isle.radius * 1.36 + 6.0) / size).ceil() as i32;
    let side = (2 * n + 1) as usize;
    let middle = |i: i32, j: i32| (DVec2::new((mid.x + i) as f64, (mid.y + j) as f64) + 0.5) * size;
    let cells: Vec<Option<(i32, i32, bool)>> = (0..side * side)
        .map(|k| {
            let p = middle((k % side) as i32 - n, (k / side) as i32 - n);
            islands.outline(isle, p.x, p.y)
        })
        .collect();
    let at = |i: i32, j: i32| if i.abs() > n || j.abs() > n { None } else { cells[(j + n) as usize * side + (i + n) as usize] };
    for j in -n..=n {
        for i in -n..=n {
            let Some((top, bottom, wet)) = at(i, j) else { continue };
            let p = middle(i, j);
            let (x0, z0, x1, z1) = (p.x - size / 2.0, p.y - size / 2.0, p.x + size / 2.0, p.y + size / 2.0);
            // A little inside the real ground, which wins wherever it's loaded.
            let (t, b) = (top as f64 - 2.0, (bottom as f64 + 3.0).min(top as f64 - 3.0));
            let speck = 0.88 + speckle(mid.x + i, mid.y + j) * 0.12;
            let green = islands.greenery(isle, p.x, p.y) as f32;
            let tint = if wet { WATER } else { std::array::from_fn(|k| (GRASS[k] as f32 + (FOREST[k] as f32 - GRASS[k] as f32) * green) as u8) };
            let v = DVec3::new;
            out.quad([v(x0, t, z0), v(x0, t, z1), v(x1, t, z1), v(x1, t, z0)], [0, 127, 0, 0], tint, speck);
            out.quad([v(x0, b, z0), v(x1, b, z0), v(x1, b, z1), v(x0, b, z1)], [0, -127, 0, 0], ROCK, speck);
            let sides = [
                ((1, 0), [v(x1, 0.0, z1), v(x1, 0.0, z0)], [127i8, 0, 0, 0]),
                ((-1, 0), [v(x0, 0.0, z0), v(x0, 0.0, z1)], [-127, 0, 0, 0]),
                ((0, 1), [v(x0, 0.0, z1), v(x1, 0.0, z1)], [0, 0, 127, 0]),
                ((0, -1), [v(x1, 0.0, z0), v(x0, 0.0, z0)], [0, 0, -127, 0]),
            ];
            for ((di, dj), [a, c], normal) in sides {
                // The parts of this cell's side its neighbour doesn't cover.
                let mut strip = |lo: f64, hi: f64| {
                    if hi - lo < 0.5 {
                        return;
                    }
                    let soil = (t - 6.0).clamp(lo, hi);
                    for (l, u, rgb) in [(lo, soil, ROCK), (soil, hi, EARTH)] {
                        if u - l > 0.01 {
                            out.quad([a.with_y(l), c.with_y(l), c.with_y(u), a.with_y(u)], normal, rgb, speck);
                        }
                    }
                };
                match at(i + di, j + dj) {
                    None => strip(b, t),
                    Some((nt, nb, _)) => {
                        strip((nt as f64 - 2.0).max(b), t);
                        strip(b, (nb as f64 + 3.0).min(t));
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn far_land_is_modest_and_follows_you() {
        let mut maker = Maker::new(7);
        let near = maker.make(DVec2::ZERO);
        assert!(near.isles.len() > 5, "{} islands", near.isles.len());
        assert!(!near.falls.is_empty());
        assert!(near.vertices.len() < 1_500_000, "{} vertices", near.vertices.len());
        let away = maker.make(DVec2::new(3000.0, 0.0));
        assert!(away.version > near.version);
        assert!(away.isles.iter().all(|i| i.middle.x > 1000.0));
        // Ground below, everywhere.
        assert!(away.vertices.iter().any(|v| v.pos[1] < -700.0 && v.pos[0] < -1000.0));
    }
}
