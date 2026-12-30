//! Things people ride in: putting them down, getting in and out, feeding
//! their fires, and moving them along with whoever is aboard.

use glam::DVec3;
use oc_core::cannon::{BAG, PERCH, POWDER};
use oc_core::inventory::Slot;
use oc_core::physics::{Aabb, any_solid, buttons};
use oc_core::place::foul_air;
use oc_core::ride::{BalloonHelm, HOLD_FUEL, RideBody, burn_secs, step_balloon};
use oc_core::world::BlockAccess;
use oc_core::{ChunkPos, GameMode, ItemStack, RideKind, Seat, Window};
use oc_protocol::{ChatKind, EntityId, EntityKind, Load, RidePose, RideReport, ServerMsg};
use serde::{Deserialize, Serialize};

use crate::cannon::{self, More};
use crate::lift::Trip;
use crate::{Server, TICK_RATE};

/// How far off one can be got into, from the eye to the nearest of it.
const REACH: f64 = 4.0;
/// How far around one there's looked for somewhere to stand.
const STEP_OUT: [f64; 3] = [1.1, 1.6, 2.2];

pub(crate) struct Ride {
    pub kind: RideKind,
    pub body: RideBody,
    /// Who sits where, by name. Whoever leaves the game in mid-air keeps
    /// their place, and it waits for them.
    pub seats: Vec<Option<String>>,
    pub hold: Vec<Slot>,
    /// Seconds what's on the fire has left, or the watt-hours in an electric
    /// cannon or a skiff, and whether it's lit.
    pub fire: f64,
    pub lit: bool,
    /// Ticks a cannon's fuse has left.
    pub fuse: u32,
    /// Who lit it from beside it.
    pub lighter: Option<String>,
    /// Whether a cannon stays the way it's set.
    pub locked: bool,
    /// Where whoever is at one that hangs stood when they got in.
    pub stood: Option<DVec3>,
    /// How well the grid runs that it's wired to, and whether it draws from
    /// that.
    pub wired: Option<f64>,
    pub fills: bool,
    /// The watts a skiff draws, and whether there's ground right under it.
    pub draws: f32,
    pub over: bool,
    pub more: More,
    pub trip: Trip,
    sent: RidePose,
    /// It moved in the last news of it. One more follows once it's stopped.
    going: bool,
    /// What clients see of it, besides where it is, has changed.
    pub changed: bool,
    told: Option<RideReport>,
    /// Whether clients know of a bag in it.
    bagged: bool,
}

/// How a ride is written down.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub(crate) struct SavedRide {
    pub kind: String,
    pub pos: DVec3,
    pub yaw: f32,
    pub seats: Vec<Option<String>>,
    pub hold: Vec<Slot>,
    pub fire: f64,
}

impl Ride {
    pub fn new(kind: RideKind, pos: DVec3, yaw: f32) -> Self {
        let d = kind.def();
        let more = cannon::starts(kind, pos, yaw);
        Self {
            kind,
            body: RideBody { pos, yaw, ..Default::default() },
            seats: vec![None; d.seats.len()],
            hold: vec![None; d.hold],
            fire: 0.0,
            lit: false,
            fuse: 0,
            lighter: None,
            locked: false,
            stood: None,
            wired: None,
            fills: false,
            draws: 0.0,
            over: false,
            sent: RidePose { pos, yaw, pitch: cannon::pitch(&more) },
            more,
            trip: Trip::default(),
            going: false,
            changed: false,
            told: None,
            bagged: false,
        }
    }

    /// A cannon that hangs upside down.
    pub fn hung(mut self) -> Self {
        if let More::Cannon(aim) = &mut self.more {
            *aim = aim.over(true);
        }
        self.sent = self.pose();
        self
    }

    pub fn hangs(&self) -> bool {
        matches!(self.more, More::Cannon(aim) if aim.hangs())
    }

    /// Where the feet of somebody in it are.
    pub fn seat(&self, place: u8) -> DVec3 {
        let lower = if self.hangs() { PERCH } else { 0.0 };
        self.kind.seat(self.body.pos, self.body.yaw, place) - DVec3::Y * lower
    }

