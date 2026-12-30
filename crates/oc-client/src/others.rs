//! The other players: where they are, how they move, and their names.

use std::collections::VecDeque;
use std::time::{Duration, Instant};

use glam::{DVec3, Vec3};
use oc_core::raycast::raycast;
use oc_core::world::VoxelWorld;
use oc_core::{ItemId, ItemStack, Seat};
use oc_protocol::{BodyPose, PlayerId};
use rustc_hash::FxHashMap;

use crate::body::{self, Animator, Held};
use crate::fx::{ItemArt, light_at};
use crate::gui;
use crate::render::ui::UiBatch;
use crate::render::{Camera, MAX_OCCLUDERS, ModelBatch};

/// They're shown a little in the past, so that there's always somewhere they
/// went next: it takes up the unevenness of the connection.
const BEHIND: Duration = Duration::from_millis(110);
/// How far apart the server's news of them is.
const TICK: Duration = Duration::from_millis(50);
/// Further than this in one go, and they didn't walk.
const LEAP: f64 = 6.0;
const HURT: f32 = 0.35;
/// How far off names can be read, and how far when somebody sneaks.
const NAMES: f64 = 48.0;
const NAMES_SNEAKING: f64 = 8.0;
/// How far off their bodies cast shadows.
const SHADOWS: f64 = 24.0;
/// The boxes of one body that do.
const CASTERS: usize = 8;

/// Jackets, as 5-6-5 linear colours: one for each name. Yours is teal.
const JACKETS: [[f32; 3]; 8] = [
    [0.33, 0.06, 0.05],
    [0.07, 0.11, 0.33],
    [0.36, 0.20, 0.04],
    [0.17, 0.07, 0.26],
    [0.10, 0.20, 0.05],
    [0.34, 0.12, 0.17],
    [0.22, 0.22, 0.21],
    [0.06, 0.06, 0.08],
];

struct Other {
    name: String,
    /// Where they were, and when.
    track: VecDeque<(Instant, BodyPose)>,
    /// As shown.
    now: BodyPose,
    held: Option<ItemId>,
    anim: Animator,
    hurt: f32,
    dye: u32,
}

#[derive(Default)]
pub struct Others {
    all: FxHashMap<PlayerId, Other>,
}

fn dye(name: &str) -> u32 {
    let n = name.bytes().fold(7usize, |h, b| h.wrapping_mul(31).wrapping_add(b as usize));
    let [r, g, b] = JACKETS[n % JACKETS.len()];
    (r * 31.0).round() as u32 | ((g * 63.0).round() as u32) << 5 | ((b * 31.0).round() as u32) << 11
}

/// Between two poses.
fn blend(a: &BodyPose, b: &BodyPose, t: f32) -> BodyPose {
    use std::f32::consts::{PI, TAU};
    let turn = (b.yaw - a.yaw + PI).rem_euclid(TAU) - PI;
    BodyPose {
        pos: a.pos.lerp(b.pos, t as f64),
        yaw: a.yaw + turn * t,
        pitch: a.pitch + (b.pitch - a.pitch) * t,
        flags: if t < 0.5 { a.flags } else { b.flags },
        ride: if t < 0.5 { a.ride } else { b.ride },
    }
}

impl Other {
    fn go(&mut self, pose: BodyPose, now: Instant) {
        let Some(&(last, before)) = self.track.back() else {
            self.track.push_back((now, pose));
            return;
        };
        if before.pos.distance_squared(pose.pos) > LEAP * LEAP {
            self.track.clear();
            self.track.push_back((now, pose));
            return;
        }
        // News that comes in a bunch is spread out again.
        let at = now.max(last + TICK).min(now + BEHIND);
        // They stood still until just now.
        if at > last + TICK * 3 {
            self.track.push_back((at - TICK, before));
        }
        self.track.push_back((at.max(last), pose));
    }

