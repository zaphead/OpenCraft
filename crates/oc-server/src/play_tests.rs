//! The islands, played through a server ticked by hand.

use std::time::Duration;

use glam::{DVec3, IVec3};
use oc_core::entity::Animal;
use oc_core::inventory::{Button, FURNACE_FUEL, FURNACE_IN, FURNACE_OUT};
use oc_core::physics::{InputCmd, buttons};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, GameMode, InvAction, ItemId, ItemStack, SlotRef, ViewDistance, Window, blocks::*};
use oc_worldgen::biome::Kind;
use oc_worldgen::stony::Area;
use oc_protocol::{ClientEndpoint, ClientMsg, Connection, PROTOCOL_VERSION, ServerMsg, Weather, local_pair};

use crate::{Server, ServerConfig};

pub(crate) struct Game {
    pub(crate) s: Server,
    pub(crate) c: ClientEndpoint,
    pub(crate) seq: u32,
    _dir: Option<tempfile::TempDir>,
}

pub(crate) fn config(dir: &std::path::Path) -> ServerConfig {
    ServerConfig {
        world_dir: dir.to_path_buf(),
        seed: Some(7),
        terrain: oc_core::Terrain::Cells,
        worker_threads: 2,
        autosave_interval: Duration::from_secs(3600),
        game_mode: GameMode::Survival,
    }
}

pub(crate) fn server(dir: &std::path::Path) -> Server {
    crate::open(config(dir), crossbeam_channel::unbounded().1).unwrap()
}

pub(crate) fn item(name: &str) -> ItemId {
    ItemId::by_name(name).unwrap()
}

impl Game {
    pub(crate) fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let s = server(dir.path());
        Self::join(s, Some(dir))
    }

    pub(crate) fn join(mut s: Server, dir: Option<tempfile::TempDir>) -> Self {
        let (c, end) = local_pair();
        s.handshaking.push((crate::Arrival { conn: end, guest: None }, std::time::Instant::now()));
        c.send(ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: "t".into(), view: ViewDistance { horizontal: 2, vertical: 2 } });
        let mut g = Self { s, c, seq: 0, _dir: dir };
        g.tick(1);
        assert_eq!(g.s.clients.len(), 1);
        g
    }

    pub(crate) fn tick(&mut self, n: usize) -> Vec<ServerMsg> {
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
    pub(crate) fn go(&mut self, p: DVec3) {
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

    pub(crate) fn mode(&mut self, m: GameMode) {
        self.s.set_mode(0, m);
    }

    /// Places blocks the way a player's own would count.
    pub(crate) fn build(&mut self, cells: impl IntoIterator<Item = (IVec3, BlockId)>) {
        let list: Vec<_> = cells.into_iter().collect();
        self.s.set_blocks(&list);
        for (p, b) in list {
            if crate::works::needs_support(b) {
                self.s.sim.built.insert(p);
            }
            if b == SNOW {
                self.s.world.placed.insert(p);
            }
        }
    }

    pub(crate) fn block(&self, p: IVec3) -> BlockId {
        self.s.world.block(p).unwrap()
    }

    /// A stone floor in the air over where you wake, with nothing on it, and
    /// the player standing at its middle. Returns the cell over the middle.
    pub(crate) fn floor(&mut self) -> IVec3 {
        let c = self.s.clients[0].state.pos.floor().as_ivec3() + IVec3::Y * 14;
        self.go(c.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
        let cells = (-9..=9).flat_map(|z| (-9..=9).flat_map(move |x| (-2..12).map(move |y| (c + IVec3::new(x, y, z), if y < 0 { STONE } else { AIR }))));
        self.s.set_blocks(&cells.collect::<Vec<_>>());
        self.tick(4);
        c
    }

    pub(crate) fn hold(&mut self, name: &str, n: u8) {
        let me = &mut self.s.clients[0];
        me.inv.slots[0] = Some(ItemStack::new(item(name), n));
        me.inv.selected = 0;
        me.inv_dirty = true;
    }

    pub(crate) fn count(&self, name: &str) -> u32 {
        self.s.clients[0].inv.count(item(name))
    }

    pub(crate) fn place(&mut self, hit: IVec3, normal: IVec3, look: u8) {
        self.seq += 1;
        self.s.handle_place(0, self.seq, hit, normal, look);
    }

    pub(crate) fn act(&mut self, a: InvAction) {
        self.seq += 1;
        let item = self.s.clients[0].inv.aimed_at(&a);
        self.s.handle_inventory(0, self.seq, a, item);
    }

    /// Holds these inputs for a while, as a player would. Returns what they
    /// were told meanwhile.
    pub(crate) fn press(&mut self, ticks: usize, forward: i8, pitch: f32, buttons: u8) -> Vec<ServerMsg> {
        let mut news = Vec::new();
        for _ in 0..ticks {
            for _ in 0..3 {
                self.seq += 1;
                self.c.send(ClientMsg::Input(InputCmd { seq: self.seq, forward, pitch, buttons, ..Default::default() }));
            }
            news.extend(self.tick(1));
        }
        news
    }

    /// Lets world time run on without living through it.
    pub(crate) fn skip(&mut self, secs: u64) {
        for _ in 0..secs / 5 {
            self.s.meta.time_ticks += 95;
            self.s.sim.sky.clear(0);
            self.tick(5);
        }
    }

    pub(crate) fn lying(&self, name: &str) -> u32 {
        self.s.items.map.values().filter(|e| e.stack.item == item(name)).map(|e| e.stack.count as u32).sum()
    }
}

#[test]
fn buildings_fall_when_their_support_goes_and_dirt_slides() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let base = g.floor() - IVec3::Y + IVec3::new(2, 0, 0);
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

    // Dirt stands three high; the fourth breaks up. Sand won't stand two.
    let side = base + IVec3::new(-7, 0, -5);
    g.s.set_blocks(&(1..=4).map(|y| (side + IVec3::Y * y, DIRT)).collect::<Vec<_>>());
    g.tick(5);
    assert_eq!((g.block(side + IVec3::Y * 3), g.block(side + IVec3::Y * 4)), (DIRT, AIR));
    let side = base + IVec3::new(-7, 0, 5);
    g.s.set_blocks(&[(side + IVec3::Y, SAND), (side + IVec3::Y * 2, SAND)]);
    g.tick(5);
    assert_eq!((g.block(side + IVec3::Y), g.block(side + IVec3::Y * 2)), (SAND, AIR));
}

/// A stone floor with nothing over it, and how many pieces of sand are there.
fn yard(g: &mut Game, r: i32, high: i32) -> (IVec3, Vec<IVec3>) {
    let base = g.floor() + IVec3::new(r + 3, -1, 0);
    let cells: Vec<IVec3> = (-r..=r).flat_map(|z| (-r..=r).flat_map(move |x| (0..=high).map(move |y| base + IVec3::new(x, y, z)))).collect();
    g.s.set_blocks(&cells.iter().map(|p| (*p, if p.y == base.y { STONE } else { AIR })).collect::<Vec<_>>());
    g.tick(5);
    (base, cells)
}

fn pieces(g: &Game, cells: &[IVec3], base: BlockId) -> u32 {
    cells.iter().map(|p| crate::rubble::pieces_in(g.block(*p), base)).sum()
}

#[test]
fn loose_ground_breaks_into_pieces_and_none_are_lost() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let (base, cells) = yard(&mut g, 5, 12);
    g.s.set_blocks(&[(base + IVec3::Y * 9, SAND)]);
    let msgs = g.tick(3);
    let list = msgs.iter().find_map(|m| if let ServerMsg::Rubble(p) = m { Some(p.clone()) } else { None }).expect("it breaks up");
    assert_eq!((list.len(), pieces(&g, &cells, SAND)), (8, 0), "all of it is in the air");
    // They start as the block they were, and each lands in its own place.
    let mut from: Vec<_> = list.iter().map(|p| p.path[0].to_array()).collect();
    let mut to: Vec<_> = list.iter().map(|p| p.path.last().unwrap().to_array()).collect();
    for l in [&mut from, &mut to] {
        l.sort_unstable();
        l.dedup();
        assert_eq!(l.len(), 8);
    }
    assert!(from.iter().all(|h| IVec3::from_array(*h).div_euclid(IVec3::splat(2)) == base + IVec3::Y * 9));
    // Something was built in the way meanwhile: they end up on or beside it.
    g.s.set_blocks(&[(base + IVec3::Y, STONE)]);
    g.tick(60);
    assert_eq!((g.block(base + IVec3::Y), pieces(&g, &cells, SAND)), (STONE, 8));
    // Saved in mid-air, they're on the ground in the save.
    g.s.set_blocks(&cells.iter().skip_while(|p| p.y == base.y).filter(|p| p.y > base.y).map(|p| (*p, AIR)).collect::<Vec<_>>());
    g.tick(5);
    g.s.set_blocks(&[(base + IVec3::Y * 9, SAND)]);
    g.tick(3);
    assert_eq!(pieces(&g, &cells, SAND), 0);
    g.s.save(true);
    assert_eq!(pieces(&g, &cells, SAND), 8);
    assert!(g.s.sim.pieces.is_empty());
}

