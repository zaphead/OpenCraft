//! Things that move by themselves: dropped items and animals.

use glam::DVec3;
use serde::{Deserialize, Serialize};

use crate::ItemId;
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
        let drift = crate::world::current(world, b.pos);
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum Animal {
    Cow,
    Sheep,
    Pig,
    Chicken,
    Fox,
    Goat,
    /// As big as a barrel, and in no hurry.
    Snail,
}

impl Animal {
    pub const ALL: [Animal; 7] = [Animal::Cow, Animal::Sheep, Animal::Pig, Animal::Chicken, Animal::Fox, Animal::Goat, Animal::Snail];

    pub fn name(self) -> &'static str {
        match self {
            Animal::Cow => "cow",
            Animal::Sheep => "sheep",
            Animal::Pig => "pig",
            Animal::Chicken => "chicken",
            Animal::Fox => "fox",
            Animal::Goat => "goat",
            Animal::Snail => "snail",
        }
    }

    /// Half its width, and its height.
    pub fn size(self, young: bool) -> (f64, f64) {
        let (w, h) = match self {
            Animal::Cow => (0.45, 1.35),
            Animal::Sheep => (0.42, 1.2),
            Animal::Pig => (0.42, 0.9),
            Animal::Chicken => (0.2, 0.7),
            Animal::Fox => (0.32, 0.85),
            Animal::Goat => (0.4, 1.25),
            Animal::Snail => (0.55, 1.2),
        };
        if young { (w * 0.55, h * 0.55) } else { (w, h) }
    }

    pub fn health(self) -> f32 {
        match self {
            Animal::Cow | Animal::Pig | Animal::Goat => 10.0,
            Animal::Snail => 14.0,
            Animal::Sheep | Animal::Fox => 8.0,
            Animal::Chicken => 4.0,
        }
    }

    /// Whether it comes for this, and can be fed it.
    pub fn eats(self, item: ItemId) -> bool {
        let name = item.def().name;
        match self {
            Animal::Cow | Animal::Sheep | Animal::Goat => name == "wheat",
            Animal::Fox => matches!(name, "fruit" | "egg" | "chicken"),
            Animal::Snail => matches!(name, "toadstool" | "glowshroom" | "carrot"),
            Animal::Pig => matches!(name, "carrot" | "potato" | "fruit"),
            Animal::Chicken => name == "wheat_seeds",
        }
    }

    /// Falls slowly, beating its wings.
    pub fn flutters(self) -> bool {
        self == Animal::Chicken
    }

    /// How fast it goes about, against the others.
    pub fn pace(self) -> f64 {
        match self {
            Animal::Fox => 1.35,
            Animal::Snail => 0.3,
            _ => 1.0,
        }
    }

    /// Speed upwards when it hops onto something: goats clear two blocks.
    fn hop(self) -> f64 {
        if self == Animal::Goat { 10.9 } else { 8.4 }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct AnimalBody {
    pub pos: DVec3,
    pub vel: DVec3,
    pub on_ground: bool,
}

impl AnimalBody {
    pub fn aabb(&self, (half, height): (f64, f64)) -> Aabb {
        Aabb { min: self.pos - DVec3::new(half, 0.0, half), max: self.pos + DVec3::new(half, height, half) }
    }
}

/// Advances an animal that wants to move at `wish` (across the ground) by
/// `dt` seconds. It hops up single blocks, and swims rather than sinks.
pub fn step_animal(b: &mut AnimalBody, kind: Animal, size: (f64, f64), wish: DVec3, world: &impl BlockAccess, dt: f64) {
    if crate::physics::any_solid(world, &b.aabb(size)) {
        b.pos.y += 3.0 * dt;
        b.vel = DVec3::ZERO;
        return;
    }
    let k = 1.0 - (if b.on_ground { -12.0 * dt } else { -3.0 * dt }).exp();
    b.vel.x += (wish.x - b.vel.x) * k;
    b.vel.z += (wish.z - b.vel.z) * k;
    let wet = world.water_top((b.pos + DVec3::Y * size.1 * 0.5).floor().as_ivec3()) > b.pos.y + size.1 * 0.5;
    if wet {
        b.vel += crate::world::current(world, b.pos) * dt.min(1.0);
        b.vel.y += (2.2 - b.vel.y) * (5.0 * dt).min(1.0);
    } else {
        b.vel.y = (b.vel.y - 26.0 * dt).max(if kind.flutters() { -2.5 } else { -50.0 });
    }
    let r = move_aabb(world, b.aabb(size), b.vel * dt);
    b.pos += r.delta;
    let stood = b.on_ground;
    b.on_ground = r.hit[1] && b.vel.y <= 0.0;
    if r.hit[1] {
        b.vel.y = 0.0;
    }
    if (r.hit[0] || r.hit[2]) && wish != DVec3::ZERO && (stood || b.on_ground || wet) {
        b.vel.y = kind.hop();
        b.on_ground = false;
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

    #[test]
    fn animals_hop_up_a_block_but_not_two() {
        struct Steps;
        impl BlockAccess for Steps {
            fn block(&self, p: IVec3) -> Option<BlockId> {
                let top = if p.x >= 6 { 3 } else if p.x >= 3 { 1 } else { 0 };
                Some(if p.y < top { crate::blocks::STONE } else { crate::blocks::AIR })
            }
        }
        let size = Animal::Cow.size(false);
        let mut b = AnimalBody { pos: DVec3::new(0.5, 0.0, 0.5), ..Default::default() };
        for _ in 0..200 {
            step_animal(&mut b, Animal::Cow, size, DVec3::X * 1.5, &Steps, 0.05);
        }
        assert!((5.4..5.7).contains(&b.pos.x) && b.pos.y < 2.5, "{}", b.pos);
    }
}
