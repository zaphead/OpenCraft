//! The cannon at work: turning it, lighting it, flying what it fires
//! and setting that down, and beacons, which show those who aim one what the
//! ground is like.
//!
//! Before a shot leaves, all the land along its way is loaded, so it's known
//! where it ends. That land stays loaded till it's down.

use glam::{DVec3, IVec3};
use oc_core::blocks::{AIR, BEACON};
use oc_core::cannon::{Aim, BAG, CARGO, FASTEST, FLOOR, HANGS, LAST, NOTCHES, OPENS, POWDER, PULL, Path, STEPS, as_a_fall, holds, takes_charge, takes_powder};
use oc_core::coords::{CHUNK_MASK, column_index};
use oc_core::physics::{Aabb, any_solid, buttons};
use oc_core::place::foul_air;
use oc_core::power::{TICKS_PER_HOUR, rating};
use oc_core::ride::{move_ride, step_bag};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ChunkPos, ColumnPos, GameMode, RideKind, Seat};
use oc_protocol::{ChatKind, EntityId, NOTHING, SURVEY, ServerMsg, Survey};
use rustc_hash::FxHashSet;
use serde::{Deserialize, Serialize};

use crate::lift::Lift;
use crate::rides::Ride;
use crate::vitals::SAFE_FALL;
use crate::{Server, TICK_RATE};

/// Ticks a fuse burns for.
const FUSE: u32 = TICK_RATE;
/// Nothing may stand this close to the end of the barrel.
const MUZZLE: f64 = 2.5;
/// Steps before a parachute opens. The key that lights the fuse opens it too,
/// and tapping that twice would waste the shot.
const SOONEST: u32 = STEPS / 2;
/// Steps of a path to a tick.
const STRIDE: u32 = STEPS / TICK_RATE;
/// From how far off a cannon knows of beacons, and of how many.
const BEACONS: (f64, usize) = (2000.0, 8);

/// What a ride has to remember besides what they all do.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) enum More {
    #[default]
    Nothing,
    Cannon(Aim),
    Flight(Flight),
    Lift(Lift),
    /// A skiff that has been on a dock, and which that was.
    Skiff { dock: IVec3 },
}

impl More {
    /// Cannons only pointed up once, so their tilt was written without a
    /// sign. Read as if it had one, every other number comes out as one below
    /// nothing.
    pub(crate) fn signed(&mut self) {
        if let More::Cannon(a) = self {
            a.tilt = (a.tilt << 1) ^ (a.tilt >> 15);
        }
    }

    /// Cannons once had 20 notches to a degree.
    pub(crate) fn finer(&mut self) {
        if let More::Cannon(a) = self {
            (a.turn, a.tilt) = (a.turn * (NOTCHES / 20), a.tilt * (NOTCHES / 20) as i16);
        }
    }

    /// And nine charges, not percent.
    pub(crate) fn in_percent(&mut self) {
        if let More::Cannon(a) = self {
            a.power = (a.power as f32 * 100.0 / 9.0).round() as u8;
        }
    }

    /// Shots once fell at 10 blocks a second each second, looked at 400 times
    /// in one, and left at from 30 to 165. They go the same way now, only
    /// sooner, and whatever a cannon was aimed at it still about hits.
    pub(crate) fn by_gravity(&mut self) {
        let sooner = (PULL / 10.0).sqrt();
        match self {
            More::Cannon(a) => a.power = ((30.0 + 1.35 * a.power as f64) * sooner / FASTEST * 100.0).round().min(100.0) as u8,
            More::Flight(f) => {
                f.path.vel *= sooner;
                for s in [&mut f.step, &mut f.ends] {
                    *s = (*s as f64 / 400.0 / sooner * STEPS as f64) as u32;
                }
            }
            _ => {}
        }
    }
}

