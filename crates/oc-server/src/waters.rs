//! The sea's rise and fall, and the dry spaces people keep from it.

use glam::IVec3;
use oc_core::sea::{self, Pocket, SURGE_TOP};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, FACE_DIRS, UPPER_LAYER_Y, blocks};
use oc_protocol::ServerMsg;
use rustc_hash::FxHashSet;

use crate::sim::{Drain, Edit, Sim, pocket_msg};
use crate::{Server, TICK_RATE};

/// Rise and fall of an ordinary day: three blocks from low to high water.
const TIDE: f64 = 1.5;
const TIDE_TICKS: u64 = 12_000;
/// How far a storm and the great flood lift the sea.
const STORM_RISE: f64 = 8.0;
const FLOOD_RISE: f64 = 15.0;
const STORM_EVERY: u64 = 72_000;
const WARN: i64 = 2_400;
pub(crate) const RISE: i64 = 4_800;
const HOLD: i64 = 3_600;
const FALL: i64 = 4_800;
/// The opening of the drain: the flood climbs, stands, and is swallowed.
pub(crate) const FLOOD_CLIMB: u32 = 3_600;
pub(crate) const FLOOD_STAND: u32 = 1_200;
pub(crate) const FLOOD_END: u32 = 7_200;
/// Fastest the sea ever moves, blocks per second.
const FASTEST: f64 = 0.16;
/// Spaces that only close off below this are left to the sea: it never falls further.
const LOWEST: i32 = -8;
/// Seconds a wall groans before it bursts.
const BURST: u64 = 3;

/// Water-side state of a pocket the clients don't need.
#[derive(Default)]
pub(crate) struct PocketInfo {
    /// Holes the sea is coming in by.
    pub breaches: Vec<IVec3>,
    /// Built walls with water behind them; `None` until worked out.
    pub walls: Option<Vec<Wall>>,
    pub sent: f64,
}

#[derive(Clone, Copy)]
pub(crate) struct Wall {
    /// The block facing the dry side.
    block: IVec3,
    /// The cell beyond, where the water stands.
    outside: IVec3,
    holds: f64,
    leak: f64,
}

fn smooth(t: f64) -> f64 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// (how near the storm is, how strong it is), each 0..1.
fn weather(sim: &Sim) -> (f64, f64) {
    let t = sim.clock as i64 - sim.storm_at as i64;
    if t < -WARN {
        (0.0, 0.0)
    } else if t < 0 {
        ((t + WARN) as f64 / WARN as f64, 0.0)
    } else if t < RISE + HOLD {
        (1.0, smooth(t as f64 / RISE as f64))
    } else {
        let k = 1.0 - smooth((t - RISE - HOLD) as f64 / FALL as f64);
        (k, k)
    }
}

fn tide(sim: &Sim) -> f64 {
    TIDE * (sim.clock as f64 / TIDE_TICKS as f64 * std::f64::consts::TAU).sin()
}

/// Where the sea would stand without weather.
pub(crate) fn calm_level(sim: &Sim) -> f64 {
    match sim.drain {
        // The gates let in and out as much as it takes.
        Drain::Tamed(level) => level + tide(sim) * 0.2,
        _ => tide(sim),
    }
}

/// Ticks between steps of running water.
const FLOW_STEP: u64 = 4;

/// The running water that belongs in a cell, going by what's around it.
fn flow_at(p: IVec3, at: impl Fn(IVec3) -> Option<BlockId>) -> BlockId {
    let block = |q: IVec3| at(q).unwrap_or(blocks::STONE);
    let still = |b: BlockId| matches!(b, blocks::WATER | blocks::RIVER);
    // Water rests on ground and on other standing water.
    let rests = |q: IVec3| {
        let b = block(q - IVec3::Y);
        b.def().solid || still(b)
    };
    let grounded = rests(p);
    let above = block(p + IVec3::Y);
    let (mut depth, mut sources) = (0, 0);
    for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
        let q = p + d;
        let b = block(q);
        depth = depth.max(match b.flow_depth() {
            _ if still(b) => {
                sources += 1;
                7
            }
            Some(n) if rests(q) => n - 1,
            _ => 0,
        });
    }
    // A hole in a lake fills up again. On top of water it takes more, or a
    // river would creep over its own lower stretches.
    let below = block(p - IVec3::Y);
    if sources >= if below.def().solid || still(above) { 2 } else { 3 } && grounded {
        return blocks::WATER;
    }
    if above.is_water() {
        return if grounded { blocks::FLOW_7 } else { blocks::WATERFALL };
    }
    match depth {
        0 => blocks::AIR,
        _ if !grounded => blocks::WATERFALL,
        n => BlockId::flowing(n),
    }
}

