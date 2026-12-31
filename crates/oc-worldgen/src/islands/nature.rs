//! What a saved piece of land has to remember of the generator that made it.
//!
//! Blocks alone aren't all of it: where springs well up and how fast rivers
//! run is worked out from the islands' shapes. Once the generator changes
//! those shapes are gone, so it's written down while they're still known.

use glam::{DVec2, IVec2, IVec3};
use oc_core::water::FALL_LENGTH;
use oc_core::{CHUNK_AREA, CHUNK_SIZE, ChunkPos, ColumnPos};
use serde::{Deserialize, Serialize};

use super::{Isle, Islands, middle};
use crate::giants::GIANT_REACH;

/// How far out from an island's edge there may still be something of it.
const OVERHANG: f64 = GIANT_REACH as f64 + 10.0;

/// Columns of chunks with any part this near to a point.
pub fn columns_within(center: DVec2, reach: f64) -> impl Iterator<Item = IVec2> {
    let size = CHUNK_SIZE as f64;
    let lo = ((center - reach) / size).floor().as_ivec2();
    let hi = ((center + reach) / size).floor().as_ivec2();
    (lo.y..=hi.y).flat_map(move |z| (lo.x..=hi.x).map(move |x| IVec2::new(x, z))).filter(move |c| {
        let corner = c.as_dvec2() * size;
        center.distance(center.clamp(corner, corner + size)) <= reach
    })
}

/// A column of chunks among the islands, beyond its blocks.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Nature {
    /// The islands with something in it.
    pub isles: Vec<u64>,
    /// Which of them each cell belongs to, counted from 1; 0 is open sky.
    pub owner: Vec<u8>,
    /// Lake surfaces, as `Islands::lakes_in` gives them.
    pub lakes: Vec<(IVec2, f32)>,
    /// As `Islands::rivers_in` gives them.
    pub rivers: Vec<(IVec3, [f32; 2])>,
    /// Where water wells up, and what `Islands::spring` says of it.
    pub springs: Vec<(IVec2, (f32, f32, f32))>,
}

impl Isle {
    /// How far from its middle anything of it may be, or change what's
    /// generated there.
    pub fn reach(&self) -> f64 {
        self.radius * 1.36 + 20.0
    }
}

impl Islands {
    /// What there is to know of a column besides its blocks.
    pub fn nature(&self, at: IVec2) -> Nature {
        let col = self.column(at);
        if col.isles.is_empty() {
            return Nature::default();
        }
        let o = at * CHUNK_SIZE;
        let mut owner = vec![0; CHUNK_AREA];
        let mut springs = Vec::new();
        for (i, own) in owner.iter_mut().enumerate() {
            let l = IVec2::new(i as i32 % CHUNK_SIZE, i as i32 / CHUNK_SIZE);
            let p = middle(o.x + l.x, o.y + l.y);
            // Vines, falls and branches hang out over the edge, and rising
            // air stands beside it.
            let beside = || {
                let off = |i: &Isle| {
                    if let Some(torn) = &i.torn {
                        return -self.shore(i, torn, p);
                    }
                    let q = p - i.center;
                    q.length() - self.rim(i, q.y.atan2(q.x))
                };
                let near = col.isles.iter().enumerate().map(|(n, i)| (n, off(i))).min_by(|a, b| a.1.total_cmp(&b.1));
                let windy = || col.drafts.iter().any(|d| p.distance(d.center) < super::DRAFT_RADIUS);
                near.filter(|(_, off)| *off < OVERHANG || windy()).map(|(n, _)| n)
            };
            let isle = match col.ground.is_empty() {
                false => col.at(l.x, l.y).map(|g| g.isle as usize),
                true => None,
            };
            *own = isle.or_else(beside).map_or(0, |n| n as u8 + 1);
            let c = o + l;
            if let Some((rate, head, ease)) = col.isles.iter().find_map(|i| i.spring_at(c.x, c.y)) {
                springs.push((c, (rate as f32, head as f32, ease as f32)));
            }
        }
        Nature { isles: col.isles.iter().map(|i| i.id).collect(), owner, lakes: self.lakes_in(at), rivers: self.rivers_in(at), springs }
    }