#[test]
fn a_bank_slumps_when_its_wall_goes() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let (base, cells) = yard(&mut g, 9, 8);
    let bank = |x0: i32, x1: i32, b: BlockId| -> Vec<_> { cells.iter().filter(|p| (x0..=x1).contains(&(p.x - base.x)) && (1..=6).contains(&(p.y - base.y)) && (p.z - base.z).abs() <= 5).map(|p| (*p, b)).collect() };
    g.s.set_blocks(&bank(-3, 0, STONE));
    g.s.set_blocks(&bank(1, 7, DIRT));
    g.s.set_blocks(&bank(8, 9, STONE));
    g.tick(150); // Its open ends slump by themselves.
    let before = pieces(&g, &cells, DIRT);
    assert_eq!(before, 7 * 6 * 11 * 8);
    g.s.set_blocks(&bank(-3, 0, AIR));
    g.tick(200);
    assert_eq!(pieces(&g, &cells, DIRT), before, "nothing is lost");
    assert!(g.s.sim.pieces.is_empty() && g.s.sim.loose.is_empty(), "it comes to rest");
    // It's no longer a sheer face anywhere along it.
    let top = |x: i32, z: i32| (1..=6).rev().find(|y| g.block(base + IVec3::new(x, *y, z)) != AIR).unwrap_or(0);
    for z in -4..=4 {
        for x in -8..7 {
            assert!(top(x + 1, z) - top(x, z) <= 3, "sheer at {x}, {z}");
        }
        assert!(top(0, z) > 0, "it spills out");
    }
}

#[test]
fn stone_holds_up_the_loose_ground_on_it() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let (base, cells) = yard(&mut g, 7, 12);
    // Layers of loose ground, each as high as it stands, on six of stone.
    let layer = |b: BlockId, n: i32| -> Vec<_> {
        let on = |p: &&IVec3| (p.x - base.x).abs() <= 3 && (p.z - base.z).abs() <= 3 && (1..=6 + n).contains(&(p.y - base.y));
        cells.iter().filter(on).map(|p| (*p, if p.y - base.y <= 6 { STONE } else { b })).collect()
    };
    for (b, n) in [(DIRT, 3), (SAND, 1), (GRAVEL, 1), (CLAY, 4)] {
        g.s.set_blocks(&layer(b, n));
        g.tick(5);
        // A shaft down beside it, then a tunnel under a roof of stone.
        let shaft: Vec<_> = (1..=6 + n).map(|y| (base + IVec3::new(0, y, 0), AIR)).collect();
        g.s.set_blocks(&shaft);
        let tunnel: Vec<_> = (1..=3).flat_map(|x| (1..=5).map(move |y| (base + IVec3::new(x, y, 0), AIR))).collect();
        g.s.set_blocks(&tunnel);
        let msgs = g.tick(40);
        assert!(!msgs.iter().any(|m| matches!(m, ServerMsg::Rubble(_))), "{} slides", b.def().name);
        // With the roof gone too, what was on it comes down, and only that.
        g.s.set_blocks(&[(base + IVec3::new(2, 6, 0), AIR)]);
        g.tick(80);
        assert_eq!(g.block(base + IVec3::new(2, 7, 0)), AIR);
        assert_eq!(g.block(base + IVec3::new(-2, 7, 0)), b);
        g.s.set_blocks(&cells.iter().filter(|p| p.y > base.y).map(|p| (*p, AIR)).collect::<Vec<_>>());
        g.tick(80);
        g.s.set_blocks(&cells.iter().filter(|p| p.y > base.y).map(|p| (*p, AIR)).collect::<Vec<_>>());
        g.tick(5);
    }
    // One block more than it can hold still slides off the top.
    g.s.set_blocks(&layer(DIRT, 4));
    g.tick(5);
    assert_ne!(g.block(base + IVec3::new(3, 10, 0)), DIRT);
    assert_eq!(g.block(base + IVec3::new(3, 9, 0)), DIRT);
    // Loose pieces stay on a ledge of stone when the stone beside it goes.
    g.s.set_blocks(&cells.iter().filter(|p| p.y > base.y).map(|p| (*p, AIR)).collect::<Vec<_>>());
    g.tick(80);
    g.s.set_blocks(&layer(DIRT, 0));
    let heap = oc_core::rubble::heap(SAND, [1, 1, 1, 1]);
    let at = base + IVec3::new(0, 7, 0);
    g.s.set_blocks(&[(at, heap)]);
    g.s.set_blocks(&(1..=6).map(|y| (base + IVec3::new(1, y, 0), AIR)).collect::<Vec<_>>());
    g.tick(40);
    assert_eq!(g.block(at), heap);
}

#[test]
fn a_pile_rests_at_a_slope_and_stays_there() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let (base, cells) = yard(&mut g, 7, 14);
    let column: Vec<_> = (1..=12).map(|y| (base + IVec3::Y * y, SAND)).collect();
    g.s.set_blocks(&column);
    g.tick(120);
    assert_eq!(pieces(&g, &cells, SAND), 96, "nothing is lost");
    assert!(g.s.sim.pieces.is_empty() && g.s.sim.loose.is_empty());
    // Whole blocks hold a step as high as themselves, pieces only half that.
    let height = |x: i32, z: i32| {
        let top = (1..=14).rev().find(|y| g.block(base + IVec3::new(x, *y, z)) != AIR);
        top.map_or(0, |y| 2 * y - 2 + g.block(base + IVec3::new(x, y, z)).heap_heights().map_or(2, |h| *h.iter().max().unwrap() as i32))
    };
    assert!((3..=8).contains(&height(0, 0)), "{} high", height(0, 0));
    for x in -6..6 {
        for z in -6..=6 {
            assert!((height(x, z) - height(x + 1, z)).abs() <= 4, "too steep at {x}, {z}");
        }
    }
    let before: Vec<BlockId> = cells.iter().map(|p| g.block(*p)).collect();
    let msgs = g.tick(100);
    assert!(!msgs.iter().any(|m| matches!(m, ServerMsg::Rubble(_))), "and then it's still");
    assert!(cells.iter().zip(before).all(|(p, b)| g.block(*p) == b));
    // Fresh sand set on a half-filled cell pours down into it.
    let heap = *cells.iter().find(|p| g.block(**p).heap_heights().is_some_and(|h| h.iter().filter(|n| **n < 2).count() >= 2)).unwrap();
    g.s.set_blocks(&[(heap + IVec3::Y, SAND)]);
    g.tick(60);
    assert_ne!(g.block(heap + IVec3::Y), SAND);
    assert_eq!(pieces(&g, &cells, SAND), 104);
}

