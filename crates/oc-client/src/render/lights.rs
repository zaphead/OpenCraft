//! Point lights for traced torch shadows: every light-emitting block the
//! mesher found, gathered each frame into the nearest few around the camera.

use bytemuck::{Pod, Zeroable};
use glam::{DVec3, IVec3, Vec3};
use oc_core::{CHUNK_SIZE, ChunkPos};
use rustc_hash::FxHashMap;

use crate::mesher::{Emitter, unpack_emitter};

/// Matches `PointLight` in common.wgsl.
#[repr(C)]
#[derive(Copy, Clone, Debug, Default, Pod, Zeroable)]
pub struct PointLight {
    /// Position relative to the camera's floored block. w > 0: half size of
    /// a glowing box (cubes; rays aim at its nearest point, falloff starts
    /// at its surface); w < 0: flames spread over a box of half size -w
    /// (rays aim at its nearest point); 0: a single flame.
    pub pos: [f32; 4],
    /// Emission 0..15 per channel, w: reach in blocks; negative for lights
    /// without a flood-filled counterpart (the held light).
    pub color: [f32; 4],
    /// x: brightness, 1 but for the flicker of a flame.
    pub glow: [f32; 4],
}

#[derive(Default)]
pub struct Emitters {
    chunks: FxHashMap<ChunkPos, Vec<Emitter>>,
    // Scratch, kept between frames.
    cells: FxHashMap<(IVec3, ([u8; 3], bool)), Cell>,
    found: Vec<(f32, PointLight)>,
}

impl Emitters {
    pub fn set(&mut self, pos: ChunkPos, list: &[Emitter]) {
        if list.is_empty() {
            self.chunks.remove(&pos);
        } else {
            self.chunks.insert(pos, list.to_vec());
        }
    }

    pub fn remove(&mut self, pos: ChunkPos) {
        self.chunks.remove(&pos);
    }

    pub fn clear(&mut self) {
        self.chunks.clear();
    }

    pub fn count(&self) -> usize {
        self.chunks.values().map(Vec::len).sum()
    }

