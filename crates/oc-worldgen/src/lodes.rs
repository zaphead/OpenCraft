//! Lodes: ore in one big lump, in rock it has stained for some way round.
//! The stain is what you see from a distance, and it's always the ore's own.

use glam::{DVec2, DVec3, IVec3};
use oc_core::BlockId;
use oc_core::blocks::*;

use crate::hash3;
use crate::noise::unit;

/// How far the stain reaches, against the ore itself.
const STAIN: f64 = 1.75;

#[derive(Clone, Copy, Debug)]
pub struct Lode {
    pub at: DVec3,
    /// How far the ore reaches each way from its middle.
    pub size: DVec3,
    pub ore: BlockId,
    pub stain: BlockId,
    /// How much of the lump is ore, 0..1.
    pub rich: f64,
    /// How many times further than elsewhere the stain runs down.
    pub runs: f64,
}

impl Lode {
    pub fn iron(at: DVec3, size: DVec3, rich: f64) -> Self {
        Self { at, size, ore: IRON_ORE, stain: RUSTY_ROCK, rich, runs: 1.0 }
    }

    pub fn copper(at: DVec3, size: DVec3) -> Self {
        Self { at, size, ore: COPPER_ORE, stain: GREEN_ROCK, rich: 0.6, runs: 3.4 }
    }

    /// The box all of it lies in.
    pub fn bounds(&self) -> (DVec3, DVec3) {
        let r = self.size * STAIN;
        (self.at - r * DVec3::new(1.0, self.runs, 1.0), self.at + r)
    }

    pub fn meets(&self, lo: DVec3, hi: DVec3) -> bool {
        let (a, b) = self.bounds();
        a.cmple(hi).all() && b.cmpge(lo).all()
    }

    pub fn is_over(&self, lo: DVec2, hi: DVec2) -> bool {
        self.meets(DVec3::new(lo.x, self.at.y, lo.y), DVec3::new(hi.x, self.at.y, hi.y))
    }

    /// What it makes of the rock at a block, if anything.
    pub fn turn(&self, seed: u64, p: IVec3) -> Option<BlockId> {
        let mut q = (p.as_dvec3() + 0.5 - self.at) / self.size;
        if q.x.abs() > STAIN || q.z.abs() > STAIN || q.y > STAIN {
            return None;
        }
        let round = q.length_squared();
        if round > 1.0 && q.y < 0.0 {
            q.y /= self.runs;
        }
        let d = if round > 1.0 { q.length() } else { round.sqrt() };
        if d >= STAIN {
            return None;
        }
        let h = hash3(seed ^ 0x10DE, p.x, p.y, p.z);
        // Streaks run straight down, so every block below one is alike.
        let streak = if self.runs > 1.0 { unit(hash3(seed ^ 0x57EA, p.x, 0, p.z)) } else { unit(h >> 7 ^ h << 57) };
        if d < 1.0 && unit(h) < self.rich {
            return Some(self.ore);
        }
        // It frays towards its edge.
        (d < 1.15 || streak < 1.15 - (d - 1.15) / (STAIN - 1.15)).then_some(self.stain)
    }
}

/// What the lodes round about make of the rock at a block.
pub fn turn(lodes: &[Lode], seed: u64, p: IVec3) -> Option<BlockId> {
    lodes.iter().find_map(|l| l.turn(seed, p))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn count(l: &Lode, b: BlockId) -> usize {
        let (lo, hi) = l.bounds();
        let (lo, hi) = (lo.floor().as_ivec3(), hi.ceil().as_ivec3());
        (lo.y..=hi.y).flat_map(|y| (lo.z..=hi.z).flat_map(move |z| (lo.x..=hi.x).map(move |x| IVec3::new(x, y, z)))).filter(|p| l.turn(7, *p) == Some(b)).count()
    }

    #[test]
    fn ore_lies_inside_its_stain() {
        let l = Lode::iron(DVec3::new(0.3, 9.0, -4.0), DVec3::new(4.0, 3.0, 4.0), 0.6);
        let (ore, stain) = (count(&l, IRON_ORE), count(&l, RUSTY_ROCK));
        assert!((80..150).contains(&ore) && stain > ore * 2, "{ore} ore in {stain}");
        // Copper runs down the cliff it's in, and not up.
        let c = Lode::copper(DVec3::ZERO, DVec3::splat(3.0));
        let green = |y: i32| (-6..6).filter(|x| c.turn(7, IVec3::new(*x, y, 0)) == Some(GREEN_ROCK)).count();
        assert!(green(-12) > 0 && green(12) == 0 && count(&c, COPPER_ORE) > 40);
    }
}
