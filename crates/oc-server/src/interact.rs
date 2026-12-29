//! Player interaction: mining, placing, and inventory actions.
//!
//! Every interaction carries a sequence number. Edits are acknowledged
//! with `EditAck`, and each processed sequence marks the inventory dirty so
//! the client receives a snapshot it can reconcile its predictions against.

use glam::{DVec3, IVec3};
use oc_core::item::{self, ItemId};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ChunkPos, GameMode, InvAction, Window, blocks, physics};
use oc_protocol::ServerMsg;

use crate::{Server, TICK_RATE};

/// Max distance from the eye to the centre of an edited block.
pub(crate) const REACH: f64 = 6.0;
/// A crafting table window closes beyond this distance.
const TABLE_REACH: f64 = 8.0;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Dig {
    pub pos: IVec3,
    pub start_tick: u64,
    /// Last progress stage shown to other players.
    pub stage: Option<u8>,
}

impl Server {
    pub(crate) fn in_reach(&self, ci: usize, pos: IVec3, reach: f64) -> bool {
        let c = &self.clients[ci];
        let center = pos.as_dvec3() + DVec3::splat(0.5);
        c.state.eye().distance(center) <= reach + 0.87 && c.sent.contains(&ChunkPos::from_block(pos))
    }

    pub(crate) fn start_dig(&mut self, ci: usize, pos: IVec3) {
        self.abort_dig(ci);
        let selectable = self.world.block(pos).is_some_and(|b| b.def().selectable);
        if self.clients[ci].state.mode == GameMode::Survival && selectable && self.in_reach(ci, pos, REACH) {
            self.clients[ci].dig = Some(super::interact::Dig { pos, start_tick: self.tick, stage: None });
        }
    }

    pub(crate) fn abort_dig(&mut self, ci: usize) {
        if let Some(d) = self.clients[ci].dig.take()
            && d.stage.is_some()
        {
            self.broadcast_dig(ci, d.pos, None);
        }
    }

    /// Shows a player's mining progress to everyone else who can see it.
    fn broadcast_dig(&mut self, ci: usize, pos: IVec3, stage: Option<u8>) {
        let player = self.clients[ci].id;
        let chunk = ChunkPos::from_block(pos);
        for (i, c) in self.clients.iter_mut().enumerate() {
            if i != ci && c.sent.contains(&chunk) {
                c.send(ServerMsg::DigProgress { player, pos, stage });
            }
        }
    }

    /// Advances visible mining progress; called every tick.
    pub(crate) fn tick_digging(&mut self) {
        for ci in 0..self.clients.len() {
            let Some(d) = self.clients[ci].dig else { continue };
            let Some(block) = self.world.block(d.pos).filter(|b| b.def().selectable) else {
                self.abort_dig(ci);
                continue;
            };
            let Some(required) = item::break_time(block, self.clients[ci].inv.held_tool()) else { continue };
            let elapsed = (self.tick - d.start_tick) as f32 / TICK_RATE as f32;
            let stage = Some(((elapsed / required.max(0.05)) * 10.0).clamp(0.0, 9.0) as u8);
            if stage != d.stage {
                self.clients[ci].dig.as_mut().unwrap().stage = stage;
                self.broadcast_dig(ci, d.pos, stage);
            }
        }
    }

    pub(crate) fn reject_edit(&mut self, ci: usize, seq: u32, pos: IVec3) {
        let actual = self.world.block(pos);
        let c = &mut self.clients[ci];
        if let Some(b) = actual
            && c.sent.contains(&ChunkPos::from_block(pos))
        {
            c.send(ServerMsg::BlockUpdates(vec![(pos, b)]));
        }
        c.send(ServerMsg::EditAck { seq });
    }

    pub(crate) fn note_seq(&mut self, ci: usize, seq: u32) {
        let c = &mut self.clients[ci];
        c.last_seq = c.last_seq.max(seq);
        c.inv_dirty = true;
    }