/// Something on its way out of a cannon.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Flight {
    pub path: Path,
    pub step: u32,
    /// The last step before it meets something, and where that is.
    pub ends: u32,
    pub ring: DVec3,
    /// How far the wind has taken it, once its parachute is open.
    pub blown: Option<DVec3>,
}

impl Flight {
    fn new(path: Path, ends: u32) -> Self {
        Self { path, step: 0, ends, ring: path.at(ends), blown: None }
    }

    /// When a bag opens its parachute.
    fn opens(&self) -> u32 {
        self.path.down_to(self.ring.y + OPENS).min(self.ends)
    }

    /// Whether it's as good as over the top.
    pub fn over(&self) -> bool {
        self.path.vel_at(self.step).y < 5.0
    }
}

/// How far above its underside something flies along its path.
fn middle(kind: RideKind) -> DVec3 {
    DVec3::Y * kind.def().hull[0].2 / 2.0
}

/// What a shot stops at.
fn stops(b: BlockId) -> bool {
    b.def().solid || b.is_water()
}

impl Server {
    pub(crate) fn tell(&mut self, ci: usize, text: impl Into<String>) {
        self.clients[ci].send(ServerMsg::Chat { kind: ChatKind::Info, text: text.into() });
    }

    /// The last step before a shot meets something, as soon as all the land
    /// on the way there is loaded.
    fn trace(&mut self, path: &Path) -> Option<u32> {
        let mut missing = Vec::new();
        let last = path.down_to(FLOOR);
        let world = &self.world;
        let found = path.follow(0, last, |c| match world.block(c) {
            Some(b) => stops(b).then_some(()),
            None => {
                let p = ChunkPos::from_block(c);
                if missing.last() != Some(&p) {
                    missing.push(p);
                }
                None
            }
        });
        // More is asked for as there's room.
        let ready = missing.is_empty();
        missing.into_iter().all(|p| self.world.request(p));
        ready.then(|| found.map_or(last, |(step, _)| step))
    }

    /// Lets one down onto the ground, if that's gone from under it.
    fn drop_ride(&self, r: &mut Ride, dt: f64) {
        let (lo, hi) = r.kind.around(r.body.pos);
        let there = |p: DVec3| self.world.block(p.floor().as_ivec3()).is_some();
        if there(lo - 1.0) && there(hi + 1.0) {
            r.body.vel = DVec3::Y * (r.body.vel.y - 32.0 * dt).max(-30.0);
            move_ride(r.kind, &mut r.body, &self.world, dt);
        }
    }

    /// Keeps a cannon hanging, as long as what it hangs from is there. Once
    /// that's gone it turns over and falls, as any does.
    fn hold_up(&self, r: &mut Ride) {
        let above = (r.body.pos + DVec3::Y * (HANGS + 0.05)).floor().as_ivec3();
        if self.world.block(above).is_none() || r.kind.held_up(&self.world, r.body.pos) {
            (r.body.vel, r.body.on_ground) = (DVec3::ZERO, true);
        } else if let More::Cannon(aim) = &mut r.more {
            *aim = aim.over(false);
            (r.lit, r.locked, r.changed, r.body.on_ground) = (false, false, true, false);
        }
    }

    /// Changes how the cannon somebody is at is set, and says how. `None` if
    /// there's none, it's locked, or it's too late.
    pub(crate) fn set_aim(&mut self, ci: usize, to: Aim) -> Option<Aim> {
        if let Some(Seat { ride, .. }) = self.clients[ci].state.ride
            && let Some(r) = self.rides.get_mut(&ride)
            && !(r.lit || r.locked)
            && let More::Cannon(aim) = &mut r.more
        {
            *aim = to.over(aim.hangs()).sound();
            return Some(*aim);
        }
        None
    }

    /// Locks the cannon somebody is at the way it's set, or unlocks it.
    pub(crate) fn lock_aim(&mut self, ci: usize, locked: bool) {
        if let Some(Seat { ride, .. }) = self.clients[ci].state.ride
            && let Some(r) = self.rides.get_mut(&ride)
            && r.kind.is_cannon()
        {
            r.locked = locked;
        }
    }

