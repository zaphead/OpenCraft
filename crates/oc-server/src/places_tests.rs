//! The two places, played through a server ticked by hand.

use std::time::Duration;

use glam::{DVec3, IVec3};
use oc_core::physics::{InputCmd, buttons};
use oc_core::structure::Kind;
use oc_core::world::BlockAccess;
use oc_core::{BlockId, GameMode, InvAction, ItemId, ItemStack, SlotRef, ViewDistance, Window, blocks::*};
use oc_protocol::{ClientEndpoint, ClientMsg, Connection, EntityKind, PROTOCOL_VERSION, ServerMsg, local_pair};

use crate::sim::Drain;
use crate::{Server, ServerConfig, WorldKind};

struct Game {
    s: Server,
    c: ClientEndpoint,
    seq: u32,
    _dir: Option<tempfile::TempDir>,
}

fn server(dir: &std::path::Path) -> Server {
    let config = ServerConfig {
        world_dir: dir.to_path_buf(),
        seed: Some(7),
        worker_threads: 4,
        autosave_interval: Duration::from_secs(3600),
        game_mode: GameMode::Survival,
        kind: WorldKind::TwoPlaces,
    };
    crate::open(config, crossbeam_channel::unbounded().1).unwrap()
}

impl Game {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let s = server(dir.path());
        Self::join(s, Some(dir))
    }

    fn join(mut s: Server, dir: Option<tempfile::TempDir>) -> Self {
        let (c, end) = local_pair();
        s.handshaking.push((end, std::time::Instant::now()));
        c.send(ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: "t".into(), view: ViewDistance { horizontal: 2, vertical: 2 } });
        let mut g = Self { s, c, seq: 0, _dir: dir };
        g.tick(1);
        assert_eq!(g.s.clients.len(), 1);
        g
    }

    fn tick(&mut self, n: usize) -> Vec<ServerMsg> {
        let mut out = Vec::new();
        for _ in 0..n {
            self.s.tick_once();
            while let Ok(Some(m)) = self.c.try_recv() {
                out.push(m);
            }
        }
        out
    }

    /// Moves the player and waits for the land around them.
    fn go(&mut self, p: DVec3) {
        self.s.teleport(0, p);
        let near = self.s.clients[0].chunk_center();
        for _ in 0..3000 {
            self.s.tick_once();
            let all = (-1..=1).all(|x| (-1..=1).all(|y| (-1..=1).all(|z| self.s.world.is_ready(near.offset(IVec3::new(x, y, z))))));
            if all {
                self.tick(1);
                return;
            }
            std::thread::sleep(Duration::from_millis(2));
        }
        panic!("land around {p} never loaded");
    }

    fn mode(&mut self, m: GameMode) {
        self.s.set_mode(0, m);
    }

    /// Places blocks the way a player's own would count.
    fn build(&mut self, cells: impl IntoIterator<Item = (IVec3, BlockId)>) {
        let list: Vec<_> = cells.into_iter().collect();
        self.s.set_blocks(&list);
        for (p, b) in list {
            if crate::works::needs_support(b) {
                self.s.sim.as_mut().unwrap().built.insert(p);
            }
        }
    }

    fn sea(&mut self, level: f64) {
        self.s.sim.as_mut().unwrap().held = Some(level);
        self.s.world.sea.state.level = level;
    }

    fn tower(&self) -> IVec3 {
        self.s.world.generator().places().unwrap().layout.tower
    }

    /// A flat rise in the seabed near the tower, for building on: its floor.
    /// It stands above the ground round it, so no water is caught there.
    fn seabed(&mut self) -> IVec3 {
        let t = self.tower();
        for i in 0..24 {
            let (a, r) = (i as f64 * 0.8, 28.0 + i as f64);
            let c = t + IVec3::new((a.cos() * r) as i32, 0, (a.sin() * r) as i32);
            self.go(DVec3::new(c.x as f64 + 0.5, 30.0, c.z as f64 + 0.5));
            let top = |x: i32, z: i32| (-40..30).rev().find(|y| self.block(IVec3::new(x, *y, z)).def().solid).unwrap_or(-40);
            let highest = (-9..=16).flat_map(|z| (-9..=9).map(move |x| (x, z))).map(|(x, z)| top(c.x + x, c.z + z)).max().unwrap();
            let floor = -7;
            if highest > floor {
                continue;
            }
            let c = c.with_y(floor);
            let area = (-7..=14).flat_map(|z| (-7..=7).flat_map(move |x| (-14..=16).map(move |y| IVec3::new(c.x + x, floor + y, c.z + z))));
            self.s.set_blocks(&area.map(|p| (p, if p.y <= floor { SHELL_ROCK } else { AIR })).collect::<Vec<_>>());
            self.tick(2);
            return c;
        }
        panic!("no open seabed near the tower");
    }

    fn block(&self, p: IVec3) -> BlockId {
        self.s.world.block(p).unwrap()
    }

    fn wet(&self, p: IVec3) -> bool {
        self.s.world.water_top(p) > p.y as f64 + 0.01
    }
}

