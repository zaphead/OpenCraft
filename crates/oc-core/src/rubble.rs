//! Loose ground in pieces. A block of dirt or sand that can't stay breaks
//! into eight half-size cubes, which tumble and pile up on a grid of half
//! blocks. A cell holds up to two of them in each of its four quarters: a
//! heap, made of one material, and the whole block again once it's full.

use glam::{DVec3, IVec3};

use crate::BlockId;
use crate::block::{HEAP_BASES, HEAP_KINDS};
use crate::blocks;

/// Pieces standing in each quarter of a cell, by x + z * 2.
pub type Heights = [u8; 4];
pub const WHOLE: Heights = [2; 4];

/// How fast things fall, in blocks per second per second.
const GRAVITY: f64 = 22.0;
/// Time to tip over an edge, and to get all the way across it.
const TIP: f64 = 0.09;
const ACROSS: f64 = 0.2;

/// What a block becomes when it breaks up.
pub fn crumbled(b: BlockId) -> BlockId {
    if b == blocks::GRASS || b.is_tilled() { blocks::DIRT } else { b.family() }
}

/// So many pieces of `base` in a cell.
pub fn heap(base: BlockId, h: Heights) -> BlockId {
    let code = h.iter().rev().fold(0, |c, n| c * 3 + *n as u16);
    match code {
        0 => blocks::AIR,
        80 => base,
        _ => {
            let kind = HEAP_BASES.iter().position(|b| *b == base).expect("only loose ground heaps up");
            BlockId((BlockId::COUNT - HEAP_BASES.len() * HEAP_KINDS + kind * HEAP_KINDS) as u16 + code - 1)
        }
    }
}

impl BlockId {
    /// The pieces in a cell, if it's a heap.
    pub fn heap_heights(self) -> Option<Heights> {
        let i = (self.0 as usize).checked_sub(BlockId::COUNT - HEAP_BASES.len() * HEAP_KINDS)?;
        let code = i % HEAP_KINDS + 1;
        Some([code % 3, code / 3 % 3, code / 9 % 3, code / 27].map(|n| n as u8))
    }

    /// The steepest step its pieces rest at, in half blocks.
    pub fn repose(self) -> i32 {
        match self.family() {
            blocks::CLAY | blocks::CRACKED_EARTH => 3,
            blocks::DIRT => 2,
            _ => 1,
        }
    }
}

/// The cell a piece at `h` (counted in half blocks) is in, and which quarter.
pub fn cell(h: IVec3) -> (IVec3, usize) {
    (h.div_euclid(IVec3::splat(2)), ((h.x & 1) + (h.z & 1) * 2) as usize)
}

/// Where the lowest piece of a quarter goes.
pub fn foot(cell: IVec3, quarter: usize) -> IVec3 {
    cell * 2 + IVec3::new(quarter as i32 & 1, 0, quarter as i32 >> 1)
}

fn hop_secs(a: IVec3, b: IVec3) -> f64 {
    let aside = (a.x, a.z) != (b.x, b.z);
    let fall = ((a.y - b.y).max(0) as f64 / GRAVITY).sqrt();
    if aside { (TIP + fall).max(ACROSS) } else { fall }
}

/// How long a piece takes along its path: the places it touches down, in
/// half blocks.
pub fn path_secs(path: &[IVec3]) -> f64 {
    path.windows(2).map(|w| hop_secs(w[0], w[1])).sum()
}

/// Where a piece is after `t` seconds: its lower corner, how far it has
/// rolled over (0 to 1), and which way.
pub fn along(path: &[IVec3], mut t: f64) -> (DVec3, f64, IVec3) {
    for w in path.windows(2) {
        let (a, b) = (w[0], w[1]);
        let secs = hop_secs(a, b);
        if t < secs {
            let side = IVec3::new(b.x - a.x, 0, b.z - a.z);
            let (k, falling) = if side == IVec3::ZERO { (0.0, t) } else { ((t / ACROSS).min(1.0), (t - TIP).max(0.0)) };
            let k = k * k * (3.0 - 2.0 * k);
            let y = (a.y as f64 - falling * falling * GRAVITY).max(b.y as f64);
            let at = DVec3::new(a.x as f64 + side.x as f64 * k, y, a.z as f64 + side.z as f64 * k);
            return (at * 0.5, k, side);
        }
        t -= secs;
    }
    (path.last().copied().unwrap_or_default().as_dvec3() * 0.5, 0.0, IVec3::ZERO)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;

    #[test]
    fn heaps_know_what_and_how_much_they_are() {
        let mut seen = 0;
        for base in HEAP_BASES {
            for code in 0..81u8 {
                let h = [code % 3, code / 3 % 3, code / 9 % 3, code / 27];
                let b = heap(base, h);
                match code {
                    0 => assert_eq!(b, AIR),
                    80 => assert_eq!(b, base),
                    _ => {
                        seen += 1;
                        assert_eq!((b.heap_heights(), b.family()), (Some(h), base));
                        assert_eq!(b.material(), base.material());
                        // Its boxes are just the pieces.
                        let volume: u32 = b.def().shape.boxes().iter().map(|(l, h)| (0..3).map(|i| (h[i] - l[i]) as u32).product::<u32>()).sum();
                        assert_eq!(volume, h.iter().map(|n| *n as u32).sum::<u32>() * 512, "{}", b.def().name);
                        assert!(b.holds_water() && !b.is_opaque() && b.def().solid);
                        assert_eq!(BlockId::by_name(b.def().name), Some(b));
                    }
                }
            }
        }
        assert_eq!(seen, HEAP_KINDS * HEAP_BASES.len());
        assert_eq!((STONE.heap_heights(), WATER.heap_heights(), AIR.heap_heights()), (None, None, None));
    }

    #[test]
    fn pieces_go_smoothly_from_start_to_rest() {
        let path = [IVec3::new(4, 9, 4), IVec3::new(5, 6, 4), IVec3::new(5, 0, 4)];
        let all = path_secs(&path);
        let mut last = along(&path, 0.0).0;
        assert_eq!(last, path[0].as_dvec3() * 0.5);
        for i in 1..=200 {
            let p = along(&path, all * i as f64 / 200.0).0;
            assert!(p.distance(last) < 0.12 && p.y <= last.y, "a jump at {i}");
            last = p;
        }
        assert!(last.distance(path[2].as_dvec3() * 0.5) < 1e-6);
    }
}
