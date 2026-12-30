//! What makes and holds a lot of power, and what wants it.

use glam::{DVec3, IVec3};
use oc_core::blocks::*;
use oc_core::block::ToolKind;
use oc_core::cannon::{BAG, holds, takes_charge};
use oc_core::physics::buttons;
use oc_core::power::{Idle, PartReading};
use oc_core::{BlockId, GameMode, ItemStack, RideKind};
use oc_protocol::{Load, RideReport, ServerMsg, Weather};

use crate::cannon_tests::{aim, load, until};
use crate::lift_tests::{hang, lift, ride, stand};
use crate::play_tests::{Game, friend, heard, item, server};
use crate::power_tests::{at, charge, game, grid, on_floor, wire};

const NOON: u64 = 6000;

/// Sends the lift off, and waits for the land in its shaft to load.
fn send(g: &mut Game, id: u64) {
    g.s.send_lift(0, id);
    until(g, "the lift", 4000, |g| g.s.rides[&id].lift().unwrap().to.is_some());
}

fn makes(g: &Game, p: IVec3) -> f32 {
    match g.s.reading(p).unwrap().part {
        PartReading::Source { makes, .. } | PartReading::Fuel { makes, .. } => makes,
        r => panic!("{r:?}"),
    }
}

fn idle(g: &Game, p: IVec3) -> Option<Idle> {
    match g.s.reading(p).unwrap().part {
        PartReading::Idle(i) => Some(i),
        _ => None,
    }
}

/// A shaft as in the lift tests, but with this where its first battery was.
fn lift_on(g: &mut Game, deep: i32, source: BlockId) -> (IVec3, IVec3) {
    let winch = lift(g, deep, 1);
    let p = winch + at(2, 0, 1);
    g.s.set_blocks(&[(p, source)]);
    g.tick(2);
    (winch, p)
}

#[test]
fn a_big_battery_or_a_generator_runs_the_lift_at_its_best_and_a_small_one_says_why_not() {
    for source in [BIG_BATTERY, EMBERSTONE_GENERATOR, SMALL_BATTERY] {
        let mut g = Game::new();
        g.s.sim.sky.clear(0);
        let (winch, p) = lift_on(&mut g, 1000, source);
        if source == EMBERSTONE_GENERATOR {
            g.hold("emberstone", 1);
            g.s.handle_use(0, 1, p);
            assert_eq!(g.count("emberstone"), 0);
        } else {
            charge(&mut g, p, source.rating().unwrap().capacity);
        }
        let id = hang(&mut g, winch, 64);
        stand(&mut g, 0, id, 0.6, 0.9);
        g.press(5, 0, 0.0, 0);
        send(&mut g, id);
        g.press(100, 0, 0.0, 0);
        let now = grid(&g, winch);
        let level = if source == SMALL_BATTERY { 0.2 } else { 1.0 };
        assert!((now.level - level).abs() < 0.001 && now.demand == 1000.0, "{}: {now:?}", source.def().name);
        assert!(matches!(g.s.reading(winch).unwrap().part, PartReading::Winch { draws, .. } if (draws - 1000.0 * level).abs() < 1.0));
        if source == SMALL_BATTERY {
            // All that's needed to tell why: what it wants, and the most
            // there is.
            assert!(now.supply == 0.0 && now.burnt == 0.0 && now.charging == -200.0, "{now:?}");
            continue;
        }
        let (secs, _) = ride(&mut g, id);
        // It had been under way for five of them.
        assert!((secs + 5.0 - 34.0).abs() < 2.0, "{}: {secs}", source.def().name);
        let had = source.rating().unwrap().capacity;
        let part = g.s.sim.power.parts[&p];
        assert!((had - part.charge as f32 - 680.0).abs() < 60.0, "{}: {} of {had} left", source.def().name, part.charge);
    }
}