    pub fn save(&self) -> SavedRide {
        SavedRide { kind: self.kind.def().name.into(), pos: self.body.pos, yaw: self.body.yaw, seats: self.seats.clone(), hold: self.hold.clone(), fire: self.fire }
    }

    /// `None` for a kind this version doesn't know.
    pub fn load(s: SavedRide, more: More) -> Option<Self> {
        let kind = RideKind::ALL.into_iter().find(|k| k.def().name == s.kind)?;
        let mut r = Self::new(kind, s.pos, s.yaw);
        for (to, from) in r.seats.iter_mut().zip(s.seats) {
            *to = from;
        }
        for (to, from) in r.hold.iter_mut().zip(s.hold) {
            *to = from;
        }
        r.fire = s.fire;
        r.lit = matches!(&more, More::Flight(f) if f.blown.is_some());
        if more != More::Nothing {
            r.more = more;
        }
        Some(r)
    }

    fn pose(&self) -> RidePose {
        RidePose { pos: self.body.pos, yaw: self.body.yaw, pitch: cannon::pitch(&self.more) }
    }

    /// Seconds it can burn for on all it has.
    fn fuel(&self) -> f64 {
        let slot = self.hold.get(HOLD_FUEL).copied().flatten();
        self.fire + slot.and_then(|s| Some(burn_secs(s.item)? * s.count as f64)).unwrap_or(0.0)
    }

    /// Burns for a tick, on the next piece of fuel if need be. False if
    /// there's none.
    fn burn(&mut self, dt: f64) -> bool {
        if self.fire <= 0.0 {
            let Some(slot) = self.hold.get_mut(HOLD_FUEL) else { return false };
            let Some(secs) = slot.and_then(|s| burn_secs(s.item)) else { return false };
            if let Some(s) = slot {
                s.count -= 1;
                if s.count == 0 {
                    *slot = None;
                }
            }
            self.fire += secs;
        }
        self.fire = (self.fire - dt).max(0.0);
        true
    }

    fn shown(&self) -> EntityKind {
        let lift = self.lift();
        let lit = self.lit || lift.is_some_and(|l| l.to.is_some());
        EntityKind::Ride { kind: self.kind, yaw: self.body.yaw, pitch: cannon::pitch(&self.more), lit, bag: self.bag(), winch: lift.map(|l| l.winch.y) }
    }

    /// Whether it's a cannon with a bag in it.
    fn bag(&self) -> bool {
        self.kind.is_cannon() && self.hold[BAG].is_some()
    }

    /// Whether it's safe to step out of it.
    fn landed(&self) -> bool {
        self.body.on_ground || self.over
    }

    fn report(&self) -> RideReport {
        if let Some(r) = self.lift_report() {
            return r;
        }
        match (self.kind, &self.more) {
            (kind, More::Cannon(aim)) => {
                let load = match kind {
                    RideKind::ElectricCannon => Load::Charge { has: self.fire as f32, level: self.wired.map(|l| l as f32) },
                    _ => Load::Powder(self.hold[POWDER].map_or(0, |s| s.count)),
                };
                RideReport::Cannon { aim: *aim, load, bag: self.hold[BAG].is_some(), locked: self.locked }
            }
            (RideKind::Skiff, _) => {
                RideReport::Skiff { has: self.fire as f32, draws: self.draws, down: self.body.on_ground, over: self.over, dock: self.dock(), level: self.wired.map(|l| l as f32) }
            }
            (RideKind::Shot, More::Flight(f)) => RideReport::Shot { over: f.over() },
            _ => RideReport::Balloon { fuel: self.fuel() as f32, landed: self.body.on_ground },
        }
    }
}

impl Server {
    pub(crate) fn add_ride(&mut self, ride: Ride) -> EntityId {
        let id = self.items.new_id();
        self.rides.insert(id, ride);
        id
    }

    /// The seat held for somebody, if they left the game while aboard.
    pub(crate) fn kept_seat(&self, name: &str) -> Option<(Seat, DVec3)> {
        self.rides.iter().find_map(|(&ride, r)| {
            let place = r.seats.iter().position(|s| s.as_deref() == Some(name))? as u8;
            Some((Seat { ride, place }, r.seat(place)))
        })
    }

