//! Riding the lift: how long it takes, who and what it carries, and what
//! stops it.

use std::time::Duration;

use glam::{DVec2, DVec3, IVec3};
use oc_core::blocks::*;
use oc_core::entity::Animal;
use oc_core::lift::{self, FLOOR, GAIN};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, GameMode, InvAction, ItemStack, RideKind, Window};
use oc_protocol::{ClientMsg, Connection, RideReport, ServerMsg};

use crate::cannon::More;
use crate::play_tests::{Game, friend, heard, item, me_at, server};
use crate::rides::Ride;

const DT: f64 = 0.05;

fn wire() -> BlockId {
    BlockId::wire(1 << 3)
}

/// A winch over a hole in a floor, with nothing under it for so many blocks
/// and then a landing in another floor, or with that left out. The player
/// stands at the top, beside the hole. Batteries line the way to the winch:
/// each gives 200 W.
pub(crate) fn lift(g: &mut Game, deep: i32, batteries: usize) -> IVec3 {
    // Where no island is overhead.
    let land = g.s.world.generator();
    let islands = land.islands();
    let open = |x: i32| islands.isles_in(DVec2::new(x as f64 - 30.0, -30.0), DVec2::new(x as f64 + 30.0, 30.0)).is_empty();
    let (x, z) = ((26..).map(|i| i * 16).find(|x| open(*x)).unwrap(), 0);
    let ground = islands.stony().height(x, z) + 30;
    let landing = IVec3::new(x, ground, z);
    let winch = landing + IVec3::Y * (1 + deep + lift::HANGS);
    let floor = |c: IVec3| (-6..=6).flat_map(move |z| (-6..=6).map(move |x| c + IVec3::new(x, 0, z)));
    g.go(landing.as_dvec3() + DVec3::new(4.5, 2.0, 0.5));
    let clear = (0..6).flat_map(|y| floor(landing + IVec3::Y * y).map(move |p| (p, if y == 0 { STONE } else { AIR })));
    g.s.set_blocks(&clear.collect::<Vec<_>>());
    g.s.set_blocks(&[(landing, LIFT_LANDING)]);
    g.go(winch.as_dvec3() + DVec3::new(4.5, 1.0, 0.5));
    let hole = |p: IVec3| (p - winch).with_y(0).abs().max_element() <= 1;
    let top: Vec<_> = floor(winch - IVec3::Y * 5).filter(|p| !hole(*p)).map(|p| (p, STONE)).collect();
    g.s.set_blocks(&top);
    let row = (1..=8).map(|x| (winch + IVec3::new(x, 0, 0), wire()));
    let under = (1..=8).map(|x| (winch + IVec3::new(x, -1, 0), if x > 1 { STONE } else { PLANKS }));
    let cells = (0..batteries as i32).map(|i| (winch + IVec3::new(2 + i, 0, 1), SMALL_BATTERY));
    // Nothing may hang in the shaft: the wire goes along the winch's own
    // height, on a beam that starts beside it.
    let all: Vec<_> = under.filter(|(p, _)| p.x > winch.x + 1).chain(row.filter(|(p, _)| p.x > winch.x + 1)).chain(cells).collect();
    g.s.set_blocks(&all);
    g.s.set_blocks(&[(winch + IVec3::X, BlockId::wire(1 << 2)), (winch + IVec3::new(1, 1, 0), STONE), (winch + IVec3::new(2, 1, 0), STONE), (winch + IVec3::new(2, 0, 0), BlockId::wire(1 << 2 | 1 << 3)), (winch, LIFT_WINCH)]);
    g.tick(2);
    for p in g.s.sim.power.parts.clone().keys() {
        if g.block(*p).family() == SMALL_BATTERY {
            g.s.sim.power.parts.get_mut(p).unwrap().charge = 600.0;
        }
    }
    g.go(winch.as_dvec3() + DVec3::new(3.5, -4.0, 0.5));
    winch
}

/// Hangs a platform and puts cable in, by hand.
pub(crate) fn hang(g: &mut Game, winch: IVec3, cable: u8) -> u64 {
    g.hold("lift_platform", 1);
    g.s.handle_use(0, 1, winch);
    g.tick(2);
    assert!(g.s.clients[0].state.mode == GameMode::Creative || g.count("lift_platform") == 0);
    let id = *g.s.rides.iter().find(|(_, r)| r.kind == RideKind::Lift).expect("a platform").0;
    if cable > 0 {
        g.hold("cable", cable);
        g.s.handle_use(0, 1, winch);
        g.tick(1);
    }
    id
}

fn body(g: &Game, id: u64) -> (f64, f64, bool) {
    let r = &g.s.rides[&id];
    (r.body.pos.y, r.body.vel.y, r.lift().unwrap().to.is_some())
}

pub(crate) fn stand(g: &mut Game, ci: usize, id: u64, dx: f64, dz: f64) {
    let at = g.s.rides[&id].body.pos + DVec3::new(dx, FLOOR, dz);
    g.s.teleport(ci, at);
}