    /// The `max` lights nearest `cam` within `radius`, relative to
    /// `cam_floor`, nearest first. Returns how far from `cam` surfaces are
    /// sure to have all of their lights.
    ///
    /// Lights of one kind that share a 2³ cell of the world merge into one
    /// light spanning them: a wall of torches costs a handful of shadow rays
    /// instead of hundreds, and since merged lights combine like the flood
    /// fill (the brightest wins, they don't add up) it looks the same.
    ///
    /// Fires flicker; a lantern's glass keeps its flame steady.
    #[allow(clippy::too_many_arguments)]
    pub fn gather(&mut self, cam: DVec3, cam_floor: IVec3, radius: f32, max: usize, secs: f32, out: &mut Vec<PointLight>) -> f32 {
        out.clear();
        self.cells.clear();
        let reach_chunks = (radius / CHUNK_SIZE as f32).ceil() as i32 + 1;
        let cc = ChunkPos::from_block(cam.floor().as_ivec3()).0;
        let cam_rel = (cam - cam_floor.as_dvec3()).as_vec3();
        let r2 = radius * radius;
        for dz in -reach_chunks..=reach_chunks {
            for dy in -reach_chunks..=reach_chunks {
                for dx in -reach_chunks..=reach_chunks {
                    let pos = ChunkPos(cc + IVec3::new(dx, dy, dz));
                    let Some(list) = self.chunks.get(&pos) else { continue };
                    let origin = pos.origin();
                    for &e in list {
                        let (local, block) = unpack_emitter(e);
                        let world = origin + local;
                        let def = block.def();
                        let centre = (world - cam_floor).as_vec3() + def.shape.light_origin();
                        if (centre - cam_rel).length_squared() > r2 {
                            continue;
                        }
                        let cube = matches!(def.shape, oc_core::block::Shape::Cube);
                        // Wall torches of every facing merge with floor torches.
                        let kind = (def.emission, cube);
                        let cell = self.cells.entry((world.div_euclid(IVec3::splat(2)), kind)).or_insert(Cell {
                            lo: centre,
                            hi: centre,
                            emission: def.emission,
                            cube,
                        });
                        cell.lo = cell.lo.min(centre);
                        cell.hi = cell.hi.max(centre);
                    }
                }
            }
        }
        self.found.clear();
        for c in self.cells.values() {
            let centre = (c.lo + c.hi) * 0.5;
            let spread = ((c.hi - c.lo) * 0.5).max_element();
            // w > 0: a glowing cube, rays aim at the nearest point of the
            // box it spans; w < 0: flames spread over a box of half size
            // -w; 0: a single flame.
            let w = if c.cube { 0.5 + spread } else { -spread };
            let em = c.emission;
            let at = centre + cam_floor.rem_euclid(IVec3::splat(1024)).as_vec3();
            let phase = at.dot(Vec3::new(1.7, 2.9, 2.3));
            let reach = em.iter().copied().max().unwrap_or(0) as f32;
            let d2 = (centre - cam_rel).length_squared();
            self.found.push((d2, burning([centre.x, centre.y, centre.z, w], em, reach, secs, phase)));
        }
        let found = &mut self.found;
        let full = found.len() > max;
        if full {
            found.select_nth_unstable_by(max, |a, b| a.0.total_cmp(&b.0));
            found.truncate(max);
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(found.iter().map(|&(_, l)| l));
        // Any surface nearer than this misses none of its lights.
        if full { found.last().map_or(radius, |l| l.0.sqrt()) - MAX_REACH } else { radius - MAX_REACH }
    }
}

/// The furthest any light reaches, in blocks.
pub const MAX_REACH: f32 = 15.0;

/// Lights merged within one 2³ cell of the world.
struct Cell {
    lo: Vec3,
    hi: Vec3,
    emission: [u8; 3],
    cube: bool,
}

/// Whether this light is a naked flame, which flickers: far more red than
/// green, and more green than blue. Lanterns and crystals are steady.
fn burns(e: [u8; 3]) -> bool {
    e[0] >= e[1] + 4 && e[1] > e[2]
}

/// How bright a flame is this moment, around 1. Only its brightness flickers:
/// how far its light reaches stays put. `phase` tells flames apart. Mostly
/// slow swells: nothing here beats quickly enough to strobe.
fn flicker(secs: f32, phase: f32) -> f32 {
    let pace = 1.0 + 0.12 * (phase * 7.7).sin();
    let s = |speed: f32, p: f32| (secs * speed * pace + phase * p).sin();
    1.0 + 0.12 * (0.42 * s(4.7, 1.0) + 0.30 * s(9.1, 1.7) + 0.21 * s(15.7, 2.3) + 0.07 * s(22.0, 3.1))
}

/// A light at `pos` (see [`PointLight`]) as it burns this moment.
fn burning(pos: [f32; 4], emission: [u8; 3], reach: f32, secs: f32, phase: f32) -> PointLight {
    let [r, g, b] = emission.map(f32::from);
    let glow = if burns(emission) { flicker(secs, phase) } else { 1.0 };
    PointLight { pos, color: [r, g, b, reach], glow: [glow, 0.0, 0.0, 0.0] }
}

/// The light held in the player's hand, at `pos` relative to `cam_floor`.
pub fn held_light(pos: Vec3, emission: [u8; 3], secs: f32) -> PointLight {
    let reach = emission.iter().copied().max().unwrap_or(0) as f32;
    burning([pos.x, pos.y, pos.z, 0.0], emission, -reach, secs, 0.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesher::pack_emitter;
    use oc_core::blocks::{AZURE_CRYSTAL, FURNACE_LIT, JACK_LANTERN, LANTERN, ROSE_CRYSTAL, TORCH, VERDANT_CRYSTAL};

    #[test]
    fn gathers_nearest_within_radius() {
        let mut e = Emitters::default();
        e.set(ChunkPos(IVec3::ZERO), &[pack_emitter(1, 1, 1, TORCH), pack_emitter(20, 1, 1, JACK_LANTERN)]);
        e.set(ChunkPos(IVec3::new(5, 0, 0)), &[pack_emitter(0, 0, 0, TORCH)]);
        let mut out = Vec::new();
        let sure = e.gather(DVec3::new(0.5, 1.5, 0.5), IVec3::new(0, 1, 0), 40.0, 8, 0.0, &mut out);
        assert_eq!(sure, 40.0 - MAX_REACH);
        assert_eq!(out.len(), 2);
        // Torch first, at its flame (block centre-top) relative to cam_floor.
        assert!((out[0].pos[0] - 1.5).abs() < 1e-4 && out[0].pos[1] > 0.5 && out[0].pos[1] < 1.0);
        assert_eq!(out[0].color[3], 12.0);
        assert_eq!(out[1].pos[3], 0.5);
        let sure = e.gather(DVec3::new(0.5, 1.5, 0.5), IVec3::new(0, 1, 0), 40.0, 1, 0.0, &mut out);
        assert!(sure < 0.0, "a light had to be left out: {sure}");
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].pos[3], 0.0);
    }