    /// Fills an electric cannon from whatever wire runs up to it.
    fn charge_cannon(&mut self, r: &mut Ride) {
        // Right up against it will do.
        let (lo, hi) = r.kind.around(r.body.pos + DVec3::Y * 0.01);
        let (lo, hi) = (lo - DVec3::new(0.5, 0.0, 0.5), hi + DVec3::new(0.5, 0.0, 0.5));
        // At its foot, which is at the top of one that hangs.
        let foot = if r.hangs() { hi.y - 0.1 } else { lo.y };
        let power = &mut self.sim.power;
        let wire = power.wire_in(lo.with_y(foot).floor().as_ivec3(), hi.with_y(foot).floor().as_ivec3());
        r.wired = wire.map(|p| power.level_at(p) as f64);
        let Some(p) = wire.filter(|_| r.fire < holds() as f64) else { return };
        let watts = rating("electric_cannon").map_or(0.0, |r| r.watts);
        // Its level counts it in from the tick after it's plugged in.
        if r.fills {
            r.fire = (r.fire + watts as f64 * power.level_at(p) as f64 / TICKS_PER_HOUR as f64).min(holds() as f64);
        }
        power.plugs.push((p, watts));
    }

    /// A tick at a cannon: it turns the way it's set, whoever sits there
    /// lights it, and when the fuse has burnt down it fires.
    pub(crate) fn work_cannon(&mut self, id: EntityId, r: &mut Ride, dt: f64) {
        if r.hangs() { self.hold_up(r) } else { self.drop_ride(r, dt) }
        if r.kind == RideKind::ElectricCannon {
            let before = self.sim.power.plugs.len();
            self.charge_cannon(r);
            r.fills = self.sim.power.plugs.len() > before;
        }
        let More::Cannon(aim) = r.more else {
            r.more = More::Cannon(Aim::facing(r.body.yaw));
            return;
        };
        let gunner = r.seats[0].as_ref().and_then(|name| self.clients.iter().position(|c| c.name == *name && !c.disconnected));
        // Or whoever lit it from beside it, wherever they are by now.
        if gunner.is_some() || !r.lit {
            r.lighter = None;
        }
        let lighter = r.lighter.as_ref().and_then(|name| self.clients.iter().position(|c| c.name == *name && !c.disconnected));
        let Some(ci) = gunner.or(lighter) else {
            r.changed |= std::mem::take(&mut r.lit);
            r.body.yaw = aim.yaw() as f32;
            return;
        };
        let struck = gunner.is_some() && std::mem::take(&mut self.clients[ci].taps) & buttons::JUMP != 0;
        if !r.lit {
            r.body.yaw = aim.yaw() as f32;
            if struck && self.can_fire(ci, r, aim) {
                (r.lit, r.changed, r.fuse) = (true, true, FUSE);
            }
            return;
        }
        if struck {
            self.put_out(ci, r);
            return;
        }
        r.fuse = r.fuse.saturating_sub(1);
        let path = aim.path(r.body.pos);
        // It smoulders on till it's known where the shot will land.
        if let Some(ends) = self.trace(&path)
            && r.fuse == 0
        {
            (r.lit, r.changed) = (false, true);
            self.fire(ci, id, r, aim, Flight::new(path, ends));
        }
    }

    fn put_out(&mut self, ci: usize, r: &mut Ride) {
        (r.lit, r.changed) = (false, true);
        self.tell(ci, if r.kind == RideKind::ElectricCannon { "You let it be" } else { "You put the fuse out" });
    }

