//! What the seasons do to land that's loaded: see [`oc_core::season`].
//!
//! Leaves and ice are put on by whoever loads a chunk, and kept up from there
//! by a round over everything loaded, a little each tick. Snow needs to know
//! what's above it, so it's laid here. None of this counts as changing the
//! land: a chunk is saved as it is in summer, and the snow on it again worked
//! out from the time. Only where somebody dug, built, or set some sliding is
//! it remembered how much was left (`moved`).

use std::time::{Duration, Instant};

use glam::{IVec2, IVec3};
use oc_core::block::Shape;
use oc_core::blocks::*;
use oc_core::season::{self, Season, Winter, dressed, snow_cell, snow_in};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, CHUNK_MASK, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, ColumnPos, UPPER_LAYER_Y, column_index, local_xyz};
use oc_protocol::{ChatKind, ServerMsg};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::sim::Edit;
use crate::{DAY_LENGTH_TICKS, SIDES, Server, TICK_RATE};

/// Time to spend on it in a tick, and when the days fly by.
const BUDGET: Duration = Duration::from_micros(2500);
const HURRY: Duration = Duration::from_millis(9);
/// Game time between rounds.
const ROUND: u64 = 1200;
/// Cells looked at around a column of chunks, to see how steep it is: as far
/// as the edge of the deepest snow can matter, at half a block each.
const RIM: i32 = season::DEEPEST / 4 + 1;
const SIDE: i32 = CHUNK_SIZE + RIM * 2;
/// How far below the top of a column the ground is looked for: bare trees
/// count as tops.
const DOWN: i32 = 48;
/// Furthest snow lies over what counts as the top, as it never does itself.
const UP: i32 = 6;

#[derive(Clone, Copy, Debug)]
enum Next {
    Leaves(ChunkPos),
    Snow(ColumnPos),
}

pub(crate) struct Seasons {
    pub winter: Option<Winter>,
    /// What's left to do of this round, the first thing last.
    round: Vec<Next>,
    begun: u64,
    /// When each chunk's leaves and water were last gone over.
    seen: FxHashMap<ChunkPos, u64>,
    /// Eighths of snow in columns where it isn't as it fell, and since when.
    pub moved: FxHashMap<(i32, i32), (i32, u64)>,
    /// Columns something has just happened to.
    stirred: FxHashSet<(i32, i32)>,
    /// Ticks the world's time moves on by in one of ours.
    pub speed: u32,
    season: Option<Season>,
    /// Where people last trod, to notice them step.
    trod: FxHashMap<oc_protocol::PlayerId, (IVec3, bool)>,
}

impl Default for Seasons {
    fn default() -> Self {
        Self {
            winter: None,
            round: Vec::new(),
            begun: 0,
            seen: FxHashMap::default(),
            moved: FxHashMap::default(),
            stirred: FxHashSet::default(),
            speed: 1,
            season: None,
            trod: FxHashMap::default(),
        }
    }
}

impl Seasons {
    /// With the snow that was left lying somewhere else than it fell.
    pub fn new(moved: Vec<((i32, i32), (i32, u64))>) -> Self {
        Self { moved: moved.into_iter().collect(), ..Self::default() }
    }

    #[cfg(test)]
    pub fn catch_up(&mut self) {
        self.round.clear();
        self.begun = u64::MAX / 2;
    }

    #[cfg(test)]
    pub fn caught_up(&self) -> bool {
        self.round.is_empty() && self.begun < u64::MAX / 2
    }
}

/// The ground of a column, as whatever falls from the sky finds it.
#[derive(Clone, Copy)]
struct Spot {
    /// The highest block that isn't snow or something to be covered by it.
    y: i32,
    /// Eighths of snow on it.
    had: i32,
    on: On,
}

#[derive(Clone, Copy, PartialEq)]
enum On {
    /// Somewhere for it to lie.
    Ground,
    /// The same, with a crop on it.
    Crop,
    Needles,
    /// Water, leaves, a stair: nothing for it to lie on.
    Other,
}

/// Greenery that disappears under snow, and is there again after it.
fn covered(b: BlockId) -> bool {
    b.def().shape == Shape::Cross && !b.is_sapling() && b.crop_stage().is_none() && b != VINE
}