fn told(news: &[ServerMsg], what: &str) -> bool {
    news.iter().any(|m| matches!(m, ServerMsg::Chat { text, .. } if text.contains(what)))
}

fn said(news: &[ServerMsg]) -> Vec<&str> {
    news.iter().filter_map(|m| if let ServerMsg::Chat { text, .. } = m { Some(text.as_str()) } else { None }).collect()
}

/// Ticks till it stands still again, checking on the way that nothing jolts.
/// Returns the seconds it was under way, and what was heard.
pub(crate) fn ride(g: &mut Game, id: u64) -> (f64, Vec<ServerMsg>) {
    let (mut news, mut ticks) = (Vec::new(), 0);
    let mut before = body(g, id);
    for _ in 0..6000 {
        news.extend(g.press(1, 0, 0.0, 0));
        let now = body(g, id);
        if now.2 {
            ticks += 1;
            assert!((now.1 - before.1).abs() <= GAIN * DT + 1e-6, "a jolt at {}: {} to {}", now.0, before.1, now.1);
            assert!((now.0 - before.0 - now.1 * DT).abs() < 1e-6);
        } else if ticks > 0 {
            return (ticks as f64 * DT, news);
        }
        before = now;
        std::thread::sleep(Duration::from_millis(1));
    }
    panic!("it never got there: {:?}, {:?}", body(g, id), said(&news));
}

