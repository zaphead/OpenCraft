//! Which trees there are, and how those of older worlds look. See
//! [`crate::boughs`] for how they grow now.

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
    Fir,
    /// With snow lying on it.
    SnowFir,
    /// In autumn colours.
    Amber,
    /// By the water, with strands of leaves hanging from it.
    Willow,
    /// Long dead, and bare.
    Snag,
}

impl Tree {
    pub fn new(root: IVec3, kind: TreeKind, shape: u64) -> Self {
        let height = ((shape >> 16) % 3) as i32
            + match kind {
                TreeKind::GreatOak => 7,
                TreeKind::Pale | TreeKind::Hardwood => 8,
                TreeKind::Fruit => 3,
                TreeKind::Blossom => 4,
                TreeKind::Oak | TreeKind::Amber | TreeKind::Willow | TreeKind::Snag => 5,
                TreeKind::Fir | TreeKind::SnowFir => 8,
            };
        Self { root, height, kind, shape }
    }

    /// The colour it turns in autumn.
    pub fn autumn(&self) -> BlockId {
        [AMBER_LEAVES, GOLDEN_LEAVES, SCARLET_LEAVES, AMBER_LEAVES, GOLDEN_LEAVES][(self.shape >> 30) as usize % 5]
    }

    /// What a sapling grows into.
    pub fn from_sapling(sapling: BlockId, root: IVec3, shape: u64) -> Option<Self> {
        let kind = match sapling {
            SAPLING if shape.is_multiple_of(8) => TreeKind::GreatOak,
            SAPLING => TreeKind::Oak,
            PALE_SAPLING => TreeKind::Blossom,
            HARDWOOD_SAPLING => TreeKind::Hardwood,
            FRUIT_SAPLING => TreeKind::Fruit,
            AMBER_SAPLING => TreeKind::Amber,
            FIR_SAPLING => TreeKind::Fir,
            _ => return None,
        };
        Some(Self::new(root, kind, splitmix64(shape)))
    }
}

/// Calls `put` with each block of a tree, by its offset from the root block,
/// and whether it's wood: wood goes through leaves, leaves only into air.
pub fn grow(t: &Tree, mut put: impl FnMut(IVec3, BlockId, bool)) {
    if matches!(t.kind, TreeKind::Fir | TreeKind::SnowFir) {
        return grow_fir(t, put);
    }
    // Wood, leaves, the crown's half width and half height, and how far its
    // middle is above the top of the trunk.
    let (log, leaf, wide, tall, up) = match t.kind {
        TreeKind::Oak | TreeKind::Willow | TreeKind::Snag => (LOG, LEAVES, 2.8, 2.3, 0.0),
        TreeKind::GreatOak => (LOG, LEAVES, 4.7, 3.1, 0.6),
        TreeKind::Pale => (PALE_LOG, LEAVES, 2.2, 3.9, -1.6),
        TreeKind::Blossom => (PALE_LOG, BLOSSOM_LEAVES, 3.7, 1.9, 0.5),
        TreeKind::Hardwood => (HARDWOOD_LOG, HARDWOOD_LEAVES, 3.3, 3.6, -0.6),
        TreeKind::Fruit => (LOG, FRUIT_LEAVES, 2.6, 1.9, 0.6),
        TreeKind::Amber => {
            let leaf = t.autumn();
            // Some slim and pale, some broad.
            if (t.shape >> 27).is_multiple_of(2) { (PALE_LOG, leaf, 2.5, 3.2, -0.4) } else { (LOG, leaf, 3.2, 2.5, 0.2) }
        }
        TreeKind::Fir | TreeKind::SnowFir => unreachable!(),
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
    // Resin gathers in most of the broad amber trunks.
    let resin = t.kind == TreeKind::Amber && log == LOG && !(t.shape >> 24).is_multiple_of(4);
    for y in 1..=t.height {
        put(IVec3::Y * y, if resin && y == 2 { RESIN_LOG } else { log }, true);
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

/// Skirts of needles, each narrower than the one below, up to a point.
fn grow_fir(t: &Tree, mut put: impl FnMut(IVec3, BlockId, bool)) {
    let tip = t.height + 3;
    let low = 2 + (t.shape >> 8 & 1) as i32;
    for y in low..=tip {
        let left = (tip - y) as f64 / (tip - low) as f64;
        // Every third layer starts a new skirt.
        let r = left * 3.1 + 0.35 + if (tip - y) % 3 == 2 { 0.75 } else { 0.0 };
        for dz in -4..=4i32 {
            for dx in -4..=4i32 {
                let k = splitmix64(t.shape ^ (dx + 8) as u64 ^ (((dz + 8) as u64) << 8) ^ ((y as u64) << 16));
                let d = ((dx * dx + dz * dz) as f64).sqrt();
                if d > r - unit(k) * 0.35 {
                    continue;
                }
                let snow = t.kind == TreeKind::SnowFir && (d > r - 1.5 || y == tip) && !(k >> 20).is_multiple_of(4);
                put(IVec3::new(dx, y, dz), if snow { SNOWY_NEEDLES } else { NEEDLES }, false);
            }
        }
    }
    for y in 1..=t.height {
        put(IVec3::Y * y, HARDWOOD_LOG, true);
    }
}
