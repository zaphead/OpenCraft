//! Hung wires, and what you're told of whatever electric thing you point at.

use glam::{DVec3, IVec3, Vec3};
use oc_core::blocks::{INSULATOR, WATER_WHEEL};
use oc_core::power::{GridReading, PartReading, Reading};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, ItemId, wire};

use crate::fx::{ItemArt, light_at};
use crate::gui::{self, Color};
use crate::render::ui::UiBatch;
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
        let p = at.filter(|(_, b)| wire::is_electric(*b) || *b == WATER_WHEEL).map(|a| a.0);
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

    /// What to say of the thing pointed at, under the crosshair.
    pub fn say(&self, block: BlockId) -> Option<Vec<(Color, String)>> {
        let r = self.reading.as_ref()?;
        let name = ItemId::for_block(block.family()).map_or("", |i| i.def().display);
        let mut lines = vec![(gui::TEXT, part_words(name, r.part, block == WATER_WHEEL))];
        match (&r.grid, block == WATER_WHEEL) {
            (_, true) => {}
            (None, _) => lines.push((gui::MUTED, "Not wired to anything".into())),
            (Some(g), _) => lines.extend(grid_words(g)),
        }
        Some(lines)
    }

    pub fn level(&self) -> Option<f32> {
        self.reading.as_ref()?.grid.filter(|g| g.demand > 0.0).map(|g| g.level)
    }
}

fn part_words(name: &str, part: PartReading, wheel: bool) -> String {
    match part {
        PartReading::Wire => name.into(),
        PartReading::Source(None) => format!("{name}: nothing turns it"),
        PartReading::Source(Some((w, _))) if w < 0.5 && wheel => format!("{name}: too little water runs past"),
        PartReading::Source(Some((w, _))) if w < 0.5 => format!("{name}: its wheel stands still"),
        PartReading::Source(Some((w, most))) => format!("{name}: {w:.0} W of {most:.0} W"),
        PartReading::Device(w) if w < 0.05 => format!("{name}: draws nothing now"),
        PartReading::Device(w) if w < 9.95 && w.fract() > 0.05 => format!("{name}: draws {w:.1} W"),
        PartReading::Device(w) => format!("{name}: draws {w:.0} W"),
        PartReading::Winch { cable: None, .. } => format!("{name}: hang a platform on it"),
        PartReading::Winch { cable: Some(0), .. } => format!("{name}: use cable on it to let it down"),
        PartReading::Winch { draws, cable: Some(long) } if draws < 0.5 => format!("{name}: {long} blocks of cable, draws nothing now"),
        PartReading::Winch { draws, cable: Some(long) } => format!("{name}: {long} blocks of cable, draws {draws:.0} W"),
        PartReading::Battery(wh) => format!("{name}: {wh:.0} Wh"),
        PartReading::Switch(on) | PartReading::Sensor(on) => format!("{name}: {}", if on { "on" } else { "off" }),
        PartReading::Timer(on, hours) => format!("{name}: {}, now {}", hours.words(), if on { "on" } else { "off" }),
    }
}

/// A grid in a few words: what it has, what it needs, and what comes of it.
fn grid_words(g: &GridReading) -> Vec<(Color, String)> {
    let mut lines = vec![(gui::MUTED, format!("Makes {:.0} W, needs {:.0} W", g.supply, g.demand))];
    if g.capacity > 0.0 {
        let flow = match g.charging {
            c if c > 0.5 => format!(", {c:.0} W going in"),
            c if c < -0.5 => format!(", {:.0} W coming out", -c),
            _ => String::new(),
        };
        lines.push((gui::MUTED, format!("Batteries: {:.0} of {:.0} Wh{flow}", g.stored, g.capacity)));
    }
    if g.demand > 0.0 {
        let c = if g.level >= 0.995 { gui::TEXT } else { gui::WARN };
        lines.push((c, format!("Everything runs at {:.0}%", (g.level * 100.0).floor())));
    }
    lines
}

/// The readout, under the crosshair.
pub fn panel(ui: &mut UiBatch, lines: &[(Color, String)], level: Option<f32>, s: f32, w: f32, h: f32) {
    let wide = lines.iter().map(|l| UiBatch::text_width(&l.1, s)).fold(0.0, f32::max) + 12.0 * s;
    let high = (lines.len() as f32 * 11.0 + 6.0 + if level.is_some() { 5.0 } else { 0.0 }) * s;
    let (x, y) = (((w - wide) / 2.0).round(), (h / 2.0 + 18.0 * s).round());
    ui.rect(x, y, wide, high, [0, 0, 0, 120]);
    for (i, (c, text)) in lines.iter().enumerate() {
        let tw = UiBatch::text_width(text, s);
        ui.label(((w - tw) / 2.0).round(), y + (4.0 + 11.0 * i as f32) * s, s, *c, text);
    }
    if let Some(l) = level {
        let (bx, by, bw) = (x + 6.0 * s, y + high - 6.0 * s, wide - 12.0 * s);
        ui.rect(bx, by, bw, 2.0 * s, [255, 255, 255, 40]);
        ui.rect(bx, by, bw * l.clamp(0.0, 1.0), 2.0 * s, if l >= 0.995 { gui::ACCENT } else { gui::WARN });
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
    fn the_readout_explains_a_grid_that_falls_short() {
        let mut w = Wires::default();
        assert!(w.point(Some((IVec3::ONE, oc_core::blocks::PUMP))) && !w.point(Some((IVec3::ONE, oc_core::blocks::PUMP))));
        let grid = GridReading { supply: 100.0, demand: 110.0, level: 100.0 / 110.0, stored: 0.0, capacity: 600.0, charging: 0.0 };
        w.told(Reading { pos: IVec3::ZERO, part: PartReading::Wire, grid: None });
        assert!(w.say(oc_core::blocks::PUMP).is_none(), "that was about something else");
        w.told(Reading { pos: IVec3::ONE, part: PartReading::Device(45.45), grid: Some(grid) });
        let text: Vec<String> = w.say(oc_core::blocks::PUMP).unwrap().into_iter().map(|l| l.1).collect();
        assert_eq!(text, ["Pump: draws 45 W", "Makes 100 W, needs 110 W", "Batteries: 0 of 600 Wh", "Everything runs at 90%"]);
        assert!(w.point(None) && w.say(oc_core::blocks::PUMP).is_none());
    }
}
