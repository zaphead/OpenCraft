//! Health, hunger and breath; dying, and what's left behind.

use glam::{DVec3, IVec3};
use oc_core::physics::{self, Aabb};
use oc_core::world::BlockAccess;
use oc_core::{GameMode, Inventory, ItemStack, UPPER_LAYER_Y};
use oc_protocol::{ChatKind, EntityId, EntityKind, ServerMsg, Vitals};

use crate::{Server, TICK_RATE};

/// Falls up to this many blocks don't hurt.
pub(crate) const SAFE_FALL: f64 = 3.0;
/// Water this deep breaks any fall.
const SOFT_DEPTH: f64 = 3.0;
/// Seconds of breath, and for a full stomach to empty.
const BREATH: f32 = 20.0;
const STOMACH: f32 = 45.0 * 60.0;
/// A pack heavier than this (in blocks of stone) drags you under.
const SWIM_LOAD: f32 = 160.0;

/// Things left floating: a dead player's pack, or a chest that broke loose.
pub(crate) struct Bag {
    pub pos: DVec3,
    vel: f64,
    pub items: Vec<ItemStack>,
    pub chest: bool,
    /// Who died and left it there.
    pub owner: Option<String>,
    sent: DVec3,
}

/// Weight of a pack beyond what water carries, in blocks of stone.
pub(crate) fn pack_weight(inv: &Inventory) -> f32 {
    inv.slots
        .iter()
        .flatten()
        .filter_map(|s| s.item.block().map(|b| (b.material().weight - 1.0).max(0.0) / 1.5 * s.count as f32))
        .sum()
}

impl Server {
    /// Looks at a pack that changed: whether there's a parachute in it, or
    /// anything they never had before.
    pub(crate) fn note_pack(&mut self, ci: usize) {
        let c = &mut self.clients[ci];
        let parachute = c.inv.slots.iter().flatten().any(|s| s.item.def().name == "parachute");
        if parachute != c.state.has_parachute {
            c.state.has_parachute = parachute;
            c.state_changed = true;
        }
        let new: Vec<_> = c.inv.slots.iter().flatten().map(|s| s.item).filter(|i| c.found.insert(*i)).collect();
        if !new.is_empty() {
            c.send(ServerMsg::Found(new));
        }
    }

    /// Watches a fall and its landing. `before` is the state ahead of the step.
    pub(crate) fn track_fall(&mut self, ci: usize, before: &oc_core::physics::PlayerState) {
        let c = &mut self.clients[ci];
        let s = c.state;
        // A parachute breaks a fall, as a rope or ladder does.
        if s.mode != GameMode::Survival || s.flying || s.parachuting || s.ride.is_some() {
            c.fall_from = s.pos.y;
            return;
        }
        let fell = c.fall_from - s.pos.y;
        let below = s.pos.y < UPPER_LAYER_Y as f64 && c.fall_from >= UPPER_LAYER_Y as f64;
        if below && (s.on_ground || s.in_water) {
            // What they carried waits down there, for whoever goes and gets it.
            self.kill(ci, "fell to the stony world", true);
        } else if s.in_water && !before.in_water && fell > SAFE_FALL {
            // Shallow water only softens it.
            let cell = s.pos.floor().as_ivec3();
            let mut depth = 0.0;
            for dy in 0..4 {
                let q = cell - IVec3::Y * dy;
                let top = self.world.water_top(q);
                if top > q.y as f64 {
                    depth += (top - q.y as f64).min(1.0);
                } else if dy > 0 {
                    break;
                }
            }
            let soft = (depth / SOFT_DEPTH).min(1.0);
            let harm = (fell - SAFE_FALL) * (1.0 - soft);
            self.clients[ci].fall_from = s.pos.y;
            if harm >= 1.0 {
                self.hurt(ci, harm as f32, "hit shallow water");
            }
        } else if s.in_water || s.vel.y >= 0.0 && !s.on_ground {
            c.fall_from = s.pos.y;
        } else if s.on_ground {
            c.fall_from = s.pos.y;
            // Clouds and mushroom caps give.
            let under = self.world.block((s.pos - DVec3::Y * 0.1).floor().as_ivec3());
            let soft = under.is_some_and(|b| b.is_cloud() || b.bounces());
            if fell > SAFE_FALL + 0.2 && !soft {
                self.hurt(ci, (fell - SAFE_FALL).floor() as f32, "fell too far");
            }
        } else {
            c.fall_from = c.fall_from.max(s.pos.y);
        }
    }

