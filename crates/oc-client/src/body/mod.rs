//! The player's body: an original blocky explorer built from oriented boxes
//! and animated procedurally (walk cycle, swings, sneaking, head look), plus
//! the first-person arm. Everything is emitted camera-relative into a
//! [`ModelBatch`].

pub mod skin;

use std::f32::consts::{FRAC_PI_2, PI};

use glam::{Affine3A, DVec3, Mat3, Quat, Vec3};
use oc_core::block::Shape;
use oc_core::ItemStack;
use oc_core::physics::{PLAYER_HEIGHT, PlayerState};

use crate::fx::ItemArt;
use crate::render::{BOX_BLOCK, BOX_SKIN, BOX_SPRITE, BOX_VIEWMODEL, BoxInstance, Caster, ModelBatch, ModelInstance};
use skin::Part;

/// Metres per model pixel: the body is 28 pixels tall.
pub const PX: f32 = PLAYER_HEIGHT as f32 / 28.0;
/// Blocks walked per full stride (two steps).
const STRIDE: f32 = 1.7;
/// How far the head turns before the body follows when standing still.
const MAX_NECK: f32 = 0.9;
const SWING_SECS: f32 = 0.28;
const EQUIP_SECS: f32 = 0.22;
const WALK_SPEED: f32 = 4.3;

/// What the hand holds, as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Held {
    Empty,
    /// A block: its top, bottom and side layers.
    Block([u16; 3]),
    /// A flat item (tools, sticks, torches): its layer.
    Sprite(u16),
}

impl Held {
    pub fn of(stack: Option<&ItemStack>, art: &ItemArt) -> Self {
        let Some(stack) = stack else { return Held::Empty };
        match stack.item.block() {
            Some(b) if b.def().shape == Shape::Cube => Held::Block(art.faces(b)),
            Some(b) => Held::Sprite(art.faces(b)[2]),
            None => Held::Sprite(art.sprite(stack.item)),
        }
    }
}

/// Smoothed animation state, advanced every frame.
#[derive(Debug, Default)]
pub struct Animator {
    started: bool,
    body_yaw: f32,
    phase: f32,
    amount: f32,
    sneak: f32,
    air: f32,
    /// Swing progress 0..1; 1 when idle.
    swing: f32,
    equip: f32,
    time: f32,
    prev_feet: Option<DVec3>,
}

/// One frame's pose.
#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub body_yaw: f32,
    /// Head yaw relative to the body.
    pub head_yaw: f32,
    pub head_pitch: f32,
    /// Walk cycle angle and strength (0 standing, 1 walking, more sprinting).
    pub phase: f32,
    pub amount: f32,
    pub sneak: f32,
    /// Airborne or flying, 0..1.
    pub air: f32,
    pub swing: f32,
    pub equip: f32,
    pub time: f32,
}

fn approach(current: f32, target: f32, rate: f32, dt: f32) -> f32 {
    current + (target - current) * (1.0 - (-rate * dt).exp())
}

fn wrap_angle(a: f32) -> f32 {
    (a + PI).rem_euclid(2.0 * PI) - PI
}

impl Animator {
    /// `look_yaw` is where the player looks; `busy` (mining, placing, aiming
    /// over the shoulder) turns the body to face it.
    pub fn update(&mut self, dt: f32, feet: DVec3, state: &PlayerState, look_yaw: f32, busy: bool) {
        if !self.started {
            self.started = true;
            self.body_yaw = look_yaw;
            self.swing = 1.0;
            self.equip = 1.0;
        }
        let step = self.prev_feet.map_or(DVec3::ZERO, |p| feet - p);
        self.prev_feet = Some(feet);
        // Teleports shouldn't spin the legs.
        let horizontal = if step.length() > 4.0 { 0.0 } else { step.with_y(0.0).length() as f32 };
        let speed = horizontal / dt.max(1e-4);
        let grounded = state.on_ground && !state.flying;
        if grounded || state.in_water {
            self.phase = (self.phase + horizontal * 2.0 * PI / STRIDE).rem_euclid(4.0 * PI);
        }
        let target = if grounded { (speed / WALK_SPEED).min(1.35) } else { 0.0 };
        self.amount = approach(self.amount, target, 12.0, dt);
        self.air = approach(self.air, if grounded { 0.0 } else { 1.0 }, 8.0, dt);
        self.sneak = approach(self.sneak, if state.sneaking { 1.0 } else { 0.0 }, 14.0, dt);

        let diff = wrap_angle(look_yaw - self.body_yaw);
        if speed > 0.4 || busy {
            self.body_yaw += diff * (1.0 - (-12.0 * dt).exp());
        } else if diff.abs() > MAX_NECK {
            self.body_yaw = look_yaw - MAX_NECK * diff.signum();
        }
        self.body_yaw = wrap_angle(self.body_yaw);
        self.swing = (self.swing + dt / SWING_SECS).min(1.0);
        self.equip = (self.equip + dt / EQUIP_SECS).min(1.0);
        self.time += dt;
    }

