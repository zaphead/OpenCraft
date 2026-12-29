//! Shafts, wires and pipes.
//!
//! Parts that touch join into networks. Nothing is matched to a plan: a
//! pump is blades in a pipe that something turns, and a generator is a
//! motor that something else turns. Networks are worked out from the parts
//! list alone, so they run with nobody near.

use glam::IVec3;
use oc_core::sea::DRAIN_REACH;
use oc_core::structure::Kind;
use oc_core::world::BlockAccess;
use oc_core::{BlockId, FACE_DIRS, blocks};
use oc_protocol::{ChatKind, ServerMsg};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::sim::Drain;
use crate::waters::{FLOOD_END, FLOOD_STAND, FLOOD_CLIMB};
use crate::{Server, TICK_RATE};

/// Ticks between machine updates.
const STEP: u64 = 10;
/// Power (in cranks) of one wheel in a river, and under a fall.
const RIVER_WHEEL: f64 = 2.0;
const FALLS_WHEEL: f64 = 6.0;
/// Ticks a crank keeps turning after a pull.
const CRANK_TICKS: u32 = 10 * TICK_RATE;
/// Blocks of water a pump lifts per second for each unit of power.
const PUMP_RATE: f64 = 5.0;
/// Power a motor can use, and what the lift and the drain need.
const MOTOR_DEMAND: f64 = 2.0;
const LAMP_DEMAND: f64 = 0.25;
const LIFT_DEMAND: f64 = 4.0;
pub(crate) const DRAIN_DEMAND: f64 = 16.0;

/// Sea levels the drain's control goes through once tamed.
const LEVELS: [f64; 3] = [-6.0, -3.0, 0.0];

struct Net {
    parts: Vec<IVec3>,
}

fn networks(parts: &FxHashMap<IVec3, BlockId>, joins: impl Fn(BlockId) -> bool) -> (Vec<Net>, FxHashMap<IVec3, usize>) {
    let mut of: FxHashMap<IVec3, usize> = FxHashMap::default();
    let mut nets = Vec::new();
    for (&p, &b) in parts {
        if !joins(b) || of.contains_key(&p) {
            continue;
        }
        let id = nets.len();
        let mut list = Vec::new();
        let mut queue = vec![p];
        of.insert(p, id);
        while let Some(q) = queue.pop() {
            list.push(q);
            for d in FACE_DIRS {
                let n = q + d;
                if !of.contains_key(&n) && parts.get(&n).is_some_and(|b| joins(*b)) {
                    of.insert(n, id);
                    queue.push(n);
                }
            }
        }
        nets.push(Net { parts: list });
    }
    (nets, of)
}

/// Where a pipe network opens into the world.
#[derive(Clone, Copy, Debug)]
struct End {
    /// Height of the water there, or of the opening if it's dry.
    head: f64,
    wet: bool,
    pocket: Option<u32>,
}

impl Server {
    /// Power a wheel gets from the water it touches.
    fn wheel_power(&self, p: IVec3) -> f64 {
        let mut best = 0.0f64;
        let generator = self.world.generator();
        let falls = generator.places();
        // As far as its paddles reach, standing either way.
        let reach = (-2..=2).flat_map(|y| (-2..=2).flat_map(move |r| [IVec3::new(r, y, 0), IVec3::new(0, y, r)]));
        for q in reach.map(|d| p + d) {
            // Away from players, the ground is as it was made.
            let b = self.world.block(q).or_else(|| falls.and_then(|f| f.moving_water(q)));
            best = best.max(match b {
                Some(blocks::WATERFALL) => FALLS_WHEEL,
                Some(blocks::RIVER) => RIVER_WHEEL,
                Some(b) if b.flow_depth().is_some() => RIVER_WHEEL,
                _ => 0.0,
            });
        }
        let s = &self.world.sea.state;
        let c = p.as_dvec3() + 0.5;
        if self.world.sea.surface(p) > p.y as f64 && !self.world.sea.owner.contains_key(&p) {
            // The pull of the drain, and the swell near the surface.
            let d = (c - s.drain).with_y(0.0).length();
            if s.pull > 0.0 && d < DRAIN_REACH {
                best = best.max(1.0 + 6.0 * (1.0 - d / DRAIN_REACH) * s.pull as f64);
            }
            if s.level - c.y < 4.0 {
                best = best.max(0.5 + 3.5 * s.storm as f64);
            }
        }
        best
    }

