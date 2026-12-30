//! A cannon's sight: the way of its shot, right through whatever is in
//! between, where that ends, and a map of the land there.
//!
//! The land is mostly far out of view, so it's worked out from the world's
//! seed, on a thread of its own. That knows no trees one by one, nor what
//! anybody has built, except around beacons: the server sends what those see.

use std::collections::VecDeque;
use std::sync::Arc;

use crossbeam_channel::{Receiver, Sender, unbounded};
use glam::{DVec2, DVec3, IVec2, IVec3, Vec3};
use oc_core::cannon::{Aim, FLOOR, Path, STEPS, aims_at, pivot};
use oc_core::world::{BlockAccess, VoxelWorld};
use oc_core::{BlockId, CHUNK_SIZE, ChunkPos, UPPER_LAYER_Y, ViewDistance, blocks, codec};
use oc_protocol::Survey;
use oc_worldgen::islands::Islands;
use oc_worldgen::islands::old::OldLook;
use oc_worldgen::islands::sketch::Layer;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::chart::{BEACON, Chart, Picture, Square, Tops, top_of};
use crate::fx::ItemArt;
use crate::gui::{self, Color};
use crate::gunner::{DRAWN, Lock};
use crate::render::Camera;
use crate::render::ui::UiBatch;

/// Above this there may be islands, and the map shows them.
const AMONG_ISLANDS: f64 = 850.0;
/// How far from a beacon's top a shot at it may end, and how many ways there
/// are kept.
const CLOSE: f64 = 2.5;
/// Beacons nearer than this are for coming back to the cannon, not for
/// shooting at.
const OWN: f64 = 100.0;
const WAYS: usize = 12;
const TRAIL: Color = [240, 236, 222, 220];

/// Where a cannon stands, or hangs upside down.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Foot {
    at: DVec3,
    hangs: bool,
    view: ViewDistance,
}

impl Foot {
    /// Whether a place is near enough to be loaded. There it's looked at as it
    /// is, with whatever has been dug out of it, and not as the seed has it.
    fn loads(&self, p: IVec3) -> bool {
        self.view.contains(ChunkPos::from_block(self.at.floor().as_ivec3()), ChunkPos::from_block(p))
    }
}

struct Ask {
    path: Path,
    /// The step to look from: before it, what's loaded has nothing in the way.
    from: u32,
    surveys: Arc<Vec<Survey>>,
}

enum Word {
    Follow(Ask),
    /// How to shoot at each beacon from here.
    Reach(Foot, Arc<Vec<Survey>>),
    /// The squares a map is short of. It counts how often the land has been
    /// learnt more of.
    Squares(u32, Vec<Square>),
    /// A part of the land that the seed says nothing of.
    Old(IVec3, Arc<[u8]>),
}

enum News {
    Ends(Path, Far),
    /// The clear ways from a cannon's foot to a beacon, the best first.
    Ways(Foot, IVec3, Vec<Aim>),
    Square(u32, Square, Tops),
}

/// Where a shot ends, as far as the world's seed can tell.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Far {
    step: u32,
    /// The kind of island there, if any.
    isle: Option<&'static str>,
    /// Whether that's its side, with nothing under it to land on.
    side: bool,
}

