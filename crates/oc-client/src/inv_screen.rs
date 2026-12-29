//! Inventory, crafting table and creative screens.
//!
//! Screens turn mouse and keyboard input into [`InvAction`]s; the game
//! predicts them locally and sends them to the server, which applies the
//! same deterministic logic. Layout is shared by input handling and drawing.

use std::time::{Duration, Instant};

use glam::IVec3;
use oc_core::inventory::{Button, CHEST, FURNACE_FUEL, FURNACE_IN, FURNACE_OUT, HOTBAR, SLOTS};
use oc_core::{GameMode, InvAction, Inventory, ItemId, ItemStack, SlotRef};
use oc_protocol::FurnaceState;
use winit::keyboard::KeyCode;

use crate::fx::ItemArt;
use crate::gui::{self, Rect};
use crate::input::Input;
use crate::render::ui::UiBatch;
use crate::settings::{Action, Settings};

const SLOT: f32 = 18.0;
const PANEL_W: f32 = 9.0 * SLOT + 14.0;
const PALETTE_ROWS: usize = 5;
const DOUBLE_CLICK: Duration = Duration::from_millis(300);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenKind {
    /// The player's inventory with the 2×2 crafting grid.
    Inventory,
    /// A crafting table's 3×3 grid.
    Table(IVec3),
    /// A chest's 27 slots.
    Chest(IVec3),
    /// A furnace: what goes in, its fuel, and what comes out.
    Furnace(IVec3),
    /// The creative item palette.
    Creative,
}

/// What a screen asks the game to do.
#[derive(Clone, Debug, PartialEq)]
pub enum ScreenOut {
    Inv(InvAction),
    Close,
    Switch(ScreenKind),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Slot(SlotRef),
    Palette(ItemId),
    Tab(ScreenKind),
}

struct Layout {
    panel: Rect,
    title: (f32, f32, &'static str),
    targets: Vec<(Target, Rect)>,
    /// Where to draw the crafting arrow, if any.
    arrow: Option<(f32, f32)>,
    /// The flame between a furnace's fuel and what's cooking.
    flame: Option<(f32, f32)>,
    /// Second caption above the inventory rows.
    inv_label: Option<(f32, f32)>,
    /// Total palette rows (for the scrollbar).
    palette_rows: usize,
    scrollbar: Option<Rect>,
}

struct Drag {
    button: Button,
    start: SlotRef,
    slots: Vec<SlotRef>,
}

pub struct InvScreen {
    pub kind: ScreenKind,
    drag: Option<Drag>,
    last_click: Option<(SlotRef, Instant)>,
    /// First visible palette row.
    scroll: usize,
}

fn palette_items() -> Vec<ItemId> {
    ItemId::all().collect()
}

impl InvScreen {
    pub fn new(kind: ScreenKind) -> Self {
        Self { kind, drag: None, last_click: None, scroll: 0 }
    }