    /// Lights a cannon with a bag in it from beside it, or puts it out.
    pub(crate) fn light_cannon(&mut self, ci: usize, id: EntityId) {
        if self.clients[ci].state.ride.is_some() || !self.beside_ride(ci, id) || !self.rides[&id].kind.is_cannon() {
            return;
        }
        let Some(mut r) = self.rides.remove(&id) else { return };
        if let Some(who) = &r.seats[0] {
            self.tell(ci, format!("{who} is working it"));
        } else if r.lit {
            self.put_out(ci, &mut r);
        } else if r.hold[BAG].is_none() {
            self.tell(ci, "There's no cargo bag in it. Get in to fire yourself");
        } else if let More::Cannon(aim) = r.more
            && self.can_fire(ci, &r, aim)
        {
            (r.lit, r.changed, r.fuse) = (true, true, FUSE);
            r.lighter = Some(self.clients[ci].name.clone());
        }
        self.rides.insert(id, r);
    }

    /// Whether it's ready, or else why not.
    fn can_fire(&mut self, ci: usize, r: &Ride, aim: Aim) -> bool {
        let path = aim.path(r.body.pos);
        let powder = r.hold[POWDER].map_or(0, |s| s.count);
        let free = self.clients[ci].state.mode == GameMode::Creative;
        // Straight on from the barrel: with hardly any power it only drops.
        let ahead = Path { vel: aim.along() * FASTEST, ..path };
        let blocked = ahead.follow(0, STEPS / 50, |c| self.world.block(c).is_some_and(stops).then_some(())).is_some_and(|(s, _)| ahead.at(s).distance(path.from) < MUZZLE);
        let electric = r.kind == RideKind::ElectricCannon;
        let pieces = takes_powder(aim.power);
        let why = if !free && electric && r.fire < takes_charge(aim.power) as f64 {
            format!("That takes {:.0} Wh, and there's {:.0} in it", takes_charge(aim.power), r.fire.floor())
        } else if !free && !electric && powder < pieces {
            format!("That takes {pieces} powder, and there's {powder} in it")
        } else if blocked {
            "Something's right in front of the barrel".into()
        } else if !electric && foul_air(&self.world, (r.body.pos + DVec3::Y).floor().as_ivec3()) {
            "No fire burns in this bad air".into()
        } else {
            return true;
        };
        self.tell(ci, why);
        false
    }

    fn fire(&mut self, ci: usize, id: EntityId, r: &mut Ride, aim: Aim, flight: Flight) {
        if r.seats[0].is_none() && r.hold[BAG].is_none() {
            self.tell(ci, "It fizzles: there's no bag left in it");
            return;
        }
        let electric = r.kind == RideKind::ElectricCannon;
        if self.clients[ci].state.mode != GameMode::Creative && electric {
            r.fire = (r.fire - takes_charge(aim.power) as f64).max(0.0);
        } else if self.clients[ci].state.mode != GameMode::Creative {
            let pieces = takes_powder(aim.power);
            let left = r.hold[POWDER].filter(|s| s.count >= pieces);
            // Somebody took it out while the fuse burned.
            let Some(s) = left else {
                self.tell(ci, "It fizzles: there isn't enough powder left");
                return;
            };
            r.hold[POWDER] = Some(oc_core::ItemStack { count: s.count - pieces, ..s }).filter(|s| s.count > 0);
        }
        let from = ChunkPos::from_block(flight.path.from.floor().as_ivec3());
        let along = aim.along();
        for c in self.clients.iter_mut().filter(|c| c.sent.contains(&from)) {
            c.send(ServerMsg::Bang { pos: flight.path.from, along: along.as_vec3(), electric });
        }
        let kind = if r.hold[BAG].is_some() { RideKind::Bag } else { RideKind::Shot };
        let mut shot = Ride::new(kind, flight.path.from - middle(kind), r.body.yaw);
        shot.body.vel = flight.path.vel;
        shot.more = More::Flight(flight);
        if kind == RideKind::Bag {
            r.hold[BAG] = r.hold[BAG].map(|s| oc_core::ItemStack { count: s.count - 1, ..s }).filter(|s| s.count > 0);
            for (to, from) in shot.hold.iter_mut().zip(&mut r.hold[CARGO..]) {
                *to = from.take();
            }
            self.add_ride(shot);
            return;
        }
        shot.seats[0] = r.seats[0].take();
        let at = shot.body.pos;
        let ride = self.add_ride(shot);
        let c = &mut self.clients[ci];
        debug_assert_eq!(c.state.ride.map(|s| s.ride), Some(id));
        c.state.ride = Some(Seat { ride, place: 0 });
        c.state.pos = at;
        c.teleport = true;
        self.abort_dig(ci);
    }

