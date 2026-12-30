//! Electricity, put up by hand and run by a server.

use glam::{DVec3, IVec3};
use oc_core::blocks::*;
use oc_core::power::{GridReading, Hours, Idle, PartReading};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, GameMode, wheel};
use oc_protocol::{ClientMsg, Connection, ServerMsg};

use crate::play_tests::{Game, friend, heard, server};

/// Wire on the floor, and small parts standing on it.
const DOWN: u8 = 3;

pub(crate) fn wire() -> BlockId {
    BlockId::wire(1 << DOWN)
}

pub(crate) fn on_floor(b: BlockId) -> BlockId {
    b.with_variant(DOWN)
}

pub(crate) fn at(x: i32, y: i32, z: i32) -> IVec3 {
    IVec3::new(x, y, z)
}

pub(crate) fn game() -> (Game, IVec3) {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let c = g.floor();
    (g, c)
}

pub(crate) fn charge(g: &mut Game, p: IVec3, wh: f32) {
    g.s.sim.power.parts.get_mut(&p).expect("a battery").charge = wh as f64;
}

pub(crate) fn grid(g: &Game, p: IVec3) -> GridReading {
    g.s.reading(p).expect("something electric").grid.expect("on a grid")
}

pub(crate) fn draws(g: &Game, p: IVec3) -> f32 {
    match g.s.reading(p).unwrap().part {
        PartReading::Device(w) => w,
        r => panic!("{r:?}"),
    }
}

/// How much water there is in some cells.
fn water_in(g: &Game, lo: IVec3, hi: IVec3) -> f32 {
    let columns = (lo.x..=hi.x).flat_map(|x| (lo.z..=hi.z).map(move |z| at(x, lo.y, z)));
    columns.map(|p| (lo.y..=hi.y).map(|y| (g.s.world.water_top(p.with_y(y)) - y as f64).max(0.0) as f32).sum::<f32>()).sum()
}

#[test]
fn a_generator_brings_the_old_mill_back_to_life() {
    let mut g = Game::new();
    g.mode(GameMode::Creative);
    let mill = g.s.world.land.places.mill;
    g.go(mill.as_dvec3() + DVec3::Y * 12.0);
    let cells = (-20..20).flat_map(|x| (-20..20).flat_map(move |z| (-3..6).map(move |y| at(x, y, z) + mill)));
    let w = cells.into_iter().find(|p| g.s.world.block(*p) == Some(WATER_WHEEL)).expect("the mill has a wheel");
    let axis = wheel::axis(&g.s.world, w);
    let inward = if g.block(w + axis).is_log() { axis } else { -axis };
    let end = (1..20).map(|i| w + inward * i).find(|p| !g.block(*p).is_log()).unwrap();
    assert!(g.block(end).is_air(), "there's room for it at the end of the axle, not {}", g.block(end).def().name);
    g.build([(end, GENERATOR)]);
    g.tick(20 * 20);
    let Some(PartReading::Source { makes: made, most }) = g.s.reading(end).map(|r| r.part) else { panic!("it's turned by the wheel") };
    println!("the mill makes {made} W; generator at {end}, wheel at {w}");
    assert!(made > 60.0 && most == 100.0, "{made}");
    // It says as much of the wheel, and nothing without its axle.
    assert!(matches!(g.s.reading(w).unwrap().part, PartReading::Source { makes, .. } if makes > 60.0));
    g.build([(end - inward, AIR)]);
    g.tick(40);
    assert_eq!(g.s.reading(end).unwrap().part, PartReading::Idle(Idle::Alone));
}