#[test]
fn a_spring_fills_a_trough_and_the_stream_dies_with_it() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    // A stone trough with a spring at one end, open at the other.
    let base = g.floor() + IVec3::new(-6, 3, 0);
    let mut cells = Vec::new();
    for z in -1..=1 {
        for x in -1..=12 {
            cells.push((base + IVec3::new(x, 0, z), STONE));
            cells.push((base + IVec3::new(x, 1, z), if z != 0 || x == -1 { STONE } else { AIR }));
        }
    }
    g.s.set_blocks(&cells);
    let bed = base + IVec3::Y;
    g.s.set_blocks(&[(base, SPRING)]);
    let msgs = g.tick(20 * 20);
    let wet = |g: &Game| (0..=12).filter(|x| g.block(bed + IVec3::X * *x).is_water()).count();
    assert_eq!(wet(&g), 13);
    assert!(msgs.iter().any(|m| matches!(m, ServerMsg::Water(_))), "players hear where the surface is");
    assert_eq!(g.block(bed + IVec3::new(13, -2, 0)), WATERFALL);
    // Covered it stops, and uncovered it comes back.
    g.s.set_blocks(&[(bed, STONE)]);
    g.tick(20 * 90);
    assert_eq!((wet(&g), g.block(bed + IVec3::new(13, -2, 0))), (0, AIR));
    g.s.set_blocks(&[(bed, AIR)]);
    g.tick(20 * 20);
    assert_eq!(wet(&g), 13);
    // Broken, it's gone for good and leaves nothing behind.
    g.s.handle_break(0, 77, base);
    g.s.set_blocks(&[(base, STONE)]);
    g.tick(20 * 90);
    assert_eq!(wet(&g), 0);
    assert!(g.s.sim.water.springs.keys().all(|p| *p != base));
}

#[test]
fn disturbed_rivers_settle_where_they_were() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let me = g.s.clients[0].state.pos.floor().as_ivec3();
    g.go(me.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
    let around = |r: i32, h: i32| (-r..=r).flat_map(move |z| (-h..=h).flat_map(move |y| (-r..=r).map(move |x| me + IVec3::new(x, y, z))));
    let river: Vec<IVec3> = around(20, 5).filter(|p| g.s.world.block(*p).is_some_and(|b| b.is_water())).collect();
    assert!(river.len() > 50);
    let count = |g: &Game| around(24, 5).filter(|p| g.s.world.block(*p).is_some_and(|b| b.is_water())).count() as i32;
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
fn a_fall_on_the_islands_leaves_a_bag() {
    let mut g = Game::new();
    let c = g.floor();
    g.hold("cobblestone", 40);
    g.go(c.as_dvec3() + DVec3::new(3.5, 0.0, 0.5));
    g.s.clients[0].fall_from = c.y as f64 + 60.0;
    g.press(5, 0, 0.0, 0);
    let spawn = DVec3::from_array(g.s.meta.spawn);
    assert!(g.s.clients[0].state.pos.distance(spawn) < 3.0, "woke at {}", g.s.clients[0].state.pos);
    assert!(g.s.clients[0].inv.slots.iter().all(Option::is_none));
    // The bag waits; walking over it gives everything back.
    let bag = g.s.bags.values().next().expect("a bag").pos;
    g.go(bag);
    g.tick(5);
    assert_eq!(g.count("cobblestone"), 40);
    assert!(g.s.bags.is_empty());
}

#[test]
fn a_fall_to_the_stony_world_leaves_your_things_there_and_a_parachute_saves_you() {
    let mut g = Game::new();
    let below = {
        let p = g.s.clients[0].state.pos;
        let y = g.s.world.generator().islands().stony().height(p.x as i32, p.z as i32) as f64;
        DVec3::new(p.x, y + 12.0, p.z)
    };
    g.hold("cobblestone", 40);
    g.go(below);
    g.s.clients[0].fall_from = 980.0;
    let news = g.press(60, 0, 0.0, 0);
    let me = &g.s.clients[0];
    assert!(me.state.pos.y > 900.0, "still down at {}", me.state.pos);
    assert_eq!((g.count("cobblestone"), g.s.bags.len()), (0, 1));
    // The compass shows where, until somebody has picked them up.
    let lost = |news: &[ServerMsg]| news.iter().rev().find_map(|m| if let ServerMsg::Lost(l) = m { Some(l.clone()) } else { None });
    let at = lost(&news).expect("told where")[0];
    assert!(at.y < 500.0 && (at - below).with_y(0.0).length() < 3.0, "they're at {at}");
    g.go(at + DVec3::new(4.0, 2.0, 0.0));
    g.s.teleport(0, at);
    let news = g.tick(5);
    assert_eq!((g.count("cobblestone"), g.s.bags.len(), lost(&news)), (40, 0, Some(vec![])));

    // Falling past the islands, with a parachute in the pack.
    g.go(DVec3::new(me_at(&g).x, 850.0, me_at(&g).z));
    g.hold("parachute", 1);
    g.tick(2);
    assert!(g.s.clients[0].state.has_parachute);
    g.press(20, 0, 0.0, 0);
    let falling = g.s.clients[0].state.vel.y;
    g.press(60, 1, 0.0, buttons::JUMP);
    let s = g.s.clients[0].state;
    assert!(falling < -10.0 && s.parachuting && s.vel.y > -4.1, "{falling} then {}", s.vel.y);
    assert!((me_at(&g).y - g.s.clients[0].fall_from).abs() < 0.5, "the fall is over");
}

#[test]
fn a_parachute_lands_you_alive_in_the_stony_world() {
    let mut g = Game::new();
    let p = me_at(&g);
    let ground = g.s.world.generator().islands().stony().height(p.x as i32, p.z as i32) as f64;
    g.hold("parachute", 1);
    g.go(DVec3::new(p.x, ground + 120.0, p.z));
    g.tick(2);
    // Falling from the islands, and only opening it near the ground.
    g.s.clients[0].fall_from = 980.0;
    g.press(20, 0, 0.0, 0);
    g.press(2, 0, 0.0, buttons::JUMP);
    for _ in 0..2000 {
        g.press(1, 0, 0.0, 0);
        if g.s.clients[0].state.on_ground {
            break;
        }
    }
    g.press(40, 0, 0.0, 0);
    let me = &g.s.clients[0];
    assert!(me.state.on_ground && me.state.pos.y < 400.0, "at {}", me.state.pos);
    assert!(me.vitals.health > 19.0, "landed with {}", me.vitals.health);
    assert_eq!(g.count("parachute"), 1);

    // Folding it away too high up is still the end of you.
    g.go(DVec3::new(p.x, ground + 12.0, p.z));
    g.s.clients[0].fall_from = 980.0;
    g.press(60, 0, 0.0, 0);
    assert!(me_at(&g).y > 900.0, "still down at {}", me_at(&g));
    assert_eq!(g.count("parachute"), 0);
}

pub(crate) fn me_at(g: &Game) -> DVec3 {
    g.s.clients[0].state.pos
}

#[test]
fn drowning_hunger_and_eating() {
    let mut g = Game::new();
    let c = g.floor();
    let tank: Vec<_> = (-1..=1).flat_map(|z| (-1..=1).flat_map(move |x| (0..4).map(move |y| (c + IVec3::new(x, y, z), if x == 0 && z == 0 { WATER } else { GLASS })))).collect();
    g.s.set_blocks(&tank);
    g.tick(20 * 24);
    assert!(g.s.clients[0].vitals.air <= 0.0 && g.s.clients[0].vitals.health < 20.0);
    g.hold("fruit", 2);
    g.s.clients[0].vitals.food = 5.0;
    g.act(InvAction::Eat);
    assert!(g.s.clients[0].vitals.food > 8.5);
    assert_eq!(g.count("fruit"), 1);
}

#[test]
fn doors_bridges_and_chests_are_placed_used_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    let c = g.floor();
    let ground = |x: i32, z: i32| c + IVec3::new(x, -1, z);
    // A door: both halves go up, swing, and come down as one.
    g.hold("door", 1);
    g.place(ground(2, 0), IVec3::Y, 0);
    let (low, high) = (ground(2, 1).with_z(c.z) + IVec3::Y, ground(2, 0) + IVec3::Y * 2);
    assert!(g.block(low).is_door() && g.block(high).is_door() && g.count("door") == 0);
    let shut = g.block(low);
    g.s.handle_use(0, 90, high);
    assert_eq!(Some(g.block(low)), shut.toggled());
    assert_eq!(Some(g.block(high)), g.block(low).other_half().map(|(_, b)| b));
    g.mode(GameMode::Creative);
    g.s.handle_break(0, 91, high);
    assert_eq!((g.block(low), g.block(high)), (AIR, AIR));

    // A bridge out from the edge of the floor, one piece at a time, all from
    // the same spot. It holds, however far out it hangs.
    g.go(ground(8, 0).as_dvec3() + DVec3::new(0.5, 1.0, 0.5));
    g.hold("rope_bridge", 64);
    for i in 0..6 {
        g.place(if i == 0 { ground(9, 0) } else { ground(10, 0) }, IVec3::Y, 0);
    }
    g.tick(60);
    assert!((10..16).all(|x| g.block(ground(x, 0)).is_bridge()));

    // A chest keeps what's put in it.
    g.hold("chest", 1);
    g.place(ground(7, 2), IVec3::Y, 0);
    let chest = ground(7, 2) + IVec3::Y;
    assert!(g.block(chest).is_chest());
    g.mode(GameMode::Survival);
    g.hold("iron", 9);
    g.tick(1);
    g.act(InvAction::Open(Window::Chest(chest)));
    g.act(InvAction::Click { slot: SlotRef::Inv(0), button: Button::Left, shift: true });
    g.act(InvAction::Close);
    assert_eq!(g.count("iron"), 0);
    let built = g.s.sim.built.len();
    g.s.shutdown();
    drop(g);

    let mut g = Game::join(server(dir.path()), None);
    assert_eq!(g.s.sim.built.len(), built);
    g.go(chest.as_dvec3() + DVec3::new(1.5, 0.0, 0.5));
    g.act(InvAction::Open(Window::Chest(chest)));
    assert_eq!(g.s.clients[0].inv.chest.iter().flatten().map(|s| s.count).sum::<u8>(), 9);
}

