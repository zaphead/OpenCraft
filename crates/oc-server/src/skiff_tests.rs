//! Flying the hover skiff: how far a charge goes, docks, and what becomes of
//! whoever is aboard.

use std::time::Duration;

use glam::{DVec2, DVec3, IVec3};
use oc_core::blocks::*;
use oc_core::physics::{InputCmd, buttons};
use oc_core::power::PartReading;
use oc_core::skiff::{HOVER, SINK, holds, range};
use oc_core::{BlockId, GameMode, RideKind};
use oc_protocol::{ClientEndpoint, ClientMsg, Connection, RideReport, ServerMsg};

use crate::cannon_tests::until;
use crate::lift_tests::{hang, lift};
use crate::play_tests::{Game, friend, heard, item, me_at, server};
use crate::power_tests::{at, charge, grid};
use crate::rides::Ride;

/// Holds these keys for a tick, looking along `way`, and gives the land a
/// moment to come.
fn steer(g: &mut Game, c: Option<&ClientEndpoint>, way: DVec3, forward: i8, buttons: u8) -> Vec<ServerMsg> {
    let yaw = (-way.x).atan2(-way.z) as f32;
    for _ in 0..3 {
        g.seq += 1;
        let cmd = ClientMsg::Input(InputCmd { seq: g.seq, forward, yaw, buttons, ..Default::default() });
        c.unwrap_or(&g.c).send(cmd);
    }
    g.tick(1)
}

/// A skiff on the floor at `c`, with the first player at its helm.
fn skiff(g: &mut Game, c: IVec3) -> u64 {
    g.go(c.as_dvec3() + DVec3::new(3.0, 0.0, 0.5));
    g.hold("hover_skiff", 1);
    g.place(c - IVec3::Y, IVec3::Y, 0);
    g.tick(2);
    assert_eq!(g.count("hover_skiff"), 0, "no room for it");
    let id = *g.s.rides.iter().find(|(_, r)| r.kind == RideKind::Skiff).expect("a skiff").0;
    assert_eq!(g.s.rides[&id].fire, 0.0, "a new one is flat");
    g.s.board(0, id);
    g.tick(1);
    assert_eq!(g.s.clients[0].state.ride.map(|s| (s.ride, s.place)), Some((id, 0)));
    id
}

fn body(g: &Game, id: u64) -> (DVec3, f64) {
    (g.s.rides[&id].body.pos, g.s.rides[&id].fire)
}

