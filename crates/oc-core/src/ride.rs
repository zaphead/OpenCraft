//! Things that carry people: what they are, where people sit in them, and
//! how they move. The server moves them, a tick at a time, and shows them to
//! everyone; whoever sits in one goes where it goes.

use glam::{DVec3, IVec3};
use serde::{Deserialize, Serialize};

use crate::blocks::{LIFT_WINCH, UPDRAFT};
use crate::{cannon, lift};
use crate::inventory::CHEST;
use crate::item::ItemId;
use crate::physics::{Aabb, PARACHUTE_WIND, WINDWARD, any_solid, clip_axis};
use crate::recipe;
use crate::world::BlockAccess;

/// A place in something that carries people.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct Seat {
    pub ride: u64,
    pub place: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum RideKind {
    /// Goes up on a coal fire, and where the wind takes it.
    Balloon,
    /// Stays where it's put, and fires whoever sits at it, or their bags.
    Cannon,
    /// Somebody fired out of one, till they land or open their parachute.
    Shot,
    /// Things fired out of one. It comes down by a parachute of its own, and
    /// lies there till it's unpacked.
    Bag,
    /// The platform of a lift, on a cable under its winch (see
    /// [`crate::lift`]).
    Lift,
    /// A cannon that fires on a charge instead of powder.
    ElectricCannon,
    /// Hovers over land and water, and flies from island to island, on a
    /// charge (see [`crate::skiff`]).
    Skiff,
}

/// A part of a ride that bumps into things: half as wide, and from how high
/// up to how high.
type Hull = (f64, f64, f64);

pub struct RideDef {
    /// Its name, and that of the item it is when nobody uses it.
    pub name: &'static str,
    pub display: &'static str,
    /// Whether that item can be put down as one.
    pub placed: bool,
    /// Where people's feet are, from the middle of its underside, straight
    /// ahead being -Z.
    pub seats: &'static [DVec3],
    pub hull: &'static [Hull],
    /// Slots for things to go along, and how many of them, the first ones, are
    /// only for certain things.
    pub hold: usize,
    pub special: usize,
}

static BALLOON: RideDef = RideDef { name: "balloon", display: "Balloon", placed: true, seats: &[DVec3::new(0.0, 0.12, 0.0)], hull: &[(0.72, 0.0, 1.1), (1.7, 2.7, 6.4)], hold: 10, special: 1 };
const CANNON: RideDef = RideDef {
    name: "cannon",
    display: "Cannon",
    placed: true,
    seats: &[DVec3::new(0.0, 0.1, 1.3)],
    hull: &[(0.7, 0.0, cannon::TALL)],
    hold: cannon::CARGO + CHEST,
    special: cannon::CARGO,
};
static ELECTRIC_CANNON: RideDef = RideDef { name: "electric_cannon", display: "Electric Cannon", ..CANNON };
static SHOT: RideDef = RideDef { name: "shot", display: "Shot", placed: false, seats: &[DVec3::ZERO], hull: &[(0.3, 0.0, 1.8)], hold: 0, special: 0 };
static CARGO_BAG: RideDef = RideDef { name: "cargo_bag", display: "Cargo Bag", placed: false, seats: &[], hull: &[(0.45, 0.0, 0.95)], hold: CHEST, special: 0 };
static LIFT: RideDef = RideDef { name: "lift_platform", display: "Lift Platform", placed: true, seats: &lift::SEATS, hull: &[(1.5, 0.0, lift::FLOOR)], hold: CHEST, special: 0 };
/// The helm is towards the bow, and whoever comes along stands behind.
static SKIFF: RideDef = RideDef {
    name: "hover_skiff",
    display: "Hover Skiff",
    placed: true,
    seats: &[DVec3::new(0.0, 0.375, -0.2), DVec3::new(0.0, 0.375, 0.7)],
    hull: &[(1.3, 0.0, 1.2), (0.9, 1.2, 2.2)],
    hold: 0,
    special: 0,
};

/// The slot of a hold that feeds the fire.
pub const HOLD_FUEL: usize = 0;