    fn pipe_ends(&self, net: &Net, parts: &FxHashMap<IVec3, BlockId>) -> Vec<End> {
        let mut ends = Vec::new();
        let piped = |p: IVec3| parts.get(&p).is_some_and(|b| b.pipes());
        let mut add = |cell: IVec3| {
            // Unloaded cells are taken to be open if the sea covers them.
            if self.world.block(cell).is_some_and(|b| b.holds_water()) {
                return;
            }
            let standing = self.world.block(cell).is_some_and(|b| b.is_water());
            let mut head = if standing { cell.y as f64 + 1.0 } else { self.world.sea.surface(cell) };
            if standing {
                // Height of the lake above the pipe's mouth.
                let mut q = cell + IVec3::Y;
                while self.world.block(q).is_some_and(|b| b.is_water()) && q.y < cell.y + 40 {
                    head += 1.0;
                    q.y += 1;
                }
            }
            let wet = head > cell.y as f64;
            let head = if wet { head } else { cell.y as f64 };
            ends.push(End { head, wet, pocket: self.world.sea.owner.get(&cell).copied() });
        };
        for p in &net.parts {
            if parts[p] == blocks::BLADES {
                FACE_DIRS.iter().map(|d| *p + *d).filter(|q| !piped(*q)).for_each(&mut add);
                continue;
            }
            // A pipe opens straight on from where it came.
            let joined: Vec<IVec3> = FACE_DIRS.iter().copied().filter(|d| piped(*p + *d)).collect();
            match joined[..] {
                [] => FACE_DIRS.iter().map(|d| *p + *d).for_each(&mut add),
                [d] => add(*p - d),
                _ => {}
            }
        }
        ends
    }

    /// Moves water between two ends; returns what moved.
    fn pump(&mut self, from: End, to: End, volume: f64) -> f64 {
        let mut v = volume;
        if let Some(id) = from.pocket
            && let Some(k) = self.world.sea.pockets.get_mut(&id)
        {
            v = -k.add(-v);
        } else if !from.wet {
            return 0.0;
        }
        if let Some(id) = to.pocket
            && let Some(k) = self.world.sea.pockets.get_mut(&id)
        {
            k.add(v);
        }
        v
    }

