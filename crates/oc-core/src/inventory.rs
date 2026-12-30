//! Player inventories and every operation on them.
//!
//! The server is authoritative, but clients apply the same [`InvAction`]s
//! locally for instant feedback and reconcile against the server's
//! snapshots, so this module must be deterministic.

use glam::IVec3;
use serde::{Deserialize, Serialize};

use crate::item::{ItemId, ToolSpec};
use crate::physics::GameMode;
use crate::recipe;
use crate::ride::RideKind;

pub const HOTBAR: usize = 9;
pub const MAIN: usize = 27;
pub const SLOTS: usize = HOTBAR + MAIN;
pub const GRID: usize = 9;
pub const CHEST: usize = 27;
/// The most slots any ride's hold has.
pub const HOLD_MOST: usize = CHEST + 2;
/// Slots of a furnace: what goes in, what burns, and what comes out.
pub const FURNACE: usize = 3;
pub const FURNACE_IN: usize = 0;
pub const FURNACE_FUEL: usize = 1;
pub const FURNACE_OUT: usize = 2;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ItemStack {
    pub item: ItemId,
    pub count: u8,
    /// Wear on tools, or how much of its charge one has used; 0 for
    /// everything else.
    pub damage: u16,
}

impl ItemStack {
    pub fn new(item: ItemId, count: u8) -> Self {
        Self { item, count, damage: 0 }
    }

    pub fn max_stack(&self) -> u8 {
        self.item.def().max_stack
    }

    /// Whether `other` could be merged into this stack (ignoring room).
    pub fn stacks_with(&self, other: &ItemStack) -> bool {
        self.item == other.item && self.damage == 0 && other.damage == 0 && self.max_stack() > 1
    }

    /// Whether it's a tool with no charge left.
    pub fn is_flat(&self) -> bool {
        self.item.tool().is_some_and(|t| t.kind.is_charged() && self.damage >= t.durability)
    }

    pub fn room(&self) -> u8 {
        self.max_stack().saturating_sub(self.count)
    }

    fn with_count(self, count: u8) -> Self {
        Self { count, ..self }
    }
}

pub type Slot = Option<ItemStack>;

/// Which screen is open; decides the crafting grid size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum Window {
    #[default]
    None,
    /// The player's own inventory with the 2×2 grid.
    Inventory,
    /// A crafting table at a position, with the 3×3 grid.
    CraftingTable(IVec3),
    /// A chest at a position. Its contents are lent to the inventory of
    /// whoever has it open.
    Chest(IVec3),
    /// A furnace at a position, lent the same way.
    Furnace(IVec3),
    /// The same without a place for fuel.
    ElectricFurnace(IVec3),
    /// What goes along in a ride, by its number.
    Hold(u64, RideKind),
}

impl Window {
    pub fn grid_width(&self) -> usize {
        match self {
            Window::None | Window::Chest(_) | Window::Furnace(_) | Window::ElectricFurnace(_) | Window::Hold(..) => 0,
            Window::Inventory => 2,
            Window::CraftingTable(_) => 3,
        }
    }
}

