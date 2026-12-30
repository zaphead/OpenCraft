//! Animals and what people leave behind when they die: where the server last
//! said they are, smoothed, and drawn from boxes.

use std::f32::consts::{FRAC_PI_2, PI, TAU};

use glam::{DVec3, Vec3};
use oc_core::blocks;
use oc_core::entity::Animal;
use oc_core::world::VoxelWorld;
use oc_protocol::EntityId;
use rustc_hash::FxHashMap;

use crate::fx::{ItemArt, light_at};
use crate::render::{BOX_PART, BoxInstance, Caster, MAX_OCCLUDERS, ModelBatch, ModelInstance};

/// Animals further off than this aren't drawn.
const RANGE: f64 = 110.0;
/// Only those this near cast shadows.
const SHADOWS: f64 = 40.0;
/// How long one takes to fall over, and then lies there.
const DYING: f32 = 0.45;
const GONE: f32 = 0.9;
/// How long a blow shows.
const HURT: f32 = 0.35;

struct Bag {
    target: DVec3,
    pos: DVec3,
    chest: bool,
    phase: f32,
}

struct Beast {
    kind: Animal,
    young: bool,
    shorn: bool,
    target: DVec3,
    pos: DVec3,
    yaw: f32,
    /// Walk cycle, and how much it shows.
    phase: f32,
    stride: f32,
    /// Off the ground, for flapping.
    airborne: f32,
    hurt: f32,
    /// Seconds since it died.
    dying: Option<f32>,
    clock: f32,
}

#[derive(Default)]
pub struct Creatures {
    bags: FxHashMap<EntityId, Bag>,
    beasts: FxHashMap<EntityId, Beast>,
}

impl Creatures {
    pub fn spawn_bag(&mut self, id: EntityId, pos: DVec3, chest: bool) {
        self.bags.insert(id, Bag { target: pos, pos, chest, phase: spread(id) });
    }

    /// Also tells of one that has changed: grown up, or been shorn.
    pub fn spawn_animal(&mut self, id: EntityId, pos: DVec3, kind: Animal, young: bool, shorn: bool) {
        let b = self.beasts.entry(id).or_insert(Beast {
            kind,
            young,
            shorn,
            target: pos,
            pos,
            yaw: spread(id),
            phase: 0.0,
            stride: 0.0,
            airborne: 0.0,
            hurt: 0.0,
            dying: None,
            clock: spread(id),
        });
        (b.kind, b.young, b.shorn, b.target) = (kind, young, shorn, pos);
    }

    pub fn moved(&mut self, id: EntityId, pos: DVec3) {
        if let Some(b) = self.bags.get_mut(&id) {
            b.target = pos;
        } else if let Some(b) = self.beasts.get_mut(&id) {
            b.target = pos;
        }
    }

    /// Puts one right where it's shown, for riding along on a lift.
    pub fn put(&mut self, id: EntityId, pos: DVec3) {
        if let Some(b) = self.bags.get_mut(&id) {
            (b.pos, b.target) = (pos, pos);
        } else if let Some(b) = self.beasts.get_mut(&id) {
            (b.pos, b.target) = (pos, pos);
        }
    }

    pub fn remove(&mut self, id: EntityId) {
        self.bags.remove(&id);
        // The dead are left to fall over first.
        if self.beasts.get(&id).is_some_and(|b| b.dying.is_none()) {
            self.beasts.remove(&id);
        }
    }

    pub fn hurt(&mut self, id: EntityId, died: bool) {
        if let Some(b) = self.beasts.get_mut(&id) {
            b.hurt = HURT;
            if died {
                b.dying.get_or_insert(0.0);
            }
        }
    }

    pub fn update(&mut self, dt: f32) {
        let k = 1.0 - (-dt as f64 * 12.0).exp();
        for b in self.bags.values_mut() {
            b.pos += (b.target - b.pos) * k;
        }
        for b in self.beasts.values_mut() {
            b.update(dt, k);
        }
        self.beasts.retain(|_, b| b.dying.is_none_or(|t| t < GONE));
    }

