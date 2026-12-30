//! Things people ride in: where the server has them, smoothed, how they're
//! drawn, and what whoever is aboard gets told.

use std::collections::VecDeque;
use std::f32::consts::FRAC_PI_4;

use glam::{Affine3A, DVec3, Quat, Vec3};
use oc_core::cannon::PIVOT;
use oc_core::ride::BALLOON_CLIMB;
use oc_core::lift;
use oc_core::world::VoxelWorld;
use oc_core::{RideKind, Seat, blocks};
use oc_protocol::{EntityId, LiftHeld, RidePose, RideReport};
use rustc_hash::FxHashMap;

use crate::creatures::enters;
use crate::body::push_parachute;
use crate::fx::{FLAME_HALF, ItemArt, Particles, light_at};
use crate::gui::{self, Color};
use crate::render::{BOX_EMISSIVE, BOX_ITEM, BOX_PART, BoxInstance, Caster, MAX_OCCLUDERS, ModelBatch};

const TICKS: f64 = oc_server::TICK_RATE as f64;
/// They're shown this many ticks in the past, so that there's always news of
/// where they went next.
const BEHIND: f64 = 2.0;
/// Further out than this, and the clock is simply set right.
const ADRIFT: f64 = 6.0;
/// For how many ticks without news it's taken to go on as it went. The last
/// news of whatever stops says that it stands still.
const LATE: f64 = 5.0;
/// Further than this in one tick, and it didn't fly there.
const LEAP: f64 = 12.0;
/// Faster than this, and it leaves smoke behind.
const SMOKES: f64 = 25.0;
/// How far off they cast shadows.
const SHADOWS: f64 = 90.0;

struct Ride {
    kind: RideKind,
    lit: bool,
    /// Where it was, at which tick.
    track: VecDeque<(f64, RidePose)>,
    now: RidePose,
    /// Blocks a second, upwards, as shown.
    climb: f64,
    /// How far open its parachute is, for a bag.
    chute: f32,
    /// How high up its winch is, for a lift.
    winch: Option<i32>,
}

/// Which tick is being shown: it runs on evenly, however unevenly news comes.
#[derive(Default)]
struct Clock {
    /// The last tick there was news of, and how long ago that was.
    news: Option<(f64, f64)>,
    now: f64,
}

impl Clock {
    fn heard(&mut self, tick: f64) {
        self.news = Some((tick, 0.0));
    }

    fn run(&mut self, dt: f64) {
        self.now += dt * TICKS;
        let Some((tick, ago)) = &mut self.news else { return };
        *ago += dt;
        let off = *tick + *ago * TICKS - BEHIND - self.now;
        self.now += if off.abs() > ADRIFT { off } else { off * (dt * 2.0).min(1.0) };
    }
}

#[derive(Default)]
pub struct Rides {
    all: FxHashMap<EntityId, Ride>,
    clock: Clock,
    /// What lifts on their way have on them, and where.
    loads: FxHashMap<EntityId, Vec<(EntityId, DVec3)>>,
    /// How the one you're in is doing.
    pub report: Option<RideReport>,
}

impl Ride {
    /// Where its flame is while it's lit. A bag's is no flame.
    fn flame(&self) -> Option<DVec3> {
        match self.kind {
            RideKind::Balloon => Some(self.now.pos + DVec3::Y * FIRE),
            RideKind::Cannon => {
                let turn = Quat::from_rotation_y(self.now.yaw) * Quat::from_rotation_x(self.now.pitch);
                Some(self.now.pos + DVec3::Y * PIVOT + (turn * VENT).as_dvec3())
            }
            // It has no fuse.
            RideKind::ElectricCannon => None,
            RideKind::Shot | RideKind::Bag | RideKind::Lift => None,
        }
    }
}

/// The short way round.
pub fn turn(by: f32) -> f32 {
    use std::f32::consts::{PI, TAU};
    (by + PI).rem_euclid(TAU) - PI
}

impl Ride {
    fn go(&mut self, tick: f64, pose: RidePose) {
        let Some(&(last, before)) = self.track.back() else {
            self.track.push_back((tick, pose));
            return;
        };
        if before.pos.distance(pose.pos) > LEAP {
            self.track.clear();
        } else if tick > last + 1.5 {
            // It stood still until just now.
            self.track.push_back((tick - 1.0, before));
        }
        self.track.push_back((tick, pose));
    }

