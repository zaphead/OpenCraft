//! Blocks that move: those falling from one place to another, and the old
//! mill's wheel.

use std::f32::consts::TAU;
use std::time::Instant;

use glam::{DVec3, IVec3, Vec3};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::block::RenderLayer;
use oc_core::{BlockId, ChunkPos, blocks};
use oc_protocol::Fall;
use rustc_hash::FxHashMap;

use crate::fx::{ItemArt, light_at, part_tex};
use crate::render::{BOX_BLOCK, BOX_PART, BoxInstance, ModelBatch, ModelInstance};

/// Wheels further off than this aren't drawn.
const RANGE: f64 = 140.0;
/// How fast they turn, in turns a second.
const SPEED: f32 = 0.07;
/// How long a landed block waits for the world to catch up.
const LINGER: f32 = 0.3;

#[derive(Default)]
pub struct Moving {
    falls: Vec<(Fall, Instant)>,
    /// The wheels of each loaded chunk, found while meshing.
    wheels: FxHashMap<ChunkPos, Vec<IVec3>>,
    /// How far round they are, in turns.
    phase: f32,
}

/// Parts drawn here instead of in the chunk's mesh.
pub fn turns_visibly(b: BlockId) -> bool {
    b == blocks::WATER_WHEEL
}

/// How far down a block is after `t` (0..=1) of its fall.
fn drop_curve(t: f64, sinking: bool) -> f64 {
    if sinking { t } else { t * t }
}

impl Moving {
    pub fn fall(&mut self, falls: Vec<Fall>) {
        let now = Instant::now();
        self.falls.extend(falls.into_iter().map(|f| (f, now)));
    }

    pub fn set_wheels(&mut self, pos: ChunkPos, list: Vec<IVec3>) {
        if list.is_empty() {
            self.wheels.remove(&pos);
        } else {
            self.wheels.insert(pos, list);
        }
    }

    pub fn forget(&mut self, pos: ChunkPos) {
        self.wheels.remove(&pos);
    }

    pub fn update(&mut self, dt: f32, world: &VoxelWorld) {
        self.falls.retain(|(f, at)| {
            let over = at.elapsed().as_secs_f32() - secs(f);
            over < 0.0 || over < LINGER && world.block(f.to).is_some_and(|b| !b.def().solid)
        });
        self.phase = (self.phase + SPEED * dt).fract();
    }

    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3) {
        for (f, at) in &self.falls {
            let t = (at.elapsed().as_secs_f32() / secs(f)).min(1.0) as f64;
            let (from, to) = (f.from.as_dvec3(), f.to.as_dvec3());
            // Over the edge first, then down.
            let aside = (t * 4.0).min(1.0);
            let sinking = world.block(f.from).is_some_and(|b| b.is_water());
            let y = from.y + (to.y - from.y) * drop_curve(t, sinking);
            let p = DVec3::new(from.x + (to.x - from.x) * aside, y, from.z + (to.z - from.z) * aside);
            let light = light_at(world, p + DVec3::new(0.5, 1.1, 0.5)).max(light_at(world, p + DVec3::splat(0.5)));
            push_block(out, art, f.block, (p - eye).as_vec3(), light);
        }
        for p in self.wheels.values().flatten() {
            let mid = p.as_dvec3() + 0.5;
            if mid.distance_squared(eye) < RANGE * RANGE {
                let d = Draw { at: (mid - eye).as_vec3(), light: light_at(world, mid) };
                d.wheel(out, art, wheel_size(world, *p), wheel_axis(world, *p), self.phase * TAU);
            }
        }
    }
}

fn secs(f: &Fall) -> f32 {
    f.ticks as f32 / 20.0
}

/// Wheels always stand upright.
fn wheel_axis(world: &VoxelWorld, p: IVec3) -> Vec3 {
    let axle = |p: IVec3| world.block(p).is_some_and(|b| b.is_log());
    let along = |d: IVec3| axle(p + d) || axle(p - d);
    if along(IVec3::X) && !along(IVec3::Z) { Vec3::X } else { Vec3::Z }
}

/// A wheel fills the room it has: its radius in blocks.
fn wheel_size(world: &VoxelWorld, p: IVec3) -> f32 {
    let across = if wheel_axis(world, p) == Vec3::X { IVec3::Z } else { IVec3::X };
    let blocked = |r: i32| {
        (-r..=r).any(|a| {
            (-r..=r).any(|y| {
                let edge = a.abs().max(y.abs()) == r && a.abs() + y.abs() < 2 * r;
                edge && world.block(p + across * a + IVec3::Y * y).is_some_and(|b| b.def().solid)
            })
        })
    };
    if blocked(1) {
        0.48
    } else if blocked(2) {
        1.42
    } else {
        2.42
    }
}

