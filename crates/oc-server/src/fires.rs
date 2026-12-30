//! Torches and lanterns burn down, dim, and go out where they stand.
//!
//! Only the ones people put up while playing do: lights in ruins, and what
//! creative builders place, burn for good. But in bad air, down in the deep
//! cracks of the stony world, every flame goes out at once.

use glam::{DVec3, IVec3};
use oc_core::world::BlockAccess;
use oc_core::blocks::{AIR, BAD_AIR};
use oc_core::place::foul_air;
use oc_core::{BlockId, Burn, FACE_DIRS, GameMode};
use oc_protocol::ChatKind;

use crate::sim::Edit;
use crate::{Server, TICK_RATE};

/// How near somebody has to be for a light to burn down, in blocks.
const NEAR: f64 = 64.0;
/// The share of its time that a light spends burning low.
const LOW: u32 = 10;

/// How a light burns with so many seconds left.
fn state(light: BlockId, left: u32) -> Burn {
    match light.burn_secs() {
        _ if left == 0 => Burn::Out,
        Some(all) if left <= all / LOW => Burn::Low,
        _ => Burn::Bright,
    }
}

impl Server {
    /// Somebody put up or lit whatever is at `p`.
    pub(crate) fn note_light(&mut self, ci: usize, p: IVec3, b: BlockId) {
        let burns = self.clients[ci].state.mode == GameMode::Survival;
        match b.burn_secs().filter(|_| burns) {
            Some(secs) => self.sim.fires.insert(p, secs),
            None => self.sim.fires.remove(&p),
        };
    }

    /// Bad air fills whatever is dug open beside or below it, and puts out
    /// any flame it gets to. It's too heavy to rise.
    pub(crate) fn note_air(&mut self, edits: &[Edit]) {
        let mut changed = Vec::new();
        for e in edits {
            let now = self.world.block(e.pos);
            let into = |d: &IVec3| d.y >= 0 && self.world.block(e.pos + *d) == Some(BAD_AIR);
            if now == Some(AIR) && FACE_DIRS.iter().any(into) {
                changed.push((e.pos, BAD_AIR));
            }
            let lit = |p: &IVec3| self.world.block(*p).is_some_and(|b| b.burn().is_some_and(|b| b != Burn::Out)) && foul_air(&self.world, *p);
            let near = std::iter::once(IVec3::ZERO).chain(FACE_DIRS).map(|d| e.pos + d);
            let out: Vec<IVec3> = near.filter(lit).collect();
            for p in out {
                self.sim.fires.remove(&p);
                changed.push((p, self.world.block(p).unwrap_or(AIR).burning(Burn::Out)));
            }
        }
        self.set_blocks(&changed);
    }

    pub(crate) fn tick_fires(&mut self) {
        if !self.tick.is_multiple_of(TICK_RATE as u64) {
            return;
        }
        let near: Vec<DVec3> = self.clients.iter().filter(|c| !c.state.is_spectator()).map(|c| c.state.pos).collect();
        let world = &self.world;
        let mut changed = Vec::new();
        self.sim.fires.retain(|p, left| {
            let at = p.as_dvec3() + 0.5;
            if !near.iter().any(|n| n.distance_squared(at) < NEAR * NEAR) {
                return true;
            }
            let Some(b) = world.block(*p) else { return true };
            if b.burn().is_none_or(|b| b == Burn::Out) {
                return false;
            }
            *left = left.saturating_sub(1);
            let now = state(b, *left);
            if b.burn() != Some(now) {
                changed.push((*p, b.burning(now)));
            }
            *left > 0
        });
        self.set_blocks(&changed);
    }

    /// Strikes a light at `p`. False if there's nothing there to light, or
    /// it wouldn't burn.
    pub(crate) fn relight(&mut self, ci: usize, p: IVec3) -> bool {
        if foul_air(&self.world, p) {
            self.reply(ci, ChatKind::Info, "The air here is too bad for a fire");
            return false;
        }
        let Some(lit) = self.world.block(p).unwrap_or(AIR).relit() else { return false };
        self.set_blocks(&[(p, lit)]);
        self.note_light(ci, p, lit);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::blocks::*;

    #[test]
    fn lights_burn_low_for_their_last_tenth() {
        assert_eq!([600, 61, 60, 1, 0].map(|s| state(TORCH, s)), [Burn::Bright, Burn::Bright, Burn::Low, Burn::Low, Burn::Out]);
        assert_eq!([241, 240].map(|s| state(LANTERN, s)), [Burn::Bright, Burn::Low]);
    }
}
