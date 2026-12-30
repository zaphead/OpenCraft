//! Lifts at work: hanging a platform under its winch, sending it off and
//! calling it, and carrying whatever stands on it.
//!
//! Before it leaves, all of its shaft is loaded and looked at, and it stays
//! loaded till it arrives. While it stands still there's a floor of blocks
//! where the platform is; on the way everyone and everything on it goes
//! along just where they stood.

use glam::{DVec3, IVec3};
use oc_core::blocks::{AIR, LIFT_FLOOR, LIFT_LANDING, LIFT_WINCH};
use oc_core::lift::{self, Shaft, TOP_SPEED, look_down};
use oc_core::physics::buttons;
use oc_core::world::BlockAccess;
use oc_core::{ChunkPos, GameMode, ItemId, ItemStack, RideKind, Seat, Window};
use oc_protocol::{EntityId, LiftHeld, RideReport, ServerMsg};
use serde::{Deserialize, Serialize};

use crate::Server;
use crate::cannon::More;
use crate::rides::Ride;

/// How far up from a platform something counts as standing on it.
const OVER: f64 = 2.5;

/// What a lift remembers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(crate) struct Lift {
    pub winch: IVec3,
    /// Pieces of cable on the winch.
    pub cable: u16,
    /// The height it's on its way to. It stands still without.
    pub to: Option<i32>,
}

impl Lift {
    pub fn new(winch: IVec3) -> Self {
        Self { winch, cable: 0, to: None }
    }

    /// Whether it's up, or on its way there.
    fn up(&self, y: f64) -> bool {
        self.to.map_or(y, |t| t as f64) >= lift::top(self.winch) as f64
    }
}

/// What it only needs to know while it runs.
#[derive(Clone, Debug, Default)]
pub(crate) struct Trip {
    /// Somebody wants it to go up, or down, and who that is.
    asked: Option<(bool, String)>,
    /// What goes along besides people, and where from the middle of the
    /// platform. `None` until that's been looked at.
    pub loads: Option<Vec<(EntityId, DVec3)>>,
    level: f32,
    held: Option<LiftHeld>,
}

impl Ride {
    pub(crate) fn lift(&self) -> Option<&Lift> {
        if let More::Lift(l) = &self.more { Some(l) } else { None }
    }

    /// How a lift that's on its way is doing.
    pub(crate) fn lift_report(&self) -> Option<RideReport> {
        let to = self.lift()?.to?;
        Some(RideReport::Lift { to, level: self.trip.level, held: self.trip.held })
    }
}

/// Whether something at `p` stands on a platform at `at`.
fn on_it(at: DVec3, p: DVec3) -> bool {
    let (d, r) = (p - at, lift::REACH as f64 + 0.5);
    d.x.abs() <= r && d.z.abs() <= r && (-0.1..OVER).contains(&d.y)
}

impl Server {
    /// The first lift above a landing.
    fn lift_by(&self, p: IVec3) -> Option<EntityId> {
        let over = |l: &Lift| (l.winch.x, l.winch.z) == (p.x, p.z) && l.winch.y >= p.y;
        self.rides.iter().filter_map(|(id, r)| Some((*id, r.lift().filter(|l| over(l))?.winch.y))).min_by_key(|l| l.1).map(|l| l.0)
    }

    /// The lift that hangs from a winch.
    pub(crate) fn lift_on(&self, winch: IVec3) -> Option<EntityId> {
        self.rides.iter().find(|(_, r)| r.lift().is_some_and(|l| l.winch == winch)).map(|(id, _)| *id)
    }

    /// Somebody uses a winch or a landing: it goes the other way, or comes.
    /// A platform in hand is hung from the winch, and cable goes onto it.
    pub(crate) fn use_lift(&mut self, ci: usize, p: IVec3) {
        let winch = self.world.block(p) == Some(LIFT_WINCH);
        let Some(id) = (if winch { self.lift_on(p) } else { self.lift_by(p) }) else {
            let platform = self.clients[ci].inv.held().is_some_and(|s| RideKind::of(s.item) == Some(RideKind::Lift));
            if !winch {
                self.tell(ci, "No lift above this landing");
            } else if !platform {
                self.tell(ci, "Needs a platform");
            } else if !self.set_down(ci, RideKind::Lift, p, IVec3::NEG_Y) {
                self.tell(ci, "Needs a clear 3x3 space under the winch, 4 deep");
            }
            return;
        };
        let cable = ItemId::by_name("cable");
        if winch && let Some(held) = self.clients[ci].inv.held().filter(|s| Some(s.item) == cable) {
            self.add_cable(ci, id, held);
            return;
        }
        let r = &self.rides[&id];
        let up = r.lift().is_some_and(|l| l.up(r.body.pos.y));
        self.ask_lift(ci, id, winch && !up);
    }