#[test]
fn a_thousand_blocks_take_27_seconds_with_everybody_aboard() {
    let mut g = Game::new();
    g.s.sim.sky.clear(0);
    let winch = lift(&mut g, 1000, 5);
    let id = hang(&mut g, winch, 64);
    assert_eq!(g.count("lift_platform") + g.count("cable"), 0);
    let top = g.s.rides[&id].body.pos;
    assert_eq!(top, lift::place(winch, winch.y as f64 - 4.0));
    assert_eq!(lift::cells(winch, winch.y - 4).filter(|p| g.block(*p) == LIFT_FLOOR).count(), 9);
    // Two people, a cow, a dropped thing, somebody's pack and a cargo bag.
    let other = friend(&mut g, "b");
    stand(&mut g, 0, id, 0.6, 0.9);
    stand(&mut g, 1, id, -1.3, -0.2);
    let cow = g.s.add_animal(Animal::Cow, top + DVec3::new(-0.5, FLOOR, -1.0), false);
    // It might walk off before they leave.
    g.s.animals.get_mut(&cow).unwrap().stay(10_000);
    g.s.drop_block_item((top + DVec3::new(0.0, 0.3, -0.6)).floor().as_ivec3(), ItemStack::new(item("egg"), 3));
    g.s.add_bag(top + DVec3::new(1.0, 1.0, -1.0), vec![ItemStack::new(item("dirt"), 1)], false, None);
    let mut cargo = Ride::new(RideKind::Bag, top + DVec3::new(-0.9, FLOOR, 1.0), 0.0);
    cargo.hold[3] = Some(ItemStack::new(item("raw_iron"), 64));
    let cargo = g.s.add_ride(cargo);
    g.s.items.map.values_mut().filter(|e| e.stack.item == item("egg")).for_each(|e| {
        (e.pickup_delay, e.body.vel) = (9000, DVec3::ZERO);
    });
    g.press(30, 0, 0.0, 0);
    let stood = [0, 1].map(|ci| g.s.clients[ci].state.pos);
    assert!(stood.iter().all(|p| (p.y - top.y - FLOOR).abs() < 1e-6), "they stand on it: {stood:?}");
    let thing = *g.s.items.map.iter().find(|(_, e)| e.stack.item == item("egg")).expect("an egg").0;
    let rest = [g.s.animals[&cow].body.pos, g.s.items.map[&thing].body.pos, g.s.bags.values().next().unwrap().pos, g.s.rides[&cargo].body.pos];
    assert!(rest.iter().all(|p| (p.y - top.y - FLOOR).abs() < 1e-3), "all of it lies on the platform: {rest:?} {top}");
    let used = g.s.sim.power.parts.values().map(|p| p.charge as f32).sum::<f32>();

    g.s.send_lift(0, id);
    let mut worst: f64 = 0.0;
    let mut ticks = 0;
    let mut loaded = 0;
    let mut news = Vec::new();
    while !body(&g, id).2 {
        news.extend(g.press(1, 0, 0.0, 0));
        std::thread::sleep(Duration::from_millis(2));
        loaded += 1;
        assert!(loaded < 2000, "its shaft never loaded: {:?}", said(&news));
    }
    let on = |g: &Game| {
        let at = g.s.rides[&id].body.pos;
        [g.s.clients[0].state.pos, g.s.clients[1].state.pos, g.s.animals[&cow].body.pos, g.s.items.map[&thing].body.pos, g.s.rides[&cargo].body.pos].map(|p| p - at)
    };
    let (places, mut before) = (on(&g), body(&g, id));
    assert!([0, 1].iter().all(|i| (places[*i] - (stood[*i] - top)).length() < 0.15), "nobody is shifted: {places:?}");
    while body(&g, id).2 {
        news.extend(g.press(1, 0, 0.0, 0));
        std::thread::sleep(Duration::from_millis(1));
        let now = body(&g, id);
        assert!((now.1 - before.1).abs() <= GAIN * DT + 1e-6, "a jolt at {}: {} to {}", now.0, before.1, now.1);
        before = now;
        ticks += 1;
        // Everybody and everything is where it was on it, and there's land.
        for (i, (a, b)) in on(&g).iter().zip(&places).enumerate() {
            let slip = (*a - *b).length();
            assert!(slip < 0.01, "number {i} slipped from {b} to {a}");
            worst = worst.max(slip);
        }
        assert!(lift::cells(winch, now.0 as i32).all(|p| g.s.world.block(p).is_some()));
        assert!(ticks < 2000);
    }
    let secs = ticks as f64 * DT;
    assert!((26.0..28.5).contains(&secs), "it took {secs} seconds");
    assert!(worst < 1e-6, "something slipped by {worst}");
    // A kilowatt for as long as that: an hour is 50 seconds.
    let used = used - g.s.sim.power.parts.values().map(|p| p.charge as f32).sum::<f32>();
    assert!((used - 1000.0 * secs as f32 / 50.0).abs() < 30.0, "it used {used} Wh");
    // They stand on the ground floor, on their own feet, and can walk off.
    let y = winch.y as f64 - 1004.0;
    assert_eq!(body(&g, id), (y, 0.0, false));
    assert!(g.s.clients.iter().all(|c| c.state.ride.is_none() && c.state.pos.y == y + FLOOR && c.vitals.health == 20.0));
    g.press(40, 0, 0.0, 0);
    assert!(g.s.clients.iter().all(|c| (c.state.pos.y - y - FLOOR).abs() < 1e-6 && c.vitals.health == 20.0));
    assert!((g.s.animals[&cow].body.pos.y - y).abs() < 1.5 && g.s.rides[&cargo].hold[3].is_some());
    assert!(g.s.aloft.is_empty());
    // Both were told all of it.
    for news in [&news, &heard(&other)] {
        let to = y as i32;
        assert!(news.iter().any(|m| matches!(m, ServerMsg::Riding(RideReport::Lift { to: t, level, held: None }) if *t == to && *level == 1.0)));
        assert!(news.iter().any(|m| matches!(m, ServerMsg::Loads { ride, loads } if *ride == id && loads.len() >= 4)));
    }
    // And up again, called from the winch, with nobody on it.
    g.s.teleport(1, lift::place(winch, y + 1.0) + DVec3::X * 4.0);
    g.go(winch.as_dvec3() + DVec3::new(3.5, -4.0, 0.5));
    g.s.sim.power.parts.values_mut().filter(|p| p.block.family() == SMALL_BATTERY).for_each(|p| p.charge = 600.0);
    g.s.handle_use(0, 1, winch);
    let (secs, _) = ride(&mut g, id);
    assert!((26.0..28.5).contains(&secs), "up took {secs} seconds");
    assert_eq!(body(&g, id).0, top.y);
    assert!((g.s.rides[&cargo].body.pos - top - places[4]).length() < 0.01, "the cargo came up");
}

