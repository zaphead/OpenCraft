//! Hung wires, and what you're told of whatever electric thing you point at.

use glam::{DVec3, IVec3, Vec3};
use oc_core::blocks::{INSULATOR, WATER_WHEEL, WINDMILL, SKIFF_DOCK};
use oc_core::power::{GridReading, Idle, PartReading, Reading, watt_hours, watts};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, ItemId, wire};

use crate::fx::{ItemArt, light_at};
use crate::card::{Bit, Card, text};
use crate::gui;
use crate::render::ui::icon;
use crate::render::{BOX_BLOCK, BoxInstance, ModelBatch, ModelInstance};

/// Wires further off than this aren't drawn.
const RANGE: f64 = 128.0;
/// Half as thick as they are.
const HALF: f32 = 0.022;

#[derive(Default)]
pub struct Wires {
    spans: Vec<(IVec3, IVec3)>,
    /// The insulator you've tied a wire to, that you still have the end of.
    pub hanging: Option<IVec3>,
    /// The last wire asked for: its number, and where it would start from
    /// again if it's refused.
    asked: Option<(u32, IVec3)>,
    /// What's pointed at, as the server was told, and what it says of it.
    watched: Option<IVec3>,
    reading: Option<Reading>,
}

fn same(a: (IVec3, IVec3), b: (IVec3, IVec3)) -> bool {
    a == b || a == (b.1, b.0)
}

impl Wires {
    pub fn changed(&mut self, hung: Vec<(IVec3, IVec3)>, cut: &[(IVec3, IVec3)]) {
        self.spans.retain(|s| !cut.iter().chain(&hung).any(|c| same(*s, *c)));
        self.spans.extend(hung);
    }

    /// Uses wire on an insulator. Returns the wire to ask for, if this is
    /// its other end.
    pub fn use_on(&mut self, p: IVec3, seq: u32) -> Option<(IVec3, IVec3)> {
        let from = self.hanging.take();
        match from {
            // Let go of again.
            Some(from) if from == p => None,
            Some(from) => {
                // It goes on from here, unless this took one down.
                let there = self.spans.iter().any(|s| same(*s, (from, p)));
                self.hanging = (!there).then_some(p);
                self.asked = Some((seq, from));
                Some((from, p))
            }
            None => {
                self.hanging = Some(p);
                None
            }
        }
    }

    pub fn answered(&mut self, seq: u32, ok: bool) {
        if let Some((_, from)) = self.asked.take_if(|a| a.0 <= seq)
            && !ok
        {
            self.hanging = Some(from);
        }
    }

    /// Lets go of a wire that has nowhere to go any more.
    pub fn update(&mut self, world: &VoxelWorld, you: DVec3, held: Option<ItemId>) {
        let ends = |p: IVec3| {
            let there = world.block(p).is_some_and(|b| b.family() == INSULATOR);
            there && held == ItemId::by_name("wire") && you.distance(p.as_dvec3() + 0.5) < wire::SPAN + 8.0
        };
        self.hanging = self.hanging.filter(|p| ends(*p));
    }

    /// Notes what's pointed at. True if the server should hear of it.
    pub fn point(&mut self, at: Option<(IVec3, BlockId)>) -> bool {
        let p = at.filter(|(_, b)| wire::is_electric(*b) || turns(*b)).map(|a| a.0);
        let new = p != self.watched;
        if new {
            self.watched = p;
            self.reading = None;
        }
        new
    }

    pub fn watched(&self) -> Option<IVec3> {
        self.watched
    }

    pub fn told(&mut self, r: Reading) {
        if self.watched == Some(r.pos) {
            self.reading = Some(r);
        }
    }

    /// Draws the hung wires, and the one you have the end of.
    pub fn draw(&self, out: &mut ModelBatch, art: &ItemArt, world: &VoxelWorld, eye: DVec3, hand: DVec3) {
        let [top, bottom, side] = art.faces(oc_core::blocks::WIRE);
        let tex = ModelInstance::pack_layers(top, bottom, side);
        let end = |p: IVec3| world.block(p).map(|b| wire::tie(p, b));
        for (a, b) in &self.spans {
            let near = [a, b].iter().any(|p| p.as_dvec3().distance_squared(eye) < RANGE * RANGE);
            // One end may be out of sight.
            let up = |p: &IVec3| end(*p).unwrap_or_else(|| p.as_dvec3() + DVec3::new(0.5, 0.25, 0.5));
            if near && (end(*a).is_some() || end(*b).is_some()) {
                hang(out, tex, world, eye, up(a), up(b));
            }
        }
        if let Some(from) = self.hanging.and_then(end) {
            hang(out, tex, world, eye, from, hand);
        }
    }