    pub(crate) fn handle_break(&mut self, ci: usize, seq: u32, pos: IVec3) {
        self.note_seq(ci, seq);
        let current = self.world.block(pos);
        let c = &self.clients[ci];
        let mode = c.state.mode;
        let tool = c.inv.held_tool();
        let valid = mode != GameMode::Spectator
            && self.in_reach(ci, pos, REACH)
            && current.is_some_and(|b| b.def().selectable)
            && match mode {
                GameMode::Survival => {
                    let block = current.unwrap();
                    // Mining must have taken (nearly) as long as it should;
                    // the slack covers tick quantisation and jitter.
                    match (c.dig, item::break_time(block, tool)) {
                        // Instant blocks (torches) need no dig.
                        (_, Some(required)) if required <= 0.0 => true,
                        (Some(d), Some(required)) if d.pos == pos => {
                            let elapsed = (self.tick - d.start_tick) as f32 / TICK_RATE as f32;
                            elapsed + 0.15 >= required * 0.8
                        }
                        _ => false,
                    }
                }
                _ => true,
            };
        if !valid {
            self.reject_edit(ci, seq, pos);
            return;
        }
        let block = current.unwrap();
        self.clients[ci].dig = None;
        if self.set_blocks(&[(pos, blocks::AIR)]) != 1 {
            self.reject_edit(ci, seq, pos);
            return;
        }
        for s in self.chests.remove(&pos).into_iter().flatten().flatten() {
            self.drop_block_item(pos, s);
        }
        self.clients[ci].send(ServerMsg::EditAck { seq });
        self.broadcast_broken(ci, pos, block);
        if mode == GameMode::Survival {
            if let Some(drop) = item::drop_for(block, tool) {
                self.drop_block_item(pos, oc_core::ItemStack::new(drop, 1));
            }
            if block.def().hardness > 0.0 {
                self.clients[ci].inv.damage_held(mode);
            }
        }
        self.pop_unsupported(pos, mode == GameMode::Survival);
    }

    /// Breaks blocks (torches) that hung on the block at `pos`, which just
    /// stopped supporting them.
    pub(crate) fn pop_unsupported(&mut self, pos: IVec3, drop: bool) {
        for d in oc_core::FACE_DIRS {
            let n = pos + d;
            let Some(b) = self.world.block(n) else { continue };
            if b.support() != Some(-d) || self.supported(n, b) {
                continue;
            }
            if self.set_blocks(&[(n, blocks::AIR)]) != 1 {
                continue;
            }
            let chunk = ChunkPos::from_block(n);
            for c in self.clients.iter_mut().filter(|c| c.sent.contains(&chunk)) {
                c.send(ServerMsg::BlockBroken { pos: n, block: b });
            }
            if drop && let Some(item) = item::drop_for(b, None) {
                self.drop_block_item(n, oc_core::ItemStack::new(item, 1));
            }
            // Whatever stood on that.
            self.pop_unsupported(n, drop);
        }
    }

    fn supported(&self, pos: IVec3, block: BlockId) -> bool {
        block.is_supported(|d| self.world.block(pos + d).unwrap_or(blocks::AIR))
    }

    fn broadcast_broken(&mut self, ci: usize, pos: IVec3, block: BlockId) {
        let chunk = ChunkPos::from_block(pos);
        let player = self.clients[ci].id;
        for (i, c) in self.clients.iter_mut().enumerate() {
            if i != ci && c.sent.contains(&chunk) {
                c.send(ServerMsg::DigProgress { player, pos, stage: None });
                c.send(ServerMsg::BlockBroken { pos, block });
            }
        }
    }

    pub(crate) fn handle_place(&mut self, ci: usize, seq: u32, pos: IVec3, block: BlockId) {
        self.note_seq(ci, seq);
        let c = &self.clients[ci];
        let mode = c.state.mode;
        let held_block = c.inv.held().and_then(|s| s.item.block());
        let valid = mode != GameMode::Spectator
            && block.is_valid()
            && !block.is_air()
            && held_block == Some(block.family())
            && self.supported(pos, block)
            && self.in_reach(ci, pos, REACH)
            && match self.world.block(pos) {
                Some(cur) => {
                    cur.def().replaceable
                        && !(block.def().solid
                            && self.clients.iter().any(|o| {
                                !o.state.is_spectator() && physics::block_intersects_player(&o.state, pos)
                            }))
                }
                None => false,
            };
        if valid && self.launch_block(pos, block) {
            // It floats: a raft of one block instead of part of the world.
            self.clients[ci].inv.consume_held(mode);
            self.reject_edit(ci, seq, pos);
            return;
        }
        if !valid || self.set_blocks(&[(pos, block)]) != 1 {
            self.reject_edit(ci, seq, pos);
            return;
        }
        if let Some(sim) = &mut self.sim
            && crate::works::needs_support(block)
        {
            sim.built.insert(pos);
        }
        self.clients[ci].inv.consume_held(mode);
        self.clients[ci].send(ServerMsg::EditAck { seq });
    }