#[test]
fn at_half_power_it_takes_44_seconds_and_with_none_it_holds() {
    let mut g = Game::new();
    // 600 W for a kilowatt of lift and 200 W of lamps.
    let winch = lift(&mut g, 1000, 3);
    let lamps: Vec<_> = (0..20).map(|i| (winch + IVec3::new(3 + i % 6, 0, -1 - i / 6), ELECTRIC_LAMP.with_variant(3))).collect();
    let below: Vec<_> = lamps.iter().map(|(p, _)| (*p - IVec3::Y, STONE)).collect();
    g.s.set_blocks(&below);
    g.s.set_blocks(&lamps);
    let id = hang(&mut g, winch, 64);
    stand(&mut g, 0, id, 0.0, 0.0);
    g.press(10, 0, 0.0, 0);
    assert_eq!(g.s.reading(winch).unwrap().grid.unwrap().demand, 200.0, "it draws nothing while it stands still");
    g.s.send_lift(0, id);
    let (secs, news) = ride(&mut g, id);
    assert!((42.5..46.0).contains(&secs), "it took {secs} seconds");
    assert!(news.iter().any(|m| matches!(m, ServerMsg::Riding(RideReport::Lift { level, .. }) if (*level - 0.5).abs() < 0.01)));

    // Halfway up again, the batteries run out.
    let full = |g: &mut Game, wh: f64| g.s.sim.power.parts.values_mut().filter(|p| p.block.family() == SMALL_BATTERY).for_each(|p| p.charge = wh);
    full(&mut g, 600.0);
    g.s.send_lift(0, id);
    while body(&g, id).0 < winch.y as f64 - 500.0 {
        g.press(1, 0, 0.0, 0);
        std::thread::sleep(Duration::from_millis(1));
    }
    full(&mut g, 0.0);
    let news = g.press(20 * 8, 0, 0.0, 0);
    // It rolls on to a whole block, and is a floor to stand on there.
    let (y, vel, going) = body(&g, id);
    assert!(vel == 0.0 && !going && y > winch.y as f64 - 500.0 && y.fract() == 0.0, "{y}");
    assert!(told(&news, "No power is coming"), "{:?}", said(&news));
    assert_eq!(lift::cells(winch, y as i32).filter(|p| g.block(*p) == LIFT_FLOOR).count(), 9);
    g.press(20 * 10, 0, 0.0, 0);
    assert_eq!(body(&g, id).0, y, "it never drops");
    assert!((me_at(&g).y - y - FLOOR).abs() < 1e-9 && g.s.clients[0].state.on_ground);
    full(&mut g, 600.0);
    // It was on its way up.
    g.s.send_lift(0, id);
    ride(&mut g, id);
    assert_eq!(body(&g, id).0, winch.y as f64 - 1004.0);
    g.s.send_lift(0, id);
    ride(&mut g, id);
    assert_eq!(body(&g, id).0, winch.y as f64 - 4.0);
}

#[test]
fn it_wont_run_with_something_in_its_shaft_and_shows_where() {
    let mut g = Game::new();
    let winch = lift(&mut g, 80, 5);
    let id = hang(&mut g, winch, 0);
    let y = winch.y - 4;
    let ask = |g: &mut Game| {
        g.s.send_lift(0, id);
        let mut news = Vec::new();
        for _ in 0..60 {
            news.extend(g.press(1, 0, 0.0, 0));
            std::thread::sleep(Duration::from_millis(2));
        }
        news
    };
    assert!(told(&ask(&mut g), "No cable") && !body(&g, id).2);
    // Two pieces reach 32 blocks below the winch, into thin air.
    g.hold("cable", 2);
    g.s.handle_use(0, 1, winch);
    assert!(told(&ask(&mut g), "Not enough cable"));
    ride(&mut g, id);
    assert_eq!(body(&g, id).0 as i32, winch.y - 32);
    g.s.handle_use(0, 1, winch);
    ride(&mut g, id);
    g.hold("cable", 9);
    g.s.handle_use(0, 1, winch);
    let block = IVec3::new(winch.x + 1, winch.y - 40, winch.z - 1);
    g.s.set_blocks(&[(block, LOG)]);
    let news = ask(&mut g);
    assert!(told(&news, "blocked by Log, 40 blocks below the winch"), "{news:?}");
    assert!(news.iter().any(|m| matches!(m, ServerMsg::InTheWay(p) if *p == block)));
    assert_eq!(body(&g, id), (y as f64, 0.0, false));
    // Taken away, it runs; put back while it's under way, it stops short,
    // and goes on when it can.
    g.s.set_blocks(&[(block, AIR)]);
    stand(&mut g, 0, id, 0.0, 0.0);
    ask(&mut g);
    g.s.set_blocks(&[(block, LOG)]);
    let news = g.press(200, 0, 0.0, 0);
    assert_eq!(body(&g, id), (block.y as f64 + 1.0, 0.0, false));
    assert!(told(&news, "blocked by Log") && g.s.clients[0].state.ride.is_none(), "{:?}", said(&news));
    assert_eq!(g.s.reading(winch).unwrap().grid.unwrap().demand, 0.0, "nor does it draw anything held up like that");
    // It still goes up.
    g.s.send_lift(0, id);
    ride(&mut g, id);
    assert_eq!(body(&g, id).0 as i32, y);
    // With no landing, it stops on whatever comes first.
    let landing = winch - IVec3::Y * 85;
    g.s.set_blocks(&[(block, AIR), (landing, STONE)]);
    ask(&mut g);
    ride(&mut g, id);
    assert_eq!(body(&g, id).0 as i32, landing.y + 1);
}