#[test]
fn a_generator_burns_only_for_what_is_wanted_and_never_for_a_battery() {
    let (mut g, c) = game();
    g.mode(GameMode::Survival);
    let (p, bat, lamp) = (c + at(-3, 0, 0), c + at(3, 0, 0), c + at(0, 0, 1));
    g.build([(p, EMBERSTONE_GENERATOR), (bat, SMALL_BATTERY)]);
    g.build((-2..=2).map(|x| (c + at(x, 0, 0), wire())));
    g.tick(10);
    assert_eq!((idle(&g, p), g.block(p)), (Some(Idle::NoFuel), EMBERSTONE_GENERATOR));
    g.hold("emberstone", 3);
    g.s.handle_use(0, 1, p);
    g.tick(100);
    let left = |g: &Game| match g.s.reading(p).unwrap().part {
        PartReading::Fuel { left, .. } => left,
        r => panic!("{r:?}"),
    };
    // The battery is empty, and stays so.
    assert_eq!((g.count("emberstone"), left(&g), g.s.sim.power.parts[&bat].charge), (0, 15_000.0, 0.0));
    assert!(g.block(p) == EMBERSTONE_GENERATOR && grid(&g, p).burnt == 0.0);
    // One lamp, for one hour: 10 Wh.
    g.build([(lamp, on_floor(ELECTRIC_LAMP))]);
    g.tick(1000);
    assert!((left(&g) - 14_990.0).abs() < 0.2, "{}", left(&g));
    assert!(makes(&g, p) == 10.0 && g.block(p).def().emission[0] > 0 && g.block(lamp).lamp_step() == Some(8));
    // With a hand in it, what isn't burning yet comes out again.
    g.s.handle_use(0, 2, p);
    assert_eq!((g.count("emberstone"), left(&g).round()), (2, 4990.0));
    // The last of it burns out, and the light with it.
    g.s.sim.power.parts.get_mut(&p).unwrap().charge = 0.005;
    g.tick(10);
    assert_eq!((idle(&g, p), g.block(p), g.block(lamp).lamp_step()), (Some(Idle::NoFuel), EMBERSTONE_GENERATOR, Some(0)));
    // A broken one gives back what's in it.
    g.s.handle_use(0, 3, p);
    g.tick(1);
    g.build([(p, AIR)]);
    g.tick(1);
    assert_eq!(g.lying("emberstone") + g.count("emberstone"), 1, "one is burning, and lost");
}

#[test]
fn panels_in_a_row_need_one_wire_between_them() {
    let (mut g, c) = game();
    let row = [2, 3, 4, 5].map(|x| c + at(x, 0, 0));
    g.build([(c, SMALL_BATTERY), (c + at(1, 0, 0), wire())]);
    g.build(row.map(|p| (p, SOLAR_PANEL)));
    g.s.meta.time_ticks = 24_000 * 3 + NOON;
    g.s.sim.sky.clear(0);
    g.tick(41);
    let supply = |g: &Game| g.s.reading(c).unwrap().grid.unwrap().supply;
    assert!(supply(&g) > 4.0 * 399.0, "{}", supply(&g));
    // With a gap, only those on this side of it count.
    g.build([(row[2], AIR)]);
    g.tick(41);
    assert!((798.0..=800.0).contains(&supply(&g)), "{}", supply(&g));
}

#[test]
fn a_stack_of_batteries_works_as_one() {
    let (mut g, c) = game();
    // Two high and two wide, with one wire to one of them.
    let stack = [at(0, 0, 0), at(0, 1, 0), at(0, 0, 1), at(0, 1, 1)].map(|d| c + d);
    g.build(stack.map(|p| (p, SMALL_BATTERY)));
    g.build([(c + at(1, 0, 0), wire()), (c + at(2, 0, 0), SOLAR_PANEL)]);
    g.s.meta.time_ticks = 24_000 * 3 + NOON;
    g.s.sim.sky.clear(0);
    g.tick(41);
    let now = |g: &Game| g.s.reading(stack[3]).unwrap().grid.unwrap();
    assert_eq!(now(&g).capacity, 4.0 * 600.0);
    assert!(now(&g).charging > 399.0, "all of the sun goes in, more than one could take: {}", now(&g).charging);
    // Taken apart, the far ones are on their own.
    g.build([(stack[1], AIR), (stack[2], AIR)]);
    g.tick(2);
    assert_eq!(g.s.reading(stack[0]).unwrap().grid.unwrap().capacity, 600.0);
}

