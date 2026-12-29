//! Blocks that move: those falling from one place to another, and machine
//! parts that turn.

use std::f32::consts::TAU;
use std::time::Instant;

use glam::{DVec3, IVec3, Vec3};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, ChunkPos, FACE_DIRS, blocks};
use oc_protocol::Fall;
use rustc_hash::FxHashMap;

use crate::fx::{ItemArt, light_at};
use crate::render::{BOX_BLOCK, BoxInstance, ModelBatch, ModelInstance};
use crate::shore::push_block;

/// Turning parts further off than this aren't drawn.
const RANGE: f64 = 140.0;
/// How long a landed block waits for the world to catch up.
const LINGER: f32 = 0.3;

#[derive(Default)]
pub struct Moving {
    falls: Vec<(Fall, Instant)>,
    /// Turning parts of each loaded chunk, found while meshing.
    parts: FxHashMap<ChunkPos, Vec<(IVec3, BlockId)>>,
    /// Revolutions per second, as the server says.
    speeds: FxHashMap<IVec3, f32>,
    /// How far round each part is, in turns.
    phases: FxHashMap<IVec3, f32>,
}

/// Parts drawn here instead of in the chunk's mesh.
pub fn turns_visibly(b: BlockId) -> bool {
    matches!(b, blocks::SHAFT | blocks::GEAR | blocks::CRANK | blocks::WATER_WHEEL)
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

    pub fn set_parts(&mut self, pos: ChunkPos, list: Vec<(IVec3, BlockId)>) {
        if list.is_empty() {
            self.parts.remove(&pos);
        } else {
            self.parts.insert(pos, list);
        }
    }

    pub fn forget(&mut self, pos: ChunkPos) {
        self.parts.remove(&pos);
    }

    pub fn set_speeds(&mut self, list: Vec<(IVec3, f32)>) {
        self.speeds = list.into_iter().collect();
    }

    pub fn update(&mut self, dt: f32, world: &VoxelWorld) {
        self.falls.retain(|(f, at)| {
            let over = at.elapsed().as_secs_f32() - secs(f);
            over < 0.0 || over < LINGER && world.block(f.to).is_some_and(|b| !b.def().solid)
        });
        for (p, v) in &self.speeds {
            let a = self.phases.entry(*p).or_default();
            *a = (*a + v * dt).fract();
        }
    }

    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3) {
        for (f, at) in &self.falls {
            let t = (at.elapsed().as_secs_f32() / secs(f)).min(1.0) as f64;
            let (from, to) = (f.from.as_dvec3(), f.to.as_dvec3());
            // Over the edge first, then down.
            let aside = (t * 4.0).min(1.0);
            let sinking = world.sea.surface(f.from) > from.y;
            let y = from.y + (to.y - from.y) * drop_curve(t, sinking);
            let p = DVec3::new(from.x + (to.x - from.x) * aside, y, from.z + (to.z - from.z) * aside);
            let light = light_at(world, p + DVec3::new(0.5, 1.1, 0.5)).max(light_at(world, p + DVec3::splat(0.5)));
            push_block(out, art, f.block, (p - eye).as_vec3(), light);
        }
        for (p, b) in self.parts.values().flatten() {
            let mid = p.as_dvec3() + 0.5;
            if mid.distance_squared(eye) > RANGE * RANGE {
                continue;
            }
            let turn = self.phases.get(p).copied().unwrap_or(0.0) * TAU;
            let d = Draw { at: (mid - eye).as_vec3(), light: light_at(world, mid) };
            match *b {
                blocks::WATER_WHEEL => d.wheel(out, art, wheel_size(world, *p), wheel_axis(world, *p), turn),
                blocks::GEAR => d.gear(out, art, main_axis(world, *p), turn),
                blocks::CRANK => d.crank(out, art, turn),
                _ => d.shaft(out, art, |i| turning(world, *p + FACE_DIRS[i]), turn),
            }
        }
    }
}

fn secs(f: &Fall) -> f32 {
    f.ticks as f32 / 20.0
}

fn turning(world: &VoxelWorld, p: IVec3) -> bool {
    world.block(p).is_some_and(|b| b.turns())
}

