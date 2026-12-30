//! Playing with the cannon: people and bags fired, and set down again.

use std::time::Duration;

use glam::{DVec3, IVec3};
use oc_core::blocks::*;
use oc_core::cannon::{Aim, BAG, CARGO, NOTCHES, POWDER};
use oc_core::physics::buttons;
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ChunkPos, GameMode, InvAction, ItemStack, RideKind, Window};
use oc_protocol::{ClientMsg, Connection, Load, NOTHING, RideReport, SURVEY, ServerMsg};

use crate::cannon::More;
use crate::play_tests::{Game, friend, heard, item, me_at, server};

/// Puts a cannon down in the open in the stony world, near under home, with
/// the player at it. Returns which it is.
fn below(g: &mut Game) -> u64 {
    let (x, z) = (420, 0);
    let ground = g.s.world.generator().islands().stony().height(x, z);
    let c = IVec3::new(x, ground + 2, z);
    g.go(c.as_dvec3() + DVec3::new(3.0, 1.0, 0.5));
    let cells = (-5..=5).flat_map(|z| (-5..=5).flat_map(move |x| (-1..12).map(move |y| (c + IVec3::new(x, y, z), if y < 0 { STONE } else { AIR }))));
    g.s.set_blocks(&cells.collect::<Vec<_>>());
    g.go(c.as_dvec3() + DVec3::new(3.0, 0.0, 0.5));
    set_down(g, c)
}

fn set_down(g: &mut Game, c: IVec3) -> u64 {
    g.hold("cannon", 1);
    g.place(c - IVec3::Y, IVec3::Y, 0);
    g.tick(2);
    let id = *g.s.rides.iter().find(|(_, r)| r.kind == RideKind::Cannon).expect("a cannon").0;
    g.s.board(0, id);
    g.tick(2);
    assert_eq!(g.s.clients[0].state.ride.unwrap().ride, id);
    id
}

pub(crate) fn aim(g: &mut Game, id: u64, turn: u16, tilt: u16, power: u8) {
    g.s.rides.get_mut(&id).unwrap().more = More::Cannon(Aim { turn: turn * NOTCHES, tilt: tilt * NOTCHES, power });
}

pub(crate) fn load(g: &mut Game, id: u64, slot: usize, name: &str, n: u8) {
    g.s.rides.get_mut(&id).unwrap().hold[slot] = Some(ItemStack::new(item(name), n));
}

