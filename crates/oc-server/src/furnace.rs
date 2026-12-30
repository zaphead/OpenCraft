//! Furnaces: fuel, fire, the bellows that make it hot enough for steel, and
//! those that run on electricity instead.

use glam::IVec3;
use oc_core::inventory::{FURNACE, FURNACE_FUEL, FURNACE_IN, FURNACE_OUT};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ItemStack, Slot, Window, place, recipe};
use oc_protocol::{ChatKind, FurnaceState, ServerMsg};
use serde::{Deserialize, Serialize};

use crate::{SIDES, Server, TICK_RATE};

/// Seconds of heat in one squeeze of the bellows, and the most a fire keeps.
const PUFF: f32 = 2.5;
const HOTTEST: f32 = 8.0;
/// A blown fire works this much faster.
const HOT_SPEED: f32 = 2.0;
/// Ticks the bellows stay down.
const SQUEEZE: u64 = 7;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub(crate) struct Furnace {
    pub slots: [Slot; FURNACE],
    /// Seconds left of the piece on the fire, and how long it was good for.
    pub burn: f32,
    pub burn_total: f32,
    /// It's coal, which can be blown hot.
    pub coal: bool,
    pub heat: f32,
    /// Seconds of work done on what's in it.
    pub progress: f32,
}

fn take(s: &mut Slot) {
    if let Some(st) = s {
        st.count -= 1;
        if st.count == 0 {
            *s = None;
        }
    }
}

impl Furnace {
    pub fn lit(&self) -> bool {
        self.burn > 0.0
    }

    fn hot(&self) -> bool {
        self.lit() && self.coal && self.heat > 0.0
    }

    /// What is being made, if there's room for it.
    fn work(&self) -> Option<recipe::Smelt> {
        let s = recipe::smelt(self.slots[FURNACE_IN]?.item)?;
        let out = ItemStack::new(s.result, 1);
        self.slots[FURNACE_OUT].is_none_or(|o| o.stacks_with(&out) && o.room() > 0).then_some(s)
    }

    /// Whether the next piece of fuel will do for `work`.
    fn fuel_for(&self, work: &recipe::Smelt) -> Option<(f32, bool)> {
        let item = self.slots[FURNACE_FUEL]?.item;
        let coal = matches!(item.def().name, "coal" | "charcoal");
        // Coal isn't wasted on iron until somebody works the bellows.
        (!work.hot || coal && self.heat > 0.0).then(|| recipe::fuel(item).map(|s| (s, coal))).flatten()
    }

    /// Works on for so many seconds' worth.
    fn smelt(&mut self, w: &recipe::Smelt, secs: f32) {
        self.progress += secs;
        if self.progress >= w.secs {
            self.progress = 0.0;
            take(&mut self.slots[FURNACE_IN]);
            match &mut self.slots[FURNACE_OUT] {
                Some(o) => o.count += 1,
                o => *o = Some(ItemStack::new(w.result, 1)),
            }
        }
    }

    /// What to tell of one that gets so much of its power.
    fn electric_state(&self, level: f32) -> FurnaceState {
        FurnaceState { fire: level, hot: true, wants_heat: false, ..self.state() }
    }

    /// One heated by electricity: at full power as good as a fire blown hot,
    /// and else as much slower. Returns whether it has work.
    fn step_electric(&mut self, level: f32, dt: f32) -> bool {
        let work = self.work();
        match &work {
            None => self.progress = 0.0,
            Some(w) => self.smelt(w, dt * level * if w.hot { 1.0 } else { HOT_SPEED }),
        }
        // Shown where a fire would be.
        (self.burn, self.burn_total) = if work.is_some() { (level, 1.0) } else { (0.0, 0.0) };
        work.is_some()
    }

    fn step(&mut self, dt: f32) {
        let work = self.work();
        self.burn = (self.burn - dt).max(0.0);
        if !self.lit()
            && let Some(w) = &work
            && let Some((secs, coal)) = self.fuel_for(w)
        {
            take(&mut self.slots[FURNACE_FUEL]);
            (self.burn, self.burn_total, self.coal) = (secs, secs, coal);
        }
        self.heat = (self.heat - dt).max(0.0);
        match work {
            None => self.progress = 0.0,
            // Steel keeps while the fire cools; other things don't.
            Some(w) if w.hot && !self.hot() => {}
            Some(_) if !self.lit() => self.progress = (self.progress - 2.0 * dt).max(0.0),
            Some(w) => {
                let speed = if self.hot() && !w.hot { HOT_SPEED } else { 1.0 };
                self.smelt(&w, dt * speed);
            }
        }
    }

    pub fn state(&self) -> FurnaceState {
        let work = self.work();
        FurnaceState {
            fire: if self.burn_total > 0.0 { self.burn / self.burn_total } else { 0.0 },
            done: work.map_or(0.0, |w| self.progress / w.secs),
            hot: self.hot(),
            wants_heat: work.is_some_and(|w| w.hot) && !self.hot(),
        }
    }
}