    fn add_cable(&mut self, ci: usize, id: EntityId, held: ItemStack) {
        let endless = self.clients[ci].state.mode == GameMode::Creative;
        let Some(More::Lift(l)) = self.rides.get_mut(&id).map(|r| &mut r.more) else { return };
        let room = lift::CABLE_MOST - l.cable;
        let n = if endless { room } else { room.min(held.count as u16) };
        l.cable += n;
        let long = l.cable as i32 * lift::PER_CABLE;
        if !endless {
            self.clients[ci].inv.take(held.item, n as u32);
            self.clients[ci].inv_dirty = true;
        }
        self.tell(ci, if n == 0 { format!("Cable is full: reaches {long} blocks") } else { format!("Cable reaches {long} blocks") });
    }

    /// Somebody beside a platform, or on it, sends it to its other end.
    pub(crate) fn send_lift(&mut self, ci: usize, id: EntityId) {
        if self.clients[ci].state.ride.is_some() || !self.beside_ride(ci, id) {
            return;
        }
        let r = &self.rides[&id];
        let up = r.lift().is_some_and(|l| l.up(r.body.pos.y));
        self.show_swing(ci);
        self.ask_lift(ci, id, !up);
    }

    fn ask_lift(&mut self, ci: usize, id: EntityId, up: bool) {
        let who = self.clients[ci].name.clone();
        let Some(r) = self.rides.get_mut(&id) else { return };
        let Some(l) = r.lift() else { return };
        let there = up == l.up(r.body.pos.y);
        // Those on it have the say.
        let taken = l.to.is_some() && !there && r.seats.iter().flatten().any(|s| *s != who);
        if l.to.is_some() && (there || taken) {
            self.tell(ci, if there { "Lift is on its way" } else { "Someone is riding it" });
            return;
        }
        r.trip.asked = Some((up, who));
    }

    /// A tick of a lift. False once there's nothing left of it.
    pub(crate) fn work_lift(&mut self, id: EntityId, r: &mut Ride, dt: f64) -> bool {
        let Some(l) = r.lift().cloned() else { return false };
        if self.world.block(l.winch).is_some_and(|b| b != LIFT_WINCH) {
            self.scrap_lift(id, r, l.winch);
            return false;
        }
        if l.to.is_some() {
            // Whoever rides it can turn it round.
            for c in self.clients.iter_mut().filter(|c| c.state.ride.is_some_and(|s| s.ride == id)) {
                let taps = std::mem::take(&mut c.taps);
                let want = if taps & buttons::JUMP != 0 { true } else if taps & buttons::SNEAK != 0 { false } else { continue };
                if want != l.up(r.body.pos.y) {
                    r.trip.asked = Some((want, c.name.clone()));
                }
            }
        }
        if let Some((up, who)) = r.trip.asked.clone()
            && let Some(shaft) = self.shaft(&l)
        {
            r.trip.asked = None;
            self.start_lift(id, r, up, &who, shaft);
        }
        match r.lift().and_then(|l| l.to) {
            Some(to) => self.move_lift(id, r, to, dt),
            None => self.rest_lift(id, r),
        }
        true
    }

    /// Looks down a shaft, once all of it is loaded.
    fn shaft(&mut self, l: &Lift) -> Option<Shaft> {
        let mut missing = Vec::new();
        let found = look_down(l.winch, l.cable, |p| self.world.block(p), |p| {
            let p = ChunkPos::from_block(p);
            if !missing.contains(&p) {
                missing.push(p);
            }
        });
        // More is asked for as there's room.
        missing.into_iter().all(|p| self.world.request(p));
        found
    }