impl Server {
    /// Someone is in the lower world.
    fn sea_watched(&self) -> bool {
        self.clients.iter().any(|c| c.state.pos.y < UPPER_LAYER_Y as f64)
    }

    pub(crate) fn tick_sea(&mut self) {
        let watched = self.sea_watched();
        let sim = self.sim.as_mut().unwrap();
        if watched {
            sim.clock += 1;
        }
        if sim.clock as i64 >= sim.storm_at as i64 + RISE + HOLD + FALL {
            sim.storm_at += STORM_EVERY;
        }
        let (warning, storm) = weather(sim);
        let calm = calm_level(sim);
        let (mut target, mut pull, mut wild) = (calm + STORM_RISE * storm, 0.0, storm);
        match sim.drain {
            Drain::Shut => {}
            Drain::Opening(t) => {
                let up = smooth(t as f64 / FLOOD_CLIMB as f64);
                let down = smooth((t as f64 - (FLOOD_CLIMB + FLOOD_STAND) as f64) / (FLOOD_END - FLOOD_CLIMB - FLOOD_STAND) as f64);
                target = calm + (FLOOD_RISE * up).max(STORM_RISE * storm) * (1.0 - down);
                pull = 0.3 + 0.7 * up;
                wild = wild.max(up * (1.0 - down));
            }
            Drain::Tamed(_) => {
                // Most of a storm goes down the drain.
                target = calm + STORM_RISE * storm * 0.2;
                pull = 0.5;
            }
        }
        let held = sim.held;
        if let Some(h) = held {
            target = h;
        }
        let s = &mut self.world.sea.state;
        let step = FASTEST / TICK_RATE as f64;
        let old = s.level;
        s.level += (target - s.level).clamp(-step, step);
        let rate = (s.level - old) * TICK_RATE as f64;
        let turned = (rate - s.rate).abs() > 0.02;
        s.rate = rate;
        s.storm = wild as f32;
        s.warning = if held.is_some() { 0.0 } else { warning.max(wild) as f32 };
        s.pull = pull as f32;
        let state = *s;
        if turned || self.tick.is_multiple_of(10) {
            self.broadcast(ServerMsg::Sea(state));
        }
        let sim = self.sim.as_mut().unwrap();
        if storm > 0.9 {
            sim.storm_was_high = true;
        } else if storm < 0.1 && sim.storm_was_high {
            sim.storm_was_high = false;
            self.wash_ashore();
        }
        if wild > 0.4 && self.tick.is_multiple_of(TICK_RATE as u64) {
            self.waves(wild);
        }
    }

    /// Depth of water in a cell, 0 to 1.
    fn wetness(&self, c: IVec3) -> f64 {
        (self.world.sea.surface(c) - c.y as f64).clamp(0.0, 1.0)
    }

    /// Follows water through the spaces an edit opened or closed.
    pub(crate) fn water_edits(&mut self, edits: &[Edit]) {
        let fresh: FxHashSet<IVec3> = edits.iter().filter(|e| e.old.holds_water()).map(|e| e.pos).collect();
        for e in edits.iter().filter(|e| e.pos.y < SURGE_TOP) {
            for (id, info) in &mut self.sim.as_mut().unwrap().pockets {
                // Walls near the edit need looking at again.
                let near = info.walls.as_ref().is_none_or(|w| w.iter().any(|w| (w.block - e.pos).abs().max_element() <= 5));
                if near || self.world.sea.owner.get(&e.pos) == Some(id) {
                    info.walls = None;
                }
            }
            match (e.old.holds_water(), e.new.holds_water()) {
                (false, true) => self.cell_filled(e.pos),
                (true, false) => self.cell_opened(e.pos, &fresh),
                _ => {}
            }
        }
    }

    fn cell_filled(&mut self, p: IVec3) {
        let owner = self.world.sea.owner.get(&p).copied();
        self.world.sea.fill_cell(p);
        for info in self.sim.as_mut().unwrap().pockets.values_mut() {
            info.breaches.retain(|b| *b != p);
        }
        let open = |q: IVec3| self.world.block(q).map(|b| !b.holds_water());
        if sea::still_connected(&open, p) {
            if let Some(id) = owner
                && let Some(k) = self.world.sea.pockets.get(&id)
            {
                let msg = if k.cells.is_empty() { None } else { Some(pocket_msg(id, k)) };
                match msg {
                    Some(m) => self.broadcast(m),
                    None => self.drop_pocket(id),
                }
            }
            return;
        }
        let starts: Vec<IVec3> = FACE_DIRS.iter().map(|d| p + *d).filter(|q| self.is_open(*q)).collect();
        self.rebuild(&starts, &FxHashSet::default(), false);
    }

