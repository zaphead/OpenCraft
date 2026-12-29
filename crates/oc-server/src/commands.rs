//! Chat and command execution. The grammar lives in
//! `oc_protocol::commands` so clients complete exactly what parses here.

use glam::{DVec3, IVec3};
use oc_protocol::commands::{self, Parsed};
use oc_core::GameMode;
use oc_protocol::{ChatKind, ServerMsg};

use crate::{DAY_LENGTH_TICKS, Server, TICK_RATE};

/// Largest box `/fill` will touch in one go.
const FILL_LIMIT: i64 = 32_768;
const MAX_CHAT_LEN: usize = 256;

impl Server {
    pub(crate) fn handle_chat(&mut self, ci: usize, text: String) {
        let text: String = text.chars().filter(|c| !c.is_control()).take(MAX_CHAT_LEN).collect();
        let text = text.trim();
        if text.is_empty() {
            return;
        }
        let line = format!("<{}> {}", self.clients[ci].name, text);
        tracing::info!("{line}");
        self.broadcast_chat(ChatKind::Chat, line);
    }

    pub(crate) fn handle_command(&mut self, ci: usize, line: String) {
        let line: String = line.chars().filter(|c| !c.is_control()).take(MAX_CHAT_LEN).collect();
        let line = line.trim().trim_start_matches('/');
        tracing::info!(player = %self.clients[ci].name, "/{line}");
        let result = commands::parse(line).and_then(|p| self.execute(ci, &p));
        match result {
            Ok(Some(msg)) => self.reply(ci, ChatKind::Info, msg),
            Ok(None) => {}
            Err(e) => self.reply(ci, ChatKind::Error, e),
        }
    }