/// Walls and floor of a square room, `r` out from `c`, up to `top`.
fn tub(c: IVec3, r: i32, top: i32, b: BlockId) -> Vec<(IVec3, BlockId)> {
    let mut v = Vec::new();
    for y in c.y..=top {
        for z in -r..=r {
            for x in -r..=r {
                let wall = x.abs() == r || z.abs() == r || y == c.y;
                v.push((IVec3::new(c.x + x, y, c.z + z), if wall { b } else { AIR }));
            }
        }
    }
    v
}

#[test]
fn walls_keep_the_sea_out_until_breached_and_pumps_dry_the_room() {
    let mut g = Game::new();
    g.mode(GameMode::Spectator);
    let floor = g.seabed();
    g.sea(0.0);
    g.build(tub(floor, 4, 3, SEALED_BRICKS));
    g.tick(3);
    let inside = floor + IVec3::Y;
    let id = g.s.world.sea.owner[&inside];
    assert!(g.wet(inside), "it closes with the water still in it");
    assert!(g.s.world.sea.pockets[&id].lip >= 3);

    // A pump: blades in the room, a pipe through the wall, and a crank.
    let row = |x: i32| inside + IVec3::X * x;
    g.build([(row(2), BLADES), (row(3), PIPE), (row(4), PIPE), (row(2) + IVec3::Y, CRANK)]);
    let mut outside = row(5);
    while !g.s.is_open(outside) {
        g.build([(outside, AIR)]);
        outside.y += 1;
    }
    g.tick(20);
    let before = g.s.world.sea.pockets.values().map(|k| k.volume()).fold(0.0, f64::max);
    g.s.sim.as_mut().unwrap().cranks.insert(row(2) + IVec3::Y, 100_000);
    g.tick(20 * 100);
    let id = g.s.world.sea.owner[&inside];
    let after = g.s.world.sea.pockets[&id].volume();
    assert!(before > 100.0 && after < 1.0, "pumped {before} down to {after}");
    assert!(!g.wet(inside));

    // Knock a hole in the wall: water pours in, but not at once.
    g.s.sim.as_mut().unwrap().cranks.clear();
    let hole = floor + IVec3::new(-4, 2, 0);
    g.build([(hole, AIR)]);
    g.tick(10);
    let id = g.s.world.sea.owner[&inside];
    let early = g.s.world.sea.pockets[&id].level;
    assert!(early < -1.0, "filled in half a second: {early}");
    // Stopped in time, it stays.
    g.build([(hole, SEALED_BRICKS)]);
    g.tick(3);
    let id = g.s.world.sea.owner[&inside];
    let held = g.s.world.sea.pockets[&id].volume();
    g.tick(100);
    assert!((g.s.world.sea.pockets[&id].volume() - held).abs() < 1.0);
    // Left open, it fills.
    g.build([(hole, AIR)]);
    g.tick(20 * 40);
    assert!(g.wet(inside + IVec3::Y));
}