    fn cell_opened(&mut self, p: IVec3, fresh: &FxHashSet<IVec3>) {
        let sea = &self.world.sea;
        let mut beside = Vec::new();
        let (mut from_sea, mut level_out) = (false, false);
        for d in FACE_DIRS {
            let n = p + d;
            if !self.is_open(n) || fresh.contains(&n) && !sea.owner.contains_key(&n) {
                continue;
            }
            match sea.owner.get(&n) {
                Some(id) if !beside.contains(id) => beside.push(*id),
                Some(_) => {}
                None => {
                    from_sea |= sea.state.level > n.y.max(p.y) as f64;
                    level_out |= n.y <= p.y;
                }
            }
        }
        if beside.is_empty() && (from_sea || level_out) {
            return; // More of the open sea, or of the open air.
        }
        if from_sea {
            // The wall is breached: water comes in by this hole until the
            // space is full or the hole is stopped.
            let sim = self.sim.as_mut().unwrap();
            for id in beside {
                if let Some(info) = sim.pockets.get_mut(&id)
                    && !info.breaches.contains(&p)
                {
                    info.breaches.push(p);
                }
            }
            return;
        }
        let mut starts = vec![p];
        starts.extend(beside.iter().filter_map(|id| {
            let k = &self.world.sea.pockets[id];
            let y = k.floor();
            k.cells.iter().find(|c| c.y == y).copied()
        }));
        self.rebuild(&starts, fresh, true);
    }

    /// Works out afresh the enclosed spaces holding `starts`, keeping the
    /// water that was in them. With `trust_sea`, cells no pocket owns are
    /// taken to be open sea, which ends the search early.
    fn rebuild(&mut self, starts: &[IVec3], fresh: &FxHashSet<IVec3>, trust_sea: bool) {
        let mut basins: Vec<sea::Basin> = Vec::new();
        {
            let owner = &self.world.sea.owner;
            let open = |q: IVec3| {
                let o = self.world.block(q).map(|b| !b.holds_water());
                if trust_sea && o == Some(true) && !owner.contains_key(&q) && !fresh.contains(&q) { None } else { o }
            };
            for s in starts {
                if s.y >= SURGE_TOP || !self.is_open(*s) || basins.iter().any(|b| b.cells.contains(s)) {
                    continue;
                }
                if let Some(b) = sea::find_basin(&open, *s, sea::MAX_BASIN)
                    && b.lip > LOWEST
                {
                    basins.push(b);
                }
            }
        }
        let water: Vec<f64> = basins
            .iter()
            .map(|b| b.cells.iter().map(|c| if fresh.contains(c) { 0.0 } else { self.wetness(*c) }).sum())
            .collect();
        let mut old: FxHashSet<u32> = starts.iter().filter_map(|s| self.world.sea.owner.get(s).copied()).collect();
        for b in &basins {
            old.extend(b.cells.iter().filter_map(|c| self.world.sea.owner.get(c).copied()));
        }
        let mut breaches: Vec<IVec3> = Vec::new();
        for id in old {
            if let Some(info) = self.sim.as_mut().unwrap().pockets.get(&id) {
                breaches.extend_from_slice(&info.breaches);
            }
            self.drop_pocket(id);
        }
        breaches.retain(|b| self.is_open(*b));
        for (b, v) in basins.into_iter().zip(water) {
            let mine = breaches
                .iter()
                .copied()
                .filter(|p| !b.cells.contains(p) && FACE_DIRS.iter().any(|d| b.cells.contains(&(*p + *d))))
                .collect();
            let mut k = Pocket::new(b.cells, b.lip);
            k.set_volume(v.min(k.capacity()));
            let sim = self.sim.as_mut().unwrap();
            let id = sim.new_id();
            sim.pockets.insert(id, PocketInfo { breaches: mine, sent: k.level, ..Default::default() });
            self.broadcast(pocket_msg(id, &k));
            self.world.sea.put(id, k);
        }
    }

    fn drop_pocket(&mut self, id: u32) {
        self.world.sea.remove(id);
        self.sim.as_mut().unwrap().pockets.remove(&id);
        self.broadcast(ServerMsg::PocketGone(id));
    }