    pub(crate) fn tick_machines(&mut self) {
        let sim = self.sim.as_mut().unwrap();
        sim.cranks.retain(|_, t| {
            *t -= 1;
            *t > 0
        });
        self.tick_drain();
        if !self.tick.is_multiple_of(STEP) {
            return;
        }
        let dt = STEP as f64 / TICK_RATE as f64;
        let parts = std::mem::take(&mut self.sim.as_mut().unwrap().parts);
        let (shafts, shaft_of) = networks(&parts, BlockId::turns);
        let (wires, _) = networks(&parts, BlockId::conducts);
        let (pipes, _) = networks(&parts, BlockId::pipes);

        // Water running down through pipes turns the blades on its way.
        let mut turbine: FxHashMap<usize, f64> = FxHashMap::default();
        let ends: Vec<Vec<End>> = pipes.iter().map(|n| self.pipe_ends(n, &parts)).collect();
        for (net, ends) in pipes.iter().zip(&ends) {
            let (Some(hi), Some(lo)) = (
                ends.iter().filter(|e| e.wet).max_by(|a, b| a.head.total_cmp(&b.head)).copied(),
                ends.iter().min_by(|a, b| a.head.total_cmp(&b.head)).copied(),
            ) else {
                continue;
            };
            let head = hi.head - lo.head;
            if head < 0.05 || hi.pocket.is_some() && hi.pocket == lo.pocket {
                continue;
            }
            let blades: Vec<usize> = net.parts.iter().filter(|p| parts[*p] == blocks::BLADES).map(|p| shaft_of[p]).collect();
            let generating = blades.iter().any(|s| {
                let n = &shafts[*s];
                n.parts.iter().any(|p| parts[p] == blocks::MOTOR_GENERATOR)
                    && !n.parts.iter().any(|p| parts[p] == blocks::WATER_WHEEL || parts[p] == blocks::CRANK)
            });
            // Blades with nothing to drive hold the water back.
            if !blades.is_empty() && (!generating || head < 1.5) {
                continue;
            }
            let rate = 4.0 * head.sqrt();
            let moved = self.pump(hi, lo, rate * dt) / dt;
            for s in &blades {
                *turbine.entry(*s).or_default() += (head * moved * 0.25).min(40.0) / blades.len() as f64;
            }
        }

        let supply: Vec<f64> = shafts
            .iter()
            .enumerate()
            .map(|(i, n)| {
                turbine.get(&i).copied().unwrap_or(0.0)
                    + n.parts
                        .iter()
                        .map(|p| match parts[p] {
                            blocks::WATER_WHEEL => self.wheel_power(*p),
                            blocks::CRANK if self.sim.as_ref().unwrap().cranks.contains_key(p) => 1.0,
                            _ => 0.0,
                        })
                        .sum::<f64>()
            })
            .collect();
        let motors: Vec<usize> =
            shafts.iter().map(|n| n.parts.iter().filter(|p| parts[*p] == blocks::MOTOR_GENERATOR).count()).collect();

        let sim = self.sim.as_ref().unwrap();
        let lift_wanted = self
            .world
            .structures
            .get(&sim.lift.id)
            .is_some_and(|s| (s.pos.y - if sim.lift.up { sim.lift.top } else { sim.lift.bottom }).abs() > 0.01);
        let drain_wanted = matches!(sim.drain, Drain::Opening(_));
        let mut driven = vec![0.0; shafts.len()];
        let (mut lift_power, mut drain_power) = (0.0f64, 0.0f64);
        let mut lamps = Vec::new();
        for net in &wires {
            let (mut have, mut want) = (0.0, 0.0);
            let mut lift_here = false;
            let mut drain_here = false;
            for p in &net.parts {
                match parts[p] {
                    blocks::MOTOR_GENERATOR => {
                        let s = shaft_of[p];
                        if supply[s] > 0.0 {
                            have += supply[s] * 0.9 / motors[s] as f64;
                        } else if FACE_DIRS.iter().any(|d| parts.get(&(*p + *d)) == Some(&blocks::WINCH)) {
                            lift_here = true;
                            want += if lift_wanted { LIFT_DEMAND } else { 0.0 };
                        } else if shafts[s].parts.len() > 1 {
                            want += MOTOR_DEMAND;
                        }
                    }
                    blocks::ELECTRIC_LAMP | blocks::ELECTRIC_LAMP_LIT => want += LAMP_DEMAND,
                    blocks::DRAIN_CONTROL => {
                        drain_here = true;
                        want += if drain_wanted { DRAIN_DEMAND } else { 0.0 };
                    }
                    _ => {}
                }
            }
            let ratio = if have <= 0.0 { 0.0 } else { (have / want.max(1e-6)).min(1.0) };
            if lift_here {
                lift_power = lift_power.max(ratio);
            }
            if drain_here {
                // Before it's switched on, whether it would hold.
                let spare = if drain_wanted { ratio } else { ((have - want) / DRAIN_DEMAND).clamp(0.0, 1.0) };
                drain_power = drain_power.max(spare);
            }
            for p in &net.parts {
                match parts[p] {
                    blocks::MOTOR_GENERATOR if supply[shaft_of[p]] <= 0.0 => driven[shaft_of[p]] += MOTOR_DEMAND * ratio,
                    b @ (blocks::ELECTRIC_LAMP | blocks::ELECTRIC_LAMP_LIT) => {
                        let lit = if ratio > 0.5 { blocks::ELECTRIC_LAMP_LIT } else { blocks::ELECTRIC_LAMP };
                        if lit != b {
                            lamps.push((*p, lit));
                        }
                    }
                    _ => {}
                }
            }
        }

        // Turned blades push water from the lower side to the higher.
        for (net, ends) in pipes.iter().zip(&ends) {
            let mut power = 0.0;
            let mut seen = FxHashSet::default();
            for p in net.parts.iter().filter(|p| parts[*p] == blocks::BLADES) {
                let s = shaft_of[p];
                if seen.insert(s) && !turbine.contains_key(&s) {
                    let blades = shafts[s].parts.iter().filter(|p| parts[*p] == blocks::BLADES).count();
                    power += (supply[s] + driven[s]) / blades as f64;
                }
            }
            if power < 0.05 {
                continue;
            }
            // Out of enclosed water, to anywhere else.
            let from = ends.iter().filter(|e| e.wet && e.pocket.is_some()).min_by(|a, b| a.head.total_cmp(&b.head)).copied();
            let Some(from) = from else { continue };
            let Some(to) = ends.iter().filter(|e| e.pocket != from.pocket).max_by(|a, b| a.head.total_cmp(&b.head)).copied()
            else {
                continue;
            };
            // Lifting higher is harder work.
            let lift = (to.head - from.head).max(0.0);
            self.pump(from, to, power * PUMP_RATE / (1.0 + lift / 12.0) * dt);
        }

        // Floats work the switches and valves beside them.
        let mut thrown = Vec::new();
        for (p, _) in parts.iter().filter(|(_, b)| **b == blocks::FLOAT) {
            let up = self.world.sea.surface(*p).max(self.world.water_top(*p)) > p.y as f64 + 0.45;
            for d in FACE_DIRS {
                let n = *p + d;
                let new = match (parts.get(&n), up) {
                    (Some(&blocks::SWITCH_OFF), true) => blocks::SWITCH_ON,
                    (Some(&blocks::SWITCH_ON), false) => blocks::SWITCH_OFF,
                    (Some(&blocks::VALVE_SHUT), true) => blocks::VALVE_OPEN,
                    (Some(&blocks::VALVE_OPEN), false) => blocks::VALVE_SHUT,
                    _ => continue,
                };
                thrown.push((n, new));
            }
        }
        // What people see turning.
        let mut turning: FxHashMap<IVec3, f32> = FxHashMap::default();
        for (i, n) in shafts.iter().enumerate() {
            let power = supply[i] + driven[i];
            if power > 0.0 {
                let speed = (0.08 + 0.05 * power).min(0.8);
                turning.extend(n.parts.iter().map(|p| (*p, (speed * 50.0).round() as f32 / 50.0)));
            }
        }
        if turning != self.sim.as_ref().unwrap().turning {
            self.broadcast(ServerMsg::Turning(turning.iter().map(|(p, v)| (*p, *v)).collect()));
        }
        let sim = self.sim.as_mut().unwrap();
        sim.turning = turning;
        sim.parts = parts;
        sim.lift_power = lift_power;
        sim.drain_power = if sim.free_power { 1.0 } else { drain_power };
        for (p, b) in lamps.into_iter().chain(thrown) {
            self.swap_part(p, b);
        }
    }