    /// Between what was told, or if news is late, further along the same way.
    fn at(&mut self, tick: f64) -> RidePose {
        while self.track.len() > 2 && self.track[1].0 <= tick {
            self.track.pop_front();
        }
        match (self.track.front(), self.track.get(1)) {
            (Some((t0, a)), Some((t1, b))) if tick > *t0 => {
                let t = (tick.min(t1 + LATE) - t0) / (t1 - t0).max(1e-6);
                RidePose { pos: a.pos.lerp(b.pos, t), yaw: a.yaw + turn(b.yaw - a.yaw) * t as f32, pitch: a.pitch + (b.pitch - a.pitch) * t as f32 }
            }
            (Some((_, a)), _) => *a,
            _ => self.now,
        }
    }
}

impl Rides {
    /// Also tells of one that has changed: its fire lit, or gone out.
    pub fn spawn(&mut self, id: EntityId, kind: RideKind, pose: RidePose, lit: bool, winch: Option<i32>) {
        let r = self.all.entry(id).or_insert_with(|| Ride { kind, lit, track: VecDeque::from([(0.0, pose)]), now: pose, climb: 0.0, chute: 0.0, winch });
        (r.kind, r.lit, r.winch) = (kind, lit, winch);
    }

    pub fn moved(&mut self, tick: u64, moves: Vec<(EntityId, RidePose)>) {
        self.clock.heard(tick as f64);
        for (id, pose) in moves {
            if let Some(r) = self.all.get_mut(&id) {
                r.go(tick as f64, pose);
            }
        }
    }

    pub fn remove(&mut self, id: EntityId) {
        self.all.remove(&id);
        self.loads.remove(&id);
    }

    pub fn load(&mut self, id: EntityId, loads: Vec<(EntityId, DVec3)>) {
        self.loads.insert(id, loads);
    }