#[test]
fn high_water_pours_over_low_walls_and_stays() {
    let mut g = Game::new();
    g.mode(GameMode::Spectator);
    let floor = g.seabed();
    g.sea(floor.y as f64 - 1.0);
    g.build(tub(floor, 3, floor.y + 4, SEALED_BRICKS));
    g.tick(3);
    let inside = floor + IVec3::Y;
    assert!(!g.wet(inside));
    g.sea(floor.y as f64 + 4.0);
    g.tick(20);
    assert!(!g.wet(inside), "below the top of the wall it's dry");
    g.sea(floor.y as f64 + 6.0);
    g.tick(100);
    assert!(g.wet(inside));
    g.sea(floor.y as f64);
    g.tick(20);
    assert!(g.wet(inside), "a tub holds what got in");
}

#[test]
fn weak_walls_burst_under_deep_water() {
    let mut g = Game::new();
    g.mode(GameMode::Spectator);
    let floor = g.seabed();
    g.sea(floor.y as f64 - 1.0);
    // Driftwood holds back four blocks of water; bricks ten.
    g.build(tub(floor, 3, floor.y + 9, DRIFTWOOD));
    g.build(tub(floor + IVec3::Z * 9, 3, floor.y + 9, BRICKS));
    g.tick(3);
    g.sea(floor.y as f64 + 8.0);
    let msgs = g.tick(20 * 7);
    assert!(msgs.iter().any(|m| matches!(m, ServerMsg::Creak(_))), "it creaks first");
    let count = |g: &Game, b: BlockId| tub(floor, 3, floor.y + 9, b).iter().filter(|(p, _)| g.block(*p) == b).count();
    let whole = tub(floor, 3, floor.y + 9, BRICKS).iter().filter(|(_, b)| *b == BRICKS).count();
    assert!(count(&g, DRIFTWOOD) < whole, "driftwood should have burst");
    let bricks = tub(floor + IVec3::Z * 9, 3, floor.y + 9, BRICKS);
    assert!(bricks.iter().filter(|(_, b)| *b == BRICKS).all(|(p, _)| g.block(*p) == BRICKS));
}

#[test]
fn the_tower_floods_with_the_tide_until_its_pipe_is_mended() {
    let mut g = Game::new();
    g.mode(GameMode::Spectator);
    let t = g.tower();
    g.go(DVec3::new(t.x as f64 + 0.5, 22.0, t.z as f64 + 0.5));
    let room = t + IVec3::new(-2, -8, 0);
    assert!(g.wet(room));
    g.sea(3.0);
    g.tick(20 * 60);
    let level = |g: &Game| g.s.world.sea.surface(room);
    assert!((level(&g) - 3.0).abs() < 0.3, "the broken pipe lets the tide in: {}", level(&g));
    g.build([(t + IVec3::new(2, -8, 0), PIPE)]);
    g.s.sim.as_mut().unwrap().cranks.insert(t + IVec3::new(0, -7, 0), 1_000_000);
    g.tick(20 * 300);
    assert!(!g.wet(room), "still at {}", level(&g));
    // It stays dry when the crank stops.
    g.s.sim.as_mut().unwrap().cranks.clear();
    g.tick(20 * 30);
    assert!(!g.wet(room));
}

#[test]
fn rafts_ride_the_water_and_carry_people() {
    let mut g = Game::new();
    let floor = g.seabed();
    g.sea(floor.y as f64 + 4.0);
    g.mode(GameMode::Creative);
    // Set down on open water, planks become a raft; more can be added.
    let at = floor + IVec3::Y * 4;
    let item = ItemId::for_block(PLANKS).unwrap();
    g.s.clients[0].inv.slots[0] = Some(ItemStack::new(item, 64));
    g.go(at.as_dvec3() + DVec3::new(0.5, 3.0, 0.5));
    g.s.handle_place(0, 1, at - IVec3::Y, PLANKS);
    let (&id, _) = g.s.world.structures.iter().find(|(_, s)| s.kind == Kind::Raft).expect("a raft");
    for (i, c) in [IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z].into_iter().enumerate() {
        g.s.handle_place_on(0, 2 + i as u32, id, c, PLANKS);
    }
    assert_eq!(g.s.world.structures[&id].blocks.len(), 5);
    g.tick(60);
    let y = g.s.world.structures[&id].pos.y;
    assert!((y - (floor.y as f64 + 4.0 - 0.6)).abs() < 0.05, "floats at {y}");
    // Stand on it while the sea rises.
    g.s.teleport(0, DVec3::new(at.x as f64 + 0.5, y + 1.3, at.z as f64 + 0.5));
    g.mode(GameMode::Survival);
    g.s.sim.as_mut().unwrap().held = Some(floor.y as f64 + 8.0);
    for i in 0..(20 * 30) {
        for k in 0..3 {
            g.c.send(ClientMsg::Input(InputCmd { seq: i * 3 + k + 1, ..Default::default() }));
        }
        g.tick(1);
    }
    let raft = g.s.world.structures[&id].pos.y;
    let me = g.s.clients[0].state;
    assert!(raft > y + 3.5, "raft rose only to {raft}");
    assert!((me.pos.y - (raft + 1.0)).abs() < 0.1, "rider at {}, deck at {}", me.pos.y, raft + 1.0);
    // Breaking the middle leaves four rafts.
    g.mode(GameMode::Creative);
    g.s.handle_break_on(0, 99, id, IVec3::ZERO);
    assert_eq!(g.s.world.structures.values().filter(|s| s.kind == Kind::Raft).count(), 4);
}

