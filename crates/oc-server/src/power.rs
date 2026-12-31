//! Electricity on the server: which wires make up a grid, and what runs on
//! it how well.
//!
//! Whatever is joined by wire is one grid, and each looks only at itself:
//! what it's given over what it needs is how well everything on it runs (see
//! [`oc_core::power`]). Grids are worked out afresh only where wiring has
//! changed. One runs while somebody is near any part of it, and otherwise
//! stands still as a whole, loaded or not; so parts are remembered here.

use glam::{DVec3, IVec3};
use oc_core::blocks::*;
use oc_core::power::{GridReading, Idle, PartReading, Reading, Role, Sums, TICKS_PER_HOUR, lamp_step, rating, sunlight};
use oc_core::wire::{self, BODY, Node};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ChunkPos, FACE_DIRS, GameMode, ItemId, ItemStack, RideKind, Slot, UPPER_LAYER_Y, mill, wheel};
use oc_protocol::{ChatKind, ServerMsg};
use rustc_hash::{FxHashMap, FxHashSet};
use serde::{Deserialize, Serialize};

use crate::sim::Edit;
use crate::{Server, TICK_RATE};

const SECOND: u64 = TICK_RATE as u64;
/// How near somebody has to be to any part of a grid for it to run.
const NEAR: f64 = 64.0;
/// Blocks of water a second a pump moves at full power, and how many pipes
/// it fills.
const PUMPS: f32 = 0.3;
const PIPES: usize = 512;
/// Ticks an automatic door takes over each of its steps at full power, how
/// near it notices people, and how long it stays open after them.
const DOOR_STEP: f32 = 2.0;
const DOOR_NEAR: f64 = 3.0;
const DOOR_WAITS: u8 = 20;
/// The same for sensors.
const SENSES: f64 = 5.0;
const SENSOR_WAITS: u8 = 60;
/// Ticks between looks at lamps, and at what someone points at.
const LAMPS: u64 = 4;
const TELLS: u64 = 10;

type Span = (IVec3, IVec3);

/// Something electric that somebody has put up.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Part {
    /// As it should look; blocks out of sight catch up when they're loaded.
    pub block: BlockId,
    /// Watt-hours in a battery, in the piece of fuel that's burning, or on
    /// their way into a tool.
    pub charge: f64,
    /// Fuel, or a tool that's charging.
    pub holds: Slot,
    /// The watts a source makes now, and at best, and why it makes none.
    pub makes: f32,
    most: f32,
    idle: Option<Idle>,
    /// How far a door is through a step, and ticks until it, or a sensor,
    /// forgets who was there.
    turned: f32,
    waits: u8,
    /// A door on the move, a pump with water to move, and so on: it draws
    /// power now.
    busy: bool,
}

impl Part {
    /// One that's put there by command may have something in it already.
    fn new(block: BlockId) -> Self {
        let charge = (block.rating().map_or(0.0, |r| r.capacity) * block.gauge()) as f64;
        Self { block, charge, holds: None, makes: 0.0, most: 0.0, idle: None, turned: 0.0, waits: 0, busy: false }
    }

    /// Watt-hours of fuel in it.
    fn fuel(&self) -> f32 {
        self.charge as f32 + self.holds.map_or(0.0, |s| s.count as f32) * self.piece()
    }

    fn piece(&self) -> f32 {
        self.block.rating().filter(|r| r.role == Role::Fuel).map_or(0.0, |r| r.capacity)
    }

    /// Burns this many watt-hours, on the next piece if need be.
    fn burn(&mut self, wh: f32) {
        self.charge -= wh as f64;
        while self.charge < 0.0 {
            let Some(s) = &mut self.holds else {
                self.charge = 0.0;
                return;
            };
            s.count -= 1;
            if s.count == 0 {
                self.holds = None;
            }
            self.charge += self.piece() as f64;
        }
    }

    /// How a charger looks with what's in it.
    fn as_charger(&self) -> BlockId {
        self.block.with_tool(self.holds.and_then(|s| Some((s.item.tool()?.kind, s.damage == 0))))
    }
}

/// Everything joined by wire.
#[derive(Default)]
struct Grid {
    nodes: Vec<Node>,
    sources: Vec<IVec3>,
    /// Sources that burn something.
    burners: Vec<IVec3>,
    batteries: Vec<IVec3>,
    lamps: Vec<IVec3>,
    /// Everything that draws only while it's at work.
    workers: Vec<IVec3>,
    doors: Vec<IVec3>,
    pumps: Vec<IVec3>,
    chargers: Vec<IVec3>,
    docks: Vec<IVec3>,
    /// Somebody is near, or on their way with its lift.
    runs: bool,
    now: GridReading,
}

/// Where a pump takes water from, and lets it out.
#[derive(Default)]
struct Route {
    from: Option<IVec3>,
    to: Vec<IVec3>,
}

#[derive(Default)]
pub(crate) struct Power {
    pub parts: FxHashMap<IVec3, Part>,
    /// Hung wires, from both ends.
    hung: FxHashMap<IVec3, Vec<IVec3>>,
    grids: FxHashMap<u32, Grid>,
    of: FxHashMap<Node, u32>,
    next: u32,
    /// Cells whose wiring has to be looked at again.
    changed: FxHashSet<IVec3>,
    /// Which grids run has to be looked at again.
    stirred: bool,
    /// Timers and sensors.
    minders: FxHashSet<IVec3>,
    routes: FxHashMap<IVec3, Route>,
    /// Things that aren't blocks but fill up from a grid: a place on it, and
    /// the watts they draw.
    pub plugs: Vec<(IVec3, f32)>,
    /// The docks that a skiff stands on, and how full it is, 0 to 1.
    pub docked: FxHashMap<IVec3, f32>,
}

/// Saved form: blocks by names of its own, for a cell may be out of reach of
/// the names its chunk is saved with.
#[derive(Default, Serialize, Deserialize)]
pub(crate) struct SavedPower {
    names: Vec<String>,
    /// Which name, the charge, and the watts it last made.
    parts: Vec<(IVec3, u16, f32, f32)>,
    spans: Vec<Span>,
}