#[test]
fn fields_are_tilled_watered_sown_and_reaped() {
    let mut g = Game::new();
    let c = g.floor();
    let soil = c + IVec3::new(2, -1, 0);
    let far = c + IVec3::new(-3, -1, 0);
    g.s.set_blocks(&[(soil, GRASS), (far, DIRT), (soil + IVec3::X, WATER)]);
    g.hold("stone_hoe", 1);
    g.s.handle_use(0, 1, soil);
    g.s.handle_use(0, 2, far);
    assert!(g.block(soil).is_tilled() && g.block(far).is_tilled());
    g.tick(30);
    assert_eq!((g.block(soil), g.block(far)), (WET_SOIL, TILLED_SOIL));
    g.hold("wheat_seeds", 3);
    g.place(soil, IVec3::Y, 0);
    g.place(far, IVec3::Y, 0);
    assert_eq!((g.block(soil + IVec3::Y), g.count("wheat_seeds")), (WHEAT, 1));
    g.skip(460);
    assert!(g.block(far + IVec3::Y).crop_stage() < Some(3), "water helps");
    assert_eq!(g.block(soil + IVec3::Y), WHEAT_3);
    g.s.handle_break(0, 50, soil + IVec3::Y); // Plants go at a touch.
    assert_eq!(g.block(soil + IVec3::Y), AIR);
    assert!(g.lying("wheat") == 1 && g.lying("wheat_seeds") >= 1);
}

#[test]
fn saplings_become_trees_and_felled_trees_lose_their_leaves() {
    let mut g = Game::new();
    let c = g.floor();
    let root = c + IVec3::new(5, -1, 0);
    g.s.set_blocks(&[(root, DIRT)]);
    g.go(c.as_dvec3() + DVec3::new(2.5, 0.0, 0.5));
    g.hold("sapling", 1);
    g.place(root, IVec3::Y, 0);
    assert_eq!(g.block(root + IVec3::Y), SAPLING);
    g.skip(500);
    let near = |g: &Game, f: fn(BlockId) -> bool| {
        (-6..=6).flat_map(|z| (-6..=6).flat_map(move |x| (0..18).map(move |y| root + IVec3::new(x, y, z)))).filter(|p| f(g.block(*p))).collect::<Vec<_>>()
    };
    let logs = near(&g, BlockId::is_log);
    assert!(logs.len() >= 4 && near(&g, BlockId::is_leaves).len() > 20, "{} logs, {:?}, {:?}", logs.len(), g.block(root + IVec3::Y), g.s.sim.growing.get(&(root + IVec3::Y)));
    // Leaves somebody put there stay.
    let kept = c + IVec3::new(0, 6, 4);
    g.build([(kept - IVec3::Y, STONE), (kept, LEAVES)]);
    g.s.set_blocks(&logs.iter().map(|p| (*p, AIR)).collect::<Vec<_>>());
    g.skip(80);
    let left: Vec<IVec3> = near(&g, BlockId::is_leaves).into_iter().filter(|p| *p != kept).collect();
    assert!(left.is_empty(), "{} leaves hang in the air", left.len());
}