#[test]
fn buildings_fall_when_their_support_goes_and_dirt_slides() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let p = g.s.clients[0].state.pos.floor().as_ivec3();
    g.go(p.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
    // A post with an arm, on flat ground put there for it.
    let base = p + IVec3::new(4, 10, 0);
    let mut pad = Vec::new();
    for z in -6..=6 {
        for x in -6..=6 {
            pad.push((base + IVec3::new(x, 0, z), STONE));
            for y in 1..9 {
                pad.push((base + IVec3::new(x, y, z), AIR));
            }
        }
    }
    g.s.set_blocks(&pad);
    g.tick(2);
    let post: Vec<_> = (1..=3).map(|y| (base + IVec3::Y * y, PLANKS)).collect();
    let arm: Vec<_> = (1..=4).map(|x| (base + IVec3::new(x, 3, 0), PLANKS)).collect();
    g.build(post);
    g.build(arm.clone());
    g.tick(60);
    assert!(arm.iter().all(|(p, _)| g.block(*p) == PLANKS));
    // One block too far goes, and only that one.
    g.build([(base + IVec3::new(5, 3, 0), PLANKS)]);
    g.tick(60);
    assert_eq!(g.block(base + IVec3::new(5, 3, 0)), AIR);
    assert_eq!(g.block(arm[3].0), PLANKS);
    g.build([(base + IVec3::Y, AIR)]);
    let msgs = g.tick(60);
    assert!(msgs.iter().any(|m| matches!(m, ServerMsg::Creak(_))));
    assert!(arm.iter().all(|(p, _)| g.block(*p) == AIR), "nothing holds the arm up");

    // Dirt stands three high; the fourth slides. Sand won't stand two.
    let side = base + IVec3::new(-4, 0, -4);
    g.s.set_blocks(&(1..=4).map(|y| (side + IVec3::Y * y, DIRT)).collect::<Vec<_>>());
    g.tick(5);
    assert_eq!((g.block(side + IVec3::Y * 3), g.block(side + IVec3::Y * 4)), (DIRT, AIR));
    let side = base + IVec3::new(-4, 0, 4);
    g.s.set_blocks(&[(side + IVec3::Y, SAND), (side + IVec3::Y * 2, SAND)]);
    g.tick(5);
    assert_eq!((g.block(side + IVec3::Y), g.block(side + IVec3::Y * 2)), (SAND, AIR));
}

