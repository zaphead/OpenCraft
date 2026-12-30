//! The map in a cannon's sight: the land from above around where the shot
//! ends. It's put together from squares, which the sight's thread draws from
//! the world's seed, and shown as one picture that glides under a frame.

use std::sync::Arc;

use glam::{DVec2, DVec3, IVec2};
use oc_core::cannon::{Path, STEPS};
use oc_core::{BlockId, CHUNK_SIZE};
use oc_protocol::{NOTHING, SURVEY, Survey};
use oc_worldgen::islands::sketch::Layer;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::card::metres;
use crate::gui::{self, Color};
use crate::render::ui::UiBatch;

/// How many blocks wide a cell is at each zoom, from close by to far off.
const CELLS: [i32; 4] = [1, 2, 4, 8];
/// The one squares are drawn at first, as a stand-in for finer ones.
const ROUGH: i32 = 8;
/// Cells across the frame, and across the picture under it: whole squares,
/// with enough to spare that it can glide.
const ACROSS: i32 = 160;
const SQUARES: i32 = 7;
pub const SIDE: i32 = SQUARES * CHUNK_SIZE;
/// How big the frame is, at a GUI scale of 1.
const FRAME: f32 = 140.0;
/// Squares kept at hand.
const KEPT: usize = 600;
/// How far around the middle shores are shown in the view itself.
const SHORES: f64 = 150.0;
const VOID: Color = [16, 20, 30, 170];
/// Where it isn't worked out yet.
const UNKNOWN: Color = [30, 35, 46, 170];
const TRAIL: Color = [240, 236, 222, 220];
pub const BEACON: Color = [150, 215, 255, 255];
/// Water, from far above: its own picture is a plain strong blue.
const WATER: [u8; 3] = [78, 112, 142];

/// The highest cells of a square of land: the topmost block of each, and
/// what it's made of.
pub type Tops = Arc<Vec<Option<(i32, BlockId)>>>;

/// A square of `CHUNK_SIZE` cells a side: of which land, how wide its cells
/// are, and where.
pub type Square = (Layer, i32, IVec2);

/// The picture, and how often it has been drawn anew.
#[derive(Default)]
pub struct Picture {
    pub version: u64,
    pub rgba: Vec<u8>,
}

pub struct Chart {
    colours: Vec<[u8; 3]>,
    squares: FxHashMap<Square, Tops>,
    asked: FxHashSet<Square>,
    zoom: usize,
    /// Blocks across the frame, on its way to what the zoom says.
    across: f64,
    /// The middle of the frame, on its way to where the shot ends.
    at: Option<(Layer, DVec2)>,
    /// What the picture shows: which land, how wide its cells are, and its
    /// first square.
    shows: Option<Square>,
    stale: bool,
    picture: Picture,
    /// Points along the edges of its islands.
    shores: Vec<DVec3>,
}

/// What a beacon sees at a place.
pub fn top_of(s: &Survey, at: IVec2) -> Option<(i16, BlockId)> {
    let q = at - s.corner;
    let inside = q.cmpge(IVec2::ZERO).all() && q.cmplt(IVec2::splat(SURVEY)).all();
    inside.then(|| s.tops.get((q.y * SURVEY + q.x) as usize).copied()).flatten()
}

impl Chart {
    pub fn new(colours: Vec<[u8; 3]>) -> Self {
        let zoom = 2;
        Self {
            colours,
            squares: FxHashMap::default(),
            asked: FxHashSet::default(),
            zoom,
            across: (CELLS[zoom] * ACROSS) as f64,
            at: None,
            shows: None,
            stale: true,
            picture: Picture::default(),
            shores: Vec::new(),
        }
    }

    pub fn picture(&self) -> &Picture {
        &self.picture
    }

    /// Shows more of the land, or less but finer, as far as that goes.
    pub fn zoom(&mut self, out: bool) {
        self.zoom = if out { (self.zoom + 1).min(CELLS.len() - 1) } else { self.zoom.saturating_sub(1) };
    }