#[test]
fn furnaces_smelt_and_bellows_make_steel() {
    let mut g = Game::new();
    let c = g.floor();
    let (fire, bellows) = (c + IVec3::new(2, 0, 0), c + IVec3::new(2, 0, 1));
    g.build([(fire, FURNACE), (bellows, BELLOWS)]);
    g.hold("coal", 4);
    g.act(InvAction::Open(Window::Furnace(fire)));
    g.act(InvAction::Click { slot: SlotRef::Inv(0), button: Button::Left, shift: true });
    g.hold("raw_iron", 2);
    g.act(InvAction::Click { slot: SlotRef::Inv(0), button: Button::Left, shift: true });
    let msgs = g.tick(20 * 17);
    assert!(g.block(fire).def().emission[0] > 0, "it glows");
    assert!(msgs.iter().any(|m| matches!(m, ServerMsg::Furnace(s) if s.done > 0.5 && s.fire > 0.5)));
    let slot = |g: &Game, i: usize| g.s.clients[0].inv.chest[i].map(|s| (s.item.def().name, s.count));
    assert_eq!((slot(&g, FURNACE_IN), slot(&g, FURNACE_OUT)), (None, Some(("iron", 2))));
    assert_eq!(slot(&g, FURNACE_FUEL), Some(("coal", 3)));

    // The iron goes back in, and with steady pumping comes out steel.
    g.act(InvAction::Click { slot: SlotRef::Chest(FURNACE_OUT as u8), button: Button::Left, shift: true });
    let at = g.s.clients[0].inv.slots.iter().position(|s| s.is_some_and(|s| s.item == item("iron"))).unwrap();
    g.act(InvAction::Click { slot: SlotRef::Inv(at as u8), button: Button::Left, shift: true });
    g.tick(20 * 5);
    assert_eq!(g.s.sim.furnaces[&fire].progress, 0.0, "not hot enough");
    for i in 0..14 {
        g.s.handle_use(0, 200 + i, bellows);
        g.tick(2);
        assert!(g.block(bellows).def().variant >= 4, "squeezed");
        g.tick(18);
        assert!(g.block(bellows).def().variant < 4, "and full again");
    }
    assert_eq!(slot(&g, FURNACE_OUT), Some(("steel", 1)));
    // Breaking it gives back what's inside.
    g.act(InvAction::Close);
    g.mode(GameMode::Creative);
    g.s.handle_break(0, 300, fire);
    assert_eq!((g.lying("steel"), g.lying("iron")), (1, 1));
}

#[test]
fn herds_live_on_the_grass_and_can_be_fed_shorn_and_eaten() {
    let mut g = Game::new();
    // Something lives on the home island.
    let spawn = me_at(&g);
    g.s.clients[0].view = ViewDistance { horizontal: 6, vertical: 2 };
    g.s.clients[0].view_dirty = true;
    for _ in 0..4000 {
        g.s.tick_once();
        if !g.s.animals.is_empty() {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(!g.s.animals.is_empty(), "no animals near {spawn}");
    g.s.animals.clear();
    g.s.sim.settled.extend((-9..9).flat_map(|z| (-9..9).map(move |x| (x, z))));

    let c = g.floor();
    // A pen, so nobody wanders off.
    let ring = (-3..=3).flat_map(|z| (-3..=3).map(move |x| (x, z))).filter(|(x, z): &(i32, i32)| x.abs() == 3 || z.abs() == 3);
    g.build(ring.map(|(x, z)| (c + IVec3::new(x, 0, z), FENCE)));
    let at = |x: f64| c.as_dvec3() + DVec3::new(x, 0.1, 1.5);
    let (a, b) = (g.s.add_animal(Animal::Sheep, at(-0.5), false), g.s.add_animal(Animal::Sheep, at(1.5), false));
    g.tick(20 * 30);
    for id in [a, b] {
        let p = g.s.animals[&id].body.pos - c.as_dvec3();
        // It may be in the middle of a hop, but not on top of the fence.
        assert!(p.x.abs() < 4.0 && p.z.abs() < 4.0 && (-0.1..1.4).contains(&p.y), "got out: {p}");
    }
    g.hold("shears", 1);
    g.s.tend_animal(0, a);
    g.s.tend_animal(0, a);
    assert!((1..=3).contains(&g.lying("wool")), "shorn once");
    g.hold("wheat", 5);
    g.s.tend_animal(0, a);
    g.s.tend_animal(0, b);
    assert_eq!(g.count("wheat"), 3);
    g.tick(20 * 12);
    assert_eq!(g.s.animals.len(), 3, "a lamb");
    let young = g.s.animals.values().filter(|b| b.young > 0).count();
    assert_eq!(young, 1);
    g.hold("iron_axe", 1);
    for _ in 0..3 {
        g.s.strike_animal(0, b);
        g.s.teleport(0, g.s.animals.get(&b).map_or(me_at(&g), |b| b.body.pos + DVec3::X));
        g.tick(10);
    }
    assert!(!g.s.animals.contains_key(&b));
    assert!(g.count("mutton") + g.lying("mutton") >= 1);
}

#[test]
fn weather_comes_and_goes_and_the_miller_left_a_chest() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let t = g.s.meta.time_ticks;
    g.s.sim.sky.force(t, (1.0, 1.0));
    let msgs = g.tick(3);
    assert!(msgs.iter().any(|m| matches!(m, ServerMsg::Weather(w) if w.rain > 0.9 && w.wind > 0.9)));
    assert!(g.s.clients[0].state.wind > 230);
    g.s.meta.time_ticks += 6 * 60 * 20;
    g.tick(3);
    assert_eq!(g.s.sim.sky.now, Weather::default());

    let chest = g.s.world.generator().islands().mill_chest();
    g.go(chest.as_dvec3() + DVec3::new(0.5, 1.5, 0.5));
    assert!(g.block(chest).is_chest());
    g.act(InvAction::Open(Window::Chest(chest)));
    assert!(g.s.clients[0].inv.chest.iter().flatten().any(|s| s.item == item("iron")));
}

#[test]
fn a_tank_filled_at_once_holds_just_what_was_put_in() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let (base, _) = yard(&mut g, 6, 9);
    let fill = |r: i32, low: i32, b: BlockId| -> Vec<_> { (-r..=r).flat_map(|x| (-r..=r).flat_map(move |z| (low..=4).map(move |y| (base + IVec3::new(x, y, z), b)))).collect() };
    g.s.set_blocks(&fill(5, 1, STONE));
    let water = fill(4, 2, WATER);
    g.s.set_blocks(&water);
    // Nothing spills, sloshes or is even told of.
    let msgs = g.tick(60);
    assert!(water.iter().all(|(p, _)| g.block(*p) == WATER && g.block(*p + IVec3::Y * 3) != WATER));
    let moved: usize = msgs.iter().map(|m| if let ServerMsg::BlockUpdates(l) = m { l.iter().filter(|(p, b)| b.water_depth() > 0.0 && p.y > base.y + 4).count() } else { 0 }).sum();
    assert_eq!(moved, 0);
}

