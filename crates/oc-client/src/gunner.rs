//! Working a cannon. The barrel points where you look, and looking around
//! without it takes a key. The keys you walk with push the place where the
//! shot lands, a block at a time. Beacons draw the barrel to them, if there's
//! a clear way there. The client keeps the aim, so that nothing
//! lags, and the server is told of it.

use std::collections::VecDeque;
use std::f64::consts::TAU;

use glam::{DVec3, IVec3};
use oc_protocol::EntityId;
use oc_core::cannon::{Aim, FULL, NOTCHES, PIVOT, pivot, slide, tilts};

/// How much the view turns, as a share of what it does on foot.
const STEADY: f64 = 0.6;
/// How much nearer things look through the sight.
const ZOOM: f64 = 3.5;
/// The eye's place, behind the barrel's pivot and over it.
const BACK: f64 = 1.2;
const OVER: f64 = 1.0;
const LOWEST: f64 = 0.35;
/// Seconds a key is held before it goes on pushing, how fast (in blocks a
/// second) it does at first and at most, and how much faster each second.
const HOLD: f64 = 0.3;
const PUSH: (f64, f64, f64) = (6.0, 80.0, 40.0);
/// Percent a click of the wheel is worth, by how soon it follows the last one
/// (in seconds): one at a time when it's turned slowly, and more in a spin.
const CLICKS: [(f64, f64); 3] = [(0.04, 5.0), (0.08, 3.0), (0.14, 2.0)];
/// Seconds after which the server must have answered.
const ANSWER: f64 = 1.0;

/// How near to a beacon, or to the way to shoot there, you have to look for
/// the barrel to be drawn to it, and how slowly: as angles, and to a second.
pub const DRAWN: f64 = 0.08;
const CALM: f64 = 0.7;
/// How far the mouse has to pull to get it off again, and how much of that
/// shows.
const PULL_OFF: f64 = 0.12;
const GIVES: f64 = 0.3;
/// Seconds the ring has to rest on a beacon on the map to be drawn to it.
const REST: f64 = 0.12;

/// How wide a view is that shows things so many times nearer than one that's
/// `fov` wide.
pub fn closer(fov: f32, by: f64) -> f32 {
    2.0 * ((fov * 0.5).tan() / by as f32).atan()
}

/// A beacon that can be shot at, and how.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Lock {
    pub beacon: IVec3,
    pub aim: Aim,
    /// Which way it is from the cannon.
    pub dir: DVec3,
}

/// What's done with the keys, the mouse and the wheel in a frame, and what
/// that has led to.
#[derive(Clone, Copy, Debug, Default)]
pub struct Work {
    /// To the right and away, -1 to 1 each.
    pub push: [f64; 2],
    /// Clicks of the wheel, upwards, and percent swiped on a trackpad.
    pub wheel: f64,
    pub swipe: f64,
    /// A number key's percent.
    pub power: Option<u8>,
    pub look_round: bool,
    pub zoom: bool,
    /// It's being fired, or locked: the server has to know at once how it's
    /// set.
    pub settle: bool,
    /// The beacon the ring lies over on the map.
    pub over: Option<IVec3>,
}

pub struct Gunner {
    pub id: EntityId,
    /// Where the barrel points, finer than its notches, and what's in it.
    /// Whether it hangs upside down, and points down.
    hangs: bool,
    yaw: f64,
    pitch: f64,
    power: f64,
    /// How far from that you look.
    off: [f64; 2],
    round: bool,
    /// The beacon it's drawn to, and the one it was pulled off, which has to
    /// go out of sight before it draws again.
    lock: Option<Lock>,
    left: Option<IVec3>,
    /// The beacon the ring lies over on the map, and for how long nothing has
    /// moved it on purpose.
    over: Option<IVec3>,
    over_for: f64,
    pull: [f64; 2],
    /// How far the mouse has turned since the last frame, and how fast it
    /// has been.
    turned: f64,
    speed: f64,
    /// 0..1.
    zoom: f64,
    held: [f64; 2],
    since_wheel: f64,
    /// What the server said last, and what it hasn't answered yet.
    told: Aim,
    sent: VecDeque<Aim>,
    since_sent: f64,
}