/// Flies to over a place, at a height, and says how much that took.
fn fly_to(g: &mut Game, id: u64, to: DVec2, high: f64) -> f64 {
    let before = body(g, id).1;
    for _ in 0..12_000 {
        let (p, _) = body(g, id);
        let way = DVec3::new(to.x - p.x, 0.0, to.y - p.z);
        if way.length() < 12.0 {
            return before - body(g, id).1;
        }
        // High enough before its rim, and not up against its underside.
        let on = high - p.y <= (way.length() - 300.0).max(0.0) / 16.0 * 5.0;
        steer(g, None, way, on as i8, if p.y < high { buttons::JUMP } else { 0 });
        if body(g, id).0 == p {
            // The land ahead isn't there yet.
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    panic!("it never got to {to}: {} with {} Wh", body(g, id).0, body(g, id).1);
}

#[test]
fn a_charge_reaches_a_great_island_and_comes_back_but_not_much_further() {
    let mut g = Game::new();
    let c = g.floor();
    let id = skiff(&mut g, c);
    g.s.rides.get_mut(&id).unwrap().fire = holds() as f64;
    let home = me_at(&g);
    let reach = DVec2::splat(1100.0);
    let mut great: Vec<_> = g.s.world.generator().islands().isles_in(-reach, reach).into_iter().filter(|i| i.great && !i.home).collect();
    great.sort_by(|a, b| a.center.length().total_cmp(&b.center.length()));
    let (near, far) = (&great[1], &great[3]);
    let start = DVec2::new(home.x, home.z);
    // High enough for its hills.
    let high = near.base.max(home.y as i32) as f64 + 60.0;
    let out = fly_to(&mut g, id, near.center, high);
    let back = fly_to(&mut g, id, start, high);
    let left = body(&g, id).1;
    println!("{:.0} blocks off and {:.0} up: {out:.0} Wh there, {back:.0} back, {left:.0} left", near.center.distance(start), high - home.y);
    assert!((50.0..500.0).contains(&left), "{left} left");
    assert!(range(left as f32) < near.center.length() * 2.0, "but not for another");
    // Even the fourth is within a charge, there and back.
    let climb = ((far.base as f64 - home.y).max(0.0) + 60.0) / 5.0 / 50.0 * 100.0;
    assert!(far.center.length() * 2.0 / range(1.0) + climb < holds() as f64, "{} off", far.center.length());
}

#[test]
fn a_dock_fills_it_from_the_grid_and_it_stays_filled() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    let c = g.floor();
    let (dock, bat) = (c, c + at(-4, 0, 0));
    g.build([(dock, SKIFF_DOCK), (bat, BIG_BATTERY)]);
    g.build((-3..0).map(|x| (c + at(x, 0, 0), BlockId::wire(1 << 3))));
    g.tick(2);
    charge(&mut g, bat, 3000.0);
    let id = skiff(&mut g, c + IVec3::Y);
    until(&mut g, "sitting on the dock", 60, |g| body(g, id).0.y == c.y as f64 + 0.25 && g.s.rides[&id].fire > 0.0);
    g.s.rides.get_mut(&id).unwrap().fire = 0.0;
    charge(&mut g, bat, 3000.0);
    g.press(1000, 0, 0.0, 0);
    // 200 W for an hour.
    assert!((body(&g, id).1 - 200.0).abs() < 2.0, "{}", body(&g, id).1);
    assert_eq!((grid(&g, bat).demand, g.block(dock)), (200.0, SKIFF_DOCK.with_skiff(Some(false))));
    match g.s.reading(dock).unwrap().part {
        PartReading::Charger { draws: 200.0, tool: Some((i, share)) } => assert!(i == item("hover_skiff") && (share - 0.2).abs() < 0.01),
        r => panic!("{r:?}"),
    }
    // What the battery gives is what it gets.
    assert!((g.s.sim.power.parts[&bat].charge + body(&g, id).1 - 3000.0).abs() < 1.0);
    let news = g.press(30, 0, 0.0, 0);
    assert!(news.iter().any(|m| matches!(m, ServerMsg::Riding(RideReport::Skiff { down: true, dock: Some(p), level: Some(1.0), .. }) if *p == dock)), "{news:?}");
    g.s.save(true);
    let had = body(&g, id).1;
    drop(g);
    let mut g = Game::join(server(dir.path()), None);
    let id = *g.s.rides.keys().next().expect("the skiff again");
    assert!((body(&g, id).1 - had).abs() < 1.0 && g.s.rides[&id].dock() == Some(dock));
    g.go(c.as_dvec3() + DVec3::new(3.0, 0.0, 0.5));
    g.press(4000, 0, 0.0, 0);
    assert_eq!((body(&g, id).1, grid(&g, bat).demand), (holds() as f64, 0.0), "full, it draws nothing");
    assert_eq!(g.block(dock), SKIFF_DOCK.with_skiff(Some(true)));
    // Off it goes, and the dock is free again.
    g.s.board(0, id);
    for _ in 0..40 {
        steer(&mut g, None, DVec3::Z, 1, 0);
    }
    assert!(body(&g, id).0.z > c.z as f64 + 6.0 && g.s.rides[&id].wired.is_none());
    assert_eq!(g.block(dock), SKIFF_DOCK);
    assert!(g.s.rides[&id].dock() == Some(dock), "but it's remembered");
    // Taken apart it can go into a pack, but its charge can't.
    g.s.get_out(0);
    g.press(60, 0, 0.0, 0);
    let p = body(&g, id).0;
    g.go(p + DVec3::X * 2.5);
    g.s.strike_ride(0, id);
    g.tick(30);
    assert_eq!(g.lying("hover_skiff") + g.count("hover_skiff"), 1);
}

#[test]
fn two_go_along_and_either_can_steer() {
    let mut g = Game::new();
    let c = g.floor();
    let id = skiff(&mut g, c);
    g.s.rides.get_mut(&id).unwrap().fire = holds() as f64;
    let f = friend(&mut g, "f");
    let fi = g.s.clients.iter().position(|c| c.name == "f").unwrap();
    g.s.clients[fi].state.pos = body(&g, id).0 + DVec3::X * 2.0;
    f.send(ClientMsg::Tend { id });
    g.tick(2);
    assert_eq!(g.s.clients[fi].state.ride.map(|s| s.place), Some(1));
    heard(&f);
    // Up, and off the island.
    for _ in 0..200 {
        steer(&mut g, None, DVec3::X, 0, buttons::JUMP);
    }
    let up = body(&g, id).0;
    assert!(up.y > c.y as f64 + 40.0);
    assert!((g.s.clients[fi].state.pos - up).length() < 1.5 && (me_at(&g) - up).length() < 1.5);
    let seen = heard(&f);
    assert!(seen.iter().any(|m| matches!(m, ServerMsg::RideMoves { moves, .. } if moves.iter().any(|(i, _)| *i == id))));
    assert!(seen.iter().any(|m| matches!(m, ServerMsg::Riding(RideReport::Skiff { down: false, draws, .. }) if *draws == 200.0)));
    // The one behind can't steer, until the other jumps off.
    let hold = body(&g, id).0;
    for _ in 0..20 {
        steer(&mut g, Some(&f), DVec3::X, 1, 0);
        g.press(1, 0, 0.0, 0);
    }
    assert!((body(&g, id).0 - hold).with_y(0.0).length() < 0.1);
    g.s.get_out(0);
    g.tick(2);
    assert_eq!((g.s.clients[fi].state.ride.map(|s| s.place), g.s.clients[0].state.ride), (Some(0), None));
    let from = body(&g, id).0;
    for _ in 0..40 {
        steer(&mut g, Some(&f), DVec3::X, 1, 0);
    }
    assert!(body(&g, id).0.x > from.x + 10.0, "{} from {from}", body(&g, id).0);
    // Somebody gets on behind, and has the helm if the other leaves the game.
    let at = body(&g, id).0;
    g.s.clients[0].state.pos = at + DVec3::X * 2.0;
    g.s.board(0, id);
    assert_eq!(g.s.clients[0].state.ride.map(|s| s.place), Some(1));
    let gone = g.s.clients[fi].name.clone();
    g.s.clients[fi].disconnected = true;
    g.s.rides.get_mut(&id).unwrap().body.vel = DVec3::ZERO;
    steer(&mut g, None, DVec3::Z, 1, 0);
    assert_eq!((g.s.clients[0].state.ride.map(|s| s.place), g.s.rides[&id].seats[1].as_deref()), (Some(0), Some(gone.as_str())));
    let from = body(&g, id).0;
    for _ in 0..40 {
        steer(&mut g, None, DVec3::Z, 1, 0);
    }
    assert!(body(&g, id).0.z > from.z + 10.0);
    // With nobody left it waits up there, and draws nothing.
    let left = body(&g, id);
    g.s.clients[0].disconnected = true;
    for _ in 0..60 {
        g.s.tick_once();
    }
    assert_eq!(body(&g, id), left);
    assert!(g.s.rides[&id].seats.iter().all(Option::is_some));
}

#[test]
fn flat_over_nothing_it_brings_you_down_alive() {
    let mut g = Game::new();
    g.mode(GameMode::Survival);
    // Off the edge of home, over the stony ground.
    let islands = g.s.world.generator();
    let islands = islands.islands();
    let open = |x: i32| islands.isles_in(DVec2::new(x as f64 - 30.0, -30.0), DVec2::new(x as f64 + 30.0, 30.0)).is_empty();
    let x = (26..).map(|i| i * 16).find(|x| open(*x)).unwrap() as f64;
    let ground = islands.stony().height(x as i32, 0) as f64;
    g.go(DVec3::new(x, ground + 200.0, 0.5));
    let mut r = Ride::new(RideKind::Skiff, DVec3::new(x, ground + 200.0, 0.5), 0.0);
    r.fire = 0.4;
    r.seats[0] = Some(g.s.clients[0].name.clone());
    let id = g.s.add_ride(r);
    g.s.clients[0].state.ride = Some(oc_core::Seat { ride: id, place: 0 });
    let mut fastest: f64 = 0.0;
    let mut last = body(&g, id).0.y;
    until(&mut g, "the ground", 4000, |g| {
        let y = body(g, id).0.y;
        fastest = fastest.max(last - y);
        last = y;
        g.s.rides[&id].body.on_ground
    });
    assert!(fastest <= SINK * 0.05 + 1e-6, "it fell {fastest} in a tick");
    assert_eq!((body(&g, id).1, g.s.clients[0].vitals.health), (0.0, 20.0));
    // With a charge again it hovers down here, and no more than that.
    g.s.rides.get_mut(&id).unwrap().fire = 500.0;
    let low = body(&g, id).0.y;
    for _ in 0..200 {
        steer(&mut g, None, DVec3::Z, 0, buttons::JUMP);
    }
    let y = body(&g, id).0.y;
    assert!((y - low - HOVER).abs() < 0.5, "from {low} to {y}");
    // Stepping out of it as it hovers is safe.
    g.s.get_out(0);
    g.press(60, 0, 0.0, 0);
    assert!(g.s.clients[0].vitals.health == 20.0 && (me_at(&g).y - low).abs() < 3.0);
}

#[test]
fn a_lift_takes_it_down_and_up_again() {
    let mut g = Game::new();
    let winch = lift(&mut g, 60, 3);
    let id = hang(&mut g, winch, 8);
    let top = g.s.rides[&id].body.pos;
    let mut r = Ride::new(RideKind::Skiff, top + DVec3::Y * oc_core::lift::FLOOR, 0.0);
    r.fire = 800.0;
    let skiff = g.s.add_ride(r);
    g.press(20, 0, 0.0, 0);
    g.s.board(0, skiff);
    // Hovering over the platform is as good as standing on it.
    for _ in 0..40 {
        steer(&mut g, None, DVec3::Z, 0, buttons::JUMP);
    }
    steer(&mut g, None, DVec3::Z, 0, buttons::SNEAK);
    let up = g.s.rides[&skiff].body.pos.y;
    let f = friend(&mut g, "f");
    let fi = g.s.clients.iter().position(|c| c.name == "f").unwrap();
    g.s.clients[fi].state.pos = winch.as_dvec3() + DVec3::new(3.5, -4.0, 0.5);
    g.s.send_lift(fi, id);
    until(&mut g, "the lift", 4000, |g| g.s.rides[&id].lift().unwrap().to.is_some());
    until(&mut g, "the bottom", 4000, |g| g.s.rides[&id].lift().unwrap().to.is_none());
    let down = g.s.rides[&skiff].body.pos.y;
    assert!((up - down - 60.0).abs() < 3.0, "from {up} to {down}");
    assert!((me_at(&g).y - down).abs() < 1.5 && g.s.aloft.is_empty());
    drop(f);
}