#[test]
fn a_wheel_lights_lamps_and_the_lift_runs() {
    let mut g = Game::new();
    g.mode(GameMode::Spectator);
    // The old dam's lamps light once a generator stands in the gap.
    let l = g.s.world.generator().places().unwrap().layout.clone();
    g.go(l.dam.as_dvec3() + DVec3::new(0.5, 7.0, 0.5));
    let lit = |g: &Game| g.s.sim.as_ref().unwrap().parts.values().filter(|b| **b == ELECTRIC_LAMP_LIT).count();
    g.tick(20);
    assert_eq!(lit(&g), 0);
    g.build([(l.dam + IVec3::Y, MOTOR_GENERATOR)]);
    g.tick(30);
    assert_eq!(lit(&g), 2);

    // The lift: a motor by the winch, and power to it.
    let t = l.tower;
    g.go(DVec3::new(t.x as f64 + 0.5, 24.0, t.z as f64 + 0.5));
    let winch = t + IVec3::new(3, 19, 0);
    assert_eq!(g.block(winch), WINCH);
    let at = |g: &Game| g.s.world.structures[&g.s.sim.as_ref().unwrap().lift.id].pos.y;
    let start = at(&g);
    g.build([(winch + IVec3::X, MOTOR_GENERATOR)]);
    g.s.sim.as_mut().unwrap().lift.up = true;
    g.tick(60);
    assert_eq!(at(&g), start, "no power, no lift");
    // Cranks on a generator of their own will do for a test.
    let gen0 = winch + IVec3::new(1, 2, 0);
    let mut kit = vec![(winch + IVec3::new(1, 1, 0), WIRE), (gen0, MOTOR_GENERATOR), (gen0 + IVec3::Y, SHAFT)];
    let cranks: Vec<IVec3> = (0..5).map(|i| gen0 + IVec3::Y * (2 + i)).collect();
    kit.extend(cranks.iter().map(|c| (*c, CRANK)));
    g.s.set_blocks(&kit);
    for c in cranks {
        g.s.sim.as_mut().unwrap().cranks.insert(c, 1_000_000);
    }
    g.tick(20 * 280);
    let top = g.s.sim.as_ref().unwrap().lift.top;
    assert!((at(&g) - top).abs() < 0.05, "lift stopped at {} of {top}", at(&g));
}

#[test]
fn storms_come_with_warning_and_the_drain_tames_the_sea() {
    let mut g = Game::new();
    g.mode(GameMode::Spectator);
    let floor = g.seabed();
    g.go(floor.as_dvec3() + DVec3::Y * 40.0);
    let sim = g.s.sim.as_mut().unwrap();
    sim.clock = 0;
    sim.storm_at = 1200;
    let (mut warned, mut high) = (false, f64::MIN);
    for _ in 0..9000 {
        g.tick(1);
        let s = g.s.world.sea.state;
        warned |= s.warning > 0.2 && s.storm < 0.01;
        high = high.max(s.level);
    }
    assert!(warned && (7.0..10.0).contains(&high), "peak {high}");

    g.s.sim.as_mut().unwrap().storm_at = u64::MAX / 4;
    // Without power the gates drop again.
    g.s.sim.as_mut().unwrap().drain = Drain::Opening(0);
    g.tick(300);
    assert_eq!(g.s.sim.as_ref().unwrap().drain, Drain::Shut);
    g.s.sim.as_mut().unwrap().free_power = true;
    g.s.sim.as_mut().unwrap().drain = Drain::Opening(0);
    let mut high = f64::MIN;
    g.tick(20);
    for _ in 0..12_000 {
        g.tick(1);
        high = high.max(g.s.world.sea.state.level);
    }
    assert!((13.0..17.5).contains(&high), "flood peaked at {high}");
    assert!(g.s.sim.as_ref().unwrap().tamed());
    assert!(g.s.world.sea.state.level < -2.0, "{}", g.s.world.sea.state.level);
}

#[test]
fn the_sea_waits_while_nobody_is_there() {
    let mut g = Game::new();
    let c = g.s.sim.as_ref().unwrap().clock;
    g.tick(50);
    assert_eq!(g.s.sim.as_ref().unwrap().clock, c);
}