    /// How the thing pointed at is doing, and the grid it's on.
    pub fn card(&self, block: BlockId) -> Option<Card> {
        let r = self.reading.as_ref()?;
        let name = ItemId::for_block(block.family()).map_or("", |i| i.def().display);
        let mut card = Card::default();
        // A battery by itself is all there is in its grid.
        let alone = matches!((r.part, &r.grid), (PartReading::Battery(wh), Some(g)) if (g.stored - wh).abs() < 0.5);
        card.line(if alone { vec![text(gui::TEXT, name)] } else { part(name, r.part, block.family()) });
        match (&r.grid, turns(block)) {
            (_, true) => {}
            (None, _) => card.line([text(gui::WARN, icon::UNPLUG), text(gui::MUTED, "Not connected")]),
            (Some(g), _) => grid(&mut card, g),
        }
        Some(card)
    }
}

/// What turns a generator, and has no wire to it itself.
fn turns(b: BlockId) -> bool {
    matches!(b, WATER_WHEEL | WINDMILL)
}

fn part(name: &str, part: PartReading, block: BlockId) -> Vec<Bit> {
    let what = |n: &str| text(gui::TEXT, n);
    let value = |v: String| text(gui::ACCENT, v);
    let todo = |w: &str| text(gui::WARN, w);
    let on = |on: bool| if on { text(gui::GOOD, "On") } else { text(gui::MUTED, "Off") };
    match part {
        PartReading::Wire => vec![what(name)],
        PartReading::Idle(why) => {
            let (i, why) = match why {
                Idle::Alone => (icon::WARN, "Nothing turning it"),
                Idle::Still => (icon::WARN, "Not turning"),
                Idle::Dry => (icon::DROP, "Not enough water"),
                Idle::Frozen => (icon::DROP, "Frozen"),
                Idle::NoRoom => (icon::WIND, "Blades blocked"),
                Idle::NoSky => (icon::WIND, "Needs open sky"),
                Idle::Dark => (icon::MOON, "No sunlight"),
                Idle::NoFuel => (icon::FLAME, "Needs emberstone"),
            };
            vec![what(name), text(gui::WARN, i), todo(why)]
        }
        PartReading::Source { makes, most } => vec![what(name), Bit::Bar(24.0, makes / most.max(1.0), gui::ACCENT), value(watts(makes))],
        PartReading::Fuel { makes, left } => {
            let mut l = vec![what(name), text(gui::WARN, icon::FLAME), text(gui::TEXT, watt_hours(left))];
            l.extend((makes >= 0.5).then(|| value(watts(makes))));
            l
        }
        PartReading::Charger { tool: None, .. } => vec![what(name), text(gui::MUTED, if block == SKIFF_DOCK { "No skiff" } else { "Empty" })],
        PartReading::Charger { draws, tool: Some((i, share)) } => {
            let mut l = vec![what(i.def().display), Bit::Battery(share, if share >= 1.0 { gui::GOOD } else { gui::ACCENT })];
            l.push(if share >= 1.0 { text(gui::GOOD, "Full") } else { value(format!("{:.0}%", (share * 100.0).floor())) });
            l.extend((share < 1.0).then(|| text(gui::MUTED, watts(draws))));
            l
        }
        PartReading::Device(w) if w < 0.05 => vec![what(name), text(gui::MUTED, "Idle")],
        PartReading::Device(w) => vec![what(name), value(watts(w))],
        PartReading::Winch { cable: None, .. } => vec![what(name), todo("Needs a platform")],
        PartReading::Winch { cable: Some(0), .. } => vec![what(name), todo("Needs cable")],
        PartReading::Winch { draws, cable: Some(long) } => {
            let mut l = vec![what(name), text(gui::MUTED, format!("{long} m of cable"))];
            l.extend((draws >= 0.5).then(|| value(watts(draws))));
            l
        }
        PartReading::Battery(wh) => vec![what(name), value(watt_hours(wh))],
        PartReading::Switch(o) | PartReading::Sensor(o) => vec![what(name), on(o)],
        PartReading::Timer(o, hours) => vec![what(name), text(gui::MUTED, hours.words()), on(o)],
    }
}