    pub(crate) fn hurt(&mut self, ci: usize, harm: f32, how: &str) {
        let c = &mut self.clients[ci];
        if c.state.mode != GameMode::Survival || harm <= 0.0 {
            return;
        }
        c.vitals.health -= harm;
        c.vitals_dirty = true;
        self.show_hurt(ci);
        let c = &self.clients[ci];
        if c.vitals.health <= 0.0 {
            self.kill(ci, how, true);
        }
    }

    /// Ends a life: the pack stays where it happened (unless it's lost), and
    /// its owner wakes where the world begins, with nothing.
    pub(crate) fn kill(&mut self, ci: usize, how: &str, leave_bag: bool) {
        let mut items: Vec<ItemStack> = self.clients[ci].inv.close();
        let c = &mut self.clients[ci];
        items.extend(c.inv.slots.iter_mut().filter_map(Option::take));
        c.inv_dirty = true;
        c.dig = None;
        c.vitals = Vitals::FULL;
        c.vitals_dirty = true;
        let (pos, name) = (c.state.pos, c.name.clone());
        let reason = format!("{name} {how}");
        let you = match how.strip_prefix("was ") {
            Some(rest) => format!("You were {rest}"),
            None => format!("You {how}"),
        };
        c.send(ServerMsg::Died { reason: you });
        if leave_bag && !items.is_empty() {
            self.add_bag(pos + DVec3::Y * 0.3, items, false, Some(name));
            self.tell_lost(ci);
        }
        self.broadcast_chat(ChatKind::Info, reason);
        let spawn = DVec3::from_array(self.meta.spawn);
        self.teleport(ci, spawn);
        self.clients[ci].fall_from = spawn.y;
    }

    pub(crate) fn tick_vitals(&mut self) {
        let dt = 1.0 / TICK_RATE as f32;
        for ci in 0..self.clients.len() {
            let c = &mut self.clients[ci];
            let heavy = c.state.mode == GameMode::Survival && pack_weight(&c.inv) > SWIM_LOAD;
            if heavy != c.state.heavy {
                c.state.heavy = heavy;
                c.state_changed = true;
            }
            if c.state.mode != GameMode::Survival {
                continue;
            }
            let eye = c.state.eye();
            let feet = c.state.pos;
            let v = &mut c.vitals;
            let old = *v;
            let cell = eye.floor().as_ivec3();
            let under = self.world.water_top(cell) > eye.y;
            v.air = if under { v.air - Vitals::MAX / BREATH * dt } else { (v.air + Vitals::MAX / 3.0 * dt).min(Vitals::MAX) };
            v.food = (v.food - Vitals::MAX / STOMACH * dt).max(0.0);
            let drowning = v.air <= 0.0;
            v.air = v.air.max(0.0);
            if v.food > 12.0 && !drowning && v.health < Vitals::MAX {
                v.health = (v.health + 0.5 * dt).min(Vitals::MAX);
                v.food -= 0.1 * dt;
            }
            // Clients hear about whole steps, not every trickle.
            let step = |a: f32| (a * 2.0) as i32;
            if step(old.health) != step(v.health) || step(old.food) != step(v.food) || step(old.air) != step(v.air) {
                c.vitals_dirty = true;
            }
            let starving = v.food <= 0.0 && v.health > 4.0;
            if feet.y < -400.0 {
                self.kill(ci, "fell out of the world", false);
            } else if self.tick.is_multiple_of(TICK_RATE as u64) {
                if drowning {
                    self.hurt(ci, 2.0, "drowned");
                } else if starving && self.tick.is_multiple_of(TICK_RATE as u64 * 8) {
                    self.hurt(ci, 1.0, "starved");
                }
            }
        }
        for c in &mut self.clients {
            if c.vitals_dirty {
                c.vitals_dirty = false;
                let v = c.vitals;
                c.send(ServerMsg::Vitals(v));
            }
        }
    }

    /// Eats what's in hand. Returns whether there was room for it.
    pub(crate) fn eat(&mut self, ci: usize) -> bool {
        let c = &mut self.clients[ci];
        let Some(n) = c.inv.held().and_then(|s| s.item.food()) else { return false };
        if c.state.mode == GameMode::Survival && c.vitals.food > Vitals::MAX - 0.5 {
            return false;
        }
        c.vitals.food = (c.vitals.food + n as f32).min(Vitals::MAX);
        c.vitals_dirty = true;
        true
    }