    /// Where whatever stands on a lift that's on its way is, as shown.
    pub fn carried(&self) -> impl Iterator<Item = (EntityId, DVec3)> {
        let on = |(id, loads): (&EntityId, &'_ Vec<(EntityId, DVec3)>)| Some((self.all.get(id)?.now.pos, loads.clone()));
        self.loads.iter().filter_map(on).flat_map(|(at, loads)| loads.into_iter().map(move |(id, off)| (id, at + off)))
    }

    pub fn update(&mut self, dt: f32) {
        self.clock.run(dt as f64);
        for r in self.all.values_mut() {
            let before = r.now.pos.y;
            r.now = r.at(self.clock.now);
            let climb = (r.now.pos.y - before) / (dt as f64).max(1e-4);
            r.climb += (climb.clamp(-60.0, 60.0) - r.climb) * (1.0 - (-dt as f64 * 6.0).exp());
            r.chute += ((r.lit as u8 as f32) - r.chute) * (1.0 - (-dt * if r.lit { 2.5 } else { 6.0 }).exp());
        }
        for (id, at) in self.carried().collect::<Vec<_>>() {
            if let Some(r) = self.all.get_mut(&id) {
                r.now.pos = at;
            }
        }
    }

    /// Leaves smoke behind whatever has just been fired.
    pub fn smoke(&self, dt: f32, particles: &mut Particles, art: &ItemArt) {
        for r in self.all.values().filter(|r| matches!(r.kind, RideKind::Shot | RideKind::Bag) && !r.lit) {
            let (Some((t0, a)), Some((t1, b))) = (r.track.front(), r.track.get(1)) else { continue };
            let vel = (b.pos - a.pos) / (t1 - t0).max(1e-6) * TICKS;
            if vel.y > SMOKES {
                // Behind it, so that whoever flies sees where they're going.
                let tail = r.now.pos - vel.normalize() * 2.0;
                particles.trail(tail - vel * dt as f64, tail, art);
            }
        }
    }

    /// Where one is, as shown.
    pub fn pose(&self, id: EntityId) -> Option<RidePose> {
        self.all.get(&id).map(|r| r.now)
    }

    /// Whether the one you're in stands on something.
    pub fn landed(&self) -> bool {
        matches!(self.report, Some(RideReport::Balloon { landed: true, .. } | RideReport::Cannon { .. }))
    }

    /// Whether it's a balloon with nothing left to burn.
    pub fn spent(&self) -> bool {
        matches!(self.report, Some(RideReport::Balloon { fuel, .. }) if fuel <= 0.0)
    }

    /// Where the feet of whoever sits there are, as shown.
    pub fn seat(&self, s: Seat) -> Option<DVec3> {
        self.all.get(&s.ride).map(|r| r.kind.seat(r.now.pos, r.now.yaw, s.place))
    }

    pub fn kind(&self, id: EntityId) -> Option<RideKind> {
        self.all.get(&id).map(|r| r.kind)
    }

    pub fn nearest(&self, to: DVec3) -> Option<EntityId> {
        self.all.iter().min_by(|a, b| a.1.now.pos.distance(to).total_cmp(&b.1.now.pos.distance(to))).map(|(id, _)| *id)
    }

    /// Which way a lift would go if it were sent off now: up, or not.
    pub fn sends_up(&self, id: EntityId) -> bool {
        self.all.get(&id).is_some_and(|r| r.winch.is_some_and(|w| r.now.pos.y < (w - lift::HANGS) as f64 - 0.01))
    }

    /// The nearest along a ray, but for the one you're in, and how far off
    /// it is.
    pub fn aimed_at(&self, from: DVec3, dir: DVec3, reach: f64, mine: Option<EntityId>) -> Option<(EntityId, f64)> {
        self.all
            .iter()
            .filter(|(id, r)| Some(**id) != mine && r.kind != RideKind::Shot)
            .filter_map(|(id, r)| Some((*id, r.kind.target(r.now.pos).filter_map(|b| enters(from, dir, b.min, b.max)).min_by(f64::total_cmp)?)))
            .filter(|(_, d)| *d <= reach)
            .min_by(|a, b| a.1.total_cmp(&b.1))
    }

    /// Where the fire of a ride burns, if it does.
    pub fn fire(&self, id: EntityId) -> Option<DVec3> {
        self.all.get(&id).filter(|r| r.lit).and_then(Ride::flame)
    }

    /// What to say to whoever is in a balloon: how it's doing, and how to
    /// work it. `keys` names the keys to light the fire, let air out, open
    /// the hold and get out.
    pub fn say(&self, id: EntityId, endless: bool, keys: &[String; 4]) -> Option<[(Color, String); 2]> {
        let r = self.all.get(&id)?;
        let Some(RideReport::Balloon { fuel, landed }) = self.report else { return None };
        let going = match r.climb {
            _ if landed => "on the ground".into(),
            c if c > 0.3 => format!("climbing {c:.0} blocks a second"),
            c if c < -0.3 => format!("sinking {:.0} blocks a second", -c),
            _ => "holding still".into(),
        };
        let mut now = format!("Fire {}, {going}", if r.lit { "lit" } else { "out" });
        if !endless {
            now += &match fuel as f64 * BALLOON_CLIMB {
                f if f < 1.0 => ", no fuel".into(),
                f => format!(", fuel to climb {:.0} blocks", (f / 10.0).ceil() * 10.0),
            };
        }
        let [light, vent, hold, out] = keys;
        let light = format!("{light}: fire {}", if r.lit { "out" } else { "on" });
        Some([(gui::TEXT, now), (gui::MUTED, format!("{light}   {vent}: sink   {hold}: cargo   {out}: get out"))])
    }

    /// What to say to whoever is on a lift that's on its way: how it's
    /// doing, and with `keys` as above, how to work it.
    pub fn say_lift(&self, id: EntityId, keys: &[String; 4]) -> Option<Vec<(Color, String)>> {
        let r = self.all.get(&id)?;
        let Some(RideReport::Lift { to, level, held }) = self.report else { return None };
        let left = to as f64 - r.now.pos.y;
        let way = format!("{:.0} blocks to go", left.abs().ceil());
        let mut lines = vec![match held {
            Some(LiftHeld::NoPower) => (gui::WARN, format!("No power: it holds here, {way}")),
            Some(LiftHeld::Blocked) => (gui::WARN, format!("Something is in its shaft: it holds here, {way}")),
            None => (gui::TEXT, format!("Going {}, {way}, {:.0} blocks a second", if left > 0.0 { "up" } else { "down" }, r.climb.abs())),
        }];
        if held.is_none() && level < 0.995 {
            lines.push((gui::WARN, format!("At {:.0}% power", (level * 100.0).floor())));
        }
        let [up, down, hold, out] = keys;
        lines.push((gui::MUTED, format!("{up}: go up   {down}: go down   {hold}: cargo   {out}: get off")));
        Some(lines)
    }

    /// Where fires burn is added to `flames`.
    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3, time: f32, flames: &mut Vec<DVec3>) {
        let mut near: Vec<(f64, &Ride)> = self.all.values().map(|r| (r.now.pos.distance_squared(eye), r)).collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (d2, r) in near {
            let light = light_at(world, r.now.pos + DVec3::Y * 1.6);
            let frame = Affine3A::from_rotation_translation(Quat::from_rotation_y(r.now.yaw), (r.now.pos - eye).as_vec3());
            // Where its shadow comes from.
            let bulk: &[(f32, Vec3)] = match r.kind {
                RideKind::Balloon => {
                    push_balloon(out, art, frame, light, r.lit);
                    &[(4.6, Vec3::new(1.4, 0.9, 1.4)), (0.5, Vec3::new(0.62, 0.42, 0.62))]
                }
                RideKind::Cannon | RideKind::ElectricCannon => {
                    push_cannon(out, art, frame, r.now.pitch, (r.kind == RideKind::ElectricCannon).then_some(r.lit), light);
                    &[(0.6, Vec3::new(0.5, 0.55, 0.45))]
                }
                RideKind::Bag => {
                    push_bag(out, art, frame, light);
                    let hung = (r.now.pos - eye).as_vec3() - Vec3::Y * 0.5;
                    push_parachute(out, art, r.now.yaw, hung, false, light, r.chute, time);
                    &[(0.4, Vec3::new(0.4, 0.4, 0.4))]
                }
                RideKind::Lift => {
                    push_platform(out, art, frame, light);
                    let up = r.winch.map_or(0.0, |w| (w as f64 - r.now.pos.y) as f32);
                    push_line(out, frame, Vec3::Y * YOKE, Vec3::Y * up.max(YOKE), 0.07, art.extra("gunmetal") as u32, light);
                    &[(0.125, Vec3::new(1.5, 0.125, 1.5))]
                }
                RideKind::Shot => &[],
            };
            if r.lit {
                flames.extend(r.flame());
            }
            if d2 < SHADOWS * SHADOWS && out.casters.len() + bulk.len() <= MAX_OCCLUDERS {
                for (y, half) in bulk {
                    out.casters.push(Caster {
                        center: frame.transform_point3(Vec3::Y * *y),
                        axes: [Vec3::X * half.x, Vec3::Y * half.y, Vec3::Z * half.z].map(|a| frame.transform_vector3(a)),
                    });
                }
            }
        }
    }
}

