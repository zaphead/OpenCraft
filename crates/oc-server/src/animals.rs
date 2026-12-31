//! The animals of the islands: where herds live, what they do all day, and
//! what comes of feeding, shearing and hitting them.

use glam::{DVec3, IVec3};
use oc_core::blocks::{MARBLE, RED_ROCK, RED_SAND, SNOW, WOOL};
use oc_core::entity::{Animal, AnimalBody, step_animal};
use oc_core::item::strike;
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ColumnPos, GameMode, ItemId, ItemStack, ToolKind, UPPER_LAYER_Y, column_index};
use oc_protocol::{EntityId, EntityKind, ServerMsg};
use oc_worldgen::biome::Kind;
use oc_worldgen::noise::{hash2, splitmix64, unit};

use crate::sim::SavedAnimal;
use crate::{Server, TICK_RATE};

const SECOND: u32 = TICK_RATE;
/// Side of the squares that each may hold one herd.
const RANGE: i32 = 96;
const HERD_CHANCE: f64 = 0.6;
/// Time to grow up, between litters, and for wool to come back.
const GROWS_UP: u32 = 480 * SECOND;
const RESTS: u32 = 240 * SECOND;
const FLEECE: u32 = 200 * SECOND;
/// How long a fed animal looks for another.
const COURTS: u32 = 25 * SECOND;
/// No more are born where this many live together.
const CROWDED: usize = 16;
const WALK: f64 = 1.3;
const RUN: f64 = 4.2;
/// Reach of a hand, to the animal's middle.
const ARM: f64 = 5.0;

pub(crate) struct Beast {
    pub kind: Animal,
    pub body: AnimalBody,
    pub health: f32,
    /// Ticks until it's grown up.
    pub young: u32,
    pub rest: u32,
    pub bare: u32,
    /// Ticks left of looking for a mate, of fright, and of not being hurt.
    court: u32,
    fright: u32,
    spared: u32,
    /// Where it's going, and for how much longer it keeps at it.
    wish: DVec3,
    keep: u32,
    fall_from: f64,
    sent: DVec3,
    /// What clients see of it has changed.
    changed: bool,
}

impl Beast {
    /// Has it stand where it is for some ticks.
    #[cfg(test)]
    pub(crate) fn stay(&mut self, ticks: u32) {
        (self.wish, self.keep) = (DVec3::ZERO, ticks);
    }

    pub fn new(kind: Animal, pos: DVec3, young: bool) -> Self {
        Self {
            kind,
            body: AnimalBody { pos, ..Default::default() },
            health: kind.health(),
            young: if young { GROWS_UP } else { 0 },
            rest: 0,
            bare: 0,
            court: 0,
            fright: 0,
            spared: 0,
            wish: DVec3::ZERO,
            keep: 0,
            fall_from: pos.y,
            sent: pos,
            changed: false,
        }
    }

    pub fn load(s: SavedAnimal) -> Self {
        let [young, rest, bare] = s.waits;
        Self { health: s.health, young, rest, bare, ..Self::new(s.kind, s.pos, false) }
    }

    pub fn save(&self) -> SavedAnimal {
        SavedAnimal { kind: self.kind, pos: self.body.pos, health: self.health, waits: [self.young, self.rest, self.bare] }
    }

    fn size(&self) -> (f64, f64) {
        self.kind.size(self.young > 0)
    }

    /// Stands where a lift has it.
    pub fn ride_along(&mut self, pos: DVec3) {
        (self.body.pos, self.body.vel, self.wish) = (pos, DVec3::ZERO, DVec3::ZERO);
        self.fall_from = pos.y;
    }

    fn middle(&self) -> DVec3 {
        self.body.pos + DVec3::Y * self.size().1 * 0.5
    }

    fn shown(&self) -> EntityKind {
        EntityKind::Animal { kind: self.kind, young: self.young > 0, shorn: self.bare > 0 }
    }
}