/// How fast a balloon climbs with its fire lit, comes down with it out, and
/// comes down letting air out.
pub const BALLOON_CLIMB: f64 = 5.0;
const BALLOON_SINK: f64 = 1.5;
const BALLOON_DROP: f64 = 4.0;
/// How fast it can be nudged along, and what a full storm makes of it. In
/// fair weather a light air still takes it along.
const BALLOON_STEER: f64 = 2.0;
const BALLOON_WIND: f64 = 5.0;
const LIGHT_AIR: f64 = 0.5;
/// What rising air adds.
const BALLOON_LIFT: f64 = 3.0;

/// Seconds a balloon burns on something: a quarter of what a furnace would.
/// A piece of coal is good for 100 blocks of climbing.
pub fn burn_secs(item: ItemId) -> Option<f64> {
    recipe::fuel(item).map(|s| s as f64 / 4.0)
}

/// All cells from one corner to the other.
pub fn cells(lo: IVec3, hi: IVec3) -> impl Iterator<Item = IVec3> {
    (lo.y..=hi.y).flat_map(move |y| (lo.z..=hi.z).flat_map(move |z| (lo.x..=hi.x).map(move |x| IVec3::new(x, y, z))))
}

impl RideKind {
    pub const ALL: [RideKind; 7] = [RideKind::Balloon, RideKind::Cannon, RideKind::Shot, RideKind::Bag, RideKind::Lift, RideKind::ElectricCannon, RideKind::Skiff];

