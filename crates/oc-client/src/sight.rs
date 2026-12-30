//! A cannon's sight: the way of its shot, right through whatever is in
//! between, where that ends, and a map of the land there.
//!
//! The land is mostly far out of view, so it's worked out from the world's
//! seed, on a thread of its own. That knows no trees one by one, nor what
//! anybody has built, except around beacons: the server sends what those see.

use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender, unbounded};
use glam::{DVec2, DVec3, IVec2, IVec3, Vec3};
use oc_core::cannon::{Aim, FLOOR, Path, STEPS};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, CHUNK_SIZE, UPPER_LAYER_Y, blocks, codec};
use oc_protocol::{NOTHING, SURVEY, Survey};
use oc_worldgen::islands::{ISLAND_Y, Islands};
use oc_worldgen::islands::old::OldLook;
use oc_worldgen::islands::sketch::Layer;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::fx::ItemArt;
use crate::gui::{self, Color};
use crate::render::Camera;
use crate::render::ui::UiBatch;

/// The map: rough cells of this many blocks, so many of them across, and
/// each drawn as so many dots a side.
const CELL: i32 = 8;
const ACROSS: i32 = 36;
const DOTS: i32 = 3;
const SIDE: i32 = ACROSS * DOTS;
/// Above this there may be islands, and the map shows them.
const AMONG_ISLANDS: f64 = 850.0;
/// Sketches kept at hand.
const SKETCHES: usize = 64;
const VOID: Color = [16, 20, 30, 170];
const TRAIL: Color = [240, 236, 222, 220];
const BEACON: Color = [150, 215, 255, 255];

struct Ask {
    path: Path,
    surveys: Arc<Vec<Survey>>,
}

enum Word {
    Follow(Ask),
    /// A part of the land that the seed says nothing of.
    Old(IVec3, Arc<[u8]>),
}

enum News {
    Ends(Path, Far),
    Map(Arc<Map>),
}

/// Where a shot ends, as far as the world's seed can tell.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Far {
    step: u32,
    /// The kind of island there, if any.
    isle: Option<&'static str>,
}

/// The land from above.
struct Map {
    /// The north-western corner.
    corner: IVec2,
    /// Runs of dots of one colour: where each starts, and how long it is.
    runs: Vec<(u8, u8, u8, Color)>,
    /// Points along the edges of its islands.
    shores: Vec<DVec3>,
    beacons: Vec<IVec3>,
}

