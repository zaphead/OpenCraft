//! Things people ride in: putting them down, getting in and out, feeding
//! their fires, and moving them along with whoever is aboard.

use glam::DVec3;
use oc_core::inventory::Slot;
use oc_core::physics::{Aabb, any_solid, buttons};
use oc_core::place::foul_air;
use oc_core::ride::{BalloonHelm, HOLD_FUEL, RideBody, burn_secs, step_balloon};
use oc_core::world::BlockAccess;
use oc_core::{ChunkPos, GameMode, ItemStack, RideKind, Seat, Window};
use oc_protocol::{ChatKind, EntityId, EntityKind, RidePose, RideReport, ServerMsg};
use serde::{Deserialize, Serialize};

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
    /// Seconds what's on the fire has left, and whether it's lit.
    pub fire: f64,
    pub lit: bool,
    sent: RidePose,
    /// It moved in the last news of it. One more follows once it's stopped.
    going: bool,
    /// What clients see of it, besides where it is, has changed.
    changed: bool,
    told: Option<RideReport>,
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
        Self {
            kind,
            body: RideBody { pos, yaw, ..Default::default() },
            seats: vec![None; d.seats.len()],
            hold: vec![None; d.hold],
            fire: 0.0,
            lit: false,
            sent: RidePose { pos, yaw },
            going: false,
            changed: false,
            told: None,
        }
    }

    pub fn save(&self) -> SavedRide {
        SavedRide { kind: self.kind.def().name.into(), pos: self.body.pos, yaw: self.body.yaw, seats: self.seats.clone(), hold: self.hold.clone(), fire: self.fire }
    }

    /// `None` for a kind this version doesn't know.
    pub fn load(s: SavedRide) -> Option<Self> {
        let kind = RideKind::ALL.into_iter().find(|k| k.def().name == s.kind)?;
        let mut r = Self::new(kind, s.pos, s.yaw);
        for (to, from) in r.seats.iter_mut().zip(s.seats) {
            *to = from;
        }
        for (to, from) in r.hold.iter_mut().zip(s.hold) {
            *to = from;
        }
        r.fire = s.fire;
        Some(r)
    }

    fn pose(&self) -> RidePose {
        RidePose { pos: self.body.pos, yaw: self.body.yaw }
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
        EntityKind::Ride { kind: self.kind, yaw: self.body.yaw, lit: self.lit }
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
            Some((Seat { ride, place }, r.kind.seat(r.body.pos, r.body.yaw, place)))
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
        let mode = c.state.mode;
        let able = mode != GameMode::Spectator && normal.abs().element_sum() == 1 && self.in_reach(ci, hit, crate::interact::REACH);
        let spot = if able { kind.spot(&self.world, hit, normal) } else { None };
        self.note_seq(ci, seq);
        if let Some(at) = spot {
            let yaw = self.clients[ci].yaw;
            self.add_ride(Ride::new(kind, at, yaw));
            self.clients[ci].inv.consume_held(mode);
            self.show_swing(ci);
        }
        self.clients[ci].send(ServerMsg::EditAck { seq, ok: spot.is_some() });
        true
    }

    /// Takes a ride nobody is in apart: it can be put down again, and what
    /// was in it lies there.
    pub(crate) fn strike_ride(&mut self, ci: usize, id: EntityId) {
        if !self.beside_ride(ci, id) || self.rides[&id].seats.iter().any(Option::is_some) {
            return;
        }
        self.show_swing(ci);
        let r = self.rides.remove(&id).unwrap();
        let at = (r.body.pos + DVec3::Y * 0.3).floor().as_ivec3();
        let whole = (self.clients[ci].state.mode == GameMode::Survival).then(|| ItemStack::new(r.kind.item(), 1));
        for s in r.hold.into_iter().flatten().chain(whole) {
            self.drop_block_item(at, s);
        }
        for c in &mut self.clients {
            // Whoever had its hold open can't take out of it what now lies
            // on the ground.
            if c.inv.window == Window::Hold(id) {
                c.inv.chest.iter_mut().for_each(|s| *s = None);
                c.inv_dirty = true;
            }
            if c.known_entities.remove(&id) {
                c.send(ServerMsg::EntityRemove { id, collector: None });
            }
        }
    }

    /// Gets somebody into the first free place.
    pub(crate) fn board(&mut self, ci: usize, id: EntityId) {
        if self.clients[ci].state.ride.is_some() || !self.beside_ride(ci, id) {
            return;
        }
        let r = self.rides.get_mut(&id).unwrap();
        let c = &mut self.clients[ci];
        let Some(place) = r.seats.iter().position(Option::is_none) else {
            let who = r.seats.iter().flatten().cloned().collect::<Vec<_>>().join(" and ");
            c.send(ServerMsg::Chat { kind: ChatKind::Info, text: format!("There's no room: {who} sits there") });
            return;
        };
        r.seats[place] = Some(c.name.clone());
        r.told = None;
        c.state.ride = Some(Seat { ride: id, place: place as u8 });
        c.state.pos = r.kind.seat(r.body.pos, r.body.yaw, place as u8);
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
        let Some(id) = self.unseat(ci) else { return };
        let (from, vel, landed) = match self.rides.get(&id) {
            Some(r) => (self.clients[ci].state.pos, r.body.vel, r.body.on_ground),
            None => (self.clients[ci].state.pos, DVec3::ZERO, false),
        };
        let look = self.clients[ci].yaw as f64;
        let room = |at: DVec3| !any_solid(&self.world, &Aabb::player(at));
        let beside = || {
            STEP_OUT.iter().flat_map(|r| (0..8).map(move |i| (r, i))).find_map(|(r, i)| {
                // Straight ahead first, then to either side of that.
                let turn = look + ((i + 1) / 2) as f64 * if i % 2 == 0 { 1.0 } else { -1.0 } * std::f64::consts::FRAC_PI_4;
                let at = from + DVec3::new(-turn.sin(), 0.0, -turn.cos()) * *r;
                [0.0, 1.0, -1.0].iter().map(|up| DVec3::new(at.x, from.y.floor() + up, at.z)).find(|p| room(*p) && !room(*p - DVec3::Y * 0.6))
            })
        };
        let at = if landed { beside() } else { None };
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
        let landed = self.clients[ci].state.ride.is_some_and(|s| self.rides.get(&s.ride).is_none_or(|r| r.body.on_ground));
        if landed {
            self.get_out(ci);
        }
    }

    pub(crate) fn tick_rides(&mut self) {
        let dt = 1.0 / TICK_RATE as f64;
        let wind = self.sim.sky.now.wind as f64;
        for (id, r) in &mut self.rides {
            // Not into land that isn't there yet, nor burning meanwhile.
            let (lo, hi) = r.kind.around(r.body.pos);
            let there = |p: DVec3| self.world.block(p.floor().as_ivec3()).is_some();
            if ![lo - 1.0, hi + 1.0, lo.with_y(hi.y + 1.0), hi.with_y(lo.y - 1.0)].into_iter().all(there) {
                r.body.vel = DVec3::ZERO;
                continue;
            }
            let pilot = r.seats[0].as_ref().map(|name| self.clients.iter_mut().find(|c| c.name == *name && !c.disconnected));
            // Its rider has gone for now, in mid-air: it waits there.
            if let Some(None) = pilot {
                r.body.vel = DVec3::ZERO;
                if std::mem::take(&mut r.lit) {
                    r.changed = true;
                }
                continue;
            }
            let was_lit = r.lit;
            let mut helm = BalloonHelm { wind, ..Default::default() };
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
                        c.send(ServerMsg::Chat { kind: ChatKind::Info, text: "No fire burns in this bad air".into() });
                    }
                    r.lit = r.lit && !foul && !helm.venting && (c.state.mode == GameMode::Creative || r.burn(spent));
                }
                None => r.lit = false,
            }
            helm.burning = r.lit;
            r.changed |= r.lit != was_lit;
            step_balloon(&mut r.body, &helm, &self.world, dt);
            for c in &mut self.clients {
                if c.inv.window == Window::Hold(*id) && c.inv.chest != r.hold {
                    c.inv.chest = r.hold.clone();
                    c.inv_dirty = true;
                }
            }
        }
        for c in &mut self.clients {
            let Some(seat) = c.state.ride else { continue };
            let Some(r) = self.rides.get_mut(&seat.ride) else {
                // Whatever took it, nobody sits on nothing.
                c.state.ride = None;
                c.teleport = true;
                continue;
            };
            c.state.pos = r.kind.seat(r.body.pos, r.body.yaw, seat.place);
            c.fall_from = c.state.pos.y;
        }
        self.report_rides();
        self.sync_rides();
    }

    /// Tells whoever is aboard how it's doing, once a second or when it
    /// matters.
    fn report_rides(&mut self) {
        for r in self.rides.values_mut() {
            let now = RideReport { fuel: r.fuel() as f32, landed: r.body.on_ground };
            let old = r.told.unwrap_or(RideReport { fuel: -10.0, landed: !now.landed });
            if old.landed == now.landed && (old.fuel - now.fuel).abs() < 1.0 && (old.fuel == 0.0) == (now.fuel == 0.0) {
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
        for c in &mut self.clients {
            let mut moves = Vec::new();
            for (&id, r) in &self.rides {
                let aboard = c.state.ride.is_some_and(|s| s.ride == id);
                let visible = aboard || c.sent.contains(&ChunkPos::from_block(r.body.pos.floor().as_ivec3()));
                let known = c.known_entities.contains(&id);
                if visible && (!known || r.changed) {
                    c.known_entities.insert(id);
                    c.send(ServerMsg::EntitySpawn { id, kind: r.shown(), pos: r.body.pos, vel: r.body.vel });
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
