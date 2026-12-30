//! Chat and command execution. The grammar lives in
//! `oc_protocol::commands` so clients complete exactly what parses here.

use std::sync::Arc;

use glam::{DVec2, DVec3, IVec3};
use oc_protocol::commands::{self, Parsed};
use oc_core::GameMode;
use oc_core::entity::Animal;
use oc_protocol::{ChatKind, ServerMsg, Weather};
use oc_worldgen::biome::Kind;
use oc_worldgen::islands::Isle;

use crate::{DAY_LENGTH_TICKS, Server};

/// Largest box `/fill` will touch in one go.
const FILL_LIMIT: i64 = 32_768;
const MAX_CHAT_LEN: usize = 256;

impl Server {
    /// Somewhere to stand at a place `/goto` knows.
    fn place_named(&self, ci: usize, place: &str) -> Option<DVec3> {
        let generator = self.world.generator();
        let islands = generator.islands();
        let l = &self.world.land.places;
        let beside = |c: IVec3, y: i32, dx: i32| DVec3::new((c.x + dx) as f64 + 0.5, (c.y + y) as f64, c.z as f64 + 0.5);
        let me = self.clients[ci].state.pos;
        let here = DVec2::new(me.x, me.z);
        let top = |i: &oc_worldgen::islands::Isle, x: f64, z: f64| {
            islands.outline(i, x, z).map(|(y, ..)| DVec3::new(x.floor() + 0.5, y as f64 + 2.0, z.floor() + 0.5))
        };
        // Older islands aren't the generator's any more, but their heights
        // are written down.
        struct Great {
            middle: DVec2,
            radius: f64,
            home: bool,
            kind: Option<Kind>,
            isle: Option<Arc<Isle>>,
        }
        let great = |range: f64| -> Vec<Great> {
            let new = islands.isles_in(here - range, here + range).into_iter().filter(|i| i.great);
            let new = new.map(|i| Great { middle: i.center, radius: i.radius, home: i.home, kind: Some(i.kind), isle: Some(i) });
            let old = self.world.land.old_isles().filter(|i| i.great && i.center.distance(here) < range);
            let old = old.map(|i| Great { middle: i.center, radius: i.radius, home: i.center == DVec2::ZERO, kind: Kind::named(&i.kind), isle: None });
            new.chain(old).collect()
        };
        let stand = |i: &Great| {
            (0..40).find_map(|n| {
                let (x, z) = (i.middle.x + n as f64 * 3.0, i.middle.y);
                match &i.isle {
                    Some(isle) => top(isle, x, z),
                    None => self.world.saved_top(x.floor() as i32, z.floor() as i32).map(|y| DVec3::new(x.floor() + 0.5, y as f64 + 2.0, z.floor() + 0.5)),
                }
            })
        };
        let nearest = |list: Vec<Great>, fits: &dyn Fn(&Great) -> bool| {
            list.into_iter().filter(|i| fits(i)).min_by(|a, b| a.middle.distance(here).total_cmp(&b.middle.distance(here)))
        };
        match place {
            "home" => Some(DVec3::from_array(self.meta.spawn)),
            "mill" => Some(beside(l.mill, 14, 6)),
            "lighthouse" => Some(beside(l.lighthouse, 19, 1)),
            "orchard" => Some(beside(l.orchard, 2, 0)),
            "falls" => Some(l.falls + DVec3::Y * 3.0),
            // The nearest big one that you aren't on.
            "island" => stand(&nearest(great(1500.0), &|i| i.middle.distance(here) > i.radius * 1.2)?),
            // The nearest great island of one kind.
            kind if Kind::ALL.iter().any(|k| k.word() == kind) => {
                stand(&nearest(great(2600.0), &|i| !i.home && i.kind.is_some_and(|k| k.word() == kind))?)
            }
            "stony" => Some(DVec3::new(me.x, islands.stony_height(me.x as i32, me.z as i32) as f64 + 2.0, me.z)),
            _ => None,
        }
    }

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
                    self.world.claim(pos);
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
                changes.iter().for_each(|(p, _)| self.world.claim(*p));
                // Torches on the faces of what was cleared fall, as they would
                // if the blocks were broken by hand (in or next to the area).
                if !block.is_opaque() {
                    for &(pos, _) in &changes {
                        self.pop_unsupported(pos, false);
                    }
                }
                Ok(Some(format!("Filled {n} blocks with {}", block.def().name)))
            }
            "weather" => {
                let t = self.meta.time_ticks;
                let kind = p.literals.first().copied().unwrap_or("clear");
                match kind {
                    "rain" => self.sim.sky.force(t, Weather { rain: 0.6, wind: 0.3 }),
                    "storm" => self.sim.sky.force(t, Weather { rain: 1.0, wind: 1.0 }),
                    _ => self.sim.sky.clear(t),
                }
                Ok(Some(match kind {
                    "rain" => "It starts to rain".into(),
                    "storm" => "A storm blows up".into(),
                    _ => "The sky clears".to_string(),
                }))
            }
            "summon" => {
                let kind = Animal::ALL.into_iter().find(|a| p.literals.first() == Some(&a.name())).ok_or("no such animal")?;
                let c = &self.clients[ci];
                let (s, z) = (c.yaw as f64).sin_cos();
                self.add_animal(kind, c.state.pos + DVec3::new(-s * 3.0, 0.5, -z * 3.0), false);
                Ok(Some(format!("Here is a {}", kind.name())))
            }
            "goto" => {
                let place = p.literals.first().copied().unwrap_or("home");
                let dest = self.place_named(ci, place).ok_or("there's nothing like that nearby")?;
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