    pub fn def(self) -> &'static RideDef {
        match self {
            RideKind::Balloon => &BALLOON,
            RideKind::Cannon => {
                static POWDER_CANNON: RideDef = CANNON;
                &POWDER_CANNON
            }
            RideKind::Shot => &SHOT,
            RideKind::Bag => &CARGO_BAG,
            RideKind::Lift => &LIFT,
            RideKind::ElectricCannon => &ELECTRIC_CANNON,
            RideKind::Skiff => &SKIFF,
        }
    }

    /// "a balloon", or "an electric cannon".
    pub fn a(self) -> String {
        let name = self.def().display.to_lowercase();
        format!("{} {name}", if name.starts_with(['a', 'e', 'i', 'o', 'u']) { "an" } else { "a" })
    }

    /// Whether it's a cannon of either kind.
    pub fn is_cannon(self) -> bool {
        matches!(self, RideKind::Cannon | RideKind::ElectricCannon)
    }

    /// What's left of it once it's taken apart.
    pub fn item(self) -> Option<ItemId> {
        ItemId::by_name(self.def().name)
    }

    /// Whether it can be brought by command, standing by itself.
    pub fn stands_alone(self) -> bool {
        self.def().placed && self != RideKind::Lift
    }

    /// What an item puts down.
    pub fn of(item: ItemId) -> Option<RideKind> {
        Self::ALL.into_iter().find(|k| k.def().placed && k.def().name == item.def().name)
    }

    /// Whether something may go into a slot of its hold.
    pub fn takes(self, slot: usize, item: ItemId) -> bool {
        match self {
            RideKind::Balloon => slot != HOLD_FUEL || recipe::fuel(item).is_some(),
            RideKind::Cannon => cannon::takes(slot, item),
            RideKind::ElectricCannon => slot != cannon::POWDER && cannon::takes(slot, item),
            RideKind::Shot | RideKind::Bag | RideKind::Lift | RideKind::Skiff => true,
        }
    }

    /// The boxes it bumps into things with.
    pub fn boxes(self, at: DVec3) -> impl Iterator<Item = Aabb> {
        self.def().hull.iter().map(move |(r, lo, hi)| Aabb { min: at + DVec3::new(-r, *lo, -r), max: at + DVec3::new(*r, *hi, *r) })
    }

    /// A box around all of it, for aiming at.
    pub fn around(self, at: DVec3) -> (DVec3, DVec3) {
        self.boxes(at).fold((DVec3::INFINITY, DVec3::NEG_INFINITY), |(lo, hi), b| (lo.min(b.min), hi.max(b.max)))
    }

    /// What can be aimed at: its boxes, and whatever is open between them, so
    /// that looking right through it still finds it.
    pub fn target(self, at: DVec3) -> impl Iterator<Item = Aabb> {
        let hull = self.def().hull;
        let gaps = hull.windows(2).map(move |w| {
            let r = w[0].0.min(w[1].0);
            Aabb { min: at + DVec3::new(-r, w[0].2, -r), max: at + DVec3::new(r, w[1].1, r) }
        });
        // Nothing of a skiff stands as high as the people on it.
        let parts = if self == RideKind::Skiff { 1 } else { hull.len() };
        self.boxes(at).take(parts).chain(gaps)
    }

    /// The cells a wire to it may end in, first and last: at its foot, or at
    /// the top of one that hangs. Right up against it will do.
    pub fn wired_from(self, at: DVec3, hangs: bool) -> (IVec3, IVec3) {
        let (lo, hi) = self.around(at + DVec3::Y * 0.01);
        let foot = if hangs { hi.y - 0.1 } else { lo.y };
        let by = DVec3::new(0.5, 0.0, 0.5);
        ((lo - by).with_y(foot).floor().as_ivec3(), (hi + by).with_y(foot).floor().as_ivec3())
    }

    /// Whether it fits somewhere.
    pub fn fits(self, world: &impl BlockAccess, at: DVec3) -> bool {
        self.boxes(at).all(|b| !any_solid(world, &b))
    }

    /// Where it would stand, put down against a side of a block.
    pub fn spot(self, world: &impl BlockAccess, hit: IVec3, normal: IVec3) -> Option<DVec3> {
        if self == RideKind::Lift {
            // Only ever under a winch.
            let y = lift::top(hit) as f64;
            return (world.block(hit) == Some(LIFT_WINCH) && !any_solid(world, &lift::room(hit, y))).then(|| lift::place(hit, y));
        }
        if self.hangs_from(world, hit, normal) {
            let at = hit.as_dvec3() + DVec3::new(0.5, -cannon::HANGS, 0.5);
            return (self.held_up(world, at) && self.fits(world, at)).then_some(at);
        }
        let through = world.block(hit).is_some_and(|b| !b.def().solid);
        let cell = if through { hit } else { hit + normal };
        let at = cell.as_dvec3() + DVec3::new(0.5, 0.0, 0.5);
        self.fits(world, at).then_some(at)
    }

    /// Whether it would hang upside down, put against a side of a block: a
    /// cannon does under one.
    pub fn hangs_from(self, world: &impl BlockAccess, hit: IVec3, normal: IVec3) -> bool {
        self.is_cannon() && normal == IVec3::NEG_Y && world.block(hit).is_some_and(|b| b.def().solid)
    }

    /// Whether there's something over a cannon that hangs at `at`.
    pub fn held_up(self, world: &impl BlockAccess, at: DVec3) -> bool {
        let top = at + DVec3::Y * cannon::HANGS;
        any_solid(world, &Aabb { min: top - DVec3::new(0.3, 0.0, 0.3), max: top + DVec3::new(0.3, 0.1, 0.3) })
    }

    /// Where the feet of somebody in it are.
    pub fn seat(self, at: DVec3, yaw: f32, place: u8) -> DVec3 {
        let seats = self.def().seats;
        let s = seats.get(place as usize).copied().unwrap_or_default();
        let (sin, cos) = (yaw as f64).sin_cos();
        at + DVec3::new(s.x * cos + s.z * sin, s.y, s.z * cos - s.x * sin)
    }
}

/// Where a ride is and how it's going.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct RideBody {
    pub pos: DVec3,
    pub vel: DVec3,
    pub yaw: f32,
    pub on_ground: bool,
}

/// What a balloon is made to do.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct BalloonHelm {
    pub burning: bool,
    /// Letting air out.
    pub venting: bool,
    /// Which way it's nudged: no longer than 1, and level.
    pub wish: DVec3,
    /// 0 to 1.
    pub wind: f64,
}

pub(crate) fn ease(from: f64, to: f64, rate: f64, dt: f64) -> f64 {
    from + (to - from) * (1.0 - (-rate * dt).exp())
}

