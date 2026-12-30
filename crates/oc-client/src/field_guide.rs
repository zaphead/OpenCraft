//! The field guide: a page about everything you've ever held, saying what
//! it's for, where it comes from, how it's made and what it makes. Anything
//! drawn on a page opens its own.

use std::collections::BTreeSet;

use oc_core::item::ItemKind;
use oc_core::lore::{self, Way};
use oc_core::{GameMode, ItemId, ItemStack, recipe};
use winit::keyboard::KeyCode;

use crate::card::{self, Bit, Card, text};
use crate::fx::ItemArt;
use crate::gui::{self, Rect};
use crate::help::{self, Topic};
use crate::input::Input;
use crate::inv_screen::{ScreenKind, ScreenOut, Tab, back_drop, draw_tabs, scrollbar, slot_frame, tabs, tooltip};
use crate::render::ui::{UiBatch, icon, wrap_text};
use crate::settings::{Action, Settings};
use crate::sound::{self, Sfx};

const SLOT: f32 = 18.0;
const COLS: usize = 7;
const ROWS: usize = 12;
const W: f32 = 408.0;
const H: f32 = 244.0;
/// Where the page begins, and how wide it is.
const PAGE: (f32, f32) = (COLS as f32 * SLOT + 22.0, 20.0);
const PAGE_W: f32 = W - PAGE.0 - 8.0;
const LINE: f32 = 10.0;
/// Rows of controls are further apart, for their keys.
const KEYS: f32 = 14.0;
/// What the front page goes through.
const BASICS: [Topic; 4] = [Topic::Walking, Topic::Inventory, Topic::Shot, Topic::Spectating];

#[derive(Default)]
pub struct FieldGuide {
    /// Everything they've held.
    found: BTreeSet<ItemId>,
    /// Found, but not yet read about.
    fresh: BTreeSet<ItemId>,
    /// The server has said what they had already.
    told: bool,
    page: Option<ItemId>,
    /// Pages to go back to.
    before: Vec<ItemId>,
    /// Which way of making it is shown, or which of its controls.
    way: usize,
    /// The page says how to work it.
    controls: bool,
    /// First visible row of the list.
    scroll: usize,
}

/// Something on a page, in GUI units from the page's corner.
struct Cell {
    at: (f32, f32),
    /// Any of these; none for an empty cell of a recipe.
    items: Vec<ItemId>,
    count: u8,
    /// Not in a slot: it's what the work is done at.
    bare: bool,
}

/// A page laid out.
#[derive(Default)]
struct Page {
    lines: Vec<(f32, f32, gui::Color, String)>,
    bits: Vec<(f32, f32, Vec<Bit>)>,
    cells: Vec<Cell>,
    arrow: Option<(f32, f32)>,
    /// A fire under what's smelted, blown hot or not.
    fire: Option<(f32, f32, bool)>,
    /// Buttons that show the way before and after.
    turn: Option<[Rect; 2]>,
    /// The button that goes over to its controls, or back.
    flip: Option<Rect>,
    height: f32,
}

impl Page {
    /// A heading, with buttons to go through `n` of what's under it.
    fn heading(&mut self, y: f32, text: &str, way: usize, n: usize) {
        self.lines.push((0.0, y, gui::ACCENT, text.into()));
        if n > 1 {
            let of = format!("{}/{n}", way % n + 1);
            let x = PAGE_W - 16.0 - UiBatch::text_width(&of, 1.0);
            self.lines.push((x, y, gui::MUTED, of));
            self.turn = Some([Rect::new(x - 16.0, y - 2.0, 13.0, 12.0), Rect::new(PAGE_W - 13.0, y - 2.0, 13.0, 12.0)]);
        }
    }

    fn title(item: ItemId) -> Self {
        let mut p = Page::default();
        p.lines.push((38.0, 6.0, gui::WHITE, item.def().display.into()));
        if !help::of_item(item).is_empty() {
            p.flip = Some(Rect::new(PAGE_W - 56.0, 2.0, 56.0, 14.0));
        }
        p
    }
}