/// Where a cannon's fuse burns, from the middle of its barrel's axle.
const VENT: Vec3 = Vec3::new(0.0, 0.36, 0.3);

/// How high up in a balloon its fire is.
const FIRE: f64 = 2.56;

/// Adds a box of cloth, wood or the like, with pixels as big as the world's.
/// `corner` is where in the texture its lowest corner is, in pixels.
pub fn push_part(out: &mut ModelBatch, frame: Affine3A, center: Vec3, half: Vec3, layer: u32, corner: [u32; 3], light: u32) {
    let axes = [Vec3::X * half.x, Vec3::Y * half.y, Vec3::Z * half.z].map(|a| frame.transform_vector3(a));
    let px = (half * 32.0).max(Vec3::ONE).round();
    let six = |x: u32, y: u32, z: u32| x & 63 | (y & 63) << 6 | (z & 63) << 12;
    let tex = [BOX_PART, layer | layer << 10 | layer << 20, six(px.x as u32, px.y as u32, px.z as u32), six(corner[0], corner[1], corner[2])];
    out.boxes.push(BoxInstance::new(frame.transform_point3(center), axes, light, tex));
}

/// A line from one place to another, `thick` across.
pub fn push_line(out: &mut ModelBatch, frame: Affine3A, from: Vec3, to: Vec3, thick: f32, layer: u32, light: u32) {
    let along = to - from;
    let turn = Quat::from_rotation_arc(Vec3::Y, along.normalize_or(Vec3::Y));
    let frame = frame * Affine3A::from_rotation_translation(turn, (from + to) * 0.5);
    push_part(out, frame, Vec3::ZERO, Vec3::new(thick * 0.5, along.length() * 0.5, thick * 0.5), layer, [0; 3], light);
}