#[test]
fn dying_leaves_a_floating_bag_and_deep_water_breaks_a_fall() {
    let mut g = Game::new();
    let t = g.tower();
    g.sea(0.0);
    // Off the edge of the island into open sea.
    let p = g.s.world.generator().places().unwrap().layout.falls;
    let drop = DVec3::new(p.x as f64 * 1.25, 60.0, p.z as f64 * 1.25);
    g.go(drop);
    g.s.clients[0].fall_from = 1000.0;
    let mut seq = 0;
    let mut fall = |g: &mut Game, ticks: usize, b: u8| {
        for _ in 0..ticks {
            for _ in 0..3 {
                seq += 1;
                g.c.send(ClientMsg::Input(InputCmd { seq, buttons: b, ..Default::default() }));
            }
            g.tick(1);
        }
    };
    fall(&mut g, 80, buttons::JUMP);
    assert!(g.s.clients[0].state.in_water);
    assert_eq!(g.s.clients[0].vitals.health, 20.0);

    // Onto the tower's roof is another matter.
    let stone = ItemId::by_name("cobblestone").unwrap();
    g.s.clients[0].inv.slots[3] = Some(ItemStack::new(stone, 40));
    g.go(DVec3::new(t.x as f64 - 1.5, 60.0, t.z as f64 + 4.0));
    g.s.clients[0].fall_from = 200.0;
    fall(&mut g, 80, 0);
    let spawn = DVec3::from_array(g.s.meta.spawn);
    assert!(g.s.clients[0].state.pos.distance(spawn) < 3.0, "woke at {}", g.s.clients[0].state.pos);
    assert!(g.s.clients[0].inv.slots.iter().all(Option::is_none));
    assert_eq!(g.s.bags.len(), 1);
    // The bag waits; walking over it gives everything back.
    let bag = g.s.bags.values().next().unwrap().pos;
    g.go(bag);
    let msgs = g.tick(5);
    let _ = msgs.iter().any(|m| matches!(m, ServerMsg::EntitySpawn { kind: EntityKind::Bag { .. }, .. }));
    assert_eq!(g.s.clients[0].inv.count(stone), 40);
    assert!(g.s.bags.is_empty());
}

#[test]
fn drowning_hunger_and_eating() {
    let mut g = Game::new();
    let floor = g.seabed();
    g.sea(floor.y as f64 + 6.0);
    g.go(floor.as_dvec3() + DVec3::new(0.5, 1.0, 0.5));
    g.tick(20 * 24);
    assert!(g.s.clients[0].vitals.air <= 0.0 && g.s.clients[0].vitals.health < 20.0);
    let fruit = ItemId::by_name("fruit").unwrap();
    g.s.clients[0].inv.slots[0] = Some(ItemStack::new(fruit, 2));
    g.s.clients[0].vitals.food = 5.0;
    g.seq += 1;
    g.s.handle_inventory(0, g.seq, InvAction::Eat);
    assert!(g.s.clients[0].vitals.food > 5.5);
    assert_eq!(g.s.clients[0].inv.count(fruit), 1);
}

#[test]
fn chests_rafts_rooms_and_machines_survive_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    g.mode(GameMode::Creative);
    let floor = g.seabed();
    g.sea(floor.y as f64 - 1.0);
    g.build(tub(floor, 3, floor.y + 5, SEALED_BRICKS));
    let chest = floor + IVec3::Y;
    g.build([(chest, CHEST)]);
    g.tick(3);
    g.go(chest.as_dvec3() + DVec3::new(1.5, 1.0, 0.5));
    let copper = ItemId::by_name("copper").unwrap();
    g.s.clients[0].inv.slots[0] = Some(ItemStack::new(copper, 9));
    g.s.handle_inventory(0, 1, InvAction::Open(Window::Chest(chest)));
    let put = InvAction::Click { slot: SlotRef::Inv(0), button: oc_core::inventory::Button::Left, shift: true };
    g.s.handle_inventory(0, 2, put);
    g.s.handle_inventory(0, 3, InvAction::Close);
    g.sea(floor.y as f64 + 3.0);
    g.tick(5);
    assert!(!g.wet(floor + IVec3::new(1, 1, 1)));
    let counts = |s: &Server| (s.world.sea.pockets.len(), s.world.structures.len(), s.sim.as_ref().unwrap().parts.len(), s.sim.as_ref().unwrap().built.len());
    let before = counts(&g.s);
    g.s.shutdown();
    drop(g);

    let mut g = Game::join(server(dir.path()), None);
    assert_eq!(counts(&g.s), before);
    g.go(chest.as_dvec3() + DVec3::new(1.5, 1.0, 0.5));
    assert!(!g.wet(floor + IVec3::new(1, 1, 1)));
    g.s.handle_inventory(0, 1, InvAction::Open(Window::Chest(chest)));
    assert_eq!(g.s.clients[0].inv.chest.iter().flatten().map(|s| s.count).sum::<u8>(), 9);
}