    fn layout(&self, s: f32, w: f32, h: f32, mode: GameMode) -> Layout {
        let u = |v: f32| v * s;
        let ph = match self.kind {
            ScreenKind::Creative => 18.0 + PALETTE_ROWS as f32 * SLOT + 8.0 + SLOT + 7.0,
            _ => 167.0,
        };
        let panel = Rect::new(((w - u(PANEL_W)) / 2.0).round(), ((h - u(ph)) / 2.0).round(), u(PANEL_W), u(ph));
        let (px, py) = (panel.x, panel.y);
        let slot_rect = |x: f32, y: f32| Rect::new(px + u(x), py + u(y), u(SLOT), u(SLOT));
        let mut targets = Vec::new();
        let mut arrow = None;
        let mut flame = None;
        let mut inv_label = None;
        let mut palette_rows = 0;
        let mut scrollbar = None;
        // Main inventory rows, then the hotbar, at a given top.
        let inventory_rows = |targets: &mut Vec<(Target, Rect)>, top: f32| {
            for row in 0..3 {
                for col in 0..9 {
                    let i = HOTBAR + row * 9 + col;
                    targets.push((Target::Slot(SlotRef::Inv(i as u8)), slot_rect(7.0 + col as f32 * SLOT, top + row as f32 * SLOT)));
                }
            }
            for col in 0..9 {
                targets.push((Target::Slot(SlotRef::Inv(col as u8)), slot_rect(7.0 + col as f32 * SLOT, top + 58.0)));
            }
        };
        let title = match self.kind {
            ScreenKind::Inventory => {
                for i in 0..4 {
                    let (cx, cy) = ((i % 2) as f32, (i / 2) as f32);
                    targets.push((Target::Slot(SlotRef::Grid(i as u8)), slot_rect(88.0 + cx * SLOT, 20.0 + cy * SLOT)));
                }
                targets.push((Target::Slot(SlotRef::Output), slot_rect(146.0, 29.0)));
                arrow = Some((px + u(127.0), py + u(34.0)));
                inv_label = Some((px + u(8.0), py + u(73.0)));
                inventory_rows(&mut targets, 84.0);
                (px + u(8.0), py + u(7.0), "Crafting")
            }
            ScreenKind::Table(_) => {
                for i in 0..9 {
                    let (cx, cy) = ((i % 3) as f32, (i / 3) as f32);
                    targets.push((Target::Slot(SlotRef::Grid(i as u8)), slot_rect(30.0 + cx * SLOT, 17.0 + cy * SLOT)));
                }
                targets.push((Target::Slot(SlotRef::Output), slot_rect(124.0, 35.0)));
                arrow = Some((px + u(97.0), py + u(40.0)));
                inv_label = Some((px + u(8.0), py + u(73.0)));
                inventory_rows(&mut targets, 84.0);
                (px + u(8.0), py + u(6.0), "Crafting Table")
            }
            ScreenKind::Chest(_) => {
                for i in 0..CHEST {
                    let (cx, cy) = ((i % 9) as f32, (i / 9) as f32);
                    targets.push((Target::Slot(SlotRef::Chest(i as u8)), slot_rect(7.0 + cx * SLOT, 17.0 + cy * SLOT)));
                }
                inv_label = Some((px + u(8.0), py + u(73.0)));
                inventory_rows(&mut targets, 84.0);
                (px + u(8.0), py + u(6.0), "Chest")
            }
            ScreenKind::Furnace(_) => {
                for (i, x, y) in [(FURNACE_IN, 57.0, 15.0), (FURNACE_FUEL, 57.0, 51.0), (FURNACE_OUT, 117.0, 33.0)] {
                    targets.push((Target::Slot(SlotRef::Chest(i as u8)), slot_rect(x, y)));
                }
                arrow = Some((px + u(87.0), py + u(38.0)));
                flame = Some((px + u(61.0), py + u(34.0)));
                inv_label = Some((px + u(8.0), py + u(73.0)));
                inventory_rows(&mut targets, 84.0);
                (px + u(8.0), py + u(6.0), "Furnace")
            }
            ScreenKind::Creative => {
                let items = palette_items();
                palette_rows = items.len().div_ceil(9);
                for (k, item) in items.iter().enumerate().skip(self.scroll * 9).take(PALETTE_ROWS * 9) {
                    let k = k - self.scroll * 9;
                    let (col, row) = ((k % 9) as f32, (k / 9) as f32);
                    targets.push((Target::Palette(*item), slot_rect(7.0 + col * SLOT, 18.0 + row * SLOT)));
                }
                if palette_rows > PALETTE_ROWS {
                    scrollbar = Some(Rect::new(px + u(PANEL_W - 5.0), py + u(18.0), u(3.0), u(PALETTE_ROWS as f32 * SLOT)));
                }
                let top = 18.0 + PALETTE_ROWS as f32 * SLOT + 8.0;
                for col in 0..9 {
                    targets.push((Target::Slot(SlotRef::Inv(col as u8)), slot_rect(7.0 + col as f32 * SLOT, top)));
                }
                (px + u(8.0), py + u(6.0), "Items")
            }
        };
        // Creative players can flip between the palette and their inventory.
        if mode == GameMode::Creative && !matches!(self.kind, ScreenKind::Table(_) | ScreenKind::Chest(_) | ScreenKind::Furnace(_)) {
            let tab_w = u(80.0);
            let tabs = [(ScreenKind::Creative, 0.0), (ScreenKind::Inventory, 1.0)];
            for (kind, i) in tabs {
                let r = Rect::new(px + i * (tab_w + u(2.0)), py - u(15.0), tab_w, u(14.0));
                targets.push((Target::Tab(kind), r));
            }
        }
        Layout { panel, title, targets, arrow, flame, inv_label, palette_rows, scrollbar }
    }