/// What lives on an island. Some are named twice, for being more common.
fn natives(kind: Kind) -> &'static [Animal] {
    use Animal::*;
    match kind {
        Kind::Meadow | Kind::Plains => &[Cow, Sheep, Pig, Chicken],
        Kind::Wildwood => &[Fox, Fox, Pig, Chicken],
        Kind::Amberwood => &[Fox, Fox, Sheep, Cow],
        Kind::Mesa | Kind::Sands => &[Goat],
        Kind::Frostpeaks => &[Goat, Goat, Sheep],
        Kind::Hills => &[Goat, Sheep, Fox],
        Kind::Toadstool => &[Snail],
        Kind::Crystal => &[Sheep, Goat],
        Kind::Cloud => &[Sheep],
    }
}

/// Ground a herd may be found on.
fn is_pasture(b: BlockId) -> bool {
    b.is_turf() || b.is_cloud() || matches!(b, SNOW | RED_SAND | RED_ROCK | MARBLE)
}

/// Animals have more sense than to walk off a cliff.
fn safe(world: &impl BlockAccess, from: DVec3, dir: DVec3) -> bool {
    let p = (from + dir * 1.1).floor().as_ivec3();
    (-3..=1).any(|y| world.block(p + IVec3::Y * y).is_none_or(|b| b.def().solid || b.is_water()))
}

impl Server {
    /// Puts herds on land that's been seen for the first time.
    fn settle(&mut self) {
        let mut regions: Vec<(i32, i32)> = Vec::new();
        for c in &self.clients {
            if c.state.pos.y < UPPER_LAYER_Y as f64 {
                continue;
            }
            let p = c.state.pos.floor().as_ivec3();
            for z in -1..=1 {
                for x in -1..=1 {
                    let r = (p.x.div_euclid(RANGE) + x, p.z.div_euclid(RANGE) + z);
                    if !self.sim.settled.contains(&r) && !regions.contains(&r) {
                        regions.push(r);
                    }
                }
            }
        }
        for r in regions {
            let seed = splitmix64(self.meta.seed ^ 0xBEA57) ^ hash2(17, r.0, r.1);
            let column = |i: u64| {
                let h = splitmix64(seed ^ i);
                (r.0 * RANGE + (h % RANGE as u64) as i32, r.1 * RANGE + ((h >> 20) % RANGE as u64) as i32)
            };
            // Wait until all of it can be seen.
            let top = |s: &Self, (x, z): (i32, i32)| {
                let col = s.world.columns.get(&ColumnPos::from_block(x, UPPER_LAYER_Y, z))?.ready()?;
                let y = col.heights.top[column_index(x & 31, z & 31)];
                Some(IVec3::new(x, y, z))
            };
            let spots: Option<Vec<IVec3>> = (1..=14).map(|i| top(self, column(i))).collect();
            let Some(spots) = spots else { continue };
            let on_pasture = |s: &Self, p: IVec3| s.world.block(p).is_some_and(is_pasture);
            // Only settle for good once the ground itself has loaded.
            if spots.iter().any(|p| p.y >= UPPER_LAYER_Y + 32 && self.world.block(*p).is_none()) {
                continue;
            }
            self.sim.settled.insert(r);
            if unit(seed) > HERD_CHANCE {
                continue;
            }
            let Some(home) = spots.into_iter().find(|p| on_pasture(self, *p)) else { continue };
            let Some(place) = self.world.kind_at(home.x, home.z) else { continue };
            let natives = natives(place);
            let kind = natives[(seed >> 8) as usize % natives.len()];
            // Foxes and snails keep to themselves.
            let few = matches!(kind, Animal::Fox | Animal::Snail) as u64;
            for i in 0..3 - few + (seed >> 16) % (3 - few) {
                let h = splitmix64(seed ^ 0x5EED ^ i);
                let at = (home.x + (h % 9) as i32 - 4, home.z + ((h >> 10) % 9) as i32 - 4);
                if let Some(p) = top(self, at).filter(|p| on_pasture(self, *p) && (p.y - home.y).abs() <= 3) {
                    self.add_animal(kind, p.as_dvec3() + DVec3::new(0.5, 1.0, 0.5), i == 4);
                }
            }
        }
    }

    pub(crate) fn add_animal(&mut self, kind: Animal, pos: DVec3, young: bool) -> EntityId {
        let id = self.items.new_id();
        self.animals.insert(id, Beast::new(kind, pos, young));
        id
    }