#[test]
fn a_bucket_carries_water_and_creative_places_springs() {
    let mut g = Game::new();
    // A tub with two blocks of water in it, and an empty one beside it.
    let base = g.floor() + IVec3::new(2, 0, 0);
    let tub = |at: IVec3, b: BlockId| {
        (-1..=1).flat_map(move |z| (-1..=1).map(move |x| (at + IVec3::new(x, 0, z), if x == 0 && z == 0 { b } else { STONE })))
    };
    let dry = base + IVec3::Z * 3;
    g.build(tub(base, WATER).chain(tub(base + IVec3::Y, WATER)).chain(tub(dry, AIR)));
    g.tick(2);
    g.hold("bucket", 1);
    g.place(base + IVec3::Y, IVec3::Y, 0);
    assert_eq!((g.count("bucket"), g.count("water_bucket")), (0, 1));
    g.tick(60);
    assert!(g.block(base).is_water() && g.block(base + IVec3::Y).is_air(), "a block's worth is gone");
    g.place(dry - IVec3::Y, IVec3::Y, 0);
    assert_eq!((g.count("bucket"), g.count("water_bucket")), (1, 0));
    g.tick(60);
    assert_eq!(g.block(dry), WATER, "and is all in the other one");
    // There's none in the air or in stone.
    for p in [dry + IVec3::Y * 2, dry - IVec3::Y] {
        g.place(p, IVec3::Y, 0);
        assert_eq!(g.count("bucket"), 1);
    }
    // In creative a full one stays full.
    g.mode(GameMode::Creative);
    g.hold("water_bucket", 1);
    g.place(dry - IVec3::Y, IVec3::Y, 0);
    assert_eq!(g.count("water_bucket"), 1);
    // And springs can be put anywhere.
    let at = base + IVec3::new(-6, 0, 0);
    g.act(InvAction::CreativePick { item: item("spring") });
    g.place(at - IVec3::Y, IVec3::Y, 0);
    assert_eq!(g.block(at), SPRING);
    g.tick(40);
    assert!(g.block(at + IVec3::Y).is_water(), "it wells up");
}

#[test]
fn islands_have_animals_of_their_own() {
    let mut g = Game::new();
    let generator = g.s.world.generator();
    let islands = generator.islands();
    let all = islands.isles_in(glam::DVec2::splat(-1100.0), glam::DVec2::splat(1100.0));
    let find = |kind| all.iter().find(|i| i.great && !i.home && i.kind == kind).unwrap();
    let to: Vec<DVec3> = [Kind::Frostpeaks, Kind::Toadstool]
        .into_iter()
        .map(|k| {
            let i = find(k);
            DVec3::new(i.center.x, islands.outline(i, i.center.x, i.center.y).unwrap().0 as f64 + 2.0, i.center.y)
        })
        .collect();
    for (at, natives) in to.into_iter().zip([&[Animal::Goat, Animal::Sheep][..], &[Animal::Snail]]) {
        g.s.animals.clear();
        g.go(at);
        let id = g.s.add_animal(natives[0], at, false);
        g.tick(300);
        assert!(g.s.animals.contains_key(&id), "the one put there is gone");
        assert!(g.s.clients[0].known_entities.contains(&id), "and is seen");
        assert!(g.s.animals.values().all(|b| natives.contains(&b.kind)));
    }
}

/// Lights, as seen by the one who put them up and a friend beside them.
#[test]
fn lights_burn_down_and_one_strike_brings_them_back() {
    let mut g = Game::new();
    let c = g.floor();
    let (friend, end) = local_pair();
    g.s.handshaking.push((crate::Arrival { conn: end, guest: None }, std::time::Instant::now()));
    friend.send(ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: "friend".into(), view: ViewDistance { horizontal: 2, vertical: 2 } });
    g.tick(1);
    assert_eq!(g.s.clients.len(), 2);
    let sees = |g: &mut Game, p: IVec3, b: BlockId, ticks: usize| {
        for _ in 0..ticks {
            g.tick(1);
            while let Ok(Some(m)) = friend.try_recv() {
                if let ServerMsg::BlockUpdates(u) = m
                    && u.contains(&(p, b))
                {
                    return true;
                }
            }
        }
        false
    };
    g.s.teleport(1, c.as_dvec3() + DVec3::new(1.5, 0.0, 1.5));
    g.tick(100);
    // One of the ruins', and three put up by hand.
    let (old, torch, lantern) = (c + IVec3::new(4, 0, 0), c + IVec3::new(2, 0, 0), c + IVec3::new(2, 0, 2));
    g.s.set_blocks(&[(old, TORCH)]);
    g.hold("torch", 2);
    g.place(torch - IVec3::Y, IVec3::Y, 0);
    g.hold("lantern", 1);
    g.place(lantern - IVec3::Y, IVec3::Y, 0);
    assert_eq!((g.block(torch), g.block(lantern)), (TORCH, LANTERN));
    assert_eq!((g.s.sim.fires[&torch], g.s.sim.fires[&lantern]), (600, 2400));
    g.tick(20 * 10);
    assert_eq!((g.s.sim.fires[&torch], g.block(torch)), (590, TORCH), "a second for every second");

    // Its last minute, and then none.
    g.s.sim.fires.insert(torch, 61);
    assert!(sees(&mut g, torch, TORCH_LOW, 25));
    g.s.sim.fires.insert(torch, 1);
    assert!(sees(&mut g, torch, TORCH_OUT, 25), "a friend sees it go out");
    assert!(!g.s.sim.fires.contains_key(&torch));
    assert_eq!((g.block(old), g.block(lantern)), (TORCH, LANTERN));

    // Struck once, it's as good as new; a bright one is left alone.
    g.hold("flint_and_steel", 1);
    let strike = |g: &mut Game, p: IVec3| {
        g.seq += 1;
        g.s.handle_use(0, g.seq, p);
        g.s.clients[0].inv.held().map(|h| h.damage)
    };
    assert_eq!(strike(&mut g, lantern), Some(0));
    assert_eq!(strike(&mut g, torch), Some(1));
    assert_eq!((g.block(torch), g.s.sim.fires[&torch]), (TORCH, 600));
    assert!(sees(&mut g, torch, TORCH, 3));

    // Nobody near, nothing burns.
    g.go(c.as_dvec3() + DVec3::new(90.5, 40.0, 0.5));
    g.s.teleport(1, c.as_dvec3() + DVec3::new(90.5, 40.0, 0.5));
    let left = g.s.sim.fires[&torch];
    g.tick(20 * 5);
    assert_eq!(g.s.sim.fires[&torch], left);

    // Taken down, it's forgotten. Creative builders' lights last.
    g.s.set_blocks(&[(torch, AIR)]);
    g.go(c.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
    g.tick(25);
    assert!(!g.s.sim.fires.contains_key(&torch));
    g.mode(GameMode::Creative);
    g.hold("torch", 2);
    g.place(torch - IVec3::Y, IVec3::Y, 0);
    assert_eq!((g.block(torch), g.s.sim.fires.len()), (TORCH, 1));
}

#[test]
fn lights_and_the_field_guide_are_saved() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    let c = g.floor();
    let torch = c + IVec3::X * 2;
    g.hold("torch", 2);
    g.place(torch - IVec3::Y, IVec3::Y, 0);
    let news = g.tick(2);
    assert!(news.iter().any(|m| matches!(m, ServerMsg::Found(f) if f[..] == [item("torch")])));
    assert!(!g.tick(20).iter().any(|m| matches!(m, ServerMsg::Found(_))), "it's only new once");
    g.s.sim.fires.insert(torch, 77);
    g.s.clients[0].inv.slots = Default::default();
    g.s.save(true);
    drop(g);
    let mut s = server(dir.path());
    assert_eq!(s.sim.fires[&torch], 77);
    s.tick_once();
    let (c, end) = local_pair();
    s.handshaking.push((crate::Arrival { conn: end, guest: None }, std::time::Instant::now()));
    c.send(ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: "t".into(), view: ViewDistance { horizontal: 2, vertical: 2 } });
    s.tick_once();
    let told = std::iter::from_fn(|| c.try_recv().ok().flatten()).find_map(|m| if let ServerMsg::Found(f) = m { Some(f) } else { None });
    assert_eq!(told, Some(vec![item("torch")]), "what was found is remembered, though it's gone from the pack");
}