/// Lets what falls from the sky by.
fn open(b: BlockId) -> bool {
    matches!(b, AIR | UPDRAFT | BAD_AIR) || b.is_bare() || b.grows_from().is_some()
}

/// Half blocks that so many eighths of snow reach up to, at their highest and
/// at their lowest. A thin cover holds nothing up.
fn reach(n: i32) -> (i32, i32) {
    (if n % 8 > 4 { n / 8 * 2 + 2 } else { n / 4 }, n / 4)
}

/// The most snow that is no higher than so many half blocks.
fn most(halves: i32) -> i32 {
    if halves % 2 == 0 { halves * 4 + 3 } else { halves * 4 }
}

impl Server {
    pub(crate) fn day_of_year(&self) -> f64 {
        season::day_of_year(self.meta.time_ticks as f64)
    }

    /// Whether everything is frozen up here.
    pub(crate) fn frozen_over(&self) -> bool {
        self.world.seasons && season::still(self.day_of_year())
    }

    /// Whether it's too cold for what grows at `p`.
    pub(crate) fn too_cold(&self, p: IVec3) -> bool {
        let roof = |b: BlockId| !open(b) && (b.def().solid || b.is_leaves());
        self.world.seasons
            && p.y >= UPPER_LAYER_Y
            && season::cold(self.day_of_year())
            && self.under_sky(p)
            && !(1..=DOWN).any(|y| self.world.block(p + IVec3::Y * y).is_some_and(roof))
    }

    /// Degrees Fahrenheit outdoors.
    pub(crate) fn temperature(&self) -> f32 {
        season::temperature(self.meta.seed, self.meta.time_ticks as f64)
    }

    /// This winter's weather, or the last's.
    pub(crate) fn winter(&mut self) -> &Winter {
        let t = self.meta.time_ticks;
        if self.sim.seasons.winter.as_ref().is_none_or(|w| !w.covers(t)) {
            self.sim.seasons.winter = Some(Winter::at(self.meta.seed, t));
        }
        self.sim.seasons.winter.as_ref().expect("it was just made")
    }

    /// Whether there may be snow anywhere.
    fn snowy(&mut self) -> bool {
        let t = self.meta.time_ticks;
        season::cold(self.day_of_year()) || !self.sim.seasons.moved.is_empty() || !self.world.under.is_empty() || self.winter().depth(t, 1.0) > 0.0
    }

    // --- keeping up ----------------------------------------------------------------

    pub(crate) fn tick_seasons(&mut self) {
        if !self.world.seasons {
            return;
        }
        let now = self.meta.time_ticks;
        self.world.set_clock(now);
        let (which, day) = season::season(now);
        let was = self.sim.seasons.season.replace(which);
        if was.is_some_and(|s| s != which) && day == 1 {
            self.broadcast_chat(ChatKind::Info, format!("First day of {}", which.name().to_lowercase()));
        }
        self.count_stirred();
        self.set_off_snow();

        let start = Instant::now();
        let budget = if self.sim.seasons.speed > 1 || !self.sim.seasons.round.is_empty() && now > self.sim.seasons.begun + 4 * ROUND { HURRY } else { BUDGET };
        if self.sim.seasons.round.is_empty() {
            if now.abs_diff(self.sim.seasons.begun) < ROUND {
                return;
            }
            self.begin_round();
        }
        let mut changes = Vec::new();
        while start.elapsed() < budget {
            match self.sim.seasons.round.pop() {
                Some(Next::Leaves(c)) => self.turn_leaves(c, &mut changes),
                Some(Next::Snow(c)) => self.lay_snow(c, &mut changes),
                None => break,
            }
        }
        self.quiet_blocks(&changes);
    }