    pub(crate) fn tick_animals(&mut self) {
        if self.tick.is_multiple_of(TICK_RATE as u64 * 2) {
            self.settle();
        }
        let dt = 1.0 / TICK_RATE as f64;
        let people: Vec<(DVec3, Option<ItemId>)> = self
            .clients
            .iter()
            .filter(|c| c.state.mode != GameMode::Spectator)
            .map(|c| (c.state.pos, c.inv.held().map(|s| s.item)))
            .collect();
        let courting: Vec<(EntityId, Animal, DVec3)> =
            self.animals.iter().filter(|(_, b)| b.court > 0).map(|(id, b)| (*id, b.kind, b.body.pos)).collect();
        let mut dead = Vec::new();
        let mut pairs: Vec<(EntityId, EntityId)> = Vec::new();
        let mut eggs = Vec::new();
        for (&id, b) in &mut self.animals {
            let cell = b.body.pos.floor().as_ivec3();
            // Those out of sight stand still, and those on a lift.
            if self.aloft.contains_key(&id) || self.world.block(cell).is_none() || self.world.block(cell - IVec3::Y * 2).is_none() {
                continue;
            }
            let was = b.shown();
            for t in [&mut b.young, &mut b.rest, &mut b.bare, &mut b.court, &mut b.fright, &mut b.spared, &mut b.keep] {
                *t = t.saturating_sub(1);
            }
            b.changed |= b.shown() != was;
            let pos = b.body.pos;
            let mate = (b.court > 0)
                .then(|| courting.iter().filter(|(o, k, p)| *o != id && *k == b.kind && p.distance(pos) < 9.0))
                .into_iter()
                .flatten()
                .min_by(|x, y| x.2.distance_squared(pos).total_cmp(&y.2.distance_squared(pos)));
            let lure = people.iter().find(|(p, held)| p.distance(pos) < 8.0 && held.is_some_and(|i| b.kind.eats(i)));
            let mut roll = || self.items.random();
            // Foxes slip away from anybody who comes too close without a treat.
            if b.kind == Animal::Fox
                && b.fright == 0
                && lure.is_none()
                && mate.is_none()
                && let Some((p, _)) = people.iter().find(|(p, _)| p.distance(pos) < 5.0)
            {
                b.wish = (pos - *p).with_y(0.0).normalize_or(DVec3::X) * RUN;
                (b.fright, b.keep) = (2 * SECOND, 10);
            }
            if b.fright > 0 {
                if b.keep == 0 {
                    // Mostly away, never quite straight.
                    let a = b.wish.z.atan2(b.wish.x) + (roll() - 0.5) * 1.2;
                    b.wish = DVec3::new(a.cos(), 0.0, a.sin()) * RUN;
                    b.keep = 8;
                }
            } else if let Some((other, _, p)) = mate {
                let d = (*p - pos).with_y(0.0);
                b.wish = d.normalize_or_zero() * WALK * 1.4;
                if d.length() < 1.3 {
                    b.wish = DVec3::ZERO;
                    pairs.push((id.min(*other), id.max(*other)));
                }
            } else if let Some((p, _)) = lure {
                let d = (*p - pos).with_y(0.0);
                b.wish = if d.length() > 2.0 { d.normalize() * WALK * 1.4 } else { DVec3::ZERO };
            } else if b.keep == 0 {
                if b.wish == DVec3::ZERO && roll() < 0.6 {
                    let a = roll() * std::f64::consts::TAU;
                    b.wish = DVec3::new(a.cos(), 0.0, a.sin()) * WALK;
                    b.keep = SECOND + (roll() * 3.0 * SECOND as f64) as u32;
                } else {
                    b.wish = DVec3::ZERO;
                    b.keep = 2 * SECOND + (roll() * 6.0 * SECOND as f64) as u32;
                }
            }
            let mut wish = b.wish;
            if wish != DVec3::ZERO && b.body.on_ground && !safe(&self.world, pos, wish.normalize()) {
                // Turn along the edge, whichever way is safer.
                let side = DVec3::new(-wish.z, 0.0, wish.x);
                wish = [side, -side, -wish].into_iter().find(|w| safe(&self.world, pos, w.normalize())).unwrap_or(DVec3::ZERO);
                b.wish = wish;
                b.body.vel = b.body.vel.with_y(b.body.vel.y) * DVec3::new(0.3, 1.0, 0.3);
            }
            let size = b.size();
            let flutters = b.kind.flutters();
            step_animal(&mut b.body, b.kind, size, wish * b.kind.pace(), &self.world, dt);
            // Off the edge of the islands: there's no coming back from that.
            if b.fall_from >= UPPER_LAYER_Y as f64 && b.body.pos.y < UPPER_LAYER_Y as f64 {
                dead.push(id);
                continue;
            }
            if b.body.on_ground || flutters || b.body.vel.y >= 0.0 {
                let fell = b.fall_from - b.body.pos.y;
                b.fall_from = b.body.pos.y;
                if fell > 4.0 && !flutters && b.kind != Animal::Goat {
                    b.health -= (fell - 3.0) as f32;
                }
            }
            if b.health <= 0.0 {
                dead.push(id);
            }
            if flutters && b.young == 0 && roll() < dt / 420.0 {
                eggs.push(b.body.pos);
            }
        }
        for p in eggs {
            let egg = ItemStack::new(ItemId::by_name("egg").unwrap(), 1);
            self.drop_block_item(p.floor().as_ivec3(), egg);
        }
        pairs.sort_unstable();
        pairs.dedup();
        for (a, b) in pairs {
            self.breed(a, b);
        }
        for id in dead {
            self.animal_dies(id);
        }
        self.sync_animals();
    }

