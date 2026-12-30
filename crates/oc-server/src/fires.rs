//! Torches and lanterns burn down, dim, and go out where they stand.
//!
//! Only the ones people put up while playing do: lights in ruins, and what
//! creative builders place, burn for good.

use glam::{DVec3, IVec3};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, Burn, GameMode, blocks::AIR};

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

    /// Strikes a light at `p`. False if there's nothing there to light.
    pub(crate) fn relight(&mut self, ci: usize, p: IVec3) -> bool {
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
