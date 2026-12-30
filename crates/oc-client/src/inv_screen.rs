//! Inventory, crafting table and creative screens.
//!
//! Screens turn mouse and keyboard input into [`InvAction`]s; the game
//! predicts them locally and sends them to the server, which applies the
//! same deterministic logic. Layout is shared by input handling and drawing.

use std::time::{Duration, Instant};

use glam::IVec3;
use oc_core::cannon::{BAG, CARGO, POWDER};
use oc_core::ride::HOLD_FUEL;
use oc_core::inventory::{Button, CHEST, FURNACE_FUEL, FURNACE_IN, FURNACE_OUT, HOTBAR, SLOTS};
use oc_core::{GameMode, InvAction, Inventory, ItemId, ItemStack, RideKind, SlotRef};
use oc_protocol::{EntityId, FurnaceState};
use winit::keyboard::KeyCode;

use crate::card::{Card, text};
use crate::fx::ItemArt;
use crate::gui::{self, Clipboard, FieldLook, Rect, TextEdit, draw_field};
use crate::input::Input;
use crate::render::ui::{UiBatch, icon};
use crate::sound::{self, Sfx};
use crate::settings::{Action, Settings};

const SLOT: f32 = 18.0;
const PANEL_W: f32 = 9.0 * SLOT + 14.0;
const PALETTE_ROWS: usize = 5;
/// How much taller a cannon's screen is than a chest's.
const TALLER: f32 = 24.0;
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
    ElectricFurnace(IVec3),
    /// What goes along in a ride: its fuel or the like, and cargo.
    Hold(EntityId, RideKind),
    /// The creative item palette.
    Creative,
    /// The field guide, which looks after itself: see `field_guide`.
    Guide,
}

impl ScreenKind {
    /// Whether it shows what's in your pack, which the server keeps open.
    pub fn is_window(self) -> bool {
        !matches!(self, ScreenKind::Creative | ScreenKind::Guide)
    }
}

/// A tab above a screen.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Tab {
    pub kind: ScreenKind,
    icon: char,
    pub name: &'static str,
}

/// The tabs over a panel. Creative players have the palette besides.
pub fn tabs(mode: GameMode, panel: &Rect, s: f32) -> Vec<(Tab, Rect)> {
    let all = [(ScreenKind::Creative, icon::CARGO, "Items"), (ScreenKind::Inventory, icon::BAG, "Inventory"), (ScreenKind::Guide, icon::GUIDE, "Field guide")];
    let mut x = panel.x;
    let shown = all.into_iter().filter(|(k, ..)| *k != ScreenKind::Creative || mode == GameMode::Creative);
    shown
        .map(|(kind, icon, name)| {
            let r = Rect::new(x, panel.y - 17.0 * s, 24.0 * s, 17.0 * s);
            x += r.w + 2.0 * s;
            (Tab { kind, icon, name }, r)
        })
        .collect()
}

pub fn draw_tabs(ui: &mut UiBatch, open: ScreenKind, mode: GameMode, panel: &Rect, s: f32) {
    for (tab, r) in tabs(mode, panel, s) {
        let active = tab.kind == open;
        // The open one is a part of the board under it.
        let r = if active { r } else { Rect::new(r.x, r.y + 2.0 * s, r.w, r.h - 3.0 * s) };
        gui::tab(ui, r, s, active);
        ui.label((r.x + (r.w - 7.0 * s) / 2.0).round(), r.y + 5.0 * s, s, if active { gui::ACCENT } else { gui::MUTED }, &String::from(tab.icon));
    }
}

/// Dims the world, and draws a screen's panel over it.
pub fn back_drop(ui: &mut UiBatch, p: &Rect, s: f32, w: f32, h: f32) {
    ui.rect(0.0, 0.0, w, h, [16, 13, 18, 150]);
    gui::board(ui, *p, s);
}

/// A bar beside `shown` of `total` rows, scrolled down by `scroll`.
pub fn scrollbar(ui: &mut UiBatch, r: &Rect, s: f32, scroll: usize, shown: usize, total: usize) {
    gui::scroll_bar(ui, *r, s, scroll as f32 / total.saturating_sub(shown).max(1) as f32, shown as f32 / total as f32);
}