    fn begin_round(&mut self) {
        let now = self.meta.time_ticks;
        let snowy = self.snowy();
        let world = &self.world;
        let s = &mut self.sim.seasons;
        s.begun = now;
        s.seen.retain(|c, _| world.chunks.contains_key(c));
        let mut round: Vec<(i32, Next)> = Vec::new();
        let people: Vec<IVec2> = self.clients.iter().map(|c| c.chunk_center()).map(|c| IVec2::new(c.0.x, c.0.z)).collect();
        let far = |x: i32, z: i32| people.iter().map(|p| (*p - IVec2::new(x, z)).length_squared()).min().unwrap_or(0);
        for (c, slot) in world.chunks.iter().filter(|(c, _)| c.origin().y >= UPPER_LAYER_Y) {
            if slot.ready().is_some_and(|c| c.blocks.palette().iter().any(|b| b.is_foliage() || b.is_water() || b.is_frozen())) {
                round.push((far(c.0.x, c.0.z), Next::Leaves(*c)));
            }
        }
        if snowy {
            for (c, _) in world.columns.iter().filter(|(c, _)| c.1 == 1) {
                round.push((far(c.0.x, c.0.y), Next::Snow(*c)));
            }
        }
        // Nearest last, as that's done first.
        round.sort_by_key(|(d, _)| -*d);
        s.round = round.into_iter().map(|(_, n)| n).collect();
        if !snowy {
            return;
        }
        let gone: Vec<IVec3> = self.world.under.keys().filter(|p| self.world.block(**p).is_none()).copied().collect();
        for p in gone {
            self.world.under.remove(&p);
        }
    }

    /// Goes over the leaves and the water of a chunk.
    fn turn_leaves(&mut self, c: ChunkPos, out: &mut Vec<(IVec3, BlockId)>) {
        let now = self.meta.time_ticks;
        let day = self.day_of_year();
        let Some(chunk) = self.world.chunks.get(&c).and_then(|s| s.ready()) else { return };
        let then = self.sim.seasons.seen.insert(c, now);
        let leaves = then.is_none_or(|t| t > now || now - t > 5 * DAY_LENGTH_TICKS || season::leaves_change(season::day_of_year(t as f64), day));
        // Whatever isn't ice when it should be, or is when it shouldn't.
        let water = chunk.blocks.palette().iter().any(|b| if season::still(day) { b.is_water() } else { b.is_frozen() }) || season::still(day) && day < 2.0;
        if !leaves && !water {
            return;
        }
        let o = c.origin();
        let mut cells = vec![AIR; CHUNK_VOLUME];
        chunk.blocks.fill_dense(&mut cells);
        let ice = |b: BlockId, p: IVec3| if season::frozen(p.x, p.z, day) { b.thawed().iced() } else { b.thawed() };
        for (i, b) in cells.into_iter().enumerate() {
            if b.is_air() {
                continue;
            }
            let p = o + IVec3::from(local_xyz(i));
            let new = match b {
                _ if water && (b.is_water() || b.is_frozen()) => ice(b, p),
                _ if leaves => dressed(b, p, day),
                _ => continue,
            };
            // Not around anybody who's in it.
            if new != b && !(new.is_frozen() && self.somebody_at(p)) {
                out.push((p, new));
            }
        }
    }

    fn somebody_at(&self, p: IVec3) -> bool {
        let at = p.as_dvec3() + 0.5;
        let near = |q: glam::DVec3| (q - at).abs().cmplt(glam::DVec3::new(1.2, 2.4, 1.2)).all();
        self.clients.iter().any(|c| near(c.state.pos)) || self.animals.values().any(|a| near(a.body.pos))
    }

    // --- snow ------------------------------------------------------------------------

    /// Whether some chunk has something in it that stops snow but not light.
    fn has_panes(&self, c: ChunkPos) -> bool {
        let pane = |b: &BlockId| b.def().solid && b.opacity() == 0 && b.grows_from().is_none() && !b.is_frozen();
        self.world.chunks.get(&c).and_then(|s| s.ready()).is_some_and(|c| c.blocks.palette().iter().any(pane))
    }