/// The way a part's axle runs: towards what it's joined to.
fn main_axis(world: &VoxelWorld, p: IVec3) -> Vec3 {
    let joined = |d: usize| turning(world, p + FACE_DIRS[d]) as u8 + turning(world, p + FACE_DIRS[d + 1]) as u8;
    let best = [0usize, 2, 4].into_iter().max_by_key(|d| (joined(*d), *d == 2)).unwrap();
    FACE_DIRS[best].as_vec3()
}

/// Wheels always stand upright.
fn wheel_axis(world: &VoxelWorld, p: IVec3) -> Vec3 {
    let along = |d: IVec3| turning(world, p + d) || turning(world, p - d);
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
        let dark = texture(art, blocks::GEAR);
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

    fn gear(&self, out: &mut ModelBatch, art: &ItemArt, axis: Vec3, turn: f32) {
        let wood = texture(art, blocks::GEAR);
        let shaft = texture(art, blocks::SHAFT);
        let u = if axis.y.abs() > 0.5 { Vec3::X } else { Vec3::Y };
        let v = axis.cross(u);
        self.bar(out, shaft, Vec3::ZERO, axis * 0.5, u * 0.125, 0.125);
        for i in 0..8 {
            let a = turn + i as f32 * TAU / 8.0;
            let dir = u * a.cos() + v * a.sin();
            let tan = u * -a.sin() + v * a.cos();
            if i < 2 {
                self.bar(out, wood, Vec3::ZERO, dir * 0.36, tan * 0.36, 0.11 + i as f32 * 0.005);
            }
            self.bar(out, wood, dir * 0.42, dir * 0.08, tan * 0.06, 0.1);
        }
    }

    fn crank(&self, out: &mut ModelBatch, art: &ItemArt, turn: f32) {
        let shaft = texture(art, blocks::SHAFT);
        let wood = texture(art, blocks::GEAR);
        let (dir, tan) = (Vec3::new(turn.cos(), 0.0, turn.sin()), Vec3::new(-turn.sin(), 0.0, turn.cos()));
        self.bar(out, shaft, Vec3::Y * -0.15, Vec3::Y * 0.35, dir * 0.1, 0.1);
        self.bar(out, wood, Vec3::Y * 0.2 + dir * 0.2, dir * 0.3, tan * 0.08, 0.06);
        self.bar(out, shaft, Vec3::Y * 0.36 + dir * 0.42, Vec3::Y * 0.14, dir * 0.06, 0.06);
    }

    /// An axle reaching towards each part it's joined to; standing alone it
    /// runs through the block upright.
    fn shaft(&self, out: &mut ModelBatch, art: &ItemArt, joined: impl Fn(usize) -> bool, turn: f32) {
        let tex = texture(art, blocks::SHAFT);
        let ends: Vec<usize> = (0..6).filter(|i| joined(*i)).collect();
        let mut run = |from: Vec3, to: Vec3| {
            let axis = (to - from).normalize();
            let u = if axis.y.abs() > 0.5 { Vec3::X } else { Vec3::Y };
            let v = axis.cross(u);
            let side = u * turn.cos() + v * turn.sin();
            self.bar(out, tex, (from + to) * 0.5, (to - from) * 0.5, side * 0.125, 0.125);
        };
        match ends[..] {
            [] => run(Vec3::Y * -0.5, Vec3::Y * 0.5),
            [d] => {
                let v = FACE_DIRS[d].as_vec3() * 0.5;
                run(-v, v);
            }
            _ => {
                for a in [0usize, 2, 4] {
                    let v = FACE_DIRS[a].as_vec3() * 0.5;
                    match (joined(a), joined(a + 1)) {
                        (true, true) => run(-v, v),
                        (true, false) => run(Vec3::ZERO, v),
                        (false, true) => run(-v, Vec3::ZERO),
                        _ => {}
                    }
                }
            }
        }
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
        d.gear(&mut out, &art, Vec3::Y, 1.0);
        d.crank(&mut out, &art, 2.0);
        d.shaft(&mut out, &art, |i| i < 3, 0.4);
        for b in &out.boxes {
            let [u, v, w] = b.axes.map(|a| Vec3::new(a[0], a[1], a[2]));
            assert!(u.cross(v).dot(w) > 0.0);
        }
    }
}