fn push_balloon(out: &mut ModelBatch, art: &ItemArt, frame: Affine3A, light: u32, lit: bool) {
    let face = |b| art.faces(b)[2] as u32;
    let (wicker, wood, line, iron) = (face(blocks::THATCH), face(blocks::PLANKS), face(blocks::ROPE), face(blocks::FURNACE));
    let sail = art.extra("sail") as u32;
    let mut part = |center: [f32; 3], half: [f32; 3], layer: u32| {
        // Stripes run on from box to box: they're counted from the middle.
        let corner = std::array::from_fn(|i| ((center[i] - half[i]) * 16.0 + 64.0).round() as u32 % 16);
        push_part(out, frame, center.into(), half.into(), layer, corner, light);
    };
    // The basket: a floor, four sides, a rail around the top.
    part([0.0, 0.06, 0.0], [0.7, 0.06, 0.7], wood);
    for side in [-1.0, 1.0] {
        part([side * 0.65, 0.54, 0.0], [0.05, 0.42, 0.7], wicker);
        part([0.0, 0.54, side * 0.65], [0.6, 0.42, 0.05], wicker);
        part([side * 0.65, 1.02, 0.0], [0.08, 0.06, 0.73], wood);
        part([0.0, 1.02, side * 0.65], [0.57, 0.06, 0.08], wood);
    }
    // The burner, on a crossbar between the lines.
    part([0.0, 2.1, 0.0], [0.6, 0.03, 0.03], wood);
    part([0.0, 2.1, 0.0], [0.03, 0.03, 0.6], wood);
    part([0.0, 2.18, 0.0], [0.14, 0.08, 0.14], iron);
    // The envelope, wide in the middle and drawn in at both ends.
    for (y, high, wide, deep) in [
        (2.85, 0.15, 0.62, 0.62),
        (3.2, 0.2, 1.05, 0.8),
        (3.2, 0.2, 0.8, 1.05),
        (3.65, 0.25, 1.45, 1.05),
        (3.65, 0.25, 1.05, 1.45),
        (4.65, 0.75, 1.7, 1.2),
        (4.65, 0.75, 1.2, 1.7),
        (4.65, 0.75, 1.5, 1.5),
        (5.65, 0.25, 1.45, 1.05),
        (5.65, 0.25, 1.05, 1.45),
        (6.05, 0.15, 1.05, 0.8),
        (6.05, 0.15, 0.8, 1.05),
        (6.3, 0.1, 0.6, 0.6),
    ] {
        part([0.0, y, 0.0], [wide, high, deep], sail);
    }
    for (x, z) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
        push_line(out, frame, Vec3::new(x * 0.65, 1.05, z * 0.65), Vec3::new(x * 0.58, 2.75, z * 0.58), 0.05, line, light);
    }
    if lit {
        let layer = art.extra("flame_0") as u32;
        for turn in [FRAC_PI_4, -FRAC_PI_4] {
            let sheet = frame * Affine3A::from_rotation_translation(Quat::from_rotation_y(turn), Vec3::Y * FIRE as f32);
            let axes = [Vec3::X, Vec3::Y, Vec3::Z].map(|a| sheet.transform_vector3(a * FLAME_HALF * 1.8));
            out.boxes.push(BoxInstance::new(sheet.translation.into(), axes, light, [BOX_ITEM | BOX_EMISSIVE, layer, 16 << 10 | 16 << 15, 0]));
        }
    }
}

/// The part a cannon's barrel is made of: how far along it, how wide, and
/// how long, half and half.
const STAVES: [(f32, f32, f32); 5] = [(0.42, 0.24, 0.06), (0.1, 0.34, 0.28), (-0.62, 0.28, 0.46), (-1.28, 0.24, 0.24), (-1.58, 0.31, 0.12)];

