//! Dropped items: simulation, merging, pickup, despawn, and per-client
//! visibility.

use glam::{DVec3, IVec3};
use oc_core::entity::{ITEM_HALF, ItemBody, step_item};
use oc_core::physics::Aabb;
use oc_core::world::BlockAccess;
use oc_core::{GameMode, ItemStack};
use oc_protocol::{EntityId, EntityKind, PlayerId, ServerMsg};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::storage::{SavedItem, SavedStack};
use crate::{Server, TICK_RATE};

/// Items vanish after five minutes.
const DESPAWN_TICKS: u32 = 5 * 60 * TICK_RATE;
/// Delay before a broken block's drop can be collected.
const BREAK_PICKUP_DELAY: u32 = TICK_RATE / 4;
/// Delay before the thrower can collect a thrown item.
const THROW_PICKUP_DELAY: u32 = 2 * TICK_RATE;
/// How far beyond the player's box items are collected.
const PICKUP_REACH: DVec3 = DVec3::new(1.0, 0.5, 1.0);
/// Same-item stacks closer than this merge.
const MERGE_RADIUS: f64 = 0.75;
/// Cap on simulated items, so an item farm can't stall the tick.
const MAX_ITEMS: usize = 4096;

pub(crate) struct ItemEntity {
    pub body: ItemBody,
    pub stack: ItemStack,
    pub age: u32,
    pub pickup_delay: u32,
    /// Position last broadcast.
    pub sent_pos: DVec3,
    /// Stack size changed since clients last heard about it.
    pub stack_changed: bool,
}

#[derive(Default)]
pub(crate) struct Items {
    pub map: FxHashMap<EntityId, ItemEntity>,
    next_id: EntityId,
    /// Removed this tick, with who collected them.
    removed: Vec<(EntityId, Option<PlayerId>)>,
    rng: u64,
}

impl Items {
    pub fn new_id(&mut self) -> EntityId {
        self.next_id += 1;
        self.next_id
    }

    pub fn random(&mut self) -> f64 {
        self.rng = self.rng.wrapping_add(1);
        (oc_worldgen::noise::splitmix64(self.rng) >> 11) as f64 / (1u64 << 53) as f64
    }

    fn insert(&mut self, body: ItemBody, stack: ItemStack, pickup_delay: u32, age: u32) -> EntityId {
        if self.map.len() >= MAX_ITEMS {
            // Drop the oldest item to make room.
            if let Some((&oldest, _)) = self.map.iter().max_by_key(|(_, e)| e.age) {
                self.map.remove(&oldest);
                self.removed.push((oldest, None));
            }
        }
        let id = self.new_id();
        self.map.insert(id, ItemEntity { body, stack, age, pickup_delay, sent_pos: body.pos, stack_changed: false });
        id
    }

    /// Loads items saved with the world.
    pub fn load(saved: &[SavedItem]) -> Self {
        let mut items = Items::default();
        for s in saved {
            if let Some(stack) = s.stack.load() {
                let body = ItemBody { pos: DVec3::from_array(s.pos), ..Default::default() };
                let ticks = |secs: f32| (secs.clamp(0.0, 3600.0) * TICK_RATE as f32) as u32;
                items.insert(body, stack, ticks(s.pickup_delay), ticks(s.age));
            }
        }
        items
    }

    pub fn save(&self) -> Vec<SavedItem> {
        self.map
            .values()
            .map(|e| SavedItem {
                pos: e.body.pos.to_array(),
                stack: SavedStack::from(e.stack),
                age: e.age as f32 / TICK_RATE as f32,
                pickup_delay: e.pickup_delay as f32 / TICK_RATE as f32,
            })
            .collect()
    }
}

/// Whether a block next to `cell` changed this tick (resting items must
/// re-check their support).
fn world_changed_near(dirty: &FxHashSet<IVec3>, cell: IVec3) -> bool {
    !dirty.is_empty()
        && [IVec3::ZERO, IVec3::NEG_Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z]
            .iter()
            .any(|d| dirty.contains(&(cell + *d)))
}