impl Gunner {
    pub fn new(id: EntityId, told: Aim) -> Self {
        let mut g = Self {
            id,
            hangs: false,
            yaw: 0.0,
            pitch: 0.0,
            power: 0.0,
            off: [0.0; 2],
            round: false,
            lock: None,
            left: None,
            over: None,
            over_for: 0.0,
            pull: [0.0; 2],
            turned: 0.0,
            speed: 0.0,
            zoom: 0.0,
            held: [0.0; 2],
            since_wheel: 1.0,
            told,
            sent: VecDeque::new(),
            since_sent: ANSWER,
        };
        g.take(told);
        g
    }

    /// Sets it as somebody else has.
    fn take(&mut self, aim: Aim) {
        (self.yaw, self.pitch, self.power) = (aim.yaw().rem_euclid(TAU), aim.tilt_degrees().to_radians(), aim.power as f64);
        self.hangs = aim.hangs();
        self.sent.clear();
        self.lock = None;
    }

    /// Whether you look round without it.
    pub fn looks_round(&self) -> bool {
        self.round
    }

    /// The beacon it's drawn to.
    pub fn locked(&self) -> Option<IVec3> {
        self.lock.map(|l| l.beacon)
    }

    pub fn aim(&self) -> Aim {
        Aim::along_view(self.yaw as f32, self.pitch as f32, self.power.round() as u8)
    }

    /// Which way the barrel is drawn: yaw and pitch.
    pub fn barrel(&self) -> (f32, f32) {
        (self.yaw as f32, self.pitch as f32)
    }

    /// Which way you look.
    pub fn view(&self) -> (f32, f32) {
        ((self.yaw + self.off[0]).rem_euclid(TAU) as f32, (self.pitch + self.off[1]).clamp(-1.57, 1.57) as f32)
    }

    /// Looks some way without turning the cannon.
    pub fn glance(&mut self, yaw: f32, pitch: f32) {
        self.off = [crate::rides::turn(yaw - self.yaw as f32) as f64, pitch as f64 - self.pitch];
    }

    /// How wide the view is, for one that's `fov` wide on foot.
    pub fn fov(&self, fov: f32) -> f32 {
        closer(fov, self.nearer())
    }

    fn nearer(&self) -> f64 {
        ZOOM.powf(self.zoom)
    }

    /// The eye, for a cannon that stands at `at`: over the barrel, so that
    /// it isn't in the way.
    pub fn eye(&self, at: DVec3) -> DVec3 {
        let (sin, cos) = self.pitch.abs().sin_cos();
        let ahead = DVec3::new(-self.yaw.sin(), 0.0, -self.yaw.cos());
        // Under one that hangs it's the same, upside down.
        let up = if self.hangs { DVec3::NEG_Y } else { DVec3::Y };
        // Nearer to the pivot when it's steep, or it would be in the ground.
        let back = BACK.min((PIVOT + OVER * cos - LOWEST) / sin);
        at + DVec3::Y * pivot(self.hangs) - (ahead * cos + up * sin) * back + (up * cos - ahead * sin) * OVER
    }

    /// The mouse has moved, by what turns the view so far on foot.
    pub fn look(&mut self, yaw: f64, pitch: f64) {
        let k = STEADY / self.nearer();
        if self.round {
            self.off[0] += yaw * k / STEADY;
            self.off[1] = (self.off[1] + pitch * k / STEADY).clamp(-1.57 - self.pitch, 1.57 - self.pitch);
        } else if self.lock.is_some() {
            self.pull = [self.pull[0] + yaw * k, self.pull[1] + pitch * k];
            if self.pull[0].hypot(self.pull[1]) * self.nearer() > PULL_OFF {
                self.let_go();
            }
        } else {
            self.turned += (yaw * k * self.pitch.cos()).hypot(pitch * k);
            (self.yaw, self.pitch) = ((self.yaw + yaw * k).rem_euclid(TAU), self.pitch + pitch * k);
            self.stop();
        }
    }

    /// Pulls it off the beacon, as far as the mouse has gone.
    fn let_go(&mut self) {
        let Some(lock) = self.lock.take() else { return };
        self.left = Some(lock.beacon);
        self.yaw = (self.yaw + self.pull[0]).rem_euclid(TAU);
        self.pitch += self.pull[1];
        (self.off, self.pull) = ([0.0; 2], [0.0; 2]);
        self.stop();
    }

