//! Trees, as they stand in new islands and as saplings grow into them.

use glam::IVec3;
use oc_core::BlockId;
use oc_core::blocks::*;

use crate::noise::{splitmix64, unit};

/// Highest a tree reaches above its root.
pub const TREE_MAX_EXTRA: i32 = 15;
/// Furthest a tree reaches sideways.
pub const TREE_REACH: i32 = 6;

#[derive(Clone, Copy, Debug)]
pub struct Tree {
    /// The block it stands on.
    pub root: IVec3,
    pub height: i32,
    pub kind: TreeKind,
    pub shape: u64,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum TreeKind {
    Oak,
    /// An old one, standing alone.
    GreatOak,
    Pale,
    Blossom,
    Hardwood,
    Fruit,
}

impl Tree {
    pub fn new(root: IVec3, kind: TreeKind, shape: u64) -> Self {
        let height = ((shape >> 16) % 3) as i32
            + match kind {
                TreeKind::GreatOak => 7,
                TreeKind::Pale | TreeKind::Hardwood => 8,
                TreeKind::Fruit => 3,
                TreeKind::Blossom => 4,
                TreeKind::Oak => 5,
            };
        Self { root, height, kind, shape }
    }

    /// What a sapling grows into.
    pub fn from_sapling(sapling: BlockId, root: IVec3, shape: u64) -> Option<Self> {
        let kind = match sapling {
            SAPLING if shape.is_multiple_of(8) => TreeKind::GreatOak,
            SAPLING => TreeKind::Oak,
            PALE_SAPLING => TreeKind::Blossom,
            HARDWOOD_SAPLING => TreeKind::Hardwood,
            FRUIT_SAPLING => TreeKind::Fruit,
            _ => return None,
        };
        Some(Self::new(root, kind, splitmix64(shape)))
    }
}

/// Calls `put` with each block of a tree, by its offset from the root block,
/// and whether it's wood: wood goes through leaves, leaves only into air.
pub fn grow(t: &Tree, mut put: impl FnMut(IVec3, BlockId, bool)) {
    // Wood, leaves, the crown's half width and half height, and how far its
    // middle is above the top of the trunk.
    let (log, leaf, wide, tall, up) = match t.kind {
        TreeKind::Oak => (LOG, LEAVES, 2.8, 2.3, 0.0),
        TreeKind::GreatOak => (LOG, LEAVES, 4.7, 3.1, 0.6),
        TreeKind::Pale => (PALE_LOG, LEAVES, 2.2, 3.9, -1.6),
        TreeKind::Blossom => (PALE_LOG, BLOSSOM_LEAVES, 3.7, 1.9, 0.5),
        TreeKind::Hardwood => (HARDWOOD_LOG, HARDWOOD_LEAVES, 3.3, 3.6, -0.6),
        TreeKind::Fruit => (LOG, FRUIT_LEAVES, 2.6, 1.9, 0.6),
    };
    let middle = t.height as f64 + up;
    let r = wide as i32 + 1;
    for dy in (middle - tall) as i32..=(middle + tall).ceil() as i32 {
        for dz in -r..=r {
            for dx in -r..=r {
                let k = splitmix64(t.shape ^ (dx + 8) as u64 ^ (((dz + 8) as u64) << 8) ^ ((dy as u64) << 16));
                let flat = (dx * dx + dz * dz) as f64 / (wide * wide);
                let rise = dy as f64 - middle;
                // Crowns are flatter underneath.
                let high = (rise / if rise < 0.0 { tall * 0.75 } else { tall }).powi(2);
                if flat + high > 1.05 - unit(k) * 0.32 {
                    continue;
                }
                // Not every leaf of a fruit tree bears.
                let b = if leaf == FRUIT_LEAVES && !k.is_multiple_of(4) { LEAVES } else { leaf };
                put(IVec3::new(dx, dy, dz), b, false);
            }
        }
    }
    for y in 1..=t.height {
        put(IVec3::Y * y, log, true);
    }
    // Boughs, and roots showing at the foot.
    if t.kind == TreeKind::GreatOak {
        for (i, d) in [IVec3::X, IVec3::Z, IVec3::NEG_X, IVec3::NEG_Z].into_iter().enumerate() {
            let k = splitmix64(t.shape ^ 0xB0 ^ i as u64);
            if k.is_multiple_of(4) {
                continue;
            }
            let y = t.height - 2 + (k >> 8 & 0xFFFF) as i32 % 2;
            for out in 1..=3 {
                put(d * out + IVec3::Y * (y + (out - 1) / 2), log, true);
            }
            if !(k >> 12).is_multiple_of(3) {
                put(d + IVec3::Y, log, true);
            }
        }
    }
}