    /// How many blocks the ring reaches on it.
    pub fn ring(&self) -> f64 {
        (5.0 / FRAME as f64 * self.across).max(8.0)
    }

    pub fn got(&mut self, square: Square, tops: Tops) {
        self.asked.remove(&square);
        self.squares.insert(square, tops);
        self.stale = true;
    }

    /// Everything is to be drawn again: something about the land was learnt.
    pub fn forget(&mut self) {
        self.squares.clear();
        self.again();
    }

    pub fn again(&mut self) {
        self.asked.clear();
        self.stale = true;
    }

    /// Follows the shot to where it ends. Gives the squares it's short of,
    /// the most wanted first, if those have changed.
    pub fn update(&mut self, dt: f32, land: Layer, to: DVec2, surveys: &[Survey]) -> Option<Vec<Square>> {
        let cell = CELLS[self.zoom];
        let want = (cell * ACROSS) as f64;
        // As a share of itself, so that it goes as fast in as out.
        self.across *= (want / self.across).powf(1.0 - (-dt as f64 * 9.0).exp());
        let at = match self.at {
            Some((l, at)) if l == land && at.distance(to) < self.across => at.lerp(to, 1.0 - (-dt as f64 * 7.0).exp()),
            _ => to,
        };
        self.at = Some((land, at));

        let wide = (cell * CHUNK_SIZE) as f64;
        let first = |at: DVec2, wide: f64| (at / wide - SQUARES as f64 / 2.0 + 0.5).floor().as_ivec2();
        let mut shows = (land, cell, first(at, wide));
        // Within reach of the middle it stays as it is, and needn't be drawn
        // each time that goes to and fro over an edge.
        if let Some((l, c, f)) = self.shows
            && (l, c) == (land, cell)
            && (at / wide - (f.as_dvec2() + SQUARES as f64 / 2.0)).abs().max_element() < 0.5 * (SQUARES - ACROSS / CHUNK_SIZE) as f64
        {
            shows.2 = f;
        }
        if self.shows != Some(shows) {
            self.shows = Some(shows);
            self.stale = true;
        }
        // The rough ones under it first, and then the middle before the rest.
        let lo = shows.2 * cell * CHUNK_SIZE;
        let hi = lo + SIDE * cell - 1;
        let mut all: Vec<Square> = Vec::new();
        for c in if cell == ROUGH { vec![ROUGH] } else { vec![ROUGH, cell] } {
            let w = IVec2::splat(c * CHUNK_SIZE);
            let (a, b) = (lo.div_euclid(w), hi.div_euclid(w));
            let from = all.len();
            all.extend((a.y..=b.y).flat_map(|y| (a.x..=b.x).map(move |x| (land, c, IVec2::new(x, y)))));
            all[from..].sort_by_key(|(.., q)| ((q.as_dvec2() + 0.5) * w.as_dvec2()).distance(at) as i64);
        }
        if self.squares.len() > KEPT {
            self.squares.retain(|k, _| all.contains(k));
        }
        all.retain(|s| !self.squares.contains_key(s));
        let new = all.iter().any(|s| !self.asked.contains(s));
        if new {
            self.asked = all.iter().copied().collect();
        }
        if std::mem::take(&mut self.stale) {
            self.draw(shows, surveys);
        }
        new.then_some(all)
    }

    /// The top of the land in a cell of the picture. Nothing, if that isn't
    /// known yet.
    fn top(&self, (land, cell, first): Square, c: IVec2) -> Option<Option<(i32, BlockId)>> {
        let c = first * CHUNK_SIZE + c;
        [cell, ROUGH].into_iter().find_map(|wide| {
            let c = (c * cell).div_euclid(IVec2::splat(wide));
            let square = c.div_euclid(IVec2::splat(CHUNK_SIZE));
            let q = c - square * CHUNK_SIZE;
            Some(self.squares.get(&(land, wide, square))?[(q.y * CHUNK_SIZE + q.x) as usize])
        })
    }