#[test]
fn panels_follow_the_sun_and_the_weather() {
    let (mut g, c) = game();
    let p = c + at(2, 0, 0);
    g.build([(p, SOLAR_PANEL), (c + at(1, 0, 0), wire()), (c, SMALL_BATTERY)]);
    let day = 24_000;
    let mut look = |time: u64, weather: Option<Weather>, roof: BlockId| {
        g.s.meta.time_ticks = day * 3 + time;
        g.s.sim.sky.clear(0);
        if let Some(w) = weather {
            g.s.sim.sky.force(g.s.meta.time_ticks, w);
        }
        g.s.set_blocks(&[(p + at(0, 5, 0), roof)]);
        g.tick(41);
        g.s.reading(p).unwrap()
    };
    let PartReading::Source { makes, most } = look(NOON, None, AIR).part else { panic!() };
    assert!(makes > 399.0 && most == 400.0, "{makes}");
    // It fills the battery, as fast as that goes.
    assert_eq!(look(NOON, None, AIR).grid.unwrap().charging, 200.0);
    let PartReading::Source { makes, .. } = look(NOON, Some(Weather { rain: 1.0, wind: 1.0 }), AIR).part else { panic!() };
    assert!((makes - 100.0).abs() < 2.0, "{makes}");
    let PartReading::Source { makes, .. } = look(2000, None, GLASS).part else { panic!() };
    assert!((makes - 200.0).abs() < 8.0, "a third of the way to noon, through glass: {makes}");
    assert_eq!(look(NOON, None, STONE).part, PartReading::Idle(Idle::NoSky));
    assert_eq!(look(18_000, None, AIR).part, PartReading::Idle(Idle::Dark));
}

#[test]
fn a_windmill_turns_a_generator_and_a_storm_turns_it_harder() {
    let (mut g, c) = game();
    let hub = c + at(0, 6, 0);
    let end = hub + at(3, 0, 0);
    let axle = BlockId::by_name("log_x").unwrap_or(LOG);
    g.s.sim.sky.clear(0);
    g.s.set_blocks(&[(hub, WINDMILL), (hub + at(1, 0, 0), axle), (hub + at(2, 0, 0), axle), (end, GENERATOR)]);
    g.tick(200);
    let calm = makes(&g, end);
    let want = 300.0 * oc_core::mill::wind(hub.y, 0.0);
    assert!((calm - want).abs() < 1.0 && (60.0..150.0).contains(&calm), "{calm}, not {want}");
    // It tells the same of itself.
    assert!((makes(&g, hub) - want).abs() < 1.0);
    let t = g.s.meta.time_ticks;
    g.s.sim.sky.force(t, Weather { rain: 1.0, wind: 1.0 });
    g.tick(20 * 25);
    assert!(makes(&g, end) > 295.0, "{}", makes(&g, end));
    // Two that stand in each other's wind share it.
    let near = hub + at(0, 0, 5);
    g.s.set_blocks(&[(near, WINDMILL), (near + at(1, 0, 0), GENERATOR)]);
    g.tick(20 * 25);
    let both = makes(&g, end) + makes(&g, near + at(1, 0, 0));
    assert!((both - 300.0).abs() < 5.0, "{both}");
    // And one with something in its way stands still, and says so.
    g.s.set_blocks(&[(hub + at(0, -3, 0), STONE), (near, AIR)]);
    g.tick(40);
    assert_eq!((idle(&g, end), idle(&g, hub)), (Some(Idle::NoRoom), Some(Idle::NoRoom)));
}