/// How to work something.
fn controls_page(mut p: Page, mut y: f32, topics: &[Topic], way: usize, st: &Settings) -> Page {
    let topic = topics[way % topics.len()];
    p.heading(y, topic.title(), way, topics.len());
    y += LINE + 5.0;
    for l in topic.rows(st) {
        p.bits.push((0.0, y, l));
        y += KEYS;
    }
    p.height = y;
    p
}

/// What there is to say of a stack in icons and numbers.
fn facts(st: &ItemStack) -> Vec<Bit> {
    let mut groups: Vec<Vec<Bit>> = Vec::new();
    let mut add = |c, i: char, t: String| groups.push(vec![text(c, i), text(gui::TEXT, t)]);
    if let Some(n) = st.item.food() {
        add(gui::ERROR, icon::APPLE, format!("+{n}"));
    }
    if let Some(m) = lore::burns(st.item) {
        add(gui::WARN, icon::CLOCK, format!("{m} min"));
    }
    if let Some(s) = recipe::fuel(st.item) {
        add(gui::WARN, icon::FLAME, smelts(s));
    }
    if let ItemKind::Tool(t) = st.item.def().kind {
        let left = t.durability - st.damage;
        let part = left as f32 / t.durability.max(1) as f32;
        let c = if part > 0.5 { gui::GOOD } else if part > 0.2 { gui::WARN } else { gui::ERROR };
        let meter = if t.kind.is_charged() { Bit::Battery(part, c) } else { Bit::Bar(30.0, part, c) };
        groups.push(vec![meter, text(gui::TEXT, if left == t.durability { left.to_string() } else { format!("{left} / {}", t.durability) })]);
    }
    let mut out = Vec::new();
    for g in groups {
        if !out.is_empty() {
            out.push(Bit::Gap(2.0));
        }
        out.extend(g);
    }
    out
}