    /// Slots things only come out of.
    fn is_output(&self, slot: SlotRef) -> bool {
        slot == SlotRef::Output || matches!(self.kind, ScreenKind::Furnace(_)) && slot == SlotRef::Chest(FURNACE_OUT as u8)
    }

    fn hovered(layout: &Layout, cursor: (f32, f32)) -> Option<Target> {
        layout.targets.iter().find(|(_, r)| r.contains(cursor)).map(|(t, _)| *t)
    }

    /// Turns this frame's input into actions.
    pub fn handle(&mut self, input: &Input, st: &Settings, inv: &Inventory, mode: GameMode, s: f32, w: f32, h: f32) -> Vec<ScreenOut> {
        let mut out = Vec::new();
        let layout = self.layout(s, w, h, mode);
        let hover = Self::hovered(&layout, input.cursor);
        let click = |slot, button, shift| ScreenOut::Inv(InvAction::Click { slot, button, shift });

        if input.action_pressed(st, Action::Inventory) && self.drag.is_none() {
            out.push(ScreenOut::Close);
            return out;
        }
        if self.kind == ScreenKind::Creative && input.scroll != 0.0 {
            let max = layout.palette_rows.saturating_sub(PALETTE_ROWS);
            let step = if input.scroll > 0.0 { -1 } else { 1 };
            self.scroll = (self.scroll as i32 + step).clamp(0, max as i32) as usize;
        }
        // Number keys swap the hovered slot with a hotbar slot; the drop
        // key throws from it.
        if let Some(Target::Slot(slot)) = hover {
            const DIGITS: [KeyCode; 9] = [
                KeyCode::Digit1,
                KeyCode::Digit2,
                KeyCode::Digit3,
                KeyCode::Digit4,
                KeyCode::Digit5,
                KeyCode::Digit6,
                KeyCode::Digit7,
                KeyCode::Digit8,
                KeyCode::Digit9,
            ];
            for (i, k) in DIGITS.iter().enumerate() {
                if input.pressed(*k) {
                    out.push(ScreenOut::Inv(InvAction::Swap { slot, hotbar: i as u8 }));
                }
            }
            if input.action_pressed(st, Action::Drop) {
                out.push(ScreenOut::Inv(InvAction::DropSlot { slot, all: input.modifiers.ctrl || input.modifiers.logo }));
            }
        }

        // Dragging a stack across slots spreads it.
        let over_output = matches!(hover, Some(Target::Slot(r)) if self.is_output(r));
        if let Some(drag) = &mut self.drag {
            if let Some(Target::Slot(r)) = hover
                && !over_output
                && !drag.slots.contains(&r)
            {
                drag.slots.push(r);
            }
            let b = if drag.button == Button::Left { 0 } else { 1 };
            if !input.mouse_held[b] {
                let drag = self.drag.take().unwrap();
                if drag.slots.len() > 1 {
                    out.push(ScreenOut::Inv(InvAction::Spread { slots: drag.slots, one_each: drag.button == Button::Right }));
                } else {
                    out.push(click(drag.start, drag.button, false));
                }
            }
            return out;
        }

        for (b, button) in [(0usize, Button::Left), (1, Button::Right)] {
            if !input.mouse_pressed[b] {
                continue;
            }
            let shift = input.modifiers.shift;
            match hover {
                Some(Target::Tab(kind)) => {
                    if kind != self.kind {
                        out.push(ScreenOut::Switch(kind));
                    }
                }
                Some(Target::Palette(item)) => {
                    out.push(ScreenOut::Inv(InvAction::CreativeTake { item, full: button == Button::Left || shift }));
                }
                Some(Target::Slot(slot)) => {
                    let now = Instant::now();
                    let double = button == Button::Left
                        && !shift
                        && inv.cursor.is_some()
                        && self.last_click.is_some_and(|(r, t)| r == slot && now - t < DOUBLE_CLICK);
                    if double {
                        out.push(ScreenOut::Inv(InvAction::Collect { slot }));
                        self.last_click = None;
                    } else if shift {
                        out.push(click(slot, button, true));
                    } else if inv.cursor.is_some() && !self.is_output(slot) {
                        self.drag = Some(Drag { button, start: slot, slots: vec![slot] });
                        self.last_click = Some((slot, now));
                    } else {
                        out.push(click(slot, button, false));
                        self.last_click = Some((slot, now));
                    }
                }
                None => {
                    if inv.cursor.is_some() && !layout.panel.contains(input.cursor) {
                        out.push(ScreenOut::Inv(InvAction::DropCursor { all: button == Button::Left }));
                    }
                }
            }
            break;
        }
        out
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, ui: &mut UiBatch, inv: &Inventory, furnace: &FurnaceState, mode: GameMode, art: &ItemArt, cursor: (f32, f32), s: f32, w: f32, h: f32) {
        let layout = self.layout(s, w, h, mode);
        ui.rect(0.0, 0.0, w, h, [4, 6, 10, 150]);
        let p = layout.panel;
        ui.rect(p.x - s, p.y - s, p.w + 2.0 * s, p.h + 2.0 * s, [12, 14, 20, 255]);
        ui.gradient(p.x, p.y, p.w, p.h, [58, 64, 78, 250], [42, 46, 58, 250]);
        ui.rect(p.x, p.y, p.w, s, [255, 255, 255, 30]);
        let (tx, ty, title) = layout.title;
        ui.label(tx, ty, s, gui::TEXT, title);
        if let Some((x, y)) = layout.inv_label {
            ui.label(x, y, s, gui::MUTED, "Inventory");
        }
        if let Some((x, y)) = layout.arrow {
            // A chunky right-pointing arrow.
            let c = [200, 206, 220, 255];
            ui.rect(x, y + 3.0 * s, 10.0 * s, 3.0 * s, c);
            for i in 0..5 {
                let fi = i as f32;
                ui.rect(x + (10.0 + fi) * s, y + fi * s - s, s, (10.0 - 2.0 * fi) * s + s, c);
            }
        }
        if let (Some((x, y)), Some((ax, ay))) = (layout.flame, layout.arrow) {
            // How far along it is, under the arrow.
            ui.rect(ax, ay + 14.0 * s, 16.0 * s, 2.0 * s, [20, 22, 30, 255]);
            ui.rect(ax, ay + 14.0 * s, (16.0 * furnace.done.clamp(0.0, 1.0) * s).round(), 2.0 * s, gui::ACCENT);
            // The fire burns down, and goes from orange to white when blown hot.
            let rows = [1u8, 3, 3, 5, 7, 7, 9, 9, 9, 7];
            let left = (furnace.fire.clamp(0.0, 1.0) * rows.len() as f32).ceil() as usize;
            for (i, w) in rows.iter().enumerate() {
                let lit = rows.len() - i <= left;
                let c = match (lit, furnace.hot) {
                    (false, _) => [34, 37, 48, 255],
                    (true, true) => [255, 244, 214, 255],
                    (true, false) => [248, (206 - i * 9) as u8, 74, 255],
                };
                ui.rect(x + (5.0 - *w as f32 / 2.0) * s, y + (4.0 + i as f32) * s, *w as f32 * s, s, c);
            }
            if furnace.wants_heat && !furnace.hot {
                ui.label(x + 32.0 * s, y + 24.0 * s, s * 0.75, gui::WARN, "Hotter: pump a bellows beside it");
            }
        }
        let hover = Self::hovered(&layout, cursor);
        let dragging: &[SlotRef] = self.drag.as_ref().map_or(&[], |d| &d.slots);
        for (target, r) in &layout.targets {
            match target {
                Target::Tab(kind) => {
                    let active = *kind == self.kind;
                    let bg = if active { [58, 64, 78, 250] } else { [30, 34, 44, 230] };
                    ui.rect(r.x, r.y, r.w, r.h, bg);
                    let label = if *kind == ScreenKind::Creative { "Items" } else { "Inventory" };
                    let tw = UiBatch::text_width(label, s);
                    let color = if active { gui::TEXT } else { gui::MUTED };
                    ui.label(r.x + (r.w - tw) / 2.0, r.y + 3.0 * s, s, color, label);
                    continue;
                }
                Target::Slot(slot) if self.is_output(*slot) => {
                    // The output slot is a little larger and framed.
                    ui.rect(r.x - 3.0 * s, r.y - 3.0 * s, r.w + 6.0 * s, r.h + 6.0 * s, [24, 26, 34, 255]);
                }
                _ => {}
            }
            slot_frame(ui, r, s);
            let stack = match target {
                Target::Slot(slot) => slot_stack(inv, *slot),
                Target::Palette(item) => Some(ItemStack::new(*item, 1)),
                Target::Tab(_) => None,
            };
            if let Some(st) = stack {
                art.stack(ui, r.x + s, r.y + s, r.w - 2.0 * s, s, &st);
            }
            let highlighted = Some(*target) == hover || matches!(target, Target::Slot(sr) if dragging.contains(sr));
            if highlighted {
                ui.rect(r.x + s, r.y + s, r.w - 2.0 * s, r.h - 2.0 * s, [255, 255, 255, 70]);
            }
        }
        if let Some(sb) = layout.scrollbar {
            ui.rect(sb.x, sb.y, sb.w, sb.h, [20, 22, 30, 255]);
            let total = layout.palette_rows as f32;
            let th = sb.h * PALETTE_ROWS as f32 / total;
            let ty = sb.y + (sb.h - th) * self.scroll as f32 / (total - PALETTE_ROWS as f32).max(1.0);
            ui.rect(sb.x, ty, sb.w, th, [150, 160, 180, 255]);
        }

        // Tooltip for the hovered stack, when not carrying anything.
        if inv.cursor.is_none() {
            let hovered_stack = match hover {
                Some(Target::Slot(slot)) => slot_stack(inv, slot),
                Some(Target::Palette(item)) => Some(ItemStack::new(item, 1)),
                _ => None,
            };
            if let Some(st) = hovered_stack {
                tooltip(ui, &st, cursor, s, w);
            }
        }
        // The carried stack follows the mouse.
        if let Some(c) = inv.cursor {
            let size = 16.0 * s;
            art.stack(ui, cursor.0 - size / 2.0, cursor.1 - size / 2.0, size, s, &c);
        }
    }
}

fn slot_stack(inv: &Inventory, slot: SlotRef) -> Option<ItemStack> {
    match slot {
        SlotRef::Inv(i) if (i as usize) < SLOTS => inv.slots[i as usize],
        SlotRef::Grid(i) => inv.grid.get(i as usize).copied().flatten(),
        SlotRef::Output => inv.output(),
        SlotRef::Chest(i) => inv.chest.get(i as usize).copied().flatten(),
        _ => None,
    }
}

/// A recessed slot.
pub fn slot_frame(ui: &mut UiBatch, r: &Rect, s: f32) {
    ui.rect(r.x, r.y, r.w, r.h, [26, 28, 36, 255]);
    ui.rect(r.x + s, r.y + s, r.w - 2.0 * s, r.h - 2.0 * s, [72, 78, 94, 255]);
    ui.rect(r.x + s, r.y + r.h - 2.0 * s, r.w - 2.0 * s, s, [96, 104, 122, 255]);
}

fn tooltip(ui: &mut UiBatch, st: &ItemStack, cursor: (f32, f32), s: f32, w: f32) {
    let mut lines = vec![st.item.def().display.to_string()];
    if let Some(t) = st.item.tool() {
        lines.push(format!("Durability {} / {}", t.durability - st.damage, t.durability));
    }
    if let Some(n) = st.item.food() {
        lines.push(format!("Food: restores {n}"));
    }
    let width = lines.iter().map(|l| UiBatch::text_width(l, s)).fold(0.0, f32::max) + 8.0 * s;
    let height = lines.len() as f32 * 10.0 * s + 4.0 * s;
    let x = (cursor.0 + 10.0 * s).min(w - width - 2.0 * s);
    let y = cursor.1 - 14.0 * s;
    ui.rect(x, y, width, height, [16, 10, 24, 240]);
    ui.outline(x, y, width, height, s, [90, 60, 160, 255]);
    for (i, l) in lines.iter().enumerate() {
        let color = if i == 0 { gui::WHITE } else { gui::MUTED };
        ui.label(x + 4.0 * s, y + 3.0 * s + i as f32 * 10.0 * s, s, color, l);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn press(input: &mut Input, b: usize, at: (f32, f32)) {
        input.cursor = at;
        input.mouse(b, true);
    }

    fn center_of(screen: &InvScreen, slot: SlotRef, mode: GameMode) -> (f32, f32) {
        let l = screen.layout(2.0, 1280.0, 720.0, mode);
        let r = l.targets.iter().find(|(t, _)| *t == Target::Slot(slot)).unwrap().1;
        (r.x + r.w / 2.0, r.y + r.h / 2.0)
    }

    #[test]
    fn clicks_drags_and_closing_become_actions() {
        let st = Settings::default();
        let mut screen = InvScreen::new(ScreenKind::Inventory);
        let mut inv = Inventory::default();
        let mut input = Input::default();
        let mode = GameMode::Survival;

        // A plain click on a slot with nothing held clicks immediately.
        press(&mut input, 0, center_of(&screen, SlotRef::Inv(9), mode));
        let out = screen.handle(&input, &st, &inv, mode, 2.0, 1280.0, 720.0);
        assert_eq!(out, vec![ScreenOut::Inv(InvAction::Click { slot: SlotRef::Inv(9), button: Button::Left, shift: false })]);
        input.end_frame();
        input.mouse(0, false);
        input.end_frame();

        // Holding a stack, press-drag-release over two grid cells spreads it.
        inv.cursor = Some(ItemStack::new(ItemId::by_name("planks").unwrap(), 8));
        press(&mut input, 1, center_of(&screen, SlotRef::Grid(0), mode));
        assert!(screen.handle(&input, &st, &inv, mode, 2.0, 1280.0, 720.0).is_empty());
        input.end_frame();
        input.cursor = center_of(&screen, SlotRef::Grid(1), mode);
        assert!(screen.handle(&input, &st, &inv, mode, 2.0, 1280.0, 720.0).is_empty());
        input.mouse(1, false);
        let out = screen.handle(&input, &st, &inv, mode, 2.0, 1280.0, 720.0);
        assert_eq!(
            out,
            vec![ScreenOut::Inv(InvAction::Spread { slots: vec![SlotRef::Grid(0), SlotRef::Grid(1)], one_each: true })]
        );
        input.end_frame();

        // Clicking outside the panel throws the held stack.
        press(&mut input, 0, (2.0, 2.0));
        let out = screen.handle(&input, &st, &inv, mode, 2.0, 1280.0, 720.0);
        assert_eq!(out, vec![ScreenOut::Inv(InvAction::DropCursor { all: true })]);
        input.mouse(0, false);
        input.end_frame();

        // The inventory key closes.
        input.key(KeyCode::KeyE, true, false);
        let out = screen.handle(&input, &st, &inv, mode, 2.0, 1280.0, 720.0);
        assert_eq!(out, vec![ScreenOut::Close]);
    }

    #[test]
    fn nothing_is_set_down_where_the_furnace_gives() {
        let st = Settings::default();
        let mut screen = InvScreen::new(ScreenKind::Furnace(IVec3::ZERO));
        let inv = Inventory { cursor: Some(ItemStack::new(ItemId::by_name("coal").unwrap(), 8)), ..Default::default() };
        let mut input = Input::default();
        let slot = SlotRef::Chest(FURNACE_OUT as u8);
        press(&mut input, 0, center_of(&screen, slot, GameMode::Survival));
        let out = screen.handle(&input, &st, &inv, GameMode::Survival, 2.0, 1280.0, 720.0);
        assert_eq!(out, vec![ScreenOut::Inv(InvAction::Click { slot, button: Button::Left, shift: false })], "it only takes");
    }

    #[test]
    fn creative_palette_hands_out_stacks() {
        let st = Settings::default();
        let mut screen = InvScreen::new(ScreenKind::Creative);
        let inv = Inventory::default();
        let mut input = Input::default();
        let l = screen.layout(2.0, 1280.0, 720.0, GameMode::Creative);
        let (target, r) = l.targets.iter().find(|(t, _)| matches!(t, Target::Palette(_))).copied().unwrap();
        press(&mut input, 0, (r.x + 2.0, r.y + 2.0));
        let out = screen.handle(&input, &st, &inv, GameMode::Creative, 2.0, 1280.0, 720.0);
        let Target::Palette(item) = target else { unreachable!() };
        assert_eq!(out, vec![ScreenOut::Inv(InvAction::CreativeTake { item, full: true })]);
        assert!(l.targets.iter().any(|(t, _)| *t == Target::Tab(ScreenKind::Inventory)));
    }
}