/// A stone tray in the air over the meadow, with a source of water at one end.
fn trough(g: &mut Game) -> IVec3 {
    g.mode(GameMode::Creative);
    let p = g.s.clients[0].state.pos.floor().as_ivec3();
    g.go(p.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
    let base = p + IVec3::Y * 12;
    let mut cells = Vec::new();
    for z in -1..=1 {
        for x in -1..=12 {
            cells.push((base + IVec3::new(x, 0, z), STONE));
            for y in 1..4 {
                let wall = y == 1 && (z != 0 || x == -1);
                cells.push((base + IVec3::new(x, y, z), if wall { STONE } else { AIR }));
            }
        }
    }
    g.s.set_blocks(&cells);
    g.s.set_blocks(&[(base + IVec3::Y, WATER)]);
    base + IVec3::Y
}

#[test]
fn water_runs_thinner_as_it_goes_falls_over_edges_and_dries_up() {
    let mut g = Game::new();
    let src = trough(&mut g);
    g.tick(60);
    for x in 1..=7 {
        assert_eq!(g.block(src + IVec3::X * x).flow_depth(), Some(8 - x as u8), "{x} from the source");
    }
    assert_eq!(g.block(src + IVec3::X * 8), AIR);
    // A gap in the floor lets it through, and starves what's past it.
    g.s.set_blocks(&[(src + IVec3::new(3, -1, 0), AIR)]);
    g.tick(80);
    assert_eq!(g.block(src + IVec3::new(3, -1, 0)), WATERFALL);
    assert_eq!(g.block(src + IVec3::new(3, -4, 0)), WATERFALL);
    assert_eq!(g.block(src + IVec3::X * 4), AIR);
    // With the source gone it all dries up.
    g.s.set_blocks(&[(src, STONE)]);
    g.tick(300);
    assert!((1..=7).all(|x| !g.block(src + IVec3::X * x).is_water()));
    assert_eq!(g.block(src + IVec3::new(3, -1, 0)), AIR);
}

#[test]
fn disturbed_rivers_settle_where_they_were() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    // Where the river steps down, near where you wake.
    let me = g.s.clients[0].state.pos.floor().as_ivec3();
    g.go(me.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
    let mut river = Vec::new();
    for z in -20..=20 {
        for y in -5..=3 {
            for x in -20..=20 {
                let p = me + IVec3::new(x, y, z);
                if g.s.world.block(p).is_some_and(|b| b == RIVER) {
                    river.push(p);
                }
            }
        }
    }
    assert!(river.len() > 50);
    let count = |g: &Game| {
        let mut n = 0;
        for z in -24..=24 {
            for y in -5..=5 {
                for x in -24..=24 {
                    n += g.s.world.block(me + IVec3::new(x, y, z)).is_some_and(|b| b.is_water()) as i32;
                }
            }
        }
        n
    };
    let before = count(&g);
    for p in river.iter().step_by(7) {
        g.s.set_blocks(&[(*p, STONE)]);
        g.s.set_blocks(&[(*p, AIR)]);
    }
    g.tick(400);
    let after = count(&g);
    assert!((after - before).abs() < before / 8, "{before} cells of water became {after}");
}

#[test]
fn a_falling_block_is_never_lost() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let p = g.s.clients[0].state.pos.floor().as_ivec3();
    g.go(p.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
    let base = p + IVec3::new(5, 10, 0);
    let clear: Vec<_> = (-2..=2).flat_map(|z| (-2..=2).flat_map(move |x| (0..12).map(move |y| (base + IVec3::new(x, y, z), if y == 0 { STONE } else { AIR })))).collect();
    g.s.set_blocks(&clear);
    let sand = |g: &Game| clear.iter().filter(|(p, _)| g.block(*p) == SAND).count();
    g.s.set_blocks(&[(base + IVec3::Y * 9, SAND)]);
    let msgs = g.tick(3);
    let fall = msgs.iter().find_map(|m| if let ServerMsg::Falling(f) = m { f.first().copied() } else { None }).expect("it falls");
    assert_eq!((fall.from, fall.to, fall.block), (base + IVec3::Y * 9, base + IVec3::Y, SAND));
    assert_eq!(sand(&g), 0, "in the air");
    // Something was built in its way meanwhile: it comes to rest on top, or
    // slides off.
    g.s.set_blocks(&[(fall.to, STONE)]);
    g.tick(fall.ticks as usize + 30);
    assert_eq!((g.block(fall.to), sand(&g)), (STONE, 1));
    // Saved in mid-air, it's on the ground in the save.
    g.s.set_blocks(&clear);
    g.s.set_blocks(&[(base + IVec3::Y * 9, SAND)]);
    g.tick(2);
    assert_eq!(sand(&g), 0);
    g.s.save(true);
    assert_eq!(sand(&g), 1);
    assert!(g.s.sim.as_ref().unwrap().airborne.is_empty());
}

#[test]
fn what_to_do_next_follows_what_has_been_done() {
    use oc_protocol::Goal;
    let mut g = Game::new();
    g.mode(GameMode::Spectator);
    let goal = |g: &mut Game| {
        g.tick(21);
        g.s.clients[0].goal
    };
    assert_eq!(goal(&mut g), Some(Goal::Explore));
    let t = g.tower();
    g.go(DVec3::new(t.x as f64 + 8.5, 1005.0, t.z as f64 + 0.5));
    assert_eq!(goal(&mut g), Some(Goal::Dive));
    g.go(DVec3::new(t.x as f64 + 0.5, 22.0, t.z as f64 + 0.5));
    assert_eq!(goal(&mut g), Some(Goal::PumpRoom));
    g.build([(t + IVec3::new(2, -8, 0), PIPE)]);
    g.s.sim.as_mut().unwrap().cranks.insert(t + IVec3::new(0, -7, 0), 1_000_000);
    g.tick(20 * 300);
    assert_eq!(goal(&mut g), Some(Goal::Winch));
    let winch = *g.s.sim.as_ref().unwrap().parts.iter().find(|(_, b)| **b == WINCH).unwrap().0;
    g.build([(winch + IVec3::X, MOTOR_GENERATOR)]);
    assert_eq!(goal(&mut g), Some(Goal::Drain));
    g.s.sim.as_mut().unwrap().drain = Drain::Tamed(0.0);
    assert_eq!(goal(&mut g), Some(Goal::Free));
}

/// Holds these inputs for a while, as a player would.
fn hold(g: &mut Game, ticks: usize, yaw: f32, buttons: u8) {
    for _ in 0..ticks {
        for _ in 0..3 {
            g.seq += 1;
            g.c.send(ClientMsg::Input(InputCmd { seq: g.seq, yaw, forward: 1, buttons, ..Default::default() }));
        }
        g.tick(1);
    }
}

#[test]
fn ropes_lead_from_the_water_onto_the_tower_and_the_drain() {
    use std::f32::consts::FRAC_PI_2;
    let mut g = Game::new();
    let l = g.s.world.generator().places().unwrap().layout.clone();
    // Swimming at each rope, facing it, and climbing until there's a floor.
    for (foot, yaw, roof) in [
        (l.tower + IVec3::new(-7, -2, 0), -FRAC_PI_2, oc_worldgen::places::TOWER_ROOF + 1),
        (l.drain + IVec3::new(29, -2, 0), FRAC_PI_2, 20),
    ] {
        g.mode(GameMode::Survival);
        g.go(foot.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
        g.sea(0.0);
        g.s.clients[0].vitals = oc_protocol::Vitals::FULL;
        // Up the rope and off the top of it, until there's floor.
        for _ in 0..14 * 20 {
            let me = g.s.clients[0].state;
            if me.on_ground && me.pos.y > 2.0 {
                break;
            }
            hold(&mut g, 1, yaw, buttons::JUMP);
        }
        let me = g.s.clients[0].state;
        assert!(me.on_ground && me.pos.y >= roof as f64 - 0.01, "stuck at {} below {roof}", me.pos);
    }
}