#[test]
fn a_grid_at_sixty_percent_runs_everything_at_sixty_percent() {
    let (mut g, c) = game();
    // One small battery gives 200 W; five pumps, eight lamps and the like
    // want a third of a kilowatt.
    let bat = c + at(-6, 0, 0);
    let mut cells = vec![(bat, SMALL_BATTERY)];
    cells.extend((-5..=6).map(|x| (c + at(x, 0, 0), wire())));
    // Pumps along one side, each over some water, pouring out on top.
    let pumps: Vec<IVec3> = (0..5).map(|i| c + at(-5 + i * 2, 0, 1)).collect();
    for p in &pumps {
        cells.push((*p, PUMP));
        cells.push((*p - IVec3::Y, WATER));
    }
    cells.extend((0..8).map(|i| (c + at(-5 + i, 0, -1), on_floor(ELECTRIC_LAMP))));
    // Set there, not built: over water they'd fall in.
    g.s.set_blocks(&cells);
    g.tick(20);
    charge(&mut g, bat, 600.0);
    g.tick(20);
    let now = grid(&g, bat);
    let need = 5.0 * 50.0 + 8.0 * 10.0;
    assert_eq!((now.supply, now.demand), (0.0, need));
    assert!((now.level - 200.0 / need).abs() < 1e-4 && (now.charging + 200.0).abs() < 0.01, "{now:?}");
    for p in &pumps {
        assert!((draws(&g, *p) - 50.0 * now.level).abs() < 0.01);
    }
    for i in 0..8 {
        let lamp = c + at(-5 + i, 0, -1);
        assert_eq!((draws(&g, lamp), g.block(lamp).lamp_step()), (10.0 * now.level, Some(5)), "lamp {i}");
    }
    // Flat, it all goes dark at once.
    charge(&mut g, bat, 0.0);
    g.tick(8);
    assert_eq!((grid(&g, bat).level, g.block(c + at(-5, 0, -1)).lamp_step()), (0.0, Some(0)));
}

#[test]
fn a_pump_moves_water_and_makes_none() {
    let (mut g, c) = game();
    // A walled pit three wide with two blocks of water, and a tub higher up.
    let mut cells = Vec::new();
    for x in -1..=9 {
        for z in -2..=2i32 {
            for y in 0..3 {
                let wall = x == -1 || x == 3 || x == 9 || z.abs() == 2 || y == 0 && x > 3;
                cells.push((c + at(x, y, z), if wall { STONE } else { AIR }));
            }
        }
    }
    g.build(cells);
    g.tick(5);
    for x in 0..3 {
        for z in -1..=1 {
            g.build([(c + at(x, 0, z), WATER)]);
        }
    }
    g.tick(40);
    let (pit, tub) = ((c + at(0, 0, -1), c + at(2, 2, 1)), (c + at(4, 1, -1), c + at(8, 2, 1)));
    let before = water_in(&g, pit.0, pit.1);
    assert!((before - 9.0).abs() < 0.2, "{before}");
    // The pump stands on the wall between with a pipe down to neither: it
    // touches the pit from above, and its pipe ends over the tub.
    let pump = c + at(2, 1, 0);
    let pipes = [at(2, 2, 0), at(2, 3, 0), at(3, 3, 0), at(4, 3, 0)].map(|p| (c + p, PIPE));
    let bat = c + at(3, 3, 1);
    g.build(pipes.into_iter().chain([(pump, PUMP), (bat, SMALL_BATTERY), (c + at(2, 3, 1), STONE), (c + at(2, 2, 1), STONE), (c + at(3, 4, 1), wire())]));
    // Wire down from the battery to the pump's side.
    g.build([(c + at(2, 4, 1), wire()), (c + at(1, 3, 1), BlockId::wire(1)), (c + at(1, 2, 1), BlockId::wire(1)), (c + at(1, 1, 1), BlockId::wire(1 << 4)), (c + at(2, 1, 1), BlockId::wire(1 << 2 | 1 << 4))]);
    g.tick(20);
    charge(&mut g, bat, 600.0);
    g.tick(20 * 10);
    let r = g.s.reading(pump).unwrap();
    assert!(r.grid.is_some_and(|n| n.level == 1.0), "{r:?}");
    assert_eq!(g.block(pump), PUMP_ON, "everybody sees it's at work");
    let (low, high) = (water_in(&g, pit.0, pit.1), water_in(&g, tub.0, tub.1));
    assert!((before - low - 3.0).abs() < 0.2, "it moves 0.3 a second: {before} -> {low}");
    // Some of it is still falling, and what spreads thinly soaks away.
    assert!(high > 1.5 && high <= before - low, "tub {high}");
    // Once the pit is as good as dry it draws nothing.
    g.tick(20 * 60);
    assert_eq!((draws(&g, pump), g.block(pump)), (0.0, PUMP));
}