#[test]
fn a_drill_runs_flat_and_is_filled_again_by_whoever_likes() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    let c = g.floor();
    let (p, bat) = (c + at(-1, 0, 2), c + at(1, 0, 2));
    g.build([(p, TOOL_CHARGER), (c + at(0, 0, 2), wire()), (bat, SMALL_BATTERY)]);
    g.tick(2);
    charge(&mut g, bat, 600.0);
    g.hold("drill", 1);
    g.s.clients[0].inv.slots[0].as_mut().unwrap().damage = 499;
    assert_eq!(g.s.clients[0].inv.held_tool().unwrap().kind, ToolKind::Drill);
    g.s.clients[0].inv.damage_held(GameMode::Survival);
    assert!(g.s.clients[0].inv.held().unwrap().is_flat() && g.s.clients[0].inv.held_tool().is_none());
    // Into the charger with it: 100 Wh at 50 W is two hours.
    g.s.handle_use(0, 1, p);
    assert_eq!((g.count("drill"), g.block(p).charging()), (0, Some(ToolKind::Drill)));
    let other = friend(&mut g, "other");
    heard(&other);
    g.tick(1000);
    assert!(matches!(g.s.reading(p).unwrap().part, PartReading::Charger { draws: 50.0, .. }));
    let share = |g: &Game| match g.s.reading(p).unwrap().part {
        PartReading::Charger { tool: Some((_, share)), .. } => share,
        r => panic!("{r:?}"),
    };
    assert!((share(&g) - 0.5).abs() < 0.01, "{}", share(&g));
    // It's there the next day.
    g.s.save(true);
    drop(g);
    let mut g = Game::join(server(dir.path()), None);
    assert!((share(&g) - 0.5).abs() < 0.01);
    g.go(c.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
    let other = friend(&mut g, "other");
    g.tick(1010);
    assert!(share(&g) == 1.0 && g.block(p) == TOOL_CHARGER.with_tool(Some((ToolKind::Drill, true))));
    assert_eq!(grid(&g, p).demand, 0.0);
    assert!((g.s.sim.power.parts[&bat].charge - 500.0).abs() < 1.0);
    // Somebody else swaps a saw for it.
    let fi = g.s.clients.iter().position(|c| c.name == "other").unwrap();
    g.s.clients[fi].state.pos = c.as_dvec3() + DVec3::new(0.5, 0.0, 0.5);
    g.s.clients[fi].inv.slots[0] = Some(ItemStack::new(item("saw"), 1));
    heard(&other);
    g.s.handle_use(fi, 1, p);
    g.tick(10);
    let inv = &g.s.clients[fi].inv;
    assert_eq!((inv.slots[0].map(|s| (s.item, s.damage)), g.block(p).charging()), (Some((item("drill"), 0)), Some(ToolKind::Saw)));
    // A block in hand is for building, and leaves it be.
    g.hold("dirt", 1);
    g.s.handle_use(0, 9, p);
    assert_eq!(g.block(p).charging(), Some(ToolKind::Saw));
    // Broken, it gives the saw back.
    g.build([(p, AIR)]);
    g.tick(1);
    assert_eq!(g.lying("saw") + g.count("saw") + g.s.clients[fi].inv.count(item("saw")), 1);
}