impl SavedPower {
    /// Before there was anything but water wheels, it had the share of what
    /// one makes.
    pub fn in_watts(&mut self) {
        let full = rating("water_wheel").map_or(0.0, |r| r.watts);
        self.parts.iter_mut().for_each(|p| p.3 *= full);
    }
}

impl Power {
    pub fn save(&self) -> SavedPower {
        let mut out = SavedPower::default();
        let mut known: FxHashMap<BlockId, u16> = FxHashMap::default();
        for (p, part) in &self.parts {
            let i = *known.entry(part.block).or_insert_with(|| {
                out.names.push(part.block.def().name.into());
                out.names.len() as u16 - 1
            });
            out.parts.push((*p, i, part.charge as f32, part.makes));
        }
        out.spans = self.spans();
        out
    }

    pub fn holds(&self) -> Vec<(IVec3, ItemStack)> {
        self.parts.iter().filter_map(|(p, part)| Some((*p, part.holds?))).collect()
    }

    /// `None` if it has a part this version of the game doesn't know.
    pub fn load(s: SavedPower, holds: impl Iterator<Item = (IVec3, ItemStack)>) -> Option<Self> {
        let blocks: Vec<BlockId> = s.names.iter().map(|n| BlockId::saved(n)).collect::<Option<_>>()?;
        let mut out = Self::default();
        for (p, i, charge, makes) in s.parts {
            let block = *blocks.get(i as usize)?;
            if wire::is_electric(block) {
                out.add(p, Part { charge: charge as f64, makes, ..Part::new(block) });
            }
        }
        for (p, s) in holds {
            if let Some(part) = out.parts.get_mut(&p) {
                part.holds = Some(s);
            }
        }
        for (a, b) in s.spans {
            out.link(a, b);
        }
        Some(out)
    }

    /// Every hung wire once.
    pub fn spans(&self) -> Vec<Span> {
        let order = |p: &IVec3| p.to_array();
        self.hung.iter().flat_map(|(a, l)| l.iter().filter(move |b| order(a) < order(b)).map(move |b| (*a, *b))).collect()
    }

    pub(crate) fn link(&mut self, a: IVec3, b: IVec3) {
        for (a, b) in [(a, b), (b, a)] {
            let l = self.hung.entry(a).or_default();
            if !l.contains(&b) {
                l.push(b);
            }
            self.changed.insert(a);
        }
    }

    fn unlink(&mut self, a: IVec3, b: IVec3) {
        for (a, b) in [(a, b), (b, a)] {
            if let Some(l) = self.hung.get_mut(&a) {
                l.retain(|p| *p != b);
                if l.is_empty() {
                    self.hung.remove(&a);
                }
            }
            self.changed.insert(a);
        }
    }

    fn add(&mut self, p: IVec3, part: Part) {
        self.changed.insert(p);
        if matches!(part.block.family(), TIMER | SENSOR) {
            self.minders.insert(p);
        } else {
            self.minders.remove(&p);
        }
        self.parts.insert(p, part);
    }

    /// A block has become another. Returns the hung wires that came down
    /// with it, and what was in it.
    fn note(&mut self, p: IVec3, new: BlockId) -> (Vec<Span>, Slot) {
        let old = self.parts.get(&p).copied();
        let mut spilt = old.and_then(|o| o.holds);
        if !wire::is_electric(new) {
            if old.is_none() {
                return Default::default();
            }
            self.parts.remove(&p);
            self.routes.remove(&p);
            self.minders.remove(&p);
            self.changed.insert(p);
        } else if let Some(o) = old.filter(|o| o.block.family() == new.family()) {
            // The same thing, brighter or fuller, or on instead of off.
            if !wire::alike(o.block, new) {
                self.changed.insert(p);
            }
            self.parts.insert(p, Part { block: new, ..o });
            spilt = None;
        } else {
            self.routes.remove(&p);
            self.add(p, Part::new(new));
        }
        if new.family() == INSULATOR {
            return (Vec::new(), spilt);
        }
        let ends = self.hung.get(&p).cloned().unwrap_or_default();
        ends.iter().for_each(|e| self.unlink(p, *e));
        (ends.into_iter().map(|e| (p, e)).collect(), spilt)
    }

    fn block(&self, p: IVec3) -> BlockId {
        self.parts.get(&p).map_or(AIR, |p| p.block)
    }

    /// Works out afresh every grid that a change has touched. False if none
    /// were.
    fn rewire(&mut self) -> bool {
        if self.changed.is_empty() {
            return false;
        }
        let mut ids: FxHashSet<u32> = FxHashSet::default();
        let mut starts: Vec<Node> = Vec::new();
        for p in std::mem::take(&mut self.changed) {
            for i in 0..27 {
                let q = p + IVec3::new(i % 3, i / 3 % 3, i / 9) - 1;
                ids.extend((0..=BODY).filter_map(|f| self.of.get(&(q, f))));
            }
            starts.extend(wire::nodes(p, self.block(p)));
        }
        for id in ids {
            if let Some(g) = self.grids.remove(&id) {
                for n in &g.nodes {
                    self.of.remove(n);
                }
                starts.extend(g.nodes);
            }
        }
        for n in starts {
            self.flood(n);
        }
        true
    }

