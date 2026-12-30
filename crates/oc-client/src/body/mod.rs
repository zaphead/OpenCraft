//! The player's body: an original blocky explorer built from oriented boxes
//! and animated procedurally (walk cycle, swings, sneaking, head look), plus
//! the first-person arm. Everything is emitted camera-relative into a
//! [`ModelBatch`].

pub mod skin;

use std::f32::consts::{FRAC_PI_2, PI};

use glam::{Affine3A, DVec3, Mat3, Quat, Vec3};
use oc_core::block::Shape;
use oc_core::{ItemId, ItemStack};
use oc_core::physics::{PLAYER_HEIGHT, PlayerState};

use crate::fx::ItemArt;
use crate::render::{BOX_BLOCK, BOX_SKIN, BOX_VIEWMODEL, BoxInstance, Caster, ModelBatch, ModelInstance};
use skin::Part;

/// Metres per model pixel: the body is 28 pixels tall.
pub const PX: f32 = PLAYER_HEIGHT as f32 / 28.0;
/// Blocks walked per full stride (two steps).
const STRIDE: f32 = 1.7;
/// How far the head turns before the body follows when standing still.
const MAX_NECK: f32 = 0.9;
const SWING_SECS: f32 = 0.34;
/// How far through a swing the arm is drawn back, and when it strikes.
const DRAWN: f32 = 0.16;
const STRIKES: f32 = 0.42;
/// How fast a drill's bit goes round, in radians a second.
const SPIN: f32 = 26.0;
const EQUIP_SECS: f32 = 0.22;
const WALK_SPEED: f32 = 4.3;

use crate::fx::{Hold, ItemModel};
use crate::rides::{push_line, push_part};
#[cfg(test)]
use crate::item_art::ItemVoxel;

/// What the hand holds, as it is drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Held {
    Empty,
    /// A block: its top, bottom and side layers.
    Block([u16; 3]),
    /// Anything else (tools, sticks, torches): its 3D model.
    Model(ItemId),
}