    fn execute(&mut self, ci: usize, p: &Parsed) -> Result<Option<String>, String> {
        let origin = self.clients[ci].state.pos.to_array();
        match p.command {
            "help" => {
                let lines: Vec<String> = match p.text("command") {
                    Some(name) => {
                        let def = commands::find(name).ok_or_else(|| format!("unknown command '{name}'"))?;
                        std::iter::once(def.help.to_string()).chain(commands::usage_lines(def)).collect()
                    }
                    None => commands::commands().iter().map(|c| format!("/{:<10} {}", c.name, c.help)).collect(),
                };
                for l in lines {
                    self.reply(ci, ChatKind::Info, l);
                }
                Ok(None)
            }
            "tp" => {
                let dest = match p.text("player") {
                    Some(name) => {
                        let other = self
                            .clients
                            .iter()
                            .find(|c| c.name.eq_ignore_ascii_case(name))
                            .ok_or_else(|| format!("no player named '{name}'"))?;
                        other.state.pos
                    }
                    None => DVec3::from_array(p.position(["x", "y", "z"], origin).ok_or("bad position")?),
                };
                self.teleport(ci, dest);
                Ok(Some(format!("Teleported to {:.1}, {:.1}, {:.1}", dest.x, dest.y, dest.z)))
            }
            "spawn" => {
                let s = DVec3::from_array(self.meta.spawn);
                self.teleport(ci, s);
                Ok(Some("Teleported to spawn".into()))
            }
            "setspawn" => {
                let pos = self.clients[ci].state.pos;
                self.meta.spawn = pos.to_array();
                self.storage.save_level(&self.meta);
                Ok(Some(format!("World spawn set to {:.1}, {:.1}, {:.1}", pos.x, pos.y, pos.z)))
            }
            "time" => {
                let day_start = self.meta.time_ticks - self.meta.time_ticks % DAY_LENGTH_TICKS;
                let msg = if p.is(&["query"]) {
                    return Ok(Some(format!(
                        "Day {}, time {} / {}",
                        self.meta.time_ticks / DAY_LENGTH_TICKS + 1,
                        self.meta.time_ticks % DAY_LENGTH_TICKS,
                        DAY_LENGTH_TICKS
                    )));
                } else if p.is(&["add"]) {
                    let t = p.int("ticks").unwrap_or(0) as u64;
                    self.meta.time_ticks += t;
                    format!("Added {t} ticks")
                } else {
                    // 0 is sunrise, a quarter day is noon.
                    let target = match p.literals.get(1).copied() {
                        Some("day") => DAY_LENGTH_TICKS / 24,
                        Some("noon") => DAY_LENGTH_TICKS / 4,
                        Some("sunset") => DAY_LENGTH_TICKS / 2,
                        Some("night") => DAY_LENGTH_TICKS * 7 / 12,
                        Some("midnight") => DAY_LENGTH_TICKS * 3 / 4,
                        _ => p.int("ticks").unwrap_or(0) as u64 % DAY_LENGTH_TICKS,
                    };
                    self.meta.time_ticks = day_start + target;
                    format!("Time set to {target}")
                };
                let time = self.time();
                for c in &mut self.clients {
                    c.send(ServerMsg::Time(time));
                }
                Ok(Some(msg))
            }
            "gamemode" => {
                let mode = match p.literals.first().copied() {
                    Some("survival") => GameMode::Survival,
                    Some("creative") => GameMode::Creative,
                    _ => GameMode::Spectator,
                };
                self.set_mode(ci, mode);
                Ok(Some(format!("Game mode: {}", mode.name())))
            }
            "spectator" => {
                let c = &self.clients[ci];
                let mode =
                    if c.state.mode == GameMode::Spectator { c.mode_before_spectator } else { GameMode::Spectator };
                self.set_mode(ci, mode);
                Ok(Some(format!("Game mode: {}", mode.name())))
            }
            "give" => {
                let item = p.item("item").ok_or("bad item")?;
                let count = p.int("count").unwrap_or(1) as u32;
                let n = self.give(ci, item, count);
                Ok(Some(format!("Gave {n} {}", item.def().display)))
            }
            "clear" => {
                let c = &mut self.clients[ci];
                let n: u32 = c.inv.slots.iter().flatten().map(|s| s.count as u32).sum();
                c.inv.slots.iter_mut().for_each(|s| *s = None);
                c.inv.cursor = None;
                c.inv_dirty = true;
                Ok(Some(format!("Removed {n} items")))
            }
            "setblock" => {
                let pos = p.block_pos(["x", "y", "z"], origin).ok_or("bad position")?;
                let block = p.block("block").ok_or("bad block")?;
                if self.set_blocks(&[(pos, block)]) == 1 {
                    if !block.is_opaque() {
                        self.pop_unsupported(pos, false);
                    }
                    Ok(Some(format!("Set {} at {} {} {}", block.def().name, pos.x, pos.y, pos.z)))
                } else {
                    Err("that position isn't loaded".into())
                }
            }
            "fill" => {
                let a = p.block_pos(["x1", "y1", "z1"], origin).ok_or("bad position")?;
                let b = p.block_pos(["x2", "y2", "z2"], origin).ok_or("bad position")?;
                let block = p.block("block").ok_or("bad block")?;
                let (lo, hi) = (a.min(b), a.max(b));
                let size = (hi - lo + IVec3::ONE).as_i64vec3();
                let volume = size.x * size.y * size.z;
                if volume > FILL_LIMIT {
                    return Err(format!("{volume} blocks is too many (limit {FILL_LIMIT})"));
                }
                let mut changes = Vec::with_capacity(volume as usize);
                for y in lo.y..=hi.y {
                    for z in lo.z..=hi.z {
                        for x in lo.x..=hi.x {
                            changes.push((IVec3::new(x, y, z), block));
                        }
                    }
                }
                let n = self.set_blocks(&changes);
                if n == 0 {
                    return Err("that area isn't loaded".into());
                }
                // Torches on the faces of what was cleared fall, as they would
                // if the blocks were broken by hand (in or next to the area).
                if !block.is_opaque() {
                    for &(pos, _) in &changes {
                        self.pop_unsupported(pos, false);
                    }
                }
                Ok(Some(format!("Filled {n} blocks with {}", block.def().name)))
            }
            "sea" => {
                use crate::sim::Drain;
                let level = self.world.sea.state.level;
                if p.literals.first() == Some(&"raft") && self.sim.is_some() {
                    // Five by five planks, a few blocks off.
                    let at = DVec3::new(origin[0].floor() + 3.0, level, origin[2].floor() - 2.0);
                    let mut s = oc_core::structure::Structure::new(oc_core::structure::Kind::Raft, at);
                    s.blocks.extend((0..25).map(|i| (IVec3::new(i % 5, 0, i / 5), oc_core::blocks::PLANKS)));
                    self.add_structure(s);
                    return Ok(Some("A raft drifts up beside you".into()));
                }
                let Some(sim) = self.sim.as_mut() else { return Err("this world has no sea".into()) };
                let msg = match p.literals.first().copied() {
                    Some("storm") => {
                        sim.held = None;
                        // Well under way, so there's no long wait for it.
                        let under_way = crate::waters::RISE as u64 * 3 / 4;
                        sim.clock += under_way;
                        sim.storm_at = sim.clock - under_way;
                        "A storm is rising".to_string()
                    }
                    Some("calm") => {
                        sim.held = None;
                        sim.drain = Drain::Shut;
                        sim.storm_at = sim.clock + crate::sim::FIRST_STORM;
                        "The sea settles".into()
                    }
                    Some("flood") => {
                        sim.held = None;
                        sim.drain = Drain::Opening(0);
                        sim.free_power = true;
                        sim.drain_power = 1.0;
                        "The drain's gates open".into()
                    }
                    Some("tame") => {
                        sim.held = None;
                        sim.drain = Drain::Tamed(-3.0);
                        "The sea is tamed".into()
                    }
                    Some("level") => {
                        let h = p.int("height").unwrap_or(0) as f64;
                        sim.held = Some(h);
                        self.world.sea.state.level = h;
                        format!("The sea is held at {h:+.0}")
                    }
                    _ => {
                        let storm = (sim.storm_at as i64 - sim.clock as i64) / TICK_RATE as i64;
                        let power = sim.drain_power * crate::machines::DRAIN_DEMAND;
                        return Ok(Some(format!(
                            "Sea at {level:+.1}, next storm in {storm}s, {} dry spaces, {} structures, {} machine parts, drain {:?} with {power:.0} power",
                            self.world.sea.pockets.len(),
                            self.world.structures.len(),
                            sim.parts.len(),
                            sim.drain
                        )));
                    }
                };
                Ok(Some(msg))
            }
            "goto" => {
                let generator = self.world.generator();
                let Some(places) = generator.places() else { return Err("this world has only one place".into()) };
                let l = &places.layout;
                let beside = |c: IVec3, y: i32, dx: i32| DVec3::new((c.x + dx) as f64 + 0.5, y as f64, c.z as f64 + 0.5);
                let place = p.literals.first().copied().unwrap_or("meadow");
                let dest = match place {
                    "tower" => beside(l.tower, oc_worldgen::places::TOWER_ROOF + 1, -4),
                    "falls" => beside(l.falls, 12, 30),
                    "drain" => beside(l.drain, 21, oc_worldgen::places::DRAIN_RADIUS as i32 + 3),
                    "mill" => beside(l.mill, l.mill.y + 14, 6),
                    "dam" => beside(l.dam, l.dam.y + 8, 0),
                    "lighthouse" => beside(l.lighthouse, l.lighthouse.y + 19, 1),
                    "lift" => beside(l.tower, l.shaft_top + 2, 6),
                    _ => DVec3::from_array(self.meta.spawn),
                };
                self.teleport(ci, dest);
                Ok(Some(format!("Teleported to the {place}")))
            }
            "seed" => Ok(Some(format!("Seed: {}", self.meta.seed))),
            "say" => {
                let msg = p.text("message").unwrap_or_default();
                let line = format!("[{}] {}", self.clients[ci].name, msg);
                self.broadcast_chat(ChatKind::Info, line);
                Ok(None)
            }
            "list" => {
                let names: Vec<&str> = self.clients.iter().map(|c| c.name.as_str()).collect();
                Ok(Some(format!("{} online: {}", names.len(), names.join(", "))))
            }
            "save" => {
                self.save(true);
                Ok(Some("World saved".into()))
            }
            other => Err(format!("'{other}' is not implemented")),
        }
    }
}