    fn spot(&self, x: i32, z: i32, panes: &mut FxHashMap<ChunkPos, bool>) -> Option<Spot> {
        let col = ColumnPos::from_block(x, UPPER_LAYER_Y, z);
        let (top, bottom) = self.world.columns.get(&col)?.ready()?.heights.span(column_index(x & CHUNK_MASK, z & CHUNK_MASK));
        if bottom == i32::MAX {
            return None;
        }
        let mut from = top + UP;
        for up in [1, 0] {
            let c = ChunkPos::from_block(IVec3::new(x, top, z)).offset(IVec3::Y * up);
            if *panes.entry(c).or_insert_with(|| self.has_panes(c)) {
                from = from.max(c.origin().y + CHUNK_MASK);
            }
        }
        let (mut had, mut on) = (0, None);
        for y in (top - DOWN..=from).rev() {
            let p = IVec3::new(x, y, z);
            let Some(b) = self.world.block(p) else {
                // There's nothing up there but sky.
                if y > top {
                    continue;
                }
                return None;
            };
            if open(b) {
                (had, on) = (0, None);
                continue;
            }
            if let Some(n) = snow_in(b).filter(|_| !self.world.placed.contains(&p)) {
                (had, on) = (had + n, None);
                continue;
            }
            let ground = b.is_full() && !b.is_leaves() && !b.is_frozen();
            if !b.def().solid && !b.is_leaves() && !b.is_water() {
                on = Some(match b {
                    _ if covered(b) => On::Ground,
                    _ if b.crop_stage().is_some() => On::Crop,
                    _ => On::Other,
                });
                had = 0;
                continue;
            }
            let on = match b {
                NEEDLES | SNOWY_NEEDLES => On::Needles,
                _ if ground => on.unwrap_or(On::Ground),
                _ => On::Other,
            };
            return Some(Spot { y, had, on });
        }
        None
    }

    /// How much of the day the sun doesn't get to a place, 0 to 1.
    fn shade(&self, p: IVec3) -> f32 {
        let mut dark = 0;
        for i in 1..=5 {
            // The way it goes, as the sky is drawn.
            let a = i as f32 / 6.0 * std::f32::consts::PI;
            let (dx, dy, dz) = (a.cos(), a.sin() * 0.8, 0.25f32);
            let flat = dx.hypot(dz);
            dark += [1.5f32, 3.0, 5.0, 8.0, 12.0, 18.0, 27.0].iter().any(|d| {
                let q = p + IVec3::new((dx / flat * d).round() as i32, 0, (dz / flat * d).round() as i32);
                self.world.column_top(q).is_some_and(|t| t as f32 > p.y as f32 + 0.5 + d * dy / flat)
            }) as i32;
        }
        dark as f32 / 5.0
    }