#[test]
fn an_electric_cannon_fills_up_by_wire_and_needs_no_air() {
    let mut g = Game::new();
    let c = g.floor();
    // Wire runs up to it, from a small battery: 200 W for its 500.
    let bat = c + at(-6, 0, 0);
    g.build([(bat, SMALL_BATTERY)]);
    g.build((-5..=0).map(|x| (c + at(x, 0, 0), wire())));
    g.tick(2);
    charge(&mut g, bat, 600.0);
    g.hold("electric_cannon", 1);
    g.s.clients[0].state.pos = c.as_dvec3() + DVec3::new(3.0, 0.0, 0.5);
    g.place(c + at(1, -1, 0), IVec3::Y, 0);
    g.tick(4);
    assert_eq!(g.count("electric_cannon"), 0);
    let id = *g.s.rides.iter().find(|(_, r)| r.kind == RideKind::ElectricCannon).expect("a cannon").0;
    let now = grid(&g, bat);
    assert!(now.demand == 500.0 && (now.level - 0.4).abs() < 1e-3, "{now:?}");
    let was = g.s.rides[&id].fire;
    g.press(100, 0, 0.0, 0);
    // 200 W for a tenth of an hour.
    assert!((g.s.rides[&id].fire - was - 20.0).abs() < 0.5, "{}", g.s.rides[&id].fire);
    // What comes out of the battery is what goes in.
    assert!((g.s.sim.power.parts[&bat].charge + g.s.rides[&id].fire - 600.0).abs() < 1.0);
    g.s.board(0, id);
    let news = g.tick(3);
    let told = |m: &ServerMsg| matches!(m, ServerMsg::Riding(RideReport::Cannon { load: Load::Charge { has, level: Some(l) }, .. }) if *has > 15.0 && (l - 0.4).abs() < 0.01);
    assert!(news.iter().any(told), "{news:?}");
    // It can't be fired on more than there's in it.
    aim(&mut g, id, 0, 75, 100);
    g.press(1, 0, 0.0, buttons::JUMP);
    assert!(!g.s.rides[&id].lit);
    g.press(1100, 0, 0.0, 0);
    assert_eq!(g.s.rides[&id].fire, holds() as f64);
    assert_eq!(grid(&g, bat).demand, 0.0, "full, it draws nothing");
    // Foul air puts a fuse out, but there's none.
    let at_ = g.s.rides[&id].body.pos.floor().as_ivec3();
    g.s.set_blocks(&[(at_ + IVec3::Y * 2, BAD_AIR)]);
    load(&mut g, id, BAG, "cargo_bag", 1);
    aim(&mut g, id, 0, 75, 55);
    let f = friend(&mut g, "f");
    heard(&f);
    g.press(1, 0, 0.0, buttons::JUMP);
    assert!(g.s.rides[&id].lit);
    let (_, news) = until(&mut g, "a shot", 200, |g| g.s.rides.values().any(|r| r.kind == RideKind::Bag));
    assert!((g.s.rides[&id].fire - (holds() - takes_charge(55)) as f64).abs() < 3.0, "{}", g.s.rides[&id].fire);
    assert!(news.iter().chain(&heard(&f)).any(|m| matches!(m, ServerMsg::Bang { electric: true, .. })));
}

#[test]
fn four_panels_at_noon_run_the_lift_and_fill_a_battery_besides() {
    let mut g = Game::new();
    g.s.sim.sky.clear(0);
    let (winch, bat) = lift_on(&mut g, 600, BIG_BATTERY);
    let panels = [3, 4, 5, 6].map(|x| winch + at(x, 0, 1));
    g.s.set_blocks(&panels.map(|p| (p, SOLAR_PANEL)));
    let id = hang(&mut g, winch, 64);
    stand(&mut g, 0, id, 0.6, 0.9);
    g.s.meta.time_ticks = 24_000 * 3 + NOON - 100;
    g.press(60, 0, 0.0, 0);
    // Standing still, it all goes into the battery that can.
    let now = grid(&g, bat);
    assert!((now.supply - 1600.0).abs() < 5.0 && now.charging == 1000.0, "{now:?}");
    send(&mut g, id);
    g.press(60, 0, 0.0, 0);
    let now = grid(&g, bat);
    assert!(now.level == 1.0 && now.demand == 1000.0 && (now.charging - 600.0).abs() < 5.0, "{now:?}");
}