    fn start_lift(&mut self, id: EntityId, r: &mut Ride, up: bool, who: &str, shaft: Shaft) {
        let Some(l) = r.lift().cloned() else { return };
        let ci = self.clients.iter().position(|c| c.name == who);
        let (top, y) = (lift::top(l.winch), r.body.pos.y);
        let (bottom, first) = match shaft {
            Shaft::Landing(y) | Shaft::CableEnd(y) => (y, None),
            Shaft::Ground(p) => (p.y + 1, Some(p)),
            Shaft::Blocked(p) => (top, Some(p)),
        };
        // What's below it doesn't keep it from going up.
        let stops = !up && matches!(shaft, Shaft::Blocked(_));
        if let Some(p) = first.filter(|p| stops || p.y as f64 >= y) {
            let what = self.world.block(p).and_then(|b| ItemId::for_block(b.family())).map_or("something", |i| i.def().display);
            if let Some(ci) = ci {
                self.tell(ci, format!("Shaft blocked by {what}, {} blocks below the winch", l.winch.y - p.y));
                self.clients[ci].send(ServerMsg::InTheWay(p));
            }
            return;
        }
        let to = if up { top } else { bottom };
        if to as f64 == y {
            if let Some(ci) = ci {
                let why = match (up, l.cable, shaft) {
                    (true, ..) => "Already at the top",
                    (_, 0, _) => "No cable. Use some on the winch.",
                    (.., Shaft::CableEnd(_)) => "Out of cable. Add more to go lower.",
                    _ => "Already at the bottom",
                };
                self.tell(ci, why);
            }
            return;
        }
        if let (Some(ci), Shaft::CableEnd(_), false) = (ci, shaft, up) {
            self.tell(ci, format!("Not enough cable to reach the ground. It'll stop {} blocks down.", l.winch.y - to));
        }
        let parked = l.to.is_none();
        r.more = More::Lift(Lift { to: Some(to), ..l });
        if parked {
            self.leave_floor(id, r, l.winch);
        }
    }

    /// Takes everybody on the platform along, and the blocks they stood on
    /// away.
    fn leave_floor(&mut self, id: EntityId, r: &mut Ride, winch: IVec3) {
        let at = r.body.pos;
        self.clear_floor(winch, at.y as i32);
        for ci in 0..self.clients.len() {
            let c = &mut self.clients[ci];
            if c.state.ride.is_some() || c.state.mode == GameMode::Spectator || c.state.flying || !on_it(at, c.state.pos) {
                continue;
            }
            let Some(place) = lift::nearest_place(c.state.pos - at, |i| r.seats[i].is_some()) else { continue };
            r.seats[place as usize] = Some(c.name.clone());
            c.state.ride = Some(Seat { ride: id, place });
            c.state.vel = DVec3::ZERO;
            c.state.parachuting = false;
            c.taps = 0;
            (c.teleport, c.state_changed) = (true, true);
            self.abort_dig(ci);
        }
        r.trip.loads = None;
        r.body.on_ground = false;
        r.changed = true;
    }

    fn clear_floor(&mut self, winch: IVec3, y: i32) {
        let floor: Vec<_> = lift::cells(winch, y).filter(|p| self.world.block(*p) == Some(LIFT_FLOOR)).map(|p| (p, AIR)).collect();
        self.set_blocks(&floor);
    }

    /// Finds what lies and stands about on a platform.
    fn load_up(&mut self, id: EntityId, r: &mut Ride) {
        let at = r.body.pos;
        let mut loads: Vec<(EntityId, DVec3)> = Vec::new();
        let mut look = |id: EntityId, p: DVec3| {
            if on_it(at, p) {
                // Nothing hangs over it in mid-air all the way.
                loads.push((id, (p - at).with_y(lift::FLOOR)));
            }
        };
        self.animals.iter().for_each(|(i, b)| look(*i, b.body.pos));
        self.items.map.iter().for_each(|(i, e)| look(*i, e.body.pos));
        self.bags.iter().for_each(|(i, b)| look(*i, b.pos));
        self.rides.iter().filter(|(_, o)| !matches!(o.kind, RideKind::Lift | RideKind::Shot)).for_each(|(i, o)| look(*i, o.body.pos));
        self.aloft.extend(loads.iter().map(|l| (l.0, id)));
        r.trip.loads = Some(loads);
        r.changed = true;
    }