    /// Lets water in through breaches, over walls and through leaks.
    pub(crate) fn tick_pockets(&mut self) {
        let dt = 1.0 / TICK_RATE as f64;
        let level = self.world.sea.state.level;
        let ids: Vec<u32> = self.sim.as_ref().unwrap().pockets.keys().copied().collect();
        let mut levels = Vec::new();
        let mut merged = Vec::new();
        let mut bursting: Vec<IVec3> = Vec::new();
        for id in ids {
            if self.sim.as_ref().unwrap().pockets[&id].walls.is_none() {
                let walls = self.find_walls(id);
                self.sim.as_mut().unwrap().pockets.get_mut(&id).unwrap().walls = walls;
            }
            let info = &self.sim.as_ref().unwrap().pockets[&id];
            let k = &self.world.sea.pockets[&id];
            let mut flow = 0.0;
            let full = k.level >= level.min(k.top() as f64) - 0.02;
            if level > k.lip as f64 && !full {
                flow += 20.0 + 60.0 * (level - k.lip as f64);
            }
            for b in &info.breaches {
                let y = b.y as f64;
                let head = level.max(y) - k.level.max(y);
                flow += head.signum() * head.abs().sqrt() * 12.0;
            }
            for w in info.walls.iter().flatten() {
                let out = self.world.sea.surface(w.outside);
                let head = out - k.level.max(w.block.y as f64);
                if head <= 0.0 {
                    continue;
                }
                flow += w.leak * head * 0.1;
                if head > w.holds {
                    bursting.push(w.block);
                }
            }
            if flow != 0.0 {
                let k = self.world.sea.pockets.get_mut(&id).unwrap();
                let before = k.level;
                k.add(flow * dt);
                // Water never piles up higher than where it came from.
                if flow > 0.0 && k.level > level && before <= level {
                    k.level = level.min(k.top() as f64);
                }
            }
            let k = &self.world.sea.pockets[&id];
            let info = self.sim.as_mut().unwrap().pockets.get_mut(&id).unwrap();
            if (k.level - info.sent).abs() > 0.01 && self.tick.is_multiple_of(4) {
                info.sent = k.level;
                levels.push((id, k.level));
            }
            // Filled through a breach: it belongs to the sea now.
            if let Some(b) = info.breaches.first()
                && k.level >= level.min(k.top() as f64) - 0.05
                && level > b.y as f64
            {
                merged.push(id);
            }
        }
        if !levels.is_empty() {
            self.broadcast(ServerMsg::PocketLevels(levels));
        }
        for id in merged {
            let Some(k) = self.world.sea.pockets.get(&id) else { continue };
            let y = k.floor();
            let start = k.cells.iter().find(|c| c.y == y).copied();
            self.sim.as_mut().unwrap().pockets.get_mut(&id).unwrap().breaches.clear();
            if let Some(s) = start {
                // The part below the hole stays a space of its own.
                self.rebuild(&[s], &FxHashSet::default(), true);
            }
        }
        if !bursting.is_empty() && self.tick.is_multiple_of(5) {
            self.strain(bursting);
        }
    }

    /// Walls under more water than they can hold groan, then give way.
    fn strain(&mut self, walls: Vec<IVec3>) {
        let tick = self.tick;
        let sim = self.sim.as_mut().unwrap();
        let mut new = Vec::new();
        for w in walls.into_iter().take(256) {
            sim.failing.entry(w).or_insert_with(|| {
                new.push(w);
                // They don't all go at once.
                tick + BURST * TICK_RATE as u64 + (oc_worldgen::noise::hash2(tick, w.x ^ w.y, w.z) % 60)
            });
            // Bursting is decided here, not by the support check.
            sim.support.remove(&w);
        }
        if !new.is_empty() {
            self.broadcast(ServerMsg::Creak(new));
        }
    }

    /// Whether water still presses too hard on a wall that was groaning.
    pub(crate) fn overpressed(&self, block: IVec3) -> bool {
        let sim = self.sim.as_ref().unwrap();
        sim.pockets.iter().any(|(id, info)| {
            info.walls.iter().flatten().any(|w| {
                w.block == block
                    && self.world.sea.surface(w.outside) - self.world.sea.pockets[id].level.max(block.y as f64) > w.holds
            })
        })
    }

    /// Built walls between a pocket and other water. `None` while part of
    /// the surroundings isn't loaded.
    fn find_walls(&self, id: u32) -> Option<Vec<Wall>> {
        let k = self.world.sea.pockets.get(&id)?;
        let built = &self.sim.as_ref().unwrap().built;
        let mut out = Vec::new();
        for c in &k.cells {
            for d in FACE_DIRS {
                let first = *c + d;
                if k.cells.contains(&first) || !built.contains(&first) {
                    continue;
                }
                let (mut holds, mut leak) = (0.0, f64::MAX);
                for t in 0..5 {
                    let q = first + d * t;
                    let b = self.world.block(q)?;
                    if !b.holds_water() {
                        if !k.cells.contains(&q) {
                            out.push(Wall { block: first, outside: q, holds, leak });
                        }
                        break;
                    }
                    if !built.contains(&q) {
                        break; // Bedrock behind it.
                    }
                    let m = b.material();
                    holds += m.holds_depth as f64;
                    leak = f64::min(leak, m.leak as f64);
                }
            }
        }
        Some(out)
    }