    /// Whether somebody is near enough to a ride to do anything with it.
    pub(crate) fn beside_ride(&self, ci: usize, id: EntityId) -> bool {
        let c = &self.clients[ci];
        c.state.mode != GameMode::Spectator
            && self.rides.get(&id).is_some_and(|r| {
                let (lo, hi) = r.kind.around(r.body.pos);
                c.state.ride.is_some_and(|s| s.ride == id) || c.state.eye().distance(c.state.eye().clamp(lo, hi)) <= REACH + 1.0
            })
    }

    /// Puts down the ride somebody holds. Returns whether it's one at all.
    pub(crate) fn place_ride(&mut self, ci: usize, seq: u32, hit: glam::IVec3, normal: glam::IVec3) -> bool {
        let c = &self.clients[ci];
        let Some(kind) = c.inv.held().and_then(|s| RideKind::of(s.item)) else { return false };
        let able = c.state.mode != GameMode::Spectator && normal.abs().element_sum() == 1 && self.in_reach(ci, hit, crate::interact::REACH);
        self.note_seq(ci, seq);
        let ok = able && self.set_down(ci, kind, hit, normal);
        if ok {
            self.show_swing(ci);
        }
        self.clients[ci].send(ServerMsg::EditAck { seq, ok });
        true
    }

    /// Puts down the ride in somebody's hand, if there's room for it.
    pub(crate) fn set_down(&mut self, ci: usize, kind: RideKind, hit: glam::IVec3, normal: glam::IVec3) -> bool {
        let taken = kind == RideKind::Lift && self.lift_on(hit).is_some();
        let Some(at) = kind.spot(&self.world, hit, normal).filter(|_| !taken) else { return false };
        let yaw = if kind == RideKind::Lift { 0.0 } else { self.clients[ci].yaw };
        let ride = Ride::new(kind, at, yaw);
        self.add_ride(if kind.hangs_from(&self.world, hit, normal) { ride.hung() } else { ride });
        let mode = self.clients[ci].state.mode;
        self.clients[ci].inv.consume_held(mode);
        self.clients[ci].inv_dirty = true;
        true
    }

    /// Takes a ride nobody is in apart: it can be put down again, and what
    /// was in it lies there.
    pub(crate) fn strike_ride(&mut self, ci: usize, id: EntityId) {
        if !self.beside_ride(ci, id) || self.aloft.contains_key(&id) || self.rides[&id].kind != RideKind::Lift && self.rides[&id].seats.iter().any(Option::is_some) {
            return;
        }
        if self.rides[&id].kind == RideKind::Lift && let Some(why) = self.lift_in_use(ci, &self.rides[&id]) {
            self.tell(ci, why);
            return;
        }
        self.show_swing(ci);
        let mut r = self.rides.remove(&id).unwrap();
        self.take_down(&mut r);
        let at = (r.body.pos + DVec3::Y * 0.3).floor().as_ivec3();
        let whole = (self.clients[ci].state.mode == GameMode::Survival).then(|| r.kind.item()).flatten().map(|i| ItemStack::new(i, 1));
        let parts = if whole.is_some() { self.lift_parts(&r) } else { Vec::new() };
        for s in r.hold.into_iter().flatten().chain(whole).chain(parts) {
            self.drop_block_item(at, s);
        }
        for c in &mut self.clients {
            // Whoever had its hold open can't take out of it what now lies
            // on the ground.
            if c.inv.window == Window::Hold(id, r.kind) {
                c.inv.chest.iter_mut().for_each(|s| *s = None);
                c.inv_dirty = true;
            }
        }
        self.forget_ride(id);
    }

    /// Tells everyone that a ride is gone.
    fn forget_ride(&mut self, id: EntityId) {
        for c in &mut self.clients {
            if c.known_entities.remove(&id) {
                c.send(ServerMsg::EntityRemove { id, collector: None });
            }
        }
    }