pub struct Sight {
    tell: Sender<Word>,
    news: Receiver<News>,
    asked: Option<(Path, u32)>,
    surveys: Arc<Vec<Survey>>,
    learnt: u32,
    /// Where the cannon stands that the ways are for, and since when they
    /// haven't been held against what's loaded.
    foot: Option<Foot>,
    ways: FxHashMap<IVec3, Vec<Aim>>,
    unsure: f32,
    locks: Vec<Lock>,
    far: Option<(Path, Far)>,
    chart: Chart,
    /// Where it ends, all told, how high up, and what for.
    ends: Option<(u32, f64, Ends)>,
    /// The beacon that lies in the ring on the map.
    over: Option<IVec3>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Ends {
    /// Going up, against rock.
    Rock,
    /// Coming down, against the side of an island, and off it again.
    Side(&'static str),
    Isle(&'static str),
    Stony,
}

/// Where a shot at a beacon is to end.
fn top_center(beacon: IVec3) -> DVec3 {
    beacon.as_dvec3() + DVec3::new(0.5, 1.0, 0.5)
}

/// Whether a beacon is far enough from a cannon to be shot at.
fn away(foot: DVec3, beacon: IVec3) -> bool {
    top_center(beacon).distance(foot) >= OWN
}

/// If what's loaded has nothing where the seed ends a shot: the step at which
/// it next gets to where nothing is loaded.
fn goes_on(path: Path, far: Far, world: &VoxelWorld) -> Option<u32> {
    let next = far.step + 1;
    if world.block(path.at(next).floor().as_ivec3()).is_none_or(stops) {
        return None;
    }
    path.follow(next, path.down_to(FLOOR), |c| world.block(c).is_none().then_some(())).map(|(s, _)| s + 1)
}

/// The land a shot ends on, and where: that's what the map is to show,
/// whatever the shot flies past on its way.
fn shows(path: Path, step: u32) -> (Layer, DVec2) {
    let end = path.at(step);
    (if end.y > UPPER_LAYER_Y as f64 { Layer::Islands } else { Layer::Stony }, DVec2::new(end.x, end.z))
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
        std::thread::Builder::new()
            .name("sight".into())
            .spawn(move || {
                let mut surveyor = Surveyor::new(seed, taken);
                let (mut follow, mut squares) = (None, (0, VecDeque::new()));
                let mut reach: Option<(Foot, Arc<Vec<Survey>>, usize)> = None;
                loop {
                    let idle = follow.is_none() && squares.1.is_empty() && reach.is_none();
                    let first = if idle { words.recv().ok() } else { None };
                    if idle && first.is_none() {
                        break;
                    }
                    // Only the latest of each matters.
                    for word in first.into_iter().chain(words.try_iter()) {
                        match word {
                            Word::Follow(ask) => follow = Some(ask),
                            Word::Reach(foot, surveys) => reach = Some((foot, surveys, 0)),
                            Word::Squares(learnt, list) => squares = (learnt, list.into()),
                            Word::Old(at, data) => surveyor.learn(at, &data),
                        }
                    }
                    let news = if let Some(ask) = follow.take() {
                        News::Ends(ask.path, surveyor.follow(&ask))
                    } else if let Some(square) = squares.1.pop_front() {
                        News::Square(squares.0, square, surveyor.tops(square))
                    } else if let Some((foot, surveys, i)) = &mut reach {
                        let Some(beacon) = surveys.get(*i).map(|s| s.beacon) else {
                            reach = None;
                            continue;
                        };
                        *i += 1;
                        News::Ways(*foot, beacon, surveyor.ways(*foot, beacon, surveys))
                    } else {
                        continue;
                    };
                    if say.send(news).is_err() {
                        break;
                    }
                }
            })
            .expect("sight thread");
        Self { tell, news, asked: None, surveys: Arc::default(), learnt: 0, foot: None, ways: FxHashMap::default(), unsure: 0.0, locks: Vec::new(), far: None, chart: Chart::new(art.colours.clone()), ends: None, over: None }
    }

    /// What the server tells of the land that the seed doesn't know.
    pub fn learn(&mut self, at: IVec3, data: Arc<[u8]>) {
        let _ = self.tell.send(Word::Old(at, data));
        self.learnt += 1;
        self.chart.forget();
        (self.asked, self.foot) = (None, None);
    }

    pub fn told(&mut self, surveys: Vec<Survey>) {
        self.ways.retain(|b, _| surveys.iter().any(|s| s.beacon == *b));
        self.surveys = Arc::new(surveys);
        self.chart.again();
        (self.asked, self.foot) = (None, None);
    }

    /// Follows the shot this path is for, from a cannon at `foot`.
    pub fn update(&mut self, dt: f32, foot: DVec3, path: Path, world: &VoxelWorld, view: ViewDistance) {
        // Shots go down from one that hangs, and only from one that does.
        let here = Foot { at: foot, hangs: path.vel.y < 0.0, view };
        if self.foot != Some(here) {
            self.foot = Some(here);
            let _ = self.tell.send(Word::Reach(here, Arc::clone(&self.surveys)));
        }
        self.unsure += dt;
        if self.asked.is_none_or(|(p, _)| p != path) {
            self.ask(path, 0);
        }
        for n in self.news.try_iter() {
            match n {
                News::Ends(p, far) => self.far = Some((p, far)),
                News::Ways(from, beacon, ways) if from == here && self.surveys.iter().any(|s| s.beacon == beacon) => {
                    self.ways.insert(beacon, ways);
                    self.unsure = 1.0;
                }
                News::Ways(..) => {}
                News::Square(learnt, square, tops) if learnt == self.learnt => self.chart.got(square, tops),
                News::Square(..) => {}
            }
        }
        // Now and then, for somebody may have built something in the way.
        if self.unsure > 0.5 {
            self.unsure = 0.0;
            let clear = |aim: &Aim, beacon: IVec3| {
                let p = aim.path(foot);
                let hit = p.follow(0, p.down_to(beacon.y as f64), |c| world.block(c).map_or_else(|| here.loads(c), stops).then_some(()));
                hit.is_none_or(|(step, _)| p.at(step).distance(top_center(beacon)) < CLOSE)
            };
            let lock = |s: &Survey| {
                let aim = *self.ways.get(&s.beacon)?.iter().find(|a| clear(a, s.beacon))?;
                Some(Lock { beacon: s.beacon, aim, dir: (top_center(s.beacon) - foot - DVec3::Y * pivot(here.hangs)).normalize_or(DVec3::Y) })
            };
            self.locks = self.surveys.iter().filter(|s| away(foot, s.beacon)).filter_map(lock).collect();
        }
        // What's loaded here counts for more than what the seed says.
        if let Some((p, far)) = self.far
            && p == path
            && let Some(from) = goes_on(path, far, world)
            && self.asked.is_some_and(|(_, f)| f < from)
        {
            self.ask(path, from);
        }
        let near = path.follow(0, path.down_to(FLOOR), |c| world.block(c).is_some_and(stops).then_some(()));
        let far = self.far.filter(|(p, f)| *p == path && world.block(path.at(f.step + 1).floor().as_ivec3()).is_none()).map(|(_, f)| f);
        let isle = self.far.and_then(|(_, f)| f.isle);
        let side = far.is_some_and(|f| f.side);
        let (step, side) = match (near.map(|(s, _)| s), far.map(|f| f.step)) {
            (Some(a), b) if b.is_none_or(|b| a <= b) => {
                // Whether there's something to stand on right under that.
                let c = path.at(a).floor().as_ivec3();
                let under = (UPPER_LAYER_Y..=c.y).rev().find_map(|y| world.block(c.with_y(y)).is_none_or(stops).then_some(()));
                (Some(a), under.is_none())
            }
            (_, b) => (b, side),
        };
        self.ends = match (step, self.ends) {
            (Some(step), _) => {
                let y = path.at(step).y;
                let what = match y {
                    _ if path.vel_at(step).y > 0.0 => Ends::Rock,
                    y if y < UPPER_LAYER_Y as f64 => Ends::Stony,
                    _ if side => Ends::Side(isle.unwrap_or("islands")),
                    _ => Ends::Isle(isle.unwrap_or("islands")),
                };
                Some((step, y, what))
            }
            // Until it's worked out, it ends as high up as the last one did.
            (None, Some((step, y, Ends::Rock))) => Some((step, y, Ends::Rock)),
            (None, Some((_, y, what))) => Some((path.down_to(y), y, what)),
            (None, None) => None,
        };
        let Some((step, ..)) = self.ends else { return };
        let (land, to) = shows(path, step);
        let off = |s: &&Survey| DVec2::new(s.beacon.x as f64 + 0.5, s.beacon.z as f64 + 0.5).distance(to);
        let there = |s: &&Survey| (s.beacon.y >= UPPER_LAYER_Y) == (land == Layer::Islands) && away(foot, s.beacon) && off(s) < self.chart.ring();
        self.over = self.surveys.iter().filter(there).min_by(|a, b| off(a).total_cmp(&off(b))).map(|s| s.beacon);
        if let Some(list) = self.chart.update(dt, land, to, &self.surveys) {
            let _ = self.tell.send(Word::Squares(self.learnt, list));
        }
    }

    fn ask(&mut self, path: Path, from: u32) {
        self.asked = Some((path, from));
        let _ = self.tell.send(Word::Follow(Ask { path, from, surveys: Arc::clone(&self.surveys) }));
    }

    /// The beacons with a clear way there.
    pub fn locks(&self) -> &[Lock] {
        &self.locks
    }

    /// The beacon that lies in the ring on the map.
    pub fn over(&self) -> Option<IVec3> {
        self.over
    }

    /// Whether there's a beacon that way, or in the ring on the map, but no
    /// clear way there.
    pub fn shut(&self, dir: Vec3) -> bool {
        let Some(foot) = self.foot else { return false };
        let near = |s: &&Survey| away(foot.at, s.beacon) && (self.over == Some(s.beacon) || (top_center(s.beacon) - foot.at - DVec3::Y * pivot(foot.hangs)).angle_between(dir.as_dvec3()) < DRAWN);
        let open = |s: &Survey| self.locks.iter().any(|l| l.beacon == s.beacon);
        self.surveys.iter().filter(near).any(|s| self.ways.contains_key(&s.beacon) && !open(s))
    }

    /// Shows more of the land on the map, or less.
    pub fn zoom(&mut self, out: bool) {
        self.chart.zoom(out);
    }

    pub fn picture(&self) -> &Picture {
        self.chart.picture()
    }

    /// How high up the shot ends, as far as that's known.
    pub fn ends_at(&self) -> Option<f64> {
        self.ends.map(|e| e.1)
    }

    /// Where a shot ends, once that's worked out, and whether that's on
    /// an island.
    #[cfg(test)]
    pub fn settled(&self, path: Path) -> Option<(DVec3, bool)> {
        self.far.filter(|(p, _)| *p == path)?;
        self.ends.map(|(step, _, ends)| (path.at(step), matches!(ends, Ends::Isle(_))))
    }

    /// What becomes of the shot, in words. `what` is fired: "you" or "a bag".
    pub fn say(&self, path: Path, what: &str) -> (Color, String) {
        let Some((step, _, ends)) = self.ends else { return (gui::MUTED, "Working out where it goes...".into()) };
        let at = path.at(step);
        let secs = (step as f64 / STEPS as f64).round();
        let along = (at - path.from).with_y(0.0).length();
        let (way, down) = if path.vel.y < 0.0 { ("down", "down ") } else { ("up", "") };
        match ends {
            Ends::Rock => (gui::ERROR, format!("Hits rock on the way up, {:.0} blocks above", at.y - path.from.y)),
            Ends::Side(name) => (gui::ERROR, format!("Hits the side of the {name} and falls: {along:.0} blocks off")),
            Ends::Isle(name) => (gui::TEXT, format!("Fires {what} {way} to the {name}: {along:.0} blocks off, in {secs:.0} s")),
            Ends::Stony if way == "up" && path.at(path.top().min(step)).y > AMONG_ISLANDS => {
                (gui::WARN, format!("Goes past the islands and down to stony ground, {along:.0} blocks off, in {secs:.0} s"))
            }
            Ends::Stony => (gui::TEXT, format!("Fires {what} {down}to stony ground, {along:.0} blocks off, in {secs:.0} s")),
        }
    }

    /// Draws the shot's way over the view, seen from `cam`. `locked` is the
    /// beacon it's aimed at.
    pub fn draw(&self, ui: &mut UiBatch, path: Path, locked: Option<IVec3>, cam: &Camera, (s, w, h): (f32, f32, f32)) {
        let see = project(cam, w, h);
        let dot = |ui: &mut UiBatch, p: DVec3, size: f32, c: Color| {
            if let Some((x, y)) = see(p) {
                let size = (size * s).round().max(1.0);
                ui.rect((x - size / 2.0).round(), (y - size / 2.0).round(), size, size, c);
            }
        };
        for p in self.chart.shores() {
            dot(ui, p, 1.0, [212, 220, 232, 150]);
        }
        for s in self.surveys.iter() {
            dot(ui, s.beacon.as_dvec3() + 0.5, 3.0, BEACON);
        }
        // The ones within reach have corners around them, and say how far off
        // they are.
        for l in &self.locks {
            let at = l.beacon.as_dvec3() + 0.5;
            let Some((x, y)) = see(at) else { continue };
            let (r, long, t) = (7.0 * s, 3.0 * s, s.round().max(1.0));
            let c = if locked == Some(l.beacon) { gui::WHITE } else { BEACON };
            for (sx, sy) in [(-1.0, -1.0), (1.0, -1.0), (-1.0, 1.0), (1.0, 1.0)] {
                let (cx, cy) = ((x + sx * r).round(), (y + sy * r).round());
                ui.rect(if sx < 0.0 { cx } else { cx - long + t }, cy, long, t, c);
                ui.rect(cx, if sy < 0.0 { cy } else { cy - long + t }, t, long, c);
            }
            let off = format!("{:.0}", at.distance(cam.pos));
            ui.label((x - UiBatch::text_width(&off, s * 0.75) / 2.0).round(), (y - r - 9.0 * s).round(), s * 0.75, c, &off);
        }
        let Some((step, _, ends)) = self.ends else { return };
        let bad = matches!(ends, Ends::Rock | Ends::Side(_));
        for i in (STEPS / 14..step).step_by(STEPS as usize / 14) {
            let close = bad && step - i < STEPS / 2;
            let far = path.at(i).distance(cam.pos) as f32;
            dot(ui, path.at(i), (60.0 / far.max(1.0)).clamp(1.0, 2.0), if close { gui::ERROR } else { TRAIL });
        }
        // The ring it lands in, never too small to see.
        let end = path.at(step);
        let Some((x, y)) = see(end) else { return };
        let size = see(end + DVec3::new(cam.yaw.cos() as f64, 0.0, -cam.yaw.sin() as f64) * 4.0).map_or(0.0, |(a, _)| (a - x).abs());
        let r = size.max(5.0 * s);
        for i in 0..28 {
            let (sin, cos) = (i as f32 / 28.0 * std::f32::consts::TAU).sin_cos();
            let t = (1.5 * s).round();
            ui.rect((x + cos * r - t / 2.0).round(), (y + sin * r * 0.7 - t / 2.0).round(), t, t, ring(ends, locked));
        }
    }

    /// Draws the map at the side of the screen. `keys` zoom it
    /// in and out.
    pub fn draw_map(&self, ui: &mut UiBatch, path: Path, locked: Option<IVec3>, keys: &[String; 2], size: (f32, f32, f32)) {
        let Some((step, _, ends)) = self.ends else { return };
        self.chart.show(ui, (path, step), ring(ends, locked), &self.surveys, keys, size);
    }
}

/// The colour of the ring a shot ends in.
fn ring(ends: Ends, locked: Option<IVec3>) -> Color {
    match ends {
        Ends::Rock | Ends::Side(_) => gui::ERROR,
        _ if locked.is_some() => BEACON,
        _ => gui::WARN,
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

struct Surveyor {
    islands: Islands,
    look: OldLook,
    /// Bottom and top of the islands over a place, and what kind they are.
    columns: FxHashMap<IVec2, Vec<(i32, i32, &'static str)>>,
}

impl Surveyor {
    fn new(seed: u64, taken: Vec<IVec2>) -> Self {
        let islands = Islands::around(seed, taken.into_iter().collect::<FxHashSet<_>>());
        Self { islands, look: OldLook::default(), columns: FxHashMap::default() }
    }

    fn learn(&mut self, at: IVec3, data: &[u8]) {
        if let Ok(b) = codec::decode_blocks(data, None) {
            self.look.add(at, b);
        }
    }

    fn follow(&mut self, ask: &Ask) -> Far {
        let last = ask.path.down_to(FLOOR);
        let hit = ask.path.follow(ask.from, last, |c| self.meets(c, &ask.surveys));
        let Some((step, isle)) = hit else { return Far { step: last, isle: None, side: false } };
        let c = ask.path.at(step).floor().as_ivec3();
        let side = c.y >= UPPER_LAYER_Y && !(UPPER_LAYER_Y..=c.y).rev().any(|y| self.meets(c.with_y(y), &ask.surveys).is_some());
        Far { step, isle, side }
    }

    /// The first few ways from a cannon's foot to a beacon with nothing in
    /// between, further off than what's loaded.
    fn ways(&mut self, from: Foot, beacon: IVec3, surveys: &[Survey]) -> Vec<Aim> {
        let to = top_center(beacon);
        let foot = from.at;
        if !away(foot, beacon) {
            return Vec::new();
        }
        let all = aims_at(foot, to, from.hangs);
        // Not twelve that are all but the same: one tree would block them all.
        let tilts = || all.iter().map(|a| a.tilt);
        let apart = (tilts().max().unwrap_or(0) - tilts().min().unwrap_or(0)) / WAYS as i16;
        let mut out: Vec<Aim> = Vec::new();
        for aim in all {
            if out.iter().any(|a| (a.tilt - aim.tilt).abs() < apart) {
                continue;
            }
            // A flat one can miss the beacon by a hair, and go on for long.
            let path = aim.path(foot);
            let hit = path.follow(0, path.down_to(to.y - CLOSE), |c| if from.loads(c) { None } else { self.meets(c, surveys) });
            if hit.map_or(from.loads(beacon), |(step, _)| path.at(step).distance(to) < CLOSE) {
                out.push(aim);
            }
        }
        out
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

    /// The land in a square, from above.
    fn tops(&self, (land, cell, at): Square) -> Tops {
        let sketch = self.islands.sketch(land, at, cell);
        let sketch = if land == Layer::Islands { self.look.draw_over(sketch, at, cell) } else { sketch };
        let tops = (0..CHUNK_SIZE * CHUNK_SIZE).map(|i| {
            let s = sketch.as_ref()?;
            let is = |y: i32| s.at(i % CHUNK_SIZE, y, i / CHUNK_SIZE);
            let y = (s.low..s.low + s.layers()).rev().find(|y| is(*y) != blocks::AIR)?;
            Some(((y + 1) * cell - 1, is(y)))
        });
        Arc::new(tops.collect())
    }
}

/// Which way it's aimed, in words.
pub fn settings(aim: Aim) -> String {
    format!("Turn {:.2}   Tilt {:.2}", aim.turn_degrees(), aim.tilt_degrees())
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::cannon::NOTCHES;
    use oc_protocol::{NOTHING, SURVEY};

    fn surveyor() -> Surveyor {
        Surveyor::new(1234, Vec::new())
    }

    #[test]
    fn it_tells_a_landing_from_a_miss_and_shows_what_it_missed() {
        let mut s = surveyor();
        let ground = s.islands.stony().height(420, 0);
        let from = DVec3::new(420.5, ground as f64 + 1.0, 0.5);
        let ask = |turn: f64, tilt: f64, power| Ask {
            path: Aim { turn: (turn * NOTCHES as f64) as u16, tilt: (tilt * NOTCHES as f64) as i16, power }.path(from),
            from: 0,
            surveys: Arc::default(),
        };
        // West and steeply, it comes down on home.
        let home = ask(270.0, 85.0, 100);
        let far = s.follow(&home);
        assert_eq!(far.isle, Some("Meadow"));
        assert!(home.path.vel_at(far.step).y < 0.0 && home.path.at(far.step).y > 950.0);
        // The map there agrees, however fine it's drawn.
        let end = home.path.at(far.step);
        for cell in [1, 2, 4, 8] {
            let c = IVec2::new(end.x as i32, end.z as i32).div_euclid(IVec2::splat(cell));
            let square = c.div_euclid(IVec2::splat(CHUNK_SIZE));
            let q = c - square * CHUNK_SIZE;
            let top = s.tops((Layer::Islands, cell, square))[(q.y * CHUNK_SIZE + q.x) as usize];
            assert!(top.is_some_and(|(y, _)| (y as f64 - end.y).abs() < 12.0), "{top:?} at {cell}, and it ends at {end}");
        }
        // Too little power, and it falls back to where it came from.
        let short = ask(270.0, 80.0, 33);
        let far = s.follow(&short);
        let end = short.path.at(far.step);
        assert!(far.isle.is_none() && end.y < 300.0);
        assert!(s.tops((Layer::Stony, 4, IVec2::ZERO)).iter().all(Option::is_some), "there's ground everywhere below");
    }

    #[test]
    fn the_side_of_an_island_is_no_landing() {
        let mut s = surveyor();
        // Level with the middle of home's edge, coming in from the west.
        let (x, top, bottom) = (-900..0)
            .find_map(|x| {
                let q = DVec2::new(x as f64 + 0.5, 0.5);
                let (top, bottom, ..) = s.islands.isles_in(q, q).iter().find_map(|i| s.islands.outline(i, q.x, q.y))?;
                (top - bottom > 8).then_some((x, top, bottom))
            })
            .expect("an edge");
        let mut at = |y: f64, vel: DVec3| {
            let path = Path { from: DVec3::new(x as f64 - 30.0, y, 0.5), vel };
            (path, s.follow(&Ask { path, from: 0, surveys: Arc::default() }))
        };
        let (path, far) = at((top + bottom) as f64 / 2.0 + 1.0, DVec3::new(300.0, 0.0, 0.0));
        assert!(far.isle.is_some() && far.side, "{far:?} at {}", path.at(far.step));
        let (path, far) = at(top as f64 + 60.0, DVec3::new(21.0, 0.0, 0.0));
        assert!(far.isle.is_some() && !far.side, "{far:?} at {}", path.at(far.step));
    }

    #[test]
    fn the_map_shows_where_a_shot_ends_and_not_what_it_flies_past() {
        let from = DVec3::new(420.5, 60.0, 0.5);
        // From one place on the ground to another, by way of the sky.
        let lob = Aim { turn: 9000, tilt: 6500, power: 100 }.path(from);
        assert!(lob.at(lob.top()).y > 1000.0);
        let step = lob.down_to(60.0);
        let (land, to) = shows(lob, step);
        assert_eq!(land, Layer::Stony);
        assert!((to.x - lob.at(step).x).abs() < 1e-9 && to.x - lob.at(lob.down_to(1000.0)).x > 500.0);
        assert_eq!(shows(lob, lob.down_to(1000.0)).0, Layer::Islands);
    }

    #[test]
    fn it_goes_on_where_the_land_is_not_as_the_seed_has_it() {
        use oc_core::{BlockStorage, ChunkPos, LightStorage};
        let mut s = surveyor();
        let ground = s.islands.stony().height(420, 0);
        let path = Aim { turn: 27000, tilt: 8500, power: 100 }.path(DVec3::new(420.5, ground as f64 + 1.0, 0.5));
        let far = s.follow(&Ask { path, from: 0, surveys: Arc::default() });
        let mut world = VoxelWorld::new();
        assert_eq!(goes_on(path, far, &world), None, "nothing's known of it");
        // Somebody has dug it all away.
        let hit = ChunkPos::from_block(path.at(far.step + 1).floor().as_ivec3());
        let changes = &mut oc_core::light::LightChanges::new();
        world.insert_chunk(hit, Arc::new(BlockStorage::default()), Arc::new(LightStorage::default()), changes);
        let from = goes_on(path, far, &world).expect("it goes on from there");
        assert!(from > far.step && world.block(path.at(from).floor().as_ivec3()).is_none());
        let next = s.follow(&Ask { path, from, surveys: Arc::default() });
        assert!(next.step > far.step && goes_on(path, next, &world).is_none(), "{next:?}");
    }

    #[test]
    fn a_beacon_knows_better_than_the_seed() {
        let mut s = surveyor();
        let beacon = IVec3::new(0, 1100, 0);
        let corner = IVec2::splat(-SURVEY / 2);
        let survey = Survey { beacon, corner, tops: vec![(1099, blocks::STONE); (SURVEY * SURVEY) as usize] };
        let path = Path { from: DVec3::new(0.5, 1300.0, 0.5), vel: DVec3::ZERO };
        let far = s.follow(&Ask { path, from: 0, surveys: Arc::new(vec![survey.clone()]) });
        assert!((path.at(far.step).y - 1100.0).abs() < 0.5);
        // And of a hole somebody has dug right through.
        let hole = Survey { tops: vec![(NOTHING, blocks::AIR); survey.tops.len()], ..survey };
        let far = s.follow(&Ask { path, from: 0, surveys: Arc::new(vec![hole]) });
        assert!(path.at(far.step).y < 300.0, "it stops at {}", path.at(far.step).y);
    }

    fn stands(at: DVec3) -> Foot {
        Foot { at, hangs: false, view: ViewDistance { horizontal: 2, vertical: 1 } }
    }

    #[test]
    fn one_that_hangs_over_a_hole_finds_its_ways_down() {
        let mut s = surveyor();
        // Right in the middle of home, where the seed knows of no hole.
        let (x, z) = (8, 8);
        let tops = s.tops((Layer::Islands, 1, IVec2::ZERO));
        let top = tops[(z * CHUNK_SIZE + x) as usize].expect("home").0;
        let foot = Foot { at: DVec3::new(x as f64 + 0.5, top as f64 - 1.0, z as f64 + 0.5), hangs: true, view: ViewDistance { horizontal: 12, vertical: 4 } };
        assert!(s.meets(foot.at.floor().as_ivec3(), &[]).is_some());
        let ground = |s: &mut Surveyor, x, z| s.islands.stony().height(x, z);
        for (bx, bz) in [(40, -30), (500, 200)] {
            let beacon = IVec3::new(bx, ground(&mut s, bx, bz) + 30, bz);
            let survey = Survey { beacon, corner: IVec2::new(bx, bz) - SURVEY / 2, tops: vec![(beacon.y as i16, blocks::STONE); (SURVEY * SURVEY) as usize] };
            let ways = s.ways(foot, beacon, &[survey]);
            assert!(!ways.is_empty(), "none to {beacon}");
            for w in &ways {
                let p = w.path(foot.at);
                assert!(w.hangs() && p.at(p.down_to(beacon.y as f64 + 1.0)).distance(top_center(beacon)) < CLOSE);
            }
        }
    }

    #[test]
    fn it_finds_the_clear_ways_to_a_beacon() {
        let mut s = surveyor();
        let ground = s.islands.stony().height(420, 0);
        let foot = DVec3::new(420.5, ground as f64 + 1.0, 0.5);
        // On top of home, as its surroundings are.
        let square = s.tops((Layer::Islands, 1, IVec2::new(-1, -1)));
        let tops: Vec<_> = (0..SURVEY * SURVEY).map(|_| (1040, blocks::STONE)).collect();
        assert!(square.iter().flatten().all(|(y, _)| *y < 1040));
        let beacon = IVec3::new(-16, 1040, -16);
        let survey = Survey { beacon, corner: IVec2::new(beacon.x, beacon.z) - SURVEY / 2, tops };
        let ways = s.ways(stands(foot), beacon, std::slice::from_ref(&survey));
        assert!(!ways.is_empty() && ways.len() <= WAYS + 1);
        for w in &ways {
            let ask = Ask { path: w.path(foot), from: 0, surveys: Arc::new(vec![survey.clone()]) };
            let far = s.follow(&ask);
            assert!(ask.path.at(far.step).distance(top_center(beacon)) < CLOSE);
        }
        // One right beside the cannon is for coming back.
        for (off, some) in [(60, false), (140, true)] {
            let beacon = foot.as_ivec3() + IVec3::new(off, 40, 0);
            let survey = Survey { beacon, corner: IVec2::new(beacon.x, beacon.z) - SURVEY / 2, tops: vec![(beacon.y as i16, blocks::STONE); survey.tops.len()] };
            assert_eq!(!s.ways(stands(foot), beacon, &[survey]).is_empty(), some, "{off} blocks off");
        }
        // A roof over it, and there's no way.
        let roof = Survey { tops: survey.tops.iter().map(|(y, b)| (y + 12, *b)).collect(), ..survey };
        assert!(s.ways(stands(foot), beacon, &[roof]).is_empty());
    }

    /// Holds the sight against the land as it's really made.
    /// `cargo test --release -p oc-client sight_truth -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn sight_truth() {
        let mut s = surveyor();
        let local = |c: IVec3| {
            let q = c.rem_euclid(IVec3::splat(CHUNK_SIZE));
            oc_core::local_index(q.x, q.y, q.z)
        };
        let made = oc_worldgen::Generator::new(1234);
        let mut chunks: FxHashMap<oc_core::ChunkPos, oc_core::BlockStorage> = FxHashMap::default();
        let (mut all, mut lost, mut gained, mut near, mut sides, mut wrong) = (0, 0, 0, 0, 0u32, 0);
        for (x, z) in [(420, 0), (300, 250), (-350, 200), (100, -420), (700, 600)] {
            let from = DVec3::new(x as f64 + 0.5, s.islands.stony().height(x, z) as f64 + 1.0, z as f64 + 0.5);
            for i in 0..600u32 {
                let aim = Aim { turn: (i * 1511 % 36000) as u16, tilt: if i % 3 == 0 { 4500 + (i * 379 % 3100) as i16 } else { 7600 + (i * 379 % 1200) as i16 }, power: [100, 95, 90, 85][i as usize % 4] };
                let path = aim.path(from);
                let far = s.follow(&Ask { path, from: 0, surveys: Arc::default() });
                let real = path.follow(0, path.down_to(FLOOR), |c| {
                    let at = oc_core::ChunkPos::from_block(c);
                    let chunk = chunks.entry(at).or_insert_with(|| made.generate(at));
                    stops(chunk.get(local(c))).then_some(c)
                });
                let Some((step, cell)) = real else { println!("nothing under {}", path.at(far.step)); continue };
                all += 1;
                let (said, is) = (path.at(far.step), path.at(step));
                let high = |p: DVec3| p.y > UPPER_LAYER_Y as f64;
                let up = |step| path.vel_at(step).y > 0.0;
                if high(is) && !up(step) {
                    let c = is.floor().as_ivec3();
                    let mut solid = |y| {
                        let at = oc_core::ChunkPos::from_block(c.with_y(y));
                        stops(chunks.entry(at).or_insert_with(|| made.generate(at)).get(local(c.with_y(y))))
                    };
                    let side = !(UPPER_LAYER_Y..=c.y).rev().any(&mut solid);
                    sides += side as u32;
                    if side != far.side && high(said) {
                        wrong += 1;
                        println!("  {} the side: said {said:.0}, is {is:.0}", if side { "missed" } else { "made up" });
                    }
                }
                if (high(said), up(far.step)) != (high(is), up(step)) {
                    if high(said) { lost += 1 } else { gained += 1 }
                    println!("{aim:?} from {x} {z}: said {said:.0} {:?} up {}, is {is:.0} {} up {}", far.isle, up(far.step), chunks[&oc_core::ChunkPos::from_block(cell)].get(local(cell)).def().name, up(step));
                } else if said.distance(is) > 12.0 {
                    near += 1;
                    println!("  {:.0} blocks off: said {said:.0}, is {is:.0}", said.distance(is));
                }
            }
        }
        println!("{all} shots: {lost} short of an island they should reach, {gained} met one unforeseen, {near} more than 12 blocks off, {sides} against a side, {wrong} of those told wrong");
        // From one place on the ground to another.
        let (mut shots, mut worst) = (0, 0.0f64);
        for i in 0..60 {
            let place = |x: i32, z: i32| DVec3::new(x as f64 + 0.5, s.islands.stony().height(x, z) as f64 + 1.0, z as f64 + 0.5);
            let foot = place(i * 397 % 1500 - 700, i * 631 % 1500 - 700);
            let to = place(i * 211 % 1700 - 800, i * 877 % 1700 - 800);
            let clear = aims_at(foot, to, false).into_iter().map(|a| a.path(foot)).find(|path| {
                let far = s.follow(&Ask { path: *path, from: 0, surveys: Arc::default() });
                path.at(far.step).distance(to) < CLOSE
            });
            let Some(path) = clear else { continue };
            let real = path.follow(0, path.down_to(FLOOR), |c| {
                let at = oc_core::ChunkPos::from_block(c);
                stops(chunks.entry(at).or_insert_with(|| made.generate(at)).get(local(c))).then_some(())
            });
            let off = path.at(real.expect("ground").0).distance(to);
            shots += 1;
            worst = worst.max(off);
            if off > 6.0 {
                println!("  from {foot:.0} to {to:.0} ends {off:.0} blocks off");
            }
        }
        println!("{shots} shots from ground to ground: the worst ends {worst:.1} blocks off");
    }

    /// Shoots at beacons the way the cannon is drawn to them, over the land as
    /// it's really made, trees and all.
    /// `cargo test --release -p oc-client beacon_truth -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn beacon_truth() {
        let shoot = |(what, from_high, to_high, hangs): (&str, bool, bool, bool)| {
            let mut s = surveyor();
            let made = oc_worldgen::Generator::new(1234);
            let mut chunks: FxHashMap<ChunkPos, oc_core::BlockStorage> = FxHashMap::default();
            let mut solid = |c: IVec3| {
                let at = ChunkPos::from_block(c);
                let q = c - at.origin();
                stops(chunks.entry(at).or_insert_with(|| made.generate(at)).get(oc_core::local_index(q.x, q.y, q.z)))
            };
            // The highest block in a column, on the ground or on the islands.
            let top = |s: &mut Surveyor, high: bool, x: i32, z: i32, solid: &mut dyn FnMut(IVec3) -> bool| {
                let at = IVec2::new(x, z);
                let from = if high { s.tops((Layer::Islands, 1, at >> 5))[((z & 31) * CHUNK_SIZE + (x & 31)) as usize]?.0 } else { s.islands.stony().height(x, z) };
                (from - 8..from + 40).rev().find(|y| solid(IVec3::new(x, *y, z)))
            };
            let (mut shots, mut none, mut short, mut secs) = (0, 0, 0, 0.0);
            for i in 0..400i32 {
                if shots == 20 {
                    break;
                }
                let place = |k: i32| (i * k % 1300 - 600, i * (k + 88) % 1300 - 600);
                let ((x, z), (bx, bz)) = (place(397), place(211));
                let (Some(y), Some(by)) = (top(&mut s, from_high, x, z, &mut solid), top(&mut s, to_high, bx, bz, &mut solid)) else { continue };
                // One that hangs does so well under the island's edge.
                let y = if hangs { (UPPER_LAYER_Y..y).find(|y| solid(IVec3::new(x, *y, z))).unwrap() - 3 } else { y + 1 };
                let foot = Foot { at: DVec3::new(x as f64 + 0.5, y as f64, z as f64 + 0.5), hangs, view: ViewDistance { horizontal: 2, vertical: 1 } };
                let beacon = IVec3::new(bx, by + 1, bz);
                if !away(foot.at, beacon) {
                    continue;
                }
                let corner = IVec2::new(bx, bz) - SURVEY / 2;
                let tops = (0..SURVEY * SURVEY).map(|i| {
                    let p = corner + IVec2::new(i % SURVEY, i / SURVEY);
                    if p == IVec2::new(bx, bz) { return (beacon.y as i16, blocks::BEACON) }
                    top(&mut s, to_high, p.x, p.y, &mut solid).map_or((NOTHING, blocks::AIR), |y| (y as i16, blocks::STONE))
                });
                let survey = Survey { beacon, corner, tops: tops.collect() };
                let ways = s.ways(foot, beacon, &[survey]);
                // As the game does, leave out those blocked near the cannon.
                let near = |c| foot.loads(c);
                let open = ways.iter().find(|a| a.path(foot.at).follow(0, STEPS * 4, |c| (near(c) && c != beacon && solid(c)).then_some(())).is_none());
                let Some(aim) = open else { none += 1; continue };
                let path = aim.path(foot.at);
                let hit = path.follow(0, path.down_to(FLOOR), |c| (c == beacon || solid(c)).then_some(()));
                let step = hit.expect("ground").0;
                shots += 1;
                secs += path.down_to(beacon.y as f64) as f64 / STEPS as f64;
                let off = path.at(step).distance(top_center(beacon));
                if off > CLOSE + 1.0 {
                    short += 1;
                    println!("  {what}: {aim:?} ends {off:.0} blocks off, {:.0} above the beacon", path.at(step).y - beacon.y as f64);
                }
            }
            println!("{what}: {shots} shots, {short} stopped short, {none} with no way, {:.1} s each", secs / shots.max(1) as f64);
        };
        std::thread::scope(|on| {
            for case in [("ground to island", false, true, false), ("ground to ground", false, false, false), ("island to island", true, true, false), ("island down to ground", true, false, true)] {
                on.spawn(move || shoot(case));
            }
        });
    }

    /// `cargo test --release -p oc-client sight_throughput -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn sight_throughput() {
        let mut s = surveyor();
        let from = DVec3::new(420.5, 100.0, 0.5);
        let mut times = vec![("following", Vec::new())];
        for i in 0..200 {
            let aim = Aim { turn: 27000 + i * 5, tilt: 8400, power: 100 };
            let ask = Ask { path: aim.path(from), from: 0, surveys: Arc::default() };
            let t = std::time::Instant::now();
            s.follow(&ask);
            times[0].1.push(t.elapsed().as_secs_f64() * 1e3);
        }
        // What a whole map takes, over home and on the ground.
        for (what, land, cell) in [("high, 1", Layer::Islands, 1), ("high, 2", Layer::Islands, 2), ("high, 4", Layer::Islands, 4), ("high, 8", Layer::Islands, 8), ("low, 1", Layer::Stony, 1), ("low, 4", Layer::Stony, 4), ("low, 8", Layer::Stony, 8)] {
            let squares = (0..36).map(|i| {
                let t = std::time::Instant::now();
                s.tops((land, cell, IVec2::new(i % 6 - 3, i / 6 - 3)));
                t.elapsed().as_secs_f64() * 1e3
            });
            times.push((what, squares.collect()));
        }
        for (what, mut v) in times {
            let (first, all) = (v[0], v.iter().sum::<f64>());
            v.sort_by(f64::total_cmp);
            println!("{what}: {all:.0} ms in all, first {first:.1} ms, half within {:.2} ms, all within {:.1} ms", v[v.len() / 2], v[v.len() - 1]);
        }
    }
}