    fn draw(&mut self, shows: Square, surveys: &[Survey]) {
        let (land, cell, first) = shows;
        let corner = first * CHUNK_SIZE * cell;
        let high = land == Layer::Islands;
        let sees = |s: &&Survey| (s.beacon.y >= oc_core::UPPER_LAYER_Y) == high && (s.corner + SURVEY).cmpgt(corner).all() && s.corner.cmplt(corner + SIDE * cell).all();
        let surveys: Vec<&Survey> = surveys.iter().filter(sees).collect();
        let sharp = |c: IVec2| surveys.iter().find_map(|s| top_of(s, corner + c * cell + cell / 2));
        let mut rgba = Vec::with_capacity((SIDE * SIDE * 4) as usize);
        for y in 0..SIDE {
            for x in 0..SIDE {
                let c = IVec2::new(x, y);
                // Lit from the north-west, so that slopes show.
                let (top, before, most) = match sharp(c) {
                    Some((NOTHING, _)) => (Some(None), None, 0.0),
                    Some((top, b)) => (Some(Some((top as i32, b))), sharp(c - 1).map(|t| t.0 as i32), 0.2),
                    None => (self.top(shows, c), self.top(shows, c - 1).flatten().map(|t| t.0), 0.14),
                };
                let colour = match top {
                    None => UNKNOWN,
                    Some(None) => VOID,
                    Some(Some((top, b))) => {
                        let slope = before.map_or(0, |t| top - t) as f32 / cell as f32;
                        // What a beacon sees stands out from the rest.
                        let clear = if most > 0.15 { 1.08 } else { 0.84 };
                        let k = clear * (1.0 + (slope * 0.3).clamp(-most, most));
                        let own = if b.is_water() { WATER } else { self.colours.get(b.0 as usize).copied().unwrap_or_default() };
                        let [r, g, b] = own.map(|v| (v as f32 * k).min(255.0) as u8);
                        [r, g, b, 255]
                    }
                };
                rgba.extend_from_slice(&colour);
            }
        }
        self.picture = Picture { version: self.picture.version + 1, rgba };

        self.shores.clear();
        // A point every four blocks or so.
        let every = (4 / cell).max(1);
        for c in (0..SIDE).flat_map(|z| (0..SIDE).map(move |x| IVec2::new(x, z))).filter(|c| high && (c.x + c.y) % every == 0) {
            let Some(Some((top, _))) = self.top(shows, c) else { continue };
            for d in [IVec2::X, IVec2::NEG_X, IVec2::Y, IVec2::NEG_Y] {
                let n = c + d;
                if n.cmpge(IVec2::ZERO).all() && n.cmplt(IVec2::splat(SIDE)).all() && self.top(shows, n) == Some(None) {
                    let edge = c.as_dvec2() + 0.5 + d.as_dvec2() * 0.5;
                    for along in if cell > 4 { &[-0.25, 0.25][..] } else { &[0.0] } {
                        let p = corner.as_dvec2() + (edge + d.perp().as_dvec2() * *along) * cell as f64;
                        self.shores.push(DVec3::new(p.x, top as f64 + 1.0, p.y));
                    }
                }
            }
        }
    }

    /// Points along the edges of the islands around where the shot ends.
    pub fn shores(&self) -> impl Iterator<Item = DVec3> {
        let at = self.at.map(|(_, at)| at).unwrap_or_default();
        self.shores.iter().copied().filter(move |p| p.x > at.x - SHORES && p.x < at.x + SHORES && p.z > at.y - SHORES && p.z < at.y + SHORES)
    }