    pub(crate) fn add_bag(&mut self, pos: DVec3, items: Vec<ItemStack>, chest: bool, owner: Option<String>) {
        let id = self.items.new_id();
        self.bags.insert(id, Bag { pos, vel: 0.0, items, chest, owner, sent: pos });
    }

    /// Tells a player where their things are lying.
    pub(crate) fn tell_lost(&mut self, ci: usize) {
        let c = &mut self.clients[ci];
        let lost = self.bags.values().filter(|b| b.owner.as_ref() == Some(&c.name)).map(|b| b.pos).collect();
        c.send(ServerMsg::Lost(lost));
    }

    /// Bags fall, float, and are picked up by whoever reaches them.
    pub(crate) fn tick_bags(&mut self) {
        let dt = 1.0 / TICK_RATE as f64;
        for (id, b) in &mut self.bags {
            if self.aloft.contains_key(id) {
                b.vel = 0.0;
                continue;
            }
            let cell = b.pos.floor().as_ivec3();
            if self.world.block(cell).is_none() || self.world.block(cell - IVec3::Y).is_none() {
                continue;
            }
            // Only its middle counts, so that no wall beside it holds it up.
            let body = Aabb { min: b.pos - DVec3::new(0.01, 0.0, 0.01), max: b.pos + DVec3::new(0.01, 0.4, 0.01) };
            let top = self.world.water_top(cell).max(self.world.water_top(cell + IVec3::Y));
            if physics::any_solid(&self.world, &body) {
                b.pos.y += 3.0 * dt;
            } else if top > b.pos.y - 0.05 {
                b.vel = 0.0;
                b.pos.y += (top - 0.35 - b.pos.y).clamp(-2.0 * dt, 2.0 * dt);
            } else {
                b.vel = (b.vel - 20.0 * dt).max(-30.0);
                // Never past the next cell unseen.
                let fall = (b.vel * dt).max(cell.y as f64 - 0.99 - b.pos.y);
                let r = physics::move_aabb(&self.world, body, DVec3::Y * fall);
                b.pos.y += r.delta.y;
                if r.hit[1] {
                    b.vel = 0.0;
                }
            }
        }
        let mut emptied: Vec<(EntityId, u32)> = Vec::new();
        for c in &mut self.clients {
            if c.state.mode == GameMode::Spectator {
                continue;
            }
            for (id, b) in &mut self.bags {
                let d = c.state.pos + DVec3::Y * 0.6 - b.pos;
                if d.with_y(0.0).length() > 1.3 || d.y.abs() > 1.7 {
                    continue;
                }
                if b.chest {
                    b.items.push(ItemStack::new(oc_core::ItemId::for_block(oc_core::blocks::CHEST).unwrap(), 1));
                    b.chest = false;
                }
                let before = b.items.len();
                b.items = std::mem::take(&mut b.items).into_iter().filter_map(|s| c.inv.insert(s)).collect();
                if b.items.len() != before {
                    c.inv_dirty = true;
                }
                if b.items.is_empty() {
                    emptied.push((*id, c.id));
                }
            }
        }
        for (id, who) in emptied {
            if let Some(bag) = self.bags.remove(&id) {
                if let Some(owner) = bag.owner.and_then(|name| self.clients.iter().position(|c| c.name == name)) {
                    self.tell_lost(owner);
                }
                for c in &mut self.clients {
                    if c.known_entities.remove(&id) {
                        c.send(ServerMsg::EntityRemove { id, collector: Some(who) });
                    }
                }
            }
        }
        for c in &mut self.clients {
            let mut moves = Vec::new();
            for (id, b) in &self.bags {
                let visible = c.sees(&self.aloft, *id, b.pos);
                let known = c.known_entities.contains(id);
                if visible && !known {
                    c.known_entities.insert(*id);
                    c.send(ServerMsg::EntitySpawn { id: *id, kind: EntityKind::Bag { chest: b.chest }, pos: b.pos, vel: DVec3::ZERO });
                } else if !visible && known {
                    c.known_entities.remove(id);
                    c.send(ServerMsg::EntityRemove { id: *id, collector: None });
                } else if visible && b.pos.distance_squared(b.sent) > 1e-6 {
                    moves.push((*id, b.pos));
                }
            }
            if !moves.is_empty() {
                c.send(ServerMsg::EntityMoves(moves));
            }
        }
        for b in self.bags.values_mut() {
            b.sent = b.pos;
        }
    }
}