    /// Takes a shot along its way for a tick. Gives where it meets something,
    /// or waits there if the land isn't loaded yet.
    fn fly_on(&mut self, f: &mut Flight) -> Option<IVec3> {
        let to = f.step + STRIDE;
        let world = &self.world;
        let met = f.path.follow(f.step, to, |c| match world.block(c) {
            Some(b) if stops(b) => Some(Ok(c)),
            Some(_) => None,
            None => Some(Err(c)),
        });
        match met {
            None => f.step = to,
            Some((s, Err(c))) => {
                f.step = f.step.max(s);
                self.world.request(ChunkPos::from_block(c));
            }
            Some((s, Ok(c))) => {
                f.step = f.step.max(s);
                return Some(c);
            }
        }
        (f.step >= LAST).then(|| f.path.at(f.step).floor().as_ivec3())
    }

    /// Somebody in the air. False once they're out of it.
    pub(crate) fn fly_shot(&mut self, r: &mut Ride) -> bool {
        let More::Flight(f) = &mut r.more else { return false };
        let Some(name) = &r.seats[0] else { return false };
        // They've left the game for now: they hang there till they're back.
        let Some(ci) = self.clients.iter().position(|c| c.name == *name && !c.disconnected) else {
            r.body.vel = DVec3::ZERO;
            return true;
        };
        let met = self.fly_on(f);
        let vel = f.path.vel_at(f.step);
        let c = &mut self.clients[ci];
        let struck = std::mem::take(&mut c.taps) & buttons::JUMP != 0;
        let opened = met.is_none() && struck && f.step >= SOONEST && c.state.has_parachute;
        (r.body.pos, r.body.vel) = (f.path.at(f.step) - middle(r.kind), vel);
        if met.is_none() && !opened {
            return true;
        }
        // Out of it, on their own feet: where there's room, back the way they
        // came if need be.
        let room = |at: DVec3| !any_solid(&self.world, &Aabb::player(at));
        let back = (0..60).map(|i| f.path.at(f.step.saturating_sub(i * 4)) - middle(RideKind::Shot));
        let at = back.flat_map(|p| [p, p + DVec3::Y * 0.5, p + DVec3::Y]).find(|p| room(*p)).unwrap_or(r.body.pos);
        let c = &mut self.clients[ci];
        (c.state.ride, c.state.pos, c.state.on_ground) = (None, at, false);
        c.state.vel = if opened { vel } else { DVec3::ZERO };
        c.state.parachuting = opened;
        c.fall_from = at.y;
        (c.teleport, c.state_changed) = (true, true);
        if let Some(cell) = met {
            let hit = self.world.block(cell).unwrap_or(AIR);
            let fell = as_a_fall(vel.length());
            if hit.is_water() {
                // Which softens it as it does any fall.
                c.fall_from += fell;
                c.state.vel = vel.clamp_length_max(20.0);
            } else if !hit.is_cloud() && !hit.bounces() {
                self.hurt(ci, (fell - SAFE_FALL).floor() as f32, "flew into the ground");
            }
        }
        false
    }