/// `coils`: for an electric one, whether it's about to fire.
fn push_cannon(out: &mut ModelBatch, art: &ItemArt, frame: Affine3A, pitch: f32, coils: Option<bool>, light: u32) {
    let wood = art.faces(blocks::HARDWOOD_PLANKS)[2] as u32;
    let [steel, dark] = ["gunmetal", "dark"].map(|n| art.extra(n) as u32);
    let mut part = |frame: Affine3A, center: [f32; 3], half: [f32; 3], layer: u32| {
        let corner = std::array::from_fn(|i| ((center[i] - half[i]) * 16.0 + 64.0).round() as u32 % 16);
        push_part(out, frame, center.into(), half.into(), layer, corner, light);
    };
    // A bed that turns on a plate, and two cheeks that hold the barrel.
    part(frame, [0.0, 0.05, 0.0], [0.62, 0.05, 0.62], steel);
    part(frame, [0.0, 0.17, 0.0], [0.52, 0.07, 0.56], wood);
    for side in [-1.0, 1.0] {
        part(frame, [side * 0.43, 0.52, 0.06], [0.08, 0.28, 0.42], wood);
        part(frame, [side * 0.43, 0.94, 0.02], [0.08, 0.14, 0.24], wood);
        part(frame, [side * 0.52, PIVOT as f32, 0.0], [0.03, 0.09, 0.09], steel);
    }
    // Its cranks: two at the side, for turn and tilt, and the powder's behind.
    for (at, arm) in [([0.55, 0.42, 0.3], 0.0), ([0.55, 0.62, -0.1], pitch * 6.0)] {
        let crank = frame * Affine3A::from_rotation_translation(Quat::from_rotation_x(arm), Vec3::from(at));
        part(crank, [0.03, 0.0, 0.0], [0.03, 0.03, 0.03], steel);
        part(crank, [0.07, 0.07, 0.0], [0.015, 0.1, 0.02], steel);
        part(crank, [0.13, 0.15, 0.0], [0.06, 0.02, 0.02], wood);
    }
    part(frame, [0.0, 0.36, 0.5], [0.12, 0.1, 0.05], steel);
    part(frame, [0.0, 0.36, 0.57], [0.03, 0.03, 0.03], dark);
    // The barrel, round as far as boxes go.
    let barrel = frame * Affine3A::from_rotation_translation(Quat::from_rotation_x(pitch), Vec3::Y * PIVOT as f32);
    for (z, r, long) in STAVES {
        part(barrel, [0.0, 0.0, z], [r, r * 0.6, long], steel);
        part(barrel, [0.0, 0.0, z], [r * 0.6, r, long * 0.999], steel);
        part(barrel, [0.0, 0.0, z], [r * 0.84, r * 0.84, long * 0.998], steel);
    }
    part(barrel, [0.0, 0.0, 0.52], [0.09, 0.09, 0.05], steel);
    part(barrel, [0.0, 0.0, -1.69], [0.19, 0.19, 0.015], dark);
    let Some(about_to) = coils else {
        part(barrel, [0.0, 0.33, VENT.z], [0.04, 0.03, 0.04], dark);
        return;
    };
    // Copper wound round the barrel, which glows before a shot.
    let (copper, light) = if about_to { (art.extra("charge") as u32, oc_core::pack_light(15, [15; 3]) as u32) } else { (art.faces(blocks::WIRE)[2] as u32, light) };
    for z in [-0.4, -0.62, -0.84, -1.2] {
        let r = if z < -1.1 { 0.27 } else { 0.31 };
        for (x, y) in [(r, r * 0.62), (r * 0.62, r), (r * 0.87, r * 0.87)] {
            push_part(out, barrel, Vec3::Z * z, Vec3::new(x, y, 0.05), copper, [0; 3], light);
        }
    }
}

fn push_bag(out: &mut ModelBatch, art: &ItemArt, frame: Affine3A, light: u32) {
    let (canvas, line) = (art.extra("canvas") as u32, art.faces(blocks::ROPE)[2] as u32);
    let mut part = |center: [f32; 3], half: [f32; 3], layer: u32| {
        let corner = std::array::from_fn(|i| ((center[i] - half[i]) * 16.0 + 64.0).round() as u32 % 16);
        push_part(out, frame, center.into(), half.into(), layer, corner, light);
    };
    part([0.0, 0.34, 0.0], [0.42, 0.28, 0.42], canvas);
    part([0.0, 0.34, 0.0], [0.34, 0.34, 0.34], canvas);
    part([0.0, 0.7, 0.0], [0.28, 0.08, 0.28], canvas);
    part([0.0, 0.86, 0.0], [0.17, 0.08, 0.17], canvas);
    // Tied round both ways, and at its neck.
    part([0.0, 0.34, 0.0], [0.435, 0.03, 0.435], line);
    part([0.0, 0.34, 0.0], [0.04, 0.35, 0.435], line);
    part([0.0, 0.34, 0.0], [0.435, 0.35, 0.04], line);
    part([0.0, 0.79, 0.0], [0.19, 0.03, 0.19], line);
}

/// Where a lift's four cords come together.
const YOKE: f32 = 2.95;

