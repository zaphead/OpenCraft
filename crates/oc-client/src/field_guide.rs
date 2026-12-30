//! The field guide: a page about everything you've ever held, saying what
//! it's for, where it comes from, how it's made and what it makes. Anything
//! drawn on a page opens its own.

use std::collections::BTreeSet;

use oc_core::item::ItemKind;
use oc_core::lore::{self, Way};
use oc_core::{GameMode, ItemId, ItemStack, recipe};
use winit::keyboard::KeyCode;

use crate::fx::ItemArt;
use crate::gui::{self, Rect};
use crate::input::Input;
use crate::inv_screen::{ScreenKind, ScreenOut, Tab, back_drop, draw_tabs, scrollbar, slot_frame, tabs, tooltip_text};
use crate::menu::wrap_text;
use crate::render::ui::{GLYPH, UiBatch};
use crate::settings::{Action, Settings};

const SLOT: f32 = 18.0;
const COLS: usize = 7;
const ROWS: usize = 12;
const W: f32 = 408.0;
const H: f32 = 244.0;
/// Where the page begins, and how wide it is.
const PAGE: (f32, f32) = (COLS as f32 * SLOT + 22.0, 20.0);
const PAGE_W: f32 = W - PAGE.0 - 8.0;
const LINE: f32 = 10.0;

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
    /// Which way of making it is shown.
    way: usize,
    /// First visible row of the list.
    scroll: usize,
}

/// Something on a page, in GUI units from the page's corner.
struct Cell {
    at: (f32, f32),
    /// Any of these; none for an empty cell of a recipe.
    items: Vec<ItemId>,
    count: u8,
}

/// A page laid out.
#[derive(Default)]
struct Page {
    lines: Vec<(f32, f32, gui::Color, String)>,
    cells: Vec<Cell>,
    arrow: Option<(f32, f32)>,
    /// A fire under what's smelted, blown hot or not.
    fire: Option<(f32, f32, bool)>,
    /// Buttons that show the way before and after.
    turn: Option<[Rect; 2]>,
    height: f32,
}

