//! Voxel ray traversal (Amanatides & Woo).

use glam::{DVec3, IVec3};

use crate::BlockId;
use crate::world::BlockAccess;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct RayHit {
    pub block: IVec3,
    pub id: BlockId,
    /// Outward normal of the face that was hit (zero if the ray started inside).
    pub normal: IVec3,
    pub distance: f64,
}

/// Walks voxels along the ray and returns the first one accepted by `hit`.
/// Unloaded voxels stop the ray without a hit.
pub fn raycast(
    world: &impl BlockAccess,
    origin: DVec3,
    dir: DVec3,
    max_distance: f64,
    hit: impl Fn(BlockId) -> bool,
) -> Option<RayHit> {
    let len = dir.length();
    if len < 1e-12 {
        return None;
    }
    let dir = dir / len;
    let mut cell = origin.floor().as_ivec3();
    let step = IVec3::new(sign(dir.x), sign(dir.y), sign(dir.z));
    let t_delta = DVec3::new(inv_abs(dir.x), inv_abs(dir.y), inv_abs(dir.z));
    let boundary = |o: f64, c: i32, s: i32| -> f64 {
        if s > 0 { c as f64 + 1.0 - o } else { o - c as f64 }
    };
    let mut t_max = DVec3::new(
        if step.x != 0 { boundary(origin.x, cell.x, step.x) * t_delta.x } else { f64::INFINITY },
        if step.y != 0 { boundary(origin.y, cell.y, step.y) * t_delta.y } else { f64::INFINITY },
        if step.z != 0 { boundary(origin.z, cell.z, step.z) * t_delta.z } else { f64::INFINITY },
    );
    let mut normal = IVec3::ZERO;
    let mut t = 0.0;
    loop {
        let id = world.block(cell)?;
        if hit(id) {
            return Some(RayHit { block: cell, id, normal, distance: t });
        }
        if t_max.x < t_max.y && t_max.x < t_max.z {
            t = t_max.x;
            cell.x += step.x;
            t_max.x += t_delta.x;
            normal = IVec3::new(-step.x, 0, 0);
        } else if t_max.y < t_max.z {
            t = t_max.y;
            cell.y += step.y;
            t_max.y += t_delta.y;
            normal = IVec3::new(0, -step.y, 0);
        } else {
            t = t_max.z;
            cell.z += step.z;
            t_max.z += t_delta.z;
            normal = IVec3::new(0, 0, -step.z);
        }
        if t > max_distance {
            return None;
        }
    }
}

#[inline]
fn sign(v: f64) -> i32 {
    if v > 0.0 {
        1
    } else if v < 0.0 {
        -1
    } else {
        0
    }
}

#[inline]
fn inv_abs(v: f64) -> f64 {
    if v == 0.0 { f64::INFINITY } else { 1.0 / v.abs() }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;

    struct OneBlock(IVec3);
    impl BlockAccess for OneBlock {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(if p == self.0 { STONE } else { AIR })
        }
    }

    #[test]
    fn hits_block_with_correct_face() {
        let w = OneBlock(IVec3::new(5, 0, 0));
        let h = raycast(&w, DVec3::new(0.5, 0.5, 0.5), DVec3::X, 10.0, |b| !b.is_air()).unwrap();
        assert_eq!(h.block, IVec3::new(5, 0, 0));
        assert_eq!(h.normal, IVec3::new(-1, 0, 0));
        assert!((h.distance - 4.5).abs() < 1e-9);

        let w = OneBlock(IVec3::new(-3, -7, 2));
        let o = DVec3::new(-2.5, 0.2, 2.5);
        let target = DVec3::new(-2.5, -6.5, 2.5);
        let h = raycast(&w, o, target - o, 20.0, |b| !b.is_air()).unwrap();
        assert_eq!(h.block, IVec3::new(-3, -7, 2));
        assert_eq!(h.normal, IVec3::new(0, 1, 0));
    }

    #[test]
    fn respects_max_distance() {
        let w = OneBlock(IVec3::new(10, 0, 0));
        assert!(raycast(&w, DVec3::new(0.5, 0.5, 0.5), DVec3::X, 5.0, |b| !b.is_air()).is_none());
    }
}