    /// A bag in the air, or lying where it came down.
    pub(crate) fn fly_bag(&mut self, r: &mut Ride, dt: f64) {
        let More::Flight(f) = &mut r.more else { return self.drop_ride(r, dt) };
        let Some(blown) = &mut f.blown else {
            let opens = f.opens();
            let met = self.fly_on(f).is_some();
            f.step = if met { f.step } else { f.step.min(opens) };
            (r.body.pos, r.body.vel) = (f.path.at(f.step) - middle(r.kind), f.path.vel_at(f.step));
            if met || f.step >= opens {
                f.blown = Some(DVec3::ZERO);
                (r.lit, r.changed) = (true, true);
                // Its corners may be in what its middle has just missed.
                let back = (0..60).map(|i| f.path.at(f.step.saturating_sub(i * 4)) - middle(r.kind));
                r.body.pos = back.flat_map(|p| [p, p + DVec3::Y * 0.5]).find(|p| r.kind.fits(&self.world, *p)).unwrap_or(r.body.pos);
            }
            return;
        };
        let (lo, hi) = r.kind.around(r.body.pos);
        let near = [lo - 1.0, hi + 1.0, DVec3::new(lo.x, hi.y, hi.z), DVec3::new(hi.x, lo.y - 1.0, lo.z)].map(|p| ChunkPos::from_block(p.floor().as_ivec3()));
        let missing: Vec<_> = near.into_iter().filter(|p| self.world.block(p.origin()).is_none()).collect();
        if !missing.is_empty() {
            missing.into_iter().all(|p| self.world.request(p));
            return;
        }
        let wind = self.sim.sky.now.wind as f64;
        step_bag(&mut r.body, f.ring, blown, wind, &self.world, dt);
        if r.body.on_ground {
            r.more = More::Nothing;
            (r.lit, r.changed) = (false, true);
        }
    }

    /// Land that has to stay loaded for what's in the air, or about to be.
    pub(crate) fn pinned(&self) -> FxHashSet<ChunkPos> {
        let mut out = FxHashSet::default();
        let mut along = |path: &Path, from: u32, to: u32| {
            path.follow(from, to, |c| {
                out.insert(ChunkPos::from_block(c));
                None::<()>
            });
        };
        let mut near = Vec::new();
        for r in self.rides.values() {
            match &r.more {
                More::Cannon(aim) if r.lit => {
                    let path = aim.path(r.body.pos);
                    along(&path, 0, path.down_to(FLOOR));
                }
                // Not for ever, for somebody who isn't there.
                More::Flight(_) if r.kind == RideKind::Shot && !r.seats[0].as_ref().is_some_and(|n| self.clients.iter().any(|c| c.name == *n)) => {}
                More::Flight(f) => {
                    along(&f.path, f.step, f.ends);
                    near.extend([r.body.pos, f.ring].map(|p| ChunkPos::from_block(p.floor().as_ivec3())));
                }
                _ => {}
            }
        }
        out.extend(self.shafts());
        for b in self.near_gunners() {
            near.push(ChunkPos::from_block(b));
            // And whatever it sees, however far up or down that is.
            let tops = around(b).filter_map(|p| Some(p.with_y(self.world.column_top(p)?)));
            out.extend(tops.map(ChunkPos::from_block));
        }
        out.extend(near.into_iter().flat_map(|p| (0..27).map(move |i| p.offset(IVec3::new(i % 3, i / 3 % 3, i / 9) - 1))));
        out
    }

    // -- beacons -------------------------------------------------------------------------

    pub(crate) fn note_beacon(&mut self, pos: IVec3, now: BlockId) {
        if now == BEACON {
            self.sim.beacons.insert(pos);
        } else {
            self.sim.beacons.remove(&pos);
        }
    }

    /// Beacons that show in the sight of a cannon standing at `at`, nearest
    /// first.
    fn beacons_near(&self, at: DVec3) -> Vec<IVec3> {
        let far = |b: &IVec3| (b.as_dvec3() - at).with_y(0.0).length();
        let mut out: Vec<IVec3> = self.sim.beacons.iter().copied().filter(|b| far(b) < BEACONS.0).collect();
        out.sort_by(|a, b| far(a).total_cmp(&far(b)).then(a.to_array().cmp(&b.to_array())));
        out.truncate(BEACONS.1);
        out
    }