    /// Lays snow on a column of chunks, or takes away what has melted.
    fn lay_snow(&mut self, col: ColumnPos, out: &mut Vec<(IVec3, BlockId)>) {
        let Some(heights) = self.world.columns.get(&col).and_then(|c| c.ready()).map(|c| &c.heights) else { return };
        if heights.bottom.iter().all(|b| *b == i32::MAX) {
            return;
        }
        let now = self.meta.time_ticks;
        let cold = season::cold(self.day_of_year());
        let winter = self.winter().clone();
        let lo = col.0 * CHUNK_SIZE - RIM;
        let mut panes = FxHashMap::default();
        let spots: Vec<Option<Spot>> = (0..SIDE * SIDE).map(|i| self.spot(lo.x + i % SIDE, lo.y + i / SIDE, &mut panes)).collect();
        let at = |x: i32, z: i32| (z * SIDE + x) as usize;

        // Shade every few cells, and between those by how near they are.
        const STEP: i32 = 5;
        const N: i32 = SIDE / STEP + 2;
        let shades: Vec<f32> = (0..N * N)
            .map(|i| {
                let (x, z) = ((i % N * STEP).min(SIDE - 1), (i / N * STEP).min(SIDE - 1));
                spots[at(x, z)].map_or(0.5, |s| self.shade(IVec3::new(lo.x + x, s.y + 1, lo.y + z)))
            })
            .collect();
        let shade = |x: i32, z: i32| {
            let (i, k) = ((x / STEP, z / STEP), ((x % STEP) as f32 / STEP as f32, (z % STEP) as f32 / STEP as f32));
            let s = |dx, dz| shades[((i.1 + dz) * N + i.0 + dx) as usize];
            let row = |dz| s(0, dz) + (s(1, dz) - s(0, dz)) * k.0;
            row(0) + (row(1) - row(0)) * k.1
        };
        let book: Vec<i32> = (0..SIDE * SIDE)
            .map(|i| {
                let (x, z) = (i % SIDE, i / SIDE);
                let lies = |s: Spot| if matches!(s.on, On::Ground | On::Needles) { winter.lies(now, shade(x, z), (lo.x + x, lo.y + z)) } else { 0 };
                spots[i as usize].map_or(0, lies)
            })
            .collect();
        // It comes to rest no steeper than it can lie (see `Server::tumbles`),
        // but for slopes that wait for something to set them off. What has
        // been moved before is counted from there.
        const OPEN: i32 = i32::MAX / 2;
        let mut lies = book.clone();
        let mut free = vec![false; (SIDE * SIDE) as usize];
        // Past what's loaded, trust it.
        let mut floor = vec![OPEN; (SIDE * SIDE) as usize];
        let known = |x: i32, z: i32| self.world.columns.get(&ColumnPos::from_block(x, UPPER_LAYER_Y, z)).is_some_and(|c| c.ready().is_some());
        for z in 0..SIDE {
            for x in 0..SIDE {
                let (i, w) = (at(x, z), (lo.x + x, lo.y + z));
                let Some(s) = spots[i] else {
                    if known(w.0, w.1) {
                        floor[i] = -OPEN;
                    }
                    continue;
                };
                floor[i] = s.y * 2 + 2;
                if let Some((had, from)) = self.sim.seasons.moved.get(&w).copied() {
                    lies[i] = winter.becomes(had, from.min(now), now, shade(x, z), w).min(book[i].max(had));
                }
                let steep = || SIDES.iter().any(|d| {
                    let (x, z) = (x + d.x, z + d.z);
                    (0..SIDE).contains(&x) && (0..SIDE).contains(&z) && spots[at(x, z)].is_some_and(|o| o.y < s.y)
                });
                free[i] = s.on == On::Ground && !(season::waits_to_slide(w.0, w.1, winter.year) && steep());
            }
        }
        for _ in 0..RIM {
            let before = lies.clone();
            for z in 1..SIDE - 1 {
                for x in 1..SIDE - 1 {
                    let i = at(x, z);
                    if free[i] {
                        let low = SIDES.iter().map(|d| at(x + d.x, z + d.z)).map(|o| floor[o] + reach(before[o]).1).min().expect("four sides");
                        lies[i] = lies[i].min(most((low + 1 - floor[i]).clamp(1, 1 << 16)));
                    }
                }
            }
        }

        let mut dead = Vec::new();
        for z in RIM..SIDE - RIM {
            for x in RIM..SIDE - RIM {
                let Some(s) = spots[at(x, z)] else { continue };
                let (wx, wz) = (lo.x + x, lo.y + z);
                if s.on == On::Needles {
                    let p = IVec3::new(wx, s.y, wz);
                    let want = if book[at(x, z)] >= 2 { SNOWY_NEEDLES } else { NEEDLES };
                    if self.world.block(p) != Some(want) {
                        out.push((p, want));
                    }
                    continue;
                }
                if s.on == On::Crop && cold {
                    dead.push((IVec3::new(wx, s.y + 1, wz), AIR));
                }
                if s.on != On::Ground {
                    continue;
                }
                let n = lies[at(x, z)];
                // What's counted may not be there yet, if it has only just been
                // loaded.
                if let Some(m) = self.sim.seasons.moved.get_mut(&(wx, wz)) {
                    // What somebody left steeper than that stays so.
                    let n = if n < m.0 { winter.becomes(m.0, m.1.min(now), now, shade(x, z), (wx, wz)).min(m.0) } else { n };
                    *m = (n, now);
                    if n == book[at(x, z)] {
                        self.sim.seasons.moved.remove(&(wx, wz));
                    }
                    if n != s.had {
                        self.pile_snow(IVec3::new(wx, s.y + 1, wz), n, s.had, out);
                    }
                    continue;
                }
                if n != s.had {
                    self.pile_snow(IVec3::new(wx, s.y + 1, wz), n, s.had, out);
                }
            }
        }
        if !dead.is_empty() {
            for (p, _) in &dead {
                self.sim.growing.remove(p);
            }
            self.set_blocks(&dead);
        }
    }