    /// Storm waves knock loose what stands exposed at the waterline.
    fn waves(&mut self, strength: f64) {
        let level = self.world.sea.state.level;
        let (lo, hi) = (level.floor() as i32 - 1, level.floor() as i32 + 2);
        let mut hit = Vec::new();
        for p in &self.sim.as_ref().unwrap().built {
            if p.y < lo || p.y > hi || self.world.block(*p).is_none() {
                continue;
            }
            let side = |d: IVec3| self.is_open(*p + d);
            for d in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z] {
                let across = IVec3::new(d.z, 0, d.x);
                let faced = side(d) && !self.world.sea.owner.contains_key(&(*p + d)) && self.world.sea.surface(*p + d).is_finite();
                // Water slips round a post; it's walls that catch it.
                if faced && side(-d) && !(side(across) && side(-across)) {
                    hit.push(*p);
                    break;
                }
            }
        }
        hit.sort_unstable_by_key(|p| p.to_array());
        let mut gone = Vec::new();
        for p in hit {
            let Some(b) = self.world.block(p) else { continue };
            let chance = 0.012 * strength * (5.0 / b.material().holds_depth.max(1.0) as f64);
            if self.items.random() < chance && gone.len() < 6 {
                gone.push(p);
            }
        }
        if !gone.is_empty() {
            self.collapse(&gone);
        }
    }

    /// After a storm: driftwood on the shallows, and a little salvage.
    fn wash_ashore(&mut self) {
        let level = self.world.sea.state.level;
        for ci in 0..self.clients.len() {
            let pos = self.clients[ci].state.pos;
            if pos.y >= UPPER_LAYER_Y as f64 {
                continue;
            }
            for i in 0..26 {
                let a = self.items.random() * std::f64::consts::TAU;
                let r = 10.0 + self.items.random() * 45.0;
                let (x, z) = ((pos.x + a.cos() * r) as i32, (pos.z + a.sin() * r) as i32);
                let mut y = level as i32 + 3;
                while y > level as i32 - 8 && self.is_open(IVec3::new(x, y, z)) {
                    y -= 1;
                }
                let ground = IVec3::new(x, y, z);
                let Some(b) = self.world.block(ground) else { continue };
                if !b.def().solid || self.sim.as_ref().unwrap().built.contains(&ground) {
                    continue;
                }
                let at = ground + IVec3::Y;
                match i {
                    0 | 1 => {
                        let name = if i == 0 { "copper" } else { "lodestone" };
                        if let Some(item) = oc_core::ItemId::by_name(name) {
                            self.drop_block_item(at, oc_core::ItemStack::new(item, 2));
                        }
                    }
                    _ => {
                        self.set_blocks(&[(at, blocks::DRIFTWOOD)]);
                    }
                }
            }
        }
    }

    /// Water of the meadow finds its way: it spreads from rivers and lakes,
    /// thinner with every block, falls where it can, and dries up when it's
    /// cut off.
    pub(crate) fn tick_flow(&mut self) {
        if !self.tick.is_multiple_of(FLOW_STEP) || self.sim.as_ref().unwrap().flow.is_empty() {
            return;
        }
        let cells = std::mem::take(&mut self.sim.as_mut().unwrap().flow);
        let mut changes = Vec::new();
        let mut washed = Vec::new();
        for p in cells {
            let Some(old) = self.world.block(p) else { continue };
            let runs = old.flow_depth().is_some() || old == blocks::WATERFALL;
            let plant = old.def().shape == oc_core::block::Shape::Cross;
            if !(old.is_air() || runs || plant) {
                continue;
            }
            let new = flow_at(p, |q| self.world.block(q));
            if new == old || new.is_air() && !runs {
                continue;
            }
            if plant {
                washed.push((p, old));
            }
            changes.push((p, new));
        }
        self.set_blocks(&changes);
        for (p, b) in washed {
            self.break_effect(p, b);
            if let Some(i) = oc_core::item::drop_for(b, None) {
                self.drop_block_item(p, oc_core::ItemStack::new(i, 1));
            }
        }
    }
}