/// What a screen asks the game to do.
#[derive(Clone, Debug, PartialEq)]
pub enum ScreenOut {
    Inv(InvAction),
    Close,
    Switch(ScreenKind),
    /// Look something up in the field guide, or just open it.
    LookUp(Option<ItemId>),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Target {
    Slot(SlotRef),
    Palette(ItemId),
    /// The box to search in, and what empties it.
    Search,
    Clear,
    Tab(Tab),
}

struct Layout {
    panel: Rect,
    title: (f32, f32, &'static str),
    targets: Vec<(Target, Rect)>,
    /// Where to draw the crafting arrow, if any.
    arrow: Option<(f32, f32)>,
    /// The flame between a furnace's fuel and what's cooking.
    flame: Option<(f32, f32)>,
    /// What goes in slots of their own, shown faintly while they're empty.
    ghosts: Vec<(SlotRef, &'static str)>,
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
    /// What the mouse was over.
    over: Option<Target>,
    search: Search,
}

/// The creative palette's search. It takes what's typed from the start, till
/// something else is clicked.
struct Search {
    edit: TextEdit,
    focused: bool,
    /// Not until the key that opened the screen is let go of, or it would
    /// type itself while it's held.
    ready: bool,
    since: Instant,
}

/// The items whose names have all the words in them, or parts of words. The
/// closest come first, and otherwise they keep their order.
fn matching(search: &str) -> Vec<ItemId> {
    let search = search.to_lowercase();
    let words: Vec<&str> = search.split_whitespace().collect();
    let rank = |i: &ItemId| {
        let name = i.def().display.to_lowercase();
        if !words.iter().all(|w| name.contains(w)) {
            return None;
        }
        let begins = words.iter().all(|w| name.split(' ').any(|n| n.starts_with(w)));
        Some(if name.starts_with(search.trim()) { 0 } else if begins { 1 } else { 2 })
    };
    let mut found: Vec<(u8, ItemId)> = ItemId::all().filter_map(|i| Some((rank(&i)?, i))).collect();
    found.sort_by_key(|f| f.0);
    found.into_iter().map(|f| f.1).collect()
}

impl InvScreen {
    pub fn new(kind: ScreenKind) -> Self {
        let search = Search { edit: TextEdit::new("", 32), focused: kind == ScreenKind::Creative, ready: false, since: Instant::now() };
        Self { kind, drag: None, last_click: None, scroll: 0, over: None, search }
    }

    /// Searches the palette for something.
    pub fn search(&mut self, text: &str) {
        self.search.edit.set(text);
        self.search.since = Instant::now();
        self.scroll = 0;
    }

    /// Types into the search box. The number keys send things to the hotbar
    /// even so: no item has a number in its name.
    pub fn type_search(&mut self, input: &Input, clipboard: &mut Clipboard) {
        self.search.ready |= !input.pressed_keys().is_empty();
        if !self.search.focused || !self.search.ready || input.text.contains(|c: char| c.is_ascii_digit()) {
            return;
        }
        if input.pressed(KeyCode::Enter) || input.pressed(KeyCode::NumpadEnter) {
            self.search.focused = false;
            return;
        }
        let was = self.search.edit.caret();
        if self.search.edit.handle(input, clipboard) {
            self.scroll = 0;
            self.search.since = Instant::now();
            sound::play(Sfx::Type);
        } else if was != self.search.edit.caret() {
            self.search.since = Instant::now();
        }
    }

    /// Whether what was just typed is for the search box, and works nothing
    /// else.
    pub fn takes_typing(&self, input: &Input) -> bool {
        self.search.focused && !input.text.is_empty()
    }

    fn layout(&self, s: f32, w: f32, h: f32, mode: GameMode) -> Layout {
        let u = |v: f32| v * s;
        let ph = match self.kind {
            ScreenKind::Creative => 18.0 + PALETTE_ROWS as f32 * SLOT + 8.0 + SLOT + 7.0,
            ScreenKind::Hold(_, RideKind::Cannon | RideKind::ElectricCannon) => 167.0 + TALLER,
            _ => 167.0,
        };
        let panel = Rect::new(((w - u(PANEL_W)) / 2.0).round(), ((h - u(ph)) / 2.0).round(), u(PANEL_W), u(ph));
        let (px, py) = (panel.x, panel.y);
        let slot_rect = |x: f32, y: f32| Rect::new(px + u(x), py + u(y), u(SLOT), u(SLOT));
        let mut targets = Vec::new();
        let mut arrow = None;
        let mut flame = None;
        let mut ghosts = Vec::new();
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
                inventory_rows(&mut targets, 84.0);
                (px + u(8.0), py + u(6.0), "Crafting")
            }
            ScreenKind::Chest(_) => {
                for i in 0..CHEST {
                    let (cx, cy) = ((i % 9) as f32, (i / 9) as f32);
                    targets.push((Target::Slot(SlotRef::Chest(i as u8)), slot_rect(7.0 + cx * SLOT, 17.0 + cy * SLOT)));
                }
                inventory_rows(&mut targets, 84.0);
                (px + u(8.0), py + u(6.0), "Chest")
            }
            ScreenKind::Furnace(_) | ScreenKind::ElectricFurnace(_) => {
                let electric = matches!(self.kind, ScreenKind::ElectricFurnace(_));
                for (i, x, y) in [(FURNACE_IN, 57.0, 15.0), (FURNACE_FUEL, 57.0, 51.0), (FURNACE_OUT, 117.0, 33.0)] {
                    if electric && i == FURNACE_FUEL {
                        continue;
                    }
                    targets.push((Target::Slot(SlotRef::Chest(i as u8)), slot_rect(x, y)));
                }
                ghosts.push((SlotRef::Chest(FURNACE_FUEL as u8), "coal"));
                arrow = Some((px + u(87.0), py + u(38.0)));
                flame = Some((px + u(61.0), py + u(34.0)));
                inventory_rows(&mut targets, 84.0);
                (px + u(8.0), py + u(6.0), if electric { "Electric Furnace" } else { "Furnace" })
            }
            ScreenKind::Hold(_, kind @ (RideKind::Cannon | RideKind::ElectricCannon | RideKind::Bag)) => {
                let (first, down) = if kind.is_cannon() { (CARGO, TALLER) } else { (0, 0.0) };
                if kind.is_cannon() {
                    // An electric one takes no powder.
                    let bag = if kind == RideKind::Cannon { 29.0 } else { 7.0 };
                    if kind == RideKind::Cannon {
                        targets.push((Target::Slot(SlotRef::Chest(POWDER as u8)), slot_rect(7.0, 17.0)));
                        ghosts.push((SlotRef::Chest(POWDER as u8), "powder"));
                    }
                    targets.push((Target::Slot(SlotRef::Chest(BAG as u8)), slot_rect(bag, 17.0)));
                    ghosts.push((SlotRef::Chest(BAG as u8), "cargo_bag"));
                }
                for i in 0..CHEST {
                    let (cx, cy) = ((i % 9) as f32, (i / 9) as f32);
                    targets.push((Target::Slot(SlotRef::Chest((first + i) as u8)), slot_rect(7.0 + cx * SLOT, 17.0 + down + cy * SLOT)));
                }
                inventory_rows(&mut targets, 84.0 + down);
                (px + u(8.0), py + u(6.0), kind.def().display)
            }
            ScreenKind::Hold(_, kind) => {
                targets.push((Target::Slot(SlotRef::Chest(HOLD_FUEL as u8)), slot_rect(7.0, 17.0)));
                ghosts.push((SlotRef::Chest(HOLD_FUEL as u8), "coal"));
                for i in 0..9 {
                    targets.push((Target::Slot(SlotRef::Chest(i as u8 + 1)), slot_rect(7.0 + i as f32 * SLOT, 44.0)));
                }
                inventory_rows(&mut targets, 84.0);
                (px + u(8.0), py + u(6.0), kind.def().display)
            }
            ScreenKind::Creative => {
                let field = Rect::new(px + u(62.0), py + u(3.0), u(PANEL_W - 7.0 - 62.0), u(13.0));
                if !self.search.edit.text.is_empty() {
                    targets.push((Target::Clear, Rect::new(field.x + field.w - u(13.0), field.y, u(13.0), field.h)));
                }
                targets.push((Target::Search, field));
                let items = matching(&self.search.edit.text);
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
            ScreenKind::Guide => (px, py, ""),
        };
        if self.has_tabs() {
            targets.extend(tabs(mode, &panel, s).into_iter().map(|(t, r)| (Target::Tab(t), r)));
        }
        Layout { panel, title, targets, arrow, flame, ghosts, palette_rows, scrollbar }
    }

    fn has_tabs(&self) -> bool {
        matches!(self.kind, ScreenKind::Creative | ScreenKind::Inventory)
    }

    /// Slots things only come out of.
    fn is_output(&self, slot: SlotRef) -> bool {
        slot == SlotRef::Output || matches!(self.kind, ScreenKind::Furnace(_) | ScreenKind::ElectricFurnace(_)) && slot == SlotRef::Chest(FURNACE_OUT as u8)
    }

    fn hovered(layout: &Layout, cursor: (f32, f32)) -> Option<Target> {
        layout.targets.iter().find(|(_, r)| r.contains(cursor)).map(|(t, _)| *t)
    }

    /// Turns this frame's input into actions.
    pub fn handle(&mut self, input: &Input, st: &Settings, inv: &Inventory, mode: GameMode, s: f32, w: f32, h: f32) -> Vec<ScreenOut> {
        let mut out = Vec::new();
        let layout = self.layout(s, w, h, mode);
        let hover = Self::hovered(&layout, input.cursor);
        if hover != self.over {
            self.over = hover;
            if hover.is_some() {
                sound::play(Sfx::Hover);
            }
        }
        let click = |slot, button, shift| ScreenOut::Inv(InvAction::Click { slot, button, shift });

        let typing = self.takes_typing(input);
        if input.action_pressed(st, Action::Inventory) && !typing && self.drag.is_none() {
            out.push(ScreenOut::Close);
            return out;
        }
        if input.action_pressed(st, Action::Guide) && !typing && self.drag.is_none() {
            out.push(ScreenOut::LookUp(hover_stack(inv, hover).map(|s| s.item)));
            return out;
        }
        if self.kind == ScreenKind::Creative && input.scroll != 0.0 {
            let max = layout.palette_rows.saturating_sub(PALETTE_ROWS);
            let step = if input.scroll > 0.0 { -1 } else { 1 };
            let to = (self.scroll as i32 + step).clamp(0, max as i32) as usize;
            if to != std::mem::replace(&mut self.scroll, to) {
                sound::play(Sfx::Tick);
            }
        }
        // Number keys send what's under the mouse to the hotbar; the drop key
        // throws it.
        if hover_stack(inv, hover).is_some() {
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
                let hotbar = i as u8;
                match hover {
                    Some(Target::Slot(slot)) if input.pressed(*k) => out.push(ScreenOut::Inv(InvAction::Swap { slot, hotbar })),
                    Some(Target::Palette(item)) if input.pressed(*k) => out.push(ScreenOut::Inv(InvAction::CreativeSend { item, hotbar })),
                    _ => {}
                }
            }
            if let Some(Target::Slot(slot)) = hover
                && input.action_pressed(st, Action::Drop)
                && !typing
            {
                out.push(ScreenOut::Inv(InvAction::DropSlot { slot, all: input.modifiers.ctrl || input.modifiers.logo }));
            }
        }

        // Dragging a stack across slots spreads it.
        let over_output = matches!(hover, Some(Target::Slot(r)) if self.is_output(r));
        if let Some(drag) = &mut self.drag {
            if let Some(Target::Slot(r)) = hover
                && !over_output
                && !inv.sorts_itself(r)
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
            let search = matches!(hover, Some(Target::Search | Target::Clear));
            if search != self.search.focused && self.kind == ScreenKind::Creative {
                self.search.focused = search;
                self.search.since = Instant::now();
            }
            match hover {
                Some(Target::Search) => {}
                Some(Target::Clear) => {
                    self.search("");
                    sound::play(Sfx::Type);
                }
                Some(Target::Tab(tab)) => {
                    if tab.kind != self.kind {
                        out.push(ScreenOut::Switch(tab.kind));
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
                    } else if inv.cursor.is_some() && !self.is_output(slot) && !inv.sorts_itself(slot) {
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
        back_drop(ui, &layout.panel, s, w, h);
        if self.has_tabs() {
            draw_tabs(ui, self.kind, mode, &layout.panel, s);
        }
        let (tx, ty, title) = layout.title;
        ui.label(tx, ty, s, gui::TEXT, title);
        if let Some((x, y)) = layout.arrow {
            crate::field_guide::arrow(ui, x, y, s);
        }
        if let (Some((x, y)), Some((ax, ay))) = (layout.flame, layout.arrow) {
            // How far along it is, under the arrow.
            gui::bar(ui, Rect::new(ax - s, ay + 13.0 * s, 20.0 * s, 4.0 * s), s, furnace.done, gui::ACCENT);
            if matches!(self.kind, ScreenKind::ElectricFurnace(_)) {
                // How much of its power it gets.
                let level = furnace.fire.clamp(0.0, 1.0);
                let c = if level >= 0.995 { gui::GOOD } else { gui::WARN };
                let i = if level < 0.005 { icon::UNPLUG } else { icon::BOLT };
                ui.label(x + 2.0 * s, y + 4.0 * s, s, c, &String::from(i));
                gui::bar(ui, Rect::new(x - 4.0 * s, y + 18.0 * s, 18.0 * s, 4.0 * s), s, level, c);
            } else {
                // The fire burns down, and goes from orange to white when blown hot.
                let rows = [1u8, 3, 3, 5, 7, 7, 9, 9, 9, 7];
                let left = (furnace.fire.clamp(0.0, 1.0) * rows.len() as f32).ceil() as usize;
                for (i, w) in rows.iter().enumerate() {
                    let lit = rows.len() - i <= left;
                    let c = match (lit, furnace.hot) {
                        (false, _) => [40, 36, 43, 255],
                        (true, true) => [255, 244, 214, 255],
                        (true, false) => [248, (206 - i * 9) as u8, 74, 255],
                    };
                    ui.rect(x + (5.0 - *w as f32 / 2.0) * s, y + (4.0 + i as f32) * s, *w as f32 * s, s, c);
                }
                if furnace.wants_heat && !furnace.hot {
                    // It takes a bellows, which steel is made with.
                    if let Some(b) = ItemId::by_name("bellows") {
                        ui.label(x + 27.0 * s, y + 25.0 * s, s, gui::WARN, &String::from(icon::WARN));
                        art.icon(ui, x + 37.0 * s, y + 21.0 * s, 14.0 * s, b, 255);
                    }
                }
            }
        }
        let hover = Self::hovered(&layout, cursor);
        if self.kind == ScreenKind::Creative {
            // The places stay when there's nothing to fill them.
            let found = layout.targets.iter().filter(|(t, _)| matches!(t, Target::Palette(_))).count();
            for i in found..PALETTE_ROWS * 9 {
                let (col, row) = ((i % 9) as f32, (i / 9) as f32);
                slot_frame(ui, &Rect::new(layout.panel.x + (7.0 + col * SLOT) * s, layout.panel.y + (18.0 + row * SLOT) * s, SLOT * s, SLOT * s), s);
            }
        }
        let dragging: &[SlotRef] = self.drag.as_ref().map_or(&[], |d| &d.slots);
        for (target, r) in &layout.targets {
            match target {
                Target::Tab(_) => continue,
                Target::Search => {
                    let hovered = matches!(hover, Some(Target::Search | Target::Clear));
                    let look = FieldLook { focused: self.search.focused, hovered, since: self.search.since, pad: (13.0, 13.0), placeholder: "Search" };
                    draw_field(ui, *r, s, &self.search.edit, look);
                    ui.text(r.x + 4.0 * s, r.y + 3.0 * s, s, gui::MUTED, &String::from(icon::SEARCH));
                    if !self.search.edit.text.is_empty() {
                        let c = if hover == Some(Target::Clear) { gui::TEXT } else { gui::MUTED };
                        ui.text(r.x + r.w - 10.0 * s, r.y + 3.0 * s, s, c, &String::from(icon::CROSS));
                    }
                    continue;
                }
                Target::Clear => continue,
                // What comes out has a little more room.
                Target::Slot(slot) if self.is_output(*slot) => gui::well(ui, Rect::new(r.x - 3.0 * s, r.y - 3.0 * s, r.w + 5.0 * s, r.h + 5.0 * s), s),
                _ => slot_frame(ui, r, s),
            }
            let stack = match target {
                Target::Slot(slot) => slot_stack(inv, *slot),
                Target::Palette(item) => Some(ItemStack::new(*item, 1)),
                _ => None,
            };
            if let Some(st) = stack {
                art.stack(ui, r.x + s, r.y + s, r.w - 2.0 * s, s, &st);
            } else if let Some(i) = layout.ghosts.iter().find(|g| *target == Target::Slot(g.0)).and_then(|g| ItemId::by_name(g.1)) {
                art.icon(ui, r.x + s, r.y + s, r.w - 2.0 * s, i, 60);
            }
            // What's let go of over a part that sorts itself goes wherever it
            // belongs there, so all of it lights up.
            let part = match hover {
                Some(Target::Slot(r)) if inv.cursor.is_some() && inv.sorts_itself(r) => Some(std::mem::discriminant(&r)),
                _ => None,
            };
            let highlighted = match target {
                Target::Slot(r) if part.is_some() => inv.sorts_itself(*r) && part == Some(std::mem::discriminant(r)),
                Target::Slot(r) if dragging.contains(r) => true,
                _ => Some(*target) == hover,
            };
            if highlighted {
                ui.rect(r.x + s, r.y + s, r.w - 2.0 * s, r.h - 2.0 * s, [255, 244, 226, 60]);
            }
        }
        if let Some(sb) = layout.scrollbar {
            scrollbar(ui, &sb, s, self.scroll, PALETTE_ROWS, layout.palette_rows);
        }

        // Tooltip for the hovered stack, when not carrying anything.
        if let (None, Some(st)) = (inv.cursor, hover_stack(inv, hover)) {
            tooltip(ui, &crate::field_guide::blurb(&st), cursor, s, w, h);
        } else if let Some(Target::Tab(t)) = hover {
            let mut card = Card::default();
            card.line([text(gui::TEXT, t.name)]);
            tooltip(ui, &card, cursor, s, w, h);
        }
        // The carried stack follows the mouse.
        if let Some(c) = inv.cursor {
            let size = 16.0 * s;
            art.stack(ui, cursor.0 - size / 2.0, cursor.1 - size / 2.0, size, s, &c);
        }
    }
}

fn hover_stack(inv: &Inventory, hover: Option<Target>) -> Option<ItemStack> {
    match hover {
        Some(Target::Slot(slot)) => slot_stack(inv, slot),
        Some(Target::Palette(item)) => Some(ItemStack::new(item, 1)),
        _ => None,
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
    gui::well(ui, Rect::new(r.x, r.y, r.w - s, r.h - s), s);
}

/// A small card beside the mouse.
pub fn tooltip(ui: &mut UiBatch, card: &Card, cursor: (f32, f32), s: f32, w: f32, h: f32) {
    let (wide, high) = card.size(s);
    let x = (cursor.0 + 10.0 * s).min(w - wide - 3.0 * s).max(0.0).round();
    let y = (cursor.1 - 14.0 * s).min(h - high - 3.0 * s).max(0.0).round();
    let r = Rect::new(x, y, wide, high);
    gui::soft(ui, Rect::new(x - s, y - s, wide + 2.0 * s, high + 2.0 * s), s, gui::MUTED);
    gui::soft(ui, r, s, [36, 32, 39, 255]);
    card.draw(ui, x, y, s, false);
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
        assert!(l.targets.iter().any(|(t, _)| matches!(t, Target::Tab(t) if t.kind == ScreenKind::Inventory)));
        // The guide's key looks up whatever's under the mouse, now that the
        // search box has been left.
        input.end_frame();
        input.key(KeyCode::KeyG, true, false);
        assert_eq!(screen.handle(&input, &st, &inv, GameMode::Creative, 2.0, 1280.0, 720.0), [ScreenOut::LookUp(Some(item))]);
    }

    #[test]
    fn the_palette_is_searched_by_typing_at_once() {
        let (st, inv, mode) = (Settings::default(), Inventory::default(), GameMode::Creative);
        let mut screen = InvScreen::new(ScreenKind::Creative);
        let mut clipboard = Clipboard::default();
        let mut frame = |screen: &mut InvScreen, input: &mut Input| {
            screen.type_search(input, &mut clipboard);
            let out = screen.handle(input, &st, &inv, mode, 2.0, 1280.0, 720.0);
            input.end_frame();
            out
        };
        let shown = |screen: &InvScreen| -> Vec<&str> {
            let l = screen.layout(2.0, 1280.0, 720.0, mode);
            l.targets.iter().filter_map(|(t, _)| if let Target::Palette(i) = t { Some(i.def().name) } else { None }).collect()
        };
        let mut input = Input::default();
        // The key that opened it is still down.
        input.key(KeyCode::KeyE, true, true);
        input.typed("e");
        assert!(frame(&mut screen, &mut input).is_empty() && screen.search.edit.text.is_empty());
        input.key(KeyCode::KeyE, false, false);
        screen.scroll = 3;
        // Keys that do something else only type, and case doesn't matter.
        for (key, c) in [(KeyCode::KeyE, "E"), (KeyCode::KeyL, "l"), (KeyCode::KeyE, "e"), (KeyCode::Space, " "), (KeyCode::KeyL, "l"), (KeyCode::KeyA, "a")] {
            input.key(key, true, false);
            input.typed(c);
            assert!(frame(&mut screen, &mut input).is_empty(), "{c}");
        }
        assert_eq!((shown(&screen), screen.scroll), (vec!["electric_lamp"], 0));
        // Emptied, it shows everything, and still listens.
        let l = screen.layout(2.0, 1280.0, 720.0, mode);
        let r = l.targets.iter().find(|t| t.0 == Target::Clear).unwrap().1;
        press(&mut input, 0, (r.x + 2.0, r.y + 2.0));
        frame(&mut screen, &mut input);
        input.mouse(0, false);
        assert!(shown(&screen).len() == PALETTE_ROWS * 9 && screen.search.focused);
        // Left with a click elsewhere, the keys do what they always did.
        press(&mut input, 0, (l.panel.x + 2.0, l.panel.y + 2.0));
        frame(&mut screen, &mut input);
        input.key(KeyCode::KeyE, true, false);
        input.typed("e");
        assert_eq!(frame(&mut screen, &mut input), [ScreenOut::Close]);
    }

    #[test]
    fn number_keys_send_what_is_under_the_mouse() {
        let st = Settings::default();
        let dirt = ItemId::by_name("dirt").unwrap();
        let mut inv = Inventory::default();
        inv.slots[9] = Some(ItemStack::new(dirt, 5));
        let digit = |screen: &mut InvScreen, inv: &Inventory, mode, at| {
            let mut input = Input::default();
            input.cursor = at;
            input.key(KeyCode::Digit4, true, false);
            input.typed("4");
            screen.type_search(&input, &mut Clipboard::default());
            screen.handle(&input, &st, inv, mode, 2.0, 1280.0, 720.0)
        };
        let mut screen = InvScreen::new(ScreenKind::Inventory);
        let at = center_of(&screen, SlotRef::Inv(9), GameMode::Survival);
        assert_eq!(digit(&mut screen, &inv, GameMode::Survival, at), [ScreenOut::Inv(InvAction::Swap { slot: SlotRef::Inv(9), hotbar: 3 })]);
        let at = center_of(&screen, SlotRef::Inv(10), GameMode::Survival);
        assert!(digit(&mut screen, &inv, GameMode::Survival, at).is_empty(), "nothing there");

        // Even while the search box is typed in.
        let mut screen = InvScreen::new(ScreenKind::Creative);
        screen.search("dirt");
        let l = screen.layout(2.0, 1280.0, 720.0, GameMode::Creative);
        let r = l.targets.iter().find(|(t, _)| *t == Target::Palette(dirt)).unwrap().1;
        let out = digit(&mut screen, &inv, GameMode::Creative, (r.x + 5.0, r.y + 5.0));
        assert_eq!((out, screen.search.edit.text.as_str()), (vec![ScreenOut::Inv(InvAction::CreativeSend { item: dirt, hotbar: 3 })], "dirt"));
    }

    #[test]
    fn what_begins_like_it_is_found_first() {
        let names = |s: &str| matching(s).into_iter().map(|i| i.def().name).collect::<Vec<_>>();
        assert_eq!(names("").len(), ItemId::all().count());
        let iron = names("iron");
        assert!(iron.iter().position(|n| *n == "iron").unwrap() < iron.iter().position(|n| *n == "raw_iron").unwrap());
        assert_eq!(names("pick wood"), ["wooden_pickaxe"]);
        assert!(names("zzz").is_empty());
        assert!(ItemId::all().all(|i| !i.def().display.contains(|c: char| c.is_ascii_digit())), "number keys don't type");
    }
}