    #[test]
    fn only_fires_flicker_gently_and_never_strobe() {
        for (b, fire) in [(TORCH, true), (FURNACE_LIT, true), (LANTERN, false), (JACK_LANTERN, true), (AZURE_CRYSTAL, false), (ROSE_CRYSTAL, false), (VERDANT_CRYSTAL, false)] {
            assert_eq!(burns(b.def().emission), fire, "{}", b.def().name);
        }
        for phase in [0.0, 1.3, 47.0, 2900.0] {
            let glow: Vec<f32> = (0..60 * 60).map(|i| flicker(i as f32 / 60.0, phase)).collect();
            assert!(glow.iter().all(|g| (0.88..=1.12).contains(g)));
            let mean = glow.iter().sum::<f32>() / glow.len() as f32;
            let spread = (glow.iter().map(|g| (g - mean).powi(2)).sum::<f32>() / glow.len() as f32).sqrt();
            assert!((mean - 1.0).abs() < 0.01 && (0.035..0.06).contains(&spread), "{phase}: {mean} {spread}");
            // Swings of a tenth that turn back, in a minute.
            let (mut turns, mut last, mut up) = (0, glow[0], true);
            for &g in &glow {
                if (up && g > last) || (!up && g < last) {
                    last = g;
                } else if (g - last).abs() > 0.1 {
                    (up, last, turns) = (!up, g, turns + 1);
                }
            }
            assert!((10..60 * 5).contains(&turns), "{phase}: {turns} turns in a minute");
        }
    }

    #[test]
    fn dense_lights_merge_per_cell() {
        let mut e = Emitters::default();
        // A 4x1x4 patch of torches: four 2x2 cells.
        let torches: Vec<_> = (0..4).flat_map(|x| (0..4).map(move |z| pack_emitter(x, 1, z, TORCH))).collect();
        // Two pumpkin lanterns side by side in one cell, and one torch beside them.
        let mut list = torches.clone();
        list.extend([pack_emitter(10, 1, 10, JACK_LANTERN), pack_emitter(11, 1, 10, JACK_LANTERN), pack_emitter(10, 1, 11, TORCH)]);
        e.set(ChunkPos(IVec3::ZERO), &list);
        let mut out = Vec::new();
        e.gather(DVec3::new(2.0, 2.0, 2.0), IVec3::ZERO, 40.0, 64, 0.0, &mut out);
        assert_eq!(out.len(), 4 + 2, "{out:?}");
        let flames: Vec<_> = out.iter().filter(|l| l.color[3] == 12.0 && l.pos[3] < 0.0).collect();
        assert_eq!(flames.len(), 4);
        // Each 2x2 group spans half a block either side of its centre.
        assert!(flames.iter().all(|l| (l.pos[3] + 0.5).abs() < 1e-5));
        let lamp = out.iter().find(|l| l.pos[3] > 0.0).unwrap();
        assert!((lamp.pos[0] - 11.0).abs() < 1e-5 && (lamp.pos[3] - 1.0).abs() < 1e-5, "{lamp:?}");
        // The lone torch stays a single flame.
        assert!(out.iter().any(|l| l.pos[3] == 0.0));
    }
}
