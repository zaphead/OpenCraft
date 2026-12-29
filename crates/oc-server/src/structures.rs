//! Rafts and the lift: block groups that move up and down as one.

use glam::{DVec3, IVec3};
use oc_core::structure::{Kind, MAX_BLOCKS, Structure, StructureId};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, FACE_DIRS, GameMode, ItemStack, blocks, item};
use oc_protocol::{ChatKind, ServerMsg};
use rustc_hash::FxHashSet;

use crate::sim::structure_msg;
use crate::{Server, TICK_RATE};

/// Lift speed before and after the sea is tamed, blocks per second.
const SLOW: f64 = 4.0;
const FAST: f64 = 14.0;
/// Weight of cargo the lift raises before and after.
const LIGHT_LOAD: f64 = 6.0;
const FULL_LOAD: f64 = 80.0;

impl Server {
    pub(crate) fn add_structure(&mut self, s: Structure) -> StructureId {
        let id = self.sim.as_mut().unwrap().new_id();
        self.broadcast(structure_msg(id, &s));
        self.world.structures.insert(id, s);
        id
    }

    fn remove_structure(&mut self, id: StructureId) {
        self.world.structures.remove(&id);
        self.broadcast(ServerMsg::StructureGone(id));
    }

    pub(crate) fn tick_structures(&mut self) {
        let dt = 1.0 / TICK_RATE as f64;
        let ids: Vec<StructureId> = self.world.structures.keys().copied().collect();
        let mut moves = Vec::new();
        for id in ids {
            let s = &self.world.structures[&id];
            let old = s.pos.y;
            let want = match s.kind {
                Kind::Raft => self.raft_height(s, dt),
                Kind::Lift => self.lift_height(s, dt),
            };
            let new = self.clear_way(s, old, want);
            let s = self.world.structures.get_mut(&id).unwrap();
            s.pos.y = new;
            s.vel = (new - old) / dt;
            let vel = s.vel;
            let sim = self.sim.as_mut().unwrap();
            let last = sim.moved.get(&id).copied().unwrap_or((f64::NAN, 0.0));
            let changed = (last.1 - vel).abs() > 0.01;
            if changed || vel != 0.0 && self.tick.is_multiple_of(5) || (last.0 - new).abs() > 0.05 && vel == 0.0 {
                sim.moved.insert(id, (new, vel));
                moves.push((id, new, vel));
            }
        }
        if !moves.is_empty() {
            self.broadcast(ServerMsg::StructureMoves(moves));
        }
    }

    fn raft_height(&self, s: &Structure, dt: f64) -> f64 {
        let Some(c) = s.blocks.keys().min_by_key(|c| (c.y, c.x, c.z)) else { return s.pos.y };
        let at = (s.pos + c.as_dvec3() + DVec3::splat(0.5)).floor().as_ivec3();
        // The water it lies in: the cell it sinks into may be the one above.
        let level = self.world.sea.surface(at).max(self.world.sea.surface(at + IVec3::Y));
        let target = match s.float_height(level) {
            Some(y) if level.is_finite() => y,
            _ => s.pos.y - 100.0,
        };
        s.pos.y + (target - s.pos.y).clamp(-2.5 * dt, 2.5 * dt)
    }

    fn lift_height(&self, s: &Structure, dt: f64) -> f64 {
        let sim = self.sim.as_ref().unwrap();
        let cargo: f64 = s.weight() - 24.0 * blocks::HARDWOOD_PLANKS.material().weight as f64;
        let limit = if sim.tamed() { FULL_LOAD } else { LIGHT_LOAD };
        if sim.lift_power < 0.3 || cargo > limit {
            return s.pos.y;
        }
        let speed = if sim.tamed() { FAST } else { SLOW } * sim.lift_power;
        let target = if sim.lift.up { sim.lift.top } else { sim.lift.bottom };
        // Ease into the station.
        let speed = speed.min(((target - s.pos.y).abs() * 1.2).max(0.5));
        s.pos.y + (target - s.pos.y).clamp(-speed * dt, speed * dt)
    }

    /// How far a structure can move before its blocks meet the world's.
    fn clear_way(&self, s: &Structure, from: f64, to: f64) -> f64 {
        if to == from {
            return from;
        }
        let (x, z) = (s.pos.x as i32, s.pos.z as i32);
        let mut y = to;
        for c in s.blocks.keys() {
            let solid = |wy: i32| self.world.block(IVec3::new(x + c.x, wy, z + c.z)).is_some_and(|b| b.def().solid);
            if to < from {
                let below = (y + c.y as f64 + 1e-6).floor() as i32;
                if solid(below) && (below + 1) as f64 <= from + c.y as f64 + 1e-3 {
                    y = y.max((below + 1 - c.y) as f64);
                }
            } else {
                let above = (y + c.y as f64 + 1.0 - 1e-6).floor() as i32;
                if solid(above) && above as f64 >= from + c.y as f64 + 1.0 - 1e-3 {
                    y = y.min((above - c.y - 1) as f64);
                }
            }
        }
        y
    }

    fn can_touch(&self, ci: usize, id: StructureId, cell: IVec3) -> bool {
        let c = &self.clients[ci];
        c.state.mode != GameMode::Spectator
            && self.world.structures.get(&id).is_some_and(|s| {
                let center = s.pos + cell.as_dvec3() + DVec3::splat(0.5);
                c.state.eye().distance(center) <= crate::interact::REACH + 0.87
            })
    }