    /// Gets somebody into the first free place.
    pub(crate) fn board(&mut self, ci: usize, id: EntityId) {
        if self.clients[ci].state.ride.is_some() || !self.beside_ride(ci, id) || self.rides[&id].seats.is_empty() {
            return;
        }
        let r = self.rides.get_mut(&id).unwrap();
        let c = &mut self.clients[ci];
        let Some(place) = r.seats.iter().position(Option::is_none) else {
            let who = r.seats.iter().flatten().cloned().collect::<Vec<_>>().join(" and ");
            c.send(ServerMsg::Chat { kind: ChatKind::Info, text: format!("Full: {who}") });
            return;
        };
        r.seats[place] = Some(c.name.clone());
        r.told = None;
        c.state.ride = Some(Seat { ride: id, place: place as u8 });
        r.stood = (r.hangs() && !c.state.flying).then_some(c.state.pos);
        c.state.pos = r.seat(place as u8);
        c.state.vel = DVec3::ZERO;
        c.state.parachuting = false;
        c.state.flying = false;
        // A press from before they got in isn't meant for the fire.
        c.taps = 0;
        c.teleport = true;
        self.abort_dig(ci);
    }

    /// Gives up somebody's place without putting them anywhere.
    pub(crate) fn unseat(&mut self, ci: usize) -> Option<EntityId> {
        let c = &mut self.clients[ci];
        let seat = c.state.ride.take()?;
        c.state_changed = true;
        if let Some(r) = self.rides.get_mut(&seat.ride)
            && let Some(s) = r.seats.get_mut(seat.place as usize)
        {
            *s = None;
        }
        Some(seat.ride)
    }

    /// Gets somebody out: beside it if there's ground there, or else out
    /// into the air, going as it went.
    pub(crate) fn get_out(&mut self, ci: usize) {
        // There's no getting out of being fired.
        let flying = |s: Seat| self.rides.get(&s.ride).is_some_and(|r| r.kind == RideKind::Shot);
        if self.clients[ci].state.ride.is_some_and(flying) {
            return;
        }
        let Some(id) = self.unseat(ci) else { return };
        let name = self.clients[ci].name.clone();
        if let Some(r) = self.rides.get_mut(&id).filter(|r| r.kind == RideKind::Lift) {
            r.trip.left.push(name);
        }
        let (from, vel, landed) = match self.rides.get(&id) {
            Some(r) => (self.clients[ci].state.pos, r.body.vel, r.landed()),
            None => (self.clients[ci].state.pos, DVec3::ZERO, false),
        };
        let look = self.clients[ci].yaw as f64;
        let room = |at: DVec3| !any_solid(&self.world, &Aabb::player(at));
        let beside = || {
            STEP_OUT.iter().flat_map(|r| (0..8).map(move |i| (r, i))).find_map(|(r, i)| {
                // Straight ahead first, then to either side of that.
                let turn = look + ((i + 1) / 2) as f64 * if i % 2 == 0 { 1.0 } else { -1.0 } * std::f64::consts::FRAC_PI_4;
                let at = from + DVec3::new(-turn.sin(), 0.0, -turn.cos()) * *r;
                [0.0, 1.0, -1.0, -2.0].iter().map(|up| DVec3::new(at.x, from.y.floor() + up, at.z)).find(|p| room(*p) && !room(*p - DVec3::Y * 0.6))
            })
        };
        // There may be nothing to stand on under one that hangs, but for where
        // they came from.
        let stood = self.rides.get(&id).filter(|r| r.hangs()).and_then(|r| r.stood).filter(|p| room(*p));
        let at = if landed { stood.or_else(beside) } else { None };
        let c = &mut self.clients[ci];
        c.state.pos = at.unwrap_or(from);
        c.state.vel = if at.is_some() { DVec3::ZERO } else { vel };
        c.state.on_ground = false;
        c.fall_from = c.state.pos.y;
        c.teleport = true;
        c.state_changed = true;
    }

    /// Whoever leaves the game while it's up in the air keeps their place.
    pub(crate) fn leave_ride(&mut self, ci: usize) {
        let landed = self.clients[ci].state.ride.is_some_and(|s| self.rides.get(&s.ride).is_none_or(Ride::landed));
        if landed {
            self.get_out(ci);
        }
    }