impl Server {
    /// Drops a broken block's item at the block, popping out a little.
    pub(crate) fn drop_block_item(&mut self, pos: IVec3, stack: ItemStack) {
        let items = &mut self.items;
        let jitter = |items: &mut Items| (items.random() - 0.5) * 0.5;
        let p = pos.as_dvec3() + DVec3::new(0.5 + jitter(items) * 0.5, 0.25, 0.5 + jitter(items) * 0.5);
        let vel = DVec3::new(jitter(items) * 2.0, 3.0 + items.random(), jitter(items) * 2.0);
        items.insert(ItemBody { pos: p, vel, on_ground: false }, stack, BREAK_PICKUP_DELAY, 0);
    }

    /// Throws items from a player's eye in the direction they're looking.
    pub(crate) fn throw_items(&mut self, ci: usize, stacks: Vec<ItemStack>) {
        let c = &self.clients[ci];
        let (yaw, pitch) = (c.yaw as f64, c.pitch as f64);
        let dir = DVec3::new(-yaw.sin() * pitch.cos(), pitch.sin(), -yaw.cos() * pitch.cos());
        let eye = c.state.eye() - DVec3::Y * 0.3;
        let vel0 = c.state.vel;
        for stack in stacks {
            let spread = DVec3::new(self.items.random() - 0.5, self.items.random() * 0.5, self.items.random() - 0.5);
            let vel = vel0 + dir * 6.0 + DVec3::Y * 1.5 + spread * 0.6;
            let body = ItemBody { pos: eye + dir * 0.3 - DVec3::Y * ITEM_HALF, vel, on_ground: false };
            self.items.insert(body, stack, THROW_PICKUP_DELAY, 0);
        }
    }

    pub(crate) fn tick_items(&mut self) {
        let dt = 1.0 / TICK_RATE as f64;
        let mut expired = Vec::new();
        for (&id, e) in &mut self.items.map {
            e.age += 1;
            e.pickup_delay = e.pickup_delay.saturating_sub(1);
            if e.age >= DESPAWN_TICKS {
                expired.push(id);
                continue;
            }
            if self.aloft.contains_key(&id) {
                continue;
            }
            // Freeze in unloaded space rather than fall through it.
            let cell = e.body.pos.floor().as_ivec3();
            if self.world.block(cell).is_none() || self.world.block(cell - IVec3::Y).is_none() {
                continue;
            }
            if !e.body.is_resting() || world_changed_near(&self.dirty_cells, cell) {
                e.body.on_ground = false;
                step_item(&mut e.body, &self.world, dt);
            }
        }
        for id in expired {
            self.items.map.remove(&id);
            self.items.removed.push((id, None));
        }
        if self.tick.is_multiple_of(5) {
            self.merge_items();
        }
        self.collect_items();
        self.dirty_cells.clear();
    }