fn page(item: ItemId, way: usize) -> Page {
    let mut p = Page::title(item);
    let rows = |x: f32, t: &str| wrap_text(t, PAGE_W - x);
    p.bits.push((38.0, 19.0, facts(&ItemStack::new(item, 1))));
    let mut y = 40.0;
    for l in rows(0.0, &lore::about(item)) {
        p.lines.push((0.0, y, gui::TEXT, l));
        y += LINE;
    }
    for (i, l) in lore::electric(item).iter().flat_map(|e| rows(12.0, e)).enumerate() {
        if i == 0 {
            y += 3.0;
            p.lines.push((0.0, y, gui::WARN, icon::BOLT.into()));
        }
        p.lines.push((12.0, y, gui::TEXT, l));
        y += LINE;
    }
    if let Some(found) = lore::found(item) {
        y += 6.0;
        p.heading(y, "How to get it", 0, 1);
        y += LINE + 1.0;
        for l in rows(0.0, found) {
            p.lines.push((0.0, y, gui::TEXT, l));
            y += LINE;
        }
    }
    let named = |n: &str| ItemId::by_name(n).into_iter().collect::<Vec<_>>();
    let ways = lore::ways(item);
    if let Some(shown) = ways.get(way % ways.len().max(1)) {
        y += 6.0;
        p.heading(y, "Recipe", way, ways.len());
        y += LINE + 3.0;
        // What it's made at: any of several, one beside another.
        let (rows, wide, at) = match shown {
            Way::Craft(r) => {
                let (w, h) = if r.cells.is_empty() { (r.ingredients.len().min(3), r.ingredients.len().div_ceil(3)) } else { (r.w, r.h) };
                for k in 0..w * h {
                    let items = if r.cells.is_empty() { r.ingredients.get(k).map(|i| vec![*i]) } else { r.cells[k].clone() };
                    p.cells.push(Cell { at: ((k % w) as f32 * SLOT, y + (k / w) as f32 * SLOT), items: items.unwrap_or_default(), count: 1, bare: false });
                }
                let small = if r.cells.is_empty() { r.ingredients.len() <= 4 } else { w <= 2 && h <= 2 };
                (h, w, if small { vec![] } else { vec![named("crafting_table")] })
            }
            Way::Smelt { from, hot } => {
                p.cells.push(Cell { at: (0.0, y), items: vec![*from], count: 1, bare: false });
                p.fire = Some((4.0, y + SLOT + 1.0, *hot));
                let electric = named("electric_furnace");
                (2, 1, if *hot { vec![named("furnace"), named("bellows"), vec![], electric] } else { vec![[named("furnace"), electric].concat()] })
            }
        };
        let tall = rows as f32 * SLOT;
        let (x, mid) = (wide as f32 * SLOT, y + if p.fire.is_some() { 0.0 } else { (tall - SLOT) / 2.0 });
        p.arrow = Some((x + 7.0, mid + 4.0));
        let count = if let Way::Craft(r) = shown { r.result.count } else { 1 };
        p.cells.push(Cell { at: (x + 30.0, mid), items: vec![item], count, bare: false });
        let mut x = x + 64.0;
        if !at.is_empty() {
            p.lines.push((x, mid + 5.0, gui::MUTED, "in".into()));
            x += 13.0;
        }
        for items in at {
            if items.is_empty() {
                p.lines.push((x + 3.0, mid + 5.0, gui::MUTED, "or".into()));
                x += 17.0;
                continue;
            }
            p.cells.push(Cell { at: (x, mid), items, count: 1, bare: true });
            x += SLOT;
        }
        y += tall;
    }
    let makes = lore::makes(item);
    if !makes.is_empty() {
        y += 7.0;
        p.lines.push((0.0, y, gui::ACCENT, "Used to make".into()));
        y += LINE + 3.0;
        let across = (PAGE_W / SLOT) as usize;
        for (k, m) in makes.iter().enumerate() {
            p.cells.push(Cell { at: ((k % across) as f32 * SLOT, y + (k / across) as f32 * SLOT), items: vec![*m], count: 1, bare: false });
        }
        y += makes.len().div_ceil(across) as f32 * SLOT;
    }
    p.height = y;
    p
}