    fn breed(&mut self, a: EntityId, b: EntityId) {
        let (Some(x), Some(y)) = (self.animals.get(&a), self.animals.get(&b)) else { return };
        if x.court == 0 || y.court == 0 {
            return;
        }
        let (kind, at) = (x.kind, (x.body.pos + y.body.pos) * 0.5);
        for id in [a, b] {
            let p = self.animals.get_mut(&id).unwrap();
            (p.court, p.rest) = (0, RESTS);
        }
        let near = self.animals.values().filter(|o| o.kind == kind && o.body.pos.distance(at) < 24.0).count();
        if near < CROWDED {
            self.add_animal(kind, at.with_y(at.y + 0.1), true);
        }
    }

    fn animal_dies(&mut self, id: EntityId) {
        let Some(b) = self.animals.remove(&id) else { return };
        let at = b.middle().floor().as_ivec3();
        let lost = b.fall_from >= UPPER_LAYER_Y as f64 && b.body.pos.y < UPPER_LAYER_Y as f64;
        if b.young == 0 && !lost {
            let extra = splitmix64(id ^ self.tick) % 3;
            let mut drop = |name: &str, n: f64| {
                if n >= 1.0 {
                    let item = ItemId::by_name(name).unwrap();
                    self.drop_block_item(at, ItemStack::new(item, n as u8));
                }
            };
            match b.kind {
                Animal::Cow => {
                    drop("beef", 1.0 + extra as f64);
                    drop("leather", 1.0 + (extra % 2) as f64);
                }
                Animal::Sheep => {
                    drop("mutton", 1.0 + (extra % 2) as f64);
                    drop("wool", if b.bare > 0 { 0.0 } else { 1.0 });
                }
                Animal::Pig => drop("pork", 1.0 + extra as f64),
                Animal::Chicken => drop("chicken", 1.0),
                Animal::Goat => {
                    drop("mutton", 1.0 + (extra % 2) as f64);
                    drop("leather", 1.0);
                }
                Animal::Fox => drop("leather", 1.0),
                // What it had been eating.
                Animal::Snail => drop("glowshroom", 1.0 + extra as f64),
            }
        }
        for c in &mut self.clients {
            if c.known_entities.remove(&id) {
                c.send(ServerMsg::EntityHurt { id, died: true });
                c.send(ServerMsg::EntityRemove { id, collector: None });
            }
        }
    }

    fn can_touch(&self, ci: usize, id: EntityId) -> bool {
        let c = &self.clients[ci];
        c.state.mode != GameMode::Spectator && self.animals.get(&id).is_some_and(|b| b.middle().distance(c.state.eye()) <= ARM + 1.0)
    }