#[test]
fn it_comes_when_called_and_goes_back_into_a_pack() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    let winch = lift(&mut g, 200, 5);
    let landing = winch - IVec3::Y * 205;
    let id = hang(&mut g, winch, 20);
    // Cargo goes in by hand.
    g.act(InvAction::Open(Window::Hold(id, RideKind::Lift)));
    assert_eq!(g.s.clients[0].inv.chest.len(), 27);
    g.act(InvAction::Close);
    // Cargo is put in order as it's opened, for the lift as much as for you.
    let hold = &mut g.s.rides.get_mut(&id).unwrap().hold;
    (hold[7], hold[20]) = (Some(ItemStack::new(item("coal"), 70)), Some(ItemStack::new(item("coal"), 40)));
    g.act(InvAction::Open(Window::Hold(id, RideKind::Lift)));
    assert_eq!(g.s.rides[&id].hold[..3].iter().map(|s| s.map_or(0, |s| s.count)).collect::<Vec<_>>(), [100, 10, 0]);
    let news = g.press(3, 0, 0.0, 0);
    assert!(news.iter().filter(|m| matches!(m, ServerMsg::Inventory { .. })).count() <= 1 && g.s.clients[0].inv.chest == g.s.rides[&id].hold);
    g.s.rides.get_mut(&id).unwrap().hold.fill(None);
    g.act(InvAction::Close);
    g.s.rides.get_mut(&id).unwrap().hold[4] = Some(ItemStack::new(item("raw_copper"), 40));
    // Called from the landing, far below, where nobody is near its grid.
    g.go(landing.as_dvec3() + DVec3::new(3.5, 1.0, 0.5));
    g.s.handle_use(0, 1, landing);
    let waits = landing.as_dvec3() + DVec3::new(1.2, 1.0, 0.8);
    g.s.teleport(0, waits);
    let (secs, _) = ride(&mut g, id);
    assert!((9.0..12.5).contains(&secs), "it took {secs}");
    assert_eq!(body(&g, id).0 as i32, landing.y + 1);
    g.press(10, 0, 0.0, 0);
    assert_eq!(me_at(&g), waits + DVec3::Y * FLOOR, "who waited right there stands on it");
    // Saved on its way up, with somebody and a sheep on it.
    stand(&mut g, 0, id, 0.4, 0.4);
    let sheep = g.s.rides[&id].body.pos + DVec3::new(-0.8, FLOOR, -0.8);
    let sheep = g.s.add_animal(Animal::Sheep, sheep, false);
    // It would wander off if the shaft took long to load.
    g.s.animals.get_mut(&sheep).unwrap().stay(10_000);
    g.press(5, 0, 0.0, 0);
    g.s.send_lift(0, id);
    while body(&g, id).0 < landing.y as f64 + 60.0 {
        g.press(1, 0, 0.0, 0);
        std::thread::sleep(Duration::from_millis(1));
    }
    let y = body(&g, id).0;
    g.c.send(ClientMsg::Disconnect);
    g.s.tick_once();
    g.s.shutdown();
    drop(g);
    let mut g = Game::join(server(dir.path()), None);
    let id = *g.s.rides.keys().next().expect("the lift");
    let seat = g.s.clients[0].state.ride.expect("still aboard");
    assert_eq!(seat.ride, id);
    assert!((body(&g, id).0 - y).abs() < 4.0);
    ride(&mut g, id);
    assert_eq!(body(&g, id).0 as i32, winch.y - 4);
    assert!((me_at(&g).y - (winch.y as f64 - 4.0 + FLOOR)).abs() < 1e-6);
    let sheep = g.s.animals.values().find(|b| b.kind == Animal::Sheep && b.body.pos.distance(me_at(&g)) < 4.0);
    let all: Vec<_> = g.s.animals.values().map(|b| (b.kind, b.body.pos)).collect();
    assert!(sheep.is_some(), "the sheep came along: {:?} {all:?}", me_at(&g));
    // Nobody pulls it from under anyone's feet, nor its winch.
    let news = {
        g.s.strike_ride(0, id);
        g.mode(GameMode::Creative);
        g.s.handle_break(0, 9, winch);
        g.mode(GameMode::Survival);
        g.press(1, 0, 0.0, 0)
    };
    assert!(told(&news, "Step off the lift first") && g.s.rides.contains_key(&id), "{:?}", said(&news));
    // From beside it, it comes apart into all that went into it.
    g.go(winch.as_dvec3() + DVec3::new(3.5, -4.0, 0.5));
    g.s.strike_ride(0, id);
    assert!(g.s.rides.is_empty());
    assert_eq!((g.lying("lift_platform"), g.lying("cable"), g.lying("raw_copper")), (1, 20, 40));
    assert_eq!(lift::cells(winch, winch.y - 4).filter(|p| g.block(*p) == LIFT_FLOOR).count(), 0);
}

#[test]
fn a_cannon_goes_down_with_whoever_works_it() {
    let mut g = Game::new();
    let winch = lift(&mut g, 200, 5);
    let id = hang(&mut g, winch, 20);
    let at = g.s.rides[&id].body.pos;
    let cannon = g.s.add_ride(Ride::new(RideKind::Cannon, at + DVec3::Y * FLOOR, 0.0));
    stand(&mut g, 0, id, 0.0, 1.0);
    g.tick(5);
    g.s.board(0, cannon);
    assert!(g.s.clients[0].state.ride.is_some_and(|s| s.ride == cannon));
    let off = me_at(&g) - at;
    g.s.handle_use(0, 1, winch);
    ride(&mut g, id);
    let at = g.s.rides[&id].body.pos;
    assert_eq!(at.y as i32, winch.y - 204);
    assert!((me_at(&g) - at - off).length() < 0.01 && g.s.clients[0].state.ride.is_some_and(|s| s.ride == cannon));
    assert_eq!(g.s.rides[&cannon].body.pos, at + DVec3::Y * FLOOR);
}