/// Lets time pass till something's so. Land takes real time to load.
pub(crate) fn until(g: &mut Game, what: &str, ticks: usize, mut so: impl FnMut(&Game) -> bool) -> (usize, Vec<ServerMsg>) {
    let mut news = Vec::new();
    for i in 0..ticks {
        if so(g) {
            return (i, news);
        }
        news.extend(g.press(1, 0, 0.0, 0));
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("it never came to {what}");
}

fn bag(g: &Game) -> Option<(u64, DVec3, bool)> {
    g.s.rides.iter().find(|(_, r)| r.kind == RideKind::Bag).map(|(id, r)| (*id, r.body.pos, r.more == More::Nothing))
}

#[test]
fn a_bag_fired_from_below_arrives_with_everything_in_it() {
    let mut g = Game::new();
    g.s.sim.sky.clear(0);
    let id = below(&mut g);
    // Home is to the west. Aim over its edge, at the open ground inland.
    let mut rings = Vec::new();
    for round in 0..2 {
        aim(&mut g, id, 275, 82, 89);
        load(&mut g, id, POWDER, "powder", 9);
        load(&mut g, id, BAG, "cargo_bag", 1);
        for i in 0..27 {
            load(&mut g, id, CARGO + i, "cobblestone", 64 - i as u8);
        }
        g.press(1, 0, 0.0, buttons::JUMP);
        assert!(g.s.rides[&id].lit);
        let (fuse, news) = until(&mut g, "a shot", 400, |g| bag(g).is_some());
        assert!(fuse >= 19 && news.iter().any(|m| matches!(m, ServerMsg::Bang { .. })));
        assert!(g.s.rides[&id].hold.iter().all(Option::is_none), "it's all gone");
        assert_eq!(g.s.clients[0].state.ride.map(|s| s.ride), Some(id), "who fired it stays");
        let (_, r) = g.s.rides.iter().find(|(_, r)| r.kind == RideKind::Bag).unwrap();
        let More::Flight(f) = &r.more else { panic!() };
        let ring = f.ring;
        assert!(ring.y > 980.0, "it's aimed at {ring}");
        let (ticks, _) = until(&mut g, "a landing", 20 * 120, |g| bag(g).unwrap().2);
        let (b, at, _) = bag(&g).unwrap();
        assert!((20 * 20..20 * 60).contains(&ticks), "it took {ticks} ticks");
        assert!((at - ring).with_y(0.0).length() < 1.0 && (at.y - ring.y).abs() < 2.0, "round {round}: {at} for {ring}");
        rings.push(ring);
        // Nothing keeps that land loaded any more, and it's there when
        // somebody comes.
        g.tick(40);
        assert!(g.s.world.block(at.floor().as_ivec3()).is_none());
        g.s.unseat(0);
        g.go(at + DVec3::new(1.5, 1.0, 0.0));
        g.act(InvAction::Open(Window::Hold(b, RideKind::Bag)));
        let there: Vec<_> = g.s.clients[0].inv.chest.iter().flatten().map(|s| s.count).collect();
        assert_eq!(there, (0..27).map(|i| 64 - i).collect::<Vec<u8>>());
        g.act(InvAction::Close);
        g.s.strike_ride(0, b);
        assert!(bag(&g).is_none());
        assert_eq!(g.lying("cargo_bag"), 1);
        g.s.items.map.clear();
        let c = g.s.rides[&id].body.pos;
        g.go(c + DVec3::X * 2.0);
        g.s.board(0, id);
        g.tick(1);
    }
    assert_eq!(rings[0], rings[1], "the same settings land in the same ring");
}

#[test]
fn you_fly_home_and_land_as_well_as_your_parachute_lets_you() {
    for parachute in [true, false] {
        let mut g = Game::new();
        g.s.sim.sky.clear(0);
        let id = below(&mut g);
        aim(&mut g, id, 275, 82, 89);
        g.s.clients[0].inv.slots.fill(None);
        // Not enough yet.
        load(&mut g, id, POWDER, "powder", 8);
        g.press(1, 0, 0.0, buttons::JUMP);
        assert!(!g.s.rides[&id].lit);
        load(&mut g, id, POWDER, "powder", 11);
        if parachute {
            g.hold("parachute", 1);
        }
        g.press(2, 0, 0.0, 0);
        g.press(1, 0, 0.0, buttons::JUMP);
        let shot = |g: &Game| g.s.clients[0].state.ride.and_then(|s| g.s.rides.get(&s.ride)).is_some_and(|r| r.kind == RideKind::Shot);
        until(&mut g, "being fired", 400, shot);
        assert_eq!(g.s.rides[&id].hold[POWDER].map(|s| s.count), Some(2));
        // Right after the shot there's no getting out, by parachute or
        // otherwise.
        g.press(1, 0, 0.0, buttons::JUMP);
        g.c.send(ClientMsg::GetOut);
        g.press(3, 0, 0.0, 0);
        assert!(shot(&g));
        if parachute {
            until(&mut g, "the top", 20 * 40, |g| me_at(g).y > 1080.0);
            let (_, news) = until(&mut g, "coming down", 20 * 20, |g| {
                let s = g.s.clients[0].state.ride.unwrap();
                g.s.rides[&s.ride].body.vel.y < -2.0
            });
            assert!(news.iter().any(|m| matches!(m, ServerMsg::Riding(RideReport::Shot { over: true }))));
            g.press(1, 0, 0.0, buttons::JUMP);
            assert!(!shot(&g) && g.s.clients[0].state.parachuting);
            assert!(!g.s.rides.values().any(|r| r.kind == RideKind::Shot), "nothing's left of it");
            until(&mut g, "the ground", 20 * 60, |g| g.s.clients[0].state.on_ground);
            assert!(me_at(&g).y > 980.0 && g.s.clients[0].vitals.health > 19.0, "at {}", me_at(&g));
        } else {
            let wake = DVec3::from_array(g.s.meta.spawn);
            let (_, news) = until(&mut g, "the ground", 20 * 60, |g| !shot(g));
            assert!(me_at(&g).distance(wake) < 3.0 && news.iter().chain(&g.tick(1)).any(|m| matches!(m, ServerMsg::Died { .. })));
        }
    }
}

#[test]
fn a_parachute_opens_on_the_way_up_too() {
    let mut g = Game::new();
    g.s.sim.sky.clear(0);
    let id = below(&mut g);
    aim(&mut g, id, 275, 82, 89);
    load(&mut g, id, POWDER, "powder", 9);
    g.hold("parachute", 1);
    g.press(2, 0, 0.0, 0);
    g.press(1, 0, 0.0, buttons::JUMP);
    until(&mut g, "going up", 400, |g| me_at(g).y > 300.0);
    g.press(1, 0, 0.0, buttons::JUMP);
    let from = me_at(&g);
    let me = &g.s.clients[0].state;
    assert!(me.parachuting && me.ride.is_none() && me.vel.y > 50.0, "{:?}", me.vel);
    // It slows down gently, and then sinks.
    g.press(20 * 6, 0, 0.0, 0);
    let me = &g.s.clients[0].state;
    assert!(me.parachuting && (-4.5..-3.5).contains(&me.vel.y), "{:?}", me.vel);
    assert!((20.0..90.0).contains(&(me.pos.y - from.y)), "from {from} to {}", me.pos);
}

#[test]
fn a_short_shot_hurts_as_a_fall_does_and_water_softens_it() {
    let mut g = Game::new();
    let id = below(&mut g);
    // Straight up on one piece comes down as fast as it left: 45 blocks a
    // second, as from a fall of 32. A little cannon can't miss itself, so it
    // is aimed a bit to the side.
    aim(&mut g, id, 0, 88, 11);
    load(&mut g, id, POWDER, "powder", 2);
    let c = g.s.rides[&id].body.pos.floor().as_ivec3();
    let pool = |b: BlockId| (-9..=9).flat_map(move |z| (-9..=9).flat_map(move |x| (-6..12).map(move |y| (c + IVec3::new(x, y, z - 14), if y < -5 || x.abs() == 9 && y < 0 || (z == 9 || z == -9) && y < 0 { STONE } else if y < 0 { b } else { AIR })))).collect::<Vec<_>>();
    g.s.set_blocks(&pool(WATER));
    g.press(1, 0, 0.0, buttons::JUMP);
    let flying = |g: &Game| g.s.clients[0].state.ride.is_some_and(|s| s.ride != id);
    until(&mut g, "a shot", 200, flying);
    until(&mut g, "a splash", 400, |g| !flying(g));
    g.press(20, 0, 0.0, 0);
    let me = &g.s.clients[0];
    assert!(me.state.in_water && me.vitals.health > 19.0, "{} left at {}", me.vitals.health, me.state.pos);
}

#[test]
fn a_cannon_answers_whoever_sits_there_and_everyone_sees_it_fire() {
    let mut g = Game::new();
    let c = g.floor();
    let f = friend(&mut g, "f");
    let id = set_down(&mut g, c + IVec3::X * 4);
    let set = |g: &Game| match g.s.rides[&id].more {
        More::Cannon(aim) => aim,
        _ => panic!(),
    };
    g.c.send(ClientMsg::Aim(Aim { turn: 9000, tilt: 5, power: 199 }));
    let news = g.tick(2);
    assert_eq!(set(&g), Aim { turn: 9000, tilt: 10 * NOTCHES, power: 100 });
    assert!((g.s.rides[&id].body.yaw + std::f32::consts::FRAC_PI_2).abs() < 1e-4);
    assert!(news.iter().any(|m| matches!(m, ServerMsg::Riding(RideReport::Cannon { aim, load: Load::Powder(0), bag: false, locked: false }) if *aim == set(&g))));
    // Locked, it stays as it is till it's unlocked.
    let was = set(&g);
    g.c.send(ClientMsg::LockAim(true));
    g.c.send(ClientMsg::Aim(Aim::default()));
    let news = g.tick(2);
    assert_eq!(set(&g), was);
    assert!(news.iter().any(|m| matches!(m, ServerMsg::Riding(RideReport::Cannon { locked: true, .. }))));
    g.c.send(ClientMsg::LockAim(false));
    g.c.send(ClientMsg::Aim(Aim::default()));
    g.tick(2);
    assert_eq!(set(&g), Aim::default());
    // Somebody else can load it, but not sit there or take it.
    let fi = g.s.clients.iter().position(|c| c.name == "f").unwrap();
    g.s.clients[fi].state.pos = c.as_dvec3() + DVec3::new(6.5, 0.0, 0.5);
    g.s.board(fi, id);
    g.s.strike_ride(fi, id);
    assert!(g.s.clients[fi].state.ride.is_none() && g.s.rides.contains_key(&id));
    g.mode(GameMode::Creative);
    // A wall right in front stops it from being lit.
    aim(&mut g, id, 0, 65, 100);
    let wall = |b| (-3..=1).map(|z| (c + IVec3::new(4, 4, z), b)).collect::<Vec<_>>();
    g.s.set_blocks(&wall(STONE));
    g.press(1, 0, 0.0, buttons::JUMP);
    assert!(!g.s.rides[&id].lit);
    g.s.set_blocks(&wall(AIR));
    // Lit, and put out again.
    for lit in [true, false, true] {
        g.press(2, 0, 0.0, 0);
        g.press(1, 0, 0.0, buttons::JUMP);
        assert_eq!(g.s.rides[&id].lit, lit);
    }
    // Too late to aim now.
    let was = set(&g);
    g.c.send(ClientMsg::Aim(Aim { turn: 0, ..Aim::default() }));
    g.tick(1);
    assert_eq!(set(&g), was);
    heard(&f);
    until(&mut g, "a shot", 600, |g| g.s.clients[0].state.ride.is_some_and(|s| s.ride != id));
    g.tick(2);
    let news = heard(&f);
    assert!(news.iter().any(|m| matches!(m, ServerMsg::Bang { .. })));
    let shot = g.s.clients[0].state.ride.unwrap().ride;
    assert!(news.iter().any(|m| matches!(m, ServerMsg::BodyMoves(l) if l.iter().any(|(_, p)| p.ride.is_some_and(|s| s.ride == shot)))));
    // Now it's free.
    g.s.board(fi, id);
    assert!(g.s.clients[fi].state.ride.is_some());
}

#[test]
fn what_is_in_the_air_when_the_world_is_saved_still_lands() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    let id = below(&mut g);
    aim(&mut g, id, 275, 82, 89);
    load(&mut g, id, POWDER, "powder", 64);
    load(&mut g, id, BAG, "cargo_bag", 1);
    load(&mut g, id, CARGO, "coal", 5);
    let at = g.s.rides[&id].body.pos.floor().as_ivec3() + IVec3::new(4, 0, 4);
    g.s.set_blocks(&[(at, BEACON)]);
    g.press(1, 0, 0.0, buttons::JUMP);
    until(&mut g, "a shot", 400, |g| bag(g).is_some_and(|b| b.1.y > 300.0));
    g.press(1, 0, 0.0, buttons::JUMP);
    until(&mut g, "another", 400, |g| g.s.clients[0].state.ride.is_some_and(|s| s.ride != id) && me_at(g).y > 200.0);
    let me = me_at(&g);
    let settings = g.s.rides[&id].more.clone();
    g.s.rides.get_mut(&id).unwrap().locked = true;
    g.s.shutdown();
    drop(g);

    let mut g = Game::join(server(dir.path()), None);
    assert!(me_at(&g).distance(me) < 40.0, "{} after {me}", me_at(&g));
    let cannon = g.s.rides.values().find(|r| r.kind == RideKind::Cannon).unwrap();
    assert_eq!((&cannon.more, cannon.hold[POWDER].map(|s| s.count)), (&settings, Some(46)));
    assert!(cannon.locked && g.s.rides.values().filter(|r| r.locked).count() == 1);
    assert!(g.s.sim.beacons.contains(&at));
    until(&mut g, "a landing", 20 * 120, |g| bag(g).unwrap().2);
    let (b, at, _) = bag(&g).unwrap();
    assert!(at.y > 980.0 && g.s.rides[&b].hold[0] == Some(ItemStack::new(item("coal"), 5)));
}