/// What a fuel is good for, in things smelted.
fn smelts(secs: f32) -> String {
    let n = secs / recipe::SMELT_SECS;
    match n {
        n if (0.75..1.25).contains(&n) => "smelts 1".into(),
        n if n < 0.75 || n.fract() > 0.2 && n.fract() < 0.8 => format!("smelts {n:.1}"),
        n => format!("smelts {n:.0}"),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Tab(Tab),
    Item(ItemId),
    Back,
    Turn(usize),
    /// To its controls, or back.
    Flip,
}

impl FieldGuide {
    /// The server says what's been found. True for the very first thing.
    pub fn learn(&mut self, items: Vec<ItemId>) -> bool {
        let first = self.told && self.found.is_empty() && !items.is_empty();
        if std::mem::replace(&mut self.told, true) {
            self.fresh.extend(items.iter().copied());
        }
        self.found.extend(items);
        first
    }

    /// Turns to a page.
    pub fn open(&mut self, item: ItemId) {
        if let Some(p) = self.page.filter(|p| *p != item) {
            self.before.push(p);
        }
        self.show(item);
    }

    fn show(&mut self, item: ItemId) {
        (self.page, self.way, self.controls) = (Some(item), 0, false);
        self.fresh.remove(&item);
    }

    /// Back a page, and in the end to the front.
    fn back(&mut self) {
        if self.page.is_none() {
            return;
        }
        sound::play(Sfx::Page);
        match self.before.pop() {
            Some(p) => self.show(p),
            None => (self.page, self.way, self.controls) = (None, 0, false),
        }
    }

    /// How many there are to go through on the page that's open.
    fn turns(&self) -> usize {
        match self.page {
            None => BASICS.len(),
            Some(i) if self.controls => help::of_item(i).len().max(1),
            Some(i) => lore::ways(i).len().max(1),
        }
    }

    fn laid_out(&self, st: &Settings) -> Page {
        match self.page {
            None => controls_page(Page::default(), 2.0, &BASICS, self.way, st),
            Some(i) if self.controls => controls_page(Page::title(i), 42.0, help::of_item(i), self.way, st),
            Some(i) => page(i, self.way),
        }
    }

    /// What's listed. Creative builders have everything at hand.
    fn list(&self, mode: GameMode) -> Vec<ItemId> {
        if mode == GameMode::Creative { ItemId::all().collect() } else { self.found.iter().copied().collect() }
    }

    /// The scale it's drawn at, which leaves room for all of it.
    fn scale(s: f32, w: f32, h: f32) -> f32 {
        s.min((w / (W + 8.0)).min(h / (H + 40.0)).floor()).max(1.0)
    }

    fn panel(s: f32, w: f32, h: f32) -> Rect {
        Rect::new(((w - W * s) / 2.0).round(), ((h - H * s) / 2.0 + 7.0 * s).round(), W * s, H * s)
    }

    fn back_button(p: &Rect, s: f32) -> Rect {
        Rect::new(p.x + p.w - 21.0 * s, p.y + 4.0 * s, 13.0 * s, 12.0 * s)
    }

    /// The items of the visible list, and where they are.
    fn rows(&self, p: &Rect, s: f32, mode: GameMode) -> Vec<(ItemId, Rect)> {
        let shown = self.list(mode).into_iter().skip(self.scroll * COLS).take(ROWS * COLS).enumerate();
        shown.map(|(k, i)| (i, Rect::new(p.x + (7.0 + (k % COLS) as f32 * SLOT) * s, p.y + (20.0 + (k / COLS) as f32 * SLOT) * s, SLOT * s, SLOT * s))).collect()
    }

    fn on_page(p: &Rect, s: f32, r: Rect) -> Rect {
        Rect::new(p.x + (PAGE.0 + r.x) * s, p.y + (PAGE.1 + r.y) * s, r.w * s, r.h * s)
    }

    #[allow(clippy::too_many_arguments)]
    fn hit(&self, st: &Settings, at: (f32, f32), mode: GameMode, secs: f32, s: f32, w: f32, h: f32) -> Option<Hit> {
        let p = Self::panel(s, w, h);
        if let Some((t, _)) = tabs(mode, &p, s).into_iter().find(|(_, r)| r.contains(at)) {
            return Some(Hit::Tab(t));
        }
        if self.page.is_some() && Self::back_button(&p, s).contains(at) {
            return Some(Hit::Back);
        }
        if let Some((i, _)) = self.rows(&p, s, mode).into_iter().find(|(_, r)| r.contains(at)) {
            return Some(Hit::Item(i));
        }
        let page = self.laid_out(st);
        if page.flip.is_some_and(|r| Self::on_page(&p, s, r).contains(at)) {
            return Some(Hit::Flip);
        }
        if let Some(k) = page.turn.and_then(|t| t.iter().position(|r| Self::on_page(&p, s, *r).contains(at))) {
            return Some(Hit::Turn(k));
        }
        let cell = page.cells.iter().find(|c| Self::on_page(&p, s, Rect::new(c.at.0, c.at.1, SLOT, SLOT)).contains(at))?;
        one_of(&cell.items, secs).map(Hit::Item)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn handle(&mut self, input: &Input, st: &Settings, mode: GameMode, secs: f32, s: f32, w: f32, h: f32) -> Vec<ScreenOut> {
        if input.action_pressed(st, Action::Inventory) || input.action_pressed(st, Action::Guide) {
            return vec![ScreenOut::Close];
        }
        let s = Self::scale(s, w, h);
        if input.scroll != 0.0 {
            let max = self.list(mode).len().div_ceil(COLS).saturating_sub(ROWS);
            let to = (self.scroll as i32 + if input.scroll > 0.0 { -1 } else { 1 }).clamp(0, max as i32) as usize;
            if to != std::mem::replace(&mut self.scroll, to) {
                sound::play(Sfx::Tick);
            }
        }
        let hit = self.hit(st, input.cursor, mode, secs, s, w, h).filter(|_| input.mouse_pressed[0]);
        if hit == Some(Hit::Back) || input.mouse_pressed[1] || input.pressed(KeyCode::Backspace) {
            self.back();
            return Vec::new();
        }
        match hit {
            Some(Hit::Tab(t)) if t.kind != ScreenKind::Guide => return vec![ScreenOut::Switch(t.kind)],
            Some(Hit::Item(i)) => {
                if self.page != Some(i) || self.controls {
                    sound::play(Sfx::Page);
                }
                self.open(i);
            }
            Some(Hit::Flip) => {
                sound::play(Sfx::Page);
                (self.controls, self.way) = (!self.controls, 0);
            }
            Some(Hit::Turn(k)) => {
                sound::play(Sfx::Press);
                let n = self.turns();
                self.way = (self.way + if k == 0 { n - 1 } else { 1 }) % n;
            }
            _ => {}
        }
        Vec::new()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, ui: &mut UiBatch, st: &Settings, mode: GameMode, art: &ItemArt, cursor: (f32, f32), secs: f32, s: f32, w: f32, h: f32) {
        let s = Self::scale(s, w, h);
        let p = Self::panel(s, w, h);
        back_drop(ui, &p, s, w, h);
        draw_tabs(ui, ScreenKind::Guide, mode, &p, s);
        ui.label(p.x + 8.0 * s, p.y + 7.0 * s, s, gui::TEXT, "Field guide");
        let hit = self.hit(st, cursor, mode, secs, s, w, h);

        let list = self.list(mode);
        for (item, r) in self.rows(&p, s, mode) {
            slot_frame(ui, &r, s);
            art.stack(ui, r.x + s, r.y + s, r.w - 2.0 * s, s, &ItemStack::new(item, 1));
            if self.page == Some(item) {
                ui.outline(r.x, r.y, r.w, r.h, s, gui::ACCENT);
            } else if self.fresh.contains(&item) && mode != GameMode::Creative {
                ui.rect(r.x + r.w - 5.0 * s, r.y + 2.0 * s, 3.0 * s, 3.0 * s, gui::WARN);
            }
        }
        let rows = list.len().div_ceil(COLS);
        if rows > ROWS {
            let bar = Rect::new(p.x + (9.0 + COLS as f32 * SLOT) * s, p.y + 20.0 * s, 3.0 * s, ROWS as f32 * SLOT * s);
            scrollbar(ui, &bar, s, self.scroll, ROWS, rows);
        }

        let at = |x: f32, y: f32| (p.x + (PAGE.0 + x) * s, p.y + (PAGE.1 + y) * s);
        if list.is_empty() {
            for (i, l) in wrap_text("Things you pick up are added here.", COLS as f32 * SLOT - 4.0).iter().enumerate() {
                ui.label(p.x + 9.0 * s, p.y + (24.0 + i as f32 * LINE) * s, s, gui::MUTED, l);
            }
        }
        let page = self.laid_out(st);
        if let Some(item) = self.page {
            let r = Self::on_page(&p, s, Rect::new(0.0, 0.0, 34.0, 34.0));
            gui::well(ui, r, s);
            art.icon(ui, r.x + 3.0 * s, r.y + 3.0 * s, 28.0 * s, item, 255);
        }
        for (x, y, l) in &page.bits {
            let (x, y) = at(*x, *y);
            card::draw_line(ui, l, x, y, s);
        }
        for (x, y, color, l) in &page.lines {
            let (x, y) = at(*x, *y);
            ui.label(x, y, s, *color, l);
        }
        for c in &page.cells {
            let r = Self::on_page(&p, s, Rect::new(c.at.0, c.at.1, SLOT, SLOT));
            if !c.bare {
                slot_frame(ui, &r, s);
            }
            if let Some(i) = one_of(&c.items, secs) {
                art.stack(ui, r.x + s, r.y + s, r.w - 2.0 * s, s, &ItemStack::new(i, c.count));
                if hit == Some(Hit::Item(i)) && r.contains(cursor) {
                    ui.rect(r.x + s, r.y + s, r.w - 2.0 * s, r.h - 2.0 * s, [255, 244, 226, 60]);
                }
            }
        }
        if let Some((ax, ay)) = page.arrow {
            let (x, y) = at(ax, ay);
            arrow(ui, x, y, s);
        }
        if let Some((fx, fy, hot)) = page.fire {
            let (x, y) = at(fx, fy);
            let (outer, inner) = if hot { ([255, 226, 160, 255], [255, 250, 232, 255]) } else { ([232, 120, 44, 255], [255, 206, 96, 255]) };
            for (i, w) in [2.0, 4.0, 6.0, 8.0, 10.0, 10.0, 8.0].into_iter().enumerate() {
                ui.rect(x + (5.0 - w / 2.0) * s, y + (i as f32 + 3.0) * s, w * s, s, outer);
                if i > 2 {
                    ui.rect(x + (5.0 - w / 4.0) * s, y + (i as f32 + 3.0) * s, w / 2.0 * s, s, inner);
                }
            }
        }
        let mut button = |r: Rect, text: &str, over: bool| {
            gui::small_button(ui, r, s, over);
            ui.label((r.x + (r.w - UiBatch::text_width(text, s)) / 2.0).round(), (r.y + (r.h - 8.0 * s) / 2.0).round(), s, gui::TEXT, text);
        };
        let (left, right) = (String::from(icon::LEFT), String::from(icon::RIGHT));
        if let Some(turn) = page.turn {
            for (k, r) in turn.into_iter().enumerate() {
                button(Self::on_page(&p, s, r), [&left, &right][k], hit == Some(Hit::Turn(k)));
            }
        }
        if let Some(r) = page.flip {
            button(Self::on_page(&p, s, r), if self.controls { "About" } else { "Controls" }, hit == Some(Hit::Flip));
        }
        if self.page.is_some() {
            button(Self::back_button(&p, s), &left, hit == Some(Hit::Back));
        }
        let name = match hit {
            Some(Hit::Item(i)) => i.def().display,
            Some(Hit::Back) => "Back",
            Some(Hit::Tab(t)) => t.name,
            _ => return,
        };
        let mut c = Card::default();
        c.line([text(gui::TEXT, name)]);
        tooltip(ui, &c, cursor, s, w, h);
    }
}

/// Where any of several things will do, each has its turn.
fn one_of(items: &[ItemId], secs: f32) -> Option<ItemId> {
    items.get(secs as usize % items.len().max(1)).copied()
}

/// A chunky right-pointing arrow.
pub fn arrow(ui: &mut UiBatch, x: f32, y: f32, s: f32) {
    let c = gui::MUTED;
    ui.rect(x, y + 3.0 * s, 10.0 * s, 3.0 * s, c);
    for i in 0..5 {
        let fi = i as f32;
        ui.rect(x + (10.0 + fi) * s, y + fi * s - s, s, (10.0 - 2.0 * fi) * s + s, c);
    }
}

/// What a tooltip says about a stack: the rest is in here.
pub fn blurb(st: &ItemStack) -> Card {
    let mut c = Card::default();
    c.line([text(gui::WHITE, st.item.def().display)]);
    let facts = facts(st);
    if !facts.is_empty() {
        c.line(facts);
    }
    if let Some(w) = lore::watts(st.item) {
        c.line([text(gui::WARN, icon::BOLT), text(gui::TEXT, w)]);
    }
    c
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(n: &str) -> ItemId {
        ItemId::by_name(n).unwrap()
    }

    #[test]
    fn every_page_fits() {
        for i in ItemId::all() {
            for way in 0..lore::ways(i).len().max(1) {
                let p = page(i, way);
                let name = i.def().name;
                assert!(PAGE.1 + p.height <= H - 6.0, "{name}: {} tall", p.height);
                for (x, y, _, l) in &p.lines {
                    let room = if *y < 14.0 && p.flip.is_some() { PAGE_W - 60.0 } else { PAGE_W };
                    assert!(x + UiBatch::text_width(l, 1.0) <= room, "{name}: too wide: {l}");
                }
                assert!(p.bits.iter().all(|(x, _, l)| x + card::line_width(l, 1.0) <= PAGE_W), "{name}");
                assert!(p.cells.iter().all(|c| c.at.0 + SLOT <= PAGE_W), "{name}");
            }
        }
        let st = Settings::default();
        let mut open = vec![(Page::default as fn() -> Page, 2.0, &BASICS[..])];
        open.extend(ItemId::all().map(|i| (Page::default as fn() -> Page, 42.0, help::of_item(i))).filter(|o| !o.2.is_empty()));
        for (new, y, topics) in open {
            for way in 0..topics.len() {
                let p = controls_page(new(), y, topics, way, &st);
                assert!(PAGE.1 + p.height <= H - 4.0, "{topics:?}: {} tall", p.height);
                assert!(p.bits.iter().all(|(x, _, l)| x + card::line_width(l, 1.0) <= PAGE_W), "{topics:?}");
            }
        }
    }

    #[test]
    fn iron_leads_to_steel_and_back() {
        let (s, w, h) = (1.0, 900.0, 500.0);
        let mut g = FieldGuide::default();
        assert!(!g.learn(vec![]), "nothing found yet");
        assert!(g.learn(vec![id("iron")]), "the first thing ever found");
        assert!(!g.learn(vec![id("coal")]));
        assert_eq!(g.list(GameMode::Survival).len(), 2);
        assert!(g.fresh.contains(&id("coal")));
        g.open(id("iron"));
        // Clicking steel, among what iron makes, though it was never held.
        let panel = FieldGuide::panel(s, w, h);
        let cell = page(id("iron"), 0).cells.into_iter().rfind(|c| c.items == [id("steel")]).unwrap();
        let mut input = Input::default();
        input.cursor = (panel.x + PAGE.0 + cell.at.0 + 9.0, panel.y + PAGE.1 + cell.at.1 + 9.0);
        input.mouse(0, true);
        let st = Settings::default();
        assert!(g.handle(&input, &st, GameMode::Survival, 0.0, s, w, h).is_empty());
        assert_eq!(g.page, Some(id("steel")));
        assert_eq!(page(id("steel"), 0).fire.map(|f| f.2), Some(true), "over a hot fire");
        input.end_frame();
        input.mouse(0, false);
        input.key(KeyCode::Backspace, true, false);
        g.handle(&input, &st, GameMode::Survival, 0.0, s, w, h);
        assert_eq!(g.page, Some(id("iron")));
        input.end_frame();
        input.key(KeyCode::Backspace, false, false);
        input.key(KeyCode::Backspace, true, false);
        g.handle(&input, &st, GameMode::Survival, 0.0, s, w, h);
        assert_eq!((g.page, g.turns()), (None, BASICS.len()), "and the front page has the controls");
        input.end_frame();
        input.key(KeyCode::KeyG, true, false);
        assert_eq!(g.handle(&input, &st, GameMode::Survival, 0.0, s, w, h), [ScreenOut::Close]);
    }
}