/// Brings another player in beside the first.
pub(crate) fn friend(g: &mut Game, name: &str) -> ClientEndpoint {
    let (c, end) = local_pair();
    g.s.handshaking.push((crate::Arrival { conn: end, guest: None }, std::time::Instant::now()));
    c.send(ClientMsg::Hello { protocol: PROTOCOL_VERSION, name: name.into(), view: ViewDistance { horizontal: 2, vertical: 2 } });
    g.tick(1);
    let ci = g.s.clients.iter().position(|c| c.name == name).unwrap();
    let at = me_at(g);
    g.s.teleport(ci, at);
    c
}

pub(crate) fn heard(c: &ClientEndpoint) -> Vec<ServerMsg> {
    std::iter::from_fn(|| c.try_recv().ok().flatten()).collect()
}

/// Puts a balloon down on the ground at `c`, and says which it is.
fn set_down_balloon(g: &mut Game, c: IVec3) -> u64 {
    g.hold("balloon", 1);
    g.place(c - IVec3::Y, IVec3::Y, 0);
    g.tick(2);
    *g.s.rides.keys().next().expect("a balloon")
}

#[test]
fn a_balloon_gets_you_home_from_the_stony_world_with_a_pack_of_stone() {
    let mut g = Game::new();
    let home = me_at(&g);
    // Over open country, off the edge of home.
    let (x, z) = (home.x as i32 + 420, home.z as i32);
    let ground = g.s.world.generator().islands().stony().height(x, z);
    g.go(DVec3::new(x as f64 + 0.5, ground as f64 + 3.0, z as f64 + 0.5));
    let c = IVec3::new(x, ground + 2, z);
    let clear = (-4..=4).flat_map(|z| (-4..=4).flat_map(move |x| (-1..10).map(move |y| (c + IVec3::new(x, y, z), if y < 0 { STONE } else { AIR }))));
    g.s.set_blocks(&clear.collect::<Vec<_>>());
    g.go(c.as_dvec3() + DVec3::new(3.0, 0.0, 0.5));
    let id = set_down_balloon(&mut g, c);
    assert_eq!(g.count("balloon"), 0);
    for s in &mut g.s.clients[0].inv.slots {
        *s = Some(ItemStack::new(item("cobblestone"), 64));
    }
    g.c.send(ClientMsg::Tend { id });
    g.press(2, 1, 0.0, 0);
    let seat = g.s.clients[0].state.ride.expect("aboard");
    assert_eq!((seat.ride, seat.place), (id, 0));

    // Without coal the fire won't light.
    g.press(1, 0, 0.0, buttons::JUMP);
    g.press(20, 0, 0.0, 0);
    assert!(!g.s.rides[&id].lit && g.s.rides[&id].body.on_ground);

    // Twelve pieces are plenty, put in from the pack.
    g.s.clients[0].inv.slots[0] = Some(ItemStack::new(item("coal"), 12));
    g.act(InvAction::Open(Window::Hold(id, oc_core::RideKind::Balloon)));
    g.act(InvAction::Click { slot: SlotRef::Inv(0), button: Button::Left, shift: true });
    g.act(InvAction::Close);
    assert_eq!(g.count("coal"), 0);
    g.press(1, 0, 0.0, buttons::JUMP);
    g.press(20, 0, 0.0, 0);
    assert!(g.s.rides[&id].lit && !g.s.rides[&id].body.on_ground);
    let mut ticks = 20;
    while me_at(&g).y < home.y + 10.0 && ticks < 20 * 260 {
        let y = me_at(&g).y;
        g.press(1, 0, 0.0, 0);
        if me_at(&g).y == y {
            // The land above isn't there yet.
            std::thread::sleep(Duration::from_millis(2));
        } else {
            ticks += 1;
        }
    }
    let (me, secs) = (me_at(&g), ticks / 20);
    assert!(me.y >= home.y + 10.0, "only got to {me} in {secs} s");
    assert!((150..240).contains(&secs), "it took {secs} s");
    assert_eq!(g.count("cobblestone"), 35 * 64);
    assert!(g.s.clients[0].vitals.health > 19.0);
    let r = &g.s.rides[&id];
    assert!(r.hold[0].is_some_and(|s| s.count >= 1), "from {ground} to {me} in {secs} s took all but {} s of it", r.fire);
}

#[test]
fn everyone_sees_who_rides_and_only_an_empty_ride_comes_apart() {
    let mut g = Game::new();
    let c = g.floor();
    let f = friend(&mut g, "f");
    let id = set_down_balloon(&mut g, c + IVec3::X * 4);
    let board = |g: &mut Game, ci: usize| g.s.board(ci, id);
    board(&mut g, 0);
    g.tick(2);
    let news = heard(&f);
    assert!(news.iter().any(|m| matches!(m, ServerMsg::EntitySpawn { id: i, .. } if *i == id)));
    assert!(news.iter().any(|m| matches!(m, ServerMsg::BodyMoves(l) if l.iter().any(|(_, p)| p.ride.is_some_and(|s| s.ride == id)))));

    // It's taken, and can't be pulled out from under anyone.
    let fi = g.s.clients.iter().position(|c| c.name == "f").unwrap();
    board(&mut g, fi);
    g.s.strike_ride(fi, id);
    assert!(g.s.clients[fi].state.ride.is_none() && g.s.rides.contains_key(&id));

    // Out, onto the floor beside it.
    g.s.get_out(0);
    let me = me_at(&g);
    let gone = (me - g.s.rides[&id].body.pos).with_y(0.0).length();
    assert!((1.0..2.5).contains(&gone) && (me.y - c.y as f64).abs() < 0.01, "stood at {me}");
    g.s.rides.get_mut(&id).unwrap().hold = vec![Some(ItemStack::new(item("coal"), 5)), Some(ItemStack::new(item("cobblestone"), 9))];
    g.act(InvAction::Open(Window::Hold(id, oc_core::RideKind::Balloon)));
    assert_eq!(g.s.clients[0].inv.chest.len(), 2);
    g.s.strike_ride(fi, id);
    g.act(InvAction::Click { slot: SlotRef::Chest(1), button: Button::Left, shift: true });
    assert_eq!(g.count("cobblestone"), 0, "nothing's there twice");
    assert!(g.s.rides.is_empty());
    assert_eq!((g.lying("balloon"), g.lying("coal"), g.lying("cobblestone")), (1, 5, 9));
    g.tick(1);
    assert!(heard(&f).iter().any(|m| matches!(m, ServerMsg::EntityRemove { id: i, .. } if *i == id)));
}