    fn at(&mut self, when: Instant) -> BodyPose {
        while self.track.len() > 1 && self.track[1].0 <= when {
            self.track.pop_front();
        }
        match (self.track.front(), self.track.get(1)) {
            (Some((t0, a)), Some((t1, b))) if when > *t0 => {
                blend(a, b, (when - *t0).as_secs_f32() / (*t1 - *t0).as_secs_f32().max(1e-4))
            }
            (Some((_, a)), _) => *a,
            _ => self.now,
        }
    }
}

impl Others {
    pub fn spawn(&mut self, id: PlayerId, name: String, held: Option<ItemId>, pose: BodyPose) {
        let track = VecDeque::from([(Instant::now(), pose)]);
        let dye = dye(&name);
        self.all.insert(id, Other { name, track, now: pose, held, anim: Animator::default(), hurt: 0.0, dye });
    }

    pub fn moved(&mut self, id: PlayerId, pose: BodyPose) {
        if let Some(o) = self.all.get_mut(&id) {
            o.go(pose, Instant::now());
        }
    }

    pub fn holds(&mut self, id: PlayerId, held: Option<ItemId>) {
        if let Some(o) = self.all.get_mut(&id) {
            o.held = held;
        }
    }

    pub fn swing(&mut self, id: PlayerId) {
        if let Some(o) = self.all.get_mut(&id) {
            o.anim.swing();
        }
    }

    pub fn hurt(&mut self, id: PlayerId) {
        if let Some(o) = self.all.get_mut(&id) {
            o.hurt = HURT;
        }
    }

    pub fn gone(&mut self, id: PlayerId) {
        self.all.remove(&id);
    }

    #[cfg(test)]
    pub fn seen(&self) -> Vec<(String, DVec3, Option<ItemId>)> {
        self.all.values().map(|o| (o.name.clone(), o.now.pos, o.held)).collect()
    }

    /// `digging` says who's at work on a block, and `seat` where a place in a
    /// ride is.
    pub fn update(&mut self, dt: f32, digging: impl Fn(PlayerId) -> bool, seat: impl Fn(Seat) -> Option<DVec3>) {
        let when = Instant::now().checked_sub(BEHIND).unwrap_or_else(Instant::now);
        for (id, o) in &mut self.all {
            o.now = o.at(when);
            // They stay put in what carries them.
            if let Some(at) = o.now.ride.and_then(&seat) {
                o.now.pos = at;
            }
            o.hurt = (o.hurt - dt).max(0.0);
            let digs = digging(*id);
            if digs {
                o.anim.strike(o.held.is_some_and(crate::solids::runs));
            }
            let busy = digs || o.anim.swinging();
            o.anim.update(dt, o.now.pos, &o.now.state(), o.now.yaw, busy);
        }
    }