    /// Starts an arm swing, unless one is still in its first half.
    pub fn swing(&mut self) {
        if self.swing >= 0.5 {
            self.swing = 0.0;
        }
    }

    pub fn swinging(&self) -> bool {
        self.swing < 1.0
    }

    /// The held item changed: dip the first-person arm and bring it back.
    pub fn equip(&mut self) {
        self.equip = 0.0;
    }

    pub fn pose(&self, look_yaw: f32, pitch: f32) -> Pose {
        Pose {
            body_yaw: self.body_yaw,
            head_yaw: wrap_angle(look_yaw - self.body_yaw),
            head_pitch: pitch.clamp(-1.4, 1.4),
            phase: self.phase,
            amount: self.amount,
            sneak: self.sneak,
            air: self.air,
            swing: self.swing,
            equip: self.equip,
            time: self.time,
        }
    }
}

/// Swing curve: quick out, slower back.
fn swing_curve(s: f32) -> f32 {
    if s >= 1.0 { 0.0 } else { (PI * s.sqrt()).sin() }
}

fn rx(a: f32) -> Quat {
    Quat::from_rotation_x(a)
}

fn ry(a: f32) -> Quat {
    Quat::from_rotation_y(a)
}

fn rz(a: f32) -> Quat {
    Quat::from_rotation_z(a)
}

/// A child frame: rotate by `rot` about a pivot `pivot` (in model pixels).
fn joint(parent: Affine3A, pivot: Vec3, rot: Quat) -> Affine3A {
    parent * Affine3A::from_rotation_translation(rot, pivot * PX)
}

/// Centre and half-extent axes of a box of `size` (pixels) at `offset`
/// (pixels) in `frame`.
fn place(frame: Affine3A, offset: Vec3, size: Vec3) -> (Vec3, [Vec3; 3]) {
    let half = size * PX * 0.5;
    let center = frame.transform_point3(offset * PX);
    let axes = [
        frame.transform_vector3(Vec3::X) * half.x,
        frame.transform_vector3(Vec3::Y) * half.y,
        frame.transform_vector3(Vec3::Z) * half.z,
    ];
    (center, axes)
}

fn skin_box(center: Vec3, axes: [Vec3; 3], part: &Part, light: u32, skin_layer: u16, flags: u32) -> BoxInstance {
    let (origin, dims) = part.tex_words();
    BoxInstance::new(center, axes, light, [BOX_SKIN | flags, origin, dims, skin_layer as u32])
}

fn item_box(held: Held, frame: Affine3A, light: u32, flags: u32) -> Option<BoxInstance> {
    let (mode, layers, size) = match held {
        Held::Empty => return None,
        Held::Block([t, b, s]) => (BOX_BLOCK, ModelInstance::pack_layers(t, b, s), Vec3::ONE),
        Held::Sprite(l) => (BOX_SPRITE, ModelInstance::pack_layers(l, l, l), Vec3::new(1.0, 1.0, 0.0)),
    };
    let axes = [frame.transform_vector3(Vec3::X) * size.x * 0.5, frame.transform_vector3(Vec3::Y) * size.y * 0.5, frame.transform_vector3(Vec3::Z) * 0.5];
    let axes = if mode == BOX_SPRITE { [axes[0], axes[1], axes[2] * 0.02] } else { axes };
    Some(BoxInstance::new(frame.translation.into(), axes, light, [mode | flags, layers, 0, 0]))
}

/// Where the body's parts are this frame.
struct Rig {
    torso: Affine3A,
    head: Affine3A,
    arm_r: Affine3A,
    arm_l: Affine3A,
    leg_r: Affine3A,
    leg_l: Affine3A,
}

