//! Physics for dropped items, shared so clients could simulate them the
//! same way the server does.

use glam::DVec3;

use crate::physics::{Aabb, move_aabb};
use crate::world::BlockAccess;

/// Half the edge of a dropped item's collision box.
pub const ITEM_HALF: f64 = 0.125;
const GRAVITY: f64 = 20.0;
const TERMINAL: f64 = 40.0;
/// Velocity kept per second while airborne / sliding on the ground.
const AIR_DRAG: f64 = 0.6;
const GROUND_FRICTION: f64 = 0.0005;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct ItemBody {
    /// Centre-bottom of the box.
    pub pos: DVec3,
    pub vel: DVec3,
    pub on_ground: bool,
}

impl ItemBody {
    pub fn aabb(&self) -> Aabb {
        let h = ITEM_HALF;
        Aabb { min: self.pos - DVec3::new(h, 0.0, h), max: self.pos + DVec3::new(h, 2.0 * h, h) }
    }

    /// Whether the body will move this step (resting items cost nothing).
    pub fn is_resting(&self) -> bool {
        self.on_ground && self.vel.length_squared() < 1e-6
    }
}

/// Advances a dropped item by `dt` seconds.
pub fn step_item(b: &mut ItemBody, world: &impl BlockAccess, dt: f64) {
    // Buried by a placed block: float up out of it.
    if crate::physics::any_solid(world, &b.aabb()) {
        b.pos.y += 4.0 * dt;
        b.vel = DVec3::ZERO;
        b.on_ground = false;
        return;
    }
    // Things sink slowly, and moving water takes them along.
    if world.water_top(b.pos.floor().as_ivec3()) > b.pos.y {
        let drift = world.current(b.pos);
        b.vel += drift * (2.0 * dt).min(1.0);
        b.vel *= 0.04f64.powf(dt);
        b.vel.y += GRAVITY * 0.85 * dt;
    }
    b.vel.y = (b.vel.y - GRAVITY * dt).max(-TERMINAL);
    let keep = if b.on_ground { GROUND_FRICTION } else { AIR_DRAG };
    let k = keep.powf(dt);
    b.vel.x *= k;
    b.vel.z *= k;
    let res = move_aabb(world, b.aabb(), b.vel * dt);
    b.pos += res.delta;
    for axis in 0..3 {
        if res.hit[axis] {
            b.vel[axis] = 0.0;
        }
    }
    b.on_ground = res.hit[1] && res.delta.y > b.vel.y * dt - 1e-9 && b.vel.y <= 0.0;
    if b.on_ground && b.vel.length_squared() < 1e-4 {
        b.vel = DVec3::ZERO;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BlockId;
    use glam::IVec3;

    struct Floor;
    impl BlockAccess for Floor {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(if p.y < 0 { crate::blocks::STONE } else { crate::blocks::AIR })
        }
    }

    #[test]
    fn falls_lands_and_comes_to_rest() {
        let mut b = ItemBody { pos: DVec3::new(0.5, 3.0, 0.5), vel: DVec3::new(2.0, 3.0, 0.0), on_ground: false };
        for _ in 0..200 {
            step_item(&mut b, &Floor, 0.05);
        }
        assert!(b.on_ground);
        assert!(b.pos.y.abs() < 1e-6, "{}", b.pos.y);
        assert!(b.is_resting());
        assert!(b.pos.x > 0.6 && b.pos.x < 3.0, "slid {}", b.pos.x);
    }

    #[test]
    fn buried_items_rise() {
        let mut b = ItemBody { pos: DVec3::new(0.5, -0.5, 0.5), ..Default::default() };
        for _ in 0..20 {
            step_item(&mut b, &Floor, 0.05);
        }
        assert!(b.pos.y >= 0.0);
    }
}