    /// Changes a part's state, whether or not its chunk is loaded.
    fn swap_part(&mut self, p: IVec3, b: BlockId) {
        self.sim.as_mut().unwrap().parts.insert(p, b);
        self.set_blocks(&[(p, b)]);
    }

    /// Parts whose chunks were away when their state changed catch up.
    pub(crate) fn refresh_parts(&mut self) {
        let Some(sim) = &self.sim else { return };
        let stale: Vec<(IVec3, BlockId)> = sim
            .parts
            .iter()
            .filter(|(p, b)| self.world.block(**p).is_some_and(|now| now != **b && now.family() == b.family()))
            .map(|(p, b)| (*p, *b))
            .collect();
        self.set_blocks(&stale);
        // The gates may have moved while nobody was there.
        let sim = self.sim.as_ref().unwrap();
        let open = sim.drain != Drain::Shut;
        let want = if open { blocks::AIR } else { blocks::DRAIN_GATE };
        let first = sim.gates.first().and_then(|g| self.world.block(*g));
        if first.is_some_and(|b| b != want) {
            let change: Vec<(IVec3, BlockId)> = sim.gates.iter().map(|g| (*g, want)).collect();
            self.set_blocks(&change);
        }
    }

    pub(crate) fn handle_use(&mut self, ci: usize, pos: IVec3) {
        if self.sim.is_none() || self.clients[ci].state.is_spectator() || !self.in_reach(ci, pos, crate::interact::REACH) {
            return;
        }
        match self.world.block(pos) {
            Some(blocks::CRANK) => {
                self.sim.as_mut().unwrap().cranks.insert(pos, CRANK_TICKS);
                self.reply(ci, ChatKind::Info, "The crank turns for a while");
            }
            Some(blocks::SWITCH_OFF) => self.swap_part(pos, blocks::SWITCH_ON),
            Some(blocks::SWITCH_ON) => self.swap_part(pos, blocks::SWITCH_OFF),
            Some(blocks::VALVE_SHUT) => self.swap_part(pos, blocks::VALVE_OPEN),
            Some(blocks::VALVE_OPEN) => self.swap_part(pos, blocks::VALVE_SHUT),
            Some(blocks::LIFT_CONTROL) => self.call_lift(ci, pos),
            Some(blocks::DRAIN_CONTROL) => self.work_drain(ci),
            _ => {}
        }
    }