    /// The nearest living animal along a ray, and how far off it is.
    pub fn aimed_at(&self, from: DVec3, dir: DVec3, reach: f64) -> Option<(EntityId, f64)> {
        self.beasts
            .iter()
            .filter(|(_, b)| b.dying.is_none())
            .filter_map(|(id, b)| {
                let (half, height) = b.kind.size(b.young);
                // Their heads reach past the box they walk in.
                let r = half + 0.12;
                let lo = b.pos - DVec3::new(r, 0.0, r);
                let hi = b.pos + DVec3::new(r, height, r);
                Some((*id, enters(from, dir, lo, hi)?))
            })
            .filter(|(_, d)| *d <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// What it is, for the hint under the crosshair.
    pub fn kind(&self, id: EntityId) -> Option<(Animal, bool, bool)> {
        self.beasts.get(&id).map(|b| (b.kind, b.young, b.shorn))
    }

    pub fn len(&self) -> usize {
        self.beasts.len()
    }

    #[cfg(test)]
    pub fn first(&self) -> Option<(EntityId, DVec3)> {
        self.beasts.iter().map(|(id, b)| (*id, b.pos)).min_by_key(|(id, _)| *id)
    }

    /// Shadows of the nearest few, as many as there's room for.
    pub fn cast(&self, out: &mut ModelBatch, eye: DVec3) {
        let mut near: Vec<(f64, &Beast)> =
            self.beasts.values().map(|b| (b.pos.distance_squared(eye), b)).filter(|(d, _)| *d < SHADOWS * SHADOWS).collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (_, b) in near.into_iter().take(MAX_OCCLUDERS.saturating_sub(out.casters.len())) {
            let (half, height) = b.kind.size(b.young);
            let (half, height) = (half as f32, height as f32);
            let forward = Vec3::new(b.yaw.cos(), 0.0, b.yaw.sin());
            let axes = [forward * half * 1.3, Vec3::Y * height * 0.35, forward.cross(Vec3::Y) * half * 0.8];
            out.casters.push(Caster { center: (b.pos - eye).as_vec3() + Vec3::Y * height * 0.5, axes });
        }
    }

    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3, secs: f32) {
        for b in self.bags.values() {
            let [top, bottom, side] = art.faces(if b.chest { blocks::CHEST } else { blocks::THATCH });
            let half = if b.chest { 0.45 } else { 0.26 };
            let bob = (secs * 1.7 + b.phase).sin() * 0.05;
            let center = (b.pos + DVec3::Y * (half + bob) as f64 - eye).as_vec3();
            out.cubes.push(ModelInstance {
                center: center.to_array(),
                size: half,
                rot: b.phase + (secs * 0.3 + b.phase).sin() * 0.2,
                kind: crate::render::MODEL_CUBE,
                layers: ModelInstance::pack_layers(top, bottom, side),
                light: light_at(world, b.pos + DVec3::Y * 0.5),
                uv_rect: [0.0, 0.0, 1.0, 1.0],
            });
        }
        for b in self.beasts.values() {
            if b.pos.distance_squared(eye) < RANGE * RANGE {
                let light = light_at(world, b.pos + DVec3::Y * 0.6);
                b.draw(out, art, (b.pos - eye).as_vec3(), light);
            }
        }
    }
}

/// Something different for each, 0 to a full turn.
fn spread(id: EntityId) -> f32 {
    (id.wrapping_mul(0x9E37_79B9) % 628) as f32 / 100.0
}

/// How far along a ray it enters a box.
pub fn enters(from: DVec3, dir: DVec3, lo: DVec3, hi: DVec3) -> Option<f64> {
    let inv = dir.recip();
    let (a, b) = ((lo - from) * inv, (hi - from) * inv);
    let (near, far) = (a.min(b).max_element(), a.max(b).min_element());
    (near <= far && far > 0.0).then_some(near.max(0.0))
}

/// How a part moves.
#[derive(Clone, Copy, PartialEq)]
enum Limb {
    Body,
    Head,
    /// Swinging one way or the other.
    Leg(f32),
    /// On the right (1) or left (-1).
    Wing(f32),
}

/// A box in pixels, from between the feet: forward, up and to the right.
struct Part {
    lo: [f32; 3],
    hi: [f32; 3],
    skin: &'static str,
    limb: Limb,
}

const fn part(lo: [f32; 3], hi: [f32; 3], skin: &'static str, limb: Limb) -> Part {
    Part { lo, hi, skin, limb }
}

use Limb::{Body, Head, Leg, Wing};

const COW: &[Part] = &[
    part([-10.0, 9.0, -6.0], [8.0, 19.0, 6.0], "cow_hide", Body),
    part([8.0, 12.0, -4.0], [14.0, 20.0, 4.0], "cow_face", Head),
    part([14.0, 12.0, -3.0], [15.5, 15.5, 3.0], "snout", Head),
    part([12.9, 16.0, -4.1], [14.1, 17.5, -2.5], "dark", Head),
    part([12.9, 16.0, 2.5], [14.1, 17.5, 4.1], "dark", Head),
    part([9.5, 19.0, -6.0], [11.0, 21.5, -4.0], "sheep_skin", Head),
    part([9.5, 19.0, 4.0], [11.0, 21.5, 6.0], "sheep_skin", Head),
    part([-11.0, 9.0, -0.5], [-10.0, 18.0, 0.5], "cow_face", Body),
    part([-6.0, 8.0, -2.5], [-2.0, 9.0, 2.5], "pig_hide", Body),
    part([4.0, 0.0, 2.0], [8.0, 9.0, 6.0], "cow_hide", Leg(1.0)),
    part([4.0, 0.0, -6.0], [8.0, 9.0, -2.0], "cow_hide", Leg(-1.0)),
    part([-10.0, 0.0, 2.0], [-6.0, 9.0, 6.0], "cow_hide", Leg(-1.0)),
    part([-10.0, 0.0, -6.0], [-6.0, 9.0, -2.0], "cow_hide", Leg(1.0)),
];

const SHEEP_FACE: [Part; 7] = [
    part([7.0, 12.0, -3.0], [13.0, 18.0, 3.0], "sheep_skin", Head),
    part([12.1, 15.0, -3.1], [13.1, 16.5, -1.7], "dark", Head),
    part([12.1, 15.0, 1.7], [13.1, 16.5, 3.1], "dark", Head),
    part([4.0, 0.0, 2.0], [7.0, 9.0, 5.0], "sheep_skin", Leg(1.0)),
    part([4.0, 0.0, -5.0], [7.0, 9.0, -2.0], "sheep_skin", Leg(-1.0)),
    part([-8.0, 0.0, 2.0], [-5.0, 9.0, 5.0], "sheep_skin", Leg(-1.0)),
    part([-8.0, 0.0, -5.0], [-5.0, 9.0, -2.0], "sheep_skin", Leg(1.0)),
];
const FLEECE: &[Part] = &[
    part([-9.0, 7.0, -6.0], [8.0, 18.0, 6.0], "wool", Body),
    part([6.0, 15.5, -3.6], [11.0, 19.2, 3.6], "wool", Head),
];
const SHORN: &[Part] = &[part([-8.0, 8.0, -4.5], [7.0, 16.0, 4.5], "sheep_skin", Body)];

const PIG: &[Part] = &[
    part([-9.0, 5.0, -5.0], [7.0, 13.0, 5.0], "pig_hide", Body),
    part([6.0, 6.0, -4.0], [13.0, 14.0, 4.0], "pig_hide", Head),
    part([13.0, 7.0, -2.0], [14.2, 10.0, 2.0], "snout", Head),
    part([13.9, 8.0, -1.4], [14.4, 9.0, -0.5], "dark", Head),
    part([13.9, 8.0, 0.5], [14.4, 9.0, 1.4], "dark", Head),
    part([12.1, 10.5, -4.1], [13.1, 12.0, -2.8], "dark", Head),
    part([12.1, 10.5, 2.8], [13.1, 12.0, 4.1], "dark", Head),
    part([8.0, 14.0, -4.2], [9.0, 16.0, -2.0], "snout", Head),
    part([8.0, 14.0, 2.0], [9.0, 16.0, 4.2], "snout", Head),
    part([3.0, 0.0, 1.0], [6.5, 5.0, 4.8], "pig_hide", Leg(1.0)),
    part([3.0, 0.0, -4.8], [6.5, 5.0, -1.0], "pig_hide", Leg(-1.0)),
    part([-8.5, 0.0, 1.0], [-5.0, 5.0, 4.8], "pig_hide", Leg(-1.0)),
    part([-8.5, 0.0, -4.8], [-5.0, 5.0, -1.0], "pig_hide", Leg(1.0)),
];

const CHICKEN: &[Part] = &[
    part([-4.0, 3.5, -2.5], [3.0, 8.5, 2.5], "feathers", Body),
    part([-6.0, 6.5, -1.5], [-4.0, 10.0, 1.5], "feathers", Body),
    part([2.0, 7.0, -1.5], [5.0, 12.0, 1.5], "feathers", Head),
    part([5.0, 9.0, -1.0], [6.6, 10.0, 1.0], "beak", Head),
    part([2.5, 12.0, -0.5], [4.5, 13.2, 0.5], "comb", Head),
    part([4.6, 7.8, -0.6], [5.4, 9.0, 0.6], "comb", Head),
    part([4.0, 10.2, -1.6], [4.9, 11.0, 1.6], "dark", Head),
    part([-3.0, 4.5, 2.5], [2.0, 8.0, 3.4], "feathers", Wing(1.0)),
    part([-3.0, 4.5, -3.4], [2.0, 8.0, -2.5], "feathers", Wing(-1.0)),
    part([-0.8, 0.0, 0.8], [0.4, 3.5, 1.8], "beak", Leg(1.0)),
    part([-0.8, 0.0, -1.8], [0.4, 3.5, -0.8], "beak", Leg(-1.0)),
];

const FOX: &[Part] = &[
    part([-6.0, 4.5, -2.5], [5.0, 9.5, 2.5], "fox_hide", Body),
    part([-5.0, 4.0, -1.8], [5.4, 5.5, 1.8], "feathers", Body),
    part([5.0, 6.5, -3.0], [10.0, 11.5, 3.0], "fox_hide", Head),
    part([10.0, 6.6, -1.3], [13.0, 8.6, 1.3], "feathers", Head),
    part([12.6, 7.6, -0.6], [13.4, 8.8, 0.6], "dark", Head),
    part([9.2, 8.8, -3.1], [10.1, 10.0, -1.9], "dark", Head),
    part([9.2, 8.8, 1.9], [10.1, 10.0, 3.1], "dark", Head),
    part([6.0, 11.5, -3.0], [7.2, 14.0, -1.0], "fox_hide", Head),
    part([6.0, 11.5, 1.0], [7.2, 14.0, 3.0], "fox_hide", Head),
    part([-13.0, 5.5, -1.7], [-6.0, 9.0, 1.7], "fox_hide", Body),
    part([-16.0, 6.0, -1.3], [-13.0, 8.5, 1.3], "feathers", Body),
    part([2.5, 0.0, 0.7], [4.5, 4.6, 2.3], "dark", Leg(1.0)),
    part([2.5, 0.0, -2.3], [4.5, 4.6, -0.7], "dark", Leg(-1.0)),
    part([-5.5, 0.0, 0.7], [-3.5, 4.6, 2.3], "dark", Leg(-1.0)),
    part([-5.5, 0.0, -2.3], [-3.5, 4.6, -0.7], "dark", Leg(1.0)),
];

const GOAT: &[Part] = &[
    part([-8.0, 7.5, -4.0], [6.0, 15.5, 4.0], "goat_hide", Body),
    part([-7.0, 6.0, -3.4], [5.0, 8.0, 3.4], "feathers", Body),
    part([4.5, 12.0, -2.4], [8.5, 19.0, 2.4], "goat_hide", Head),
    part([7.0, 15.0, -2.2], [13.0, 19.4, 2.2], "goat_hide", Head),
    part([10.0, 11.8, -0.9], [12.0, 15.0, 0.9], "feathers", Head),
    part([12.4, 15.6, -1.2], [13.3, 16.8, 1.2], "snout", Head),
    part([10.6, 17.3, -2.4], [11.7, 18.4, -1.6], "dark", Head),
    part([10.6, 17.3, 1.6], [11.7, 18.4, 2.4], "dark", Head),
    part([7.2, 19.4, -2.1], [9.0, 22.4, -0.8], "horn", Head),
    part([7.2, 19.4, 0.8], [9.0, 22.4, 2.1], "horn", Head),
    part([4.8, 21.4, -2.1], [7.2, 23.0, -0.8], "horn", Head),
    part([4.8, 21.4, 0.8], [7.2, 23.0, 2.1], "horn", Head),
    part([7.2, 17.4, -4.4], [8.6, 18.6, -2.2], "goat_hide", Head),
    part([7.2, 17.4, 2.2], [8.6, 18.6, 4.4], "goat_hide", Head),
    part([-9.6, 13.0, -1.0], [-8.0, 16.5, 1.0], "feathers", Body),
    part([2.5, 0.0, 1.2], [5.0, 7.6, 3.6], "goat_hide", Leg(1.0)),
    part([2.5, 0.0, -3.6], [5.0, 7.6, -1.2], "goat_hide", Leg(-1.0)),
    part([-7.0, 0.0, 1.2], [-4.5, 7.6, 3.6], "goat_hide", Leg(-1.0)),
    part([-7.0, 0.0, -3.6], [-4.5, 7.6, -1.2], "goat_hide", Leg(1.0)),
];

const SNAIL: &[Part] = &[
    part([-12.0, 0.0, -4.0], [9.0, 3.5, 4.0], "snail_skin", Body),
    part([-15.0, 0.0, -2.4], [-12.0, 2.0, 2.4], "snail_skin", Body),
    part([7.0, 1.5, -3.2], [13.0, 8.0, 3.2], "snail_skin", Head),
    // A shell wound inwards, on both sides.
    part([-9.0, 3.5, -4.6], [6.0, 16.5, 4.6], "snail_shell", Body),
    part([-7.0, 5.5, -5.8], [4.0, 14.5, 5.8], "shell_dark", Body),
    part([-5.0, 7.5, -6.8], [2.0, 12.5, 6.8], "snail_shell", Body),
    part([-3.0, 9.0, -7.5], [0.0, 11.5, 7.5], "shell_dark", Body),
    part([-6.5, 16.5, -3.6], [3.5, 18.5, 3.6], "snail_shell", Body),
    part([11.0, 8.0, -2.6], [12.0, 13.0, -1.6], "snail_skin", Head),
    part([11.0, 8.0, 1.6], [12.0, 13.0, 2.6], "snail_skin", Head),
    part([10.6, 13.0, -3.0], [12.4, 14.8, -1.2], "dark", Head),
    part([10.6, 13.0, 1.2], [12.4, 14.8, 3.0], "dark", Head),
];

/// Metres to a pixel.
const PX: f32 = 1.0 / 16.0;

impl Beast {
    fn update(&mut self, dt: f32, k: f64) {
        let before = self.pos;
        self.pos += (self.target - self.pos) * k;
        self.clock += dt;
        self.hurt = (self.hurt - dt).max(0.0);
        if let Some(t) = &mut self.dying {
            *t += dt;
            return;
        }
        let step = (self.pos - before).as_vec3();
        let along = step.with_y(0.0).length();
        let speed = along / dt.max(1e-4);
        let size = if self.young { 0.55 } else { 1.0 };
        let pace = match self.kind {
            Animal::Chicken => 13.0,
            Animal::Fox => 9.0,
            _ => 7.0,
        };
        self.phase = (self.phase + along * pace / size) % TAU;
        let ease = 1.0 - (-dt * 9.0).exp();
        self.stride += ((speed / 1.2).min(1.0) - self.stride) * ease;
        self.airborne += ((step.y.abs() / dt.max(1e-4) > 1.0) as u8 as f32 - self.airborne) * ease;
        if speed > 0.25 {
            let want = step.z.atan2(step.x);
            let turn = (want - self.yaw + PI).rem_euclid(TAU) - PI;
            self.yaw += turn * (1.0 - (-dt * 7.0).exp());
        }
    }