fn page(item: ItemId, way: usize) -> Page {
    let mut p = Page::default();
    let cols = |x: f32| ((PAGE_W - x) / GLYPH) as usize;
    p.lines.push((38.0, 5.0, gui::WHITE, item.def().display.into()));
    let mut facts = Vec::new();
    if let Some(t) = item.tool() {
        facts.push(if t.kind.is_charged() { format!("{} blocks to a charge", t.durability) } else { format!("Lasts {} uses", t.durability) });
    }
    if let Some(n) = item.food() {
        facts.push(format!("Fills {n} of 20"));
    }
    if let Some(m) = lore::burns(item) {
        facts.push(format!("Burns {m} minutes"));
    }
    if let Some(s) = recipe::fuel(item) {
        facts.push(format!("Fuel for {}", smelts(s)));
    }
    if !facts.is_empty() {
        p.lines.push((38.0, 17.0, gui::ACCENT, facts.join(", ")));
    }
    let mut y = 40.0;
    for l in lore::electric(item).iter().flat_map(|e| wrap_text(e, cols(0.0))) {
        p.lines.push((0.0, y, gui::ACCENT, l));
        y += LINE;
    }
    for l in wrap_text(&lore::about(item), cols(0.0)) {
        p.lines.push((0.0, y, gui::TEXT, l));
        y += LINE;
    }
    if let Some(found) = lore::found(item) {
        y += 5.0;
        p.lines.push((0.0, y, gui::ACCENT, "Where from".into()));
        y += LINE + 1.0;
        for l in wrap_text(found, cols(0.0)) {
            p.lines.push((0.0, y, gui::TEXT, l));
            y += LINE;
        }
    }
    let ways = lore::ways(item);
    if let Some(shown) = ways.get(way % ways.len().max(1)) {
        y += 5.0;
        p.lines.push((0.0, y, gui::ACCENT, "Made from".into()));
        if ways.len() > 1 {
            let n = format!("{}/{}", way % ways.len() + 1, ways.len());
            let x = PAGE_W - 30.0 - n.len() as f32 * GLYPH;
            p.lines.push((x, y, gui::MUTED, n));
            p.turn = Some([Rect::new(x - 15.0, y - 2.0, 12.0, 12.0), Rect::new(PAGE_W - 27.0, y - 2.0, 12.0, 12.0)]);
        }
        y += LINE + 2.0;
        let (rows, wide, note) = match shown {
            Way::Craft(r) => {
                let (w, h) = if r.cells.is_empty() { (r.ingredients.len().min(3), r.ingredients.len().div_ceil(3)) } else { (r.w, r.h) };
                for k in 0..w * h {
                    let items = if r.cells.is_empty() { r.ingredients.get(k).map(|i| vec![*i]) } else { r.cells[k].clone() };
                    p.cells.push(Cell { at: ((k % w) as f32 * SLOT, y + (k / w) as f32 * SLOT), items: items.unwrap_or_default(), count: 1 });
                }
                let small = if r.cells.is_empty() { r.ingredients.len() <= 4 } else { w <= 2 && h <= 2 };
                (h, w, if small { "By hand" } else { "Crafting table" })
            }
            Way::Smelt { from, hot } => {
                p.cells.push(Cell { at: (0.0, y), items: vec![*from], count: 1 });
                p.fire = Some((4.0, y + SLOT + 1.0, *hot));
                (2, 1, if *hot { "Electric furnace, or a bellows" } else { "Furnace" })
            }
        };
        let tall = rows as f32 * SLOT;
        let (x, mid) = (wide as f32 * SLOT, y + if p.fire.is_some() { 0.0 } else { (tall - SLOT) / 2.0 });
        p.arrow = Some((x + 7.0, mid + 4.0));
        let count = if let Way::Craft(r) = shown { r.result.count } else { 1 };
        p.cells.push(Cell { at: (x + 30.0, mid), items: vec![item], count });
        for (i, l) in wrap_text(note, cols(x + 56.0)).into_iter().enumerate() {
            p.lines.push((x + 56.0, mid + 5.0 + i as f32 * LINE, gui::MUTED, l));
        }
        y += tall;
    }
    let makes = lore::makes(item);
    if !makes.is_empty() {
        y += 6.0;
        p.lines.push((0.0, y, gui::ACCENT, "Makes".into()));
        y += LINE + 2.0;
        let across = (PAGE_W / SLOT) as usize;
        for (k, m) in makes.iter().enumerate() {
            p.cells.push(Cell { at: ((k % across) as f32 * SLOT, y + (k / across) as f32 * SLOT), items: vec![*m], count: 1 });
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
        n if n < 0.75 => "half a smelt".into(),
        n if n < 1.25 => "1 smelt".into(),
        n if n.fract() > 0.2 && n.fract() < 0.8 => format!("{n:.1} smelts"),
        n => format!("{n:.0} smelts"),
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Hit {
    Tab(Tab),
    Item(ItemId),
    Back,
    Turn(usize),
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
        (self.page, self.way) = (Some(item), 0);
        self.fresh.remove(&item);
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
        Rect::new(p.x + p.w - 20.0 * s, p.y + 4.0 * s, 14.0 * s, 12.0 * s)
    }

    /// The items of the visible list, and where they are.
    fn rows(&self, p: &Rect, s: f32, mode: GameMode) -> Vec<(ItemId, Rect)> {
        let shown = self.list(mode).into_iter().skip(self.scroll * COLS).take(ROWS * COLS).enumerate();
        shown.map(|(k, i)| (i, Rect::new(p.x + (7.0 + (k % COLS) as f32 * SLOT) * s, p.y + (20.0 + (k / COLS) as f32 * SLOT) * s, SLOT * s, SLOT * s))).collect()
    }

    fn on_page(p: &Rect, s: f32, r: Rect) -> Rect {
        Rect::new(p.x + (PAGE.0 + r.x) * s, p.y + (PAGE.1 + r.y) * s, r.w * s, r.h * s)
    }

    fn hit(&self, at: (f32, f32), mode: GameMode, secs: f32, s: f32, w: f32, h: f32) -> Option<Hit> {
        let p = Self::panel(s, w, h);
        if let Some((t, _)) = tabs(mode, &p, s).into_iter().find(|(_, r)| r.contains(at)) {
            return Some(Hit::Tab(t));
        }
        if !self.before.is_empty() && Self::back_button(&p, s).contains(at) {
            return Some(Hit::Back);
        }
        if let Some((i, _)) = self.rows(&p, s, mode).into_iter().find(|(_, r)| r.contains(at)) {
            return Some(Hit::Item(i));
        }
        let page = page(self.page?, self.way);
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
            self.scroll = (self.scroll as i32 + if input.scroll > 0.0 { -1 } else { 1 }).clamp(0, max as i32) as usize;
        }
        let hit = self.hit(input.cursor, mode, secs, s, w, h).filter(|_| input.mouse_pressed[0]);
        if hit == Some(Hit::Back) || input.mouse_pressed[1] || input.pressed(KeyCode::Backspace) {
            if let Some(p) = self.before.pop() {
                self.show(p);
            }
            return Vec::new();
        }
        match hit {
            Some(Hit::Tab(t)) if t.kind != ScreenKind::Guide => return vec![ScreenOut::Switch(t.kind)],
            Some(Hit::Item(i)) => self.open(i),
            Some(Hit::Turn(k)) => {
                let n = self.page.map_or(1, |p| lore::ways(p).len().max(1));
                self.way = (self.way + if k == 0 { n - 1 } else { 1 }) % n;
            }
            _ => {}
        }
        Vec::new()
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw(&self, ui: &mut UiBatch, mode: GameMode, art: &ItemArt, cursor: (f32, f32), secs: f32, s: f32, w: f32, h: f32) {
        let s = Self::scale(s, w, h);
        let p = Self::panel(s, w, h);
        back_drop(ui, &p, s, w, h);
        draw_tabs(ui, ScreenKind::Guide, mode, &p, s);
        ui.label(p.x + 8.0 * s, p.y + 7.0 * s, s, gui::TEXT, "Field Guide");
        let hit = self.hit(cursor, mode, secs, s, w, h);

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
            scrollbar(ui, &bar, self.scroll, ROWS, rows);
        }

        let at = |x: f32, y: f32| (p.x + (PAGE.0 + x) * s, p.y + (PAGE.1 + y) * s);
        let Some(item) = self.page else {
            let text = if list.is_empty() {
                "Everything you pick up is written down here: what it's for, where it comes from, and what it makes."
            } else {
                "Pick something to read about it."
            };
            for (i, l) in wrap_text(text, (PAGE_W / GLYPH) as usize).iter().enumerate() {
                let (x, y) = at(0.0, 4.0 + i as f32 * LINE);
                ui.label(x, y, s, gui::MUTED, l);
            }
            return;
        };
        let page = page(item, self.way);
        let (x, y) = at(0.0, 0.0);
        ui.rect(x, y, 32.0 * s, 32.0 * s, [26, 28, 36, 255]);
        art.icon(ui, x + 2.0 * s, y + 2.0 * s, 28.0 * s, item, 255);
        for (x, y, color, l) in &page.lines {
            let (x, y) = at(*x, *y);
            ui.label(x, y, s, *color, l);
        }
        for c in &page.cells {
            let r = Self::on_page(&p, s, Rect::new(c.at.0, c.at.1, SLOT, SLOT));
            slot_frame(ui, &r, s);
            if let Some(i) = one_of(&c.items, secs) {
                art.stack(ui, r.x + s, r.y + s, r.w - 2.0 * s, s, &ItemStack::new(i, c.count));
                if hit == Some(Hit::Item(i)) && r.contains(cursor) {
                    ui.rect(r.x + s, r.y + s, r.w - 2.0 * s, r.h - 2.0 * s, [255, 255, 255, 70]);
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
            ui.rect(r.x, r.y, r.w, r.h, if over { [92, 102, 124, 255] } else { [30, 34, 44, 255] });
            ui.label(r.x + (r.w - GLYPH * s) / 2.0, r.y + 2.0 * s, s, gui::TEXT, text);
        };
        if let Some(turn) = page.turn {
            for (k, r) in turn.into_iter().enumerate() {
                button(Self::on_page(&p, s, r), ["<", ">"][k], hit == Some(Hit::Turn(k)));
            }
        }
        if !self.before.is_empty() {
            button(Self::back_button(&p, s), "<", hit == Some(Hit::Back));
        }
        match hit {
            Some(Hit::Item(i)) => tooltip_text(ui, &[(gui::WHITE, i.def().display.into())], cursor, s, w, h),
            Some(Hit::Back) => tooltip_text(ui, &[(gui::WHITE, "Back".into())], cursor, s, w, h),
            _ => {}
        }
    }
}

/// Where any of several things will do, each has its turn.
fn one_of(items: &[ItemId], secs: f32) -> Option<ItemId> {
    items.get(secs as usize % items.len().max(1)).copied()
}

/// A chunky right-pointing arrow.
pub fn arrow(ui: &mut UiBatch, x: f32, y: f32, s: f32) {
    let c = [200, 206, 220, 255];
    ui.rect(x, y + 3.0 * s, 10.0 * s, 3.0 * s, c);
    for i in 0..5 {
        let fi = i as f32;
        ui.rect(x + (10.0 + fi) * s, y + fi * s - s, s, (10.0 - 2.0 * fi) * s + s, c);
    }
}

/// What a tooltip says about a stack.
pub fn blurb(st: &ItemStack) -> Vec<(gui::Color, String)> {
    let mut lines = vec![(gui::WHITE, st.item.def().display.to_string())];
    lines.extend(wrap_text(&lore::about(st.item), 34).into_iter().map(|l| (gui::MUTED, l)));
    if let ItemKind::Tool(t) = st.item.def().kind {
        let left = t.durability - st.damage;
        lines.push((gui::ACCENT, format!("{left} of {} {} left", t.durability, if t.kind.is_charged() { "blocks" } else { "uses" })));
    }
    if let Some(n) = st.item.food() {
        lines.push((gui::ACCENT, format!("Fills {n} of 20")));
    }
    if let Some(m) = lore::burns(st.item) {
        lines.push((gui::ACCENT, format!("Burns {m} minutes")));
    }
    lines.extend(lore::electric(st.item).iter().flat_map(|e| wrap_text(e, 34)).map(|l| (gui::ACCENT, l)));
    lines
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
                for (x, _, _, l) in &p.lines {
                    assert!(x + l.len() as f32 * GLYPH <= PAGE_W, "{name}: too wide: {l}");
                }
                assert!(p.cells.iter().all(|c| c.at.0 + SLOT <= PAGE_W), "{name}");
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
        input.key(KeyCode::KeyG, true, false);
        assert_eq!(g.handle(&input, &st, GameMode::Survival, 0.0, s, w, h), [ScreenOut::Close]);
    }
}