#[test]
fn whoever_leaves_it_or_loses_it_is_let_go() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let winch = lift(&mut g, 120, 5);
    let id = hang(&mut g, winch, 1);
    assert_eq!(g.s.rides[&id].lift().unwrap().cable, lift::CABLE_MOST, "in creative one is plenty");
    stand(&mut g, 0, id, 0.0, 0.0);
    g.s.send_lift(0, id);
    while body(&g, id).0 > winch.y as f64 - 40.0 {
        g.press(1, 0, 0.0, 0);
        std::thread::sleep(Duration::from_millis(1));
    }
    // Out into the air, going down as it went.
    g.s.get_out(0);
    let me = &g.s.clients[0].state;
    assert!(me.ride.is_none() && me.vel.y < -10.0);
    ride(&mut g, id);
    // It takes one platform, however another is put to it.
    g.hold("lift_platform", 1);
    g.place(winch, IVec3::X, 0);
    assert_eq!((g.s.rides.len(), g.count("lift_platform")), (1, 1));
    g.s.clients[0].inv.slots[0] = None;
    // The winch vanishes: so does the rest, and it all lies up there.
    g.go(winch.as_dvec3() + DVec3::new(3.5, -4.0, 0.5));
    g.s.set_blocks(&[(winch, AIR)]);
    g.tick(2);
    assert!(g.s.rides.is_empty() && g.lying("lift_platform") == 1 && g.lying("cable") == 80);
    // It takes some room, and says so.
    g.s.set_blocks(&[(winch, LIFT_WINCH), (winch - IVec3::new(1, 2, 0), STONE)]);
    g.hold("lift_platform", 1);
    g.s.handle_use(0, 1, winch);
    let news = g.press(1, 0, 0.0, 0);
    assert!(g.s.rides.is_empty() && told(&news, "clear 3x3 space"), "{:?}", said(&news));
    g.s.set_blocks(&[(winch, AIR)]);
    // Without a winch there's nothing to hang a platform on.
    g.hold("lift_platform", 1);
    g.place(winch - IVec3::new(-3, 5, 0), IVec3::Y, 0);
    assert!(g.s.rides.is_empty());
}

#[test]
fn an_electric_furnace_makes_steel_with_no_fire() {
    let mut g = Game::new();
    let c = g.floor();
    let (stove, battery) = (c + IVec3::X * 2, c + IVec3::X * 4);
    g.s.set_blocks(&[(stove, ELECTRIC_FURNACE), (stove + IVec3::X, wire()), (battery, SMALL_BATTERY)]);
    g.tick(2);
    let put = |g: &mut Game, name: &str, wh: f32| {
        g.s.sim.power.parts.get_mut(&battery).unwrap().charge = wh as f64;
        g.act(InvAction::Open(Window::ElectricFurnace(stove)));
        assert_eq!(g.s.clients[0].inv.window, Window::ElectricFurnace(stove));
        g.hold(name, 9);
        g.act(InvAction::Click { slot: oc_core::SlotRef::Inv(0), button: oc_core::inventory::Button::Left, shift: true });
    };
    let out = |g: &Game| g.s.sim.furnaces.get(&stove).and_then(|f| f.slots[2]).map_or(0, |s| s.count);
    // Coal has no business in there.
    put(&mut g, "coal", 0.0);
    assert_eq!(g.count("coal"), 9);
    put(&mut g, "raw_iron", 0.0);
    assert_eq!(g.count("raw_iron"), 0);
    g.tick(100);
    assert!(out(&g) == 0 && g.block(stove) == ELECTRIC_FURNACE, "no power, no smelting");
    let secs = oc_core::recipe::smelt(item("raw_iron")).unwrap().secs;
    // At full power it's twice as fast as a plain fire.
    g.s.sim.power.parts.get_mut(&battery).unwrap().charge = 600.0;
    g.tick((secs * 0.5 * 20.0) as usize + 4);
    assert_eq!(out(&g), 1);
    assert!(g.block(stove).def().emission[0] > 0);
    let r = g.s.reading(stove).unwrap();
    assert!(matches!(r.part, oc_core::power::PartReading::Device(w) if w == 150.0));
    g.s.sim.furnaces.get_mut(&stove).unwrap().slots = [Some(ItemStack::new(item("iron"), 1)), None, None];
    let steel = oc_core::recipe::smelt(item("iron")).unwrap().secs;
    g.tick((steel * 20.0) as usize + 4);
    assert_eq!(g.s.sim.furnaces[&stove].slots[2].map(|s| s.item), Some(item("steel")));
    g.tick(8);
    assert!(g.block(stove) == ELECTRIC_FURNACE, "done, it goes dark");
    assert_eq!(g.s.reading(stove).unwrap().grid.unwrap().demand, 0.0);
}

