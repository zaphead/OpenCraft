//! Where water stands, more finely than blocks can say.
//!
//! Blocks hold water to the nearest eighth, which is what gets saved. Where
//! water has moved, both sides also know the exact height of its surface and
//! how it runs, so that a lake sinks smoothly and carries you at the level
//! you see.

use glam::{IVec2, IVec3};
use rustc_hash::FxHashMap;
use serde::{Deserialize, Serialize};

use crate::{CHUNK_MASK, CHUNK_SIZE};

/// How far a waterfall holds together before it's only mist.
pub const FALL_LENGTH: i32 = 110;

/// How far the water coming down one column gets: falls fray at the end.
pub fn fall_length(x: i32, z: i32) -> i32 {
    let h = (x.wrapping_mul(0x2F0B_4C47) ^ z.wrapping_mul(0x1B87_3593)) as u32;
    FALL_LENGTH - ((h ^ (h >> 15)).wrapping_mul(0x85EB_CA6B) >> 8) as i32 % 40
}

/// The water standing in one gap of one column of the world.
#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct Surface {
    pub x: i32,
    pub z: i32,
    /// The lowest cell of the gap: water stands on the block below it.
    pub bed: i32,
    /// Height of the surface; `bed` when it has gone dry.
    pub top: f32,
    /// Which way it runs along x and z, in sixteenths of a block a second.
    pub flow: [i8; 2],
}

impl Surface {
    pub fn is_dry(&self) -> bool {
        self.top <= self.bed as f32
    }

    /// Blocks a second along x and z.
    pub fn speed(&self) -> [f32; 2] {
        self.flow.map(|v| v as f32 / 16.0)
    }
}

type Cells = FxHashMap<u16, Vec<Surface>>;

/// Every surface that is known better than its blocks tell.
#[derive(Default)]
pub struct Surfaces {
    chunks: FxHashMap<IVec2, Cells>,
}

fn place(x: i32, z: i32) -> (IVec2, u16) {
    (IVec2::new(x.div_euclid(CHUNK_SIZE), z.div_euclid(CHUNK_SIZE)), ((z & CHUNK_MASK) * CHUNK_SIZE + (x & CHUNK_MASK)) as u16)
}

impl Surfaces {
    /// Notes a surface, or forgets it when it's dry.
    pub fn set(&mut self, s: Surface) {
        let (c, i) = place(s.x, s.z);
        let list = self.chunks.entry(c).or_default().entry(i).or_default();
        list.retain(|o| o.bed != s.bed);
        if !s.is_dry() {
            list.push(s);
        }
    }

    pub fn column(&self, x: i32, z: i32) -> &[Surface] {
        let (c, i) = place(x, z);
        self.chunks.get(&c).and_then(|c| c.get(&i)).map_or(&[], |l| l)
    }

    /// The surface over a cell, if it's under one.
    #[inline]
    pub fn over(&self, p: IVec3) -> Option<&Surface> {
        self.column(p.x, p.z).iter().find(|s| s.bed <= p.y && s.top > p.y as f32)
    }

    /// All surfaces in a column of chunks.
    pub fn in_chunk(&self, c: IVec2) -> impl Iterator<Item = &Surface> {
        self.chunks.get(&c).into_iter().flat_map(|c| c.values().flatten())
    }

    pub fn forget(&mut self, c: IVec2) {
        self.chunks.remove(&c);
    }

    pub fn forget_where(&mut self, gone: impl Fn(IVec2) -> bool) {
        self.chunks.retain(|c, _| !gone(*c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn surfaces_are_found_from_any_cell_under_them() {
        let mut s = Surfaces::default();
        let at = |bed, top| Surface { x: -3, z: 40, bed, top, flow: [16, 0] };
        s.set(at(5, 8.25));
        s.set(at(20, 20.5));
        assert_eq!(s.over(IVec3::new(-3, 8, 40)).map(|s| s.top), Some(8.25));
        assert_eq!(s.over(IVec3::new(-3, 20, 40)).map(|s| s.top), Some(20.5));
        assert!(s.over(IVec3::new(-3, 9, 40)).is_none() && s.over(IVec3::new(-2, 8, 40)).is_none());
        s.set(at(5, 5.0));
        assert!(s.over(IVec3::new(-3, 5, 40)).is_none());
        assert_eq!(s.in_chunk(IVec2::new(-1, 1)).count(), 1);
    }

    #[test]
    fn falls_fray_but_never_reach_past_their_length() {
        let l: Vec<i32> = (0..200).map(|i| fall_length(i * 7 - 300, i * 13)).collect();
        assert!(l.iter().all(|l| (FALL_LENGTH - 40..=FALL_LENGTH).contains(l)));
        assert!(l.iter().any(|v| *v != l[0]));
    }
}