fn rig(pose: &Pose, feet_rel: Vec3, holding: bool) -> Rig {
    let walk = pose.phase.sin() * 0.85 * pose.amount * (1.0 - pose.air);
    let lean = pose.sneak * 0.45;
    let swing = swing_curve(pose.swing);
    let root = Affine3A::from_rotation_translation(ry(pose.body_yaw), feet_rel - Vec3::Y * (pose.sneak * 1.6 * PX));
    // The torso twists toward the swinging arm.
    let torso = joint(root, Vec3::new(0.0, 11.0, 0.0), ry(-swing * 0.25) * rx(-lean));
    let head = joint(torso, Vec3::new(0.0, 10.0, 0.0), ry(pose.head_yaw + swing * 0.25) * rx(pose.head_pitch + lean));

    let sway = (pose.time * 1.3).sin() * 0.03;
    let air_spread = pose.air * 0.18;
    let hold = if holding { 0.35 } else { 0.0 };
    let reach = pose.sneak * 0.25;
    let arm_r = joint(torso, Vec3::new(6.05, 9.0, 0.0), rx(-walk * 0.8 + hold + reach + swing * 1.5) * rz(0.05 + sway + air_spread - swing * 0.3));
    let arm_l = joint(torso, Vec3::new(-6.05, 9.0, 0.0), rx(walk * 0.8 + reach) * rz(-0.05 - sway - air_spread));
    // Flying: legs trail a little, swaying.
    let dangle = pose.air * (0.12 + (pose.time * 2.0).sin() * 0.05);
    let leg_r = joint(root, Vec3::new(2.0, 11.0, 0.0), rx(walk - dangle - pose.sneak * 0.15) * rz(pose.air * 0.04));
    let leg_l = joint(root, Vec3::new(-2.0, 11.0, 0.0), rx(-walk - dangle * 0.6 - pose.sneak * 0.15) * rz(-pose.air * 0.04));
    Rig { torso, head, arm_r, arm_l, leg_r, leg_l }
}

fn size(p: &Part) -> Vec3 {
    Vec3::new(p.w as f32, p.h as f32, p.d as f32)
}

/// Adds the body at `feet_rel` (camera-relative feet). Every part casts
/// traced shadows; `visible` draws it too (first person keeps only the
/// shadow). Returns the camera-relative position of the right hand.
pub fn push_body(out: &mut ModelBatch, pose: &Pose, feet_rel: Vec3, light: u32, skin_layer: u16, held: Held, visible: bool) -> Vec3 {
    let r = rig(pose, feet_rel, held != Held::Empty);
    let parts: [(Affine3A, Vec3, &Part); 8] = [
        (r.torso, Vec3::new(0.0, 5.0, 0.0), &skin::TORSO),
        (r.head, Vec3::new(0.0, 3.5, 0.0), &skin::HEAD),
        (r.arm_r, Vec3::new(0.0, -4.0, 0.0), &skin::ARM_R),
        (r.arm_l, Vec3::new(0.0, -4.0, 0.0), &skin::ARM_L),
        (r.leg_r, Vec3::new(0.0, -5.5, 0.0), &skin::LEG_R),
        (r.leg_l, Vec3::new(0.0, -5.5, 0.0), &skin::LEG_L),
        (r.torso, Vec3::new(0.0, 5.5, 4.0), &skin::PACK),
        (r.torso, Vec3::new(0.0, 9.5, 0.0), &skin::SCARF),
    ];
    for (frame, offset, part) in parts {
        let (center, axes) = place(frame, offset, size(part));
        out.casters.push(Caster { center, axes });
        if visible {
            out.boxes.push(skin_box(center, axes, part, light, skin_layer, 0));
        }
    }
    let hand = r.arm_r.transform_point3(Vec3::new(0.0, -9.0, -1.0) * PX);
    if visible {
        let frame = match held {
            Held::Block(_) => joint(r.arm_r, Vec3::new(0.0, -9.5, -2.5), ry(0.6)) * Affine3A::from_scale(Vec3::splat(0.22)),
            // Tools sit in the fist pointing forward, seen edge-on from the
            // front and in profile from the side.
            _ => joint(r.arm_r, Vec3::new(0.0, -9.0, -3.0), rx(-FRAC_PI_2) * ry(FRAC_PI_2) * rz(PI * 0.25)) * Affine3A::from_scale(Vec3::splat(0.6)),
        };
        out.boxes.extend(item_box(held, frame, light, 0));
    }
    hand
}