    pub(crate) fn strike_animal(&mut self, ci: usize, id: EntityId) {
        if !self.can_touch(ci, id) {
            return;
        }
        self.show_swing(ci);
        let c = &mut self.clients[ci];
        let harm = strike(c.inv.held_tool());
        let from = c.state.pos;
        let mode = c.state.mode;
        let b = self.animals.get_mut(&id).unwrap();
        if b.spared > 0 {
            return;
        }
        b.health -= if mode == GameMode::Creative { 100.0 } else { harm };
        (b.spared, b.fright, b.keep, b.court) = (8, 5 * SECOND, 20, 0);
        let away = (b.body.pos - from).with_y(0.0).normalize_or(DVec3::X);
        b.wish = away * RUN;
        b.body.vel += away * 5.0 + DVec3::Y * 4.5;
        let dead = b.health <= 0.0;
        if c.inv.held_tool().is_some() {
            c.inv.damage_held(mode);
            c.inv_dirty = true;
        }
        if dead {
            self.animal_dies(id);
            return;
        }
        for c in self.clients.iter_mut().filter(|c| c.known_entities.contains(&id)) {
            c.send(ServerMsg::EntityHurt { id, died: false });
        }
    }

    /// Something falls on an animal.
    pub(crate) fn harm_animal(&mut self, id: EntityId, harm: f32) {
        let Some(b) = self.animals.get_mut(&id) else { return };
        b.health -= harm;
        b.fright = 5 * SECOND;
        if b.health <= 0.0 {
            self.animal_dies(id);
            return;
        }
        for c in self.clients.iter_mut().filter(|c| c.known_entities.contains(&id)) {
            c.send(ServerMsg::EntityHurt { id, died: false });
        }
    }

    /// Feeds or shears an animal with what's in hand.
    pub(crate) fn tend_animal(&mut self, ci: usize, id: EntityId) {
        if !self.can_touch(ci, id) {
            return;
        }
        let c = &mut self.clients[ci];
        let mode = c.state.mode;
        let Some(held) = c.inv.held() else { return };
        let b = self.animals.get_mut(&id).unwrap();
        let shears = held.item.tool().is_some_and(|t| t.kind == ToolKind::Shears);
        if shears && b.kind == Animal::Sheep && b.young == 0 && b.bare == 0 {
            b.bare = FLEECE;
            b.changed = true;
            let at = b.middle().floor().as_ivec3();
            c.inv.damage_held(mode);
            c.inv_dirty = true;
            let n = 1 + (self.items.random() * 3.0) as u8;
            self.drop_block_item(at, ItemStack::new(ItemId::for_block(WOOL).unwrap(), n));
        } else if b.kind.eats(held.item) && (b.young > 0 || b.rest == 0 && b.court == 0) {
            if b.young > 0 {
                // Well fed, it grows faster.
                b.young -= (GROWS_UP / 8).min(b.young - 1);
            } else {
                b.court = COURTS;
            }
            b.health = b.kind.health();
            c.inv.consume_held(mode);
            c.inv_dirty = true;
        }
    }

    fn sync_animals(&mut self) {
        for c in &mut self.clients {
            let mut moves = Vec::new();
            for (&id, b) in &self.animals {
                let visible = c.sees(&self.aloft, id, b.body.pos);
                let known = c.known_entities.contains(&id);
                if visible && (!known || b.changed) {
                    c.known_entities.insert(id);
                    c.send(ServerMsg::EntitySpawn { id, kind: b.shown(), pos: b.body.pos, vel: b.body.vel });
                } else if !visible && known {
                    c.known_entities.remove(&id);
                    c.send(ServerMsg::EntityRemove { id, collector: None });
                } else if visible && b.body.pos.distance_squared(b.sent) > 1e-6 {
                    moves.push((id, b.body.pos));
                }
            }
            if !moves.is_empty() {
                c.send(ServerMsg::EntityMoves(moves));
            }
        }
        for b in self.animals.values_mut() {
            b.sent = b.body.pos;
            b.changed = false;
        }
    }
}