    /// Where they hold up torches is added to `torches`.
    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3, torches: &mut Vec<DVec3>) {
        let mut near: Vec<(f64, &Other)> = self.all.values().map(|o| (o.now.pos.distance_squared(eye), o)).collect();
        near.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (d2, o) in near {
            let light = light_at(world, o.now.pos + DVec3::Y * 1.2);
            // A blow reddens them.
            let light = if o.hurt > 0.0 { light & 0xF000 | 0x0F00 } else { light };
            let state = o.now.state();
            let stack = o.held.filter(|_| !state.parachuting).map(|i| ItemStack::new(i, 1));
            let held = Held::of(stack.as_ref(), art);
            let pose = o.anim.pose(o.now.yaw, o.now.pitch);
            let feet = (o.now.pos - eye).as_vec3();
            let before = out.casters.len();
            let hand = body::push_body(out, art, &pose, feet, light, art.skin as u32 | o.dye << 16, held, true);
            if d2 > SHADOWS * SHADOWS || before + CASTERS > MAX_OCCLUDERS {
                out.casters.truncate(before);
            }
            body::push_parachute(out, art, pose.body_yaw, feet, pose.lines, false, light, pose.chute, pose.time);
            if stack.is_some_and(|s| s.item.shown_block() == Some(oc_core::blocks::TORCH)) {
                torches.push(eye + hand.as_dvec3());
            }
        }
    }

    /// Their names, over their heads, unless something's in the way.
    pub fn names(&self, ui: &mut UiBatch, cam: &Camera, world: &VoxelWorld, (s, w, h): (f32, f32, f32)) {
        let forward = cam.forward();
        let right = Vec3::new(cam.yaw.cos(), 0.0, -cam.yaw.sin());
        let up = right.cross(forward);
        let zoom = h * 0.5 / (cam.fov_y * 0.5).tan();
        for o in self.all.values() {
            let state = o.now.state();
            let top = o.now.pos + DVec3::Y * (state.eye_height() + 0.55);
            let rel = top - cam.pos;
            let far = rel.length();
            if far > if state.sneaking { NAMES_SNEAKING } else { NAMES } {
                continue;
            }
            let v = rel.as_vec3();
            let deep = v.dot(forward);
            let hidden = |to: DVec3| raycast(world, cam.pos, to, to.length(), |b| b.is_opaque()).is_some_and(|hit| hit.distance < to.length());
            if deep < 0.2 || hidden(rel) && hidden(rel - DVec3::Y * 0.6) {
                continue;
            }
            let (x, y) = (w * 0.5 + v.dot(right) / deep * zoom, h * 0.5 - v.dot(up) / deep * zoom);
            let tw = UiBatch::text_width(&o.name, s);
            let fade = (((NAMES - far) / 10.0) as f32).clamp(0.0, 1.0);
            let (x, y) = ((x - tw / 2.0).round(), (y - 10.0 * s).round());
            gui::plate(ui, gui::Rect::new(x - 4.0 * s, y - 3.0 * s, tw + 8.0 * s, 14.0 * s), s, 0.7 * fade);
            let [r, g, b, _] = gui::TEXT;
            ui.text(x, y, s, [r, g, b, (235.0 * fade) as u8], &o.name);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn other(at: Instant) -> Other {
        let mut o = Others::default();
        o.spawn(1, "Ann".into(), None, BodyPose::default());
        let mut o = o.all.remove(&1).unwrap();
        o.track[0].0 = at;
        o
    }

    fn at(x: f64) -> BodyPose {
        BodyPose { pos: DVec3::X * x, ..Default::default() }
    }

    #[test]
    fn uneven_news_still_makes_for_even_steps() {
        let start = Instant::now();
        let ms = |n| start + Duration::from_millis(n);
        let mut o = other(start);
        // A step every tick, but the news of them comes in bunches.
        let mut news: Vec<(u64, f64)> = (1..60).map(|i| (1000 + i * 50 + [0, 30, 45, 10][i as usize % 4], i as f64 * 0.2)).collect();
        news.sort_by_key(|n| n.0);
        let mut last = 0.0;
        for t in (1000..3900).step_by(8) {
            while news.first().is_some_and(|n| n.0 <= t) {
                let (when, x) = news.remove(0);
                o.go(at(x), ms(when));
            }
            let x = o.at(ms(t) - BEHIND).pos.x;
            // 4 m/s is 0.032 m in 8 ms.
            assert!((0.0..0.07).contains(&(x - last)), "{t} ms: {last} to {x}");
            last = x;
        }
        assert!(last > 10.0);
    }

    #[test]
    fn whoever_is_moved_far_is_simply_there() {
        let start = Instant::now();
        let mut o = other(start);
        o.go(at(100.0), start + Duration::from_secs(1));
        assert_eq!(o.at(start + Duration::from_secs(1)).pos.x, 100.0);
        // And turning goes the short way round.
        let (a, b) = (BodyPose { yaw: 6.2, ..at(0.0) }, BodyPose { yaw: 0.1, ..at(0.0) });
        assert!((blend(&a, &b, 0.5).yaw - 6.29).abs() < 0.02);
    }
}