    pub(crate) fn tick_rides(&mut self) {
        let dt = 1.0 / TICK_RATE as f64;
        self.sim.power.plugs.clear();
        self.sim.power.docked.clear();
        for id in self.rides.keys().copied().collect::<Vec<_>>() {
            // What stands on a lift goes where that goes.
            if self.aloft.contains_key(&id) {
                if let Some(r) = self.rides.get_mut(&id) {
                    (r.wired, r.fills, r.draws) = (None, false, 0.0);
                }
                continue;
            }
            let mut r = self.rides.remove(&id).unwrap();
            let goes_on = match r.kind {
                RideKind::Balloon => {
                    self.fly_balloon(&mut r, dt);
                    true
                }
                RideKind::Cannon | RideKind::ElectricCannon => {
                    self.work_cannon(id, &mut r, dt);
                    true
                }
                RideKind::Bag => {
                    self.fly_bag(&mut r, dt);
                    true
                }
                RideKind::Skiff => {
                    self.fly_skiff(id, &mut r, dt);
                    true
                }
                RideKind::Shot => self.fly_shot(&mut r),
                RideKind::Lift => self.work_lift(id, &mut r, dt),
            };
            if !goes_on {
                self.forget_ride(id);
                continue;
            }
            for c in &mut self.clients {
                if c.inv.window == Window::Hold(id, r.kind) && c.inv.chest != r.hold {
                    c.inv.chest = r.hold.clone();
                    c.inv.tidy();
                    r.hold.clone_from(&c.inv.chest);
                    c.inv_dirty = true;
                }
            }
            self.rides.insert(id, r);
        }
        for c in &mut self.clients {
            let Some(seat) = c.state.ride else { continue };
            let Some(r) = self.rides.get_mut(&seat.ride) else {
                // Whatever took it, nobody sits on nothing.
                c.state.ride = None;
                c.teleport = true;
                continue;
            };
            c.state.pos = r.seat(seat.place);
            c.fall_from = c.state.pos.y;
        }
        self.report_rides();
        self.sync_rides();
    }

    fn fly_balloon(&mut self, r: &mut Ride, dt: f64) {
        // Not into land that isn't there yet, nor burning meanwhile.
        let (lo, hi) = r.kind.around(r.body.pos);
        let there = |p: DVec3| self.world.block(p.floor().as_ivec3()).is_some();
        if ![lo - 1.0, hi + 1.0, lo.with_y(hi.y + 1.0), hi.with_y(lo.y - 1.0)].into_iter().all(there) {
            r.body.vel = DVec3::ZERO;
            return;
        }
        let pilot = r.seats[0].as_ref().map(|name| self.clients.iter_mut().find(|c| c.name == *name && !c.disconnected));
        // Its rider has gone for now, in mid-air: it waits there.
        if let Some(None) = pilot {
            r.body.vel = DVec3::ZERO;
            if std::mem::take(&mut r.lit) {
                r.changed = true;
            }
            return;
        }
        let was_lit = r.lit;
        let mut helm = BalloonHelm { wind: self.sim.sky.now.wind as f64, ..Default::default() };
        match pilot.flatten() {
            Some(c) => {
                let cmd = c.last_cmd;
                if std::mem::take(&mut c.taps) & buttons::JUMP != 0 {
                    r.lit = !r.lit;
                }
                helm.venting = cmd.has(buttons::SNEAK);
                helm.wish = cmd.wish();
                // What's lit burns, and nothing else does.
                let spent = if was_lit { dt } else { 0.0 };
                let foul = foul_air(&self.world, (r.body.pos + DVec3::Y).floor().as_ivec3());
                if foul && r.lit {
                    c.send(ServerMsg::Chat { kind: ChatKind::Info, text: "The air here is too bad for a fire".into() });
                }
                r.lit = r.lit && !foul && !helm.venting && (c.state.mode == GameMode::Creative || r.burn(spent));
            }
            None => r.lit = false,
        }
        helm.burning = r.lit;
        r.changed |= r.lit != was_lit;
        step_balloon(&mut r.body, &helm, &self.world, dt);
    }

