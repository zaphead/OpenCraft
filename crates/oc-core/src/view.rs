use crate::ChunkPos;
use serde::{Deserialize, Serialize};

/// The set of chunks around a player that is streamed and rendered: a
/// cylinder of `horizontal` chunks radius and `vertical` chunks above and below.
#[derive(Copy, Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewDistance {
    pub horizontal: u8,
    pub vertical: u8,
}

impl Default for ViewDistance {
    fn default() -> Self {
        Self { horizontal: 12, vertical: 5 }
    }
}

impl ViewDistance {
    pub const MAX_HORIZONTAL: u8 = 48;
    pub const MAX_VERTICAL: u8 = 16;

    pub fn clamped(self) -> Self {
        Self {
            horizontal: self.horizontal.clamp(2, Self::MAX_HORIZONTAL),
            vertical: self.vertical.clamp(1, Self::MAX_VERTICAL),
        }
    }

    pub fn expanded(self, by: u8) -> Self {
        Self { horizontal: self.horizontal.saturating_add(by), vertical: self.vertical.saturating_add(by) }
    }

    #[inline]
    pub fn contains(self, center: ChunkPos, pos: ChunkPos) -> bool {
        let d = pos.0 - center.0;
        let r = self.horizontal as i32;
        d.x * d.x + d.z * d.z <= r * r && d.y.abs() <= self.vertical as i32
    }

    /// All chunk positions in view, nearest first.
    pub fn positions_by_distance(self, center: ChunkPos) -> Vec<ChunkPos> {
        let r = self.horizontal as i32;
        let v = self.vertical as i32;
        let mut out = Vec::with_capacity(((2 * r + 1) * (2 * r + 1) * (2 * v + 1)) as usize);
        for dy in -v..=v {
            for dz in -r..=r {
                for dx in -r..=r {
                    if dx * dx + dz * dz <= r * r {
                        out.push(center.offset(glam::IVec3::new(dx, dy, dz)));
                    }
                }
            }
        }
        // Weight vertical distance a little higher: players mostly look sideways.
        out.sort_by_key(|p| {
            let d = p.0 - center.0;
            d.x * d.x + d.z * d.z + 2 * d.y * d.y
        });
        out
    }
}
