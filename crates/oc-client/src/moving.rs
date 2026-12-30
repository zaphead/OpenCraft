//! Blocks that move: those falling from one place to another, water wheels
//! and windmills. And tools in their chargers, which only lie there.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Instant;

use glam::{Affine3A, DVec3, IVec3, Mat3, Quat, Vec3};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::block::{RenderLayer, ToolKind};
use oc_core::{BlockId, ChunkPos, ColumnPos, ItemId, blocks, column_index, mill, wheel};
use oc_core::rubble::{self, crumbled};
use oc_protocol::{Fall, Piece};
use rustc_hash::FxHashMap;

use crate::fx::{ItemArt, Particles, light_at, part_tex};
use crate::render::{BOX_BLOCK, BOX_PART, BoxInstance, ModelBatch, ModelInstance};

/// Wheels further off than this aren't drawn.
const RANGE: f64 = 140.0;
/// How fast falling water has a wheel's rim go, in blocks a second, and how
/// quickly a wheel takes up a new speed.
const FALLS: f32 = 1.4;
const WEIGHT: f32 = 0.8;
/// How fast a storm has a windmill go round, in radians a second.
const STORM: f32 = 2.2;
/// How long a landed block waits for the world to catch up.
const LINGER: f32 = 0.3;

#[derive(Default)]
pub struct Moving {
    falls: Vec<(Fall, Instant)>,
    rubble: Vec<Tumbling>,
    /// The wheels, mills and tools that are charging in each loaded chunk,
    /// found while meshing.
    wheels: FxHashMap<ChunkPos, Vec<Wheel>>,
}

struct Wheel {
    at: IVec3,
    /// How far round it is, and how fast it goes, in radians.
    turn: f32,
    speed: f32,
}

/// A piece of loose ground on its way down.
struct Tumbling {
    piece: Piece,
    /// Seconds since it was told of, before it goes, and to the end.
    age: f64,
    delay: f64,
    secs: f64,
    /// When the world caught up with it being there.
    settled: Option<f64>,
    landed: bool,
}

/// How long a piece is still drawn over the ground it has become, while the
/// chunk's mesh is made again.
const OVERLAP: f64 = 0.15;
/// Further off than this, ground slides without crumbs and dust.
const DUST_RANGE: f64 = 48.0;

