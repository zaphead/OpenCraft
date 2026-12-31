//! Blocks that move: those falling from one place to another, water wheels,
//! windmills, automatic doors, and whatever turns in a machine at work. And
//! tools in their chargers, which only lie there.

use std::f32::consts::{FRAC_PI_2, TAU};
use std::time::Instant;

use glam::{Affine3A, DVec3, IVec3, Quat, Vec3};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::block::{RenderLayer, ToolKind};
use oc_core::{BlockId, ChunkPos, ColumnPos, ItemId, blocks, column_index, mill, wheel};
use oc_core::felling;
use oc_core::rubble::{self, crumbled};
use oc_protocol::{Fall, Piece, Topple};
use rustc_hash::FxHashMap;

use crate::fx::{ItemArt, Particles, light_at, part_tex};
use crate::render::{BOX_BLOCK, BOX_PART, BoxInstance, ModelBatch, ModelInstance};
use crate::rides::{Rides, push_part};

/// Wheels further off than this aren't drawn.
const RANGE: f64 = 140.0;
/// How fast falling water has a wheel's rim go, in blocks a second, and how
/// quickly a wheel takes up a new speed.
const FALLS: f32 = 1.4;
const WEIGHT: f32 = 0.8;
/// How fast a storm has a windmill go round, in radians a second.
const STORM: f32 = 2.2;
/// A generator turns this much faster than what drives it.
const GEARED: f32 = 4.0;
/// How fast a pump at work, and the vent of a hot generator, go round.
const PUMPING: f32 = 5.0;
const VENTING: f32 = 6.0;
/// How thick the drum of a winch is, in blocks, and the most it's seen to
/// turn: any faster and it would seem to stand still.
const DRUM: f32 = 0.25;
const BLUR: f32 = 14.0;
/// How quickly small wheels take up a new speed.
const LIGHT: f32 = 3.0;
/// How long a door takes to open at full power, in seconds, and the most it
/// takes for one of its three steps.
const DOOR_OPENS: f32 = 0.45;
const DOOR_WAITS: f32 = 2.0;
/// How long a landed block waits for the world to catch up.
const LINGER: f32 = 0.3;

#[derive(Default)]
pub struct Moving {
    falls: Vec<(Fall, Instant)>,
    rubble: Vec<Tumbling>,
    trees: Vec<Tree>,
    /// The wheels, mills, doors and tools that are charging in each loaded
    /// chunk, found while meshing.
    wheels: FxHashMap<ChunkPos, Vec<Wheel>>,
}

/// A tree on its way down.
struct Tree {
    hinge: DVec3,
    way: DVec3,
    gap: f64,
    end: f64,
    swing: f64,
    drop: f64,
    age: f64,
    /// Each box of it: its middle from the hinge, half its size, and how it's
    /// textured. Those deep in the crown are left out.
    parts: Vec<(Vec3, Vec3, [u32; 4])>,
}

struct Wheel {
    at: IVec3,
    /// How far round it is, and how fast it goes, in radians. How far open,
    /// 0 to 1, for a door.
    turn: f32,
    speed: f32,
    /// Which step a door was at last, and for how long.
    step: Option<u8>,
    since: f32,
}

impl Wheel {
    fn new(at: IVec3) -> Self {
        Self { at, turn: 0.0, speed: 0.0, step: None, since: 0.0 }
    }

    /// A door goes from step to step as fast as the last one came, so that
    /// it glides however little power it has.
    fn open(&mut self, dt: f32, step: u8) {
        let to = step as f32 / 3.0;
        let Some(was) = self.step.replace(step) else {
            self.turn = to;
            return;
        };
        self.since += dt;
        if was != step {
            // By hand it goes all the way at once.
            let one = was.abs_diff(step) == 1 && self.since < DOOR_WAITS;
            self.speed = if one { 1.0 / 3.0 / self.since.max(0.02) } else { 1.0 / DOOR_OPENS };
            self.speed = self.speed.min(1.0 / DOOR_OPENS);
            self.since = 0.0;
        }
        let by = self.speed * dt;
        self.turn += (to - self.turn).clamp(-by, by);
    }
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
    matches!(b, blocks::WATER_WHEEL | blocks::WINDMILL) || b.family() == blocks::AUTO_DOOR
}

