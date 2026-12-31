//! Player interaction: mining, placing, and inventory actions.
//!
//! Every interaction carries a sequence number. Edits are acknowledged
//! with `EditAck`, and each processed sequence marks the inventory dirty so
//! the client receives a snapshot it can reconcile its predictions against.

use glam::{DVec3, IVec3};
use oc_core::block::{BRANCH_WAYS, branch_dir};
use oc_core::inventory::{CHEST, FURNACE};
use oc_core::item::{self, ItemId};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ChunkPos, GameMode, InvAction, ItemStack, Slot, ToolKind, Window, blocks, place};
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
        c.send(ServerMsg::EditAck { seq, ok: false });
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
        if block == blocks::LIFT_WINCH && let Some(why) = self.winch_in_use(ci, pos) {
            self.tell(ci, why);
            self.reject_edit(ci, seq, pos);
            return;
        }
        self.clients[ci].dig = None;
        let kept = if block.is_chest() { self.take_chest(pos) } else { Vec::new() };
        let half = place::broken_with(&self.world, pos);
        let gone: Vec<_> = std::iter::once(pos).chain(half).map(|p| (p, blocks::AIR)).collect();
        if self.set_blocks(&gone) != gone.len() {
            self.reject_edit(ci, seq, pos);
            return;
        }
        self.world.claim(pos);
        for s in kept {
            self.drop_block_item(pos, s);
        }
        self.spill_furnace(pos);
        self.clients[ci].send(ServerMsg::EditAck { seq, ok: true });
        self.show_swing(ci);
        self.broadcast_broken(ci, pos, block);
        if mode == GameMode::Survival {
            // Either half of a door gives it back.
            let whole = if block.is_door() { block.family() } else { block };
            self.drop_from(pos, whole, tool);
            if block.def().hardness > 0.0 {
                self.clients[ci].inv.damage_held(mode);
            }
        }
        self.pop_unsupported(pos, mode == GameMode::Survival);
    }

    /// Breaks blocks (torches) that hung on the block at `pos`, which just
    /// stopped supporting them.
    pub(crate) fn pop_unsupported(&mut self, pos: IVec3, drop: bool) {
        for d in (0..BRANCH_WAYS).map(branch_dir) {
            let n = pos + d;
            if d.abs().element_sum() == 1 {
                self.drop_loose_wire(n, drop);
            }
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
            if drop {
                self.drop_from(n, b, None);
            }
            // Whatever stood on that.
            self.pop_unsupported(n, drop);
        }
    }

    fn supported(&self, pos: IVec3, block: BlockId) -> bool {
        // What a branch grows from may not be loaded.
        let unknown = if block.grows_from().is_some() { blocks::LOG } else { blocks::AIR };
        block.is_supported(|d| self.world.block(pos + d).unwrap_or(unknown))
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

    pub(crate) fn handle_place(&mut self, ci: usize, seq: u32, hit: IVec3, normal: IVec3, look: u8) {
        if let Some(full) = self.clients[ci].inv.held().and_then(|s| s.item.bucket()) {
            self.use_bucket(ci, seq, full, hit, normal);
            return;
        }
        if self.place_ride(ci, seq, hit, normal) {
            return;
        }
        self.note_seq(ci, seq);
        let c = &self.clients[ci];
        let mode = c.state.mode;
        let beside = normal.abs().element_sum() == 1;
        let able = mode != GameMode::Spectator && beside && look < 4 && self.in_reach(ci, hit, REACH);
        let cells = c
            .inv
            .held()
            .and_then(|s| s.item.block())
            .filter(|_| able)
            .and_then(|held| place::plan(&self.world, held, hit, normal, look))
            .filter(|cells| {
                !cells.iter().any(|(p, b)| self.clients.iter().any(|o| !o.state.is_spectator() && place::overlaps(&o.state, *p, *b)))
            });
        let Some(cells) = cells else {
            self.reject_edit(ci, seq, hit);
            return;
        };
        let was = self.world.block(cells[0].0).unwrap_or(blocks::AIR);
        if self.set_blocks(&cells) != cells.len() {
            self.reject_edit(ci, seq, cells[0].0);
            return;
        }
        if cells[0].1.family() != blocks::WIRE {
            self.wire_replaced(ci, was);
        }
        for (p, b) in cells {
            self.world.claim(p);
            if crate::works::needs_support(b) {
                self.sim.built.insert(p);
            }
            if b == blocks::SNOW {
                self.world.placed.insert(p);
            }
            if b.burn().is_some() {
                self.note_light(ci, p, b);
            }
        }
        self.clients[ci].inv.consume_held(mode);
        self.show_swing(ci);
        self.clients[ci].send(ServerMsg::EditAck { seq, ok: true });
    }

    /// Fills a bucket from the water at `hit`, or pours it out against it.
    fn use_bucket(&mut self, ci: usize, seq: u32, full: bool, hit: IVec3, normal: IVec3) {
        self.note_seq(ci, seq);
        let mode = self.clients[ci].state.mode;
        let able = mode != GameMode::Spectator && !self.world.block(hit).is_some_and(|b| b.is_frozen()) && normal.abs().element_sum() <= 1 && self.in_reach(ci, hit, REACH);
        // Grass and the like is washed out of the way.
        let passes = self.world.block(hit).is_some_and(|b| !b.holds_water());
        let at = if passes { hit } else { hit + normal };
        let ok = able && self.with_water(|water, w| if full { water.pour_bucket(w, at) } else { water.scoop(w, hit) });
        if ok {
            self.world.claim(at);
            self.clients[ci].inv.turn_bucket(mode);
            self.show_swing(ci);
        }
        self.clients[ci].send(ServerMsg::EditAck { seq, ok });
    }

    pub(crate) fn handle_inventory(&mut self, ci: usize, seq: u32, mut action: InvAction, item: Option<ItemId>) {
        self.note_seq(ci, seq);
        let c = &self.clients[ci];
        let mode = c.state.mode;
        if !c.inv.aim(&mut action, item) {
            return;
        }
        let allowed = match action {
            InvAction::Open(Window::CraftingTable(pos)) => {
                mode != GameMode::Spectator
                    && self.world.block(pos) == Some(blocks::CRAFTING_TABLE)
                    && self.in_reach(ci, pos, REACH)
            }
            InvAction::Open(w @ (Window::Chest(pos) | Window::Furnace(pos) | Window::ElectricFurnace(pos))) => {
                mode != GameMode::Spectator
                    && self.holds_window(w)
                    && self.in_reach(ci, pos, REACH)
                    && !self.clients.iter().any(|o| o.inv.window == w)
            }
            InvAction::Open(w @ Window::Hold(id, kind)) => {
                self.rides.get(&id).is_some_and(|r| r.kind == kind && !r.hold.is_empty()) && self.beside_ride(ci, id) && !self.clients.iter().any(|o| o.inv.window == w)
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
        if let InvAction::Pick { item } | InvAction::CreativePick { item } | InvAction::CreativeSend { item, .. } = action
            && !item.is_valid()
        {
            return;
        }
        let dropped = self.clients[ci].inv.apply(&action, mode);
        // A chest's or furnace's own record always matches what its user sees.
        let opened = matches!(action, InvAction::Open(_));
        match self.clients[ci].inv.window {
            Window::Chest(pos) if opened => {
                self.fill_loot(pos);
                let slots = self.chests.entry(pos).or_insert_with(|| vec![None; CHEST]);
                slots.resize(CHEST, None);
                let inv = &mut self.clients[ci].inv;
                inv.chest = slots.clone();
                inv.tidy();
                slots.clone_from(&inv.chest);
            }
            Window::Chest(pos) => {
                self.chests.insert(pos, self.clients[ci].inv.chest.clone());
            }
            Window::Hold(id, _) => {
                if let Some(r) = self.rides.get_mut(&id) {
                    let inv = &mut self.clients[ci].inv;
                    if opened {
                        inv.chest = r.hold.clone();
                        inv.tidy();
                    }
                    r.hold.clone_from(&inv.chest);
                }
            }
            Window::Furnace(pos) | Window::ElectricFurnace(pos) => {
                let f = self.sim.furnaces.entry(pos).or_default();
                let chest = &mut self.clients[ci].inv.chest;
                if opened {
                    *chest = f.slots.to_vec();
                } else if let Ok(slots) = <[Slot; FURNACE]>::try_from(chest.as_slice()) {
                    f.slots = slots;
                }
            }
            _ => {}
        }
        self.throw_items(ci, dropped);
    }

    fn holds_window(&self, w: Window) -> bool {
        match w {
            Window::Chest(p) => self.world.block(p).is_some_and(|b| b.is_chest()),
            Window::Furnace(p) => self.world.block(p).is_some_and(|b| b.is_furnace()),
            Window::ElectricFurnace(p) => self.world.block(p).is_some_and(|b| b.is_electric_furnace()),
            _ => false,
        }
    }

    /// What the miller left behind, or whoever lived in a tower that fell,
    /// for whoever opens the chest first.
    fn fill_loot(&mut self, pos: IVec3) {
        let left: &[(usize, &str, u8)] = if pos == self.world.land.places.chest {
            if std::mem::replace(&mut self.sim.looted, true) {
                return;
            }
            &[(2, "bread", 3), (6, "wheat_seeds", 6), (10, "rope", 8), (13, "iron", 2), (16, "carrot", 4), (22, "torch", 6)]
        } else if self.world.generator().islands().below().is_old_chest(pos) {
            if !self.sim.emptied.insert(pos) {
                return;
            }
            &[(1, "copper", 6), (5, "cloth", 4), (9, "emberstone", 1), (12, "steel", 3), (17, "sulfur", 5), (20, "rope", 6), (24, "coal", 12)]
        } else {
            return;
        };
        let slots = self.chests.entry(pos).or_insert_with(|| vec![None; CHEST]);
        for &(at, name, n) in left {
            slots[at] = ItemId::by_name(name).map(|i| ItemStack::new(i, n));
        }
    }

    /// Empties a chest that's going away.
    pub(crate) fn take_chest(&mut self, pos: IVec3) -> Vec<ItemStack> {
        self.fill_loot(pos);
        self.chests.remove(&pos).unwrap_or_default().into_iter().flatten().collect()
    }

    /// Drops what was in a furnace that's going away.
    pub(crate) fn spill_furnace(&mut self, pos: IVec3) {
        for s in self.sim.furnaces.remove(&pos).into_iter().flat_map(|f| f.slots).flatten() {
            self.drop_block_item(pos, s);
        }
    }

    /// Doors, gates, switches, bellows, lifts, machines that hold something,
    /// trunks with resin, the hoe, and flint and steel.
    pub(crate) fn handle_use(&mut self, ci: usize, seq: u32, pos: IVec3) {
        self.note_seq(ci, seq);
        let mode = self.clients[ci].state.mode;
        let Some(b) = self.world.block(pos).filter(|_| mode != GameMode::Spectator && self.in_reach(ci, pos, REACH)) else {
            self.reject_edit(ci, seq, pos);
            return;
        };
        let held = self.clients[ci].inv.held_tool().map(|t| t.kind);
        let hoe = held == Some(ToolKind::Hoe);
        if self.is_lift_part(pos) {
            self.use_lift(ci, pos);
        } else if place::fills(b, self.clients[ci].inv.held().map(|s| s.item)) {
            self.fill(ci, pos);
        } else if b.is_bellows() {
            self.pump(ci, pos, b);
        } else if held == Some(ToolKind::Lighter) && self.relight(ci, pos) {
            self.clients[ci].inv.damage_held(mode);
        } else if b.tapped().is_some() {
            self.tap_resin(ci, pos, b);
        } else if let Some(turned) = b.toggled() {
            let mut cells = vec![(pos, turned)];
            if let Some((off, _)) = b.other_half()
                && let Some(o) = self.world.block(pos + off).filter(|o| o.is_half_of(b)).and_then(|o| o.toggled())
            {
                cells.push((pos + off, o));
            }
            self.set_blocks(&cells);
        } else if hoe && let Some(soil) = place::tilled(&self.world, pos) {
            self.set_blocks(&[(pos, soil)]);
            self.clients[ci].inv.damage_held(mode);
        } else {
            self.reject_edit(ci, seq, pos);
            return;
        }
        self.world.claim(pos);
        self.show_swing(ci);
        self.clients[ci].send(ServerMsg::EditAck { seq, ok: true });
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
                w @ (Window::Chest(pos) | Window::Furnace(pos) | Window::ElectricFurnace(pos)) => !self.holds_window(w) || !self.in_reach(ci, pos, TABLE_REACH),
                Window::Hold(id, _) => !self.beside_ride(ci, id),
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
            self.unseat(ci);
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