/// Moves a balloon by one step.
pub fn step_balloon(b: &mut RideBody, helm: &BalloonHelm, world: &impl BlockAccess, dt: f64) {
    let mut climb = match (helm.burning, helm.venting) {
        (_, true) => -BALLOON_DROP,
        (true, _) => BALLOON_CLIMB,
        _ => -BALLOON_SINK,
    };
    if !b.on_ground && world.block((b.pos + DVec3::Y).floor().as_ivec3()) == Some(UPDRAFT) {
        climb += BALLOON_LIFT;
    }
    // It stands where it stands until it's off the ground.
    let drift = if b.on_ground { DVec3::ZERO } else { WINDWARD * (LIGHT_AIR + BALLOON_WIND * helm.wind) + helm.wish * BALLOON_STEER };
    let slow = if b.on_ground { 12.0 } else { 0.7 };
    b.vel = DVec3::new(ease(b.vel.x, drift.x, slow, dt), ease(b.vel.y, climb, 0.9, dt), ease(b.vel.z, drift.z, slow, dt));
    move_ride(RideKind::Balloon, b, world, dt);
}

/// Lets a bag down by its parachute, for one step. Left alone it comes down
/// on `ring`; the wind blows it off that, and `blown` says how far already.
pub fn step_bag(b: &mut RideBody, ring: DVec3, blown: &mut DVec3, wind: f64, world: &impl BlockAccess, dt: f64) {
    let gust = WINDWARD * PARACHUTE_WIND * wind;
    *blown += gust * dt;
    let left = ((b.pos.y - ring.y) / cannon::BAG_SINK).max(0.5);
    let go = ((ring + *blown - b.pos) / left).with_y(0.0) + gust;
    b.vel = DVec3::new(ease(b.vel.x, go.x, 5.5, dt), ease(b.vel.y, -cannon::BAG_SINK, 5.5, dt), ease(b.vel.z, go.z, 5.5, dt));
    move_ride(RideKind::Bag, b, world, dt);
}