    fn draw(&self, out: &mut ModelBatch, art: &ItemArt, at: Vec3, light: u32) {
        let forward = Vec3::new(self.yaw.cos(), 0.0, self.yaw.sin());
        let right = forward.cross(Vec3::Y);
        // The dead tip over onto their side.
        let tip = self.dying.map_or(0.0, |t| (t / DYING).min(1.0).powi(2) * FRAC_PI_2);
        let up = Vec3::Y * tip.cos() + right * tip.sin();
        let across = right * tip.cos() - Vec3::Y * tip.sin();
        let half_width = self.kind.size(self.young).0 as f32;
        let at = at + Vec3::Y * (half_width * tip.sin());
        // A blow reddens it.
        let light = if self.hurt > 0.0 || self.dying.is_some() { light & 0xF000 | 0x0F00 } else { light };
        let scale = PX * if self.young { 0.55 } else { 1.0 };
        let sets: [&[Part]; 2] = match self.kind {
            Animal::Cow => [COW, &[]],
            Animal::Pig => [PIG, &[]],
            Animal::Chicken => [CHICKEN, &[]],
            Animal::Fox => [FOX, &[]],
            Animal::Goat => [GOAT, &[]],
            Animal::Snail => [SNAIL, &[]],
            Animal::Sheep => [&SHEEP_FACE, if self.shorn { SHORN } else { FLEECE }],
        };
        for (i, p) in sets.iter().flat_map(|s| s.iter()).enumerate() {
            // Turned about where it joins on.
            let (pivot, pitch, roll) = match p.limb {
                Body => (Vec3::ZERO, 0.0, 0.0),
                Head => (self.neck(), (self.clock * 0.9).sin() * 0.05 + self.stride * self.phase.sin() * 0.05, 0.0),
                Leg(side) => {
                    let hip = Vec3::new((p.lo[0] + p.hi[0]) * 0.5, p.hi[1], 0.0);
                    (hip, self.phase.sin() * 0.65 * side * self.stride, 0.0)
                }
                Wing(side) => {
                    let flap = (0.1 + (self.clock * 38.0).sin().abs() * 1.2) * self.airborne;
                    (Vec3::new(0.0, p.hi[1], side * 2.5), 0.0, -side * flap)
                }
            };
            let big = if p.limb == Head && self.young { 1.25 } else { 1.0 };
            let (lo, hi) = (Vec3::from(p.lo), Vec3::from(p.hi));
            let (sp, cp) = pitch.sin_cos();
            let (sr, cr) = roll.sin_cos();
            // The part's own forward, up and right, in the animal's terms.
            let axes = [Vec3::new(cp, sp, 0.0), Vec3::new(-sp * cr, cp * cr, sr), Vec3::new(sp * sr, -cp * sr, cr)];
            let mid = ((lo + hi) * 0.5 - pivot) * big;
            let mid = pivot + axes[0] * mid.x + axes[1] * mid.y + axes[2] * mid.z;
            let world = |v: Vec3| forward * v.x + up * v.y + across * v.z;
            let half = (hi - lo) * 0.5 * big * scale;
            let layer = art.extra(p.skin) as u32;
            let pack = |v: [f32; 3]| v[0] as u32 & 63 | (v[1] as u32 & 63) << 6 | (v[2] as u32 & 63) << 12;
            let dims = pack((hi - lo).max(Vec3::ONE).round().to_array());
            // Each part shows its own patch of the hide.
            let patch = pack([(i * 5 % 16) as f32, p.lo[1], (i * 3 % 16) as f32]);
            let faces = layer | layer << 10 | layer << 20;
            let axes = [world(axes[0]) * half.x, world(axes[1]) * half.y, world(axes[2]) * half.z];
            out.boxes.push(BoxInstance::new(at + world(mid) * scale, axes, light, [BOX_PART, faces, dims, patch]));
        }
    }