#[test]
fn leaving_the_game_in_mid_air_keeps_your_seat() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    let c = g.floor();
    let id = set_down_balloon(&mut g, c + IVec3::X * 4);
    g.s.rides.get_mut(&id).unwrap().hold[0] = Some(ItemStack::new(item("coal"), 9));
    g.s.board(0, id);
    g.tick(1);
    g.press(1, 0, 0.0, buttons::JUMP);
    g.press(80, 0, 0.0, 0);
    let up = g.s.rides[&id].body.pos;
    assert!(up.y > c.y as f64 + 8.0, "climbed to {up}");

    // It hangs there while its rider is away, with its fire out.
    g.c.send(ClientMsg::Disconnect);
    g.tick(100);
    assert!(g.s.clients.is_empty());
    let kept = g.s.rides[&id].body.pos;
    assert!(kept.distance(up) < 0.5 && !g.s.rides[&id].lit);
    g.s.save(true);
    drop(g);

    let g = Game::join(server(dir.path()), None);
    let seat = g.s.clients[0].state.ride.expect("still aboard");
    let r = &g.s.rides[&seat.ride];
    assert!(r.body.pos.distance(kept) < 0.2 && me_at(&g).distance(kept) < 0.4, "at {}", me_at(&g));
    assert_eq!(r.hold[0].map(|s| s.count), Some(8));

    // On the ground they'd just have got out.
    let mut g = g;
    for _ in 0..1500 {
        g.press(1, 0, 0.0, buttons::SNEAK);
        if g.s.rides[&seat.ride].body.on_ground {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(g.s.rides[&seat.ride].body.on_ground);
    g.s.leave_ride(0);
    assert!(g.s.clients[0].state.ride.is_none() && g.s.rides[&seat.ride].seats == [None]);
}

#[test]
fn a_stutter_doesnt_lose_the_tap_that_opens_a_parachute() {
    let mut g = Game::new();
    g.hold("parachute", 1);
    let up = me_at(&g) + DVec3::Y * 60.0;
    g.go(up);
    g.press(20, 0, 0.0, 0);
    assert!(g.s.clients[0].state.vel.y < -4.0);
    // Half a second arrives at once, with the tap in the middle of what's
    // too much of it.
    for i in 0..30 {
        g.seq += 1;
        let buttons = if (18..21).contains(&i) { buttons::JUMP } else { 0 };
        g.c.send(ClientMsg::Input(InputCmd { seq: g.seq, buttons, ..Default::default() }));
    }
    g.tick(1);
    g.press(4, 0, 0.0, 0);
    assert!(g.s.clients[0].state.parachuting);
}

/// Bad air fills a room in the rock at `c`, five cells wide and three high.
fn foul_room(g: &mut Game, c: IVec3) {
    let cells = (-3..=3).flat_map(|x| (-3..=3).flat_map(move |z| (-1..=4).map(move |y| IVec3::new(x, y, z))));
    let inside = |d: &IVec3| d.x.abs() < 3 && d.z.abs() < 3 && (0..3).contains(&d.y);
    let list: Vec<(IVec3, BlockId)> = cells.map(|d| (c + d, if inside(&d) { BAD_AIR } else { STONE })).collect();
    g.s.set_blocks(&list);
    g.s.teleport(0, c.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
    g.tick(3);
}

#[test]
fn no_flame_lasts_in_bad_air_and_it_fills_what_you_dig() {
    let mut g = Game::new();
    let c = g.floor() + IVec3::Y * 40;
    foul_room(&mut g, c);
    // A torch goes out as it's put up, and won't be lit again.
    let torch = c + IVec3::new(2, 0, 0);
    g.hold("torch", 3);
    g.place(torch - IVec3::Y, IVec3::Y, 0);
    g.tick(3);
    assert_eq!((g.block(torch), g.s.sim.fires.contains_key(&torch)), (TORCH_OUT, false));
    g.hold("flint_and_steel", 1);
    g.seq += 1;
    g.s.handle_use(0, g.seq, torch);
    let news = g.tick(3);
    assert_eq!(g.block(torch), TORCH_OUT);
    assert!(news.iter().any(|m| matches!(m, ServerMsg::Chat { text, .. } if text.contains("too bad for a fire"))));
    // Creative builders' lights go out too, lanterns as well.
    g.s.set_blocks(&[(c + IVec3::new(-2, 0, 2), LANTERN)]);
    g.tick(3);
    assert_eq!(g.block(c + IVec3::new(-2, 0, 2)), LANTERN_OUT);

    // It flows into what's dug beside and below, but never up.
    let (side, under, over) = (c + IVec3::new(3, 0, 1), c + IVec3::new(0, -1, 0), c + IVec3::new(0, 3, 0));
    g.s.set_blocks(&[(side, AIR), (under, AIR), (over, AIR)]);
    g.tick(3);
    assert_eq!([side, under, over].map(|p| g.block(p)), [BAD_AIR, BAD_AIR, AIR]);
    // And nothing burns in a furnace there.
    let f = c + IVec3::new(-2, 0, -2);
    g.s.set_blocks(&[(f, FURNACE)]);
    let slots = &mut g.s.sim.furnaces.entry(f).or_default().slots;
    slots[FURNACE_IN] = Some(ItemStack::new(item("raw_iron"), 1));
    slots[FURNACE_FUEL] = Some(ItemStack::new(item("coal"), 1));
    g.tick(40);
    assert_eq!((g.block(f), g.s.sim.furnaces[&f].slots[FURNACE_FUEL].map(|s| s.count)), (FURNACE, Some(1)));
    // It does nobody any harm.
    let before = g.s.clients[0].vitals.health;
    g.press(100, 0, 0.0, 0);
    assert_eq!(g.s.clients[0].vitals.health, before);
}

#[test]
fn resin_is_taken_from_a_trunk_and_gathers_again() {
    let mut g = Game::new();
    let c = g.floor();
    let trunk = c + IVec3::new(2, 1, 0);
    g.s.set_blocks(&[(trunk - IVec3::Y, LOG), (trunk, RESIN_LOG)]);
    g.hold("cobblestone", 1);
    let other = friend(&mut g, "other");
    g.s.teleport(1, c.as_dvec3() + DVec3::new(-1.5, 0.0, 0.5));
    g.tick(60);
    heard(&other);
    let tap = |g: &mut Game| {
        g.seq += 1;
        g.s.handle_use(0, g.seq, trunk);
        g.tick(1);
    };
    tap(&mut g);
    let got = |g: &Game| g.lying("resin") + g.count("resin");
    let first = got(&g);
    assert!((1..=2).contains(&first) && g.block(trunk) == RESIN_LOG_DRY, "{first} resin");
    assert!(heard(&other).iter().any(|m| matches!(m, ServerMsg::BlockUpdates(u) if u.contains(&(trunk, RESIN_LOG_DRY)))), "a friend sees it's empty");
    tap(&mut g);
    assert_eq!(got(&g), first, "there's no more in it");
    // Ten minutes, give or take a third.
    g.skip(395);
    assert_eq!(g.block(trunk), RESIN_LOG_DRY);
    g.skip(410);
    assert_eq!(g.block(trunk), RESIN_LOG);
}

#[test]
fn a_fallen_towers_chest_is_filled_once() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    let generator = g.s.world.generator();
    let islands = generator.islands();
    let at = islands.stony().find(Area::Crater, glam::DVec2::ZERO).unwrap();
    let chest = islands.stony().old_chest(glam::DVec2::new(at.x, at.z)).unwrap();
    g.go(chest.as_dvec3() + DVec3::new(-1.5, 0.0, 0.5));
    assert!(g.block(chest).is_chest(), "{}", g.block(chest).def().name);
    let open = |g: &mut Game| {
        g.act(InvAction::Open(Window::Chest(chest)));
        g.s.clients[0].inv.chest.iter().flatten().map(|s| s.count as u32).sum::<u32>()
    };
    assert!(open(&mut g) > 20);
    g.s.chests.remove(&chest);
    g.s.save(true);
    drop(g);
    let mut g = Game::join(server(dir.path()), None);
    g.go(chest.as_dvec3() + DVec3::new(-1.5, 0.0, 0.5));
    assert_eq!(open(&mut g), 0, "nobody fills it again");
}