    fn call_lift(&mut self, ci: usize, pos: IVec3) {
        let sim = self.sim.as_mut().unwrap();
        let motor = sim.winch_has_motor();
        let Some(s) = self.world.structures.get(&sim.lift.id).filter(|s| s.kind == Kind::Lift) else { return };
        // From a station it goes to the other; called from afar, it comes.
        let middle = (sim.lift.top + sim.lift.bottom) * 0.5;
        let here_is_top = pos.y as f64 > middle;
        let here = if here_is_top { sim.lift.top } else { sim.lift.bottom };
        sim.lift.up = if (s.pos.y - here).abs() < 1.0 { !here_is_top } else { here_is_top };
        let msg = if !motor {
            "The winch has no motor. It needs one beside it, with power"
        } else if sim.lift.up {
            "The lift is called up"
        } else {
            "The lift is called down"
        };
        self.reply(ci, ChatKind::Info, msg);
    }

    fn work_drain(&mut self, ci: usize) {
        let sim = self.sim.as_mut().unwrap();
        let msg = match sim.drain {
            Drain::Shut if sim.drain_power >= 1.0 => {
                sim.drain = Drain::Opening(0);
                self.broadcast_chat(ChatKind::Info, "The drain's gates grind open. The sea is rising: keep the power on".into());
                return;
            }
            Drain::Shut => format!(
                "The gates don't move. They need {:.0} power and get {:.1}",
                DRAIN_DEMAND,
                sim.drain_power * DRAIN_DEMAND
            ),
            Drain::Opening(_) => "The gates are opening. Keep the power on".into(),
            Drain::Tamed(level) => {
                let next = LEVELS.iter().position(|l| *l == level).map_or(0, |i| (i + 1) % LEVELS.len());
                sim.drain = Drain::Tamed(LEVELS[next]);
                format!("The sea will settle at {:+.0}", LEVELS[next])
            }
        };
        self.reply(ci, ChatKind::Info, msg);
    }

    /// The great work: the gates must keep their power through the flood.
    fn tick_drain(&mut self) {
        let sim = self.sim.as_mut().unwrap();
        let mut news = None;
        if let Drain::Opening(t) = sim.drain {
            // A few seconds' grace while the machines notice the load.
            if t > 5 * TICK_RATE && sim.drain_power < 0.95 {
                sim.drain = Drain::Shut;
                news = Some("The power failed and the drain's gates fell shut");
            } else if t + 1 >= FLOOD_END {
                sim.drain = Drain::Tamed(LEVELS[1]);
                sim.free_power = false;
                news = Some("The sea is tamed. The drain's control now sets its level");
            } else {
                sim.drain = Drain::Opening(t + 1);
                if t + 1 == FLOOD_CLIMB + FLOOD_STAND {
                    news = Some("The flood has peaked. The sea is going down the drain");
                }
            }
        }
        let open = sim.drain != Drain::Shut;
        if open != sim.gates_open {
            sim.gates_open = open;
            self.refresh_parts();
            let state = self.world.sea.state;
            self.broadcast(ServerMsg::Sea(state));
        }
        if let Some(n) = news {
            self.broadcast_chat(ChatKind::Info, n.into());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touching_parts_join_and_switches_part_them() {
        let mut parts = FxHashMap::default();
        for x in 0..5 {
            parts.insert(IVec3::new(x, 0, 0), blocks::WIRE);
        }
        parts.insert(IVec3::new(2, 0, 0), blocks::SWITCH_OFF);
        assert_eq!(networks(&parts, BlockId::conducts).0.len(), 2);
        parts.insert(IVec3::new(2, 0, 0), blocks::SWITCH_ON);
        assert_eq!(networks(&parts, BlockId::conducts).0.len(), 1);
        // Wires don't turn.
        assert!(networks(&parts, BlockId::turns).0.is_empty());
    }
}