    /// Makes `n` eighths of snow of what lies from `foot` up.
    fn pile_snow(&mut self, foot: IVec3, n: i32, had: i32, out: &mut Vec<(IVec3, BlockId)>) {
        for up in 0..(n.max(had) + 7) / 8 + 1 {
            let p = foot + IVec3::Y * up;
            let Some(old) = self.world.block(p) else { return };
            let snow = snow_in(old).is_some() && !self.world.placed.contains(&p);
            if !(old.is_air() || snow || covered(old)) {
                return;
            }
            let mut new = snow_cell(n, up, (p.x, p.z));
            if new.is_air() {
                if !snow {
                    return;
                }
                new = self.world.under.remove(&p).unwrap_or(AIR);
            } else if covered(old) {
                self.world.under.insert(p, old);
            }
            if new.def().solid && !self.make_way(p, new) {
                return;
            }
            if new != old {
                out.push((p, new));
            }
        }
    }

    /// Lifts whoever stands where snow is about to lie. False if they can't
    /// be.
    fn make_way(&mut self, p: IVec3, b: BlockId) -> bool {
        let at = p.as_dvec3();
        let high = if b.heap_heights().is_some_and(|h| h.iter().all(|n| *n < 2)) { 0.5 } else { 1.0 };
        let within = |lo: glam::DVec3, hi: glam::DVec3| lo.cmplt(at + glam::DVec3::new(1.0, high, 1.0)).all() && hi.cmpgt(at).all();
        if self.animals.values().any(|a| (a.body.pos - at - 0.5).abs().cmplt(glam::DVec3::splat(1.3)).all()) {
            return false;
        }
        for c in self.clients.iter_mut().filter(|c| !c.state.is_spectator()) {
            let body = c.state.aabb();
            if within(body.min, body.max) {
                let mut up = c.state;
                up.pos.y = at.y + high + 0.001;
                if up.pos.y - c.state.pos.y > 0.6 || oc_core::physics::any_solid(&self.world, &up.aabb()) {
                    return false;
                }
                c.state.pos = up.pos;
                c.state_changed = true;
            }
        }
        true
    }

    /// Lays snow on land that has just been loaded, before anybody sees it.
    pub(crate) fn dress_arrivals(&mut self) {
        let fresh = std::mem::take(&mut self.world.fresh);
        if fresh.is_empty() || !self.world.seasons || !self.snowy() {
            return;
        }
        let mut columns: Vec<ColumnPos> = Vec::new();
        let mut later = Vec::new();
        for c in fresh {
            let col = c.column();
            if col.1 != 1 {
                continue;
            }
            let Some(h) = self.world.columns.get(&col) else { continue };
            let Some(h) = h.ready() else {
                later.push(c);
                continue;
            };
            let tops = h.heights.top.iter().zip(h.heights.bottom.iter()).filter(|(_, b)| **b != i32::MAX).map(|(t, _)| *t);
            let (lo, hi) = tops.fold((i32::MAX, i32::MIN), |(lo, hi), t| (lo.min(t), hi.max(t)));
            let y = c.origin().y;
            if lo != i32::MAX && y <= hi + UP && y + CHUNK_SIZE > lo - 20 && !columns.contains(&col) {
                columns.push(col);
            }
        }
        self.world.fresh = later;
        let mut changes = Vec::new();
        for c in columns {
            self.lay_snow(c, &mut changes);
        }
        self.quiet_blocks(&changes);
    }

    /// Changes blocks the way time does: nothing takes it for somebody's
    /// doing, and it isn't saved.
    fn quiet_blocks(&mut self, changes: &[(IVec3, BlockId)]) {
        if changes.is_empty() {
            return;
        }
        let mut heights: FxHashMap<ColumnPos, Vec<(u16, i32, i32)>> = FxHashMap::default();
        // Snow on a bank dams what's beside it.
        let wet = |s: &Self, p: IVec3| SIDES.iter().any(|d| s.world.block(p + *d).is_some_and(|b| b.thawed().is_water()));
        let dams: Vec<Edit> = changes
            .iter()
            .filter_map(|(p, new)| Some(Edit { pos: *p, old: self.world.block(*p)?, new: *new }))
            .filter(|e| e.old.thawed().holds_water() != e.new.thawed().holds_water() && wet(self, e.pos))
            .collect();
        for (p, b) in changes {
            if let Some((col, cell, top, bottom)) = self.world.quiet_set(*p, *b) {
                heights.entry(col).or_default().push((cell, top, bottom));
            }
            if snow_in(*b).is_some() {
                self.dirty_cells.insert(*p);
            }
        }
        if !dams.is_empty() {
            self.disturb_water(&dams);
        }
        for c in &mut self.clients {
            for (col, cells) in &heights {
                if c.sent_columns.contains_key(col) {
                    c.send(ServerMsg::HeightUpdates { pos: *col, cells: cells.clone() });
                }
            }
            let mine: Vec<_> = changes.iter().filter(|(p, _)| c.sent.contains(&ChunkPos::from_block(*p))).copied().collect();
            if !mine.is_empty() {
                c.send(ServerMsg::BlockUpdates(mine));
            }
        }
    }