    /// Everything on it goes where it goes.
    fn carry(&mut self, r: &mut Ride) {
        let (at, vel) = (r.body.pos, r.body.vel);
        for (id, off) in r.trip.loads.iter().flatten() {
            let to = at + *off;
            if let Some(b) = self.animals.get_mut(id) {
                b.ride_along(to);
            } else if let Some(e) = self.items.map.get_mut(id) {
                (e.body.pos, e.body.vel, e.body.on_ground) = (to, DVec3::ZERO, false);
            } else if let Some(b) = self.bags.get_mut(id) {
                b.pos = to;
            } else if let Some(o) = self.rides.get_mut(id) {
                (o.body.pos, o.body.vel) = (to, vel);
                // With whoever sits in it.
                for c in &mut self.clients {
                    if let Some(s) = c.state.ride.filter(|s| s.ride == *id) {
                        (c.state.pos, c.state.vel) = (o.kind.seat(to, o.body.yaw, s.place), vel);
                        c.fall_from = c.state.pos.y;
                    }
                }
            }
        }
    }

    fn move_lift(&mut self, id: EntityId, r: &mut Ride, to: i32, dt: f64) {
        let Some(winch) = r.lift().map(|l| l.winch) else { return };
        if r.trip.loads.is_none() {
            self.load_up(id, r);
        }
        let level = self.sim.power.level_at(winch);
        let (y, vel) = (r.body.pos.y, r.body.vel.y);
        let free = self.free_way(winch, y, vel, to as f64);
        let (now, vel) = lift::step(y, vel, free, TOP_SPEED * level as f64, dt);
        r.body.pos = lift::place(winch, now);
        r.body.vel = DVec3::Y * vel;
        r.trip.level = level;
        let stuck = now == free && free != to as f64;
        r.trip.held = match vel == 0.0 {
            true if stuck => Some(LiftHeld::Blocked),
            true if level <= 0.0 => Some(LiftHeld::NoPower),
            _ => None,
        };
        let there = now == to as f64 && vel == 0.0;
        // A winch that can't turn draws nothing.
        self.sim.power.work(winch, !(there || stuck && vel == 0.0));
        self.carry(r);
        if there {
            self.end_trip(id, r);
        }
    }

    /// How far it can go of the way it means to. Something may have got into
    /// its shaft since it left.
    fn free_way(&mut self, winch: IVec3, y: f64, vel: f64, to: f64) -> f64 {
        let look = lift::stops_in(vel) + 3.0;
        let head = lift::HANGS as f64 - 1.0;
        let bad = |s: &Self, y: i32| lift::cells(winch, y).find(|p| s.world.block(*p).is_none_or(lift::blocks_way));
        let found = if to > y {
            let first = (y + head - 1e-6).ceil() as i32;
            (first..(y + head + look).min(to + head).ceil() as i32).find_map(|l| bad(self, l)).map(|p| (p, (p.y as f64 - head).max(y)))
        } else {
            let first = (y + 1e-6).floor() as i32 - 1;
            ((y - look).max(to).floor() as i32..=first).rev().find_map(|l| bad(self, l)).map(|p| (p, (p.y as f64 + 1.0).min(y)))
        };
        let Some((p, end)) = found else { return to };
        if self.world.block(p).is_none() {
            self.world.request(ChunkPos::from_block(p));
        }
        end
    }

    /// It's there: everything it carried is let go, and it gets its floor.
    fn end_trip(&mut self, id: EntityId, r: &mut Ride) {
        if let More::Lift(l) = &mut r.more {
            l.to = None;
        }
        self.aloft.retain(|_, lift| *lift != id);
        r.trip.loads = None;
        r.changed = true;
        self.rest_lift(id, r);
        // Whoever stood where it came to rest stands on it now.
        let (at, reach) = (r.body.pos, lift::REACH as f64 + 0.5 + 0.3);
        for c in &mut self.clients {
            let d = c.state.pos - at;
            if c.state.ride.is_none() && c.state.mode != GameMode::Spectator && d.x.abs().max(d.z.abs()) < reach && (-0.01..lift::FLOOR).contains(&d.y) {
                c.state.pos.y = at.y + lift::FLOOR;
                c.fall_from = c.state.pos.y;
                (c.teleport, c.state_changed) = (true, true);
            }
        }
    }

