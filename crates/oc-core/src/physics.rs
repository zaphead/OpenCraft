//! Deterministic player movement shared by client prediction and the
//! authoritative server. Positions are `f64` so precision holds millions of
//! blocks from the origin.
//!
//! The simulation runs at a fixed [`TICK_HZ`]; one [`InputCmd`] advances one
//! tick. Given identical world data, client and server produce bit-identical
//! results, which is what makes prediction + reconciliation work.

use glam::{DVec3, IVec3};
use serde::{Deserialize, Serialize};

use crate::BlockId;
use crate::block::{Shape, side_dir};
use crate::ride::Seat;
use crate::world::{BlockAccess, current};

pub const TICK_HZ: u32 = 60;
pub const DT: f64 = 1.0 / TICK_HZ as f64;

pub const PLAYER_HALF_WIDTH: f64 = 0.3;
pub const PLAYER_HEIGHT: f64 = 1.8;
pub const EYE_HEIGHT: f64 = 1.62;
pub const SNEAK_EYE_HEIGHT: f64 = 1.32;

pub(crate) const GRAVITY: f64 = 32.0;
const TERMINAL_VELOCITY: f64 = 78.0;
const JUMP_VELOCITY: f64 = 8.95; // ~1.25 block jump
const WALK_SPEED: f64 = 4.317;
const SPRINT_SPEED: f64 = 5.612;
const SNEAK_SPEED: f64 = 1.31;
const FLY_SPEED: f64 = 10.92;
const FLY_SPRINT_SPEED: f64 = 21.6;
const FLY_VERTICAL_SPEED: f64 = 7.5;
const SWIM_SPEED: f64 = 2.9;
/// Water no deeper than this is walked through.
const WADE: f64 = 0.6;
/// Swimming flat out.
const SWIM_SPRINT: f64 = 4.6;
/// Highest ledge walked up without jumping: always, and with [`buttons::STEP`].
const SMALL_STEP: f64 = 0.55;
const FULL_STEP: f64 = 1.05;
/// Spectator speed multipliers selected by `InputCmd::speed_level`.
pub const SPECTATOR_SPEEDS: [f64; 9] = [0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 5.0, 8.0];
pub const SPECTATOR_DEFAULT_LEVEL: u8 = 3;
const LEDGE_STEP: f64 = 0.6;
const CLIMB_SPEED: f64 = 3.0;
/// How fast an open parachute comes down, and how fast it can be coaxed
/// along: slower than walking.
const PARACHUTE_SINK: f64 = 4.0;
const PARACHUTE_STEER: f64 = 3.5;
/// How hard it holds you back, the same whichever way you're going.
const PARACHUTE_DRAG: f64 = 4.5;
/// How fast rising air lifts one.
const UPDRAFT_LIFT: f64 = 10.0;
/// What a full storm drags it along at.
pub(crate) const PARACHUTE_WIND: f64 = 4.0;
/// Which way the wind blows, always: the way the grass leans and the snow
/// drifts.
pub const WINDWARD: DVec3 = DVec3::new(0.94, 0.0, 0.34);
/// Landing on a mushroom cap faster than this bounces, and the fastest it
/// throws you.
const BOUNCE_FROM: f64 = 8.0;
const BOUNCE_MOST: f64 = 26.0;
const EPS: f64 = 1e-7;

pub mod buttons {
    pub const JUMP: u8 = 1;
    pub const SNEAK: u8 = 2;
    pub const SPRINT: u8 = 4;
    pub const TOGGLE_FLY: u8 = 8;
    /// Walk up single blocks without jumping (a setting).
    pub const STEP: u8 = 16;
}

/// One tick of player intent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct InputCmd {
    pub seq: u32,
    /// Radians; yaw 0 looks toward -Z, increasing turns left (counter-clockwise from above).
    pub yaw: f32,
    pub pitch: f32,
    pub forward: i8,
    pub strafe: i8,
    pub buttons: u8,
    /// Spectator speed level, 0..=SPECTATOR_SPEED_LEVELS-1 (scroll wheel).
    pub speed_level: u8,
}

impl InputCmd {
    #[inline]
    pub fn has(&self, b: u8) -> bool {
        self.buttons & b != 0
    }

    /// Which way the feet are asked to go: level, and no longer than 1.
    pub fn wish(&self) -> DVec3 {
        let (sy, cy) = (self.yaw as f64).sin_cos();
        let (forward, right) = (DVec3::new(-sy, 0.0, -cy), DVec3::new(cy, 0.0, -sy));
        (forward * self.forward.clamp(-1, 1) as f64 + right * self.strafe.clamp(-1, 1) as f64).normalize_or_zero()
    }

    /// Makes a command from an untrusted client safe to simulate: finite look
    /// angles, yaw wrapped to a turn, pitch within straight up and down.
    pub fn sanitize(&mut self) {
        use std::f32::consts::{FRAC_PI_2, TAU};
        self.yaw = if self.yaw.is_finite() { self.yaw.rem_euclid(TAU) } else { 0.0 };
        self.pitch = if self.pitch.is_finite() { self.pitch.clamp(-FRAC_PI_2, FRAC_PI_2) } else { 0.0 };
        self.forward = self.forward.clamp(-1, 1);
        self.strafe = self.strafe.clamp(-1, 1);
        self.speed_level = self.speed_level.min(SPECTATOR_SPEEDS.len() as u8 - 1);
    }
}