/// Machines with wheels on them that are drawn here, and turn while they're
/// at work.
pub fn has_wheels(b: BlockId) -> bool {
    b.rotor().is_some() || matches!(b.family(), blocks::PUMP | blocks::EMBERSTONE_GENERATOR)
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

    pub fn topple(&mut self, t: Topple, art: &ItemArt) {
        let all: FxHashMap<IVec3, BlockId> = t.blocks.iter().copied().collect();
        let at = |p: IVec3| all.get(&p).copied().unwrap_or(blocks::AIR);
        let mut parts = Vec::new();
        for &(p, b) in t.blocks.iter().filter(|(_, b)| !b.is_bare()) {
            let clad = b.clad(|d| at(p + d));
            let shown = clad.unwrap_or(b);
            if shown.is_leaves() && oc_core::FACE_DIRS.iter().all(|d| at(p + *d).is_leaves()) {
                continue;
            }
            let from = (p.as_dvec3() - t.hinge).as_vec3();
            for &(lo, hi) in shown.boxes_at(|d| at(p + d)).iter() {
                let v = |c: [u8; 3]| Vec3::from(c.map(|c| c as f32 / 16.0));
                let half = (v(hi) - v(lo)) * 0.5;
                let [size, low] = part_tex((lo, hi));
                parts.push((from + v(lo) + half, half, [BOX_PART, texture(art, shown), size, low]));
            }
        }
        let way = oc_core::block::side_dir(t.side).as_dvec3();
        self.trees.push(Tree { hinge: t.hinge, way, gap: t.gap as f64, end: t.end as f64, swing: t.swing as f64, drop: t.drop as f64, age: 0.0, parts });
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
            let kept = |at| old.iter().position(|w| w.at == at).map(|i| old.swap_remove(i)).unwrap_or(Wheel::new(at));
            self.wheels.insert(pos, list.into_iter().map(kept).collect());
        }
    }

    /// How fast something here goes round, in radians a second.
    #[cfg(test)]
    pub fn speed(&self, p: IVec3) -> f32 {
        self.wheels.get(&ChunkPos::from_block(p)).and_then(|l| l.iter().find(|w| w.at == p)).map_or(0.0, |w| w.speed)
    }

    pub fn forget(&mut self, pos: ChunkPos) {
        self.wheels.remove(&pos);
    }

    pub fn update(&mut self, dt: f32, world: &VoxelWorld, eye: DVec3, storm: f32, rides: &Rides, particles: &mut Particles, art: &ItemArt) {
        self.update_rubble(dt, world, eye, particles, art);
        // The world has it lying there a moment after it lands.
        self.trees.retain_mut(|t| {
            t.age += dt as f64;
            t.age < t.secs() + OVERLAP
        });
        self.falls.retain(|(f, at)| {
            let over = at.elapsed().as_secs_f32() - secs(f);
            over < 0.0 || over < LINGER && world.block(f.to).is_some_and(|b| !b.def().solid)
        });
        for w in self.wheels.values_mut().flatten().filter(|w| (w.at.as_dvec3() + 0.5).distance_squared(eye) < RANGE * RANGE) {
            if let Some(step) = world.block(w.at).and_then(BlockId::door_step) {
                w.open(dt, step);
                continue;
            }
            let b = world.block(w.at).unwrap_or(blocks::AIR);
            let (speed, weight) = match b.family() {
                blocks::GENERATOR => (wheel::driving(world, w.at).map_or(0.0, |d| driven(world, d, storm)) * GEARED, WEIGHT),
                blocks::PUMP => (if b == blocks::PUMP_ON { PUMPING } else { 0.0 }, LIGHT),
                blocks::EMBERSTONE_GENERATOR => (if b.def().emits() { VENTING } else { 0.0 }, WEIGHT),
                // It goes just as the cable does.
                blocks::LIFT_WINCH => {
                    let climb = rides.hung(w.at).map_or(0.0, |h| h.1);
                    (climb / (DRUM + climb.abs() / BLUR), f32::INFINITY)
                }
                _ => (driven(world, w.at, storm), WEIGHT),
            };
            w.speed += (speed - w.speed) * (1.0 - (-dt.max(1e-6) * weight).exp());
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

    fn draw_trees(&self, out: &mut ModelBatch, world: &VoxelWorld, eye: DVec3) {
        for t in &self.trees {
            let (angle, down) = t.pose();
            let sunk = DVec3::Y * felling::sunk(t.age, t.gap);
            let lean = |v: Vec3| felling::leant(v.as_dvec3(), t.way, angle).as_vec3();
            let axes = [Vec3::X, Vec3::Y, Vec3::Z].map(lean);
            // Its crown is all in much the same light.
            let mut lights: FxHashMap<IVec3, u32> = FxHashMap::default();
            for (at, half, tex) in &t.parts {
                let mid = t.hinge + felling::leant(at.as_dvec3() - sunk, t.way, angle) - DVec3::Y * down;
                if mid.distance_squared(eye) > RANGE * RANGE {
                    continue;
                }
                let light = *lights.entry((mid * 0.5).floor().as_ivec3()).or_insert_with(|| light_at(world, mid).max(light_at(world, mid + DVec3::Y)));
                out.boxes.push(BoxInstance::new((mid - eye).as_vec3(), [axes[0] * half.x, axes[1] * half.y, axes[2] * half.z], light, *tex));
            }
        }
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

    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, rides: &Rides, eye: DVec3) {
        self.draw_rubble(out, art, world, eye);
        self.draw_trees(out, world, eye);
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
                    Some(blocks::GENERATOR) => {
                        // Along whatever drives it.
                        let axis = wheel::driving(world, w.at).map_or(Vec3::X, |d| (d - w.at).abs().as_vec3().normalize());
                        d.rotor(out, art, axis, w.turn);
                    }
                    Some(blocks::LIFT_WINCH) => {
                        d.drum(out, art, rides.hung(w.at).map(|h| h.0), w.turn);
                        d.handwheels(out, art, world, w.at, &[IVec3::X, IVec3::NEG_X], 0.17, w.turn);
                    }
                    Some(b) if b.family() == blocks::PUMP => d.handwheels(out, art, world, w.at, &[IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z], 0.25, w.turn),
                    Some(b) if b.family() == blocks::EMBERSTONE_GENERATOR => {
                        let above = w.at + IVec3::Y;
                        if !world.block(above).is_some_and(|b| b.def().solid) {
                            Draw { light: light_at(world, above.as_dvec3() + 0.5), ..d }.vent(out, art, w.turn);
                        }
                    }
                    Some(b) if b.door_step().is_some() => d.door(out, art, world, w.at, b, w.turn),
                    Some(b) => d.tool(out, art, b),
                    None => {}
                }
            }
        }
    }
}