    /// A lift that stands still: its floor is there, and nobody is held.
    fn rest_lift(&mut self, id: EntityId, r: &mut Ride) {
        let Some(winch) = r.lift().map(|l| l.winch) else { return };
        r.body.vel = DVec3::ZERO;
        r.body.on_ground = true;
        let y = r.body.pos.y as i32;
        let gone: Vec<_> = lift::cells(winch, y).filter(|p| self.world.block(*p).is_some_and(|b| b != LIFT_FLOOR && !b.def().solid)).map(|p| (p, LIFT_FLOOR)).collect();
        self.set_blocks(&gone);
        self.let_off(id, r);
    }

    /// Stands everybody aboard on their own feet, right where they are.
    fn let_off(&mut self, id: EntityId, r: &mut Ride) {
        for c in &mut self.clients {
            let Some(seat) = c.state.ride.filter(|s| s.ride == id) else { continue };
            r.seats[seat.place as usize] = None;
            c.state.ride = None;
            c.state.pos = r.kind.seat(r.body.pos, r.body.yaw, seat.place);
            c.state.vel = r.body.vel;
            c.state.on_ground = r.body.on_ground;
            c.fall_from = c.state.pos.y;
            (c.teleport, c.state_changed) = (true, true);
        }
    }

    /// Whether anybody stands on a lift, or rides it.
    pub(crate) fn lift_in_use(&self, r: &Ride) -> bool {
        let stands = |c: &crate::Client| c.state.mode != GameMode::Spectator && !c.state.flying && on_it(r.body.pos, c.state.pos);
        r.lift().is_some_and(|l| l.to.is_some()) || r.seats.iter().any(Option::is_some) || self.clients.iter().any(stands)
    }

    /// Whether a winch has to stay where it is, for who's hanging from it.
    pub(crate) fn winch_in_use(&self, p: IVec3) -> bool {
        self.rides.values().any(|r| r.lift().is_some_and(|l| l.winch == p) && self.lift_in_use(r))
    }

    /// What a lift gives back when it's taken apart, besides its platform.
    pub(crate) fn lift_parts(&self, r: &Ride) -> Vec<ItemStack> {
        let (Some(l), Some(cable)) = (r.lift(), ItemId::by_name("cable")) else { return Vec::new() };
        let most = cable.def().max_stack as u16;
        (0..l.cable.div_ceil(most)).map(|i| ItemStack::new(cable, (l.cable - i * most).min(most) as u8)).collect()
    }

    /// Its winch is gone, and all that hung from it lies there.
    fn scrap_lift(&mut self, id: EntityId, r: &mut Ride, winch: IVec3) {
        self.sim.power.work(winch, false);
        self.aloft.retain(|_, lift| *lift != id);
        self.take_down(r);
        self.let_off(id, r);
        let whole = r.kind.item().map(|i| ItemStack::new(i, 1));
        let parts = self.lift_parts(r);
        for s in r.hold.drain(..).flatten().chain(whole).chain(parts) {
            self.drop_block_item(winch, s);
        }
        for c in self.clients.iter_mut().filter(|c| c.inv.window == Window::Hold(id, r.kind)) {
            c.inv.chest.iter_mut().for_each(|s| *s = None);
            c.inv_dirty = true;
        }
    }

    /// Takes away the floor of one that's being taken apart.
    pub(crate) fn take_down(&mut self, r: &mut Ride) {
        r.body.on_ground = false;
        if let Some(winch) = r.lift().map(|l| l.winch) {
            self.clear_floor(winch, r.body.pos.y.floor() as i32);
        }
    }

    /// The shafts of lifts that are on their way, or about to be.
    pub(crate) fn shafts(&self) -> impl Iterator<Item = ChunkPos> {
        self.rides.values().filter_map(|r| Some((r, r.lift()?))).filter(|(r, l)| l.to.is_some() || r.trip.asked.is_some()).flat_map(|(_, l)| {
            let ends = [lift::lowest(l.winch, l.cable) - 1, l.winch.y].map(|y| y >> 5);
            let sides = [l.winch.x, l.winch.z].map(|v| ((v - lift::REACH) >> 5, (v + lift::REACH) >> 5));
            (ends[0]..=ends[1]).flat_map(move |y| (sides[0].0..=sides[0].1).flat_map(move |x| (sides[1].0..=sides[1].1).map(move |z| ChunkPos::new(x, y, z))))
        })
    }

    /// Whether what's used is part of a lift.
    pub(crate) fn is_lift_part(&self, p: IVec3) -> bool {
        matches!(self.world.block(p), Some(LIFT_WINCH | LIFT_LANDING))
    }
}