/// Waits for it to leave, and so many ticks more.
fn ride_on(g: &mut Game, id: u64, ticks: usize) {
    for _ in 0..2000 {
        if body(g, id).2 {
            break;
        }
        g.press(1, 0, 0.0, 0);
        std::thread::sleep(Duration::from_millis(1));
    }
    g.press(ticks, 0, 0.0, 0);
}

#[test]
fn a_click_sends_it_down_stops_it_and_sends_it_back_up() {
    let mut g = Game::new();
    let winch = lift(&mut g, 200, 5);
    let id = hang(&mut g, winch, 20);
    let top = winch.y as f64 - 4.0;
    stand(&mut g, 0, id, 0.3, 0.3);
    let go = |g: &mut Game| {
        g.s.send_lift(0, id);
        ride_on(g, id, 50);
        body(g, id)
    };
    // Stops smoothly at a whole block, with a floor under whoever is on it.
    let stop = |g: &mut Game| {
        let (from, way, _) = body(g, id);
        g.s.send_lift(0, id);
        let mut last = way;
        while body(g, id).2 {
            g.press(1, 0, 0.0, 0);
            let vel = body(g, id).1;
            assert!((vel - last).abs() <= GAIN * DT + 1e-6 && vel * way >= 0.0, "a jolt: {last} to {vel}");
            last = vel;
        }
        let (y, _, _) = body(g, id);
        assert!(y.fract() == 0.0 && (y - from) * way >= 0.0 && (y - from).abs() <= lift::stops_in(way) + 1.0, "from {from} at {way} to {y}");
        assert_eq!(lift::cells(winch, y as i32).filter(|p| g.block(*p) == LIFT_FLOOR).count(), 9);
        g.press(20, 0, 0.0, 0);
        let me = &g.s.clients[0].state;
        assert!(me.ride.is_none() && me.on_ground && (me.pos.y - y - FLOOR).abs() < 1e-6);
        y
    };
    let (y, vel, going) = go(&mut g);
    assert!(going && vel < -10.0 && y < top);
    let first = stop(&mut g);
    let (y, vel, going) = go(&mut g);
    assert!(going && vel > 0.0 && y > first || y == top, "up again: {y} {vel}");
    if going {
        stop(&mut g);
    }
    let (_, vel, going) = go(&mut g);
    assert!(going && vel < 0.0, "and down again");
    // The winch does the same.
    let low = stop(&mut g);
    g.go(winch.as_dvec3() + DVec3::new(3.5, -4.0, 0.5));
    // But it always brings it up from below.
    for _ in 0..2 {
        g.s.handle_use(0, 1, winch);
        ride_on(&mut g, id, 10);
        assert!(body(&g, id).2 && body(&g, id).1 > 0.0);
        g.s.handle_use(0, 1, winch);
        ride(&mut g, id);
        assert!(body(&g, id).0 < top && body(&g, id).0 > low - 20.0);
    }
    stand(&mut g, 0, id, 0.3, 0.3);
    // Clicked twice on the way, it turns round without stopping there.
    go(&mut g);
    g.s.send_lift(0, id);
    g.press(1, 0, 0.0, 0);
    let news = {
        g.s.send_lift(0, id);
        g.press(3, 0, 0.0, 0)
    };
    assert!(!told(&news, "lready"), "{:?}", said(&news));
    ride(&mut g, id);
    // At either end there's only one way to go.
    let end = body(&g, id).0;
    assert!(end == top || end == winch.y as f64 - 204.0, "{end}");
    let (y, ..) = go(&mut g);
    assert!(y != end);
}