/// Goes as far as there's room to. Water holds it up like ground.
pub fn move_ride(kind: RideKind, b: &mut RideBody, world: &impl BlockAccess, dt: f64) {
    let want = b.vel * dt;
    b.on_ground = false;
    for axis in [1usize, 0, 2] {
        let mut d = want[axis];
        for part in kind.boxes(b.pos) {
            d = clip_axis(world, &part, axis, d);
        }
        b.pos[axis] += d;
        if (d - want[axis]).abs() > 1e-7 {
            b.on_ground |= axis == 1 && want.y < 0.0;
            b.vel[axis] = 0.0;
        }
    }
    let top = world.water_top(b.pos.floor().as_ivec3());
    if top > b.pos.y && b.vel.y <= 0.0 {
        // Under the surface it comes up steadily rather than at once.
        b.pos.y = (b.pos.y + 2.0 * dt).min(top);
        b.vel.y = 0.0;
        b.on_ground = true;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::BlockId;
    use crate::blocks::{AIR, STONE};

    const DT: f64 = 0.05;

    /// Ground below 0, and a stone roof from 200 up over negative x.
    struct Land;
    impl BlockAccess for Land {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(if p.y < 0 || p.y >= 200 && p.x < 0 { STONE } else { AIR })
        }
    }

    fn fly(b: &mut RideBody, helm: BalloonHelm, secs: f64) {
        for _ in 0..(secs / DT).round() as usize {
            step_balloon(b, &helm, &Land, DT);
        }
    }

    #[test]
    fn balloons_climb_on_their_fire_and_settle_without_it() {
        let mut b = RideBody { pos: DVec3::new(10.0, 0.0, 0.0), on_ground: true, ..Default::default() };
        fly(&mut b, BalloonHelm::default(), 5.0);
        assert!(b.on_ground && b.pos == DVec3::new(10.0, 0.0, 0.0), "it stays put: {}", b.pos);
        fly(&mut b, BalloonHelm { burning: true, ..Default::default() }, 21.0);
        assert!((95.0..102.0).contains(&b.pos.y), "a piece of coal took it to {}", b.pos.y);
        assert!(b.pos.x > 15.0, "and a light air along to {}", b.pos.x);
        let top = b.pos.y;
        fly(&mut b, BalloonHelm::default(), 20.0);
        assert!((top - 32.0..top - 20.0).contains(&b.pos.y), "it settles to {}", b.pos.y);
        fly(&mut b, BalloonHelm { venting: true, ..Default::default() }, 30.0);
        assert!(b.on_ground && b.pos.y.abs() < 1e-6, "and lands at {}", b.pos.y);
    }

    #[test]
    fn a_balloon_can_be_nudged_out_from_under_things_but_not_into_a_storm() {
        let mut b = RideBody { pos: DVec3::new(-9.0, 150.0, 0.0), ..Default::default() };
        let up = BalloonHelm { burning: true, wish: DVec3::NEG_X, ..Default::default() };
        fly(&mut b, up, 20.0);
        // The top of the envelope meets the roof.
        assert!((b.pos.y + 6.4 - 200.0).abs() < 1e-6 && b.pos.x < -9.0, "at {}", b.pos);
        fly(&mut b, BalloonHelm { wish: DVec3::X, ..up }, 30.0);
        assert!(b.pos.y > 210.0 && b.pos.x > 1.7, "out and up at {}", b.pos);
        let from = b.pos.x;
        fly(&mut b, BalloonHelm { wind: 1.0, ..up }, 20.0);
        assert!(b.pos.x > from + 30.0, "blown to {}", b.pos.x);
    }

    #[test]
    fn a_bag_comes_down_on_its_ring_unless_the_wind_takes_it() {
        let ring = DVec3::new(40.0, 0.0, -7.0);
        let drop = |wind| {
            let mut b = RideBody { pos: DVec3::new(24.0, 45.0, -2.0), vel: DVec3::new(20.0, -50.0, 0.0), ..Default::default() };
            let mut blown = DVec3::ZERO;
            let mut ticks = 0;
            while !b.on_ground {
                step_bag(&mut b, ring, &mut blown, wind, &Land, DT);
                ticks += 1;
            }
            (b.pos, ticks as f64 * DT)
        };
        let (at, secs) = drop(0.0);
        assert!(at.distance(ring) < 0.3 && (5.0..12.0).contains(&secs), "{at} after {secs}");
        let (at, _) = drop(1.0);
        assert!((15.0..45.0).contains(&at.distance(ring)), "a storm took it to {at}");
    }

    #[test]
    fn it_needs_room_to_stand() {
        assert_eq!(RideKind::Balloon.spot(&Land, IVec3::new(5, -1, 5), IVec3::Y), Some(DVec3::new(5.5, 0.0, 5.5)));
        assert!(!RideKind::Balloon.fits(&Land, DVec3::new(-5.5, 195.0, 0.5)), "its top would be in the roof");
        assert!(RideKind::Balloon.fits(&Land, DVec3::new(5.5, 195.0, 0.5)));
    }

    #[test]
    fn every_ride_is_an_item_that_burns_or_carries() {
        for k in RideKind::ALL {
            let d = k.def();
            assert_eq!(k.item().and_then(RideKind::of), d.placed.then_some(k));
            assert_eq!(k.item().is_none(), k == RideKind::Shot, "nobody comes in a stack");
            assert!(d.hold <= crate::inventory::HOLD_MOST && d.special <= d.hold && d.seats.len() + d.hold > 0);
        }
        let takes = |k: RideKind, slot, name| k.takes(slot, ItemId::by_name(name).unwrap());
        assert!(takes(RideKind::Balloon, HOLD_FUEL, "coal") && !takes(RideKind::Balloon, HOLD_FUEL, "dirt"));
        assert!(takes(RideKind::Cannon, cannon::POWDER, "powder") && !takes(RideKind::Cannon, cannon::POWDER, "coal"));
        assert!(takes(RideKind::Cannon, cannon::BAG, "cargo_bag") && takes(RideKind::Cannon, cannon::CARGO, "dirt"));
        assert!(takes(RideKind::ElectricCannon, cannon::BAG, "cargo_bag") && !takes(RideKind::ElectricCannon, cannon::POWDER, "powder"));
        assert_eq!(burn_secs(ItemId::by_name("coal").unwrap()), Some(20.0));
    }
}