/// Adds the first-person arm and held item for a camera looking along
/// `fwd`. Returns the camera-relative position of the hand.
pub fn push_viewmodel(out: &mut ModelBatch, pose: &Pose, fwd: Vec3, light: u32, skin_layer: u16, held: Held) -> Vec3 {
    let right = fwd.cross(Vec3::Y).normalize_or(Vec3::X);
    let up = right.cross(fwd).normalize_or(Vec3::Y);
    let cam = Affine3A::from_mat3(Mat3::from_cols(right, up, -fwd));
    let s = pose.swing;
    let g = swing_curve(s);
    let f = if s >= 1.0 { 0.0 } else { (PI * s).sin() };
    let bob = pose.amount.min(1.0) * (1.0 - pose.air);
    let dip = (1.0 - pose.equip).powi(2) * 0.45;
    let offset = Vec3::new(
        -0.16 * g + 0.022 * (pose.phase * 0.5).sin() * bob,
        0.06 * (2.0 * PI * s.sqrt()).sin() - 0.018 * (pose.phase * 0.5).cos().abs() * bob - dip,
        -0.12 * f,
    );
    let hand = cam * Affine3A::from_rotation_translation(ry(0.35 * g) * rx(-0.7 * f), offset);
    let arm = joint(hand, Vec3::new(0.50, -0.62, -0.34) / PX, ry(0.30) * rx(1.62) * rz(0.1));
    let (center, axes) = place(arm, Vec3::new(0.0, -4.0, 0.0), size(&skin::ARM_R));
    out.boxes.push(skin_box(center, axes, &skin::ARM_R, light, skin_layer, BOX_VIEWMODEL));
    let item = match held {
        Held::Block(_) => {
            Affine3A::from_rotation_translation(ry(0.75) * rx(0.12), Vec3::new(0.40, -0.36, -0.80)) * Affine3A::from_scale(Vec3::splat(0.22))
        }
        // Seen from behind (mirrored), so the handle runs down into the fist
        // and the head points up and away.
        _ => {
            Affine3A::from_rotation_translation(ry(PI - 0.45) * rz(-0.1), Vec3::new(0.38, -0.27, -0.78)) * Affine3A::from_scale(Vec3::splat(0.34))
        }
    };
    out.boxes.extend(item_box(held, hand * item, light, BOX_VIEWMODEL));
    hand.transform_point3(Vec3::new(0.38, -0.32, -0.78))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn standing() -> Pose {
        Animator::default().pose(0.0, 0.0)
    }

    #[test]
    fn standing_body_fills_the_player_box() {
        let mut out = ModelBatch::default();
        push_body(&mut out, &standing(), Vec3::ZERO, 0, 0, Held::Empty, true);
        assert_eq!(out.boxes.len(), 8);
        assert_eq!(out.casters.len(), 8);
        let mut lo = Vec3::splat(f32::MAX);
        let mut hi = Vec3::splat(f32::MIN);
        for c in &out.casters {
            let e = c.axes[0].abs() + c.axes[1].abs() + c.axes[2].abs();
            lo = lo.min(c.center - e);
            hi = hi.max(c.center + e);
        }
        assert!(lo.y.abs() < 1e-3, "feet on the ground: {lo}");
        assert!((hi.y - PLAYER_HEIGHT as f32).abs() < 0.02, "head at the top: {hi}");
        // Roughly the width of the collision box, plus the arms and pack.
        assert!(hi.x - lo.x < 1.1 && hi.z - lo.z < 0.7, "{lo} {hi}");
    }

    #[test]
    fn body_faces_where_it_looks() {
        // Looking along +X (yaw -90 degrees): the nose is the head's -Z face.
        let mut a = Animator::default();
        let s = PlayerState { on_ground: true, ..Default::default() };
        let yaw = -FRAC_PI_2;
        a.update(1.0 / 60.0, DVec3::ZERO, &s, yaw, false);
        let mut out = ModelBatch::default();
        push_body(&mut out, &a.pose(yaw, 0.0), Vec3::ZERO, 0, 0, Held::Empty, false);
        let head = out.casters[1];
        let front = -head.axes[2].normalize();
        assert!(front.x > 0.99, "{front}");
    }

    #[test]
    fn walking_swings_legs_and_standing_turns_only_the_head() {
        let mut a = Animator::default();
        let s = PlayerState { on_ground: true, ..Default::default() };
        let mut feet = DVec3::ZERO;
        for _ in 0..30 {
            feet.z -= 4.3 / 60.0;
            a.update(1.0 / 60.0, feet, &s, 0.0, false);
        }
        assert!(a.amount > 0.8);
        // Stand still and look 45 degrees aside: the body stays put.
        for _ in 0..60 {
            a.update(1.0 / 60.0, feet, &s, 0.8, false);
        }
        assert!(a.body_yaw.abs() < 0.05, "{}", a.body_yaw);
        // Look 120 degrees aside: the body follows to within the neck limit.
        a.update(1.0 / 60.0, feet, &s, 2.1, false);
        assert!((a.body_yaw - (2.1 - MAX_NECK)).abs() < 1e-4);
    }
}
