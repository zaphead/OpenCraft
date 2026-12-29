//! Groups of blocks that move as one: rafts and lift platforms.
//!
//! A structure keeps its own small block grid. It moves only up and down, so
//! its blocks stay lined up with the world's and collision is a matter of
//! boxes at a fractional height.

use glam::{DVec3, IVec3};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::BlockId;
use crate::physics::Aabb;

pub type StructureId = u32;

/// Most blocks one structure can hold.
pub const MAX_BLOCKS: usize = 4096;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Kind {
    /// Rides the water.
    Raft,
    /// Hangs from the old lift's cable.
    Lift,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Structure {
    pub kind: Kind,
    /// World position of local cell (0, 0, 0)'s lower corner; x and z are whole.
    pub pos: DVec3,
    /// Vertical speed, blocks per second.
    pub vel: f64,
    pub blocks: FxHashMap<IVec3, BlockId>,
}

impl Structure {
    pub fn new(kind: Kind, pos: DVec3) -> Self {
        Self { kind, pos, vel: 0.0, blocks: FxHashMap::default() }
    }

    pub fn cell_box(&self, c: IVec3) -> Aabb {
        let min = self.pos + c.as_dvec3();
        Aabb { min, max: min + DVec3::ONE }
    }

    /// Box around every block.
    pub fn bounds(&self) -> Aabb {
        let mut lo = IVec3::MAX;
        let mut hi = IVec3::MIN;
        for c in self.blocks.keys() {
            lo = lo.min(*c);
            hi = hi.max(*c);
        }
        if self.blocks.is_empty() {
            return Aabb { min: self.pos, max: self.pos };
        }
        Aabb { min: self.pos + lo.as_dvec3(), max: self.pos + (hi + IVec3::ONE).as_dvec3() }
    }

    /// Solid boxes that `area` touches.
    pub fn solids<'a>(&'a self, area: &Aabb) -> impl Iterator<Item = Aabb> + 'a {
        let area = *area;
        let lo = (area.min - self.pos).floor().as_ivec3();
        let hi = (area.max - self.pos).floor().as_ivec3();
        (lo.y..=hi.y)
            .flat_map(move |y| (lo.z..=hi.z).flat_map(move |z| (lo.x..=hi.x).map(move |x| IVec3::new(x, y, z))))
            .filter(|c| self.blocks.get(c).is_some_and(|b| b.def().solid))
            .map(|c| self.cell_box(c))
    }

    /// Total weight, in blocks of water.
    pub fn weight(&self) -> f64 {
        self.blocks.values().map(|b| b.material().weight as f64).sum()
    }

    /// How far above its lowest cell the water stands once it floats level,
    /// or `None` if it sinks. Rafts displace only the blocks they're made of.
    pub fn draft(&self) -> Option<f64> {
        let mut layers: std::collections::BTreeMap<i32, f64> = Default::default();
        for (c, b) in &self.blocks {
            if b.def().solid {
                *layers.entry(c.y).or_default() += 1.0;
            }
        }
        let mut need = self.weight();
        let base = *layers.keys().next()?;
        for (y, n) in &layers {
            if need <= *n {
                return Some((*y - base) as f64 + need / n);
            }
            need -= n;
        }
        None
    }

    /// Height of `pos.y` at which it floats on water at `level`.
    pub fn float_height(&self, level: f64) -> Option<f64> {
        let base = self.blocks.iter().filter(|(_, b)| b.def().solid).map(|(c, _)| c.y).min()?;
        Some(level - self.draft()? - base as f64)
    }

    /// The nearest block a ray hits: (distance, cell, face normal).
    pub fn raycast(&self, origin: DVec3, dir: DVec3, max: f64) -> Option<(f64, IVec3, IVec3)> {
        let local = origin - self.pos;
        let hit = crate::raycast::raycast(&Grid(self), local, dir, max, |b| b.def().selectable)?;
        Some((hit.distance, hit.block, hit.normal))
    }
}

struct Grid<'a>(&'a Structure);

impl crate::world::BlockAccess for Grid<'_> {
    fn block(&self, p: IVec3) -> Option<BlockId> {
        Some(self.0.blocks.get(&p).copied().unwrap_or(crate::blocks::AIR))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;

    fn raft(n: i32, b: BlockId) -> Structure {
        let mut s = Structure::new(Kind::Raft, DVec3::ZERO);
        for x in 0..n {
            for z in 0..n {
                s.blocks.insert(IVec3::new(x, 0, z), b);
            }
        }
        s
    }

    #[test]
    fn wood_floats_and_cargo_sinks_it_lower() {
        let mut s = raft(4, DRIFTWOOD);
        let light = s.draft().unwrap();
        assert!((light - 0.4).abs() < 1e-6, "driftwood sits at {light}");
        s.blocks.insert(IVec3::new(1, 1, 1), STONE);
        let laden = s.draft().unwrap();
        assert!(laden > light && laden < 1.0, "{laden}");
        // Sixteen blocks of driftwood have 9.6 to spare, and each stone needs
        // 1.5 even under water: six more is too many.
        for x in 0..4 {
            s.blocks.insert(IVec3::new(x, 1, 2), STONE);
            s.blocks.insert(IVec3::new(x, 1, 3), STONE);
        }
        assert_eq!(s.draft(), None);
        assert_eq!(raft(3, STONE).draft(), None);
    }

    #[test]
    fn rays_hit_blocks_at_fractional_heights() {
        let mut s = raft(3, PLANKS);
        s.pos = DVec3::new(10.0, 5.37, 10.0);
        let (d, cell, n) = s.raycast(DVec3::new(11.5, 8.37, 11.5), DVec3::NEG_Y, 6.0).unwrap();
        assert!((d - 2.0).abs() < 1e-9);
        assert_eq!((cell, n), (IVec3::new(1, 0, 1), IVec3::Y));
    }
}