    /// Makes a grid of all that's joined to a node, unless it's in one.
    fn flood(&mut self, start: Node) {
        let live = |s: &Self, (p, f): Node| {
            let b = s.block(p);
            let there = if f == BODY { wire::is_body(b) } else { wire::faces(b) & 1 << f != 0 };
            there && wire::conducts(b)
        };
        if self.of.contains_key(&start) || !live(self, start) {
            return;
        }
        let id = self.next;
        self.next = self.next.wrapping_add(1);
        let mut g = Grid::default();
        let mut todo = vec![start];
        self.of.insert(start, id);
        while let Some(n) = todo.pop() {
            let (p, f) = n;
            g.nodes.push(n);
            let b = self.block(p);
            let role = b.rating().map(|r| r.role);
            if role == Some(Role::Device) && b.family() != ELECTRIC_LAMP && !b.is_door_top() {
                g.workers.push(p);
            }
            match b.family() {
                _ if role == Some(Role::Battery) => g.batteries.push(p),
                _ if role == Some(Role::Fuel) => g.burners.push(p),
                GENERATOR | SOLAR_PANEL => g.sources.push(p),
                TOOL_CHARGER => g.chargers.push(p),
                SKIFF_DOCK => g.docks.push(p),
                ELECTRIC_LAMP => g.lamps.push(p),
                PUMP => g.pumps.push(p),
                AUTO_DOOR if !b.is_door_top() => g.doors.push(p),
                _ => {}
            }
            let mut next = Vec::new();
            wire::joined(|d| self.block(p + d), f, |(d, g)| next.push((p + d, g)));
            for e in self.hung.get(&p).into_iter().flatten() {
                next.extend(wire::nodes(*e, self.block(*e)));
            }
            for m in next {
                if live(self, m) && !self.of.contains_key(&m) {
                    self.of.insert(m, id);
                    todo.push(m);
                }
            }
        }
        self.grids.insert(id, g);
    }

    /// The grid that any part of a block is on.
    fn grid_at(&self, p: IVec3) -> Option<&Grid> {
        self.grids.get(&self.id_at(p)?)
    }

    fn id_at(&self, p: IVec3) -> Option<u32> {
        (0..=BODY).find_map(|f| self.of.get(&(p, f))).copied()
    }

    /// Somewhere in a box that a wire runs through, for what isn't a block to
    /// draw from.
    pub fn wire_in(&self, lo: IVec3, hi: IVec3) -> Option<IVec3> {
        oc_core::ride::cells(lo, hi).find(|p| (0..BODY).any(|f| self.of.contains_key(&(*p, f))))
    }

    /// Something starts drawing power, or stops.
    pub fn work(&mut self, p: IVec3, busy: bool) {
        if let Some(part) = self.parts.get_mut(&p) {
            self.stirred |= busy && !part.busy;
            part.busy = busy;
        }
    }

    /// Whether anything else is on the grid of the machine at `p`.
    pub fn is_wired(&self, p: IVec3) -> bool {
        self.grid_at(p).is_some_and(|g| g.nodes.iter().any(|n| n.0 != p))
    }

    /// How well something runs that's wired up at `p`, 0..=1.
    pub fn level_at(&self, p: IVec3) -> f32 {
        self.grid_at(p).filter(|g| g.runs).map_or(0.0, |g| g.now.level)
    }

    /// Adds up one grid, and moves what goes into and out of its batteries.
    fn run(&mut self, id: u32) {
        let plugged = self.plugs.iter().filter(|(p, _)| self.id_at(*p) == Some(id)).fold(0.0, |s, p| s + p.1);
        let Some(g) = self.grids.get_mut(&id) else { return };
        let parts = &mut self.parts;
        let mut s = Sums { supply: g.sources.iter().fold(0.0, |s, p| s + parts[p].makes), ..Default::default() };
        // What a generator could make of its fuel, over this one tick.
        let burns = |b: &Part| b.block.rating().map_or(0.0, |r| r.watts.min(b.fuel() * TICKS_PER_HOUR));
        s.fuel = g.burners.iter().fold(0.0, |s, p| s + burns(&parts[p]));
        s.demand = plugged + g.lamps.len() as f32 * rating("electric_lamp").map_or(0.0, |r| r.watts);
        s.demand += g.workers.iter().map(|p| &parts[p]).filter(|p| p.busy).filter_map(|p| p.block.rating()).map(|r| r.watts).sum::<f32>();
        // What a battery could give, or take, over this one tick.
        let limits = |b: &Part| {
            let r = b.block.rating().filter(|r| r.role == Role::Battery);
            r.map_or((0.0, 0.0, 0.0), |r| (r.most.min(b.charge as f32 * TICKS_PER_HOUR), r.most.min((r.capacity - b.charge as f32) * TICKS_PER_HOUR).max(0.0), r.capacity))
        };
        let mut now = GridReading::default();
        for p in &g.batteries {
            let (give, take, capacity) = limits(&parts[p]);
            s.give += give;
            s.take += take;
            now.capacity += capacity;
        }
        let b = s.balance();
        for p in &g.batteries {
            let part = parts.get_mut(p).expect("a grid has only parts there are");
            let (give, take, capacity) = limits(part);
            let flow = take * b.taking - give * b.giving;
            part.charge = (part.charge + (flow / TICKS_PER_HOUR) as f64).clamp(0.0, capacity as f64);
            now.charging += flow;
            now.stored += part.charge as f32;
        }
        for p in &g.burners {
            let part = parts.get_mut(p).expect("a grid has only parts there are");
            part.makes = burns(part) * b.burning;
            part.burn(part.makes / TICKS_PER_HOUR);
            now.burnt += part.makes;
        }
        g.now = GridReading { supply: s.supply, demand: s.demand, level: b.level, ..now };
    }
}

/// Where water in the pipes from a pump comes out: beyond the end of every
/// pipe that leads nowhere else, or straight up if there are none.
fn outlets(at: impl Fn(IVec3) -> BlockId, pump: IVec3) -> Vec<IVec3> {
    let mut seen: FxHashSet<IVec3> = FxHashSet::default();
    let mut todo: Vec<IVec3> = FACE_DIRS.iter().map(|d| pump + *d).filter(|p| at(*p) == PIPE).collect();
    if todo.is_empty() {
        return vec![pump + IVec3::Y];
    }
    seen.extend(&todo);
    let mut ends = Vec::new();
    while let Some(p) = todo.pop() {
        let on: Vec<IVec3> = FACE_DIRS.into_iter().filter(|d| at(p + *d).takes_pipe()).collect();
        if let [only] = on[..] {
            ends.push(p - only);
        }
        for d in on {
            if at(p + d) == PIPE && seen.len() < PIPES && seen.insert(p + d) {
                todo.push(p + d);
            }
        }
    }
    ends.sort_unstable_by_key(|p| p.to_array());
    ends.dedup();
    ends
}