#[test]
fn a_lamplit_room_grows_wheat_and_a_dark_one_doesnt() {
    let (mut g, c) = game();
    // Two sealed rooms with a field in each, and a lamp in one.
    let mut cells = Vec::new();
    for x in -6..=6 {
        for y in 0..5 {
            for z in -3..=3i32 {
                let wall = x == -6 || x == 0 || x == 6 || y == 4 || z.abs() == 3;
                cells.push((c + at(x, y, z), if wall { STONE } else { AIR }));
            }
        }
    }
    let fields = [c + at(-3, 0, 0), c + at(3, 0, 0)];
    for f in fields {
        cells.push((f - IVec3::Y, TILLED_SOIL));
        cells.push((f, WHEAT.with_variant(0)));
    }
    let (bat, lamp) = (c + at(-4, 0, -2), c + at(-3, 0, -2));
    cells.extend([(bat, SMALL_BATTERY), (lamp, on_floor(ELECTRIC_LAMP))]);
    // Set there, not built, or so wide a roof would come down.
    g.s.set_blocks(&cells);
    g.s.meta.time_ticks = crate::DAY_LENGTH_TICKS / 4;
    g.tick(5);
    charge(&mut g, bat, 600.0);
    for _ in 0..3 {
        g.tick(4);
        for f in fields {
            g.s.sim.growing.insert(f, g.s.tick + 2);
        }
        g.tick(20);
    }
    let stage = |g: &Game, f: IVec3| g.block(f).crop_stage();
    assert_eq!((stage(&g, fields[0]), stage(&g, fields[1])), (Some(3), Some(0)), "lamplit, dark");
    // The roof off, by day, the other grows as well.
    g.build((1..6).flat_map(|x| (-2..=2).map(move |z| (x, z))).map(|(x, z)| (c + at(x, 4, z), AIR)));
    g.tick(20 * 11);
    assert!(stage(&g, fields[1]) > Some(0));
}

#[test]
fn switches_timers_sensors_and_doors() {
    let (mut g, c) = game();
    let bat = c + at(-5, 0, 0);
    let (switch, timer, sensor) = (c + at(-3, 0, 1), c + at(-1, 0, 1), c + at(1, 0, 1));
    let mut cells = vec![(bat, SMALL_BATTERY)];
    cells.extend((-4..=6).map(|x| (c + at(x, 0, 0), wire())));
    for (p, b) in [(switch, SWITCH), (timer, TIMER), (sensor, SENSOR)] {
        cells.extend([(p, on_floor(b)), (p + IVec3::Z, on_floor(ELECTRIC_LAMP))]);
    }
    let door = c + at(6, 0, 1);
    cells.extend([(door, AUTO_DOOR), (door + IVec3::Y, AUTO_DOOR.other_half().unwrap().1)]);
    g.build(cells);
    // Everyone well away, though near enough for it to run.
    g.go(c.as_dvec3() + DVec3::new(0.5, 9.0, 8.5));
    g.s.clients[0].state.flying = true;
    g.s.meta.time_ticks = crate::DAY_LENGTH_TICKS / 4;
    g.tick(2);
    charge(&mut g, bat, 600.0);
    g.tick(100);
    let lit = |g: &Game, p: IVec3| g.block(p + IVec3::Z).lamp_step() == Some(8);
    assert_eq!([switch, timer, sensor].map(|p| lit(&g, p)), [false; 3]);
    assert_eq!((g.block(door).door_step(), grid(&g, bat).demand), (Some(0), 0.0), "nothing draws while it's shut and dark");
    // By hand, by the clock, and by walking up.
    g.s.teleport(0, switch.as_dvec3() + DVec3::new(0.5, 0.0, -1.5));
    g.s.handle_use(0, 90, switch);
    g.tick(8);
    assert!(lit(&g, switch));
    g.s.meta.time_ticks = crate::DAY_LENGTH_TICKS * 3 / 4;
    g.tick(8);
    assert_eq!(g.s.reading(timer).unwrap().part, PartReading::Timer(true, Hours::Night));
    assert!(lit(&g, timer) && lit(&g, sensor), "it's four blocks off");
    g.s.teleport(0, door.as_dvec3() + DVec3::new(0.5, 0.0, 2.0));
    g.tick(12);
    assert_eq!([door, door + IVec3::Y].map(|p| g.block(p).door_step()), [Some(3); 2]);
    // Away again, it all goes back.
    g.s.teleport(0, c.as_dvec3() + DVec3::new(0.5, 0.0, -8.5));
    g.tick(100);
    assert_eq!([door, door + IVec3::Y].map(|p| g.block(p).door_step()), [Some(0); 2]);
    assert!(!lit(&g, sensor));
    // Cut off, a door opens by hand and stays.
    g.build([(c + at(4, 0, 0), AIR)]);
    g.s.teleport(0, door.as_dvec3() + DVec3::new(0.5, 0.0, 2.0));
    g.tick(20);
    assert_eq!(g.block(door).door_step(), Some(0));
    g.s.handle_use(0, 91, door);
    g.tick(20);
    assert_eq!([door, door + IVec3::Y].map(|p| g.block(p).door_step()), [Some(3); 2]);
}