    /// Finds a beacon to be drawn to, and turns that way.
    fn draw_to(&mut self, dt: f64, locks: &[Lock]) {
        self.speed += (self.turned / dt.max(1e-4) - self.speed) * (1.0 - (-dt * 12.0).exp());
        self.turned = 0.0;
        if let Some(lock) = self.lock {
            // It may have to go another way now, or not at all.
            self.lock = locks.iter().find(|l| l.beacon == lock.beacon).copied();
        }
        let way = |yaw: f64, pitch: f64| DVec3::new(-yaw.sin() * pitch.cos(), pitch.sin(), -yaw.cos() * pitch.cos());
        let here = way(self.yaw, self.pitch);
        let nearer = self.nearer();
        let off = |l: &Lock| here.angle_between(l.aim.along()).min(here.angle_between(l.dir)) * nearer;
        if self.lock.is_none() {
            if let Some(left) = self.left
                && self.over != Some(left)
                && !locks.iter().any(|l| l.beacon == left && off(l) < DRAWN * 1.25)
            {
                self.left = None;
            }
            // However it got there: the best way isn't always the one that
            // was found by hand.
            let over = self.over.filter(|b| self.over_for >= REST && self.left != Some(*b));
            self.lock = locks.iter().find(|l| over == Some(l.beacon)).copied();
            if self.lock.is_some() {
                self.pull = [0.0; 2];
            } else if self.speed < CALM {
                self.lock = locks.iter().filter(|l| self.left != Some(l.beacon) && off(l) < DRAWN).min_by(|a, b| off(a).total_cmp(&off(b))).copied();
                self.pull = [0.0; 2];
            }
        }
        let Some(Lock { aim, .. }) = self.lock else { return };
        self.power = aim.power as f64;
        let by = [crate::rides::turn((aim.yaw() - self.yaw) as f32) as f64, aim.tilt_degrees().to_radians() - self.pitch];
        if by[0].hypot(by[1]) < 2e-4 {
            (self.yaw, self.pitch) = (aim.yaw().rem_euclid(TAU), aim.tilt_degrees().to_radians());
        } else {
            let t = 1.0 - (-dt * 10.0).exp();
            (self.yaw, self.pitch) = ((self.yaw + by[0] * t).rem_euclid(TAU), self.pitch + by[1] * t);
        }
        // It gives a little, and springs back.
        self.pull = self.pull.map(|p| p * (-dt * 2.5).exp());
        self.off = self.pull.map(|p| p * GIVES);
    }

    /// Keeps it between its ends.
    fn stop(&mut self) {
        let (lo, hi) = tilts(self.hangs);
        let [lo, hi] = [lo, hi].map(|t| (t as f64 / NOTCHES as f64).to_radians());
        self.pitch = self.pitch.clamp(lo, hi);
    }