impl Server {
    /// Keeps up with what's put up and taken down.
    pub(crate) fn note_power(&mut self, edits: &[Edit]) {
        for e in edits {
            // It may have changed again since.
            let now = self.world.block(e.pos).unwrap_or(e.new);
            let (cut, spilt) = self.sim.power.note(e.pos, now);
            if let Some(s) = spilt {
                self.drop_block_item(e.pos, s);
            }
            for (a, b) in &cut {
                self.drop_wire(*a, wire::span_cost(*a, *b).unwrap_or(1));
            }
            if !cut.is_empty() {
                self.broadcast(ServerMsg::Spans { hung: Vec::new(), cut });
            }
        }
    }

    fn drop_wire(&mut self, p: IVec3, n: u32) {
        if let Some(i) = ItemId::by_name("wire").filter(|_| n > 0) {
            self.drop_block_item(p, ItemStack::new(i, n.min(64) as u8));
        }
    }

    /// People who count, as those who only watch don't.
    fn people(&self) -> Vec<DVec3> {
        self.clients.iter().filter(|c| !c.state.is_spectator()).map(|c| c.state.pos).collect()
    }

    pub(crate) fn tick_power(&mut self) {
        let new = self.sim.power.rewire();
        if self.sim.power.parts.is_empty() {
            return self.tell_readings();
        }
        let people = self.people();
        if new | std::mem::take(&mut self.sim.power.stirred) || self.tick.is_multiple_of(SECOND) {
            self.look_at_grids(&people);
        }
        if self.tick.is_multiple_of(SECOND) {
            self.look_at_sources();
        }
        if self.tick.is_multiple_of(LAMPS) {
            self.mind(&people);
        }
        let running: Vec<u32> = self.sim.power.grids.iter().filter(|(_, g)| g.runs).map(|(i, _)| *i).collect();
        for id in running {
            self.sim.power.run(id);
            let Some(g) = self.sim.power.grids.get(&id) else { continue };
            let level = g.now.level;
            let (doors, pumps, chargers) = (g.doors.clone(), g.pumps.clone(), g.chargers.clone());
            if self.tick.is_multiple_of(LAMPS) {
                self.show_grid(id, level);
            }
            for p in doors {
                self.move_door(p, level, &people);
            }
            for p in pumps {
                self.move_water(p, level);
            }
            for p in chargers {
                self.charge_tool(p, level);
            }
        }
        self.tell_readings();
    }

    /// Which grids run, for having somebody near, or a lift that somebody
    /// has sent off.
    fn look_at_grids(&mut self, people: &[DVec3]) {
        let power = &mut self.sim.power;
        for g in power.grids.values_mut() {
            let lifts = g.workers.iter().any(|p| power.parts[p].busy && power.parts[p].block == LIFT_WINCH);
            g.runs = lifts || g.nodes.iter().any(|(p, _)| people.iter().any(|m| m.distance_squared(p.as_dvec3() + 0.5) < NEAR * NEAR));
        }
    }

    /// What each source makes. One out of sight goes on as it was, but for the
    /// sun, which shines on all of them alike.
    fn look_at_sources(&mut self) {
        let day = self.time().day_fraction(0.0) as f32;
        let rain = self.sim.sky.now.rain.max(self.sim.sky.now.cloud * 0.8);
        let panels: Vec<IVec3> = self.sim.power.parts.iter().filter(|(_, p)| p.block == SOLAR_PANEL).map(|(p, _)| *p).collect();
        for p in panels {
            let covered = match self.world.block(p) {
                Some(_) => !self.under_sky(p),
                None => self.sim.power.parts[&p].idle == Some(Idle::NoSky),
            };
            // No rain gets down to the stony ground.
            let sun = sunlight(day, if p.y < UPPER_LAYER_Y { 0.0 } else { rain });
            let part = self.sim.power.parts.get_mut(&p).expect("it was just there");
            part.most = part.block.rating().map_or(0.0, |r| r.watts);
            part.makes = if covered { 0.0 } else { sun * part.most };
            part.idle = if covered { Some(Idle::NoSky) } else { (sun < 0.005).then_some(Idle::Dark) };
        }

        let sources: Vec<IVec3> = self.sim.power.parts.iter().filter(|(_, p)| p.block == GENERATOR).map(|(p, _)| *p).collect();
        let mut turned: Vec<(IVec3, Option<IVec3>)> = Vec::new();
        for p in sources {
            if self.world.block(p).is_some() {
                turned.push((p, wheel::driving(&self.world, p)));
            }
        }
        let mut wheels: Vec<IVec3> = turned.iter().filter_map(|t| t.1).collect();
        wheels.sort_unstable_by_key(|w| w.to_array());
        wheels.dedup();
        for (p, w) in &turned {
            let (makes, most, idle) = w.map_or((0.0, 0.0, Some(Idle::Alone)), |w| {
                // Shared with the other generators on it, and those of its
                // kind that stand in the same water or wind.
                let kind = self.world.block(w);
                let apart = if kind == Some(WINDMILL) { mill::APART } else { wheel::APART };
                let on_it = turned.iter().filter(|t| t.1 == Some(w)).count();
                let close = wheels.iter().filter(|o| (**o - w).abs().max_element() < apart && self.world.block(**o) == kind).count();
                let (makes, most, idle) = self.drive_of(w);
                (makes / (on_it * close).max(1) as f32, most, idle.map(|i| if i == Idle::Dry { Idle::Still } else { i }))
            });
            let part = self.sim.power.parts.get_mut(p).expect("it was just there");
            // Waves come and go; a wheel has some weight to it.
            let slow = makes > 0.0 && part.makes > 0.0;
            part.makes += (makes - part.makes) * if slow { 0.25 } else { 1.0 };
            (part.most, part.idle) = (most, idle);
        }
    }