struct Draw {
    at: Vec3,
    light: u32,
}

impl Draw {
    /// A box whose half sizes run along `u`, `v` and across both.
    fn bar(&self, out: &mut ModelBatch, tex: u32, center: Vec3, u: Vec3, v: Vec3, depth: f32) {
        let w = u.cross(v).normalize_or(Vec3::Y) * depth;
        out.boxes.push(BoxInstance::new(self.at + center, [u, v, w], self.light, [BOX_BLOCK, tex, 0, 0]));
    }

    fn wheel(&self, out: &mut ModelBatch, art: &ItemArt, r: f32, axis: Vec3, turn: f32) {
        let wood = texture(art, blocks::WATER_WHEEL);
        let dark = texture(art, blocks::HARDWOOD_PLANKS);
        let across = axis.cross(Vec3::Y);
        let n = if r > 2.0 { 12 } else { 8 };
        let k = (r / 2.4).max(0.3);
        let step = TAU / n as f32;
        self.bar(out, dark, Vec3::ZERO, axis * 0.5, Vec3::Y * 0.2, 0.2);
        for i in 0..n {
            let ray = |a: f32| across * a.cos() + Vec3::Y * a.sin();
            let a = turn + i as f32 * step;
            let (dir, tan) = (ray(a), ray(a + TAU / 4.0));
            let mid = ray(a + step * 0.5);
            let mid_tan = ray(a + step * 0.5 + TAU / 4.0);
            for side in [-0.3, 0.3] {
                self.bar(out, wood, dir * r * 0.45 + axis * side, dir * r * 0.45, tan * 0.07 * k, 0.06);
                self.bar(out, dark, mid * r * 0.84 + axis * side, mid_tan * r * 0.84 * (step * 0.5).tan() * 1.02, mid * 0.13 * k, 0.07);
            }
            // The paddle, across both rims.
            self.bar(out, wood, dir * r * 0.88, dir * r * 0.12, axis * 0.42, 0.045);
        }
    }
}

/// One block of something that moves, as boxes; `at` is its lower corner,
/// relative to the camera.
pub fn push_block(out: &mut ModelBatch, art: &ItemArt, block: BlockId, at: Vec3, light: u32) {
    if block.def().layer == RenderLayer::Invisible {
        return;
    }
    let layers = texture(art, block);
    for &(lo, hi) in block.boxes_at(|_| blocks::AIR).iter() {
        let v = |c: &[u8; 3]| Vec3::new(c[0] as f32, c[1] as f32, c[2] as f32) / 16.0;
        let half = (v(&hi) - v(&lo)) * 0.5;
        let [size, low] = part_tex((lo, hi));
        let axes = [Vec3::X * half.x, Vec3::Y * half.y, Vec3::Z * half.z];
        out.boxes.push(BoxInstance::new(at + v(&lo) + half, axes, light, [BOX_PART, layers, size, low]));
    }
}

fn texture(art: &ItemArt, b: BlockId) -> u32 {
    let [top, bottom, side] = art.faces(b);
    ModelInstance::pack_layers(top, bottom, side)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn falls_start_and_end_where_they_should_and_then_go() {
        for wet in [false, true] {
            assert_eq!((drop_curve(0.0, wet), drop_curve(1.0, wet)), (0.0, 1.0));
        }
        let mut m = Moving::default();
        let world = VoxelWorld::new();
        m.fall(vec![Fall { from: IVec3::Y * 9, to: IVec3::ZERO, block: blocks::SAND, ticks: 2 }]);
        m.update(0.01, &world);
        assert_eq!(m.falls.len(), 1);
        std::thread::sleep(std::time::Duration::from_millis(150));
        m.update(0.01, &world);
        assert!(m.falls.is_empty(), "nothing lingers where the world isn't loaded");
    }

    #[test]
    fn wheel_boxes_are_right_handed() {
        // Back faces are culled, so a mirrored box would show its inside.
        let mut out = ModelBatch::default();
        let d = Draw { at: Vec3::ZERO, light: 0 };
        let art = ItemArt::default();
        d.wheel(&mut out, &art, 2.4, Vec3::X, 0.3);
        for b in &out.boxes {
            let [u, v, w] = b.axes.map(|a| Vec3::new(a[0], a[1], a[2]));
            assert!(u.cross(v).dot(w) > 0.0);
        }
    }
}