    fn neck(&self) -> Vec3 {
        match self.kind {
            Animal::Cow => Vec3::new(8.0, 16.0, 0.0),
            Animal::Sheep => Vec3::new(7.0, 14.0, 0.0),
            Animal::Pig => Vec3::new(6.0, 10.0, 0.0),
            Animal::Chicken => Vec3::new(3.0, 7.0, 0.0),
            Animal::Fox => Vec3::new(5.0, 8.5, 0.0),
            Animal::Goat => Vec3::new(5.0, 13.5, 0.0),
            Animal::Snail => Vec3::new(7.0, 3.0, 0.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn animals_stand_on_the_ground_and_fit_their_boxes() {
        for kind in Animal::ALL {
            for young in [false, true] {
                let mut c = Creatures::default();
                c.spawn_animal(1, DVec3::ZERO, kind, young, false);
                let mut out = ModelBatch::default();
                c.draw(&mut out, &ItemArt::default(), &VoxelWorld::new(), DVec3::ZERO, 0.0);
                let (mut low, mut high) = (f32::MAX, f32::MIN);
                for b in &out.boxes {
                    let [u, v, w] = b.axes.map(|a| Vec3::new(a[0], a[1], a[2]));
                    // Back faces are culled, so a mirrored box would show its inside.
                    assert!(u.cross(v).dot(w) > 0.0, "{} is inside out", kind.name());
                    let r = u.y.abs() + v.y.abs() + w.y.abs();
                    (low, high) = (low.min(b.center[1] - r), high.max(b.center[1] + r));
                }
                let height = kind.size(young).1 as f32;
                assert!(low.abs() < 0.05, "{} stands at {low}", kind.name());
                assert!((height * 0.75..height * 1.4).contains(&high), "{} is {high} tall in a box of {height}", kind.name());
            }
        }
    }

    #[test]
    fn rays_find_the_nearest_living_animal() {
        let mut c = Creatures::default();
        c.spawn_animal(1, DVec3::new(4.0, 0.0, 0.0), Animal::Cow, false, false);
        c.spawn_animal(2, DVec3::new(2.0, 0.0, 0.0), Animal::Pig, false, false);
        let aim = |c: &Creatures, reach| c.aimed_at(DVec3::Y * 0.5, DVec3::X, reach).map(|(id, _)| id);
        assert_eq!((aim(&c, 5.0), aim(&c, 1.0)), (Some(2), None));
        c.hurt(2, true);
        c.remove(2);
        assert_eq!(aim(&c, 5.0), Some(1), "it died");
        assert_eq!(c.len(), 2, "and is still falling over");
        c.update(1.0);
        assert_eq!(c.len(), 1);
    }
}