#[test]
fn wires_are_hung_seen_by_everyone_taken_down_and_kept() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(server(dir.path()), None);
    let c = g.floor();
    let (a, b) = (c + at(-4, 1, 0), c + at(4, 1, 0));
    let bat = c + at(-5, 0, 0);
    let lamp = c + at(6, 0, 0);
    g.build([a, b].map(|p| (p - IVec3::Y, STONE)));
    g.build([(a, on_floor(INSULATOR)), (b, on_floor(INSULATOR)), (bat, SMALL_BATTERY), (bat + IVec3::Y, wire()), (lamp, on_floor(ELECTRIC_LAMP))]);
    // Down the side of the far post, and along to the lamp.
    g.build([(b + at(1, -1, 0), BlockId::wire(1 << 1 | 1 << DOWN))]);
    g.tick(3);
    charge(&mut g, bat, 500.0);
    let other = friend(&mut g, "other");
    g.tick(3);
    heard(&other);
    g.s.teleport(0, c.as_dvec3() + DVec3::new(2.5, 0.0, 1.5));
    g.hold("wire", 10);
    let spans = |m: &[ServerMsg]| m.iter().filter_map(|m| if let ServerMsg::Spans { hung, cut } = m { Some((hung.len(), cut.len())) } else { None }).collect::<Vec<_>>();
    // Something solid in the way.
    g.build([(c + at(0, 1, 0), STONE)]);
    g.s.handle_hang(0, 1, a, b);
    assert_eq!((g.count("wire"), g.s.sim.power.spans().len()), (10, 0));
    g.build([(c + at(0, 1, 0), AIR)]);
    g.s.handle_hang(0, 2, a, b);
    g.tick(8);
    assert_eq!((g.count("wire"), g.s.sim.power.spans().len()), (8, 1), "eight blocks take two");
    assert_eq!(spans(&heard(&other)), [(1, 0)]);
    let lit = |g: &Game| g.block(lamp).lamp_step();
    assert_eq!(lit(&g), Some(8), "{:?} {:?}", g.s.reading(bat), g.s.reading(lamp));
    // Whoever points at it is told, and the other has seen it light.
    other.send(ClientMsg::Watch(Some(lamp)));
    g.tick(12);
    assert!(heard(&other).iter().any(|m| matches!(m, ServerMsg::Power(r) if r.part == PartReading::Device(10.0) && r.grid.is_some())));
    // It's all there the next time, and only then does charge go on down.
    g.s.save(true);
    let left = g.s.sim.power.parts[&bat].charge;
    drop(g);
    let mut g = Game::join(server(dir.path()), None);
    assert_eq!(g.s.sim.power.spans().len(), 1);
    assert!((g.s.sim.power.parts[&bat].charge - left).abs() < 0.5);
    g.go(c.as_dvec3() + DVec3::new(2.5, 0.0, 1.5));
    g.tick(30);
    assert_eq!((grid(&g, bat).level, lit(&g)), (1.0, Some(8)));
    // The post it hangs from dug away, the wire comes down and the lamp goes
    // out.
    g.build([(b - IVec3::Y, AIR)]);
    g.s.pop_unsupported(b - IVec3::Y, true);
    g.tick(12);
    assert!(g.s.sim.power.spans().is_empty());
    assert_eq!(lit(&g), Some(0));
    assert!(g.lying("wire") + g.count("wire") >= 10);
}

#[test]
fn a_grid_stands_still_when_nobody_is_near_and_reaches_past_whats_loaded() {
    let (mut g, c) = game();
    let bat = c + at(-6, 0, 0);
    let mut cells = vec![(bat, SMALL_BATTERY)];
    cells.extend((-5..=5).map(|x| (c + at(x, 0, 0), wire())));
    cells.push((c + at(6, 0, 0), on_floor(ELECTRIC_LAMP)));
    g.build(cells);
    g.tick(2);
    charge(&mut g, bat, 600.0);
    g.tick(100);
    let left = g.s.sim.power.parts[&bat].charge;
    assert!(left < 599.5 && left > 598.0, "{left}");
    g.go(c.as_dvec3() + DVec3::new(300.0, 0.0, 0.0));
    g.tick(20);
    let left = g.s.sim.power.parts[&bat].charge;
    g.tick(200);
    assert_eq!(g.s.sim.power.parts[&bat].charge, left);
}
