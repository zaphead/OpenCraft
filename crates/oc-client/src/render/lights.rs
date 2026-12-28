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
    /// Position relative to the camera's floored block, w: half size of a
    /// glowing cube (rays aim at its nearest point), 0 for a small flame.
    pub pos: [f32; 4],
    /// Emission 0..15 per channel, w: reach in blocks; negative for lights
    /// without a flood-filled counterpart (the held light).
    pub color: [f32; 4],
}

#[derive(Default)]
pub struct Emitters {
    chunks: FxHashMap<ChunkPos, Vec<Emitter>>,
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
    pub fn gather(&self, cam: DVec3, cam_floor: IVec3, radius: f32, max: usize, out: &mut Vec<PointLight>) {
        out.clear();
        let mut found: Vec<(f32, PointLight)> = Vec::new();
        let reach_chunks = (radius / CHUNK_SIZE as f32).ceil() as i32 + 1;
        let cc = ChunkPos::from_block(cam.floor().as_ivec3()).0;
        let r2 = radius * radius;
        for dz in -reach_chunks..=reach_chunks {
            for dy in -reach_chunks..=reach_chunks {
                for dx in -reach_chunks..=reach_chunks {
                    let pos = ChunkPos(cc + IVec3::new(dx, dy, dz));
                    let Some(list) = self.chunks.get(&pos) else { continue };
                    let origin = pos.origin();
                    for &e in list {
                        let (local, block) = unpack_emitter(e);
                        let def = block.def();
                        let world = origin + local;
                        let centre = (world - cam_floor).as_vec3() + def.shape.light_origin();
                        let rel = (world.as_dvec3() - cam).as_vec3() + def.shape.light_origin();
                        let d2 = rel.length_squared();
                        if d2 > r2 {
                            continue;
                        }
                        let em = def.emission;
                        let half = if matches!(def.shape, oc_core::block::Shape::Cube) { 0.5 } else { 0.0 };
                        let reach = em.iter().copied().max().unwrap_or(0) as f32;
                        found.push((
                            d2,
                            PointLight {
                                pos: [centre.x, centre.y, centre.z, half],
                                color: [em[0] as f32, em[1] as f32, em[2] as f32, reach],
                            },
                        ));
                    }
                }
            }
        }
        if found.len() > max {
            found.select_nth_unstable_by(max, |a, b| a.0.total_cmp(&b.0));
            found.truncate(max);
        }
        found.sort_by(|a, b| a.0.total_cmp(&b.0));
        out.extend(found.into_iter().map(|(_, l)| l));
    }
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
}