fn push_platform(out: &mut ModelBatch, art: &ItemArt, frame: Affine3A, light: u32) {
    let (wood, line) = (art.faces(blocks::HARDWOOD_PLANKS)[2] as u32, art.faces(blocks::ROPE)[2] as u32);
    let steel = art.extra("gunmetal") as u32;
    let mut part = |center: [f32; 3], half: [f32; 3], layer: u32| {
        let corner = std::array::from_fn(|i| ((center[i] - half[i]) * 16.0 + 64.0).round() as u32 % 16);
        push_part(out, frame, center.into(), half.into(), layer, corner, light);
    };
    part([0.0, 0.125, 0.0], [1.4375, 0.125, 1.4375], wood);
    // A steel rim, and the eyes that its cords are tied to.
    for side in [-1.0, 1.0] {
        part([side * 1.46875, 0.125, 0.0], [0.03125, 0.125, 1.5], steel);
        part([0.0, 0.125, side * 1.46875], [1.4375, 0.125, 0.03125], steel);
        for end in [-1.0, 1.0] {
            part([side * 1.4, 0.28, end * 1.4], [0.06, 0.03, 0.06], steel);
        }
    }
    part([0.0, YOKE, 0.0], [0.09, 0.07, 0.09], steel);
    for (x, z) in [(-1.0, -1.0), (-1.0, 1.0), (1.0, -1.0), (1.0, 1.0)] {
        push_line(out, frame, Vec3::new(x * 1.4, 0.3, z * 1.4), Vec3::new(x * 0.05, YOKE, z * 0.05), 0.05, line, light);
    }
}