    /// The watts a wheel or a mill makes by itself, and at best, and why it
    /// makes none.
    fn drive_of(&self, w: IVec3) -> (f32, f32, Option<Idle>) {
        let b = self.world.block(w).unwrap_or(AIR);
        let drive = if b == WINDMILL {
            mill::strength(&self.world, w, self.sim.sky.now.wind, |p| self.under_sky(p))
        } else {
            if self.frozen_over() && w.y >= UPPER_LAYER_Y {
                return (0.0, b.rating().map_or(0.0, |r| r.watts), Some(Idle::Frozen));
            }
            let water = wheel::water_past(&self.world, &self.world.water, w, |x, z| self.sim.water.falling(x, z));
            Some(wheel::strength(water)).filter(|s| *s > 0.0).ok_or(Idle::Dry)
        };
        let most = b.rating().map_or(0.0, |r| r.watts);
        (drive.unwrap_or(0.0) * most, most, drive.err())
    }

    /// Fills the tool in a charger.
    fn charge_tool(&mut self, p: IVec3, level: f32) {
        let Some(part) = self.sim.power.parts.get_mut(&p) else { return };
        let Some((t, s)) = part.holds.as_mut().and_then(|s| Some((s.item.tool()?, s))) else {
            part.busy = false;
            return;
        };
        // What one use of it takes.
        let use_ = (rating(s.item.def().name).map_or(1.0, |r| r.capacity) / t.durability as f32) as f64;
        if part.busy {
            part.charge += (part.block.rating().map_or(0.0, |r| r.watts) * level / TICKS_PER_HOUR) as f64;
            let uses = ((part.charge / use_) as u16).min(s.damage);
            s.damage -= uses;
            part.charge -= uses as f64 * use_;
        }
        part.busy = s.damage > 0;
        if !part.busy {
            part.charge = 0.0;
        }
    }

    /// Puts fuel or a tool into a machine, or takes it out.
    pub(crate) fn fill(&mut self, ci: usize, p: IVec3) {
        let c = &mut self.clients[ci];
        c.inv_dirty = true;
        let at = c.inv.selected as usize;
        let held = c.inv.held();
        let Some(part) = self.sim.power.parts.get_mut(&p) else { return };
        if part.block.family() == TOOL_CHARGER {
            let out = part.holds.take();
            part.charge = 0.0;
            if held.is_some_and(|s| s.item.tool().is_some_and(|t| t.kind.is_charged())) {
                part.holds = held;
                c.inv.slots[at] = out;
            } else if let Some(rest) = out.and_then(|s| c.inv.insert(s)) {
                self.throw_items(ci, vec![rest]);
            }
        } else if let Some(s) = held {
            let there = part.holds.map_or(0, |h| h.count);
            let n = s.count.min(s.max_stack() - there);
            if n > 0 {
                part.holds = Some(ItemStack { count: there + n, ..s });
            }
            if c.state.mode != GameMode::Creative {
                c.inv.slots[at] = Some(ItemStack { count: s.count - n, ..s }).filter(|s| s.count > 0);
            }
        } else {
            c.inv.slots[at] = part.holds.take();
        }
        let part = self.sim.power.parts[&p];
        if part.block.family() == TOOL_CHARGER {
            self.show(&[(p, part.as_charger())]);
        }
    }

    /// Timers and sensors turn themselves on and off.
    fn mind(&mut self, people: &[DVec3]) {
        let day = self.time().day_fraction(0.0) as f32;
        let mut turned = Vec::new();
        for p in self.sim.power.minders.clone() {
            let Some(part) = self.sim.power.parts.get_mut(&p) else { continue };
            let on = match part.block.hours() {
                Some(h) => h.on(day),
                None => {
                    let near = people.iter().any(|m| (*m + DVec3::Y * 0.9).distance_squared(p.as_dvec3() + 0.5) < SENSES * SENSES);
                    part.waits = if near { SENSOR_WAITS } else { part.waits.saturating_sub(LAMPS as u8) };
                    part.waits > 0
                }
            };
            if part.block.switched_on() != Some(on) {
                turned.push((p, part.block.switched(on)));
            }
        }
        self.show(&turned);
    }

    /// Changes how parts look. What isn't loaded is only noted.
    fn show(&mut self, parts: &[(IVec3, BlockId)]) {
        if parts.is_empty() {
            return;
        }
        for (p, b) in parts {
            self.sim.power.note(*p, *b);
        }
        self.set_blocks(parts);
    }

    /// Brightens and dims a grid's lamps, turns its gauges, and starts and
    /// stops its pumps.
    fn show_grid(&mut self, id: u32, level: f32) {
        let power = &self.sim.power;
        let Some(g) = power.grids.get(&id) else { return };
        let mut now = Vec::new();
        for p in g.lamps.iter().chain(&g.batteries).chain(&g.burners).chain(&g.chargers).chain(&g.docks).chain(&g.pumps) {
            let part = power.parts[p];
            let want = match (part.block.lamp_step(), part.block.family()) {
                (Some(step), _) => part.block.with_lamp_step(lamp_step(level, step)),
                (_, EMBERSTONE_GENERATOR) => part.block.at_work(part.makes > 0.5),
                (_, TOOL_CHARGER) => part.as_charger(),
                (_, PUMP) => PUMP.with_variant((part.busy && level > 0.0) as u8),
                (_, SKIFF_DOCK) => part.block.with_skiff(power.docked.get(p).map(|s| *s >= 1.0)),
                _ => part.block.with_charge(part.charge as f32 / part.block.rating().map_or(1.0, |r| r.capacity)),
            };
            if want != part.block || self.world.block(*p).is_some_and(|b| b != want && b.family() == want.family()) {
                now.push((*p, want));
            }
        }
        self.show(&now);
    }