/// What a grid has against what it needs, and what's in its batteries.
fn grid(card: &mut Card, g: &GridReading) {
    let short = g.level < 0.995 && g.demand > 0.0;
    let c = if short { gui::WARN } else { gui::GOOD };
    let made = watts(g.supply + g.burnt);
    let mut line = vec![text(c, icon::BOLT)];
    if g.demand > 0.0 {
        line.extend([Bit::Bar(40.0, g.level, c), text(gui::TEXT, format!("{made} / {}", watts(g.demand)))]);
        line.extend(short.then(|| text(gui::WARN, format!("{:.0}%", (g.level * 100.0).floor()))));
    } else {
        line.push(text(gui::TEXT, made));
    }
    card.line(line);
    if g.capacity > 0.0 {
        let left = g.stored / g.capacity;
        let mut line = vec![Bit::Battery(left, if left < 0.15 { gui::WARN } else { gui::GOOD }), text(gui::TEXT, watt_hours(g.stored))];
        if g.charging.abs() > 0.5 {
            let (i, c) = if g.charging > 0.0 { (icon::UP, gui::GOOD) } else { (icon::DOWN, gui::WARN) };
            line.push(text(c, format!("{i} {}", watts(g.charging.abs()))));
        }
        card.line(line);
    }
}

/// How far a wire hangs down in the middle.
fn sag(far: f64) -> f64 {
    far * far / 640.0
}

fn hang(out: &mut ModelBatch, tex: u32, world: &VoxelWorld, eye: DVec3, a: DVec3, b: DVec3) {
    let far = a.distance(b);
    let n = (far / 1.5).ceil().clamp(2.0, 20.0) as i32;
    let at = |i: i32| {
        let t = i as f64 / n as f64;
        a.lerp(b, t) - DVec3::Y * sag(far) * 4.0 * t * (1.0 - t)
    };
    for i in 0..n {
        let (p, q) = (at(i), at(i + 1));
        let mid = (p + q) * 0.5;
        let along = ((q - p) * 0.5).as_vec3();
        let dir = along.normalize_or(Vec3::X);
        let u = dir.any_orthonormal_vector() * HALF;
        let v = dir.cross(u);
        // A little over, so there's no gap at the bends.
        out.boxes.push(BoxInstance::new((mid - eye).as_vec3(), [along + dir * HALF, u, v], light_at(world, mid), [BOX_BLOCK, tex, 0, 0]));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wire_goes_on_from_post_to_post() {
        let mut w = Wires::default();
        let p = |i: i32| IVec3::X * i;
        assert_eq!((w.use_on(p(0), 1), w.hanging), (None, Some(p(0))));
        assert_eq!((w.use_on(p(9), 2), w.hanging), (Some((p(0), p(9))), Some(p(9))));
        w.changed(vec![(p(0), p(9))], &[]);
        w.answered(2, true);
        // Refused, you still have the end in your hand.
        assert_eq!(w.use_on(p(99), 3), Some((p(9), p(99))));
        w.answered(3, false);
        assert_eq!(w.hanging, Some(p(9)));
        // Back over one that hangs there takes it down.
        assert_eq!((w.use_on(p(0), 4), w.hanging), (Some((p(9), p(0))), None));
        w.changed(Vec::new(), &[(p(9), p(0))]);
        assert!(w.spans.is_empty());
        // And using the same one twice lets go.
        w.use_on(p(0), 5);
        assert_eq!((w.use_on(p(0), 6), w.hanging), (None, None));
    }

    #[test]
    fn the_readout_shows_a_grid_that_falls_short() {
        let mut w = Wires::default();
        assert!(w.point(Some((IVec3::ONE, oc_core::blocks::PUMP))) && !w.point(Some((IVec3::ONE, oc_core::blocks::PUMP))));
        let grid = GridReading { supply: 100.0, burnt: 0.0, demand: 110.0, level: 100.0 / 110.0, stored: 0.0, capacity: 600.0, charging: 0.0 };
        w.told(Reading { pos: IVec3::ZERO, part: PartReading::Wire, grid: None });
        assert!(w.card(oc_core::blocks::PUMP).is_none(), "that was about something else");
        let mut say = |part, grid| {
            w.told(Reading { pos: IVec3::ONE, part, grid });
            w.card(oc_core::blocks::PUMP).unwrap().words()
        };
        assert_eq!(say(PartReading::Device(45.45), Some(grid)), ["Pump 45 W", "100 W / 110 W 90%", "0 Wh"]);
        assert_eq!(say(PartReading::Device(0.0), None), ["Pump Idle", "Not connected"]);
        // A lift on a small battery, and with a generator there as well.
        let small = GridReading { supply: 100.0, demand: 1000.0, level: 0.3, stored: 412.0, charging: -200.0, ..grid };
        assert_eq!(say(PartReading::Device(300.0), Some(small)), ["Pump 300 W", "100 W / 1 kW 30%", "412 Wh 200 W"]);
        let hot = GridReading { burnt: 900.0, level: 1.0, charging: 0.0, stored: 6200.0, capacity: 6600.0, ..small };
        assert_eq!(say(PartReading::Device(1000.0), Some(hot)), ["Pump 1 kW", "1 kW / 1 kW", "6.2 kWh"]);
        assert!(w.point(None) && w.card(oc_core::blocks::PUMP).is_none());
    }
}