    pub(crate) fn handle_inventory(&mut self, ci: usize, seq: u32, action: InvAction) {
        self.note_seq(ci, seq);
        let c = &self.clients[ci];
        let mode = c.state.mode;
        let allowed = match action {
            InvAction::Open(Window::CraftingTable(pos)) => {
                mode != GameMode::Spectator
                    && self.world.block(pos) == Some(blocks::CRAFTING_TABLE)
                    && self.in_reach(ci, pos, REACH)
            }
            InvAction::Open(Window::Chest(pos)) => {
                mode != GameMode::Spectator
                    && self.world.block(pos) == Some(blocks::CHEST)
                    && self.in_reach(ci, pos, REACH)
                    && !self.clients.iter().any(|o| o.inv.window == Window::Chest(pos))
            }
            InvAction::Eat => mode != GameMode::Spectator && self.eat(ci),
            InvAction::Open(Window::None) => false,
            // Spectators can look but not touch.
            InvAction::Select(_) | InvAction::Open(_) | InvAction::Close => true,
            _ => mode != GameMode::Spectator,
        };
        if !allowed {
            return;
        }
        if let InvAction::Pick { item } | InvAction::CreativePick { item } = action
            && !item.is_valid()
        {
            return;
        }
        let dropped = self.clients[ci].inv.apply(&action, mode);
        // The chest's own record always matches what its user sees.
        if let Window::Chest(pos) = self.clients[ci].inv.window {
            let inv = &mut self.clients[ci].inv;
            if action == InvAction::Open(Window::Chest(pos)) {
                inv.chest = self.chests.get(&pos).cloned().unwrap_or_default();
                inv.chest.resize(oc_core::inventory::CHEST, None);
            } else {
                self.chests.insert(pos, inv.chest.clone());
            }
        }
        self.throw_items(ci, dropped);
    }

    /// Closes crafting tables the player walked away from or that were
    /// broken, returning the grid to the inventory.
    pub(crate) fn check_windows(&mut self) {
        for ci in 0..self.clients.len() {
            let c = &self.clients[ci];
            let close = match c.inv.window {
                Window::CraftingTable(pos) => {
                    self.world.block(pos) != Some(blocks::CRAFTING_TABLE) || !self.in_reach(ci, pos, TABLE_REACH)
                }
                Window::Chest(pos) => self.world.block(pos) != Some(blocks::CHEST) || !self.in_reach(ci, pos, TABLE_REACH),
                Window::Inventory => c.state.mode == GameMode::Spectator,
                Window::None => false,
            };
            if close {
                let dropped = self.clients[ci].inv.close();
                self.clients[ci].inv_dirty = true;
                self.throw_items(ci, dropped);
            }
        }
    }

    /// Changes a player's game mode, closing anything a spectator can't use.
    pub(crate) fn set_mode(&mut self, ci: usize, mode: GameMode) {
        let c = &mut self.clients[ci];
        if c.state.mode == mode {
            return;
        }
        if mode == GameMode::Spectator {
            c.mode_before_spectator = c.state.mode;
        }
        c.state.mode = mode;
        c.state.flying = match mode {
            GameMode::Survival => false,
            GameMode::Creative => c.state.flying,
            GameMode::Spectator => true,
        };
        c.state_changed = true;
        c.teleport = true;
        c.inv_dirty = true;
        self.abort_dig(ci);
        if mode == GameMode::Spectator {
            let dropped = self.clients[ci].inv.close();
            self.throw_items(ci, dropped);
        }
    }

    /// Adds items to a player's inventory, dropping what doesn't fit at
    /// their feet. Returns how many were given.
    pub(crate) fn give(&mut self, ci: usize, item: ItemId, mut count: u32) -> u32 {
        let max = item.def().max_stack as u32;
        let total = count;
        while count > 0 {
            let n = count.min(max) as u8;
            count -= n as u32;
            let stack = oc_core::ItemStack::new(item, n);
            if let Some(rest) = self.clients[ci].inv.insert(stack) {
                self.throw_items(ci, vec![rest]);
            }
        }
        self.clients[ci].inv_dirty = true;
        total
    }
}