/// Parts drawn here instead of in the chunk's mesh.
pub fn turns_visibly(b: BlockId) -> bool {
    matches!(b, blocks::WATER_WHEEL | blocks::WINDMILL)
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

    pub fn tumble(&mut self, pieces: Vec<Piece>) {
        self.rubble.extend(pieces.into_iter().map(|piece| {
            let (delay, secs) = (piece.delay as f64 / 20.0, rubble::path_secs(&piece.path));
            Tumbling { piece, age: 0.0, delay, secs, settled: None, landed: false }
        }));
    }

    pub fn set_wheels(&mut self, pos: ChunkPos, list: Vec<IVec3>) {
        let mut old = self.wheels.remove(&pos).unwrap_or_default();
        if !list.is_empty() {
            let kept = |at| old.iter().position(|w| w.at == at).map(|i| old.swap_remove(i)).unwrap_or(Wheel { at, turn: 0.0, speed: 0.0 });
            self.wheels.insert(pos, list.into_iter().map(kept).collect());
        }
    }

    pub fn forget(&mut self, pos: ChunkPos) {
        self.wheels.remove(&pos);
    }

    pub fn update(&mut self, dt: f32, world: &VoxelWorld, eye: DVec3, storm: f32, particles: &mut Particles, art: &ItemArt) {
        self.update_rubble(dt, world, eye, particles, art);
        self.falls.retain(|(f, at)| {
            let over = at.elapsed().as_secs_f32() - secs(f);
            over < 0.0 || over < LINGER && world.block(f.to).is_some_and(|b| !b.def().solid)
        });
        for w in self.wheels.values_mut().flatten().filter(|w| (w.at.as_dvec3() + 0.5).distance_squared(eye) < RANGE * RANGE) {
            let speed = match world.block(w.at) {
                Some(blocks::WATER_WHEEL) => wheel_speed(world, w.at),
                Some(blocks::WINDMILL) => mill::strength(world, w.at, storm, |p| open(world, p)).map_or(0.0, |s| s * STORM),
                _ => 0.0,
            };
            w.speed += (speed - w.speed) * (1.0 - (-dt * WEIGHT).exp());
            w.turn = (w.turn + w.speed * dt).rem_euclid(TAU);
        }
    }

    fn update_rubble(&mut self, dt: f32, world: &VoxelWorld, eye: DVec3, particles: &mut Particles, art: &ItemArt) {
        self.rubble.retain_mut(|r| {
            let before = r.age - r.delay;
            r.age += dt as f64;
            let t = r.age - r.delay;
            let at = rubble::along(&r.piece.path, t.max(0.0)).0 + 0.25;
            let base = crumbled(r.piece.block);
            if at.distance_squared(eye) < DUST_RANGE * DUST_RANGE {
                let on_its_way = t > 0.0 && t < r.secs;
                if before <= 0.0 && t > 0.0 {
                    particles.crumble(at, 2, 1, base, art);
                } else if on_its_way && (t * 14.0).floor() != (before * 14.0).floor() {
                    particles.crumble(at, 1, 0, base, art);
                } else if t >= r.secs && !r.landed {
                    r.landed = true;
                    particles.crumble(at - DVec3::Y * 0.15, 3, 2, base, art);
                }
            }
            if t < r.secs {
                return true;
            }
            let rest = *r.piece.path.last().unwrap();
            let (c, q) = rubble::cell(rest);
            let there = world.block(c).is_some_and(|b| b.heap_heights().map_or(b.def().solid, |n| n[q] as i32 > rest.y & 1));
            if there {
                return r.age - *r.settled.get_or_insert(r.age) < OVERLAP;
            }
            t - r.secs < LINGER as f64 && world.block(c).is_some()
        });
    }

    fn draw_rubble(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3) {
        for r in &self.rubble {
            let t = (r.age - r.delay).max(0.0);
            let (at, roll, side) = rubble::along(&r.piece.path, t);
            let mid = at + 0.25;
            if mid.distance_squared(eye) > RANGE * RANGE {
                continue;
            }
            // Grass is lost on the way.
            let block = if t < r.secs * 0.5 { r.piece.block } else { crumbled(r.piece.block) };
            let light = light_at(world, mid).max(light_at(world, mid + DVec3::Y * 0.6));
            let axis = Vec3::new(side.z as f32, 0.0, -side.x as f32);
            let turn = Quat::from_scaled_axis(axis * roll as f32 * FRAC_PI_2);
            let axes = [Vec3::X, Vec3::Y, Vec3::Z].map(|a| turn * a * 0.25);
            // Textured by where in the block it was, so that it breaks off
            // without a change.
            let from = r.piece.path[0] & 1;
            let lo = (from * 8).to_array().map(|v| v as u8);
            let [size, low] = part_tex((lo, lo.map(|v| v + 8)));
            out.boxes.push(BoxInstance::new((mid - eye).as_vec3(), axes, light, [BOX_PART, texture(art, block), size, low]));
        }
    }

    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3) {
        self.draw_rubble(out, art, world, eye);
        for (f, at) in &self.falls {
            let t = (at.elapsed().as_secs_f32() / secs(f)).min(1.0) as f64;
            let (from, to) = (f.from.as_dvec3(), f.to.as_dvec3());
            let sinking = world.block(f.from).is_some_and(|b| b.is_water());
            let y = from.y + (to.y - from.y) * drop_curve(t, sinking);
            let p = from.with_y(y);
            let light = light_at(world, p + DVec3::new(0.5, 1.1, 0.5)).max(light_at(world, p + DVec3::splat(0.5)));
            push_block(out, art, f.block, (p - eye).as_vec3(), light);
        }
        for w in self.wheels.values().flatten() {
            let mid = w.at.as_dvec3() + 0.5;
            if mid.distance_squared(eye) < RANGE * RANGE {
                let d = Draw { at: (mid - eye).as_vec3(), light: light_at(world, mid) };
                let axis = wheel::axis(world, w.at).as_vec3();
                match world.block(w.at) {
                    Some(blocks::WINDMILL) => d.mill(out, art, axis, w.turn),
                    Some(blocks::WATER_WHEEL) => d.wheel(out, art, wheel::radius(world, w.at), axis, w.turn),
                    Some(b) => d.tool(out, art, b),
                    None => {}
                }
            }
        }
    }
}

/// Whether a cell is under the open sky.
fn open(world: &VoxelWorld, p: IVec3) -> bool {
    let col = world.columns.get(&ColumnPos::from_block(p.x, p.y, p.z));
    col.is_none_or(|c| c.heights.top[column_index(p.x & 31, p.z & 31)] <= p.y)
}

fn secs(f: &Fall) -> f32 {
    f.ticks as f32 / 20.0
}