impl Server {
    pub(crate) fn tick_furnaces(&mut self) {
        let dt = 1.0 / TICK_RATE as f32;
        let mut relit = Vec::new();
        let mut changed = Vec::new();
        for (p, f) in &mut self.sim.furnaces {
            // It waits while nobody is near.
            let Some(b) = self.world.block(*p).filter(|b| b.is_furnace() || b.is_electric_furnace()) else { continue };
            let before = f.slots;
            if b.is_electric_furnace() {
                let busy = f.step_electric(self.sim.power.level_at(*p), dt);
                self.sim.power.work(*p, busy);
            } else if place::foul_air(&self.world, *p) {
                f.burn = 0.0;
            } else {
                f.step(dt);
            }
            if f.slots != before {
                changed.push((*p, f.slots));
            }
            let v = b.def().variant;
            if (v >= 4) != f.lit() {
                relit.push((*p, b.with_variant(v ^ 4)));
            }
        }
        self.set_blocks(&relit);
        for (p, slots) in changed {
            for c in self.clients.iter_mut().filter(|c| matches!(c.inv.window, Window::Furnace(q) | Window::ElectricFurnace(q) if q == p)) {
                c.inv.chest = slots.to_vec();
                c.inv_dirty = true;
            }
        }
        if self.tick.is_multiple_of(2) {
            for c in &mut self.clients {
                let f = |p| self.sim.furnaces.get(p);
                let s = match &c.inv.window {
                    Window::Furnace(p) => f(p).map(Furnace::state).unwrap_or_default(),
                    Window::ElectricFurnace(p) => f(p).unwrap_or(&Furnace::default()).electric_state(self.sim.power.level_at(*p)),
                    _ => continue,
                };
                c.send(ServerMsg::Furnace(s));
            }
        }
        // Squeezed bellows fill again.
        let tick = self.tick;
        let up: Vec<IVec3> = self.sim.bellows.iter().filter(|(_, t)| **t <= tick).map(|(p, _)| *p).collect();
        for p in up {
            self.sim.bellows.remove(&p);
            if let Some(b) = self.world.block(p).filter(|b| b.is_bellows() && b.def().variant >= 4) {
                self.set_blocks(&[(p, b.with_variant(b.def().variant - 4))]);
            }
        }
    }

    /// Someone leans on the bellows at `p`.
    pub(crate) fn pump(&mut self, ci: usize, p: IVec3, b: BlockId) {
        if b.def().variant >= 4 {
            return; // Still filling.
        }
        self.set_blocks(&[(p, b.with_variant(b.def().variant + 4))]);
        self.sim.bellows.insert(p, self.tick + SQUEEZE);
        let beside: Vec<IVec3> = SIDES.iter().map(|d| p + *d).filter(|q| self.world.block(*q).is_some_and(|b| b.is_furnace())).collect();
        if beside.is_empty() {
            self.reply(ci, ChatKind::Info, "The bellows blow at nothing. Put them right beside a furnace.");
        }
        for q in beside {
            let f = self.sim.furnaces.entry(q).or_default();
            f.heat = (f.heat + PUFF).min(HOTTEST);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_core::ItemId;

    fn stack(name: &str, n: u8) -> Slot {
        Some(ItemStack::new(ItemId::by_name(name).unwrap(), n))
    }

    fn out(f: &Furnace) -> Option<(&'static str, u8)> {
        f.slots[FURNACE_OUT].map(|s| (s.item.def().name, s.count))
    }

    fn run(f: &mut Furnace, secs: f32) {
        for _ in 0..(secs * 20.0) as u32 {
            f.step(0.05);
        }
    }

    #[test]
    fn smelts_until_the_fuel_or_the_work_runs_out() {
        let mut f = Furnace { slots: [stack("raw_iron", 3), stack("log", 1), None], ..Default::default() };
        run(&mut f, 60.0);
        // A log burns for two.
        assert_eq!(out(&f), Some(("iron", 2)));
        assert_eq!((f.slots[FURNACE_IN], f.slots[FURNACE_FUEL]), (stack("raw_iron", 1), None));
        assert!(!f.lit());
        // Nothing to do: nothing burns.
        let mut f = Furnace { slots: [None, stack("coal", 5), None], ..Default::default() };
        run(&mut f, 10.0);
        assert_eq!(f.slots[FURNACE_FUEL], stack("coal", 5));
    }

    #[test]
    fn steel_takes_coal_and_steady_pumping() {
        let mut f = Furnace { slots: [stack("iron", 2), stack("coal", 2), None], ..Default::default() };
        run(&mut f, 30.0);
        assert_eq!(out(&f), None);
        assert_eq!(f.slots[FURNACE_FUEL], stack("coal", 2), "coal isn't wasted on a cold fire");
        for _ in 0..13 {
            f.heat = (f.heat + PUFF).min(HOTTEST);
            run(&mut f, 1.0);
        }
        assert_eq!(out(&f), Some(("steel", 1)));
        // Wood never gets hot enough.
        let mut f = Furnace { slots: [stack("iron", 2), stack("log", 9), None], heat: 8.0, ..Default::default() };
        run(&mut f, 8.0);
        assert_eq!((out(&f), f.progress), (None, 0.0));
    }
}