impl Held {
    pub fn of(stack: Option<&ItemStack>, art: &ItemArt) -> Self {
        let Some(stack) = stack else { return Held::Empty };
        match stack.item.shown_block() {
            Some(b) if b.def().shape == Shape::Cube => Held::Block(art.faces(b)),
            _ if art.model(stack.item).is_some() => Held::Model(stack.item),
            _ => Held::Empty,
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
    chute: f32,
    lines: Lines,
    /// Swing progress 0..1; 1 when idle.
    swing: f32,
    /// Another swing follows this one.
    again: bool,
    /// The arm has just struck.
    pub struck: bool,
    /// For how long a drill or saw still runs, how much it's up to speed, and
    /// how far round it has gone.
    runs: f32,
    work: f32,
    turn: f32,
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
    /// Hanging from a parachute, 0..1.
    pub chute: f32,
    /// Which way its lines run, turned from straight up.
    pub lines: Quat,
    pub swing: f32,
    /// How hard a drill or saw is at work, 0..1, and how far round it is.
    pub work: f32,
    pub turn: f32,
    pub equip: f32,
    pub time: f32,
}

/// Which way a parachute pulls on whoever hangs from it: back along the way
/// they go while that's fast, and up once it has slowed them down.
#[derive(Debug)]
pub struct Lines {
    vel: Vec3,
    to: Vec3,
}

impl Default for Lines {
    fn default() -> Self {
        Self { vel: Vec3::ZERO, to: Vec3::Y }
    }
}

/// Blocks a second at which it pulls back as hard as a body weighs.
const HEAVY: f32 = 14.0;
/// Faster than anything goes that isn't put somewhere else.
const TOO_FAST: f32 = 500.0;

impl Lines {
    /// Whatever hangs from it went by `step`. While it's folded, it's ready
    /// to open the right way.
    pub fn update(&mut self, dt: f32, step: Vec3, open: bool) {
        let vel = step / dt.max(1e-4);
        if vel.length() < TOO_FAST {
            self.vel += (vel - self.vel) * (1.0 - (-20.0 * dt).exp());
        }
        let pull = Vec3::Y - self.vel * self.vel.length() / (HEAVY * HEAVY);
        let to = pull.normalize_or(self.to);
        if !open {
            self.to = to;
            return;
        }
        // It swings there, over the side if that's the other way round.
        let angle = self.to.angle_between(to);
        if angle > 1e-3 {
            let axis = self.to.cross(to).try_normalize().unwrap_or_else(|| self.to.any_orthonormal_vector());
            self.to = (Quat::from_axis_angle(axis, angle * (1.0 - (-6.0 * dt).exp())) * self.to).normalize();
        }
    }

    pub fn turn(&self) -> Quat {
        Quat::from_rotation_arc(Vec3::Y, self.to)
    }
}

/// Turns something that stands at `at` along with the lines it hangs from,
/// `high` above that.
pub fn hang(at: Vec3, high: f32, lines: Quat) -> Affine3A {
    Affine3A::from_rotation_translation(lines, at + Vec3::Y * high) * Affine3A::from_translation(-Vec3::Y * high)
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
        self.lines.update(dt, step.as_vec3(), self.chute > 0.05);
        // Teleports shouldn't spin the legs.
        // Nor does being carried along.
        let carried = state.ride.is_some();
        let horizontal = if carried || step.length() > 4.0 { 0.0 } else { step.with_y(0.0).length() as f32 };
        let speed = horizontal / dt.max(1e-4);
        let grounded = carried || state.on_ground && !state.flying;
        if grounded || state.in_water {
            self.phase = (self.phase + horizontal * 2.0 * PI / STRIDE).rem_euclid(4.0 * PI);
        }
        let target = if grounded { (speed / WALK_SPEED).min(1.35) } else { 0.0 };
        self.amount = approach(self.amount, target, 12.0, dt);
        self.air = approach(self.air, if grounded { 0.0 } else { 1.0 }, 8.0, dt);
        self.chute = approach(self.chute, if state.parachuting { 1.0 } else { 0.0 }, 9.0, dt);
        self.sneak = approach(self.sneak, if state.sneaking { 1.0 } else { 0.0 }, 14.0, dt);

        let diff = wrap_angle(look_yaw - self.body_yaw);
        if speed > 0.4 || busy {
            self.body_yaw += diff * (1.0 - (-12.0 * dt).exp());
        } else if diff.abs() > MAX_NECK {
            self.body_yaw = look_yaw - MAX_NECK * diff.signum();
        }
        self.body_yaw = wrap_angle(self.body_yaw);
        let before = self.swing;
        self.swing += dt / SWING_SECS;
        self.struck = before < STRIKES && self.swing >= STRIKES;
        if self.swing >= 1.0 {
            // Whoever keeps at it goes on without a stop.
            self.swing = if std::mem::take(&mut self.again) { (self.swing - 1.0).min(DRAWN) } else { 1.0 };
        }
        self.runs = (self.runs - dt).max(0.0);
        self.work = approach(self.work, if self.runs > 0.0 { 1.0 } else { 0.0 }, if self.runs > 0.0 { 14.0 } else { 5.0 }, dt);
        self.turn = (self.turn + self.work * SPIN * dt).rem_euclid(2.0 * PI);
        self.equip = (self.equip + dt / EQUIP_SECS).min(1.0);
        self.time += dt;
    }

    /// Swings the arm, or once more after this if it's on its way back.
    pub fn swing(&mut self) {
        if self.swing >= 1.0 {
            self.swing = 0.0;
        } else if self.swing > STRIKES {
            self.again = true;
        }
    }

    /// Hits with what's held: `runs` for a drill or saw, which is pushed
    /// ahead while it turns.
    pub fn strike(&mut self, runs: bool) {
        if runs {
            self.runs = 0.15;
        } else {
            self.swing();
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
            chute: self.chute,
            lines: self.lines.turn(),
            swing: self.swing,
            work: self.work,
            turn: self.turn,
            equip: self.equip,
            time: self.time,
        }
    }
}

/// Swing curve: quick out, slower back.
fn swing_curve(s: f32) -> f32 {
    if s >= 1.0 { 0.0 } else { (PI * s.sqrt()).sin() }
}

/// How far a blow has gone, seen from behind the hand: drawn back a little,
/// down fast, and back up at ease.
fn blow(s: f32) -> f32 {
    let smooth = |t: f32| t * t * (3.0 - 2.0 * t);
    match s {
        s if s >= 1.0 => 0.0,
        s if s < DRAWN => -0.22 * smooth(s / DRAWN),
        s if s < STRIKES => -0.22 + 1.22 * ((s - DRAWN) / (STRIKES - DRAWN)).powi(2),
        s => 1.0 - smooth((s - STRIKES) / (1.0 - STRIKES)),
    }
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

fn skin_box(center: Vec3, axes: [Vec3; 3], part: &Part, light: u32, skin: u32, flags: u32) -> BoxInstance {
    let (origin, dims) = part.tex_words();
    BoxInstance::new(center, axes, light, [BOX_SKIN | flags, origin, dims, skin])
}

/// Where a held model goes: its grip (or, held flat, its centre) at the
/// origin of `hand`, turned by `rot` and scaled to `scale` across.
fn grip_frame(hand: Affine3A, rot: Quat, m: &ItemModel, scale: f32) -> Affine3A {
    let anchor = if matches!(m.hold, Hold::Handle | Hold::Grip) { m.grip } else { Vec3::ZERO };
    hand * Affine3A::from_quat(rot) * Affine3A::from_scale(Vec3::splat(scale)) * Affine3A::from_translation(-anchor)
}

/// Held by its handle in third person: the handle runs forward out of the
/// fist, tipped up by `TOOL_TILT`, with the head's working edge (an axe's
/// blade, a pickaxe's point) leading the swing, down along the arm.
fn tool_rot(tilt: f32) -> Quat {
    let (s, c) = tilt.sin_cos();
    Quat::from_mat3(&Mat3::from_cols(Vec3::new(0.0, c, s), Vec3::new(0.0, s, -c), Vec3::NEG_X))
}

const TOOL_TILT: f32 = 0.15;
/// Third-person sizes, in metres across the 16-pixel drawing.
const TOOL_SIZE: f32 = 0.7;
const FLAT_SIZE: f32 = 0.34;
const GRIP_SIZE: f32 = 0.6;
/// The fist, in the arm's pixels: where a held item's grip goes.
const FIST: Vec3 = Vec3::new(0.0, -8.0, 0.0);

/// Adds the held item, placed by `frame` (a unit box or item space).
fn push_held(out: &mut ModelBatch, held: Held, art: &ItemArt, frame: Affine3A, light: u32, flags: u32, turn: f32) {
    match held {
        Held::Empty => {}
        Held::Block([t, b, s]) => {
            let axes = [Vec3::X, Vec3::Y, Vec3::Z].map(|a| frame.transform_vector3(a) * 0.5);
            out.boxes.push(BoxInstance::new(frame.translation.into(), axes, light, [BOX_BLOCK | flags, ModelInstance::pack_layers(t, b, s), 0, 0]));
        }
        Held::Model(item) => {
            if let Some(m) = art.model(item) {
                m.push(&mut out.boxes, frame, light, flags, turn);
            }
        }
    }
}

/// How a tool that runs jolts the hands.
fn shake(pose: &Pose) -> Vec3 {
    let t = pose.time;
    Vec3::new((t * 83.0).sin() + (t * 47.0).sin() * 0.6, (t * 71.0).cos() + (t * 113.0).sin() * 0.5, (t * 59.0).sin()) * 0.0042 * pose.work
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

/// `both`: something is held in both hands.
fn rig(pose: &Pose, feet_rel: Vec3, holding: bool, both: bool) -> Rig {
    let walk = pose.phase.sin() * 0.85 * pose.amount * (1.0 - pose.air);
    let lean = pose.sneak * 0.45;
    let swing = swing_curve(pose.swing);
    // Under a parachute the arms are up on its lines, and the legs hang.
    let g = pose.chute;
    let hung = hang(feet_rel, SHOULDERS, Quat::IDENTITY.slerp(pose.lines, g));
    let root = hung * Affine3A::from_rotation_translation(ry(pose.body_yaw), Vec3::NEG_Y * (pose.sneak * 1.6 * PX));
    // The torso twists toward the swinging arm.
    let torso = joint(root, Vec3::new(0.0, 11.0, 0.0), ry(-swing * 0.25) * rx(-lean - g * 0.06));
    let head = joint(torso, Vec3::new(0.0, 10.0, 0.0), ry(pose.head_yaw + swing * 0.25) * rx(pose.head_pitch + lean + g * 0.06));

    let sway = (pose.time * 1.3).sin() * 0.03;
    let air_spread = pose.air * 0.18;
    let hold = if holding { 0.35 } else { 0.0 };
    let reach = pose.sneak * 0.25;
    let arm_r = joint(torso, Vec3::new(6.05, 9.0, 0.0), rx((-walk * 0.8 + hold + reach) * (1.0 - g) + g * CHUTE_REACH + swing * 1.5) * rz((0.05 + sway + air_spread) * (1.0 - g) - g * 0.12 - swing * 0.3));
    let arm_l = joint(torso, Vec3::new(-6.05, 9.0, 0.0), rx((walk * 0.8 + reach) * (1.0 - g) + g * CHUTE_REACH) * rz((-0.05 - sway - air_spread) * (1.0 - g) + g * 0.12));
    let (arm_r, arm_l) = if both && g < 0.5 {
        let (up, on) = (pose.head_pitch * 0.35, pose.work * 0.12 + swing * 0.12);
        (joint(torso, Vec3::new(6.05, 9.0, 0.0), rx(0.45 + up + on) * rz(-0.12)), joint(torso, Vec3::new(-6.05, 9.0, 0.0), rx(0.85 + up + on) * rz(0.72)))
    } else {
        (arm_r, arm_l)
    };
    // Flying: legs trail a little, swaying.
    let dangle = pose.air * (0.12 + (pose.time * 2.0).sin() * 0.05);
    let leg_r = joint(root, Vec3::new(2.0, 11.0, 0.0), rx(walk - dangle + g * 0.22 - pose.sneak * 0.15) * rz(pose.air * 0.04));
    let leg_l = joint(root, Vec3::new(-2.0, 11.0, 0.0), rx(-walk - dangle * 0.6 - g * 0.12 - pose.sneak * 0.15) * rz(-pose.air * 0.04));
    Rig { torso, head, arm_r, arm_l, leg_r, leg_l }
}

/// How far round the arms go to hold a parachute's lines.
const CHUTE_REACH: f32 = 2.8;
/// How high up its lines are held.
pub const SHOULDERS: f32 = 1.4;

/// The open parachute: a canopy of cloth drawn down at its edges, on lines
/// from the shoulders, which run as `lines` has them. `open`: 0 folded to 1
/// full. `near` brings it down and
/// forward, to show along the top of the view in first person.
#[allow(clippy::too_many_arguments)]
pub fn push_parachute(out: &mut ModelBatch, art: &ItemArt, yaw: f32, feet_rel: Vec3, lines: Quat, near: bool, light: u32, open: f32, time: f32) {
    if open < 0.05 {
        return;
    }
    // It swings a little, about the shoulders.
    let swing = rx((time * 1.1).sin() * 0.035) * rz((time * 0.8).cos() * 0.045);
    let body = Affine3A::from_rotation_translation(lines * ry(yaw) * swing, feet_rel + Vec3::Y * SHOULDERS);
    let at = if near { Vec3::new(0.0, 1.75, -0.75) } else { Vec3::new(0.0, 2.7, 0.0) };
    // It fills from a bundle outwards.
    let wide = 0.25 + 0.75 * open;
    let canopy = body * Affine3A::from_translation(at * (0.5 + 0.5 * open));
    let [cloth, line] = [art.extra("sail") as u32, art.faces(oc_core::blocks::ROPE)[2] as u32];
    let breathe = 1.0 + (time * 3.1).sin() * 0.02;
    let r = 0.62 * wide * breathe;
    push_part(out, canopy, Vec3::ZERO, Vec3::new(r, 0.03, r), cloth, [0; 3], light);
    for i in 0..8 {
        let turn = canopy * Affine3A::from_quat(ry(i as f32 * PI / 4.0));
        // Panels hang from the sides of the middle, and smaller ones close
        // the corners.
        let (out_by, half, down) = if i % 2 == 0 { (r, Vec3::new(r, 0.03, 0.42 * wide), 0.55) } else { (r * 1.3, Vec3::new(0.42 * wide, 0.028, 0.4 * wide), 0.62) };
        let flap = turn * Affine3A::from_rotation_translation(rx(-down), Vec3::NEG_Z * out_by);
        push_part(out, flap, Vec3::NEG_Z * half.z, half, cloth, [(i % 2) as u32 * 8, 0, 0], light);
        if i % 2 == 1 {
            let rim = flap.transform_point3(Vec3::NEG_Z * half.z * 1.9);
            let rim = body.inverse().transform_point3(rim);
            let from = Vec3::new(0.26 * rim.x.signum(), 0.0, 0.08 * rim.z.signum());
            push_line(out, body, from, rim, if near { 0.018 } else { 0.03 }, line, light);
        }
    }
}

fn size(p: &Part) -> Vec3 {
    Vec3::new(p.w as f32, p.h as f32, p.d as f32)
}

/// Adds the body at `feet_rel` (camera-relative feet). Every part casts
/// traced shadows; `visible` draws it too (first person keeps only the
/// shadow). `skin` is the skin's first layer, with the jacket's colour above
/// it (5-6-5 bits, 0 as painted). Returns the camera-relative position of the
/// right hand.
#[allow(clippy::too_many_arguments)]
pub fn push_body(out: &mut ModelBatch, art: &ItemArt, pose: &Pose, feet_rel: Vec3, light: u32, skin: u32, held: Held, visible: bool) -> Vec3 {
    let model = if let Held::Model(i) = held { art.model(i) } else { None };
    let r = rig(pose, feet_rel, held != Held::Empty, model.is_some_and(|m| m.hold == Hold::Grip));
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
            out.boxes.push(skin_box(center, axes, part, light, skin, 0));
        }
    }
    let mut hand = r.arm_r.transform_point3(Vec3::new(0.0, -9.0, -1.0) * PX);
    let frame = match held {
        Held::Empty => None,
        Held::Block(_) => Some(joint(r.arm_r, Vec3::new(0.0, -9.5, -2.5), ry(0.6)) * Affine3A::from_scale(Vec3::splat(0.22))),
        Held::Model(item) => art.model(item).map(|m| {
            let fist = joint(r.arm_r, FIST, Quat::IDENTITY);
            let frame = match m.hold {
                Hold::Handle => grip_frame(fist, tool_rot(TOOL_TILT), m, TOOL_SIZE),
                // In front of the chest, pointing where they look.
                Hold::Grip => {
                    let jolt = shake(pose) * 0.5 + Vec3::NEG_Z * 0.08 * pose.work;
                    let from = r.torso.inverse().transform_point3(fist.translation.into());
                    let hands = r.torso * Affine3A::from_rotation_translation(rx(pose.head_pitch * 0.8), from.with_x(2.6 * PX) + jolt);
                    grip_frame(hands, Quat::IDENTITY, m, GRIP_SIZE)
                }
                // Held up beside the fist, face out.
                Hold::Flat => grip_frame(fist * Affine3A::from_translation(Vec3::new(0.0, -1.5, -2.0) * PX), ry(FRAC_PI_2), m, FLAT_SIZE),
                Hold::Block => joint(r.arm_r, Vec3::new(0.0, -9.5, -2.5), ry(0.6)) * Affine3A::from_scale(Vec3::splat(0.22)),
            };
            if m.hold == Hold::Handle {
                hand = frame.transform_point3(m.glow());
            }
            frame
        }),
    };
    if visible && let Some(frame) = frame {
        push_held(out, held, art, frame, light, 0, pose.turn);
    }
    hand
}

/// Adds the first-person arm and held item for a camera looking along
/// `fwd` with vertical field of view `fov_y`. Returns the camera-relative
/// position of the hand (a held torch's flame).
///
/// Everything here is placed in view space (x right, y up, -z forward) and
/// framed for `VIEW_FOV`; other fields of view are corrected for, so the
/// hand sits at the same place on screen whatever the setting.
#[allow(clippy::too_many_arguments)]
pub fn push_viewmodel(out: &mut ModelBatch, art: &ItemArt, pose: &Pose, fwd: Vec3, fov_y: f32, light: u32, skin: u32, held: Held) -> Vec3 {
    let right = fwd.cross(Vec3::Y).normalize_or(Vec3::X);
    let up = right.cross(fwd).normalize_or(Vec3::Y);
    let basis = Mat3::from_cols(right, up, -fwd);
    // Scaling view-space x and y by the ratio of the half-angle tangents
    // projects exactly as `VIEW_FOV` would.
    let k = (fov_y * 0.5).tan() / (VIEW_FOV * 0.5).tan();
    let cam = Affine3A::from_mat3(basis * Mat3::from_diagonal(Vec3::new(k, k, 1.0)));
    let c = blow(pose.swing);
    let bob = pose.amount.min(1.0) * (1.0 - pose.air);
    let dip = (1.0 - pose.equip).powi(2) * 0.45;
    let offset = Vec3::new(0.022 * (pose.phase * 0.5).sin() * bob, -0.018 * (pose.phase * 0.5).cos().abs() * bob - dip, 0.0);
    // View space, moved by the bob and the dip when switching.
    let hand = cam * Affine3A::from_translation(offset);
    // Brings something down from `at`, on ahead and in towards the middle.
    let brought = |at: Vec3, over: Vec3, down: f32, turn: f32| hand * Affine3A::from_rotation_translation(ry(turn * c) * rx(-down * c), at + over * c);
    match held {
        // The bare arm comes straight up on the right, and punches.
        Held::Empty => {
            let arm = brought(VIEW_SHOULDER, Vec3::new(-0.16, 0.20, -0.30), 0.42, 0.22) * Affine3A::from_quat(VIEW_ARM_ROT.normalize());
            let (center, axes) = place(arm, Vec3::new(0.0, -4.0, 0.0), size(&skin::ARM_R));
            out.boxes.push(skin_box(center, axes, &skin::ARM_R, light, skin, BOX_VIEWMODEL));
            arm.transform_point3(FIST * PX)
        }
        // Anything held is drawn on its own, without the arm.
        Held::Block(_) => {
            let frame = view_block(&brought);
            push_held(out, held, art, frame, light, BOX_VIEWMODEL, 0.0);
            frame.translation.into()
        }
        Held::Model(item) => {
            let Some(m) = art.model(item) else { return hand.transform_point3(VIEW_GRIP) };
            let frame = match m.hold {
                Hold::Handle => {
                    // Shorter things (a torch) slide up the handle's line so
                    // they rise out of the corner about as far as a tool.
                    let lift = (TOOL_REACH - (m.tip.y - m.grip.y)).max(0.0) * VIEW_TOOL_SIZE * 0.8;
                    let fist = brought(VIEW_GRIP, Vec3::new(-0.16, 0.10, -0.16), 1.05, 0.30);
                    grip_frame(fist * Affine3A::from_translation(VIEW_TOOL_ROT * Vec3::Y * lift), VIEW_TOOL_ROT, m, VIEW_TOOL_SIZE)
                }
                // Pointing where you look, and pushed on ahead at work.
                Hold::Grip => {
                    let push = Vec3::new(-0.02, 0.02, -0.13) * pose.work + Vec3::NEG_Z * 0.07 * c + shake(pose);
                    let roll = rz((pose.time * 67.0).sin() * 0.012 * pose.work);
                    grip_frame(hand * Affine3A::from_translation(VIEW_BOTH + push), VIEW_BOTH_ROT.normalize() * roll, m, VIEW_GRIP_SIZE)
                }
                // Held up in the corner, face to the eye.
                Hold::Flat => grip_frame(brought(VIEW_GRIP + Vec3::new(-0.06, 0.12, 0.0), Vec3::new(-0.12, 0.05, -0.18), 0.5, 0.2), ry(-0.5), m, VIEW_FLAT_SIZE),
                Hold::Block => view_block(&brought),
            };
            push_held(out, held, art, frame, light, BOX_VIEWMODEL, pose.turn);
            frame.transform_point3(if m.hold == Hold::Handle { m.glow() } else { Vec3::ZERO })
        }
    }
}

/// Where a held block sits in view.
fn view_block(brought: &impl Fn(Vec3, Vec3, f32, f32) -> Affine3A) -> Affine3A {
    brought(Vec3::new(0.40, -0.36, -0.80), Vec3::new(-0.14, 0.06, -0.20), 0.55, 0.25) * Affine3A::from_quat(ry(0.75) * rx(0.12)) * Affine3A::from_scale(Vec3::splat(0.22))
}

/// The field of view the first-person hand is framed for (the default).
const VIEW_FOV: f32 = 75.0 * PI / 180.0;
/// The empty arm's shoulder, in view space (metres).
const VIEW_SHOULDER: Vec3 = Vec3::new(0.52, -0.88, -0.62);
/// It leans in, and away, by a little.
const VIEW_ARM_ROT: Quat = Quat::from_xyzw(0.98, 0.0, 0.06, 0.19);
/// Where the hand on the back handle of a drill is, and how the drill is
/// turned in towards the middle.
const VIEW_BOTH: Vec3 = Vec3::new(0.50, -0.50, -0.50);
const VIEW_BOTH_ROT: Quat = Quat::from_xyzw(0.10, 0.155, 0.0, 0.983);
// A held tool, solved in view space (see `tool_pose_matches_the_framing`)
// to sit as a tool held ready to swing does: its plane runs forward into
// the view, square to the body, with the handle rising out of the bottom
// right corner and tipped forward, so perspective leans it in toward the
// middle, and the working edge (an axe's blade, a pickaxe's point) aimed
// ahead at the crosshair. It keeps to the corner, about a fifth of the
// width across, the back of the head running off the right edge.
const VIEW_GRIP: Vec3 = Vec3::new(0.5279, -0.3384, -0.45);
const VIEW_TOOL_ROT: Quat = Quat::from_xyzw(-0.0836, -0.6656, 0.0925, 0.7358);
const VIEW_TOOL_SIZE: f32 = 0.4;
/// A tool's grip to the top of its head, in item space (11 pixels).
const TOOL_REACH: f32 = 11.0 / 16.0;
const VIEW_FLAT_SIZE: f32 = 0.25;
const VIEW_GRIP_SIZE: f32 = 0.36;

#[cfg(test)]
mod tests {
    use super::*;