    /// Goes on for a frame. `told` is how the server has it, and `up` how
    /// high over the cannon its shot ends. Once it's `still`, for it's lit or
    /// locked, it stays as it is.
    /// `locks` are the beacons within reach. Gives what to tell the server.
    pub fn update(&mut self, dt: f64, work: Work, told: Aim, still: bool, up: f64, locks: &[Lock]) -> Option<Aim> {
        self.since_sent += dt;
        if told != self.told {
            self.told = told;
            match self.sent.iter().position(|a| *a == told) {
                Some(i) => drop(self.sent.drain(..=i)),
                None => self.take(told),
            }
        } else if !self.sent.is_empty() && self.since_sent > ANSWER {
            // It wouldn't have it.
            self.take(told);
        }
        if still && self.aim() != told {
            // Too late: this is how it stays.
            let lock = self.lock.filter(|l| l.aim == told);
            self.take(told);
            self.lock = lock;
        }

        self.round = work.look_round || still;
        if !self.round {
            self.off = self.off.map(|o| if o.abs() < 1e-4 { 0.0 } else { o * (-dt * 14.0).exp() });
        }
        let to = if work.zoom { 1.0 } else { 0.0 };
        self.zoom += (to - self.zoom) * (1.0 - (-dt * 14.0).exp());

        let mut by = [0.0; 2];
        for ((by, held), way) in by.iter_mut().zip(&mut self.held).zip(work.push) {
            if way == 0.0 {
                *held = 0.0;
                continue;
            }
            // A tap is one block.
            let first = *held == 0.0;
            *held += dt;
            let long = *held - HOLD;
            *by = way * if first { 1.0 } else if long > 0.0 { (PUSH.0 + PUSH.2 * long).min(PUSH.1) * dt } else { 0.0 };
        }

        self.since_wheel += dt;
        let mut more = work.swipe;
        if work.wheel != 0.0 {
            let worth = CLICKS.iter().find(|(within, _)| self.since_wheel < *within).map_or(1.0, |c| c.1);
            more += work.wheel * worth;
            self.since_wheel = 0.0;
        }

        if still {
            return None;
        }
        if by != [0.0; 2] || more != 0.0 || work.power.is_some_and(|p| p as f64 != self.power) {
            // By hand, then.
            self.pull = [0.0; 2];
            self.let_go();
        }
        let by_hand = work.push != [0.0; 2] || more != 0.0 || work.power.is_some();
        self.over_for = if by_hand || work.over != self.over { 0.0 } else { self.over_for + dt };
        self.over = work.over;
        self.power = work.power.map_or(self.power + more, |p| p as f64).clamp(0.0, FULL as f64);
        if by != [0.0; 2] {
            (self.yaw, self.pitch) = slide(self.yaw, self.pitch, self.power.round() as u8, up, by[0], by[1]);
            self.stop();
        }
        if !self.round {
            self.draw_to(dt, locks);
        }
        if work.settle && let Some(Lock { aim, .. }) = self.lock {
            // It needn't have turned all the way yet.
            (self.yaw, self.pitch) = (aim.yaw().rem_euclid(TAU), aim.tilt_degrees().to_radians());
        }
        let aim = self.aim();
        let known = self.sent.back().copied().unwrap_or(self.told);
        // Once a tick is as often as anybody listens, but it fires, and
        // is locked, as it's seen to be set.
        if aim == known || self.since_sent < 0.05 && !work.settle {
            return None;
        }
        self.sent.push_back(aim);
        self.since_sent = 0.0;
        Some(aim)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::cannon::HANGS;

    const DT: f64 = 1.0 / 60.0;

    fn start() -> Aim {
        Aim { turn: 270 * NOTCHES, tilt: 80 * NOTCHES as i16, power: 55 }
    }

    /// A server that answers a few frames later.
    struct Far {
        g: Gunner,
        on_way: VecDeque<Option<Aim>>,
        has: Aim,
        locks: Vec<Lock>,
    }

    impl Far {
        fn new() -> Self {
            Self { g: Gunner::new(1, start()), on_way: std::iter::repeat_n(None, 9).collect(), has: start(), locks: Vec::new() }
        }

        fn run(&mut self, frames: usize, work: Work) {
            for _ in 0..frames {
                let news = self.g.update(DT, work, self.has, false, 0.0, &self.locks);
                self.on_way.push_back(news);
                if let Some(aim) = self.on_way.pop_front().flatten() {
                    self.has = aim;
                }
            }
        }
    }

    #[test]
    fn the_barrel_follows_your_eye_at_once_and_the_server_catches_up() {
        let mut f = Far::new();
        assert_eq!(f.g.aim(), start());
        f.run(5, Work::default());
        assert!(f.g.sent.is_empty(), "nothing to say until it's moved");
        let mut last = f.g.aim().turn;
        for _ in 0..120 {
            f.g.look(-0.01, 0.0);
            f.run(1, Work::default());
            assert!(f.g.aim().turn > last, "it went back");
            last = f.g.aim().turn;
        }
        assert_ne!(f.has, f.g.aim());
        f.run(30, Work::default());
        assert_eq!(f.has, f.g.aim());
        // It stops at its ends, and the view with it.
        f.g.look(0.0, 9.0);
        assert_eq!(f.g.aim().tilt, tilts(false).1);
        assert!((f.g.view().1 - 89f32.to_radians()).abs() < 1e-3);
        // Somebody sets it by a command.
        f.run(30, Work::default());
        f.has = start();
        f.run(1, Work::default());
        assert_eq!(f.g.aim(), start());
        // The server won't have it: it goes back.
        f.g.look(1.0, 0.0);
        for _ in 0..90 {
            f.g.update(DT, Work::default(), start(), false, 0.0, &[]);
        }
        assert_eq!(f.g.aim(), start());
    }

    #[test]
    fn looking_round_leaves_it_where_it_is() {
        let mut g = Gunner::new(1, start());
        let round = Work { look_round: true, ..Work::default() };
        g.update(DT, round, start(), false, 0.0, &[]);
        g.look(1.0, -0.5);
        assert_eq!(g.update(DT, round, start(), false, 0.0, &[]), None);
        assert!((g.view().0 - g.barrel().0 - 1.0).abs() < 1e-3 && g.aim() == start());
        // And back.
        for _ in 0..60 {
            g.update(DT, Work::default(), start(), false, 0.0, &[]);
        }
        assert!((g.view().0 - g.barrel().0).abs() < 1e-3 && g.aim() == start());
        // Once it's lit, nothing turns it, nor changes its power.
        let all = Work { push: [1.0; 2], wheel: 3.0, power: Some(20), ..Work::default() };
        g.update(DT, all, start(), true, 0.0, &[]);
        g.look(1.0, 0.0);
        assert_eq!((g.update(DT, all, start(), true, 0.0, &[]), g.aim()), (None, start()));
    }

    #[test]
    fn a_beacon_under_the_ring_on_the_map_draws_it_from_any_aim() {
        let mut f = Far::new();
        // A flat shot at full power comes down there too.
        let aim = Aim { turn: 290 * NOTCHES, tilt: 82 * NOTCHES as i16, power: 80 };
        let flat = Aim { turn: 290 * NOTCHES, tilt: 45 * NOTCHES as i16, power: 100 };
        let beacon = IVec3::new(-300, 1000, -90);
        f.locks = vec![Lock { beacon, aim, dir: aim.along() }];
        f.has = flat;
        f.run(30, Work::default());
        assert_eq!((f.g.locked(), f.g.aim()), (None, flat));
        let over = Work { over: Some(beacon), ..Work::default() };
        // Not in passing, nor while the ring is being pushed along.
        f.run(3, over);
        f.run(5, Work::default());
        f.run(30, Work { push: [0.0, 1.0], ..over });
        assert_eq!(f.g.locked(), None);
        f.run(60, over);
        assert_eq!((f.g.locked(), f.g.aim()), (Some(beacon), aim));
        // Taken off it by hand it stays off, until the ring has been elsewhere.
        f.run(1, Work { wheel: 1.0, ..over });
        f.run(60, over);
        assert_eq!((f.g.locked(), f.g.aim().power), (None, 81));
        f.has = flat;
        f.run(5, Work::default());
        f.run(60, over);
        assert_eq!((f.g.locked(), f.g.aim()), (Some(beacon), aim));
        // One that can't be shot at does nothing.
        f.run(30, over);
        f.locks.clear();
        f.has = flat;
        f.run(60, over);
        assert_eq!((f.g.locked(), f.g.aim()), (None, flat));
    }

    #[test]
    fn it_fires_as_it_is_seen_to_be_set() {
        let aim = Aim { turn: 290 * NOTCHES, tilt: 82 * NOTCHES as i16, power: 80 };
        let mut g = Gunner::new(1, Aim { turn: 289 * NOTCHES, tilt: 80 * NOTCHES as i16, power: 55 });
        let locks = [Lock { beacon: IVec3::ONE, aim, dir: aim.along() }];
        g.update(DT, Work::default(), g.told, false, 0.0, &locks);
        assert!(g.locked().is_some() && g.aim() != aim, "it's on its way there");
        // Right after it said something else, and still turning.
        let fire = Work { settle: true, ..Work::default() };
        assert_eq!(g.update(DT, fire, g.told, false, 0.0, &locks), Some(aim));
        // Off a beacon too: what's shown is what's told.
        let mut g = Gunner::new(1, start());
        g.look(0.01, 0.0);
        assert!(g.update(DT, Work::default(), start(), false, 0.0, &[]).is_some());
        g.look(0.01, 0.0);
        let told = g.update(DT, fire, start(), false, 0.0, &[]);
        assert_eq!(told, Some(g.aim()));
        // What came too late isn't shown while it burns.
        g.look(0.3, 0.0);
        g.update(DT, Work::default(), start(), true, 0.0, &[]);
        assert_eq!(g.aim(), start());
    }

    #[test]
    fn the_wheel_goes_a_percent_at_a_time_and_faster_in_a_spin() {
        let mut f = Far::new();
        let wheel = |wheel| Work { wheel, ..Work::default() };
        for _ in 0..3 {
            f.run(1, wheel(1.0));
            f.run(20, Work::default());
        }
        assert_eq!(f.g.aim().power, 58);
        f.run(1, wheel(-1.0));
        f.run(20, Work::default());
        assert_eq!(f.g.aim().power, 57);
        // A click each frame: five percent for each after the first.
        f.run(6, wheel(-1.0));
        assert_eq!(f.g.aim().power, 31);
        // A swipe goes as far as the finger, in parts of a percent.
        f.run(25, Work { swipe: 0.4, ..Work::default() });
        assert_eq!(f.g.aim().power, 41);
        // It stops at both ends, and the server hears of the last of it.
        f.run(60, wheel(1.0));
        assert_eq!(f.g.aim().power, FULL);
        f.run(60, wheel(-1.0));
        assert_eq!(f.g.aim().power, 0);
        f.run(1, Work { power: Some(30), ..Work::default() });
        f.run(30, Work::default());
        assert_eq!((f.g.aim().power, f.has.power), (30, 30));
    }

    #[test]
    fn a_tap_moves_the_ring_a_block_and_holding_it_more() {
        let lands = |g: &Gunner| {
            let p = g.aim().path(DVec3::ZERO);
            p.at(p.down_to(0.0))
        };
        let mut f = Far::new();
        let was = lands(&f.g);
        // It points west, so away is there, and right is north.
        f.run(3, Work { push: [0.0, 1.0], ..Work::default() });
        f.run(10, Work::default());
        let by = lands(&f.g) - was;
        assert!((by.x + 1.0).abs() < 0.4 && by.z.abs() < 0.4, "{by}");
        let was = lands(&f.g);
        f.run(3, Work { push: [1.0, 0.0], ..Work::default() });
        f.run(10, Work::default());
        let by = lands(&f.g) - was;
        assert!((by.z + 1.0).abs() < 0.4 && by.x.abs() < 0.4, "{by}");
        let was = lands(&f.g);
        f.run(60, Work { push: [0.0, -1.0], ..Work::default() });
        assert!((8.0..40.0).contains(&(lands(&f.g).x - was.x)), "{}", lands(&f.g).x - was.x);
    }

    #[test]
    fn the_barrel_is_under_your_eye_and_not_in_the_way() {
        let mut g = Gunner::new(1, start());
        for tilt in [10.0f64, 45.0, 89.0] {
            g.pitch = tilt.to_radians();
            let aim = g.aim();
            let eye = g.eye(DVec3::ZERO) - DVec3::Y * PIVOT;
            // How far beside the barrel's middle it is.
            let beside = eye - aim.along() * eye.dot(aim.along());
            assert!((beside.length() - OVER).abs() < 0.01 && beside.y > 0.0);
            assert!(eye.y > 0.3 - PIVOT, "it's in the ground");
        }
        // Zoomed in, the mouse turns it more finely.
        for _ in 0..60 {
            g.update(DT, Work { zoom: true, ..Work::default() }, start(), false, 0.0, &[]);
        }
        let was = g.yaw;
        g.look(0.1, 0.0);
        assert!((g.yaw - was - 0.1 * STEADY / ZOOM).abs() < 1e-3);
        assert!(g.fov(1.2) < 0.45);
    }

    #[test]
    fn one_that_hangs_points_down_and_is_seen_from_below() {
        let told = start().over(true);
        let mut g = Gunner::new(1, told);
        assert_eq!(g.aim(), told);
        for tilt in [10.0f64, 45.0, 90.0] {
            g.pitch = -tilt.to_radians();
            let aim = g.aim();
            let eye = g.eye(DVec3::ZERO) - DVec3::Y * pivot(true);
            let beside = eye - aim.along() * eye.dot(aim.along());
            assert!((beside.length() - OVER).abs() < 0.01 && beside.y < 0.0);
            assert!(eye.y + pivot(true) < HANGS - 0.3, "it's in what that hangs from");
            assert!((g.view().1 as f64 - g.pitch).abs() < 1e-3);
        }
        // It never turns up.
        g.look(0.0, 9.0);
        assert_eq!(g.aim().tilt, tilts(true).1);
        g.look(0.0, -9.0);
        assert_eq!(g.aim().tilt, tilts(true).0);
        // Until it has fallen, and stands.
        g.update(DT, Work::default(), start(), false, 0.0, &[]);
        assert_eq!(g.aim(), start());
        g.look(0.0, -9.0);
        assert_eq!(g.aim().tilt, tilts(false).0);
    }

    #[test]
    fn a_beacon_draws_it_and_lets_go_when_pulled() {
        let mut f = Far::new();
        // North-west of where it points, and shot at more steeply.
        let aim = Aim { turn: 290 * NOTCHES, tilt: 82 * NOTCHES as i16 + 37, power: 80 };
        let dir = Aim { turn: 290 * NOTCHES, tilt: 60 * NOTCHES as i16, power: 1 }.along();
        let beacon = IVec3::new(-300, 1000, -90);
        let far = Aim { turn: 200 * NOTCHES, ..start() };
        f.locks = vec![Lock { beacon, aim, dir }];
        let to = |g: &mut Gunner, a: Aim| {
            (g.yaw, g.pitch) = (a.yaw().rem_euclid(TAU), a.tilt_degrees().to_radians());
        };
        f.has = far;
        f.run(30, Work::default());
        assert_eq!((f.g.locked(), f.g.aim()), (None, far), "it's too far off");
        // Looking at the beacon itself will do, and it goes there smoothly.
        to(&mut f.g, Aim { turn: 291 * NOTCHES, tilt: 61 * NOTCHES as i16, power: 55 });
        let mut last = f.g.pitch;
        for _ in 0..90 {
            f.run(1, Work::default());
            assert!((f.g.pitch - last).abs() < 0.08);
            last = f.g.pitch;
        }
        assert_eq!((f.g.locked(), f.g.aim(), f.has), (Some(beacon), aim, aim));
        // A nudge isn't enough to get it off.
        f.g.look(0.05, 0.05);
        f.run(60, Work::default());
        assert_eq!((f.g.locked(), f.g.aim()), (Some(beacon), aim));
        // A pull is, and then it leaves you alone until you come back.
        for _ in 0..10 {
            f.g.look(0.0, -0.03);
            f.run(1, Work::default());
        }
        assert_eq!(f.g.locked(), None);
        f.run(60, Work::default());
        assert_eq!(f.g.locked(), None);
        to(&mut f.g, far);
        f.run(5, Work::default());
        to(&mut f.g, aim);
        f.run(30, Work::default());
        assert_eq!(f.g.locked(), Some(beacon));
        // So are the keys.
        f.run(1, Work { push: [1.0, 0.0], ..Work::default() });
        assert_eq!(f.g.locked(), None);
        // Something is in the way now.
        to(&mut f.g, far);
        f.run(5, Work::default());
        to(&mut f.g, aim);
        f.run(30, Work::default());
        f.locks.clear();
        f.run(1, Work::default());
        assert_eq!(f.g.locked(), None);
    }

    #[test]
    fn sweeping_past_a_beacon_does_not_stop_you() {
        let mut f = Far::new();
        let aim = Aim { turn: 300 * NOTCHES, tilt: 30 * NOTCHES as i16, power: 55 };
        f.g.take(Aim { turn: 250 * NOTCHES, tilt: 30 * NOTCHES as i16, power: 55 });
        f.g.told = f.g.aim();
        f.has = f.g.aim();
        f.locks = vec![Lock { beacon: IVec3::ZERO, aim, dir: aim.along() }];
        for _ in 0..60 {
            f.g.look(-0.05, 0.0);
            f.run(1, Work::default());
            assert_eq!(f.g.locked(), None);
        }
    }
}