    fn merge_items(&mut self) {
        let mut grid: FxHashMap<IVec3, Vec<EntityId>> = FxHashMap::default();
        for (&id, e) in &self.items.map {
            if e.stack.count < e.stack.max_stack() {
                grid.entry(e.body.pos.floor().as_ivec3()).or_default().push(id);
            }
        }
        let mut ids: Vec<EntityId> = grid.values().flatten().copied().collect();
        ids.sort_unstable(); // older ids absorb newer ones, deterministically
        let mut gone: FxHashSet<EntityId> = FxHashSet::default();
        for id in ids {
            if gone.contains(&id) {
                continue;
            }
            let Some(e) = self.items.map.get(&id) else { continue };
            let (pos, stack) = (e.body.pos, e.stack);
            let cell = pos.floor().as_ivec3();
            let mut neighbours: Vec<EntityId> = Vec::new();
            for dz in -1..=1 {
                for dy in -1..=1 {
                    for dx in -1..=1 {
                        if let Some(list) = grid.get(&(cell + IVec3::new(dx, dy, dz))) {
                            neighbours.extend(list.iter().copied().filter(|&o| o > id && !gone.contains(&o)));
                        }
                    }
                }
            }
            neighbours.sort_unstable();
            for other in neighbours {
                let target = self.items.map[&id].stack;
                if target.room() == 0 {
                    break;
                }
                let o = &self.items.map[&other];
                if !o.stack.stacks_with(&stack) || o.body.pos.distance(pos) > MERGE_RADIUS {
                    continue;
                }
                let n = target.room().min(o.stack.count);
                let left = o.stack.count - n;
                let (o_delay, o_age) = (o.pickup_delay, o.age);
                if left == 0 {
                    self.items.map.remove(&other);
                    self.items.removed.push((other, None));
                    gone.insert(other);
                } else {
                    let o = self.items.map.get_mut(&other).unwrap();
                    o.stack.count = left;
                    o.stack_changed = true;
                }
                let e = self.items.map.get_mut(&id).unwrap();
                e.stack.count += n;
                e.stack_changed = true;
                e.pickup_delay = e.pickup_delay.max(o_delay);
                e.age = e.age.min(o_age);
            }
        }
    }

    fn collect_items(&mut self) {
        if self.items.map.is_empty() {
            return;
        }
        for ci in 0..self.clients.len() {
            let c = &self.clients[ci];
            if c.disconnected || c.state.mode == GameMode::Spectator {
                continue;
            }
            let reach = c.state.aabb();
            let reach = Aabb { min: reach.min - PICKUP_REACH, max: reach.max + PICKUP_REACH };
            let mut ids: Vec<EntityId> = self
                .items
                .map
                .iter()
                .filter(|(_, e)| e.pickup_delay == 0 && reach.intersects(&e.body.aabb()))
                .map(|(&id, _)| id)
                .collect();
            ids.sort_unstable();
            for id in ids {
                let stack = self.items.map[&id].stack;
                let c = &mut self.clients[ci];
                match c.inv.insert(stack) {
                    None => {
                        self.items.map.remove(&id);
                        self.items.removed.push((id, Some(c.id)));
                        c.inv_dirty = true;
                    }
                    Some(rest) if rest.count < stack.count => {
                        let e = self.items.map.get_mut(&id).unwrap();
                        e.stack = rest;
                        e.stack_changed = true;
                        c.inv_dirty = true;
                    }
                    Some(_) => {}
                }
            }
        }
    }

    /// Sends spawns, moves and removals to each client for the items in
    /// its loaded chunks.
    pub(crate) fn sync_items(&mut self) {
        let removed = std::mem::take(&mut self.items.removed);
        for c in &mut self.clients {
            if c.disconnected {
                continue;
            }
            for &(id, collector) in &removed {
                if c.known_entities.remove(&id) {
                    c.send(ServerMsg::EntityRemove { id, collector });
                }
            }
            let mut moves = Vec::new();
            let mut spawns = Vec::new();
            for (&id, e) in &self.items.map {
                let visible = c.sees(&self.aloft, id, e.body.pos);
                let known = c.known_entities.contains(&id);
                match (visible, known) {
                    (true, false) => spawns.push(id),
                    (true, true) if e.stack_changed => spawns.push(id),
                    (true, true) if e.body.pos.distance_squared(e.sent_pos) > 1e-8 => moves.push((id, e.body.pos)),
                    (false, true) => {
                        c.known_entities.remove(&id);
                        c.send(ServerMsg::EntityRemove { id, collector: None });
                    }
                    _ => {}
                }
            }
            for id in spawns {
                let e = &self.items.map[&id];
                c.known_entities.insert(id);
                c.send(ServerMsg::EntitySpawn { id, kind: EntityKind::Item(e.stack), pos: e.body.pos, vel: e.body.vel });
            }
            if !moves.is_empty() {
                c.send(ServerMsg::EntityMoves(moves));
            }
        }
        for e in self.items.map.values_mut() {
            e.sent_pos = e.body.pos;
            e.stack_changed = false;
        }
    }
}