    fn standing() -> Pose {
        Animator::default().pose(0.0, 0.0)
    }

    /// Screen position (0..1 across and down) of a view-space point.
    fn screen(p: Vec3, fov_y: f32, aspect: f32) -> (f32, f32) {
        let t = (fov_y * 0.5).tan();
        (0.5 + p.x / -p.z / (t * aspect) * 0.5, 0.5 - p.y / -p.z / t * 0.5)
    }

    #[test]
    fn tool_pose_matches_the_framing() {
        // A pickaxe: grip three rows above its end, tip on its top row.
        let (grip, tip) = (Vec3::new(0.0, 0.5 - 12.5 / 16.0, 0.0), Vec3::new(0.0, 0.5 - 1.5 / 16.0, 0.0));
        let view = |p: Vec3| VIEW_GRIP + VIEW_TOOL_ROT * ((p - grip) * VIEW_TOOL_SIZE);
        let at = |p: Vec3| screen(view(p), VIEW_FOV, 16.0 / 9.0);
        let (g, t) = (at(grip), at(tip));
        assert!((g.0 - 0.93).abs() < 0.01 && (g.1 - 0.99).abs() < 0.01, "grip in the bottom right corner: {g:?}");
        assert!((t.0 - 0.86).abs() < 0.01 && (t.1 - 0.59).abs() < 0.01, "head above it, leaning in: {t:?}");
        // The point (the head's -X end) aims in toward the crosshair.
        let point = at(Vec3::new(0.5 / 16.0 - 0.5, 0.5 - 5.5 / 16.0, 0.0));
        assert!(point.0 < t.0 - 0.05 && (0.7..0.85).contains(&point.0), "{point:?}");
        // Square to the body: the plane runs forward (its normal points
        // sideways), the handle tips away, and the edge leads forward.
        let (x, y, z) = (VIEW_TOOL_ROT * Vec3::X, VIEW_TOOL_ROT * Vec3::Y, VIEW_TOOL_ROT * Vec3::Z);
        assert!(z.x.abs() > 0.9, "plane normal {z}");
        assert!(y.z < -0.1 && y.y > 0.9, "handle {y}");
        assert!(x.z > 0.9, "the edge (-X) points ahead: {x}");
    }