    /// Opens an automatic door for whoever is near, and shuts it after them.
    fn move_door(&mut self, p: IVec3, level: f32, people: &[DVec3]) {
        let foot = p.as_dvec3() + DVec3::new(0.5, 0.0, 0.5);
        let near = people.iter().any(|m| {
            let d = *m - foot;
            d.x.hypot(d.z) < DOOR_NEAR && d.y.abs() < 2.0
        });
        let Some(part) = self.sim.power.parts.get_mut(&p) else { return };
        let Some(step) = part.block.door_step() else { return };
        part.waits = if near { DOOR_WAITS } else { part.waits.saturating_sub(1) };
        let want = if part.waits > 0 { 3 } else { 0 };
        part.busy = step != want;
        if !part.busy {
            part.turned = 0.0;
            return;
        }
        part.turned += level / DOOR_STEP;
        if part.turned < 1.0 {
            return;
        }
        part.turned -= 1.0;
        let next = part.block.with_door_step(if want > step { step + 1 } else { step - 1 });
        let mut cells = vec![(p, next)];
        if let Some((up, top)) = next.other_half()
            && self.sim.power.block(p + up).is_half_of(next)
        {
            cells.push((p + up, top));
        }
        self.show(&cells);
    }

    /// Moves water through a pump: never more than it takes in.
    fn move_water(&mut self, p: IVec3, level: f32) {
        if self.tick.is_multiple_of(TELLS) || !self.sim.power.routes.contains_key(&p) {
            let r = self.route(p);
            self.sim.power.routes.insert(p, r);
        }
        let r = &self.sim.power.routes[&p];
        let (from, to) = (r.from, r.to.clone());
        let works = from.is_some() && !to.is_empty();
        if let Some(part) = self.sim.power.parts.get_mut(&p) {
            part.busy = works;
        }
        let Some(from) = from.filter(|_| works && level > 0.0 && !self.frozen_over()) else { return };
        self.with_water(|water, w| {
            let got = water.draw(w, from, PUMPS * level / TICK_RATE as f32);
            if got <= 0.0 {
                return;
            }
            let open: Vec<IVec3> = to.iter().copied().filter(|q| water.takes(w, *q)).collect();
            let mut left = got;
            for q in &open {
                if water.trickle(w, *q, got / open.len() as f32) {
                    left -= got / open.len() as f32;
                }
            }
            if left > got * 0.01 {
                water.pour(w, from, left);
            }
        });
    }

    fn route(&self, p: IVec3) -> Route {
        // From below first, then from beside.
        let ways = [IVec3::NEG_Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z, IVec3::Y];
        let at = |p: IVec3| self.world.block(p).unwrap_or(STONE);
        let w = &self.world;
        let water = &self.sim.water;
        let from = ways.iter().map(|d| p + *d).find(|q| at(*q).is_water() && at(*q) != WATERFALL);
        let to = outlets(at, p).into_iter().filter(|q| Some(*q) != from && water.takes(w, *q)).collect();
        Route { from, to }
    }

    // --- hung wires ------------------------------------------------------------

    /// Hangs a wire between two insulators, or takes it down again.
    pub(crate) fn handle_hang(&mut self, ci: usize, seq: u32, from: IVec3, to: IVec3) {
        self.note_seq(ci, seq);
        let ok = match self.hang(ci, from, to) {
            Ok(()) => true,
            Err(why) => {
                if !why.is_empty() {
                    self.reply(ci, ChatKind::Info, why);
                }
                false
            }
        };
        if ok {
            self.show_swing(ci);
        }
        self.clients[ci].send(ServerMsg::EditAck { seq, ok });
    }

