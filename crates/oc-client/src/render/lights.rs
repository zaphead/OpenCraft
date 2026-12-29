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
    /// `cam_floor`, nearest first.
    ///
    /// Lights of one kind that share a 2³ cell of the world merge into one
    /// light spanning them: a wall of torches costs a handful of shadow rays
    /// instead of hundreds, and since merged lights combine like the flood
    /// fill (the brightest wins, they don't add up) it looks the same.
    pub fn gather(&mut self, cam: DVec3, cam_floor: IVec3, radius: f32, max: usize, out: &mut Vec<PointLight>) {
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
            let reach = em.iter().copied().max().unwrap_or(0) as f32;
            let d2 = (centre - cam_rel).length_squared();
            self.found.push((
                d2,
                PointLight { pos: [centre.x, centre.y, centre.z, w], color: [em[0] as f32, em[1] as f32, em[2] as f32, reach] },
            ));
        }
        let found = &mut self.found;
        if found.len() > max {
            found.select_nth_unstable_by(max, |a, b| a.0.total_cmp(&b.0));
            found.truncate(max);
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(found.iter().map(|&(_, l)| l));
    }
}

/// Lights merged within one 2³ cell of the world.
struct Cell {
    lo: Vec3,
    hi: Vec3,
    emission: [u8; 3],
    cube: bool,
}

/// The light held in the player's hand, at `pos` relative to `cam_floor`.
pub fn held_light(pos: Vec3, emission: [u8; 3]) -> PointLight {
    let reach = emission.iter().copied().max().unwrap_or(0) as f32;
    PointLight {
        pos: [pos.x, pos.y, pos.z, 0.0],
        color: [emission[0] as f32, emission[1] as f32, emission[2] as f32, -reach],
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mesher::pack_emitter;
    use oc_core::blocks::{LAMP, TORCH};

    #[test]
    fn gathers_nearest_within_radius() {
        let mut e = Emitters::default();
        e.set(ChunkPos(IVec3::ZERO), &[pack_emitter(1, 1, 1, TORCH), pack_emitter(20, 1, 1, LAMP)]);
        e.set(ChunkPos(IVec3::new(5, 0, 0)), &[pack_emitter(0, 0, 0, TORCH)]);
        let mut out = Vec::new();
        e.gather(DVec3::new(0.5, 1.5, 0.5), IVec3::new(0, 1, 0), 40.0, 8, &mut out);
        assert_eq!(out.len(), 2);
        // Torch first, at its flame (block centre-top) relative to cam_floor.
        assert!((out[0].pos[0] - 1.5).abs() < 1e-4 && out[0].pos[1] > 0.5 && out[0].pos[1] < 1.0);
        assert_eq!(out[0].color[3], 14.0);
        assert_eq!(out[1].pos[3], 0.5);
        e.gather(DVec3::new(0.5, 1.5, 0.5), IVec3::new(0, 1, 0), 40.0, 1, &mut out);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].pos[3], 0.0);
    }

    #[test]
    fn dense_lights_merge_per_cell() {
        let mut e = Emitters::default();
        // A 4x1x4 patch of torches: four 2x2 cells.
        let torches: Vec<_> = (0..4).flat_map(|x| (0..4).map(move |z| pack_emitter(x, 1, z, TORCH))).collect();
        // Two lamps side by side in one cell, and one torch beside them.
        let mut list = torches.clone();
        list.extend([pack_emitter(10, 1, 10, LAMP), pack_emitter(11, 1, 10, LAMP), pack_emitter(10, 1, 11, TORCH)]);
        e.set(ChunkPos(IVec3::ZERO), &list);
        let mut out = Vec::new();
        e.gather(DVec3::new(2.0, 2.0, 2.0), IVec3::ZERO, 40.0, 64, &mut out);
        assert_eq!(out.len(), 4 + 2, "{out:?}");
        let flames: Vec<_> = out.iter().filter(|l| l.color[3] == 14.0 && l.pos[3] < 0.0).collect();
        assert_eq!(flames.len(), 4);
        // Each 2x2 group spans half a block either side of its centre.
        assert!(flames.iter().all(|l| (l.pos[3] + 0.5).abs() < 1e-5));
        let lamp = out.iter().find(|l| l.pos[3] > 0.0).unwrap();
        assert!((lamp.pos[0] - 11.0).abs() < 1e-5 && (lamp.pos[3] - 1.0).abs() < 1e-5, "{lamp:?}");
        // The lone torch stays a single flame.
        assert!(out.iter().any(|l| l.pos[3] == 0.0));
    }
}