    #[test]
    fn hand_keeps_its_place_on_screen_at_any_field_of_view() {
        let model = ItemModel { voxels: vec![ItemVoxel::upright(Vec3::ZERO, Vec3::splat(0.03), [0; 4])].into(), tip: Vec3::Y * 0.4, ..Default::default() };
        let art = ItemArt { models: vec![model], ..Default::default() };
        let pose = Pose { equip: 1.0, swing: 1.0, ..standing() };
        let place = |fov: f32| {
            let mut out = ModelBatch::default();
            // Looking down -Z, so camera-relative is view space.
            let p = push_viewmodel(&mut out, &art, &pose, Vec3::NEG_Z, fov, 0, 0, Held::Model(ItemId(0)));
            screen(p, fov, 16.0 / 9.0)
        };
        let (a, b) = (place(VIEW_FOV), place(100f32.to_radians()));
        assert!((a.0 - b.0).abs() < 1e-4 && (a.1 - b.1).abs() < 1e-4, "{a:?} vs {b:?}");
    }

    #[test]
    fn standing_body_fills_the_player_box() {
        let mut out = ModelBatch::default();
        push_body(&mut out, &ItemArt::default(), &standing(), Vec3::ZERO, 0, 0, Held::Empty, true);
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
    fn a_parachute_opens_against_the_way_you_go_and_rights_itself() {
        const DT: f32 = 1.0 / 60.0;
        // As the physics slows whoever hangs from one.
        let slow = |v: &mut Vec3, across: f32| {
            let k = |rate: f32| 1.0 - (-rate * DT).exp();
            v.x += (across - v.x) * k(1.2);
            v.z += -v.z * k(1.2);
            v.y += (-4.0 - v.y) * k(if v.y < -4.0 { 4.5 } else { 2.2 });
        };
        for (vel, across) in [(Vec3::new(90.0, 0.0, 0.0), 0.0), (Vec3::new(18.0, 140.0, 3.0), 0.0), (Vec3::new(0.0, 120.0, 0.0), 0.0), (Vec3::new(30.0, -90.0, 0.0), 3.5), (Vec3::new(0.0, -30.0, 0.0), 3.5)] {
            let (mut l, mut v) = (Lines::default(), vel);
            (0..60).for_each(|_| l.update(DT, vel * DT, false));
            assert!(l.to.angle_between(-vel) < 0.12, "{vel} pulls it to {}", l.to);
            for i in 0..60 * 8 {
                slow(&mut v, across);
                let was = l.turn();
                l.update(DT, v * DT, true);
                assert!(was.angle_between(l.turn()) < 0.35, "it leaps after {i} frames from {vel}");
            }
            // Gliding along, it leans back just a little.
            assert!(l.to.angle_between(Vec3::Y) < 0.1, "{vel} ends with {}", l.to);
        }
        // Being put somewhere else doesn't throw it about.
        let mut l = Lines::default();
        l.update(DT, Vec3::X * 900.0, true);
        assert!(l.to.angle_between(Vec3::Y) < 1e-3);
    }

    #[test]
    fn whoever_hangs_from_a_parachute_turns_with_it() {
        let lines = Quat::from_rotation_arc(Vec3::Y, Vec3::X);
        let pose = Pose { chute: 1.0, lines, ..standing() };
        let r = rig(&pose, Vec3::ZERO, false, false);
        let up = Vec3::Y * SHOULDERS;
        let head = r.head.transform_point3(Vec3::Y * 7.0 * PX);
        let foot = r.leg_l.transform_point3(Vec3::NEG_Y * 11.0 * PX);
        assert!((head - up).x > 0.3 && (head - up).y.abs() < 0.2 && (foot - up).x < -1.0, "head {head}, foot {foot}");
        // Folded away, they're upright.
        let r = rig(&Pose { chute: 0.0, ..pose }, Vec3::ZERO, false, false);
        assert!(r.head.transform_point3(Vec3::Y * 7.0 * PX).y > 1.7);
    }

    #[test]
    fn body_faces_where_it_looks() {
        // Looking along +X (yaw -90 degrees): the nose is the head's -Z face.
        let mut a = Animator::default();
        let s = PlayerState { on_ground: true, ..Default::default() };
        let yaw = -FRAC_PI_2;
        a.update(1.0 / 60.0, DVec3::ZERO, &s, yaw, false);
        let mut out = ModelBatch::default();
        push_body(&mut out, &ItemArt::default(), &a.pose(yaw, 0.0), Vec3::ZERO, 0, 0, Held::Empty, false);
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

    #[test]
    fn a_blow_is_drawn_back_then_struck_once() {
        assert!(blow(DRAWN * 0.8) < 0.0 && blow(STRIKES) > 0.99 && blow(1.0) == 0.0);
        // It never jumps, but for a hard strike.
        assert!((0..100).all(|i| (blow(i as f32 / 100.0) - blow((i + 1) as f32 / 100.0)).abs() < 0.12));
    }

    #[test]
    fn drills_turn_instead_of_swinging() {
        let (mut drill, mut pick) = (Animator::default(), Animator::default());
        let state = PlayerState { on_ground: true, ..Default::default() };
        let mut blows = 0;
        for a in [&mut drill, &mut pick] {
            a.update(0.02, DVec3::ZERO, &state, 0.0, true);
        }
        for _ in 0..100 {
            drill.strike(true);
            pick.strike(false);
            for a in [&mut drill, &mut pick] {
                a.update(0.02, DVec3::ZERO, &state, 0.0, true);
            }
            assert!(!drill.swinging());
            blows += pick.struck as u32;
        }
        assert!(drill.work > 0.95 && pick.work == 0.0);
        // Two seconds of blows, one right after the other.
        assert!((5..=8).contains(&blows), "{blows}");
        // Let go, it runs down.
        for _ in 0..100 {
            drill.update(0.02, DVec3::ZERO, &state, 0.0, false);
        }
        assert!(drill.work < 0.01);
    }
}