    fn hang(&mut self, ci: usize, from: IVec3, to: IVec3) -> Result<(), &'static str> {
        let mode = self.clients[ci].state.mode;
        let item = ItemId::by_name("wire").ok_or("")?;
        let ties = |p: IVec3| self.sim.power.block(p).family() == INSULATOR;
        let holds = self.clients[ci].inv.held().is_some_and(|s| s.item == item);
        if mode == GameMode::Spectator || from == to || !holds || !ties(from) || !ties(to) || !self.in_reach(ci, to, crate::interact::REACH) {
            return Err("");
        }
        let cost = wire::span_cost(from, to).ok_or("Too far. Add an insulator in between.")?;
        if self.sim.power.hung.get(&from).is_some_and(|l| l.contains(&to)) {
            self.sim.power.unlink(from, to);
            if mode == GameMode::Survival {
                self.drop_wire(to, cost);
            }
            self.broadcast(ServerMsg::Spans { hung: Vec::new(), cut: vec![(from, to)] });
            return Ok(());
        }
        if !self.clear_between(from, to) {
            return Err("Something is blocking the wire");
        }
        if mode == GameMode::Survival && !self.clients[ci].inv.take(item, cost) {
            return Err("Not enough wire");
        }
        self.sim.power.link(from, to);
        self.world.claim(from);
        self.world.claim(to);
        self.broadcast(ServerMsg::Spans { hung: vec![(from, to)], cut: Vec::new() });
        Ok(())
    }

    /// Whether nothing solid stands between two insulators.
    fn clear_between(&self, a: IVec3, b: IVec3) -> bool {
        let (from, to) = (wire::tie(a, self.sim.power.block(a)), wire::tie(b, self.sim.power.block(b)));
        let steps = (from.distance(to) * 4.0).ceil() as i32;
        (1..steps).all(|i| {
            let p = from.lerp(to, i as f64 / steps as f64).floor().as_ivec3();
            p == a || p == b || self.world.block(p).is_some_and(|b| !b.is_full())
        })
    }

    // --- what people are told ----------------------------------------------------

    pub(crate) fn watch(&mut self, ci: usize, p: Option<IVec3>) {
        self.clients[ci].watch = p;
        self.tell_reading(ci);
    }

    fn tell_readings(&mut self) {
        if !self.tick.is_multiple_of(TELLS) {
            return;
        }
        for ci in 0..self.clients.len() {
            self.tell_reading(ci);
        }
    }

    fn tell_reading(&mut self, ci: usize) {
        let Some(p) = self.clients[ci].watch else { return };
        let near = self.clients[ci].sent.contains(&ChunkPos::from_block(p));
        if let Some(r) = self.reading(p).filter(|_| near) {
            self.clients[ci].send(ServerMsg::Power(Box::new(r)));
        }
    }

    pub(crate) fn reading(&self, p: IVec3) -> Option<Reading> {
        let source = |makes, most, idle: Option<Idle>| idle.map_or(PartReading::Source { makes, most }, PartReading::Idle);
        if matches!(self.world.block(p), Some(WATER_WHEEL | WINDMILL)) {
            // What it would make, for choosing where to build.
            let (makes, most, idle) = self.drive_of(p);
            return Some(Reading { pos: p, part: source(makes, most, idle), grid: None });
        }
        let power = &self.sim.power;
        let part = power.parts.get(&p)?;
        let grid = power.grid_at(p);
        let level = grid.map_or(0.0, |g| g.now.level);
        let draws = |busy: bool| if busy { part.block.rating().map_or(0.0, |r| r.watts) * level } else { 0.0 };
        let reads = match (part.block.family(), part.block.switched_on()) {
            (GENERATOR | SOLAR_PANEL, _) => source(part.makes, part.most, part.idle),
            (EMBERSTONE_GENERATOR, _) if part.fuel() <= 0.0 => PartReading::Idle(Idle::NoFuel),
            (EMBERSTONE_GENERATOR, _) => PartReading::Fuel { makes: part.makes, left: part.fuel() },
            (TOOL_CHARGER, _) => {
                let tool = part.holds.and_then(|s| Some((s.item, 1.0 - s.damage as f32 / s.item.tool()?.durability as f32)));
                PartReading::Charger { draws: draws(part.busy), tool }
            }
            (SKIFF_DOCK, _) => {
                let skiff = power.docked.get(&p).and_then(|s| Some((RideKind::Skiff.item()?, *s)));
                PartReading::Charger { draws: draws(power.plugs.iter().any(|(q, _)| *q == p)), tool: skiff }
            }
            (SMALL_BATTERY | BIG_BATTERY, _) => PartReading::Battery(part.charge as f32),
            (ELECTRIC_LAMP, _) => PartReading::Device(draws(true)),
            (AUTO_DOOR, _) => {
                let foot = if part.block.is_door_top() { p - IVec3::Y } else { p };
                PartReading::Device(draws(power.parts.get(&foot).is_some_and(|d| d.busy)))
            }
            (LIFT_WINCH, _) => {
                let hung = self.rides.values().filter_map(|r| r.lift()).find(|l| l.winch == p);
                PartReading::Winch { draws: draws(part.busy), cable: hung.map(|l| l.cable as u32 * oc_core::lift::PER_CABLE as u32) }
            }
            (PUMP | ELECTRIC_FURNACE, _) => PartReading::Device(draws(part.busy)),
            (TIMER, Some(on)) => PartReading::Timer(on, part.block.hours()?),
            (SENSOR, Some(on)) => PartReading::Sensor(on),
            (_, Some(on)) => PartReading::Switch(on),
            _ => PartReading::Wire,
        };
        // Alone, it isn't on any grid worth the name.
        let wired = grid.filter(|g| g.nodes.iter().any(|n| n.0 != p && !(part.block.is_door() && n.0.with_y(p.y) == p)));
        Some(Reading { pos: p, part: reads, grid: wired.map(|g| g.now) })
    }

    // --- light for crops -----------------------------------------------------------

    /// Whether something growing at `p` has light to grow by: the sun, or a
    /// good light near enough.
    pub(crate) fn lit_for_crops(&self, p: IVec3) -> bool {
        /// Light a crop needs, of 15. Each step away from a lamp costs one.
        const ENOUGH: u8 = 7;
        if self.under_sky(p) && (0.0..0.5).contains(&self.time().day_fraction(0.0)) {
            return true;
        }
        let mut seen: FxHashSet<IVec3> = FxHashSet::from_iter([p]);
        let mut ring = vec![p];
        for step in 1..=15 - ENOUGH {
            let mut next = Vec::new();
            for q in ring.iter().flat_map(|q| FACE_DIRS.iter().map(move |d| *q + *d)) {
                let Some(b) = self.world.block(q).filter(|_| seen.insert(q)) else { continue };
                if b.def().emission.iter().max().is_some_and(|e| e.saturating_sub(step) >= ENOUGH) {
                    return true;
                }
                if !b.is_opaque() {
                    next.push(q);
                }
            }
            ring = next;
        }
        false
    }

    /// Wire and small parts at `n` that have lost what they were fixed to.
    pub(crate) fn drop_loose_wire(&mut self, n: IVec3, drop: bool) {
        let Some(b) = self.world.block(n).filter(|b| b.family() == WIRE) else { return };
        let held = b.held_wire(|d| self.world.block(n + d).unwrap_or(STONE));
        let lost = wire::faces(b) & !held;
        if lost != 0 && self.set_blocks(&[(n, BlockId::wire(held))]) == 1 {
            self.break_effect(n, b);
            if drop {
                self.drop_wire(n, lost.count_ones());
            }
        }
    }

    /// Puts wire back in the pack of whoever put something in its place.
    pub(crate) fn wire_replaced(&mut self, ci: usize, old: BlockId) {
        if old.family() == WIRE && self.clients[ci].state.mode == GameMode::Survival
            && let Some(i) = ItemId::by_name("wire")
        {
            self.give(ci, i, 1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::block::face_of;

    fn put(p: &mut Power, at: IVec3, b: BlockId) {
        p.note(at, b);
    }

    fn floor() -> BlockId {
        BlockId::wire(1 << face_of(IVec3::NEG_Y).unwrap())
    }

    /// A generator at x = 0 driven hard, wire up to x = 5 and a lamp there,
    /// at a height of its own.
    fn little_grid(p: &mut Power, y: i32) {
        put(p, IVec3::new(0, y, 0), GENERATOR);
        p.parts.get_mut(&IVec3::new(0, y, 0)).unwrap().makes = 100.0;
        for x in 1..5 {
            put(p, IVec3::new(x, y, 0), floor());
        }
        put(p, IVec3::new(5, y, 0), ELECTRIC_LAMP.with_variant(3));
    }

    fn sums(p: &mut Power) -> Vec<(f32, f32)> {
        p.rewire();
        let ids: Vec<u32> = p.grids.keys().copied().collect();
        ids.iter().for_each(|i| p.run(*i));
        let mut out: Vec<_> = p.grids.values().map(|g| (g.now.supply, g.now.demand)).collect();
        out.sort_by(|a, b| a.partial_cmp(b).unwrap());
        out
    }

    #[test]
    fn grids_join_and_split_as_wire_comes_and_goes() {
        let mut p = Power::default();
        little_grid(&mut p, 0);
        little_grid(&mut p, 10);
        assert_eq!(sums(&mut p), [(100.0, 10.0); 2]);
        // An insulator on each, and a wire hung between them.
        for y in [0, 10] {
            put(&mut p, IVec3::new(6, y, 0), INSULATOR.with_variant(3));
        }
        assert_eq!(sums(&mut p).len(), 2);
        p.link(IVec3::new(6, 0, 0), IVec3::new(6, 10, 0));
        assert_eq!(sums(&mut p), [(200.0, 20.0)]);
        // The insulator broken, the wire comes down.
        assert_eq!(p.note(IVec3::new(6, 10, 0), AIR).0.len(), 1);
        assert_eq!(sums(&mut p), [(100.0, 10.0); 2]);
        // Cut in the middle, the lamp is on its own.
        put(&mut p, IVec3::new(3, 0, 0), AIR);
        assert_eq!(sums(&mut p), [(0.0, 10.0), (100.0, 0.0), (100.0, 10.0)]);
        // A switch there is a gap that comes and goes.
        put(&mut p, IVec3::new(3, 0, 0), SWITCH.with_variant(3));
        assert_eq!(sums(&mut p).len(), 3);
        put(&mut p, IVec3::new(3, 0, 0), SWITCH.with_variant(3).switched(true));
        assert_eq!(sums(&mut p), [(100.0, 10.0); 2]);
    }

    #[test]
    fn however_it_was_built_the_grids_are_the_same() {
        // Bits of wire put down and taken up at random, checked against
        // working it all out from nothing.
        let mut p = Power::default();
        let mut x = 12345u32;
        let mut roll = |n: u32| {
            x = x.wrapping_mul(1664525).wrapping_add(1013904223);
            (x >> 8) % n
        };
        let kinds = [AIR, AIR, WIRE, BlockId::wire(9), BlockId::wire(63), GENERATOR, SWITCH, SWITCH.switched(true), INSULATOR, ELECTRIC_LAMP, SMALL_BATTERY];
        for step in 0..1500 {
            let at = IVec3::new(roll(5) as i32, roll(4) as i32, roll(5) as i32);
            put(&mut p, at, kinds[roll(kinds.len() as u32) as usize]);
            if step % 7 == 0 {
                let ties: Vec<IVec3> = p.parts.iter().filter(|(_, b)| b.block.family() == INSULATOR).map(|(p, _)| *p).collect();
                if ties.len() > 1 && ties[0] != ties[1] {
                    p.link(ties[0], ties[1]);
                }
            }
            p.rewire();
            if step % 50 == 0 {
                let fresh = {
                    let mut q = Power::load(p.save(), p.holds().into_iter()).unwrap();
                    q.rewire();
                    q
                };
                let shape = |p: &Power| {
                    let mut all: Vec<Vec<([i32; 3], u8)>> = p.grids.values().map(|g| {
                        let mut n: Vec<_> = g.nodes.iter().map(|n| (n.0.to_array(), n.1)).collect();
                        n.sort_unstable();
                        n
                    }).collect();
                    all.sort_unstable();
                    all
                };
                assert_eq!(shape(&p), shape(&fresh), "after {step}");
            }
        }
    }

    #[test]
    fn a_wheel_saved_as_a_share_of_its_best_goes_on_in_watts() {
        let mut p = Power::default();
        little_grid(&mut p, 0);
        let mut old = p.save();
        old.parts.iter_mut().for_each(|p| p.3 *= 0.005);
        old.in_watts();
        assert_eq!(Power::load(old, std::iter::empty()).unwrap().parts[&IVec3::ZERO].makes, 50.0);
    }

    #[test]
    fn a_battery_carries_a_grid_over() {
        let mut p = Power::default();
        little_grid(&mut p, 0);
        put(&mut p, IVec3::new(2, 0, 1), SMALL_BATTERY);
        let hours = |p: &mut Power, h: f32| {
            p.rewire();
            let id = *p.grids.keys().next().unwrap();
            for _ in 0..(h * TICKS_PER_HOUR) as usize {
                p.run(id);
            }
            (p.parts[&IVec3::new(2, 0, 1)].charge as f32, p.grids[&id].now)
        };
        // 90 W over for two hours.
        let (charge, now) = hours(&mut p, 2.0);
        assert!((charge - 180.0).abs() < 1.0 && (now.charging - 90.0).abs() < 0.01, "{charge} {now:?}");
        // The river stops; one lamp has 18 hours of light in there.
        p.parts.get_mut(&IVec3::ZERO).unwrap().makes = 0.0;
        let (charge, now) = hours(&mut p, 10.0);
        assert!((charge - 80.0).abs() < 1.0 && now.level == 1.0, "{charge}");
        let (charge, now) = hours(&mut p, 9.0);
        assert_eq!((charge, now.level), (0.0, 0.0));
        // And it never takes more than it holds.
        p.parts.get_mut(&IVec3::ZERO).unwrap().makes = 100.0;
        assert_eq!(hours(&mut p, 9.0).0, 600.0);
    }

    #[test]
    fn pipes_pour_out_at_their_ends() {
        let mut m: FxHashMap<IVec3, BlockId> = FxHashMap::from_iter([(IVec3::ZERO, PUMP)]);
        let at = |m: &FxHashMap<IVec3, BlockId>, p: IVec3| m.get(&p).copied().unwrap_or(AIR);
        assert_eq!(outlets(|p| at(&m, p), IVec3::ZERO), [IVec3::Y]);
        // Up two and over one, with a branch.
        for p in [IVec3::Y, IVec3::Y * 2, IVec3::new(1, 2, 0), IVec3::new(-1, 1, 0)] {
            m.insert(p, PIPE);
        }
        assert_eq!(outlets(|p| at(&m, p), IVec3::ZERO), [IVec3::new(-2, 1, 0), IVec3::new(2, 2, 0)]);
    }
}