impl Tree {
    fn secs(&self) -> f64 {
        self.swing + felling::drop_secs(self.drop)
    }

    /// How far over it is, and how far down it has dropped.
    fn pose(&self) -> (f64, f64) {
        (felling::angle(self.age / self.swing, self.end), felling::dropped((self.age - self.swing).max(0.0)).min(self.drop))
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

/// How fast a water wheel or a windmill goes round, in radians a second.
fn driven(world: &VoxelWorld, p: IVec3, storm: f32) -> f32 {
    match world.block(p) {
        Some(blocks::WATER_WHEEL) => wheel_speed(world, p),
        Some(blocks::WINDMILL) => mill::strength(world, p, storm, |p| open(world, p)).map_or(0.0, |s| s * STORM),
        _ => 0.0,
    }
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

    /// Where something that lies along x is, laid along `axis` and turned the
    /// way that wheels and mills on the same axle are.
    fn on_axle(&self, axis: Vec3, turn: f32) -> Affine3A {
        let along = Quat::from_rotation_arc(Vec3::X, axis);
        Affine3A::from_rotation_translation(Quat::from_axis_angle(axis, -turn) * along, self.at)
    }

    /// A round bar along x: two square ones, an eighth of a turn apart.
    fn round(&self, out: &mut ModelBatch, frame: Affine3A, mid: f32, long: f32, r: f32, layer: u32) {
        for i in 0..2 {
            let frame = frame * Affine3A::from_rotation_x(i as f32 * TAU / 8.0);
            // Their edges make an even eight-sided bar.
            push_part(out, frame, Vec3::X * mid, Vec3::new(long * 0.5, r, r * 0.4142), layer, [0; 3], self.light);
            push_part(out, frame, Vec3::X * mid, Vec3::new(long * 0.5, r * 0.4142, r), layer, [0; 3], self.light);
        }
    }

    /// What turns in a generator: copper coils on an iron shaft.
    fn rotor(&self, out: &mut ModelBatch, art: &ItemArt, axis: Vec3, turn: f32) {
        let [iron, coil, brass] = ["gunmetal", "winding", "brass"].map(|n| art.extra(n) as u32);
        let frame = self.on_axle(axis, turn);
        push_part(out, frame, Vec3::ZERO, Vec3::new(0.5, 0.06, 0.06), iron, [0; 3], self.light);
        self.round(out, frame, 0.0, 0.5, 0.2, iron);
        for i in 0..4 {
            let a = Affine3A::from_rotation_x(i as f32 * TAU / 4.0);
            push_part(out, frame * a, Vec3::Y * 0.2, Vec3::new(0.27, 0.085, 0.1), coil, [4, 4, 4], self.light);
        }
        for x in [-0.32, 0.32] {
            self.round(out, frame, x, 0.05, 0.15, brass);
        }
    }

    /// The drum of a winch, with as much cable on it as isn't out.
    fn drum(&self, out: &mut ModelBatch, art: &ItemArt, down: Option<f32>, turn: f32) {
        let [iron, brass] = ["gunmetal", "brass"].map(|n| art.extra(n) as u32);
        let wood = art.faces(blocks::HARDWOOD_PLANKS)[2] as u32;
        let frame = Affine3A::from_translation(Vec3::NEG_Y / 16.0) * self.on_axle(Vec3::X, turn);
        self.round(out, frame, 0.0, 0.625, 0.12, wood);
        if let Some(down) = down {
            let left = 1.0 - (down / 1300.0).clamp(0.0, 1.0);
            self.round(out, frame, 0.0, 0.44, 0.15 + 0.08 * left, iron);
        }
        for x in [-0.25, 0.25] {
            self.round(out, frame, x, 0.07, 0.27, wood);
            // Teeth, by which it's seen to turn.
            for i in 0..4 {
                let a = Affine3A::from_rotation_x((i as f32 + 0.5) * TAU / 4.0);
                push_part(out, frame * a, Vec3::new(x, 0.25, 0.0), Vec3::new(0.05, 0.05, 0.05), brass, [0; 3], self.light);
            }
        }
    }

    /// Small spoked wheels of brass on these sides of a machine, wherever
    /// there's room for one.
    #[allow(clippy::too_many_arguments)]
    fn handwheels(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, p: IVec3, sides: &[IVec3], r: f32, turn: f32) {
        let [iron, brass] = ["gunmetal", "brass"].map(|n| art.extra(n) as u32);
        for &side in sides {
            let beside = world.block(p + side).unwrap_or(blocks::AIR);
            if beside.def().solid || beside.takes_pipe() {
                continue;
            }
            let axis = side.as_vec3();
            let d = Draw { at: self.at + axis * 0.54, light: light_at(world, (p + side).as_dvec3() + 0.5) };
            // All of them the same way, seen from where they are.
            let frame = d.on_axle(axis, turn);
            push_part(out, frame, Vec3::X * -0.01, Vec3::new(0.05, 0.05, 0.05), iron, [0; 3], d.light);
            for i in 0..2 {
                let a = Affine3A::from_rotation_x(i as f32 * TAU / 4.0);
                push_part(out, frame * a, Vec3::ZERO, Vec3::new(0.018, r, 0.025), brass, [0; 3], d.light);
            }
            for i in 0..8 {
                let a = Affine3A::from_rotation_x(i as f32 * TAU / 8.0);
                push_part(out, frame * a, Vec3::Y * r, Vec3::new(0.025, 0.025, r * 0.4142 + 0.01), brass, [0; 3], d.light);
            }
        }
    }

    /// A vent on top of a machine, which hot air turns.
    fn vent(&self, out: &mut ModelBatch, art: &ItemArt, turn: f32) {
        let [iron, brass] = ["gunmetal", "brass"].map(|n| art.extra(n) as u32);
        let frame = Affine3A::from_rotation_translation(Quat::from_rotation_y(turn), self.at + Vec3::Y * 0.5);
        push_part(out, frame, Vec3::Y * 0.1, Vec3::new(0.03, 0.1, 0.03), iron, [0; 3], self.light);
        for i in 0..6 {
            let a = Affine3A::from_rotation_y(i as f32 * TAU / 6.0);
            let blade = a * Affine3A::from_rotation_translation(Quat::from_rotation_y(0.6), Vec3::new(0.17, 0.09, 0.0));
            push_part(out, frame * blade, Vec3::ZERO, Vec3::new(0.02, 0.075, 0.07), iron, [0; 3], self.light);
        }
        for i in 0..2 {
            let a = Affine3A::from_rotation_y(i as f32 * TAU / 8.0);
            push_part(out, frame * a, Vec3::Y * 0.18, Vec3::new(0.21, 0.02, 0.21 * 0.4142), brass, [0; 3], self.light);
            push_part(out, frame * a, Vec3::Y * 0.18, Vec3::new(0.21 * 0.4142, 0.02, 0.21), brass, [0; 3], self.light);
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
        // Lengthways on the two rests.
        let round = if b.def().variant % 4 < 2 { 0.0 } else { FRAC_PI_2 };
        let frame = Affine3A::from_rotation_translation(Quat::from_rotation_y(round), self.at + Vec3::Y * 0.25)
            * Affine3A::from_scale(Vec3::splat(0.48))
            * Affine3A::from_translation(Vec3::new(0.0, 0.5, 0.28));
        model.push(&mut out.boxes, frame, self.light, 0, 0.0);
    }

    /// Two leaves that come out of the doorway, and then slide along the
    /// wall beside it.
    fn door(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, p: IVec3, b: BlockId, open: f32) {
        let along_x = b.def().variant % 2 == 1;
        let (side, ahead) = if along_x { (IVec3::X, IVec3::Z) } else { (IVec3::Z, IVec3::X) };
        let is = |q: IVec3, what: &dyn Fn(BlockId) -> bool| world.block(q).is_some_and(what);
        let same = |q| is(q, &|o: BlockId| o.family() == blocks::AUTO_DOOR && o.def().variant % 2 == b.def().variant % 2);
        // Next to another, all of it goes the other way.
        let slides = match (same(p - side), same(p + side)) {
            (true, false) => [1.0, 1.0],
            (false, true) => [-1.0, -1.0],
            _ => [-0.5, 0.5],
        };
        // Always to the same side of the wall, unless something is in the way
        // there. If there's no room on either, it slides into the wall.
        let clear = |n: IVec3| [-1, 1].iter().filter(|s| slides.iter().any(|by| by * **s as f32 > 0.0)).all(|s| !is(p + n + side * *s, &|o| o.def().solid));
        let out_by = if clear(ahead) { 1.0 } else if clear(-ahead) { -1.0 } else { 0.0 };
        // Turned, what was along x points back.
        let (round, out_by) = if along_x { (FRAC_PI_2, -out_by) } else { (0.0, out_by) };
        let frame = Affine3A::from_rotation_translation(Quat::from_rotation_y(round), self.at);
        let light = self.light.max(light_at(world, (p + ahead).as_dvec3() + 0.5)).max(light_at(world, (p - ahead).as_dvec3() + 0.5));
        let jambs = [!same(p - side), !same(p + side)];
        let half = b.is_door_top() as u8;
        push_door(out, art, frame, half, open, (out_by, slides), jambs, light);
    }
}

/// Smoothly from 0 to 1 while `t` goes from `a` to `b`.
fn ease(t: f32, a: f32, b: f32) -> f32 {
    let t = ((t - a) / (b - a)).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// Half an automatic door, its lower (0) or its upper (1), about the middle
/// of its block. It's walked through along x. `way`: to which side of the
/// wall it comes out, and how far each leaf slides along that. `jambs`: which
/// sides of the frame it has.
#[allow(clippy::too_many_arguments)]
fn push_door(out: &mut ModelBatch, art: &ItemArt, frame: Affine3A, half: u8, open: f32, way: (f32, [f32; 2]), jambs: [bool; 2], light: u32) {
    let leaf = art.faces(blocks::AUTO_DOOR.with_variant(half * 8))[2] as u32;
    let wood = art.faces(blocks::HARDWOOD_PLANKS)[2] as u32;
    let (out_by, slides) = way;
    for (i, slides) in slides.into_iter().enumerate() {
        let z = i as f32 * 0.5 - 0.25 + slides * ease(open, 0.3, 1.0);
        // Clear of the wall, which is half a block from the middle.
        let at = Vec3::new(out_by * 0.605 * ease(open, 0.0, 0.45), 0.0, z);
        push_part(out, frame, at, Vec3::new(1.5 / 16.0, 0.499, 0.248), leaf, [0, 0, i as u32 * 8], light);
    }
    for (i, _) in jambs.iter().enumerate().filter(|j| *j.1) {
        push_part(out, frame, Vec3::new(0.0, 0.0, (i as f32 - 0.5) * 15.0 / 16.0), Vec3::new(0.13, 0.5, 0.5 / 16.0), wood, [6, 0, i as u32 * 15], light);
    }
    if half == 1 {
        push_part(out, frame, Vec3::Y * 7.25 / 16.0, Vec3::new(0.14, 0.75 / 16.0, 0.5), wood, [6, 14, 0], light);
    }
}

/// A whole automatic door, shut, half as big as it is.
pub fn push_shut_door(out: &mut ModelBatch, art: &ItemArt) {
    for half in 0..2 {
        let frame = Affine3A::from_scale(Vec3::splat(0.5)) * Affine3A::from_translation(Vec3::Y * half as f32);
        push_door(out, art, frame, half, 0.0, (0.0, [0.0; 2]), [true; 2], 0);
    }
}

/// A windmill, with its axle along `axis` and `turn` gone round.
pub fn push_mill(out: &mut ModelBatch, art: &ItemArt, axis: Vec3, turn: f32) {
    Draw { at: Vec3::ZERO, light: 0 }.mill(out, art, axis, turn);
}

pub fn push_wheel(out: &mut ModelBatch, art: &ItemArt, radius: f32, axis: Vec3) {
    Draw { at: Vec3::ZERO, light: 0 }.wheel(out, art, radius, axis, 0.0);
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
    use oc_core::{BlockStorage, LightStorage, light::LightChanges};
    use std::sync::Arc;

    #[test]
    fn falls_start_and_end_where_they_should_and_then_go() {
        for wet in [false, true] {
            assert_eq!((drop_curve(0.0, wet), drop_curve(1.0, wet)), (0.0, 1.0));
        }
        let mut m = Moving::default();
        let world = VoxelWorld::new();
        m.fall(vec![Fall { from: IVec3::Y * 9, to: IVec3::ZERO, block: blocks::SAND, ticks: 2 }]);
        let (mut dust, art) = (Particles::default(), ItemArt::default());
        m.update(0.01, &world, DVec3::ZERO, 0.0, &Rides::default(), &mut dust, &art);
        assert_eq!(m.falls.len(), 1);
        std::thread::sleep(std::time::Duration::from_millis(150));
        m.update(0.01, &world, DVec3::ZERO, 0.0, &Rides::default(), &mut dust, &art);
        assert!(m.falls.is_empty(), "nothing lingers where the world isn't loaded");
    }

    #[test]
    fn pieces_shed_dust_only_while_they_move() {
        let mut m = Moving::default();
        let (world, art) = (VoxelWorld::new(), ItemArt::default());
        let mut dust = Particles::default();
        m.tumble(vec![Piece { block: blocks::GRASS, delay: 4, path: vec![IVec3::new(0, 9, 0), IVec3::new(1, 1, 0)] }]);
        m.update(0.1, &world, DVec3::ZERO, 0.0, &Rides::default(), &mut dust, &art);
        assert_eq!((dust.len(), m.rubble.len()), (0, 1), "it hasn't let go yet");
        for _ in 0..12 {
            m.update(0.1, &world, DVec3::ZERO, 0.0, &Rides::default(), &mut dust, &art);
        }
        assert!(dust.len() > 6 && m.rubble.is_empty());
        let shed = dust.len();
        m.update(0.1, &world, DVec3::ZERO, 0.0, &Rides::default(), &mut dust, &art);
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

    #[test]
    fn machines_turn_only_while_they_work() {
        let mut world = VoxelWorld::new();
        let (dark, mut news) = (Arc::new(LightStorage::default()), LightChanges::default());
        world.insert_chunk(ChunkPos::new(0, 0, 0), Arc::new(BlockStorage::default()), dark, &mut news);
        let at = |x: i32| IVec3::new(x, 5, 5);
        let all = [blocks::PUMP, blocks::PUMP_ON, blocks::EMBERSTONE_GENERATOR, blocks::EMBERSTONE_GENERATOR.at_work(true), blocks::LIFT_WINCH, blocks::GENERATOR];
        let mut m = Moving::default();
        for (i, b) in all.iter().enumerate() {
            assert!(has_wheels(*b));
            world.set_block(at(i as i32 * 3), *b, &mut news);
        }
        m.set_wheels(ChunkPos::new(0, 0, 0), (0..6).map(|i| at(i * 3)).collect());
        let (art, mut dust) = (ItemArt::default(), Particles::default());
        for _ in 0..200 {
            m.update(0.02, &world, DVec3::ZERO, 1.0, &Rides::default(), &mut dust, &art);
        }
        let speeds: Vec<bool> = m.wheels[&ChunkPos::new(0, 0, 0)].iter().map(|w| w.speed.abs() > 1.0).collect();
        // No lift hangs from the winch, and nothing drives the generator.
        assert_eq!(speeds, [false, true, false, true, false, false]);
        let mut out = ModelBatch::default();
        m.draw(&mut out, &art, &world, &Rides::default(), DVec3::ZERO);
        for b in &out.boxes {
            let [u, v, w] = b.axes.map(|a| Vec3::new(a[0], a[1], a[2]));
            assert!(u.cross(v).dot(w) > 0.0);
        }
    }

    #[test]
    fn doors_glide_from_step_to_step() {
        let mut door = Wheel::new(IVec3::ZERO);
        door.open(0.02, 0);
        let (mut was, mut most) = (0.0f32, 0.0f32);
        // A step every 0.3 s: it's all the way open soon after the last.
        for tick in 1..=80 {
            door.open(0.02, (tick / 15 + 1).min(3) as u8);
            assert!(door.turn >= was);
            most = most.max(door.turn - was);
            was = door.turn;
        }
        assert_eq!(door.turn, 1.0);
        assert!(most < 0.05, "{most}");
        // One that's found open is open at once.
        let mut found = Wheel::new(IVec3::ZERO);
        found.open(0.02, 3);
        assert_eq!(found.turn, 1.0);
    }
}