    // --- what people and slides do to it ------------------------------------------------

    /// Remembers the columns where snow isn't as it fell any more.
    pub(crate) fn note_snow(&mut self, edits: &[Edit]) {
        if !self.world.placed.is_empty() {
            for e in edits.iter().filter(|e| e.new != SNOW) {
                self.world.placed.remove(&e.pos);
            }
        }
        if !self.world.seasons || !self.snowy() {
            return;
        }
        for e in edits.iter().filter(|e| e.pos.y >= UPPER_LAYER_Y) {
            if snow_in(e.new).is_none() {
                self.world.under.remove(&e.pos);
            }
            self.sim.seasons.stirred.insert((e.pos.x, e.pos.z));
        }
    }

    fn count_stirred(&mut self) {
        if self.sim.seasons.stirred.is_empty() {
            return;
        }
        let now = self.meta.time_ticks;
        let mut panes = FxHashMap::default();
        for (x, z) in std::mem::take(&mut self.sim.seasons.stirred) {
            if let Some(s) = self.spot(x, z, &mut panes) {
                self.sim.seasons.moved.insert((x, z), (s.had, now));
            }
        }
    }

    /// Whether snow at the top of a column would slide if it were touched,
    /// and where that is.
    fn uneasy(&self, x: i32, z: i32) -> Option<IVec3> {
        let mut panes = FxHashMap::default();
        let s = self.spot(x, z, &mut panes).filter(|s| s.on == On::Ground && s.had >= 4)?;
        let low = SIDES.iter().filter_map(|d| self.spot(x + d.x, z + d.z, &mut panes)).map(|s| s.y * 2 + 2 + reach(s.had).1).min()?;
        (low + 2 <= s.y * 2 + 2 + reach(s.had).0).then_some(IVec3::new(x, s.y + 1 + (s.had - 1) / 8, z))
    }

    /// Steep snow comes down under people's feet, and now and then by itself.
    fn set_off_snow(&mut self) {
        if !self.snowy() {
            return;
        }
        let mut off = Vec::new();
        for i in 0..self.clients.len() {
            let c = &self.clients[i];
            if c.state.is_spectator() || c.state.pos.y < UPPER_LAYER_Y as f64 {
                continue;
            }
            let at = (c.state.pos - glam::DVec3::Y * 0.1).floor().as_ivec3();
            let (id, down) = (c.id, c.state.on_ground);
            let was = self.sim.seasons.trod.insert(id, (at, down));
            // Coming down on it is worse than walking over it.
            let chance = match was {
                Some((_, false)) if down => 0.8,
                Some((from, true)) if down && from != at => 0.12,
                _ => continue,
            };
            if self.items.random() < chance
                && let Some(p) = self.uneasy(at.x, at.z)
            {
                off.push(p);
            }
        }
        // By itself, somewhere in sight.
        if self.tick.is_multiple_of(TICK_RATE as u64 * 5) && !self.clients.is_empty() && self.items.random() < 0.06 {
            let i = (self.items.random() * self.clients.len() as f64) as usize;
            let pos = self.clients[i].state.pos;
            for _ in 0..60 {
                let (a, r) = (self.items.random() * std::f64::consts::TAU, 12.0 + self.items.random() * 60.0);
                if let Some(p) = self.uneasy((pos.x + a.cos() * r) as i32, (pos.z + a.sin() * r) as i32) {
                    off.push(p);
                    break;
                }
            }
        }
        for p in off {
            for d in SIDES.into_iter().chain([IVec3::ZERO]) {
                for y in -1..=1 {
                    self.sim.loose.push_back((p + d + IVec3::Y * y, None));
                }
            }
        }
    }
}
