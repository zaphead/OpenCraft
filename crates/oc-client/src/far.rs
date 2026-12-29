//! The island seen from beyond the loaded chunks: a coarse mesh of its top,
//! underside and edges, built once per world from the generator. (Nobody is
//! told about the edge; but from the sea it hangs overhead.)

use bytemuck::{Pod, Zeroable};
use glam::Vec3;
use oc_server::{Places, places};

use crate::guide::{Mark, Place};

/// Blocks per cell.
const CELL: i32 = 8;

#[repr(C)]
#[derive(Clone, Copy, Debug, Pod, Zeroable)]
pub struct FarVertex {
    /// Relative to (0, [`places::MEADOW_Y`], 0).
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

#[derive(Debug, Default)]
pub struct FarIsland {
    pub vertices: Vec<FarVertex>,
    pub indices: Vec<u32>,
    pub falls: Vec<FarFall>,
    pub marks: Vec<Mark>,
}

const GRASS: [u8; 3] = [109, 144, 72];
const FOREST: [u8; 3] = [72, 108, 58];
const EARTH: [u8; 3] = [115, 89, 65];
const ROCK: [u8; 3] = [122, 122, 128];
const WATER: [u8; 3] = [70, 120, 190];

pub fn build(seed: u64) -> FarIsland {
    let p = Places::new(seed);
    let n = (places::ISLAND_RADIUS as i32 + 24) / CELL;
    let side = (2 * n + 1) as usize;
    let mut cells = vec![None; side * side];
    for j in -n..=n {
        for i in -n..=n {
            let (x, z) = (i * CELL + CELL / 2, j * CELL + CELL / 2);
            cells[((j + n) as usize) * side + (i + n) as usize] = p.outline(x, z);
        }
    }
    let at = |i: i32, j: i32| {
        if i < -n || j < -n || i > n || j > n { None } else { cells[((j + n) as usize) * side + (i + n) as usize] }
    };
    let mut out = FarIsland::default();
    let y0 = places::MEADOW_Y;
    let mut quad = |c: [Vec3; 4], normal: [i8; 4], rgb: [u8; 3], k: f32| {
        let base = out.vertices.len() as u32;
        let color = [(rgb[0] as f32 * k) as u8, (rgb[1] as f32 * k) as u8, (rgb[2] as f32 * k) as u8, 255];
        out.vertices.extend(c.map(|v| FarVertex { pos: v.to_array(), normal, color }));
        out.indices.extend([0, 1, 2, 0, 2, 3].map(|i| base + i));
    };
    for j in -n..=n {
        for i in -n..=n {
            let Some((top, bottom)) = at(i, j) else { continue };
            let (x0, z0) = ((i * CELL) as f32, (j * CELL) as f32);
            let (x1, z1) = (x0 + CELL as f32, z0 + CELL as f32);
            // A little inside the real ground, which wins wherever it's loaded.
            let (t, b) = ((top - 2 - y0) as f32, (bottom + 3 - y0) as f32);
            let h = (i.wrapping_mul(374_761_393) ^ j.wrapping_mul(668_265_263)) as u32;
            let speck = 0.9 + ((h ^ (h >> 13)).wrapping_mul(1_274_126_177) >> 24) as f32 / 255.0 * 0.2;
            let (x, z) = (i * CELL + CELL / 2, j * CELL + CELL / 2);
            let wet = p.land_height(x, z) < top;
            let tint = if wet {
                WATER
            } else if speck > 1.0 {
                FOREST
            } else {
                GRASS
            };
            quad([Vec3::new(x0, t, z0), Vec3::new(x0, t, z1), Vec3::new(x1, t, z1), Vec3::new(x1, t, z0)], [0, 127, 0, 0], tint, speck.min(1.0));
            quad([Vec3::new(x0, b, z0), Vec3::new(x1, b, z0), Vec3::new(x1, b, z1), Vec3::new(x0, b, z1)], [0, -127, 0, 0], ROCK, speck.min(1.0));
            let sides = [
                ((1, 0), [Vec3::new(x1, 0.0, z1), Vec3::new(x1, 0.0, z0)], [127i8, 0, 0, 0]),
                ((-1, 0), [Vec3::new(x0, 0.0, z0), Vec3::new(x0, 0.0, z1)], [-127, 0, 0, 0]),
                ((0, 1), [Vec3::new(x0, 0.0, z1), Vec3::new(x1, 0.0, z1)], [0, 0, 127, 0]),
                ((0, -1), [Vec3::new(x1, 0.0, z0), Vec3::new(x0, 0.0, z0)], [0, 0, -127, 0]),
            ];
            for ((di, dj), [a, c], normal) in sides {
                // The parts of this cell's side its neighbour doesn't cover.
                let mut strip = |lo: f32, hi: f32| {
                    if hi - lo < 0.5 {
                        return;
                    }
                    let soil = (t - 6.0).clamp(lo, hi);
                    for (l, u, rgb) in [(lo, soil, ROCK), (soil, hi, EARTH)] {
                        if u - l > 0.01 {
                            quad([a.with_y(l), c.with_y(l), c.with_y(u), a.with_y(u)], normal, rgb, speck.min(1.0));
                        }
                    }
                };
                match at(i + di, j + dj) {
                    None => strip(b, t),
                    Some((nt, nb)) => {
                        strip(((nt - 2 - y0) as f32).max(b), t);
                        strip(b, ((nb + 3 - y0) as f32).min(t));
                    }
                }
            }
        }
    }
    out.falls = p
        .falls()
        .map(|(c, w)| FarFall { top: Vec3::new(c.x as f32, (c.y - y0 as f64) as f32, c.z as f32), half_width: w as f32 })
        .collect();
    let l = &p.layout;
    out.marks = [
        (Place::Mill, l.mill),
        (Place::Orchard, l.orchard),
        (Place::Dam, l.dam),
        (Place::Lighthouse, l.lighthouse),
        (Place::Lift, l.tower.with_y(l.shaft_top)),
        (Place::Tower, l.tower),
        (Place::Beach, p.beach()),
        (Place::Falls, l.falls),
        (Place::Drain, l.drain),
    ]
    .map(|(place, at)| Mark { place, pos: at.as_dvec3() + 0.5 })
    .to_vec();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_far_island_is_modest_and_has_its_falls() {
        let far = build(7);
        assert!(!far.falls.is_empty());
        assert!(far.vertices.len() < 120_000, "{} vertices", far.vertices.len());
        let r = far.vertices.iter().map(|v| Vec3::from(v.pos).with_y(0.0).length()).fold(0.0, f32::max);
        assert!((300.0..400.0).contains(&r), "reaches {r}");
    }
}
