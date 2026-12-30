//! Hover skiffs at work: whoever steers one, its battery, and the docks they
//! charge on.

use glam::IVec3;
use oc_core::physics::buttons;
use oc_core::power::{TICKS_PER_HOUR, rating};
use oc_core::skiff::{SkiffHelm, docks, holds, over_ground, step_skiff};
use oc_core::world::BlockAccess;
use oc_core::{GameMode, Seat};

use crate::Server;
use crate::cannon::More;
use crate::rides::Ride;

/// How far around it, and how far down, the land has to be there for it to
/// go on.
const CLEAR: f64 = 4.0;

impl Ride {
    /// The last dock a skiff stood on.
    pub(crate) fn dock(&self) -> Option<IVec3> {
        if let More::Skiff { dock } = self.more { Some(dock) } else { None }
    }
}

impl Server {
    pub(crate) fn fly_skiff(&mut self, id: u64, r: &mut Ride, dt: f64) {
        (r.wired, r.draws) = (None, 0.0);
        // Whoever came along takes the helm once it's free, or whoever had it
        // has left the game.
        let here = |s: &Option<String>| s.as_ref().is_some_and(|name| self.clients.iter().any(|c| c.name == *name && !c.disconnected));
        if !here(&r.seats[0]) && here(&r.seats[1]) {
            r.seats.swap(0, 1);
            if let Some(c) = self.clients.iter_mut().find(|c| c.state.ride == Some(Seat { ride: id, place: 1 })) {
                c.state.ride = Some(Seat { ride: id, place: 0 });
                c.taps = 0;
                (c.teleport, c.state_changed) = (true, true);
            }
        }
        // Not into land that isn't there yet.
        let (lo, hi) = r.kind.around(r.body.pos);
        let way = r.body.vel.with_y(0.0) * 0.5;
        let there = |p: glam::DVec3| self.world.block(p.floor().as_ivec3()).is_some();
        if ![lo - CLEAR, hi + 1.0, lo + way, hi + way, lo.with_y(hi.y + 1.0), hi.with_y(lo.y - CLEAR)].into_iter().all(there) {
            return;
        }
        let was = r.lit;
        let pilot = r.seats[0].as_ref().map(|name| self.clients.iter().find(|c| c.name == *name && !c.disconnected));
        // Whoever steers it has gone for now, in mid-air: it waits there.
        if let Some(None) = pilot {
            r.body.vel = glam::DVec3::ZERO;
            r.lit = false;
            r.changed |= was;
            return;
        }
        let mut helm = SkiffHelm::default();
        let mut endless = false;
        if let Some(c) = pilot.flatten() {
            let cmd = c.last_cmd;
            endless = c.state.mode == GameMode::Creative;
            helm = SkiffHelm { on: endless || r.fire > 0.0, wish: cmd.wish(), astern: cmd.forward < 0, up: cmd.has(buttons::JUMP), down: cmd.has(buttons::SNEAK) };
        }
        r.draws = step_skiff(&mut r.body, &helm, &self.world, dt);
        if !endless {
            r.fire = (r.fire - (r.draws / TICKS_PER_HOUR) as f64).max(0.0);
        }
        r.lit = r.draws > 0.0;
        r.over = r.body.on_ground || over_ground(&self.world, r.body.pos);
        r.changed |= r.lit != was;
        if r.body.on_ground {
            self.charge_skiff(r);
        }
    }

    /// Fills a skiff from the dock it stands on.
    fn charge_skiff(&mut self, r: &mut Ride) {
        let fills = std::mem::take(&mut r.fills);
        // One that no other stands on.
        let Some(p) = docks(&self.world, r.body.pos).find(|p| !self.sim.power.docked.contains_key(p)) else { return };
        r.more = More::Skiff { dock: p };
        let power = &mut self.sim.power;
        let level = power.level_at(p);
        r.wired = Some(level as f64);
        let watts = rating("skiff_dock").map_or(0.0, |r| r.watts);
        if r.fire < holds() as f64 {
            // The grid counts it in from the tick after.
            if fills {
                r.fire = (r.fire + (watts * level / TICKS_PER_HOUR) as f64).min(holds() as f64);
            }
            power.plugs.push((p, watts));
            r.fills = true;
        }
        power.docked.insert(p, r.fire as f32 / holds());
    }
}