/// How a player interacts with the world.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GameMode {
    /// Timed mining, drops, finite blocks, no flight.
    #[default]
    Survival,
    /// Instant mining, unlimited blocks, flight.
    Creative,
    /// Free camera: flies through everything, can't touch anything.
    Spectator,
}

impl GameMode {
    pub fn name(self) -> &'static str {
        match self {
            GameMode::Survival => "survival",
            GameMode::Creative => "creative",
            GameMode::Spectator => "spectator",
        }
    }

    pub fn can_fly(self) -> bool {
        self != GameMode::Survival
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PlayerState {
    /// Feet position (bottom centre of the bounding box).
    pub pos: DVec3,
    pub vel: DVec3,
    pub on_ground: bool,
    pub flying: bool,
    pub sneaking: bool,
    pub in_water: bool,
    /// Carrying more than anyone could swim with.
    pub heavy: bool,
    /// Has a parachute, and has it open.
    pub has_parachute: bool,
    pub parachuting: bool,
    /// Where they sit, if they're in something that carries them. It moves
    /// them, not their own legs.
    pub ride: Option<Seat>,
    /// Jump was held last tick, so holding it doesn't count again.
    pub jump_held: bool,
    /// How hard the wind blows, in 255ths of a full storm.
    pub wind: u8,
    pub mode: GameMode,
}

impl PlayerState {
    pub fn aabb(&self) -> Aabb {
        Aabb::player(self.pos)
    }

    pub fn eye_height(&self) -> f64 {
        if self.sneaking { SNEAK_EYE_HEIGHT } else { EYE_HEIGHT }
    }

    pub fn eye(&self) -> DVec3 {
        self.pos + DVec3::Y * self.eye_height()
    }

    /// Like [`Self::approx_eq`] for someone in water or on the wind, which
    /// each side hears of at slightly different moments.
    pub fn close_enough(&self, other: &PlayerState) -> bool {
        self.pos.distance_squared(other.pos) < 0.04
            && self.vel.distance_squared(other.vel) < 4.0
            && self.flying == other.flying
            && self.parachuting == other.parachuting
            && self.mode == other.mode
    }

    /// Positions match closely enough that no correction is needed.
    pub fn approx_eq(&self, other: &PlayerState) -> bool {
        self.pos.distance_squared(other.pos) < 1e-8
            && self.vel.distance_squared(other.vel) < 1e-6
            && self.flying == other.flying
            && self.parachuting == other.parachuting
            && self.on_ground == other.on_ground
            && self.mode == other.mode
    }

    pub fn is_spectator(&self) -> bool {
        self.mode == GameMode::Spectator
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Aabb {
    pub min: DVec3,
    pub max: DVec3,
}

impl Aabb {
    pub fn player(feet: DVec3) -> Self {
        Self {
            min: DVec3::new(feet.x - PLAYER_HALF_WIDTH, feet.y, feet.z - PLAYER_HALF_WIDTH),
            max: DVec3::new(feet.x + PLAYER_HALF_WIDTH, feet.y + PLAYER_HEIGHT, feet.z + PLAYER_HALF_WIDTH),
        }
    }

    pub fn block(p: IVec3) -> Self {
        let min = p.as_dvec3();
        Self { min, max: min + DVec3::ONE }
    }

    pub fn offset(&self, d: DVec3) -> Self {
        Self { min: self.min + d, max: self.max + d }
    }

    pub fn intersects(&self, o: &Aabb) -> bool {
        self.min.x < o.max.x
            && self.max.x > o.min.x
            && self.min.y < o.max.y
            && self.max.y > o.min.y
            && self.min.z < o.max.z
            && self.max.z > o.min.z
    }

    /// Integer block range overlapped by the open box (inclusive bounds).
    fn block_range(&self) -> (IVec3, IVec3) {
        let lo = (self.min + DVec3::splat(EPS)).floor().as_ivec3();
        let hi = (self.max - DVec3::splat(EPS)).floor().as_ivec3();
        (lo, hi)
    }
}

/// Calls `f` with every solid box in or reaching into a block range, until
/// it returns true. Unloaded space is treated as solid so nothing falls out
/// of the world while chunks stream in.
#[inline]
fn any_body(world: &impl BlockAccess, (lo, hi): (IVec3, IVec3), mut f: impl FnMut(Aabb) -> bool) -> bool {
    // Fences and handrails reach up from as much as two blocks below.
    for y in lo.y - 2..=hi.y {
        for z in lo.z..=hi.z {
            for x in lo.x..=hi.x {
                let p = IVec3::new(x, y, z);
                let Some(b) = world.block(p) else {
                    if y >= lo.y && f(Aabb::block(p)) {
                        return true;
                    }
                    continue;
                };
                if !b.def().solid || y < lo.y && !b.stands_tall() {
                    continue;
                }
                if b.def().shape == Shape::Cube {
                    if f(Aabb::block(p)) {
                        return true;
                    }
                    continue;
                }
                let near = |d: IVec3| world.block(p + d).unwrap_or(crate::blocks::AIR);
                for (l, h) in b.body_at(near).iter() {
                    let at = |c: &[u8; 3]| p.as_dvec3() + DVec3::new(c[0] as f64, c[1] as f64, c[2] as f64) / 16.0;
                    if f(Aabb { min: at(l), max: at(h) }) {
                        return true;
                    }
                }
            }
        }
    }
    false
}

/// Whether the box overlaps any solid (or unloaded) block.
pub fn any_solid(world: &impl BlockAccess, aabb: &Aabb) -> bool {
    any_collision(world, aabb)
}

fn any_collision(world: &impl BlockAccess, aabb: &Aabb) -> bool {
    let inner = Aabb { min: aabb.min + DVec3::splat(EPS), max: aabb.max - DVec3::splat(EPS) };
    any_body(world, aabb.block_range(), |b| b.intersects(&inner))
}

/// A rope or ladder the box is in, the lowest first.
fn touched(world: &impl BlockAccess, aabb: &Aabb) -> Option<(IVec3, BlockId)> {
    let (lo, hi) = aabb.block_range();
    for y in lo.y..=hi.y {
        for z in lo.z..=hi.z {
            for x in lo.x..=hi.x {
                let p = IVec3::new(x, y, z);
                if let Some(b) = world.block(p).filter(|b| b.climbable()) {
                    return Some((p, b));
                }
            }
        }
    }
    None
}

/// How far up the box water reaches, in blocks (0 when dry).
pub fn submerged(world: &impl BlockAccess, aabb: &Aabb) -> f64 {
    let (lo, hi) = aabb.block_range();
    let mut deepest = 0.0f64;
    for y in lo.y..=hi.y {
        for z in lo.z..=hi.z {
            for x in lo.x..=hi.x {
                let top = world.water_top(IVec3::new(x, y, z)).min(y as f64 + 1.0);
                deepest = deepest.max(top - aabb.min.y);
            }
        }
    }
    deepest.min(aabb.max.y - aabb.min.y)
}

/// Clips movement `d` along `axis` against solid voxels. Exact (swept), so no
/// speed can tunnel through blocks.
pub(crate) fn clip_axis(world: &impl BlockAccess, aabb: &Aabb, axis: usize, d: f64) -> f64 {
    if d == 0.0 {
        return 0.0;
    }
    let mut swept = *aabb;
    if d > 0.0 {
        swept.max[axis] += d;
    } else {
        swept.min[axis] += d;
    }
    // Only what the box would meet on its way: not what it slides along.
    let near = Aabb { min: swept.min + DVec3::splat(EPS), max: swept.max - DVec3::splat(EPS) };
    let mut d = d;
    any_body(world, swept.block_range(), |b| {
        let across = (0..3).all(|a| a == axis || near.min[a] < b.max[a] && near.max[a] > b.min[a]);
        if across {
            if d > 0.0 && aabb.max[axis] <= b.min[axis] + EPS {
                d = d.min(b.min[axis] - aabb.max[axis]);
            } else if d < 0.0 && aabb.min[axis] >= b.max[axis] - EPS {
                d = d.max(b.max[axis] - aabb.min[axis]);
            }
        }
        false
    });
    d
}

/// Spectator movement: creative-style flight with no collision at all.
fn step_spectator(s: &mut PlayerState, input: &InputCmd, world: &impl BlockAccess) {
    let level = (input.speed_level as usize).min(SPECTATOR_SPEEDS.len() - 1);
    let sprint = input.has(buttons::SPRINT);
    let mult = SPECTATOR_SPEEDS[level] * if sprint { 2.0 } else { 1.0 };
    let (sy, cy) = (input.yaw as f64).sin_cos();
    let forward = DVec3::new(-sy, 0.0, -cy);
    let right = DVec3::new(cy, 0.0, -sy);
    let mut wish = forward * input.forward.clamp(-1, 1) as f64 + right * input.strafe.clamp(-1, 1) as f64;
    if wish.length_squared() > 1e-12 {
        wish = wish.normalize();
    }
    let vertical = (input.has(buttons::JUMP) as i32 - input.has(buttons::SNEAK) as i32) as f64;
    let target = DVec3::new(wish.x * FLY_SPEED, vertical * FLY_VERTICAL_SPEED * 1.5, wish.z * FLY_SPEED) * mult;
    let k = smoothing(12.0);
    s.vel = DVec3::new(approach(s.vel.x, target.x, k), approach(s.vel.y, target.y, k), approach(s.vel.z, target.z, k));
    s.pos += s.vel * DT;
    s.on_ground = false;
    s.flying = true;
    s.sneaking = false;
    s.in_water = submerged(world, &s.aabb()) > 0.0;
}

/// Result of moving a box through the world.
#[derive(Debug, Clone, Copy)]
pub struct MoveResult {
    pub delta: DVec3,
    pub hit: [bool; 3],
}

/// Moves `aabb` by `d`, resolving Y first, then X, then Z.
pub fn move_aabb(world: &impl BlockAccess, aabb: Aabb, d: DVec3) -> MoveResult {
    let mut b = aabb;
    let mut out = DVec3::ZERO;
    let mut hit = [false; 3];
    for axis in [1usize, 0, 2] {
        let want = d[axis];
        let got = clip_axis(world, &b, axis, want);
        hit[axis] = (got - want).abs() > EPS;
        let mut off = DVec3::ZERO;
        off[axis] = got;
        b = b.offset(off);
        out[axis] = got;
    }
    MoveResult { delta: out, hit }
}

/// Tries the same move from on top of whatever is in the way: up, across,
/// and down again. `None` unless it gets further and ends on the ground.
fn step_up(world: &impl BlockAccess, aabb: Aabb, d: DVec3, most: f64, flat: &MoveResult) -> Option<MoveResult> {
    let up = clip_axis(world, &aabb, 1, most);
    let raised = aabb.offset(DVec3::Y * up);
    // Reach a little ahead, so the climb begins with a foot on the ledge.
    let ahead = d.with_y(0.0).normalize_or_zero() * 0.02;
    let over = move_aabb(world, raised, d.with_y(0.0) + ahead);
    let gain = |m: DVec3| m.x * m.x + m.z * m.z;
    if gain(over.delta) <= gain(flat.delta) + 1e-9 {
        return None;
    }
    let landed = raised.offset(over.delta);
    let down = clip_axis(world, &landed, 1, -(up + 0.02));
    let rise = up + down;
    (rise > 0.05 && down > -(up + 0.02) + EPS)
        .then_some(MoveResult { delta: DVec3::new(over.delta.x, rise, over.delta.z), hit: [false, true, false] })
}

#[inline]
fn approach(current: f64, target: f64, factor: f64) -> f64 {
    current + (target - current) * factor
}

/// Exponential smoothing factor for a rate (1/s), frame-rate independent.
#[inline]
fn smoothing(rate: f64) -> f64 {
    1.0 - (-rate * DT).exp()
}

/// Under an open parachute: down at a steady pace from any height, nudged
/// along a little. The wind takes it along, and rising
/// air takes it up.
fn parachute(s: &mut PlayerState, wish: DVec3, lifted: bool) {
    let wind = s.wind as f64 / 255.0;
    let go = wish * PARACHUTE_STEER + WINDWARD * PARACHUTE_WIND * wind;
    let climb = if lifted { UPDRAFT_LIFT } else { -PARACHUTE_SINK };
    s.vel += (go.with_y(climb) - s.vel) * smoothing(PARACHUTE_DRAG);
}

/// Advances the player by one fixed tick.
pub fn step(s: &mut PlayerState, input: &InputCmd, world: &impl BlockAccess) {
    if s.mode == GameMode::Spectator {
        step_spectator(s, input, world);
        return;
    }
    if s.ride.is_some() {
        s.vel = DVec3::ZERO;
        (s.on_ground, s.flying, s.sneaking, s.in_water, s.parachuting) = (true, false, false, false, false);
        s.jump_held = input.has(buttons::JUMP);
        return;
    }
    if !s.mode.can_fly() {
        s.flying = false;
    } else if input.has(buttons::TOGGLE_FLY) {
        s.flying = !s.flying;
        if s.flying {
            s.vel.y = 0.0;
        }
    }
    let jump = input.has(buttons::JUMP);
    let sneak = input.has(buttons::SNEAK);
    let sprint = input.has(buttons::SPRINT) && input.forward > 0 && !sneak;
    s.sneaking = sneak && !s.flying;
    // Shallow water is waded through, until you're off your feet in it.
    let deep = submerged(world, &s.aabb());
    s.in_water = deep > if s.in_water && !s.on_ground { 0.0 } else { WADE };
    // Nobody gets up a waterfall: it takes you down whatever you do.
    let middle = s.pos + DVec3::Y * 0.4;
    let falls = [middle, middle + DVec3::Y].iter().any(|p| world.block(p.floor().as_ivec3()) == Some(crate::blocks::WATERFALL));

    let (sy, cy) = (input.yaw as f64).sin_cos();
    let forward = DVec3::new(-sy, 0.0, -cy);
    let right = DVec3::new(cy, 0.0, -sy);
    let mut wish = forward * input.forward.clamp(-1, 1) as f64 + right * input.strafe.clamp(-1, 1) as f64;
    if wish.length_squared() > 1e-12 {
        wish = wish.normalize();
    }

    let rope = touched(world, &s.aabb());
    // Walking into a ladder climbs it.
    let up_ladder = rope.is_some_and(|(_, b)| !b.hangs() && wish.dot(side_dir(b.def().variant).as_dvec3()) > 0.3);
    let tapped = jump && !s.jump_held;
    s.jump_held = jump;
    if s.parachuting {
        s.parachuting = s.has_parachute && !tapped && !sneak && !s.on_ground && !s.in_water && !s.flying && rope.is_none();
    } else if tapped && s.has_parachute && !s.on_ground && !s.in_water && !s.flying && rope.is_none() {
        s.parachuting = true;
    }
    if s.flying {
        let speed = if sprint { FLY_SPRINT_SPEED } else { FLY_SPEED };
        let k = smoothing(10.0);
        s.vel.x = approach(s.vel.x, wish.x * speed, k);
        s.vel.z = approach(s.vel.z, wish.z * speed, k);
        let vertical = (jump as i32 - sneak as i32) as f64 * FLY_VERTICAL_SPEED * if sprint { 2.0 } else { 1.0 };
        s.vel.y = approach(s.vel.y, vertical, k);
    } else if s.parachuting {
        let lifted = world.block(middle.floor().as_ivec3()) == Some(crate::blocks::UPDRAFT);
        parachute(s, wish, lifted);
    } else if let (Some((at, b)), true) = (rope, jump || up_ladder) {
        // Climbing holds on to the rope, in water or out, whichever way you
        // push, until your feet are at the top of it.
        let top = world.block(at + IVec3::Y) != Some(b);
        // Nothing but the ladder itself stops you behind one that stands free.
        let backed = !b.hangs() && world.block(at + side_dir(b.def().variant)).is_some_and(|w| w.def().solid);
        let to = (at.as_dvec3() + DVec3::splat(0.5) - s.pos) * 6.0;
        let go = if top || up_ladder && backed { wish * SNEAK_SPEED * 1.4 } else { to.clamp(DVec3::splat(-SNEAK_SPEED), DVec3::splat(SNEAK_SPEED)) };
        let k = smoothing(12.0);
        s.vel.x = approach(s.vel.x, go.x, k);
        s.vel.z = approach(s.vel.z, go.z, k);
        s.vel.y = approach(s.vel.y, CLIMB_SPEED, k);
    } else if s.in_water {
        let speed = if sprint { SWIM_SPRINT } else { SWIM_SPEED };
        let k = smoothing(6.0);
        s.vel.x = approach(s.vel.x, wish.x * speed, k);
        s.vel.z = approach(s.vel.z, wish.z * speed, k);
        if s.heavy {
            s.vel.y = approach(s.vel.y - 14.0 * DT, -3.5, smoothing(3.0)).max(-5.0);
            if jump && s.on_ground {
                s.vel.y = JUMP_VELOCITY * 0.6;
            }
        } else if jump {
            s.vel.y = approach(s.vel.y, 3.2, smoothing(8.0));
        } else {
            s.vel.y = approach(s.vel.y - 9.0 * DT, -2.5, smoothing(3.0)).max(-4.0);
        }
        // Moving water carries you along.
        let drift = current(world, middle);
        s.vel += DVec3::new(drift.x, 0.0, drift.z) * smoothing(6.0);
        if falls {
            s.vel.y = approach(s.vel.y, -crate::world::FALL_SPEED, smoothing(6.0));
        }
    } else if rope.is_some() && !s.on_ground {
        let k = smoothing(12.0);
        s.vel.x = approach(s.vel.x, wish.x * SNEAK_SPEED * 1.4, k);
        s.vel.z = approach(s.vel.z, wish.z * SNEAK_SPEED * 1.4, k);
        let climb = if sneak { 0.0 } else { -CLIMB_SPEED };
        s.vel.y = approach(s.vel.y, climb, k);
    } else {
        let speed = if s.sneaking {
            SNEAK_SPEED
        } else if sprint {
            SPRINT_SPEED
        } else {
            WALK_SPEED
        };
        let k = if s.on_ground { smoothing(20.0) } else { smoothing(2.5) };
        s.vel.x = approach(s.vel.x, wish.x * speed, k);
        s.vel.z = approach(s.vel.z, wish.z * speed, k);
        if deep > 0.0 && s.on_ground {
            // A stream tugs at your legs.
            s.vel += current(world, s.pos + DVec3::Y * 0.05) * DVec3::new(1.0, 0.0, 1.0) * (deep / WADE) * k * 0.6;
        }
        if s.on_ground && jump {
            s.vel.y = JUMP_VELOCITY;
            if sprint {
                s.vel += forward * 1.2;
            }
        }
        s.vel.y = (s.vel.y - GRAVITY * DT).max(-TERMINAL_VELOCITY);
    }

    let mut d = s.vel * DT;
    let aabb = s.aabb();

    // Sneaking on the ground never walks off a ledge higher than LEDGE_STEP.
    if s.on_ground && s.sneaking && d.y <= 0.0 {
        let probe = |dx: f64, dz: f64| any_collision(world, &aabb.offset(DVec3::new(dx, -LEDGE_STEP, dz)));
        let shrink = |v: f64| {
            if v.abs() < 0.05 { 0.0 } else { v - 0.05 * v.signum() }
        };
        while d.x != 0.0 && !probe(d.x, 0.0) {
            d.x = shrink(d.x);
        }
        while d.z != 0.0 && !probe(0.0, d.z) {
            d.z = shrink(d.z);
        }
        while d.x != 0.0 && d.z != 0.0 && !probe(d.x, d.z) {
            d.x = shrink(d.x);
            d.z = shrink(d.z);
        }
    }

    let mut r = move_aabb(world, aabb, d);
    if s.on_ground && !s.flying && !sneak && !jump && (r.hit[0] || r.hit[2]) && d.y <= 0.0 {
        let most = if input.has(buttons::STEP) { FULL_STEP } else { SMALL_STEP };
        if let Some(up) = step_up(world, aabb, d, most, &r) {
            r = up;
        }
    }
    s.pos += r.delta;
    s.on_ground = r.hit[1] && d.y < 0.0;
    if r.hit[0] {
        s.vel.x = 0.0;
    }
    if r.hit[1] {
        let under = world.block((s.pos - DVec3::Y * 0.1).floor().as_ivec3());
        // Dropping onto a springy cap throws you back, unless you crouch.
        if s.vel.y < -BOUNCE_FROM && !sneak && s.on_ground && under.is_some_and(BlockId::bounces) {
            s.vel.y = (-s.vel.y * 0.72).min(BOUNCE_MOST);
            s.on_ground = false;
        } else {
            s.vel.y = 0.0;
        }
    }
    if r.hit[2] {
        s.vel.z = 0.0;
    }
    // Swimming into a wall with jump held hops out of the water.
    if s.in_water && !falls && jump && (r.hit[0] || r.hit[2]) {
        s.vel.y = 5.5;
    }
    if s.flying && s.on_ground {
        s.flying = false;
    }
}

/// True if a block at `p` would overlap the player.
pub fn block_intersects_player(state: &PlayerState, p: IVec3) -> bool {
    state.aabb().intersects(&Aabb::block(p))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;
    use rustc_hash::FxHashMap;

    /// Infinite test world: floor below y=0, plus explicit overrides.
    struct TestWorld {
        overrides: FxHashMap<IVec3, BlockId>,
    }
    impl BlockAccess for TestWorld {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(*self.overrides.get(&p).unwrap_or(if p.y < 0 { &STONE } else { &AIR }))
        }
    }
    fn world() -> TestWorld {
        TestWorld { overrides: FxHashMap::default() }
    }

    fn run(s: &mut PlayerState, input: InputCmd, w: &TestWorld, ticks: usize) {
        for _ in 0..ticks {
            step(s, &input, w);
        }
    }

    #[test]
    fn nobody_climbs_a_waterfall_but_shallows_are_waded() {
        let mut w = world();
        for y in 0..12 {
            w.overrides.insert(IVec3::new(0, y, 0), WATERFALL);
            w.overrides.insert(IVec3::new(0, y, -1), STONE);
        }
        let up = InputCmd { forward: 1, buttons: buttons::JUMP | buttons::SPRINT, ..Default::default() };
        let mut s = PlayerState { pos: DVec3::new(0.5, 6.0, 0.5), ..Default::default() };
        let mut best = s.pos.y;
        for _ in 0..600 {
            step(&mut s, &up, &w);
            best = best.max(s.pos.y);
        }
        assert!(best < 6.1 && s.pos.y < 1.5, "got up to {best}, and ended at {}", s.pos.y);
        // Half a block of water neither floats you nor stops you jumping.
        let mut w = world();
        w.overrides.extend((-3..=3).flat_map(|x| (-30..=3).map(move |z| (IVec3::new(x, 0, z), FLOW_4))));
        let mut s = PlayerState { pos: DVec3::new(0.5, 0.0, 0.5), on_ground: true, ..Default::default() };
        run(&mut s, InputCmd { forward: 1, ..Default::default() }, &w, 60);
        assert!(!s.in_water && s.on_ground && s.pos.z < -2.5, "{s:?}");
    }

    #[test]
    fn spectator_passes_through_terrain_and_hovers() {
        let w = world();
        let mut s = PlayerState { pos: DVec3::new(0.5, 5.0, 0.5), mode: GameMode::Spectator, ..Default::default() };
        // No gravity: idle spectators stay put.
        run(&mut s, InputCmd::default(), &w, 120);
        assert!((s.pos.y - 5.0).abs() < 1e-9);
        // Descend straight through the solid floor.
        let down = InputCmd { buttons: buttons::SNEAK, speed_level: SPECTATOR_DEFAULT_LEVEL, ..Default::default() };
        run(&mut s, down, &w, 240);
        assert!(s.pos.y < -10.0, "stopped at {}", s.pos.y);
        // Faster levels go further in the same time.
        let fwd = |level| {
            let mut t = PlayerState { mode: GameMode::Spectator, ..Default::default() };
            run(&mut t, InputCmd { forward: 1, speed_level: level, ..Default::default() }, &w, 60);
            -t.pos.z
        };
        assert!(fwd(8) > fwd(3) * 4.0 && fwd(3) > fwd(0) * 2.0);
    }

    #[test]
    fn falls_and_lands_exactly_on_floor() {
        let w = world();
        let mut s = PlayerState { pos: DVec3::new(0.5, 20.0, 0.5), ..Default::default() };
        run(&mut s, InputCmd::default(), &w, 240);
        assert!(s.on_ground);
        assert!((s.pos.y - 0.0).abs() < 1e-9, "y = {}", s.pos.y);
        assert_eq!(s.vel.y, 0.0);
    }

    #[test]
    fn hostile_input_cannot_corrupt_the_state() {
        let w = world();
        let mut s = PlayerState { pos: DVec3::new(0.5, 1.0, 0.5), ..Default::default() };
        for (yaw, pitch) in [(f32::NAN, 0.0), (f32::INFINITY, f32::NAN), (1e30, -1e30)] {
            let mut cmd = InputCmd { yaw, pitch, forward: i8::MAX, strafe: i8::MIN, speed_level: u8::MAX, ..Default::default() };
            cmd.sanitize();
            assert!(cmd.yaw.is_finite() && cmd.pitch.abs() <= std::f32::consts::FRAC_PI_2);
            assert_eq!((cmd.forward, cmd.strafe), (1, -1));
            step(&mut s, &cmd, &w);
            assert!(s.pos.is_finite() && s.vel.is_finite(), "{s:?}");
        }
    }

    #[test]
    fn no_tunneling_at_terminal_velocity() {
        let mut w = world();
        // A single-block-thick platform far above the floor.
        for x in -2..=2 {
            for z in -2..=2 {
                w.overrides.insert(IVec3::new(x, 100, z), STONE);
            }
        }
        let mut s = PlayerState { pos: DVec3::new(0.5, 3000.0, 0.5), ..Default::default() };
        run(&mut s, InputCmd::default(), &w, 60 * 60);
        assert!((s.pos.y - 101.0).abs() < 1e-9, "landed at {}", s.pos.y);
    }

    #[test]
    fn walls_stop_horizontal_motion() {
        let mut w = world();
        for y in 0..3 {
            for z in -5..5 {
                w.overrides.insert(IVec3::new(3, y, z), STONE);
            }
        }
        let mut s = PlayerState { pos: DVec3::new(0.5, 0.0, 0.5), on_ground: true, ..Default::default() };
        // yaw = -90deg looks toward +X.
        let input = InputCmd { yaw: -std::f32::consts::FRAC_PI_2, forward: 1, ..Default::default() };
        run(&mut s, input, &w, 120);
        assert!((s.pos.x - (3.0 - PLAYER_HALF_WIDTH)).abs() < 1e-9, "x = {}", s.pos.x);
    }

    #[test]
    fn jump_clears_one_block() {
        let mut w = world();
        for z in -5..5 {
            w.overrides.insert(IVec3::new(2, 0, z), STONE);
        }
        let mut s = PlayerState { pos: DVec3::new(0.5, 0.0, 0.5), on_ground: true, ..Default::default() };
        let input = InputCmd {
            yaw: -std::f32::consts::FRAC_PI_2,
            forward: 1,
            buttons: buttons::JUMP,
            ..Default::default()
        };
        run(&mut s, input, &w, 90);
        assert!(s.pos.x > 3.0, "x = {}", s.pos.x);
    }

    #[test]
    fn sneaking_does_not_walk_off_ledges() {
        let mut w = world();
        // Raised platform x in [0, 4), y = 0 top surface at y = 1... edge at x = 4.
        for x in 0..4 {
            for z in -3..3 {
                w.overrides.insert(IVec3::new(x, 0, z), STONE);
            }
        }
        let mut s = PlayerState { pos: DVec3::new(2.5, 1.0, 0.5), on_ground: true, ..Default::default() };
        let input = InputCmd {
            yaw: -std::f32::consts::FRAC_PI_2,
            forward: 1,
            buttons: buttons::SNEAK,
            ..Default::default()
        };
        run(&mut s, input, &w, 240);
        assert!((s.pos.y - 1.0).abs() < 1e-9, "fell to {}", s.pos.y);
        assert!(s.pos.x < 4.0 + PLAYER_HALF_WIDTH);
    }

    #[test]
    fn deterministic() {
        let w = world();
        let mut a = PlayerState { pos: DVec3::new(0.5, 5.0, 0.5), ..Default::default() };
        let mut b = a;
        for i in 0..500u32 {
            let input = InputCmd {
                seq: i,
                yaw: i as f32 * 0.01,
                forward: (i % 3) as i8 - 1,
                strafe: (i % 5 == 0) as i8,
                buttons: if i % 40 == 0 { buttons::JUMP } else { 0 },
                ..Default::default()
            };
            step(&mut a, &input, &w);
            step(&mut b, &input, &w);
        }
        assert_eq!(a, b);
    }

    #[test]
    fn stairs_are_walked_up_and_fences_are_not_jumped() {
        let east = InputCmd { yaw: -std::f32::consts::FRAC_PI_2, forward: 1, ..Default::default() };
        let mut w = world();
        for x in 0..5 {
            for z in -1..=1 {
                w.overrides.insert(IVec3::new(x + 2, x, z), PLANK_STAIRS);
                for y in 0..x {
                    w.overrides.insert(IVec3::new(x + 2, y, z), STONE);
                }
            }
        }
        let mut s = PlayerState { pos: DVec3::new(0.5, 0.0, 0.5), on_ground: true, ..Default::default() };
        let mut top = 0.0f64;
        for _ in 0..180 {
            step(&mut s, &east, &w);
            top = top.max(s.pos.y);
        }
        assert!((top - 5.0).abs() < 1e-6, "climbed to {top}");

        let mut w = world();
        for z in -4..=4 {
            w.overrides.insert(IVec3::new(2, 0, z), FENCE);
        }
        let mut s = PlayerState { pos: DVec3::new(0.5, 0.0, 0.5), on_ground: true, ..Default::default() };
        run(&mut s, InputCmd { buttons: buttons::JUMP | buttons::STEP, ..east }, &w, 240);
        assert!(s.pos.x < 2.5, "over the fence at {}", s.pos.x);
    }

    #[test]
    fn a_rope_bridge_holds_you_and_its_rails_keep_you_on() {
        let mut w = world();
        for x in 0..20 {
            w.overrides.insert(IVec3::new(x, 20, 0), ROPE_BRIDGE);
        }
        let mut s = PlayerState { pos: DVec3::new(5.5, 21.0, 0.5), on_ground: true, ..Default::default() };
        // Along it, then hard against the side, jumping.
        run(&mut s, InputCmd { yaw: -std::f32::consts::FRAC_PI_2, forward: 1, ..Default::default() }, &w, 60);
        assert!(s.pos.x > 9.0 && s.pos.y == 21.0, "{:?}", s.pos);
        run(&mut s, InputCmd { forward: 1, buttons: buttons::STEP, ..Default::default() }, &w, 120);
        assert_eq!(s.pos.y, 21.0, "walked off the side");
    }

    #[test]
    fn a_ladder_that_stands_free_holds_you_all_the_way_up() {
        let mut w = world();
        for y in 0..9 {
            w.overrides.insert(IVec3::new(1, y, 0), LADDER);
        }
        // To a ledge that only its top reaches.
        w.overrides.insert(IVec3::new(2, 8, 0), STONE);
        let mut s = PlayerState { pos: DVec3::new(0.5, 0.0, 0.5), on_ground: true, ..Default::default() };
        let east = InputCmd { yaw: -std::f32::consts::FRAC_PI_2, forward: 1, ..Default::default() };
        let mut ticks = 0;
        while !(s.on_ground && s.pos.y >= 9.0) {
            step(&mut s, &east, &w);
            ticks += 1;
            assert!(ticks < 400, "it's at {}", s.pos);
            assert!(s.pos.y > 7.0 || s.pos.x < 1.8, "off the back of it at {}", s.pos);
        }
    }

    #[test]
    fn ladders_are_climbed_by_walking_into_them() {
        let mut w = world();
        for y in 0..6 {
            w.overrides.insert(IVec3::new(2, y, 0), STONE);
            w.overrides.insert(IVec3::new(1, y, 0), LADDER);
        }
        let mut s = PlayerState { pos: DVec3::new(0.5, 0.0, 0.5), on_ground: true, ..Default::default() };
        let east = InputCmd { yaw: -std::f32::consts::FRAC_PI_2, forward: 1, ..Default::default() };
        let mut top = 0.0f64;
        for _ in 0..300 {
            step(&mut s, &east, &w);
            top = top.max(s.pos.y);
        }
        assert!(top >= 6.0 && s.pos.x > 2.0, "reached {top} at {:?}", s.pos);
    }

    #[test]
    fn rising_air_lifts_a_parachute_but_nobody_else() {
        struct Column;
        impl BlockAccess for Column {
            fn block(&self, p: IVec3) -> Option<BlockId> {
                Some(if p.x * p.x + p.z * p.z < 49 && p.y < 200 { crate::blocks::UPDRAFT } else { crate::blocks::AIR })
            }
        }
        let fly = |has_parachute: bool| {
            let mut s = PlayerState { pos: DVec3::new(3.0, 100.0, 0.0), has_parachute, parachuting: has_parachute, ..Default::default() };
            for i in 0..60 * 8 {
                step(&mut s, &InputCmd { yaw: i as f32 * 0.03, ..Default::default() }, &Column);
            }
            s.pos
        };
        let up = fly(true);
        assert!(up.y > 170.0 && up.x.hypot(up.z) < 4.0, "ended at {up}");
        assert!(fly(false).y < 0.0);
    }

    #[test]
    fn whoever_rides_goes_nowhere_by_themselves() {
        let w = world();
        let seat = Some(Seat { ride: 3, place: 0 });
        let mut s = PlayerState { pos: DVec3::new(0.5, 90.0, 0.5), ride: seat, has_parachute: true, ..Default::default() };
        let from = s.pos;
        run(&mut s, InputCmd { forward: 1, buttons: buttons::JUMP, ..Default::default() }, &w, 60);
        assert!(s.pos == from && s.ride == seat && !s.parachuting);
    }

    #[test]
    fn a_parachute_holds_back_the_same_every_way() {
        let w = world();
        // How far it carries you on, out of a shot.
        let goes = |vel: DVec3| {
            let mut s = PlayerState { pos: DVec3::new(0.5, 1000.0, 0.5), vel, has_parachute: true, parachuting: true, ..Default::default() };
            run(&mut s, InputCmd::default(), &w, 180);
            s.pos - DVec3::new(0.5, 1000.0, 0.5) + DVec3::Y * PARACHUTE_SINK * 3.0
        };
        let (along, up, down) = (goes(DVec3::X * 100.0).x, goes(DVec3::Y * 100.0).y, -goes(DVec3::NEG_Y * 100.0).y);
        assert!((18.0..25.0).contains(&along) && (up - along).abs() < 2.0 && (down - along).abs() < 2.0, "{along} along, {up} up, {down} down");
        // Mostly down stays mostly down.
        let d = goes(DVec3::new(20.0, -100.0, 0.0));
        assert!(d.x < 5.0 && -d.y > 4.0 * d.x, "went {d}");
    }

    #[test]
    fn parachutes_open_at_any_height_and_hardly_steer() {
        let w = world();
        let mut s = PlayerState { pos: DVec3::new(0.5, 1000.0, 0.5), has_parachute: true, ..Default::default() };
        run(&mut s, InputCmd::default(), &w, 30);
        let falling = s.vel.y;
        run(&mut s, InputCmd { buttons: buttons::JUMP, ..Default::default() }, &w, 1);
        assert!(s.parachuting && falling < -10.0);
        let from = s.pos;
        run(&mut s, InputCmd { forward: 1, ..Default::default() }, &w, 600);
        let d = s.pos - from;
        assert!((-36.0..-28.0).contains(&d.z) && (-60.0..-39.0).contains(&d.y), "went {d}");
        // A storm takes it further than you can.
        s.wind = 255;
        let from = s.pos;
        run(&mut s, InputCmd { yaw: std::f32::consts::FRAC_PI_2, forward: 1, ..Default::default() }, &w, 600);
        assert!(s.pos.x > from.x, "blown to {}", s.pos - from);
        // Tapping jump again folds it away; without one nothing opens.
        run(&mut s, InputCmd { buttons: buttons::JUMP, ..Default::default() }, &w, 1);
        assert!(!s.parachuting);
        let mut none = PlayerState { pos: DVec3::new(0.5, 1000.0, 0.5), ..Default::default() };
        run(&mut none, InputCmd { buttons: buttons::JUMP, ..Default::default() }, &w, 5);
        assert!(!none.parachuting);
        let mut low = PlayerState { pos: DVec3::new(0.5, 500.0, 0.5), has_parachute: true, parachuting: true, ..Default::default() };
        run(&mut low, InputCmd::default(), &w, 180);
        assert!(low.parachuting && low.vel.y > -4.1, "sinking at {}", low.vel.y);
    }
}
