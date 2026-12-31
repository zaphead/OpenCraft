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
            let shape = id.def().shape;
            let near = |d: IVec3| world.block(cell + d).unwrap_or(crate::blocks::AIR);
            if shape == crate::block::Shape::Cube || id.clad(near).is_some() {
                return Some(RayHit { block: cell, id, normal, distance: t });
            }
            // Thin shapes: only their box counts.
            let base = cell.as_dvec3();
            let boxes = shape.targets().filter_map(|(lo, hi)| ray_box(origin, dir, base + lo.as_dvec3(), base + hi.as_dvec3()));
            if let Some((tb, n)) = boxes.min_by(|a, b| a.0.total_cmp(&b.0))
                && tb <= max_distance
            {
                return Some(RayHit { block: cell, id, normal: n, distance: tb });
            }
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

/// Slab test: entry distance and outward normal of the face entered.
fn ray_box(o: DVec3, d: DVec3, lo: DVec3, hi: DVec3) -> Option<(f64, IVec3)> {
    let (mut t0, mut t1) = (0.0f64, f64::INFINITY);
    let mut n = IVec3::ZERO;
    for a in 0..3 {
        if d[a].abs() < 1e-12 {
            if o[a] < lo[a] || o[a] > hi[a] {
                return None;
            }
            continue;
        }
        let (mut near, mut far) = ((lo[a] - o[a]) / d[a], (hi[a] - o[a]) / d[a]);
        let mut face = IVec3::ZERO;
        face[a] = if d[a] > 0.0 { -1 } else { 1 };
        if near > far {
            std::mem::swap(&mut near, &mut far);
        }
        if near > t0 {
            t0 = near;
            n = face;
        }
        t1 = t1.min(far);
        if t0 > t1 {
            return None;
        }
    }
    Some((t0, n))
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

    struct TorchAt(IVec3);
    impl BlockAccess for TorchAt {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(if p == self.0 { TORCH } else if p == self.0 + IVec3::X { STONE } else { AIR })
        }
    }

    #[test]
    fn thin_shapes_are_hit_only_on_their_box() {
        let w = TorchAt(IVec3::ZERO);
        // Through the stick.
        let h = raycast(&w, DVec3::new(-3.0, 0.3, 0.5), DVec3::X, 10.0, |b| !b.is_air()).unwrap();
        assert_eq!((h.block, h.id, h.normal), (IVec3::ZERO, TORCH, IVec3::NEG_X));
        assert!((h.distance - (3.0 + 6.0 / 16.0)).abs() < 1e-9, "{}", h.distance);
        // Above the stick the ray passes through to the stone behind.
        let h = raycast(&w, DVec3::new(-3.0, 0.9, 0.5), DVec3::X, 10.0, |b| !b.is_air()).unwrap();
        assert_eq!((h.block, h.id), (IVec3::X, STONE));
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