#[test]
fn a_beacon_shows_the_ground_around_it_to_whoever_aims() {
    let mut g = Game::new();
    let c = g.floor();
    let b = c + IVec3::new(-3, 0, 2);
    g.hold("beacon", 1);
    g.place(b - IVec3::Y, IVec3::Y, 0);
    g.tick(2);
    assert!(g.block(b) == BEACON && g.s.sim.beacons.contains(&b));
    // It's still known of from far below, where that land isn't loaded.
    below(&mut g);
    assert!(g.s.world.block(b).is_none() || !g.s.clients[0].sent.contains(&ChunkPos::from_block(b)));
    let mut told = None;
    let look = |news: Vec<ServerMsg>, told: &mut Option<Vec<oc_protocol::Survey>>| {
        for m in news {
            if let ServerMsg::Beacons(l) = m {
                *told = Some(l);
            }
        }
    };
    for _ in 0..600 {
        look(g.tick(1), &mut told);
        if told.as_ref().is_some_and(|l| !l.is_empty()) {
            break;
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let l = told.take().unwrap();
    assert_eq!((l.len(), l[0].beacon, l[0].tops.len()), (1, b, (SURVEY * SURVEY) as usize));
    let top = |l: &[oc_protocol::Survey], p: IVec3| l[0].tops[((p.z - l[0].corner.y) * SURVEY + p.x - l[0].corner.x) as usize];
    assert_eq!(top(&l, c + IVec3::new(5, 0, 5)), ((c.y - 1) as i16, STONE));
    assert!(l[0].tops.iter().all(|(y, _)| *y == NOTHING || *y > 900));
    // It's told of again when that changes, and forgotten once it's gone.
    let p = c + IVec3::new(5, 0, 5);
    g.s.set_blocks(&[(p, PLANKS)]);
    for _ in 0..40 {
        look(g.tick(1), &mut told);
    }
    assert_eq!(top(told.as_ref().unwrap(), p), (c.y as i16, PLANKS));
    g.s.set_blocks(&[(b, AIR)]);
    for _ in 0..40 {
        look(g.tick(1), &mut told);
    }
    assert!(told.unwrap().is_empty() && g.s.sim.beacons.is_empty());
}

#[test]
fn the_ground_under_a_beacon_stays_loaded_while_somebody_aims() {
    let mut g = Game::new();
    let c = g.floor();
    // On a tall tower, with the ground far below its own chunk.
    let b = c + IVec3::Y * 100;
    g.s.teleport(0, b.as_dvec3() + DVec3::new(0.5, 1.0, 0.5));
    until(&mut g, "the sky up there", 600, |g| g.s.world.block(b).is_some());
    g.s.set_blocks(&[(b - IVec3::Y, STONE), (b, BEACON)]);
    g.tick(2);
    assert!(g.s.sim.beacons.contains(&b));
    below(&mut g);
    let told = |news: &[ServerMsg]| news.iter().any(|m| matches!(m, ServerMsg::Beacons(l) if l.iter().any(|s| s.beacon == b)));
    let mut ready = false;
    for _ in 0..2000 {
        ready |= told(&g.tick(1));
        if ready {
            break;
        }
        std::thread::sleep(Duration::from_millis(1));
    }
    assert!(ready, "never told of it");
    // Or it would load again and again, and on a slow computer never all at once.
    let gone = (0..100).filter(|_| {
        g.tick(1);
        g.s.world.block(c - IVec3::Y).is_none()
    });
    assert_eq!(gone.count(), 0, "ticks without the ground");
}

#[test]
fn a_cannon_set_in_coarse_notches_still_points_the_same_way() {
    // West, 85 degrees up, as versions before the ninth saved it.
    let mut m = More::Cannon(Aim { turn: 5400, tilt: 1700, power: 9 });
    m.finer();
    m.in_percent();
    let More::Cannon(aim) = m else { panic!() };
    assert_eq!((aim.turn_degrees(), aim.tilt_degrees(), aim.power), (270.0, 85.0, 100));
}