#[test]
fn without_power_it_stays_a_floor_and_says_what_it_needs() {
    let mut g = Game::new();
    let winch = lift(&mut g, 100, 5);
    let id = hang(&mut g, winch, 20);
    let y = winch.y as f64 - 4.0;
    let batteries = |g: &mut Game, wh: f64| g.s.sim.power.parts.values_mut().filter(|p| p.block.family() == SMALL_BATTERY).for_each(|p| p.charge = wh);
    batteries(&mut g, 0.0);
    stand(&mut g, 0, id, 0.0, 0.0);
    let click = |g: &mut Game| {
        g.s.send_lift(0, id);
        let mut news = Vec::new();
        for _ in 0..60 {
            news.extend(g.press(1, 0, 0.0, 0));
            std::thread::sleep(Duration::from_millis(2));
        }
        news
    };
    for _ in 0..3 {
        let news = click(&mut g);
        assert!(told(&news, "No power is coming") && !told(&news, "lready"), "{:?}", said(&news));
        assert_eq!(body(&g, id), (y, 0.0, false));
        assert!(g.s.clients[0].state.on_ground && (me_at(&g).y - y - FLOOR).abs() < 1e-6);
    }
    assert_eq!(g.s.reading(winch).unwrap().grid.unwrap().demand, 0.0);
    // One that an older version left hanging there comes to rest by itself,
    // and between two blocks as well.
    for off in [0.0, 0.4] {
        let r = g.s.rides.get_mut(&id).unwrap();
        r.body.pos.y = y - off;
        let More::Lift(l) = &mut r.more else { panic!() };
        l.to = Some(winch.y - 100);
        g.press(60, 0, 0.0, 0);
        assert_eq!(body(&g, id), (y - off.ceil(), 0.0, false));
        assert_eq!(lift::cells(winch, body(&g, id).0 as i32).filter(|p| g.block(*p) == LIFT_FLOOR).count(), 9);
    }
    // With nothing wired to it, it asks for wire.
    let wires: Vec<_> = g.s.sim.power.parts.keys().copied().filter(|p| *p != winch).map(|p| (p, AIR)).collect();
    g.s.set_blocks(&wires);
    g.press(5, 0, 0.0, 0);
    assert!(told(&click(&mut g), "Run a wire to the winch"));
    // And nobody has to be gone for it to be packed up but whoever is on it.
    g.s.strike_ride(0, id);
    assert!(told(&g.press(1, 0, 0.0, 0), "Step off the lift first"));
    g.go(winch.as_dvec3() + DVec3::new(3.5, -4.0, 0.5));
    g.s.strike_ride(0, id);
    assert!(g.s.rides.is_empty());
}

#[test]
fn whoever_comes_down_on_one_thats_going_lands_on_it() {
    let mut g = Game::new();
    let winch = lift(&mut g, 200, 5);
    let id = hang(&mut g, winch, 20);
    g.s.handle_use(0, 1, winch);
    while !body(&g, id).2 || body(&g, id).0 > winch.y as f64 - 100.0 {
        g.press(1, 0, 0.0, 0);
        std::thread::sleep(Duration::from_millis(1));
    }
    // Back up it comes, to somebody who has just stepped into its shaft.
    g.s.handle_use(0, 1, winch);
    while body(&g, id).2 {
        g.press(1, 0, 0.0, 0);
    }
    g.s.handle_use(0, 1, winch);
    while body(&g, id).1 < 7.0 {
        g.press(1, 0, 0.0, 0);
        std::thread::sleep(Duration::from_millis(1));
    }
    let over = body(&g, id).0 + 8.0;
    g.s.teleport(0, lift::place(winch, over));
    for _ in 0..40 {
        g.press(1, 0, 0.0, 0);
        if g.s.clients[0].state.ride.is_some() {
            break;
        }
    }
    assert_eq!(g.s.clients[0].state.ride.map(|s| s.ride), Some(id), "{} by {:?}", me_at(&g), body(&g, id));
    ride(&mut g, id);
    assert!(g.s.clients[0].state.ride.is_none() && (me_at(&g).y - body(&g, id).0 - FLOOR).abs() < 1e-6);
}

#[test]
fn everybody_sees_whats_in_its_hold() {
    let mut g = Game::new();
    let winch = lift(&mut g, 60, 1);
    let id = hang(&mut g, winch, 8);
    let other = friend(&mut g, "b");
    g.tick(5);
    heard(&other);
    g.s.rides.get_mut(&id).unwrap().hold[0] = Some(ItemStack::new(item("coal"), 7));
    g.tick(3);
    let lies = |news: &[ServerMsg]| news.iter().filter(|m| matches!(m, ServerMsg::Cargo { ride, cargo } if *ride == id && cargo[0].is_some_and(|s| s.count == 7) && cargo.len() == 27)).count();
    assert_eq!(lies(&heard(&other)), 1, "told once");
    g.tick(20);
    assert_eq!(lies(&heard(&other)), 0);
}

#[test]
fn its_cable_stays_in_sight_when_it_has_gone_far_down() {
    let mut g = Game::new();
    let winch = lift(&mut g, 1000, 5);
    let id = hang(&mut g, winch, 64);
    let mut news = g.press(5, 0, 0.0, 0);
    g.s.send_lift(0, id);
    ride_on(&mut g, id, 0);
    while body(&g, id).2 {
        news.extend(g.press(1, 0, 0.0, 0));
        std::thread::sleep(Duration::from_millis(1));
    }
    news.extend(g.press(10, 0, 0.0, 0));
    // Whoever stayed up there still knows of it, and where it is.
    assert!(!news.iter().any(|m| matches!(m, ServerMsg::EntityRemove { id: i, .. } if *i == id)));
    let last = news.iter().rev().find_map(|m| if let ServerMsg::RideMoves { moves, .. } = m { moves.iter().find(|m| m.0 == id).map(|m| m.1.pos.y) } else { None });
    assert_eq!(last, Some(winch.y as f64 - 1004.0));
}