/// How fast the water turns a wheel, in radians a second. Its lower edge goes
/// along with the stream.
fn wheel_speed(world: &VoxelWorld, p: IVec3) -> f32 {
    let (deep, fast) = wheel::stream(world, &world.water, p);
    let rim = match wheel::falls(world, p).next() {
        // It's pushed down on whichever side that is.
        Some((side, _)) if deep * fast.abs() < 0.2 => FALLS * if side < 0 { 1.0 } else { -1.0 },
        _ if deep * fast.abs() < wheel::LEAST => 0.0,
        _ => fast,
    };
    // As one with its axle along x is drawn, its lower edge goes towards +z;
    // of one along z, towards -x.
    let way = if wheel::axis(world, p).x != 0 { 1.0 } else { -1.0 };
    rim * way / wheel::radius(world, p)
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

impl Draw {
    /// Four sails of cloth on lattices, round an iron hub.
    fn mill(&self, out: &mut ModelBatch, art: &ItemArt, axis: Vec3, turn: f32) {
        let [hub, wood, dark] = [blocks::WINDMILL, blocks::PLANKS, blocks::HARDWOOD_PLANKS].map(|b| texture(art, b));
        let plain = |n: &str| ModelInstance::pack_layers(art.extra(n), art.extra(n), art.extra(n));
        let (cloth, iron) = (plain("mill_cloth"), plain("gunmetal"));
        let across = axis.cross(Vec3::Y);
        let ray = |a: f32| across * a.cos() + Vec3::Y * a.sin();
        self.bar(out, iron, Vec3::ZERO, axis * 0.5, ray(turn) * 0.15, 0.15);
        for i in 0..4 {
            let a = turn + i as f32 * TAU / 4.0;
            let (dir, tan) = (ray(a), ray(a + TAU / 4.0));
            self.bar(out, hub, dir * 0.2, dir * 0.2, tan * 0.3, 0.3);
            // The stock, the lattice's outer edge, and its rungs.
            self.bar(out, dark, dir * 2.3, dir * 2.0, tan * 0.09, 0.09);
            self.bar(out, wood, dir * 2.72 + tan * 1.1, dir * 1.58, tan * 0.05, 0.05);
            for k in 0..6 {
                self.bar(out, wood, dir * (1.2 + k as f32 * 0.6) + tan * 0.6, dir * 0.045, tan * 0.5, 0.05);
            }
            self.bar(out, cloth, dir * 2.7 + tan * 0.57, dir * 1.5, tan * 0.5, 0.02);
        }
    }

    /// The tool that lies across a charger.
    fn tool(&self, out: &mut ModelBatch, art: &ItemArt, b: BlockId) {
        let name = match b.charging() {
            Some(ToolKind::Saw) => "saw",
            Some(_) => "drill",
            None => return,
        };
        let Some(model) = ItemId::by_name(name).and_then(|i| art.model(i)) else { return };
        // On its side, along the two rests.
        let along = if b.def().variant % 4 < 2 { Vec3::Z } else { Vec3::X };
        let turn = Mat3::from_cols(along, along.cross(Vec3::Y) * -1.0, Vec3::Y);
        let turn = if turn.determinant() < 0.0 { Mat3::from_cols(-along, along.cross(Vec3::Y) * -1.0, Vec3::Y) } else { turn };
        let frame = Affine3A::from_mat3_translation(turn * 0.95, self.at + Vec3::Y * 0.33);
        model.push(&mut out.boxes, frame, self.light, 0);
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
        let (mut dust, art) = (Particles::default(), ItemArt::default());
        m.update(0.01, &world, DVec3::ZERO, 0.0, &mut dust, &art);
        assert_eq!(m.falls.len(), 1);
        std::thread::sleep(std::time::Duration::from_millis(150));
        m.update(0.01, &world, DVec3::ZERO, 0.0, &mut dust, &art);
        assert!(m.falls.is_empty(), "nothing lingers where the world isn't loaded");
    }

    #[test]
    fn pieces_shed_dust_only_while_they_move() {
        let mut m = Moving::default();
        let (world, art) = (VoxelWorld::new(), ItemArt::default());
        let mut dust = Particles::default();
        m.tumble(vec![Piece { block: blocks::GRASS, delay: 4, path: vec![IVec3::new(0, 9, 0), IVec3::new(1, 1, 0)] }]);
        m.update(0.1, &world, DVec3::ZERO, 0.0, &mut dust, &art);
        assert_eq!((dust.len(), m.rubble.len()), (0, 1), "it hasn't let go yet");
        for _ in 0..12 {
            m.update(0.1, &world, DVec3::ZERO, 0.0, &mut dust, &art);
        }
        assert!(dust.len() > 6 && m.rubble.is_empty());
        let shed = dust.len();
        m.update(0.1, &world, DVec3::ZERO, 0.0, &mut dust, &art);
        assert_eq!(dust.len(), shed);
    }

    #[test]
    fn wheel_boxes_are_right_handed() {
        // Back faces are culled, so a mirrored box would show its inside.
        let mut out = ModelBatch::default();
        let d = Draw { at: Vec3::ZERO, light: 0 };
        let art = ItemArt::default();
        d.wheel(&mut out, &art, 2.4, Vec3::X, 0.3);
        for axis in [Vec3::X, Vec3::Z] {
            let from = out.boxes.len();
            d.mill(&mut out, &art, axis, 0.3);
            // It stays in the room that's kept clear for it.
            let far = |b: &BoxInstance| (Vec3::from(b.center) * (Vec3::ONE - axis)).length() + b.axes.map(|a| Vec3::new(a[0], a[1], a[2]).abs()).iter().sum::<Vec3>().max_element();
            assert!(out.boxes[from..].iter().all(|b| far(b) < 5.8 && Vec3::from(b.center).dot(axis).abs() < 0.1));
        }
        for b in &out.boxes {
            let [u, v, w] = b.axes.map(|a| Vec3::new(a[0], a[1], a[2]));
            assert!(u.cross(v).dot(w) > 0.0);
        }
    }
}