    /// Draws the map at the right of the screen, with a shot that ends after
    /// `step`, and its ring in `ring`.
    pub fn show(&self, ui: &mut UiBatch, (path, step): (Path, u32), ring: Color, surveys: &[Survey], (s, w, h): (f32, f32, f32)) {
        let (Some((_, at)), Some((land, cell, first))) = (self.at, self.shows) else { return };
        let side = (FRAME * s).round();
        let (x0, y0) = ((w - side - 10.0 * s).round(), ((h - side) / 2.0).round());
        gui::board(ui, gui::Rect::new(x0 - 3.0 * s, y0 - 3.0 * s, side + 6.0 * s, side + 6.0 * s), s);
        let corner = at - self.across / 2.0;
        let on = |p: DVec2| ((p - (first * CHUNK_SIZE * cell).as_dvec2()) / (SIDE * cell) as f64).as_vec2().to_array();
        ui.chart(x0, y0, side, side, on(corner), on(corner + self.across));

        let place = |p: DVec3| {
            let q = (DVec2::new(p.x, p.z) - corner) / self.across * side as f64;
            (q.x as f32, q.y as f32)
        };
        // Everything on it is made of dots this big, and stops at its edge.
        let dot = s.round().max(1.0);
        let mut put = |(x, y): (f32, f32), wide: f32, high: f32, c: Color| {
            let (x, y) = ((x - wide * dot / 2.0).round(), (y - high * dot / 2.0).round());
            let (a, b) = (x.max(0.0), y.max(0.0));
            let (wide, high) = ((x + wide * dot).min(side) - a, (y + high * dot).min(side) - b);
            if wide > 0.0 && high > 0.0 {
                ui.rect(x0 + a, y0 + b, wide, high, c);
            }
        };
        // The way there, in dots that lie still on the land.
        let speed = path.vel.with_y(0.0).length();
        let apart = (self.across / 28.0 / speed.max(0.1) * STEPS as f64).max(1.0);
        for i in (1..).map(|i| (i as f64 * apart) as u32).take_while(|i| *i < step) {
            put(place(path.at(i)), 1.0, 1.0, TRAIL);
        }
        // Where the cannon is.
        put(place(path.from), 5.0, 5.0, [0, 0, 0, 160]);
        put(place(path.from), 3.0, 3.0, gui::WHITE);
        // Only the beacons on the land it shows: another may be right over or
        // under where the shot ends, and it goes nowhere near that.
        let here = |s: &&Survey| (s.beacon.y >= oc_core::UPPER_LAYER_Y) == (land == Layer::Islands);
        for b in surveys.iter().filter(here).map(|s| place(s.beacon.as_dvec3() + 0.5)) {
            put(b, 3.0, 3.0, BEACON);
            put(b, 1.0, 1.0, gui::WHITE);
        }
        let (x, y) = place(path.at(step));
        for (dx, dy, wide, high) in [(0, -4, 5, 1), (0, 4, 5, 1), (-4, 0, 1, 5), (4, 0, 1, 5), (-3, -3, 1, 1), (3, -3, 1, 1), (-3, 3, 1, 1), (3, 3, 1, 1), (0, 0, 1, 1)] {
            put((x + dx as f32 * dot, y + dy as f32 * dot), wide as f32, high as f32, ring);
        }
        ui.label((x0 + (side - 5.0 * s) / 2.0).round(), y0 + 2.0 * s, s, gui::WARN, "N");
        // A ruler: a quarter of the way across.
        let far = CELLS[self.zoom] * ACROSS / 4;
        let (long, y) = ((side * far as f32 / self.across as f32).round(), y0 + side - 5.0 * s);
        for (off, c) in [(s, [0, 0, 0, 160]), (0.0, gui::WHITE)] {
            for (dx, dy, wide, high) in [(0.0, 0.0, long, s), (0.0, -2.0 * s, s, 2.0 * s), (long - s, -2.0 * s, s, 2.0 * s)] {
                ui.rect(x0 + 4.0 * s + dx + off, y + dy + off, wide, high, c);
            }
        }
        ui.label(x0 + 4.0 * s, y - 11.0 * s, s, gui::WHITE, &metres(far as f64));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glam::IVec3;
    use oc_core::blocks::{DIRT, GRASS, STONE};

    fn fill(chart: &mut Chart, asked: Vec<Square>, tops: impl Fn(IVec2) -> Option<(i32, BlockId)>) {
        for (land, cell, at) in asked {
            let cells = (0..CHUNK_SIZE * CHUNK_SIZE).map(|i| tops((at * CHUNK_SIZE + IVec2::new(i % CHUNK_SIZE, i / CHUNK_SIZE)) * cell));
            chart.got((land, cell, at), Arc::new(cells.collect()));
        }
    }

    #[test]
    fn it_glides_and_asks_for_each_square_once() {
        let mut c = Chart::new(vec![[100; 3]; BlockId::all().count()]);
        let mut to = DVec2::new(400.0, -90.0);
        let first = c.update(0.016, Layer::Islands, to, &[]).expect("it needs everything");
        assert!(first[0].1 == ROUGH && first.iter().filter(|s| s.1 == 4).count() == 49);
        assert!(c.update(0.016, Layer::Islands, to, &[]).is_none(), "it asks only once");
        // An island in the east.
        fill(&mut c, first, |p| (p.x > 440).then_some((1000, GRASS)));
        c.update(0.016, Layer::Islands, to, &[]);
        assert_eq!(c.picture().rgba.len(), (SIDE * SIDE * 4) as usize);
        assert!(c.shores().count() > 50 && c.shores().all(|p| (p.x - 440.0).abs() <= 8.0 && p.y == 1001.0));
        // It never leaps, nor shows what's beside the picture.
        let mut before = c.at.unwrap().1;
        for i in 0..400 {
            to.x += if i < 200 { 3.0 } else { 0.0 };
            if i == 100 {
                c.zoom(true);
            }
            if let Some(more) = c.update(0.016, Layer::Islands, to, &[]) {
                fill(&mut c, more, |_| None);
            }
            let (at, (_, cell, first)) = (c.at.unwrap().1, c.shows.unwrap());
            assert!(at.distance(before) < 30.0);
            before = at;
            let half = c.across.min((cell * ACROSS) as f64) / 2.0;
            let lo = (first * CHUNK_SIZE * cell).as_dvec2();
            assert!((at - half).cmpge(lo).all() && (at + half).cmple(lo + (SIDE * cell) as f64).all(), "{at} is too near the edge");
        }
        assert!(before.distance(to) < 0.1 && (c.across - 1280.0).abs() < 1.0);
        // It starts over where there's other land, and far off.
        c.update(0.016, Layer::Stony, to, &[]);
        assert_eq!(c.at, Some((Layer::Stony, to)));
        c.update(0.016, Layer::Stony, to + 5000.0, &[]);
        assert_eq!(c.at.unwrap().1, to + 5000.0);
    }

    #[test]
    fn a_beacon_shows_what_the_seed_does_not_know() {
        let mut colours = vec![[0; 3]; BlockId::all().count()];
        (colours[STONE.0 as usize], colours[DIRT.0 as usize]) = ([100, 100, 100], [200, 0, 0]);
        let mut c = Chart::new(colours);
        let survey = Survey { beacon: IVec3::new(0, 1100, 0), corner: IVec2::splat(-SURVEY / 2), tops: vec![(1099, DIRT); (SURVEY * SURVEY) as usize] };
        let asked = c.update(0.016, Layer::Islands, DVec2::ZERO, std::slice::from_ref(&survey)).unwrap();
        fill(&mut c, asked, |_| Some((1000, STONE)));
        c.update(0.016, Layer::Islands, DVec2::ZERO, &[survey]);
        let (_, cell, first) = c.shows.unwrap();
        let reds = c.picture().rgba.chunks(4).enumerate().filter(|(_, p)| p[0] > 150 && p[1] == 0).map(|(i, _)| (first * CHUNK_SIZE + IVec2::new(i as i32 % SIDE, i as i32 / SIDE)) * cell);
        let (lo, hi) = reds.fold((IVec2::MAX, IVec2::MIN), |(lo, hi), p| (lo.min(p), hi.max(p + cell)));
        assert_eq!((lo, hi), (IVec2::splat(-SURVEY / 2), IVec2::splat(SURVEY / 2)));
    }
}