    /// The chunks, by height, that may have anything in them.
    pub fn span(&self, at: IVec2) -> Option<(i32, i32)> {
        let col = self.column(at);
        let winds = col.drafts.iter().map(|d| (d.low, d.high));
        let land = (!col.isles.is_empty()).then(|| {
            let foot = col.isles.iter().map(|i| i.base - 40 - i.hang - if i.rivers.is_empty() { 0 } else { FALL_LENGTH + 20 }).min().unwrap();
            (foot.min(col.low), self.column_max_y(ColumnPos(at, 1)))
        });
        let (low, high) = winds.chain(land).reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)))?;
        let chunk = |y: i32| ChunkPos::from_block(IVec3::new(0, y, 0)).0.y;
        Some((chunk(low), chunk(high)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Generator;
    use crate::islands::Terrain;
    use oc_core::blocks::AIR;
    use oc_core::{BlockStorage, CHUNK_VOLUME};
    use rustc_hash::FxHashSet;

    #[test]
    fn nothing_lies_outside_a_columns_span_or_an_islands_reach() {
        nothing_lies_outside(&Generator::new(7), 600.0);
        nothing_lies_outside(&Generator::around(7, Terrain::Torn, FxHashSet::default()), 120.0);
    }

    fn nothing_lies_outside(g: &Generator, far: f64) {
        let w = g.islands();
        for isle in w.isles_in(DVec2::splat(-120.0), DVec2::splat(far)) {
            let mine: FxHashSet<IVec2> = columns_within(isle.center, isle.reach()).collect();
            // A few on either side of its limit are enough.
            for c in columns_within(isle.center, isle.reach() + 40.0).filter(|c| (c.x + c.y * 3) % 5 == 0) {
                let found = w.column(c).isles.iter().any(|i| i.id == isle.id);
                assert!(!found || mine.contains(&c), "{c} is reached by an island at {}", isle.center);
                let (lo, hi) = w.span(c).unwrap_or((40, 39));
                for y in (17..=50).filter(|y| !(lo..=hi).contains(y)) {
                    assert_eq!(g.generate(ChunkPos::new(c.x, y, c.y)), BlockStorage::Uniform(AIR), "{c} at {y}, not {lo}..={hi}");
                }
            }
        }
    }

    #[test]
    fn taken_ground_stays_empty_and_the_rest_is_as_it_was() {
        let plain = Generator::new(7);
        let home = plain.islands().isles_in(DVec2::ZERO, DVec2::ZERO).into_iter().find(|i| i.home).unwrap();
        let taken: FxHashSet<IVec2> = columns_within(home.center, home.reach()).collect();
        let g = Generator::around(7, Terrain::Cells, taken.clone());
        assert!(!g.islands().has_home() && plain.islands().has_home());
        for c in &taken {
            assert!(g.islands().span(*c).is_none(), "something at {c}");
            assert_eq!(g.islands().nature(*c), Nature::default());
            assert_eq!(g.generate(ChunkPos::new(c.x, 31, c.y)), BlockStorage::Uniform(AIR));
        }
        // An island well clear of home is still there, block for block.
        let far = plain.islands().isles_in(DVec2::splat(500.0), DVec2::splat(900.0)).into_iter().find(|i| i.great).unwrap();
        let p = ChunkPos::from_block(IVec3::new(far.center.x as i32, far.base - 10, far.center.y as i32));
        assert_eq!(g.generate(p), plain.generate(p));
    }

    #[test]
    fn every_block_among_the_islands_has_an_owner() {
        everything_has_an_owner(&Generator::new(7));
        everything_has_an_owner(&Generator::around(7, Terrain::Torn, FxHashSet::default()));
    }

    fn everything_has_an_owner(g: &Generator) {
        for c in columns_within(DVec2::ZERO, 330.0).filter(|c| (c.x * 5 + c.y) % 7 == 0) {
            let n = g.islands().nature(c);
            let Some((lo, hi)) = g.islands().span(c) else { continue };
            for y in lo..=hi {
                let b = g.generate(ChunkPos::new(c.x, y, c.y));
                let lost = (0..CHUNK_VOLUME).filter(|i| b.get(*i) != AIR && !n.owner.is_empty() && n.owner[i % CHUNK_AREA] == 0);
                assert!(lost.count() == 0, "blocks of nobody's at {c}, {y}");
            }
        }
    }
}