pub struct Sight {
    tell: Sender<Word>,
    news: Receiver<News>,
    asked: Option<Path>,
    surveys: Arc<Vec<Survey>>,
    far: Option<(Path, Far)>,
    map: Option<Arc<Map>>,
    /// Where it ends, all told, and what for.
    ends: Option<(u32, Ends)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ends {
    /// Going up, against rock.
    Rock,
    Isle(&'static str),
    Stony,
}

/// What stops a shot.
fn stops(b: BlockId) -> bool {
    b.def().solid || b.is_water()
}

impl Sight {
    /// `taken` is land the seed says nothing of.
    pub fn new(seed: u64, taken: Vec<IVec2>, art: &ItemArt) -> Self {
        let (tell, words) = unbounded::<Word>();
        let (say, news) = unbounded();
        let colours = art.colours.clone();
        std::thread::Builder::new()
            .name("sight".into())
            .spawn(move || {
                let mut surveyor = Surveyor::new(seed, taken, colours);
                while let Ok(first) = words.recv() {
                    // Only the latest shot matters.
                    let mut latest = None;
                    for word in std::iter::once(first).chain(words.try_iter()) {
                        match word {
                            Word::Follow(ask) => latest = Some(ask),
                            Word::Old(at, data) => surveyor.learn(at, &data),
                        }
                    }
                    let Some(ask) = latest else { continue };
                    let far = surveyor.follow(&ask);
                    if say.send(News::Ends(ask.path, far)).is_err() {
                        break;
                    }
                    if words.is_empty() {
                        let _ = say.send(News::Map(surveyor.map(&ask, far)));
                    }
                }
            })
            .expect("sight thread");
        Self { tell, news, asked: None, surveys: Arc::default(), far: None, map: None, ends: None }
    }

    /// What the server tells of the land that the seed doesn't know.
    pub fn learn(&mut self, at: IVec3, data: Arc<[u8]>) {
        let _ = self.tell.send(Word::Old(at, data));
        self.asked = None;
    }

    pub fn told(&mut self, surveys: Vec<Survey>) {
        self.surveys = Arc::new(surveys);
        self.asked = None;
    }

    /// Follows the shot this path is for.
    pub fn update(&mut self, path: Path, world: &VoxelWorld) {
        if self.asked != Some(path) {
            self.asked = Some(path);
            let _ = self.tell.send(Word::Follow(Ask { path, surveys: Arc::clone(&self.surveys) }));
        }
        for n in self.news.try_iter() {
            match n {
                News::Ends(p, far) => self.far = Some((p, far)),
                News::Map(m) => self.map = Some(m),
            }
        }
        // What's loaded here counts for more than what the seed says.
        let near = path.follow(0, path.down_to(FLOOR), |c| world.block(c).is_some_and(stops).then_some(()));
        let far = self.far.filter(|(p, f)| *p == path && world.block(path.at(f.step + 1).floor().as_ivec3()).is_none()).map(|(_, f)| f);
        let isle = self.far.and_then(|(_, f)| f.isle);
        let step = match (near.map(|(s, _)| s), far.map(|f| f.step)) {
            (Some(a), Some(b)) => Some(a.min(b)),
            (a, b) => a.or(b),
        };
        // Until it's worked out, what was there before will do.
        let Some(step) = step else { return };
        let what = match path.at(step).y {
            _ if path.vel_at(step).y > 0.0 => Ends::Rock,
            y if y < UPPER_LAYER_Y as f64 => Ends::Stony,
            _ => Ends::Isle(isle.unwrap_or("islands")),
        };
        self.ends = Some((step, what));
    }

    /// Where a shot ends, once that's worked out, and whether that's on
    /// an island.
    #[cfg(test)]
    pub fn settled(&self, path: Path) -> Option<(DVec3, bool)> {
        self.far.filter(|(p, _)| *p == path)?;
        self.ends.map(|(step, ends)| (path.at(step), matches!(ends, Ends::Isle(_))))
    }

    /// What becomes of the shot, in words. `what` is fired: "you" or "a bag".
    pub fn say(&self, path: Path, what: &str) -> (Color, String) {
        let Some((step, ends)) = self.ends else { return (gui::MUTED, "Working out where it goes...".into()) };
        let at = path.at(step);
        let secs = (step as f64 / STEPS as f64).round();
        let along = (at - path.from).with_y(0.0).length();
        match ends {
            Ends::Rock => (gui::ERROR, format!("Hits rock on the way up, {:.0} blocks above", at.y - path.from.y)),
            Ends::Isle(name) => (gui::TEXT, format!("Fires {what} up to the {name}: {along:.0} blocks off, in {secs:.0} s")),
            Ends::Stony => (gui::TEXT, format!("Fires {what} to stony ground, {along:.0} blocks off, in {secs:.0} s")),
        }
    }

    /// Draws the shot's way over the view, seen from `cam`.
    pub fn draw(&self, ui: &mut UiBatch, path: Path, cam: &Camera, (s, w, h): (f32, f32, f32)) {
        let see = project(cam, w, h);
        let mut dot = |p: DVec3, size: f32, c: Color| {
            if let Some((x, y)) = see(p) {
                let size = (size * s).round().max(1.0);
                ui.rect((x - size / 2.0).round(), (y - size / 2.0).round(), size, size, c);
            }
        };
        if let Some(map) = &self.map {
            for p in &map.shores {
                dot(*p, 1.0, [212, 220, 232, 150]);
            }
            for b in &map.beacons {
                dot(b.as_dvec3() + 0.5, 3.0, BEACON);
            }
        }
        let Some((step, ends)) = self.ends else { return };
        let bad = ends == Ends::Rock;
        for i in (STEPS / 8..step).step_by(STEPS as usize / 8) {
            let close = bad && step - i < STEPS;
            let far = path.at(i).distance(cam.pos) as f32;
            dot(path.at(i), (60.0 / far.max(1.0)).clamp(1.0, 2.0), if close { gui::ERROR } else { TRAIL });
        }
        // The ring it lands in, never too small to see.
        let end = path.at(step);
        let Some((x, y)) = see(end) else { return };
        let size = see(end + DVec3::new(cam.yaw.cos() as f64, 0.0, -cam.yaw.sin() as f64) * 4.0).map_or(0.0, |(a, _)| (a - x).abs());
        let r = size.max(5.0 * s);
        for i in 0..28 {
            let (sin, cos) = (i as f32 / 28.0 * std::f32::consts::TAU).sin_cos();
            let t = (1.5 * s).round();
            ui.rect((x + cos * r - t / 2.0).round(), (y + sin * r * 0.7 - t / 2.0).round(), t, t, if bad { gui::ERROR } else { gui::WARN });
        }
    }

    /// Draws the map in a corner of the screen.
    pub fn draw_map(&self, ui: &mut UiBatch, path: Path, s: f32, w: f32, h: f32) {
        let (Some(map), Some((step, ends))) = (&self.map, self.ends) else { return };
        let dot = s.round().max(1.0);
        let side = SIDE as f32 * dot;
        let (x0, y0) = ((w - side - 10.0 * s).round(), ((h - side) / 2.0).round());
        ui.rect(x0 - 2.0 * s, y0 - 2.0 * s, side + 4.0 * s, side + 4.0 * s, [0, 0, 0, 150]);
        for &(x, y, n, c) in &map.runs {
            ui.rect(x0 + x as f32 * dot, y0 + y as f32 * dot, n as f32 * dot, dot, c);
        }
        let spot = |p: DVec3| {
            let q = (DVec2::new(p.x, p.z) - map.corner.as_dvec2()) * DOTS as f64 / CELL as f64;
            let q = q.floor().as_ivec2();
            (q.cmpge(IVec2::ZERO).all() && q.cmplt(IVec2::splat(SIDE)).all()).then_some(q)
        };
        let mut put = |q: IVec2, size: IVec2, c: Color| {
            let lo = q.max(IVec2::ZERO);
            let hi = (q + size).min(IVec2::splat(SIDE));
            if lo.cmplt(hi).all() {
                let (a, b) = (lo.as_vec2() * dot, (hi - lo).as_vec2() * dot);
                ui.rect(x0 + a.x, y0 + a.y, b.x, b.y, c);
            }
        };
        let mut last = None;
        for i in (0..step).step_by(20) {
            let q = spot(path.at(i)).map(|q| q / 3);
            if let Some(q) = q.filter(|q| last != Some(*q) && (q.x + q.y) % 2 == 0) {
                put(q * 3 + 1, IVec2::ONE, TRAIL);
            }
            last = q.or(last);
        }
        for b in &map.beacons {
            if let Some(q) = spot(b.as_dvec3()) {
                put(q - 1, IVec2::splat(3), BEACON);
                put(q, IVec2::ONE, gui::WHITE);
            }
        }
        if let Some(q) = spot(path.at(step)) {
            let c = if ends == Ends::Rock { gui::ERROR } else { gui::WARN };
            for (dx, dy, wide, high) in [(-2, -4, 5, 1), (-2, 4, 5, 1), (-4, -2, 1, 5), (4, -2, 1, 5), (-3, -3, 1, 1), (3, -3, 1, 1), (-3, 3, 1, 1), (3, 3, 1, 1)] {
                put(q + IVec2::new(dx, dy), IVec2::new(wide, high), c);
            }
            put(q, IVec2::ONE, c);
        }
        ui.label(x0 + (side - 8.0 * s) / 2.0, y0 + 2.0 * s, s, gui::MUTED, "N");
        let across = format!("{} blocks across", ACROSS * CELL);
        ui.label(x0 + side - UiBatch::text_width(&across, s * 0.75), y0 + side + 5.0 * s, s * 0.75, gui::MUTED, &across);
    }
}

/// Where places in the world are on the screen.
fn project(cam: &Camera, w: f32, h: f32) -> impl Fn(DVec3) -> Option<(f32, f32)> {
    let forward = cam.forward();
    let right = Vec3::new(cam.yaw.cos(), 0.0, -cam.yaw.sin());
    let up = right.cross(forward);
    let zoom = h * 0.5 / (cam.fov_y * 0.5).tan();
    let from = cam.pos;
    move |p| {
        let v = (p - from).as_vec3();
        let deep = v.dot(forward);
        let at = (w * 0.5 + v.dot(right) / deep * zoom, h * 0.5 - v.dot(up) / deep * zoom);
        (deep > 0.2 && (-50.0..w + 50.0).contains(&at.0) && (-50.0..h + 50.0).contains(&at.1)).then_some(at)
    }
}

/// Water, from far above: its own picture is a plain strong blue.
const WATER: [u8; 3] = [78, 112, 142];

/// The highest cells of a square of land, as a sketch has them.
type Tops = Arc<Vec<Option<(i32, BlockId)>>>;

struct Surveyor {
    islands: Islands,
    look: OldLook,
    colours: Vec<[u8; 3]>,
    tops: FxHashMap<(Layer, IVec2), Tops>,
    /// Bottom and top of the islands over a place, and what kind they are.
    columns: FxHashMap<IVec2, Vec<(i32, i32, &'static str)>>,
}

impl Surveyor {
    fn new(seed: u64, taken: Vec<IVec2>, colours: Vec<[u8; 3]>) -> Self {
        let islands = Islands::around(seed, taken.into_iter().collect::<FxHashSet<_>>());
        Self { islands, look: OldLook::default(), colours, tops: FxHashMap::default(), columns: FxHashMap::default() }
    }

    fn learn(&mut self, at: IVec3, data: &[u8]) {
        if let Ok(b) = codec::decode_blocks(data, None) {
            self.look.add(at, b);
            self.tops.clear();
        }
    }

    fn follow(&mut self, ask: &Ask) -> Far {
        let last = ask.path.down_to(FLOOR);
        let hit = ask.path.follow(0, last, |c| self.meets(c, &ask.surveys));
        hit.map_or(Far { step: last, isle: None }, |(step, isle)| Far { step, isle })
    }

    /// Whether there's something there, and if so on what kind of island.
    fn meets(&mut self, p: IVec3, surveys: &[Survey]) -> Option<Option<&'static str>> {
        let at = IVec2::new(p.x, p.z);
        if p.y < UPPER_LAYER_Y {
            let known = surveys.iter().filter(|s| s.beacon.y < UPPER_LAYER_Y).find_map(|s| top_of(s, at));
            let low = p.y < oc_worldgen::stony::SPAN.1;
            return match known {
                Some((top, _)) => p.y <= top as i32,
                None => low && p.y <= self.islands.stony().height(p.x, p.z),
            }
            .then_some(None);
        }
        if (p.y as f64) < AMONG_ISLANDS - 100.0 {
            return None;
        }
        let known = surveys.iter().filter(|s| s.beacon.y >= UPPER_LAYER_Y).find_map(|s| top_of(s, at));
        let islands = &self.islands;
        if self.columns.len() > 200_000 {
            self.columns.clear();
        }
        let spans = self.columns.entry(at).or_insert_with(|| {
            let q = at.as_dvec2() + 0.5;
            let isles = islands.isles_in(q, q);
            isles.iter().filter_map(|i| islands.outline(i, q.x, q.y)).map(|(top, bottom, _, kind)| (bottom, top, kind.name())).collect()
        });
        let here = spans.iter().find(|(lo, hi, _)| (*lo..=*hi).contains(&p.y)).map(|(.., name)| *name);
        if let Some((top, _)) = known {
            // Down to the ground it's as the beacon has it.
            let ground = spans.iter().map(|(lo, ..)| *lo).min().unwrap_or(top as i32 - 1);
            return (ground..=top as i32).contains(&p.y).then_some(here.or(spans.first().map(|s| s.2)));
        }
        here.map(Some).or_else(|| self.look.full(p).then_some(None))
    }

    fn tops(&mut self, land: Layer, at: IVec2) -> Tops {
        if let Some(t) = self.tops.get(&(land, at)) {
            return Arc::clone(t);
        }
        let sketch = self.islands.sketch(land, at, CELL);
        let sketch = if land == Layer::Islands { self.look.draw_over(sketch, at, CELL) } else { sketch };
        let tops = (0..CHUNK_SIZE * CHUNK_SIZE).map(|i| {
            let s = sketch.as_ref()?;
            let cell = |y: i32| s.at(i % CHUNK_SIZE, y, i / CHUNK_SIZE);
            let y = (s.low..s.low + s.layers()).rev().find(|y| cell(*y) != blocks::AIR)?;
            Some(((y + 1) * CELL - 1, cell(y)))
        });
        let tops: Tops = Arc::new(tops.collect());
        if self.tops.len() >= SKETCHES {
            self.tops.clear();
        }
        self.tops.insert((land, at), Arc::clone(&tops));
        tops
    }

    fn map(&mut self, ask: &Ask, far: Far) -> Arc<Map> {
        let path = &ask.path;
        let high = path.at(path.top().min(far.step)).y > AMONG_ISLANDS;
        let land = if high { Layer::Islands } else { Layer::Stony };
        // If it misses, the map shows what it missed.
        let end = path.at(far.step);
        let focus = if high && end.y < UPPER_LAYER_Y as f64 { path.at(path.down_to(ISLAND_Y as f64)) } else { end };
        let middle = IVec2::new(focus.x.floor() as i32, focus.z.floor() as i32).div_euclid(IVec2::splat(CELL));
        let first = middle - ACROSS / 2;
        let corner = first * CELL;
        let cells: Vec<Option<(i32, BlockId)>> = (-1..ACROSS)
            .flat_map(|z| (-1..ACROSS).map(move |x| first + IVec2::new(x, z)))
            .map(|c| {
                let chunk = c.div_euclid(IVec2::splat(CHUNK_SIZE));
                let q = c - chunk * CHUNK_SIZE;
                self.tops(land, chunk)[(q.y * CHUNK_SIZE + q.x) as usize]
            })
            .collect();
        let rough = |c: IVec2| cells[((c.y + 1) * (ACROSS + 1) + c.x + 1) as usize];
        let surveys: Vec<&Survey> = ask.surveys.iter().filter(|s| (s.beacon.y >= UPPER_LAYER_Y) == high).collect();
        let sharp = |d: IVec2| surveys.iter().find_map(|s| top_of(s, corner + (d * CELL).div_euclid(IVec2::splat(DOTS))));
        let mut runs: Vec<(u8, u8, u8, Color)> = Vec::new();
        for y in 0..SIDE {
            for x in 0..SIDE {
                let d = IVec2::new(x, y);
                let c = d / DOTS;
                // Lit from the north-west, so that slopes show.
                let (cell, before, most) = match sharp(d) {
                    Some((NOTHING, _)) => (None, None, 0.0),
                    Some((top, b)) => (Some((top as i32, b)), sharp(d - 1).map(|t| t.0 as i32), 0.2),
                    None => (rough(c), rough(c - 1).map(|t| t.0), 0.14),
                };
                let colour = cell.map_or(VOID, |(top, b)| {
                    let slope = before.map_or(0, |t| top - t) as f32;
                    let clear = if most > 0.15 { 1.08 } else { 0.84 };
                    let k = clear * (1.0 + (slope * 0.06).clamp(-most, most));
                    let own = if b.is_water() { WATER } else { self.colours.get(b.0 as usize).copied().unwrap_or_default() };
                    let [r, g, b] = own.map(|v| (v as f32 * k).min(255.0) as u8);
                    [r, g, b, 255]
                });
                match runs.last_mut() {
                    Some((_, ry, n, rc)) if *ry == y as u8 && *rc == colour => *n += 1,
                    _ => runs.push((x as u8, y as u8, 1, colour)),
                }
            }
        }
        let mut shores = Vec::new();
        for c in (0..ACROSS).flat_map(|z| (0..ACROSS).map(move |x| IVec2::new(x, z))).filter(|_| high) {
            let Some((top, _)) = rough(c) else { continue };
            for d in [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y] {
                let n = c + d;
                if n.cmplt(IVec2::splat(ACROSS)).all() && rough(n).is_none() {
                    let edge = (first + c).as_dvec2() + 0.5 + d.as_dvec2() * 0.5;
                    for along in [-0.25, 0.25] {
                        let p = (edge + d.perp().as_dvec2() * along) * CELL as f64;
                        shores.push(DVec3::new(p.x, top as f64 + 1.0, p.y));
                    }
                }
            }
        }
        let beacons = ask.surveys.iter().map(|s| s.beacon).collect();
        Arc::new(Map { corner, runs, shores, beacons })
    }
}

/// The top of a column a beacon sees.
fn top_of(s: &Survey, at: IVec2) -> Option<(i16, BlockId)> {
    let q = at - s.corner;
    let inside = q.cmpge(IVec2::ZERO).all() && q.cmplt(IVec2::splat(SURVEY)).all();
    inside.then(|| s.tops.get((q.y * SURVEY + q.x) as usize).copied()).flatten()
}

/// The aim's three settings, in words.
pub fn settings(aim: Aim) -> String {
    format!("Turn {:.2}   Tilt {:.2}   Charge {}", aim.turn_degrees(), aim.tilt_degrees(), aim.charge)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn surveyor() -> Surveyor {
        Surveyor::new(1234, Vec::new(), vec![[100; 3]; BlockId::all().count()])
    }

    #[test]
    fn it_tells_a_landing_from_a_miss_and_shows_what_it_missed() {
        let mut s = surveyor();
        let ground = s.islands.stony().height(420, 0);
        let from = DVec3::new(420.5, ground as f64 + 1.0, 0.5);
        let ask = |turn: f64, tilt: f64, charge| Ask {
            path: Aim { turn: (turn * 20.0) as u16, tilt: (tilt * 20.0) as u16, charge }.path(from),
            surveys: Arc::default(),
        };
        // West and steeply, it comes down on home.
        let home = ask(270.0, 85.0, 9);
        let far = s.follow(&home);
        assert_eq!(far.isle, Some("Meadow"));
        assert!(home.path.vel_at(far.step).y < 0.0 && home.path.at(far.step).y > 950.0);
        let map = s.map(&home, far);
        assert!(map.runs.iter().map(|r| r.2 as i32).sum::<i32>() == SIDE * SIDE && !map.shores.is_empty());
        // Too little powder, and it falls back to where it came from.
        let short = ask(270.0, 80.0, 3);
        let far = s.follow(&short);
        let end = short.path.at(far.step);
        assert!(far.isle.is_none() && end.y < 300.0);
        let map = s.map(&short, far);
        assert!(map.shores.is_empty() && map.runs.iter().all(|r| r.3 != VOID), "there's ground everywhere below");
        assert!((map.corner + ACROSS * CELL / 2 - IVec2::new(end.x as i32, end.z as i32)).abs().max_element() <= CELL);
    }

    #[test]
    fn a_beacon_knows_better_than_the_seed() {
        let mut s = surveyor();
        let beacon = IVec3::new(0, 1100, 0);
        let corner = IVec2::splat(-SURVEY / 2);
        let survey = Survey { beacon, corner, tops: vec![(1099, blocks::STONE); (SURVEY * SURVEY) as usize] };
        let path = Path { from: DVec3::new(0.5, 1300.0, 0.5), vel: DVec3::ZERO };
        let far = s.follow(&Ask { path, surveys: Arc::new(vec![survey.clone()]) });
        assert!((path.at(far.step).y - 1100.0).abs() < 0.5);
        // And of a hole somebody has dug right through.
        let hole = Survey { tops: vec![(NOTHING, blocks::AIR); survey.tops.len()], ..survey };
        let far = s.follow(&Ask { path, surveys: Arc::new(vec![hole]) });
        assert!(path.at(far.step).y < 300.0, "it stops at {}", path.at(far.step).y);
    }

    /// `cargo test --release -p oc-client sight_throughput -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn sight_throughput() {
        let mut s = surveyor();
        let from = DVec3::new(420.5, 100.0, 0.5);
        let (mut follows, mut maps) = (Vec::new(), Vec::new());
        for i in 0..200 {
            let aim = Aim { turn: 5400 + i, tilt: 1680, charge: 9 };
            let ask = Ask { path: aim.path(from), surveys: Arc::default() };
            let t = std::time::Instant::now();
            let far = s.follow(&ask);
            follows.push(t.elapsed().as_secs_f64() * 1e3);
            let t = std::time::Instant::now();
            s.map(&ask, far);
            maps.push(t.elapsed().as_secs_f64() * 1e3);
        }
        for (what, mut v) in [("following", follows), ("the map", maps)] {
            let first = v[0];
            v.sort_by(f64::total_cmp);
            println!("{what}: first {first:.1} ms, half within {:.2} ms, all within {:.1} ms", v[v.len() / 2], v[v.len() - 1]);
        }
    }
}