    /// Tells whoever is aboard how it's doing, once a second or when it
    /// matters.
    fn report_rides(&mut self) {
        for r in self.rides.values_mut() {
            if r.seats.iter().all(Option::is_none) {
                continue;
            }
            let now = r.report();
            let same = match (r.told, now) {
                (Some(RideReport::Balloon { fuel: old, landed: was }), RideReport::Balloon { fuel, landed }) => {
                    was == landed && (old - fuel).abs() < 1.0 && (old == 0.0) == (fuel == 0.0)
                }
                (Some(RideReport::Cannon { aim: old, load: Load::Charge { has: had, level: at }, bag: was, locked: held }), RideReport::Cannon { aim, load: Load::Charge { has, level }, bag, locked }) => {
                    let about = |a: f32, b: f32, by: f32| (a - b).abs() < by && (a == b || b < oc_core::cannon::holds());
                    old == aim && (was, held) == (bag, locked) && about(had, has, 2.0) && at.is_some() == level.is_some() && (at.unwrap_or(0.0) - level.unwrap_or(0.0)).abs() < 0.01
                }
                (Some(RideReport::Skiff { has: had, draws: drew, down: was, over: near, dock: from, level: at }), RideReport::Skiff { has, draws, down, over, dock, level }) => {
                    let full = has >= oc_core::skiff::holds();
                    (was, near, from) == (down, over, dock)
                        && (had - has).abs() < 1.0
                        && (had == has || has > 0.0 && !full)
                        && (drew - draws).abs() < 20.0
                        && (drew == 0.0) == (draws == 0.0)
                        && at.is_some() == level.is_some()
                        && (at.unwrap_or(0.0) - level.unwrap_or(0.0)).abs() < 0.01
                }
                (old, _) => old == Some(now),
            };
            if same {
                continue;
            }
            r.told = Some(now);
            for name in r.seats.iter().flatten() {
                if let Some(c) = self.clients.iter_mut().find(|c| c.name == *name) {
                    c.send(ServerMsg::Riding(now));
                }
            }
        }
    }

    fn sync_rides(&mut self) {
        let tick = self.tick;
        for r in self.rides.values_mut() {
            let now = r.bag();
            r.changed |= std::mem::replace(&mut r.bagged, now) != now;
        }
        let mut restowed = Vec::new();
        for (&id, r) in self.rides.iter_mut().filter(|(_, r)| r.kind == RideKind::Lift) {
            if r.trip.shown != r.hold {
                r.trip.shown.clone_from(&r.hold);
                restowed.push(id);
            }
        }
        for c in &mut self.clients {
            let mut moves = Vec::new();
            for (&id, r) in &self.rides {
                let on = self.aloft.get(&id).copied().unwrap_or(id);
                let at = self.rides.get(&on).map_or(r.body.pos, |o| o.body.pos);
                let aboard = c.state.ride.is_some_and(|s| s.ride == id || s.ride == on);
                let mut visible = aboard || c.sent.contains(&ChunkPos::from_block(at.floor().as_ivec3()));
                if let Some(l) = r.lift().filter(|_| !visible) {
                    // Its cable may be in sight, all the way up to the winch.
                    let p = ChunkPos::from_block(l.winch);
                    visible = ((at.y as i32) >> 5..=p.0.y).any(|y| c.sent.contains(&ChunkPos::new(p.0.x, y, p.0.z)));
                }
                let known = c.known_entities.contains(&id);
                if visible && (!known || r.changed) {
                    c.known_entities.insert(id);
                    c.send(ServerMsg::EntitySpawn { id, kind: r.shown(), pos: r.body.pos, vel: r.body.vel });
                    if r.kind == RideKind::Lift {
                        c.send(ServerMsg::Loads { ride: id, loads: r.trip.loads.clone().unwrap_or_default() });
                    }
                }
                if visible && r.kind == RideKind::Lift && (!known || restowed.contains(&id)) {
                    c.send(ServerMsg::Cargo { ride: id, cargo: r.hold.clone() });
                }
                if visible && (r.going || r.pose() != r.sent) {
                    moves.push((id, r.pose()));
                }
                if !visible && known {
                    c.known_entities.remove(&id);
                    c.send(ServerMsg::EntityRemove { id, collector: None });
                }
            }
            if !moves.is_empty() {
                c.send(ServerMsg::RideMoves { tick, moves });
            }
        }
        for r in self.rides.values_mut() {
            r.going = r.pose() != r.sent;
            r.sent = r.pose();
            r.changed = false;
        }
    }
}