/// Marks a block that's in the way of something, by its edges.
pub fn push_mark(out: &mut ModelBatch, art: &ItemArt, at: Vec3) {
    let layer = art.extra("warning") as u32;
    let frame = Affine3A::from_translation(at + Vec3::splat(0.5));
    let r = 0.52;
    for i in 0..12 {
        let (a, b) = (if i & 1 == 0 { -r } else { r }, if i & 2 == 0 { -r } else { r });
        let (from, to) = match i / 4 {
            0 => (Vec3::new(-r, a, b), Vec3::new(r, a, b)),
            1 => (Vec3::new(a, -r, b), Vec3::new(a, r, b)),
            _ => (Vec3::new(a, b, -r), Vec3::new(a, b, r)),
        };
        push_line(out, frame, from, to, 0.05, layer, u32::MAX);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pose(y: f64) -> RidePose {
        RidePose { pos: DVec3::Y * y, ..Default::default() }
    }

    fn one() -> Rides {
        let mut r = Rides::default();
        r.spawn(1, RideKind::Balloon, pose(0.0), false, None);
        r
    }

    #[test]
    fn uneven_news_still_makes_for_an_even_climb() {
        let mut r = one();
        // A quarter of a block a tick, told of up to 40 ms late, and now and
        // then by a lot more.
        let late = |i: u64| if i % 37 < 3 { 0.2 } else { [0.0, 0.03, 0.01, 0.04][i as usize % 4] };
        let mut news: Vec<(f64, u64)> = (1..=180).map(|i| (i as f64 * 0.05 + late(i), 5000 + i)).collect();
        // It still comes in order.
        for i in 1..news.len() {
            news[i].0 = news[i].0.max(news[i - 1].0);
        }
        let (mut last, mut now) = (0.0, 0.0);
        while now < 9.2 {
            now += 0.008;
            while news.first().is_some_and(|n| n.0 <= now) {
                let (_, tick) = news.remove(0);
                r.moved(tick, vec![(1, pose((tick - 5000) as f64 * 0.25))]);
            }
            r.update(0.008);
            let y = r.all[&1].now.pos.y;
            // 5 blocks a second is 0.04 in 8 ms.
            if now > 1.0 {
                assert!(now > 9.0 || (0.02..0.06).contains(&(y - last)), "at {now:.2} s: {last} to {y}");
            }
            last = y;
        }
        assert!(last > 44.0);
        // Then it stands still, and after a while goes on without a jump.
        r.moved(5181, vec![(1, pose(45.0))]);
        for _ in 0..500 {
            r.update(0.008);
        }
        let stood = r.all[&1].now.pos.y;
        assert_eq!(stood, 45.0);
        r.moved(5260, vec![(1, pose(45.25))]);
        r.update(0.008);
        assert!(r.all[&1].now.pos.y < 45.05);
    }

    #[test]
    fn what_stands_on_a_lift_goes_along_with_it_as_shown() {
        let mut r = one();
        r.spawn(7, RideKind::Lift, pose(100.0), true, Some(104));
        assert!(!r.sends_up(7));
        r.load(7, vec![(1, DVec3::new(0.5, 0.25, 0.0)), (30, DVec3::X)]);
        for tick in 1..=60 {
            r.moved(tick, vec![(7, pose(100.0 - tick as f64 * 1.75))]);
            r.update(0.05);
            let at = r.all[&7].now.pos;
            assert_eq!(r.all[&1].now.pos, at + DVec3::new(0.5, 0.25, 0.0), "even another ride");
            assert_eq!(r.carried().find(|(id, _)| *id == 30).unwrap().1, at + DVec3::X);
        }
        assert!(r.all[&7].now.pos.y < 20.0 && r.sends_up(7));
        r.report = Some(RideReport::Lift { to: -40, level: 0.5, held: None });
        let words: Vec<String> = r.say_lift(7, &["A", "B", "C", "D"].map(String::from)).unwrap().into_iter().map(|l| l.1).collect();
        assert!(words[0].starts_with("Going down, ") && words[0].ends_with(" blocks a second") && words[1] == "At 50% power", "{words:?}");
        r.load(7, Vec::new());
        assert_eq!(r.carried().count(), 0);
    }

    #[test]
    fn rides_are_drawn_inside_the_boxes_they_bump_with() {
        let art = ItemArt::default();
        let mut drawn: Vec<(RideKind, ModelBatch)> = [RideKind::Balloon, RideKind::Cannon, RideKind::Bag, RideKind::ElectricCannon].map(|k| (k, ModelBatch::default())).into();
        push_balloon(&mut drawn[0].1, &art, Affine3A::IDENTITY, 0, false);
        push_cannon(&mut drawn[1].1, &art, Affine3A::IDENTITY, 0.0, None, 0);
        push_cannon(&mut drawn[3].1, &art, Affine3A::IDENTITY, 0.0, Some(false), 0);
        push_bag(&mut drawn[2].1, &art, Affine3A::IDENTITY, 0);
        for (kind, out) in drawn {
            let (lo, hi) = kind.around(DVec3::ZERO);
            for b in &out.boxes {
                let [u, v, w] = b.axes.map(|a| Vec3::new(a[0], a[1], a[2]));
                assert!(u.cross(v).dot(w) > 0.0, "inside out");
                let r = u.abs() + v.abs() + w.abs();
                let (min, mut max) = (Vec3::from(b.center) - r, Vec3::from(b.center) + r);
                let mut min = min;
                if kind.is_cannon() {
                    // Only its barrel sticks out, over whatever is there.
                    (min.z, max.z) = (min.z.max(-0.7), max.z.min(0.7));
                }
                assert!(min.cmpge(lo.as_vec3() - 0.06).all() && max.cmple(hi.as_vec3() + 0.06).all(), "{kind:?}: {min} to {max}");
            }
        }
    }

    #[test]
    fn a_barrel_ends_where_shots_leave_it_and_turns_the_short_way() {
        let end = STAVES.iter().map(|(z, _, long)| z - long).fold(0.0, f32::min);
        assert!((end + oc_core::cannon::BARREL as f32).abs() < 0.05, "it ends at {end}");
        assert!((turn(6.2) + 0.083).abs() < 0.01 && (turn(-6.2) - 0.083).abs() < 0.01 && (turn(1.0) - 1.0).abs() < 0.001);
        let mut r = Rides::default();
        let at = |yaw| RidePose { yaw, ..Default::default() };
        r.spawn(1, RideKind::Cannon, at(0.0), false, None);
        r.moved(100, vec![(1, at(0.0))]);
        r.moved(101, vec![(1, at(-6.28))]);
        assert!(r.all.get_mut(&1).unwrap().at(100.5).yaw.abs() < 0.01);
    }

    #[test]
    fn you_aim_at_any_but_your_own() {
        let mut r = one();
        r.spawn(2, RideKind::Balloon, RidePose { pos: DVec3::X * 3.0, ..Default::default() }, false, None);
        let aim = |mine| r.aimed_at(DVec3::Y * 0.8, DVec3::X, 4.0, mine).map(|(id, _)| id);
        assert_eq!((aim(None), aim(Some(1)), aim(Some(2))), (Some(1), Some(2), Some(1)));
        // Looking through between the basket and the cloth finds it too, but
        // not past the side of the basket.
        let look = |z| r.aimed_at(DVec3::new(-3.0, 2.0, z), DVec3::X, 9.0, None).is_some();
        assert!(look(0.0) && look(0.6) && !look(1.2));
    }
}