/// A slot in the open window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum SlotRef {
    /// Inventory slot: 0..9 hotbar, 9..36 main.
    Inv(u8),
    /// Crafting grid cell, row-major in the grid's width.
    Grid(u8),
    /// Crafting output.
    Output,
    /// Slot of the open chest, furnace or hold.
    Chest(u8),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Button {
    Left,
    Right,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum InvAction {
    /// Selects a hotbar slot.
    Select(u8),
    Click { slot: SlotRef, button: Button, shift: bool },
    /// Gathers matching items onto the cursor stack.
    Collect { slot: SlotRef },
    /// Moves what's in a slot to a hotbar slot (number keys over a slot).
    /// What was there goes into the inventory, or out if that's full.
    Swap { slot: SlotRef, hotbar: u8 },
    /// Throws one item (or the whole stack) from a slot.
    DropSlot { slot: SlotRef, all: bool },
    /// Throws the cursor stack (clicking outside the window).
    DropCursor { all: bool },
    /// Throws from the held hotbar slot (in the world).
    DropHeld { all: bool },
    /// Drag-distributes the cursor stack over slots: evenly, or one each.
    Spread { slots: Vec<SlotRef>, one_each: bool },
    /// Creative palette: take a stack of `item` onto an empty cursor, or
    /// destroy the cursor stack.
    CreativeTake { item: ItemId, full: bool },
    /// Creative palette: a full stack of `item` straight to a hotbar slot,
    /// the way `Swap` does it.
    CreativeSend { item: ItemId, hotbar: u8 },
    /// Creative pick-block: put a stack into a hotbar slot and select it.
    CreativePick { item: ItemId },
    /// Survival pick-block: select or bring `item` into the hotbar.
    Pick { item: ItemId },
    Open(Window),
    Close,
    /// Eats one of the held item, if it's food.
    Eat,
}

/// Puts slots in the order of the item table, with stacks as full as they go
/// and no gaps.
fn settle(slots: &mut [Slot]) {
    let mut all: Vec<ItemStack> = slots.iter_mut().filter_map(Option::take).collect();
    all.sort_by_key(|s| (s.item, s.damage, std::cmp::Reverse(s.count)));
    let mut end = 0;
    for mut s in all {
        if let Some(last) = slots[..end].last_mut().and_then(Option::as_mut).filter(|l| l.stacks_with(&s)) {
            let n = last.room().min(s.count);
            last.count += n;
            s.count -= n;
        }
        if s.count > 0 {
            slots[end] = Some(s);
            end += 1;
        }
    }
}

/// The hotbar is yours to arrange. The main part sorts itself: it's always in
/// the order of the item table with stacks as full as they go, and it keeps
/// the stacks of the hotbar full. Chests and holds sort themselves too. See [`Inventory::tidy`].
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct Inventory {
    /// 0..9 hotbar, 9..36 main.
    pub slots: Vec<Slot>,
    pub selected: u8,
    pub cursor: Slot,
    /// The open window's crafting grid (2×2 uses the first four cells).
    pub grid: Vec<Slot>,
    pub window: Window,
    /// Contents of the open chest, furnace or hold (empty when none is).
    pub chest: Vec<Slot>,
}

impl Default for Inventory {
    fn default() -> Self {
        Self { slots: vec![None; SLOTS], selected: 0, cursor: None, grid: vec![None; GRID], window: Window::None, chest: Vec::new() }
    }
}

impl Inventory {
    /// Repairs anything a save or a peer could have broken.
    pub fn sanitize(&mut self) {
        self.slots.resize(SLOTS, None);
        self.grid.resize(GRID, None);
        self.selected = self.selected.min(HOTBAR as u8 - 1);
        let fix = |s: &mut Slot| {
            if let Some(st) = s {
                if !st.item.is_valid() || st.count == 0 {
                    *s = None;
                } else {
                    st.count = st.count.min(st.max_stack());
                }
            }
        };
        self.slots.iter_mut().for_each(fix);
        self.grid.iter_mut().for_each(fix);
        self.chest.truncate(HOLD_MOST);
        self.chest.iter_mut().for_each(fix);
        fix(&mut self.cursor);
        self.tidy();
    }

    /// Puts the main part in order, once the hotbar's stacks have been filled
    /// up from it. An open chest or hold is put in order by itself, but for
    /// slots with a use of their own.
    pub fn tidy(&mut self) {
        let (hotbar, main) = self.slots.split_at_mut(HOTBAR);
        settle(main);
        for cell in main.iter_mut() {
            let Some(s) = cell else { continue };
            for h in hotbar.iter_mut().flatten() {
                if h.stacks_with(s) {
                    let n = h.room().min(s.count);
                    h.count += n;
                    s.count -= n;
                }
            }
            if s.count == 0 {
                *cell = None;
            }
        }
        settle(main);
        let from = self.first_loose();
        settle(&mut self.chest[from..]);
    }

    /// Where the slots of what's open begin that have no use of their own.
    fn first_loose(&self) -> usize {
        match self.window {
            Window::Chest(_) => 0,
            Window::Hold(_, kind) => kind.def().special.min(self.chest.len()),
            _ => self.chest.len(),
        }
    }

    /// Whether a slot is in a part that sorts itself.
    pub fn sorts_itself(&self, r: SlotRef) -> bool {
        match r {
            SlotRef::Inv(i) => i as usize >= HOTBAR,
            SlotRef::Chest(i) => (self.first_loose()..self.chest.len()).contains(&(i as usize)),
            _ => false,
        }
    }

    /// What's in the slot that an action is for, if that's in the main part:
    /// things come in there at any time.
    pub fn aimed_at(&self, action: &InvAction) -> Option<ItemId> {
        match *action {
            InvAction::Click { slot, .. } | InvAction::Swap { slot, .. } | InvAction::DropSlot { slot, .. } if matches!(slot, SlotRef::Inv(i) if i as usize >= HOTBAR) => self.slot(slot).map(|s| s.item),
            _ => None,
        }
    }

    /// Whoever wanted `item` may have done so before something else came in
    /// and moved it along. Finds it where it is now. False if it's gone.
    pub fn aim(&self, action: &mut InvAction, item: Option<ItemId>) -> bool {
        let Some(item) = item else { return true };
        let (InvAction::Click { slot, .. } | InvAction::Swap { slot, .. } | InvAction::DropSlot { slot, .. }) = action else { return true };
        let SlotRef::Inv(at) = slot else { return true };
        let now = (HOTBAR..self.slots.len()).filter(|i| self.slots[*i].is_some_and(|s| s.item == item)).min_by_key(|i| i.abs_diff(*at as usize));
        if let Some(i) = now {
            *at = i as u8;
        }
        now.is_some() || self.cursor.is_some()
    }

    pub fn held(&self) -> Slot {
        self.slots[self.selected as usize]
    }

    /// The tool in hand. One that's flat is no better than none.
    pub fn held_tool(&self) -> Option<ToolSpec> {
        self.held().filter(|s| !s.is_flat()).and_then(|s| s.item.tool())
    }

    pub fn count(&self, item: ItemId) -> u32 {
        self.slots.iter().flatten().filter(|s| s.item == item).map(|s| s.count as u32).sum()
    }

    fn grid_len(&self) -> usize {
        let w = self.window.grid_width();
        w * w
    }

    /// Current crafting result.
    pub fn output(&self) -> Slot {
        let w = self.window.grid_width();
        if w == 0 {
            return None;
        }
        let cells: Vec<Slot> = self.grid[..w * w].to_vec();
        recipe::craft(&cells, w)
    }

    fn slot(&self, r: SlotRef) -> Slot {
        match r {
            SlotRef::Inv(i) => self.slots.get(i as usize).copied().flatten(),
            SlotRef::Grid(i) if (i as usize) < self.grid_len() => self.grid[i as usize],
            SlotRef::Grid(_) => None,
            SlotRef::Output => self.output(),
            SlotRef::Chest(i) => self.chest.get(i as usize).copied().flatten(),
        }
    }

    fn slot_mut(&mut self, r: SlotRef) -> Option<&mut Slot> {
        match r {
            SlotRef::Inv(i) => self.slots.get_mut(i as usize),
            SlotRef::Grid(i) if (i as usize) < self.grid_len() => self.grid.get_mut(i as usize),
            SlotRef::Chest(i) => self.chest.get_mut(i as usize),
            _ => None,
        }
    }

    fn valid(&self, r: SlotRef) -> bool {
        match r {
            SlotRef::Inv(i) => (i as usize) < SLOTS,
            SlotRef::Grid(i) => self.window != Window::None && (i as usize) < self.grid_len(),
            SlotRef::Output => self.window.grid_width() > 0,
            SlotRef::Chest(i) => (i as usize) < self.chest.len(),
        }
    }

    /// Whether `stack` may be put into a slot. Anything can be taken out.
    fn accepts(&self, r: SlotRef, stack: &ItemStack) -> bool {
        match (self.window, r) {
            (_, SlotRef::Output) => false,
            (Window::Furnace(_) | Window::ElectricFurnace(_), SlotRef::Chest(i)) => match i as usize {
                FURNACE_IN => recipe::smelt(stack.item).is_some(),
                FURNACE_FUEL if matches!(self.window, Window::Furnace(_)) => recipe::fuel(stack.item).is_some(),
                _ => false,
            },
            (Window::Hold(_, kind), SlotRef::Chest(i)) => kind.takes(i as usize, stack.item),
            _ => true,
        }
    }

    /// Adds as much of `stack` as fits into the given slots (merging first,
    /// then empty slots). Returns what didn't fit.
    fn insert_into(&mut self, mut stack: ItemStack, order: &[usize]) -> Slot {
        for &i in order {
            if let Some(s) = &mut self.slots[i]
                && s.stacks_with(&stack)
            {
                let n = s.room().min(stack.count);
                s.count += n;
                stack.count -= n;
                if stack.count == 0 {
                    return None;
                }
            }
        }
        for &i in order {
            if self.slots[i].is_none() {
                let n = stack.count.min(stack.max_stack());
                self.slots[i] = Some(stack.with_count(n));
                stack.count -= n;
                if stack.count == 0 {
                    return None;
                }
            }
        }
        Some(stack)
    }

    /// Adds as much of `stack` as fits into a run of slots. Returns the rest.
    pub fn insert_slots(slots: &mut [Slot], mut stack: ItemStack) -> Slot {
        for s in slots.iter_mut().flatten() {
            if !s.stacks_with(&stack) {
                continue;
            }
            let n = s.room().min(stack.count);
            s.count += n;
            stack.count -= n;
            if stack.count == 0 {
                return None;
            }
        }
        match slots.iter_mut().find(|s| s.is_none()) {
            Some(s) => {
                *s = Some(stack);
                None
            }
            None => Some(stack),
        }
    }

    /// Picks up `stack`. Something new goes into a free hotbar slot, and more
    /// of what you have to the rest of it. Returns the remainder.
    pub fn insert(&mut self, stack: ItemStack) -> Slot {
        let order: Vec<usize> = if self.count(stack.item) == 0 { (0..SLOTS).collect() } else { (HOTBAR..SLOTS).chain(0..HOTBAR).collect() };
        // A stack that isn't full yet comes before a free slot, in either.
        let rest = self.insert_into(stack, &order);
        self.tidy();
        rest
    }

    /// Puts `stack` into the main part. Returns the remainder.
    fn put_away(&mut self, stack: ItemStack) -> Slot {
        Self::insert_slots(&mut self.slots[HOTBAR..], stack)
    }

    /// Puts `stack` into a hotbar slot. Returns what's left of it, and what
    /// it took the place of.
    fn send(&mut self, mut stack: ItemStack, hotbar: usize) -> (Slot, Slot) {
        let there = &mut self.slots[hotbar];
        if let Some(t) = there.as_mut().filter(|t| t.stacks_with(&stack)) {
            let n = t.room().min(stack.count);
            t.count += n;
            stack.count -= n;
            return (Some(stack).filter(|s| s.count > 0), None);
        }
        (None, there.replace(stack))
    }

    /// How many of `stack` would fit.
    pub fn room_for(&self, stack: &ItemStack) -> u32 {
        self.slots
            .iter()
            .map(|s| match s {
                None => stack.max_stack() as u32,
                Some(s) if s.stacks_with(stack) => s.room() as u32,
                _ => 0,
            })
            .sum()
    }

    /// Takes one crafted result out of the grid.
    fn consume_grid(&mut self) {
        let n = self.grid_len();
        for cell in &mut self.grid[..n] {
            if let Some(s) = cell {
                s.count -= 1;
                if s.count == 0 {
                    *cell = None;
                }
            }
        }
    }

    /// Takes so many of something, from what's held first. False, and
    /// nothing taken, if there aren't enough.
    pub fn take(&mut self, item: ItemId, mut n: u32) -> bool {
        if self.count(item) < n {
            return false;
        }
        let first = self.selected as usize;
        for i in std::iter::once(first).chain(0..self.slots.len()) {
            if let Some(s) = self.slots[i].as_mut().filter(|s| s.item == item) {
                let some = n.min(s.count as u32);
                s.count -= some as u8;
                n -= some;
                if s.count == 0 {
                    self.slots[i] = None;
                }
            }
        }
        self.tidy();
        true
    }

    /// Places one block from the held slot (survival consumes it).
    pub fn consume_held(&mut self, mode: GameMode) {
        if mode != GameMode::Survival {
            return;
        }
        let i = self.selected as usize;
        if let Some(s) = &mut self.slots[i] {
            s.count -= 1;
            if s.count == 0 {
                self.slots[i] = None;
            }
        }
        self.tidy();
    }

    /// Fills the held bucket or empties it. In creative it stays as it is,
    /// for as many goes as you like.
    pub fn turn_bucket(&mut self, mode: GameMode) {
        let slot = &mut self.slots[self.selected as usize];
        if mode == GameMode::Survival
            && let Some(full) = slot.and_then(|s| s.item.bucket())
        {
            *slot = ItemId::by_name(if full { "bucket" } else { "water_bucket" }).map(|i| ItemStack::new(i, 1));
        }
    }

    /// Wears the held tool by one use. It breaks when worn out, unless it's
    /// only flat, and another like it takes its place if you have one.
    pub fn damage_held(&mut self, mode: GameMode) {
        if mode != GameMode::Survival {
            return;
        }
        let i = self.selected as usize;
        if let Some(s) = &mut self.slots[i]
            && let Some(t) = s.item.tool()
        {
            s.damage = (s.damage + 1).min(t.durability);
            if s.damage >= t.durability && !t.kind.is_charged() {
                let item = s.item;
                let next = (HOTBAR..SLOTS).find(|j| self.slots[*j].is_some_and(|n| n.item == item));
                self.slots[i] = next.and_then(|j| self.slots[j].take());
                self.tidy();
            }
        }
    }

    /// Applies an action. Items that leave the inventory (thrown, or not
    /// fitting back after closing a window) are returned for the caller to
    /// spawn in the world.
    pub fn apply(&mut self, action: &InvAction, mode: GameMode) -> Vec<ItemStack> {
        let dropped = self.act(action, mode);
        self.tidy();
        dropped
    }

    fn act(&mut self, action: &InvAction, mode: GameMode) -> Vec<ItemStack> {
        let mut dropped = Vec::new();
        match *action {
            InvAction::Select(i) => self.selected = i.min(HOTBAR as u8 - 1),
            InvAction::Click { slot, button, shift } => {
                if self.valid(slot) {
                    if shift {
                        self.shift_click(slot);
                    } else {
                        self.click(slot, button);
                    }
                }
            }
            InvAction::Collect { slot } => {
                if self.valid(slot) && slot != SlotRef::Output {
                    self.collect();
                }
            }
            InvAction::Swap { slot, hotbar } => {
                let h = hotbar.min(HOTBAR as u8 - 1);
                if !self.valid(slot) || slot == SlotRef::Inv(h) {
                    return dropped;
                }
                let Some(s) = self.slot(slot) else { return dropped };
                if slot == SlotRef::Output {
                    // All that's made at once has to fit.
                    if self.slots[h as usize].is_some_and(|t| t.stacks_with(&s) && t.room() < s.count) {
                        return dropped;
                    }
                    self.consume_grid();
                }
                let (left, was) = self.send(s, h as usize);
                if let Some(cell) = self.slot_mut(slot) {
                    *cell = left;
                }
                let mut over = was.and_then(|w| self.put_away(w));
                if let SlotRef::Inv(i) = slot
                    && self.slots[i as usize].is_none()
                {
                    self.slots[i as usize] = over.take();
                }
                dropped.extend(over);
            }
            InvAction::DropSlot { slot, all } => {
                if !self.valid(slot) {
                    return dropped;
                }
                if slot == SlotRef::Output {
                    if let Some(out) = self.output() {
                        self.consume_grid();
                        dropped.push(out);
                    }
                } else if let Some(cell) = self.slot_mut(slot)
                    && let Some(s) = cell
                {
                    let n = if all { s.count } else { 1 };
                    dropped.push(s.with_count(n));
                    s.count -= n;
                    if s.count == 0 {
                        *cell = None;
                    }
                }
            }
            InvAction::DropCursor { all } => {
                if let Some(s) = &mut self.cursor {
                    let n = if all { s.count } else { 1 };
                    dropped.push(s.with_count(n));
                    s.count -= n;
                    if s.count == 0 {
                        self.cursor = None;
                    }
                }
            }
            InvAction::DropHeld { all } => {
                let i = self.selected as usize;
                if let Some(s) = &mut self.slots[i] {
                    let n = if all { s.count } else { 1 };
                    dropped.push(s.with_count(n));
                    s.count -= n;
                    if s.count == 0 {
                        self.slots[i] = None;
                    }
                }
            }
            InvAction::Spread { ref slots, one_each } => self.spread(slots, one_each),
            InvAction::CreativeTake { item, full } => {
                if mode == GameMode::Creative && item.is_valid() {
                    if self.cursor.is_some() {
                        self.cursor = None;
                    } else {
                        let n = if full { item.def().max_stack } else { 1 };
                        self.cursor = Some(ItemStack::new(item, n));
                    }
                }
            }
            InvAction::CreativeSend { item, hotbar } => {
                if mode == GameMode::Creative && item.is_valid() {
                    let (_, was) = self.send(ItemStack::new(item, item.def().max_stack), hotbar.min(HOTBAR as u8 - 1) as usize);
                    dropped.extend(was.and_then(|w| self.put_away(w)));
                }
            }
            InvAction::CreativePick { item } => {
                if mode == GameMode::Creative && item.is_valid() {
                    if let Some(i) = self.slots[..HOTBAR].iter().position(|s| s.is_some_and(|s| s.item == item)) {
                        self.selected = i as u8;
                    } else {
                        let i = self.slots[..HOTBAR].iter().position(|s| s.is_none()).unwrap_or(self.selected as usize);
                        self.slots[i] = Some(ItemStack::new(item, item.def().max_stack));
                        self.selected = i as u8;
                    }
                }
            }
            InvAction::Pick { item } => {
                if let Some(i) = self.slots[..HOTBAR].iter().position(|s| s.is_some_and(|s| s.item == item)) {
                    self.selected = i as u8;
                } else if let Some(j) = (HOTBAR..SLOTS).find(|&j| self.slots[j].is_some_and(|s| s.item == item)) {
                    let target =
                        self.slots[..HOTBAR].iter().position(|s| s.is_none()).unwrap_or(self.selected as usize);
                    self.slots.swap(target, j);
                    self.selected = target as u8;
                }
            }
            InvAction::Open(w) => {
                if self.window != w {
                    dropped.extend(self.close());
                    self.window = w;
                }
            }
            InvAction::Close => dropped.extend(self.close()),
            InvAction::Eat => {
                if self.held().is_some_and(|s| s.item.food().is_some()) {
                    self.consume_held(mode);
                }
            }
        }
        dropped
    }

    /// Closes the window, returning the grid and cursor to the inventory.
    /// Whatever doesn't fit is returned to be dropped.
    pub fn close(&mut self) -> Vec<ItemStack> {
        let mut leftovers = Vec::new();
        let items: Vec<ItemStack> = self.grid.iter_mut().filter_map(Option::take).chain(self.cursor.take()).collect();
        for s in items {
            if let Some(rest) = self.insert(s) {
                leftovers.push(rest);
            }
        }
        self.window = Window::None;
        // Whoever owns the chest has already taken its contents back.
        self.chest.clear();
        leftovers
    }

    fn click(&mut self, slot: SlotRef, button: Button) {
        if slot == SlotRef::Output {
            let Some(out) = self.output() else { return };
            match &mut self.cursor {
                None => self.cursor = Some(out),
                Some(c) if c.stacks_with(&out) && c.room() >= out.count => c.count += out.count,
                Some(_) => return,
            }
            self.consume_grid();
            return;
        }
        let cursor = self.cursor;
        if let Some(c) = cursor
            && !self.accepts(slot, &c)
        {
            // Only take from it, onto what's already in hand.
            let mut hand = c;
            if let Some(cell) = self.slot_mut(slot)
                && let Some(s) = cell
                && hand.stacks_with(s)
                && hand.room() > 0
            {
                let n = hand.room().min(s.count);
                hand.count += n;
                s.count -= n;
                if s.count == 0 {
                    *cell = None;
                }
                self.cursor = Some(hand);
            }
            return;
        }
        if let Some(c) = cursor
            && self.sorts_itself(slot)
        {
            // It finds its own place, wherever it's let go of. Only if there's
            // none left does it change places with what's there.
            let n = if button == Button::Left { c.count } else { 1 };
            let from = self.first_loose();
            let part = if let SlotRef::Chest(_) = slot { &mut self.chest[from..] } else { &mut self.slots[HOTBAR..] };
            let left = Self::insert_slots(part, c.with_count(n)).map_or(0, |r| r.count);
            if left < n || self.slot(slot).is_some_and(|s| s.stacks_with(&c)) {
                self.cursor = Some(c.with_count(c.count - n + left)).filter(|c| c.count > 0);
                return;
            }
        }
        let Some(current) = self.slot_mut(slot).map(|c| *c) else { return };
        let (cell, cursor) = match (button, cursor, current) {
            (_, None, None) => return,
            // Pick up everything / half.
            (Button::Left, None, Some(s)) => (None, Some(s)),
            (Button::Right, None, Some(s)) => {
                let take = s.count.div_ceil(2);
                let rest = if s.count > take { Some(s.with_count(s.count - take)) } else { None };
                (rest, Some(s.with_count(take)))
            }
            // Put down everything / one.
            (Button::Left, Some(c), None) => (Some(c), None),
            (Button::Right, Some(c), None) => {
                (Some(c.with_count(1)), if c.count > 1 { Some(c.with_count(c.count - 1)) } else { None })
            }
            (button, Some(c), Some(s)) if s.stacks_with(&c) => {
                let n = match button {
                    Button::Left => s.room().min(c.count),
                    Button::Right => s.room().min(1),
                };
                (Some(s.with_count(s.count + n)), if c.count > n { Some(c.with_count(c.count - n)) } else { None })
            }
            // Different items: swap.
            (_, Some(c), Some(s)) => (Some(c), Some(s)),
        };
        *self.slot_mut(slot).unwrap() = cell;
        self.cursor = cursor;
    }

    fn shift_click(&mut self, slot: SlotRef) {
        match slot {
            SlotRef::Output => {
                // Craft as many as fit.
                while let Some(out) = self.output() {
                    if self.room_for(&out) < out.count as u32 {
                        break;
                    }
                    self.consume_grid();
                    let rest = self.insert(out);
                    debug_assert!(rest.is_none());
                }
            }
            SlotRef::Grid(i) => {
                if let Some(s) = self.grid[i as usize].take() {
                    self.grid[i as usize] = self.insert(s);
                }
            }
            SlotRef::Chest(i) => {
                if let Some(s) = self.chest[i as usize].take() {
                    self.chest[i as usize] = self.insert(s);
                }
            }
            SlotRef::Inv(i) => {
                let i = i as usize;
                let Some(s) = self.slots[i].take() else { return };
                if let Window::Furnace(_) | Window::ElectricFurnace(_) = self.window {
                    // To be smelted if it can be, or else to burn.
                    let to = [FURNACE_IN, FURNACE_FUEL].into_iter().find(|c| self.accepts(SlotRef::Chest(*c as u8), &s));
                    if let Some(c) = to.filter(|c| *c < self.chest.len()) {
                        self.slots[i] = Self::insert_slots(&mut self.chest[c..=c], s);
                        return;
                    }
                } else if !self.chest.is_empty() {
                    // What has a slot of its own goes there first.
                    let special = self.first_loose();
                    let own = (0..special).find(|c| self.accepts(SlotRef::Chest(*c as u8), &s));
                    let left = match own {
                        Some(c) => Self::insert_slots(&mut self.chest[c..=c], s),
                        None => Some(s),
                    };
                    self.slots[i] = left.and_then(|s| Self::insert_slots(&mut self.chest[special..], s));
                    return;
                }
                // Hotbar <-> main.
                let order: Vec<usize> = if i < HOTBAR { (HOTBAR..SLOTS).collect() } else { (0..HOTBAR).collect() };
                self.slots[i] = self.insert_into(s, &order);
            }
        }
    }

    fn collect(&mut self) {
        let Some(mut c) = self.cursor else { return };
        let grid = self.grid_len();
        // Partial stacks first, like taking change before notes.
        for pass in 0..2 {
            let refs: Vec<SlotRef> =
                (0..grid as u8)
                    .map(SlotRef::Grid)
                    .chain((0..self.chest.len() as u8).map(SlotRef::Chest))
                    .chain((0..SLOTS as u8).map(SlotRef::Inv))
                    .collect();
            for r in refs {
                if c.room() == 0 {
                    break;
                }
                let cell = self.slot_mut(r).unwrap();
                if let Some(s) = cell
                    && c.stacks_with(s)
                    && (pass == 1 || s.count < s.max_stack())
                {
                    let n = c.room().min(s.count);
                    c.count += n;
                    s.count -= n;
                    if s.count == 0 {
                        *cell = None;
                    }
                }
            }
        }
        self.cursor = Some(c);
    }

    fn spread(&mut self, slots: &[SlotRef], one_each: bool) {
        let Some(c) = self.cursor else { return };
        let mut targets: Vec<SlotRef> = Vec::new();
        for &r in slots {
            if !self.accepts(r, &c) || !self.valid(r) || self.sorts_itself(r) || targets.contains(&r) {
                continue;
            }
            match self.slot(r) {
                None => targets.push(r),
                Some(s) if s.stacks_with(&c) && s.room() > 0 => targets.push(r),
                _ => {}
            }
        }
        if targets.is_empty() {
            return;
        }
        let per = if one_each { 1 } else { (c.count as usize / targets.len()).max(1) as u8 };
        let mut left = c.count;
        for r in targets {
            if left == 0 {
                break;
            }
            let cell = self.slot_mut(r).unwrap();
            let have = cell.map_or(0, |s| s.count);
            let n = per.min(left).min(c.max_stack() - have);
            *cell = Some(c.with_count(have + n));
            left -= n;
        }
        self.cursor = if left > 0 { Some(c.with_count(left)) } else { None };
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::item::STACK;

    fn item(name: &str) -> ItemId {
        ItemId::by_name(name).unwrap()
    }

    fn stack(name: &str, n: u8) -> ItemStack {
        ItemStack::new(item(name), n)
    }

    fn click(inv: &mut Inventory, slot: SlotRef, button: Button) {
        inv.apply(&InvAction::Click { slot, button, shift: false }, GameMode::Survival);
    }

    #[test]
    fn insert_merges_then_fills_hotbar_first() {
        let mut inv = Inventory::default();
        inv.slots[3] = Some(stack("dirt", 60));
        assert_eq!(inv.insert(stack("dirt", 10)), None);
        assert_eq!(inv.slots[3], Some(stack("dirt", 70)));
        // Only something new takes a free slot of the hotbar.
        assert_eq!(inv.insert(stack("dirt", 40)), None);
        assert_eq!((inv.slots[3], inv.slots[HOTBAR], inv.slots[0]), (Some(stack("dirt", 100)), Some(stack("dirt", 10)), None));
        // Tools never stack.
        inv.insert(stack("wooden_axe", 1));
        inv.insert(stack("wooden_axe", 1));
        assert_eq!(inv.count(item("wooden_axe")), 2);
        // Full inventory returns the remainder.
        let mut full = Inventory::default();
        for s in &mut full.slots {
            *s = Some(stack("stone", STACK));
        }
        assert_eq!(full.insert(stack("dirt", 5)), Some(stack("dirt", 5)));
        assert_eq!(full.room_for(&stack("stone", 1)), 0);
    }

    #[test]
    fn clicks_pick_up_split_place_merge_and_swap() {
        let mut inv = Inventory::default();
        inv.slots[0] = Some(stack("dirt", 10));
        inv.slots[1] = Some(stack("sand", 5));
        click(&mut inv, SlotRef::Inv(0), Button::Right); // take half
        assert_eq!((inv.cursor, inv.slots[0]), (Some(stack("dirt", 5)), Some(stack("dirt", 5))));
        click(&mut inv, SlotRef::Inv(2), Button::Right); // place one
        assert_eq!((inv.cursor.unwrap().count, inv.slots[2].unwrap().count), (4, 1));
        click(&mut inv, SlotRef::Inv(0), Button::Left); // merge the rest
        assert_eq!((inv.cursor, inv.slots[0].unwrap().count), (None, 9));
        click(&mut inv, SlotRef::Inv(0), Button::Left); // pick up
        click(&mut inv, SlotRef::Inv(1), Button::Left); // swap with sand
        assert_eq!((inv.cursor, inv.slots[1]), (Some(stack("sand", 5)), Some(stack("dirt", 9))));
        // Double-click gathers matching stacks onto the cursor.
        inv.cursor = Some(stack("dirt", 1));
        inv.apply(&InvAction::Collect { slot: SlotRef::Inv(4) }, GameMode::Survival);
        assert_eq!(inv.cursor.unwrap().count, 11);
        assert_eq!(inv.count(item("dirt")), 0);
    }

    #[test]
    fn crafting_consumes_ingredients_and_shift_crafts_all() {
        let mut inv = Inventory::default();
        inv.apply(&InvAction::Open(Window::Inventory), GameMode::Survival);
        inv.grid[0] = Some(stack("log", 3));
        assert_eq!(inv.output(), Some(stack("planks", 4)));
        click(&mut inv, SlotRef::Output, Button::Left);
        assert_eq!((inv.cursor, inv.grid[0].unwrap().count), (Some(stack("planks", 4)), 2));
        click(&mut inv, SlotRef::Output, Button::Left); // stacks onto the cursor
        assert_eq!(inv.cursor.unwrap().count, 8);
        inv.apply(&InvAction::Click { slot: SlotRef::Output, button: Button::Left, shift: true }, GameMode::Survival);
        assert_eq!(inv.grid[0], None);
        assert_eq!(inv.count(item("planks")), 4);
        // Closing returns the cursor and grid to the inventory.
        inv.grid[1] = Some(stack("stick", 2));
        let dropped = inv.apply(&InvAction::Close, GameMode::Survival);
        assert!(dropped.is_empty());
        assert_eq!(inv.count(item("planks")), 12);
        assert_eq!(inv.count(item("stick")), 2);
        assert_eq!(inv.window, Window::None);
    }

    #[test]
    fn spread_distributes_evenly_or_one_each() {
        let mut inv = Inventory { cursor: Some(stack("cobblestone", 10)), ..Default::default() };
        let slots = vec![SlotRef::Inv(0), SlotRef::Inv(1), SlotRef::Inv(2)];
        inv.apply(&InvAction::Spread { slots: slots.clone(), one_each: false }, GameMode::Survival);
        assert_eq!(inv.slots[..3].iter().map(|s| s.unwrap().count).collect::<Vec<_>>(), [3, 3, 3]);
        assert_eq!(inv.cursor.unwrap().count, 1);
        inv.cursor = Some(stack("cobblestone", 2));
        inv.apply(&InvAction::Spread { slots, one_each: true }, GameMode::Survival);
        assert_eq!(inv.slots[..3].iter().map(|s| s.unwrap().count).collect::<Vec<_>>(), [4, 4, 3]);
        assert_eq!(inv.cursor, None);
    }

    #[test]
    fn shift_moves_between_hotbar_and_main_and_drops_leave() {
        let mut inv = Inventory::default();
        inv.slots[0] = Some(stack("planks", 20));
        inv.apply(&InvAction::Click { slot: SlotRef::Inv(0), button: Button::Left, shift: true }, GameMode::Survival);
        assert_eq!((inv.slots[0], inv.slots[HOTBAR]), (None, Some(stack("planks", 20))));
        inv.apply(&InvAction::Swap { slot: SlotRef::Inv(HOTBAR as u8), hotbar: 4 }, GameMode::Survival);
        assert_eq!(inv.slots[4], Some(stack("planks", 20)));
        inv.selected = 4;
        let d = inv.apply(&InvAction::DropHeld { all: false }, GameMode::Survival);
        assert_eq!((d, inv.held().unwrap().count), (vec![stack("planks", 1)], 19));
        let d = inv.apply(&InvAction::DropHeld { all: true }, GameMode::Survival);
        assert_eq!((d[0].count, inv.held()), (19, None));
    }

    #[test]
    fn creative_actions_only_work_in_creative_and_tools_wear_out() {
        let mut inv = Inventory::default();
        let lamp = item("lantern");
        inv.apply(&InvAction::CreativeTake { item: lamp, full: true }, GameMode::Survival);
        assert_eq!(inv.cursor, None);
        inv.apply(&InvAction::CreativeTake { item: lamp, full: true }, GameMode::Creative);
        assert_eq!(inv.cursor, Some(stack("lantern", STACK)));
        inv.apply(&InvAction::CreativeTake { item: lamp, full: true }, GameMode::Creative);
        assert_eq!(inv.cursor, None, "clicking the palette with a stack destroys it");
        inv.apply(&InvAction::CreativePick { item: lamp }, GameMode::Creative);
        assert_eq!(inv.held().unwrap().item, lamp);

        let mut inv = Inventory::default();
        inv.slots[0] = Some(stack("wooden_shovel", 1));
        let durability = item("wooden_shovel").tool().unwrap().durability;
        for _ in 0..durability - 1 {
            inv.damage_held(GameMode::Survival);
        }
        assert!(inv.held().is_some());
        inv.damage_held(GameMode::Creative);
        assert!(inv.held().is_some(), "creative doesn't wear tools");
        inv.damage_held(GameMode::Survival);
        assert!(inv.held().is_none(), "worn-out tools break");

        // What runs on a charge goes flat instead, and does no more than bare
        // hands till it's filled again.
        inv.slots[0] = Some(stack("drill", 1));
        for _ in 0..item("drill").tool().unwrap().durability {
            assert!(inv.held_tool().is_some());
            inv.damage_held(GameMode::Survival);
        }
        inv.damage_held(GameMode::Survival);
        assert!(inv.held().unwrap().is_flat() && inv.held_tool().is_none());
    }

    fn names(slots: &[Slot]) -> Vec<(&'static str, u8)> {
        slots.iter().flatten().map(|s| (s.item.def().name, s.count)).collect()
    }

    #[test]
    fn everything_stacks_to_a_hundred_or_not_at_all() {
        for i in ItemId::all() {
            assert!([1, 100].contains(&i.def().max_stack), "{}", i.def().name);
        }
    }

    #[test]
    fn the_main_part_sorts_itself() {
        let survival = GameMode::Survival;
        let mut inv = Inventory::default();
        inv.slots[0] = Some(stack("torch", 95));
        for (i, (name, n)) in [("bread", 3), ("dirt", 70), ("iron_axe", 1), ("coal", 8), ("torch", 9), ("dirt", 60)].into_iter().enumerate() {
            inv.slots[HOTBAR + i * 4] = Some(stack(name, n));
        }
        let whole = |inv: &Inventory| ItemId::all().map(|i| inv.count(i)).collect::<Vec<_>>();
        let had = whole(&inv);
        inv.tidy();
        // The kinds go in order, with no gaps, and the hotbar is filled up.
        assert_eq!(names(&inv.slots), [("torch", 100), ("dirt", 100), ("dirt", 30), ("torch", 4), ("coal", 8), ("bread", 3), ("iron_axe", 1)]);
        assert!(inv.slots[HOTBAR..HOTBAR + 6].iter().all(Option::is_some));
        assert_eq!(whole(&inv), had, "nothing lost");
        let once = inv.clone();
        inv.tidy();
        assert_eq!(inv, once);

        // Whatever's used from the hotbar comes back out of the rest.
        for _ in 0..3 {
            inv.consume_held(survival);
        }
        assert_eq!((inv.slots[0], inv.count(item("torch"))), (Some(stack("torch", 100)), 101));

        // It doesn't matter where in it something's let go of.
        inv.cursor = Some(stack("sand", 7));
        click(&mut inv, SlotRef::Inv(35), Button::Right);
        assert_eq!((inv.cursor, inv.slots[HOTBAR + 2]), (Some(stack("sand", 6)), Some(stack("sand", 1))));
        click(&mut inv, SlotRef::Inv(9), Button::Left);
        assert_eq!((inv.cursor, inv.slots[HOTBAR + 2]), (None, Some(stack("sand", 7))));
        inv.cursor = Some(stack("clay", 9));
        inv.apply(&InvAction::Spread { slots: vec![SlotRef::Inv(20), SlotRef::Inv(4), SlotRef::Inv(21)], one_each: false }, survival);
        assert_eq!((inv.cursor, inv.slots[4]), (None, Some(stack("clay", 9))), "only the hotbar is for spreading over");

        // Only when it's full does what's in hand change places.
        for s in &mut inv.slots[HOTBAR..] {
            *s = Some(stack("stone", STACK));
        }
        inv.cursor = Some(stack("gravel", 2));
        click(&mut inv, SlotRef::Inv(30), Button::Left);
        assert_eq!((inv.cursor, inv.slots[HOTBAR]), (Some(stack("stone", STACK)), Some(stack("gravel", 2))));
    }

    #[test]
    fn chests_and_cargo_sort_themselves_too() {
        let survival = GameMode::Survival;
        let mut inv = Inventory { window: Window::Chest(IVec3::ZERO), chest: vec![None; CHEST], ..Default::default() };
        inv.chest[20] = Some(stack("bread", 3));
        inv.chest[4] = Some(stack("dirt", 60));
        inv.chest[9] = Some(stack("dirt", 70));
        inv.slots[0] = Some(stack("dirt", 5));
        inv.cursor = Some(stack("coal", 8));
        click(&mut inv, SlotRef::Chest(26), Button::Left);
        assert_eq!((names(&inv.chest), inv.cursor), (vec![("dirt", 100), ("dirt", 30), ("coal", 8), ("bread", 3)], None));
        assert!(inv.chest[..4].iter().all(Option::is_some));
        assert_eq!(inv.slots[0], Some(stack("dirt", 5)), "a chest doesn't fill up the hotbar");
        // Full of other things, it changes places with what's in hand.
        inv.chest.fill(Some(stack("stone", STACK)));
        inv.cursor = Some(stack("coal", 8));
        click(&mut inv, SlotRef::Chest(5), Button::Left);
        assert_eq!((inv.cursor, inv.chest[CHEST - 1]), (Some(stack("stone", STACK)), Some(stack("coal", 8))));

        // What burns, or is shot, stays where it's needed.
        let mut inv = Inventory { window: Window::Hold(1, RideKind::Balloon), chest: vec![None; 5], ..Default::default() };
        inv.chest[0] = Some(stack("coal", 2));
        inv.chest[3] = Some(stack("coal", 9));
        inv.chest[4] = Some(stack("dirt", 1));
        inv.tidy();
        assert_eq!(names(&inv.chest), [("coal", 2), ("dirt", 1), ("coal", 9)]);
        assert!(!inv.sorts_itself(SlotRef::Chest(0)) && inv.sorts_itself(SlotRef::Chest(1)) && !inv.sorts_itself(SlotRef::Chest(5)));
        // A furnace isn't for keeping things in.
        let mut inv = Inventory { window: Window::Furnace(IVec3::ZERO), chest: vec![None, Some(stack("coal", 2)), Some(stack("copper", 1))], ..Default::default() };
        let was = inv.chest.clone();
        inv.apply(&InvAction::Select(3), survival);
        assert_eq!(inv.chest, was);
    }

    #[test]
    fn number_keys_send_things_to_the_hotbar() {
        let swap = |inv: &mut Inventory, slot, hotbar| inv.apply(&InvAction::Swap { slot, hotbar }, GameMode::Survival);
        let mut inv = Inventory::default();
        inv.slots[2] = Some(stack("sand", 5));
        inv.slots[HOTBAR] = Some(stack("coal", 30));
        assert!(swap(&mut inv, SlotRef::Inv(HOTBAR as u8), 2).is_empty());
        assert_eq!((inv.slots[2], names(&inv.slots[HOTBAR..])), (Some(stack("coal", 30)), vec![("sand", 5)]), "what was there is put away");
        // The same from one hotbar slot to another, and onto more of the same.
        inv.slots[7] = Some(stack("coal", 90));
        assert!(swap(&mut inv, SlotRef::Inv(2), 7).is_empty());
        assert_eq!((inv.slots[7], inv.slots[2]), (Some(stack("coal", 100)), Some(stack("coal", 20))));
        // There's nothing to send from an empty slot.
        let before = inv.clone();
        assert!(swap(&mut inv, SlotRef::Inv(30), 7).is_empty());
        assert_eq!(inv, before);

        // Out of a chest with no room left, what was there is thrown out.
        for s in &mut inv.slots[HOTBAR..] {
            *s = Some(stack("stone", STACK));
        }
        inv.window = Window::Chest(IVec3::ZERO);
        inv.chest = vec![Some(stack("bread", 4)); CHEST];
        assert_eq!(swap(&mut inv, SlotRef::Chest(3), 7), [stack("coal", 100)]);
        assert_eq!((inv.slots[7], inv.chest[3]), (Some(stack("bread", 4)), None));
        // Within the hotbar it takes the place that has come free instead.
        assert!(swap(&mut inv, SlotRef::Inv(7), 2).is_empty());
        assert_eq!((inv.slots[2], inv.slots[7]), (Some(stack("bread", 4)), Some(stack("coal", 20))));

        // What's crafted goes there too, one lot at a time.
        let mut inv = Inventory::default();
        inv.apply(&InvAction::Open(Window::Inventory), GameMode::Survival);
        inv.grid[0] = Some(stack("log", 3));
        inv.slots[1] = Some(stack("dirt", 1));
        swap(&mut inv, SlotRef::Output, 1);
        swap(&mut inv, SlotRef::Output, 1);
        assert_eq!((inv.slots[1], inv.grid[0], inv.count(item("dirt"))), (Some(stack("planks", 8)), Some(stack("log", 1)), 1));
        inv.slots[1] = Some(stack("planks", 98));
        swap(&mut inv, SlotRef::Output, 1);
        assert_eq!((inv.slots[1], inv.grid[0]), (Some(stack("planks", 98)), Some(stack("log", 1))), "it wouldn't all fit");

        // And whole stacks of anything, for building with.
        let mut inv = Inventory::default();
        inv.slots[1] = Some(stack("dirt", 1));
        let send = InvAction::CreativeSend { item: item("marble"), hotbar: 1 };
        inv.apply(&send, GameMode::Survival);
        assert_eq!(inv.slots[1], Some(stack("dirt", 1)));
        inv.apply(&send, GameMode::Creative);
        assert_eq!(names(&inv.slots), [("marble", STACK), ("dirt", 1)]);
    }

    #[test]
    fn an_action_finds_what_it_was_for() {
        let mut inv = Inventory::default();
        inv.slots[HOTBAR] = Some(stack("coal", 5));
        let mut drop = InvAction::DropSlot { slot: SlotRef::Inv(HOTBAR as u8), all: true };
        let item_ = inv.aimed_at(&drop);
        assert_eq!(item_, Some(item("coal")));
        // Something comes in ahead of it.
        inv.slots[HOTBAR + 5] = Some(stack("dirt", 5));
        inv.tidy();
        assert!(inv.aim(&mut drop, item_));
        assert_eq!(inv.apply(&drop, GameMode::Survival), [stack("coal", 5)]);
        assert!(!inv.aim(&mut drop, item_), "it's gone");
    }

    #[test]
    fn a_broken_tool_is_replaced_by_the_next() {
        let mut inv = Inventory::default();
        let axe = stack("stone_axe", 1);
        let last = item("stone_axe").tool().unwrap().durability - 1;
        inv.slots[0] = Some(ItemStack { damage: last, ..axe });
        inv.slots[HOTBAR] = Some(ItemStack { damage: 50, ..axe });
        inv.slots[HOTBAR + 1] = Some(axe);
        inv.tidy();
        inv.damage_held(GameMode::Survival);
        assert_eq!((inv.held(), inv.count(item("stone_axe"))), (Some(axe), 2));
    }

    #[test]
    fn invalid_refs_are_ignored() {
        let mut inv = Inventory::default();
        inv.slots[0] = Some(stack("dirt", 1));
        // No window open: grid and output don't exist.
        click(&mut inv, SlotRef::Grid(0), Button::Left);
        click(&mut inv, SlotRef::Output, Button::Left);
        click(&mut inv, SlotRef::Inv(200), Button::Left);
        inv.apply(&InvAction::Swap { slot: SlotRef::Grid(8), hotbar: 0 }, GameMode::Survival);
        assert_eq!(inv.slots[0], Some(stack("dirt", 1)));
        assert_eq!(inv.cursor, None);
    }

    #[test]
    fn a_hold_keeps_its_first_slot_for_fuel() {
        use crate::ride::HOLD_FUEL;
        let mut inv = Inventory { chest: vec![None; 3], window: Window::Hold(1, RideKind::Balloon), ..Default::default() };
        inv.slots[0] = Some(stack("dirt", 3));
        inv.slots[1] = Some(stack("coal", STACK));
        inv.slots[2] = Some(stack("coal", 5));
        for i in 0..3 {
            inv.apply(&InvAction::Click { slot: SlotRef::Inv(i), button: Button::Left, shift: true }, GameMode::Survival);
        }
        assert_eq!(inv.chest, [Some(stack("coal", STACK)), Some(stack("dirt", 3)), Some(stack("coal", 5))]);
        inv.chest[HOLD_FUEL] = None;
        inv.cursor = Some(stack("dirt", 1));
        click(&mut inv, SlotRef::Chest(HOLD_FUEL as u8), Button::Left);
        assert_eq!((inv.chest[HOLD_FUEL], inv.cursor), (None, Some(stack("dirt", 1))));
    }

    #[test]
    fn furnace_slots_only_take_what_belongs_in_them() {
        let mut inv = Inventory { chest: vec![None; FURNACE], window: Window::Furnace(IVec3::ZERO), ..Default::default() };
        inv.slots[0] = Some(stack("raw_iron", 5));
        inv.slots[1] = Some(stack("coal", 9));
        inv.slots[2] = Some(stack("dirt", 3));
        for i in 0..3 {
            inv.apply(&InvAction::Click { slot: SlotRef::Inv(i), button: Button::Left, shift: true }, GameMode::Survival);
        }
        assert_eq!((inv.chest[FURNACE_IN], inv.chest[FURNACE_FUEL]), (Some(stack("raw_iron", 5)), Some(stack("coal", 9))));
        assert_eq!(inv.count(item("dirt")), 3, "dirt stays with you");
        inv.cursor = Some(stack("dirt", 1));
        for i in 0..3 {
            click(&mut inv, SlotRef::Chest(i), Button::Left);
        }
        assert_eq!(inv.cursor, Some(stack("dirt", 1)));
        // What came out can be gathered onto more of the same, not put back.
        inv.chest[FURNACE_OUT] = Some(stack("iron", 4));
        inv.cursor = Some(stack("iron", 2));
        click(&mut inv, SlotRef::Chest(FURNACE_OUT as u8), Button::Left);
        assert_eq!((inv.cursor, inv.chest[FURNACE_OUT]), (Some(stack("iron", 6)), None));
        click(&mut inv, SlotRef::Chest(FURNACE_OUT as u8), Button::Left);
        assert_eq!(inv.cursor, Some(stack("iron", 6)));
    }
}