    fn near_gunners(&self) -> FxHashSet<IVec3> {
        self.rides.values().filter(|r| r.kind.is_cannon() && r.seats[0].is_some()).flat_map(|r| self.beacons_near(r.body.pos)).collect()
    }

    /// Shows whoever sits at a cannon the ground around the beacons near it,
    /// and again whenever it has changed.
    pub(crate) fn tick_beacons(&mut self) {
        if !self.tick.is_multiple_of(TICK_RATE as u64 / 2) {
            return;
        }
        for ci in 0..self.clients.len() {
            let at = self.clients[ci].state.ride.and_then(|s| self.rides.get(&s.ride)).filter(|r| r.kind.is_cannon()).map(|r| r.body.pos);
            let Some(at) = at else {
                self.clients[ci].surveys = None;
                continue;
            };
            // Whatever isn't loaded yet comes along later.
            let known = |s: &Server, b| s.clients[ci].surveys.as_ref()?.iter().find(|k| k.beacon == b).cloned();
            let now: Vec<Survey> = self.beacons_near(at).into_iter().filter_map(|b| self.survey(b).or_else(|| known(self, b))).collect();
            let c = &mut self.clients[ci];
            if c.surveys.as_ref() != Some(&now) {
                c.send(ServerMsg::Beacons(now.clone()));
                c.surveys = Some(now);
            }
        }
    }

    fn survey(&mut self, beacon: IVec3) -> Option<Survey> {
        let corner = around(beacon).next()?;
        let mut ready = self.world.request(ChunkPos::from_block(beacon)) && self.world.block(beacon).is_some();
        if ready && self.world.block(beacon) != Some(BEACON) {
            self.sim.beacons.remove(&beacon);
            return None;
        }
        let mut tops = Vec::with_capacity((SURVEY * SURVEY) as usize);
        for IVec3 { x, z, .. } in around(beacon) {
            let col = ColumnPos::from_block(x, beacon.y, z);
            let Some(column) = self.world.column_mut(col) else {
                self.world.request(ChunkPos::from_block(IVec3::new(x, beacon.y, z)));
                ready = false;
                continue;
            };
            let (top, bottom) = column.heights.span(column_index(x & CHUNK_MASK, z & CHUNK_MASK));
            if bottom == i32::MAX {
                tops.push((NOTHING, AIR));
                continue;
            }
            let p = IVec3::new(x, top, z);
            match self.world.block(p) {
                Some(b) => tops.push((top as i16, b)),
                None => {
                    self.world.request(ChunkPos::from_block(p));
                    ready = false;
                }
            }
        }
        ready.then_some(Survey { beacon, corner: glam::IVec2::new(corner.x, corner.z), tops })
    }
}

/// The columns a beacon sees, row by row, at its own height.
fn around(beacon: IVec3) -> impl Iterator<Item = IVec3> {
    (0..SURVEY * SURVEY).map(move |i| beacon + IVec3::new(i % SURVEY - SURVEY / 2, 0, i / SURVEY - SURVEY / 2))
}

/// How far up a ride points.
pub(crate) fn pitch(more: &More) -> f32 {
    match more {
        More::Cannon(aim) => aim.tilt_degrees().to_radians() as f32,
        _ => 0.0,
    }
}

/// What there is to remember of a ride just made.
pub(crate) fn starts(kind: RideKind, pos: DVec3, yaw: f32) -> More {
    match kind {
        RideKind::Cannon | RideKind::ElectricCannon => More::Cannon(Aim::facing(yaw)),
        RideKind::Lift => More::Lift(Lift::new(pos.floor().as_ivec3() + IVec3::Y * oc_core::lift::HANGS)),
        _ => More::Nothing,
    }
}