    /// Tells one client how a structure really stands, after a refused edit.
    fn resend_structure(&mut self, ci: usize, id: StructureId) {
        let msg = match self.world.structures.get(&id) {
            Some(s) => structure_msg(id, s),
            None => ServerMsg::StructureGone(id),
        };
        self.clients[ci].send(msg);
    }

    pub(crate) fn handle_break_on(&mut self, ci: usize, seq: u32, id: StructureId, cell: IVec3) {
        self.note_seq(ci, seq);
        self.clients[ci].send(ServerMsg::EditAck { seq });
        let block = self.world.structures.get(&id).and_then(|s| s.blocks.get(&cell).copied());
        let platform = self.world.structures.get(&id).is_some_and(|s| s.kind == Kind::Lift) && cell.y == 0 && cell.abs().max_element() <= 2;
        let (Some(block), true, false) = (block, self.can_touch(ci, id, cell), platform) else {
            self.resend_structure(ci, id);
            return;
        };
        let s = self.world.structures.get_mut(&id).unwrap();
        s.blocks.remove(&cell);
        let at = (s.pos + cell.as_dvec3() + DVec3::splat(0.5)).floor().as_ivec3();
        if self.clients[ci].state.mode == GameMode::Survival {
            if let Some(drop) = item::drop_for(block, self.clients[ci].inv.held_tool()) {
                self.drop_block_item(at + IVec3::Y, ItemStack::new(drop, 1));
            }
            self.clients[ci].inv.damage_held(GameMode::Survival);
        }
        self.break_effect(at, block);
        self.split(id);
    }

    /// After losing a block: what no longer hangs together drifts apart.
    fn split(&mut self, id: StructureId) {
        let Some(s) = self.world.structures.get(&id) else { return };
        let mut left: FxHashSet<IVec3> = s.blocks.keys().copied().collect();
        let mut parts: Vec<Vec<IVec3>> = Vec::new();
        while let Some(&start) = left.iter().min_by_key(|c| c.to_array()) {
            let mut part = Vec::new();
            let mut queue = vec![start];
            while let Some(c) = queue.pop() {
                if left.remove(&c) {
                    part.push(c);
                    queue.extend(FACE_DIRS.iter().map(|d| c + *d));
                }
            }
            parts.push(part);
        }
        let (kind, pos) = (s.kind, s.pos);
        if parts.is_empty() {
            self.remove_structure(id);
            return;
        }
        if kind == Kind::Raft {
            parts.sort_by_key(|p| std::cmp::Reverse(p.len()));
            for part in parts.drain(1..) {
                let mut new = Structure::new(kind, pos);
                let s = self.world.structures.get_mut(&id).unwrap();
                for c in part {
                    new.blocks.insert(c, s.blocks.remove(&c).unwrap());
                }
                self.add_structure(new);
            }
        }
        let msg = structure_msg(id, &self.world.structures[&id]);
        self.broadcast(msg);
    }

    pub(crate) fn handle_place_on(&mut self, ci: usize, seq: u32, id: StructureId, cell: IVec3, block: BlockId) {
        self.note_seq(ci, seq);
        self.clients[ci].send(ServerMsg::EditAck { seq });
        let c = &self.clients[ci];
        let held = c.inv.held().and_then(|s| s.item.block());
        let mode = c.state.mode;
        let fits = self.world.structures.get(&id).is_some_and(|s| {
            let area = s.cell_box(cell);
            let (lo, hi) = (area.min.floor().as_ivec3(), (area.max - DVec3::splat(1e-6)).floor().as_ivec3());
            s.blocks.len() < MAX_BLOCKS
                && !s.blocks.contains_key(&cell)
                && cell.abs().max_element() < 200
                && FACE_DIRS.iter().any(|d| s.blocks.contains_key(&(cell + *d)))
                && (lo.y..=hi.y).all(|y| self.world.block(IVec3::new(lo.x, y, lo.z)).is_some_and(|b| b.def().replaceable))
                && !self.clients.iter().any(|o| !o.state.is_spectator() && block.def().solid && o.state.aabb().intersects(&area))
        });
        let kind_ok = block.def().solid && block != blocks::CHEST && !block.is_machine() && block.material().loose.is_none();
        if held != Some(block) || !fits || !kind_ok || !self.can_touch(ci, id, cell) {
            if held == Some(block) && !kind_ok {
                self.reply(ci, ChatKind::Info, format!("{} won't stay put on something that moves", block.def().name.replace('_', " ")));
            }
            self.resend_structure(ci, id);
            return;
        }
        self.world.structures.get_mut(&id).unwrap().blocks.insert(cell, block);
        self.clients[ci].inv.consume_held(mode);
        let msg = structure_msg(id, &self.world.structures[&id]);
        self.broadcast(msg);
    }

    /// Launches a single floating block where one is set down on the water.
    pub(crate) fn launch_block(&mut self, pos: IVec3, block: BlockId) -> bool {
        if self.sim.is_none() || !block.floats() || block == blocks::CHEST || block.is_machine() {
            return false;
        }
        let surface = self.world.sea.surface(pos);
        let afloat = surface > pos.y as f64 && surface <= pos.y as f64 + 1.0;
        if !afloat || FACE_DIRS.iter().any(|d| self.world.block(pos + *d).is_none_or(|b| b.def().solid)) {
            return false;
        }
        let mut s = Structure::new(Kind::Raft, pos.as_dvec3());
        s.blocks.insert(IVec3::ZERO, block);
        self.add_structure(s);
        true
    }
}
