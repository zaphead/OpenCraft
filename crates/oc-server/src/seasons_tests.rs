//! A year on a stone floor in the sky, on a server ticked by hand.

use glam::IVec3;
use oc_core::season::{self, snow_in};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, ChunkPos, GameMode, blocks::*, split_block};
use oc_worldgen::boughs;
use oc_worldgen::trees::{Tree, TreeKind};

use crate::DAY_LENGTH_TICKS;
use crate::play_tests::Game;

fn game() -> (Game, IVec3) {
    let mut g = Game::new();
    g.mode(GameMode::Spectator);
    let c = g.floor();
    g.s.world.seasons = true;
    on_day(&mut g, 10.0);
    (g, c)
}

/// Goes to a day of the second year, and waits for the land to look like it.
fn on_day(g: &mut Game, day: f64) {
    g.s.meta.time_ticks = ((season::YEAR as f64 + day) * DAY_LENGTH_TICKS as f64) as u64;
    g.s.sim.seasons.catch_up();
    for _ in 0..4000 {
        g.tick(1);
        if g.s.sim.seasons.caught_up() {
            return;
        }
    }
    panic!("it never gets done");
}

/// Eighths of snow over a cell.
fn snow(g: &Game, p: IVec3) -> i32 {
    (0..8).map_while(|y| snow_in(g.block(p + IVec3::Y * y))).sum()
}

fn saved(g: &mut Game, p: IVec3) -> BlockId {
    g.s.save(true);
    let (c, i) = split_block(p);
    g.s.storage.load_chunk(c).expect("it was changed").blocks.get(i)
}

#[test]
fn snow_lies_out_in_the_open_and_the_grass_is_back_after_it() {
    let (mut g, c) = game();
    let at = |x, y, z| c + IVec3::new(x, y, z);
    g.s.set_blocks(&[(at(3, -1, 3), GRASS), (at(3, 0, 3), TALL_GRASS), (at(-4, 5, 4), GLASS), (at(-4, 0, 4), TORCH), (at(5, 0, -4), STONE)]);
    g.build([(at(-6, 0, -6), SNOW)]);
    g.tick(5);
    let columns = g.s.world.column_mut(ChunkPos::from_block(c).column()).unwrap().heights.clone();
    on_day(&mut g, 24.6);
    let deep: Vec<i32> = (-7..=7).map(|x| snow(&g, at(x, 0, 2))).collect();
    assert!(deep.iter().all(|n| (5..20).contains(n)), "{deep:?}");
    assert!(snow(&g, at(3, 0, 3)) > 4, "over the grass");
    assert_eq!((snow(&g, at(-4, 0, 4)), g.block(at(-4, 0, 4))), (0, TORCH), "a roof of glass keeps it off");
    assert!(snow(&g, at(-4, 6, 4)) > 0 && snow(&g, at(5, 1, -4)) > 0, "it's on top instead");
    assert_eq!(g.block(at(-6, 0, -6)), SNOW);
    // Light is as it was, and so is what's saved.
    assert!(g.s.world.column_mut(ChunkPos::from_block(c).column()).unwrap().heights.top == columns.top);
    assert_eq!((saved(&mut g, at(3, 0, 3)), saved(&mut g, at(0, 0, 2)), saved(&mut g, at(-6, 0, -6))), (TALL_GRASS, AIR, SNOW));
    on_day(&mut g, 7.0);
    assert_eq!((snow(&g, at(0, 0, 2)), g.block(at(3, 0, 3)), g.block(at(3, -1, 3))), (0, TALL_GRASS, GRASS));
    assert_eq!(g.block(at(-6, 0, -6)), SNOW, "what somebody built stays");
    assert!(g.s.world.under.is_empty() && g.s.sim.seasons.moved.is_empty());
}

#[test]
fn a_path_dug_through_snow_is_still_there_after_a_restart() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = Game::join(crate::play_tests::server(dir.path()), None);
    g.mode(GameMode::Spectator);
    let c = g.floor();
    g.s.world.seasons = true;
    on_day(&mut g, 23.0);
    let path: Vec<IVec3> = (-6..=6).map(|x| c + IVec3::new(x, 0, 3)).collect();
    let before = snow(&g, path[3] + IVec3::Z * 3);
    assert!(before > 3 && path.iter().all(|p| snow(&g, *p) > 0));
    let dug: Vec<_> = path.iter().flat_map(|p| (0..4).map(|y| (*p + IVec3::Y * y, AIR))).collect();
    g.s.set_blocks(&dug);
    g.tick(100);
    let left = |g: &Game| path.iter().map(|p| snow(g, *p)).sum::<i32>();
    let some = left(&g);
    assert!(some < before * 5, "a little falls back in: {some}");
    let when = g.s.meta.time_ticks;
    g.s.save(true);
    drop(g);
    let mut s = crate::play_tests::server(dir.path());
    s.world.seasons = true;
    s.world.set_clock(when);
    let mut g = Game::join(s, None);
    g.go(c.as_dvec3());
    g.tick(300);
    assert!((left(&g) - some).abs() <= 8, "{} of {some}", left(&g));
    assert!(snow(&g, path[3] + IVec3::Z * 3) + 1 >= before, "the rest is where it was");
    // More falls on it in time.
    on_day(&mut g, 24.9);
    assert!(left(&g) > some);
}

#[test]
fn water_freezes_and_runs_again() {
    let (mut g, c) = game();
    let at = |x, y, z| c + IVec3::new(x, y, z);
    let rim: Vec<_> = (2..=6).flat_map(|x| (2..=6).map(move |z| (x, z))).map(|(x, z)| (at(x, 0, z), if (3..=5).contains(&x) && (3..=5).contains(&z) { WATER } else { STONE })).collect();
    g.s.set_blocks(&rim);
    g.tick(40);
    let pool: Vec<IVec3> = rim.iter().filter(|(_, b)| *b == WATER).map(|(p, _)| *p).collect();
    let wet = |g: &Game| pool.iter().map(|p| g.block(*p).thawed().water_depth()).sum::<f64>();
    let before = wet(&g);
    assert!(pool.iter().all(|p| g.block(*p).is_water()));
    on_day(&mut g, 23.0);
    assert!(pool.iter().all(|p| g.block(*p).is_frozen() && g.block(*p).def().solid));
    assert!(pool.iter().all(|p| g.s.world.water_top(*p) == f64::NEG_INFINITY && snow(&g, *p + IVec3::Y) == 0));
    assert!(saved(&mut g, pool[0]).is_water());
    // With its bank gone it stays where it is, until spring.
    g.s.set_blocks(&[(at(2, 0, 4), AIR)]);
    g.tick(100);
    assert_eq!(wet(&g), before);
    on_day(&mut g, 2.0);
    assert!(pool.iter().all(|p| g.block(*p).is_water()));
    // Snow may still lie in the gap.
    on_day(&mut g, 7.0);
    g.tick(200);
    assert!(pool.iter().all(|p| !g.block(*p).is_frozen()) && wet(&g) < before * 0.8, "{} of {before}", wet(&g));
}

#[test]
fn crops_out_in_the_cold_die_and_those_under_glass_grow_on() {
    let (mut g, c) = game();
    let (out, inside) = (c + IVec3::new(-3, 0, 3), c + IVec3::new(4, 0, 3));
    let glass: Vec<_> = (-1..=1).flat_map(|x| (-1..=1).flat_map(move |z| (0..=2).map(move |y| IVec3::new(x, y, z)))).filter(|d| d.y == 2 || d.x != 0 || d.z != 0).map(|d| (inside + d, GLASS)).collect();
    g.build(glass);
    for p in [out, inside] {
        g.s.set_blocks(&[(p - IVec3::Y, WET_SOIL), (p, WHEAT)]);
    }
    let sapling = c + IVec3::new(-5, 0, -5);
    g.s.set_blocks(&[(sapling - IVec3::Y, GRASS), (sapling, SAPLING)]);
    g.tick(5);
    assert!(g.s.sim.growing.contains_key(&out));
    on_day(&mut g, 21.8);
    assert_ne!(g.block(out).crop_stage(), Some(0));
    assert!(g.block(out).crop_stage().is_none() && g.block(inside).crop_stage().is_some());
    on_day(&mut g, 24.0);
    g.tick(100);
    assert!(g.block(inside).crop_stage() > Some(0), "it has light");
    assert_eq!(g.block(sapling), SAPLING, "that waits");
}

#[test]
fn trees_go_bare_and_are_green_again() {
    let (mut g, c) = game();
    let root = c + IVec3::new(3, -1, 3);
    let mut cells = vec![(root, DIRT)];
    boughs::raise(&Tree::new(root, TreeKind::Oak, 3), |d, b, _| cells.push((root + d, b)));
    g.s.set_blocks(&cells);
    let leaves: Vec<IVec3> = cells.iter().filter(|(p, b)| b.is_leaves() && g.block(*p).is_leaves()).map(|(p, _)| *p).collect();
    assert!(leaves.len() > 30);
    let share = |g: &Game, f: fn(BlockId) -> bool| leaves.iter().filter(|p| f(g.block(**p))).count() as f64 / leaves.len() as f64;
    on_day(&mut g, 17.0);
    assert!(share(&g, BlockId::is_turned) > 0.3);
    on_day(&mut g, 23.0);
    assert_eq!(share(&g, BlockId::is_bare), 1.0);
    assert_eq!(saved(&mut g, leaves[0]), g.block(leaves[0]).family());
    // Some are lost with a branch, the rest hang on all winter.
    g.tick(200);
    on_day(&mut g, 8.0);
    assert_eq!(share(&g, |b| b == LEAVES), 1.0);
}

#[test]
fn deep_snow_on_a_slope_slides_when_it_is_touched() {
    let (mut g, c) = game();
    let spots = || (-9..=9).flat_map(|x| (-9..=9).map(move |z| (x, z)));
    let year = (2..4000u64).find(|y| spots().all(|(x, z)| season::waits_to_slide(c.x + x, c.z + z, *y))).expect("a year it waits");
    // Stairs up along x.
    let tall = |x: i32| (x + 8) / 2;
    let slopes: Vec<_> = (-8..=8).flat_map(|x| (-8..=8).flat_map(move |z| (0..=tall(x)).map(move |y| (c + IVec3::new(x, y, z), STONE)))).collect();
    g.s.set_blocks(&slopes);
    g.tick(5);
    on_day(&mut g, (year - 2) as f64 * season::YEAR as f64 + 24.3);
    assert_eq!(g.s.winter().year, year);
    let over = |g: &Game, x: i32, z: i32| snow(g, c + IVec3::new(x, tall(x) + 1, z));
    let upper = |g: &Game| -> i32 { (0..=6).flat_map(|x| (-6..=6).map(move |z| (x, z))).map(|(x, z)| over(g, x, z)).sum() };
    let before = upper(&g);
    assert!(before > 7 * 13 * 6, "{before}");
    g.tick(40);
    assert!(g.s.sim.pieces.is_empty(), "it lies still when nothing touches it");
    // Take some away from the foot of the slope.
    let foot: Vec<_> = (-2..=2).flat_map(|z| (0..4).map(move |y| (c + IVec3::new(-2, tall(-2) + 1 + y, z), AIR))).collect();
    g.s.set_blocks(&foot);
    let mut last = 0;
    for t in 0..1200 {
        if g.tick(1).iter().any(|m| matches!(m, oc_protocol::ServerMsg::Rubble(_))) {
            last = t;
        }
    }
    println!("{before} to {}, the last of it after {last} ticks", upper(&g));
    assert!((20..900).contains(&last) && g.s.sim.pieces.is_empty(), "{last}");
    assert!(upper(&g) * 2 < before, "{before} to {}", upper(&g));
    assert!(!g.s.sim.seasons.moved.is_empty());
}

/// Only where it waits to slide is snow steeper than it can lie.
#[test]
fn snow_that_does_not_wait_to_slide_lies_still_however_it_is_touched() {
    let (mut g, c) = game();
    let spots = || (-9..=9).flat_map(|x| (-9..=9).map(move |z| (x, z)));
    let year = (2..200u64).find(|y| spots().all(|(x, z)| !season::waits_to_slide(c.x + x, c.z + z, *y))).expect("a quiet year");
    // Steps, a cliff, and holes.
    let tall = |x: i32, z: i32| (x + 8) / 2 + if z > 3 { 3 } else { 0 } - (x * 7 + z * 5).rem_euclid(11) / 9;
    let stone: Vec<_> = spots().flat_map(|(x, z)| (0..=tall(x, z)).map(move |y| (c + IVec3::new(x, y, z), STONE))).collect();
    g.s.set_blocks(&stone);
    g.tick(5);
    for day in [22.6, 23.6, 24.6] {
        on_day(&mut g, (year - 2) as f64 * season::YEAR as f64 + day);
        assert_eq!(g.s.winter().year, year);
        for (x, z) in spots() {
            for y in -1..16 {
                g.s.sim.loose.push_back((c + IVec3::new(x, y, z), None));
            }
        }
        let slid = g.tick(3).into_iter().filter(|m| matches!(m, oc_protocol::ServerMsg::Rubble(_))).count();
        assert_eq!(slid, 0, "day {day}");
    }
}

/// In a drift it gets three blocks deep, holds, and shrinks when it's mild.
#[test]
fn drifts_get_three_blocks_deep_and_melt_when_it_is_warm() {
    let (mut g, c) = game();
    let seed = g.s.meta.seed;
    let end = |y: u64| (y * season::YEAR) as f64 * DAY_LENGTH_TICKS as f64;
    let deep = |y: &u64| {
        let t = end(*y) as u64 - 2000;
        let w = season::Winter::at(seed, t);
        (-2..=2).all(|x| (-2..=2).all(|z| w.lies(t, 0.0, (c.x + x, c.z + z)) >= season::DEEPEST - 1 && !season::waits_to_slide(c.x + x, c.z + z, w.year)))
    };
    let year = (2..2000).find(deep).expect("a drift");
    on_day(&mut g, (year - 1) as f64 * season::YEAR as f64 - 2000.0 / DAY_LENGTH_TICKS as f64);
    assert!(snow(&g, c) >= 23, "{}", snow(&g, c));
    for y in 0..5 {
        g.s.sim.loose.push_back((c + IVec3::Y * y, None));
    }
    g.tick(20);
    assert!(g.s.sim.pieces.is_empty() && snow(&g, c) >= 23);
    // The first days of spring.
    let first = snow(&g, c);
    on_day(&mut g, (year - 1) as f64 * season::YEAR as f64 + 2.0);
    assert!(g.s.temperature() > season::FREEZING);
    let then = snow(&g, c);
    assert!(then < first, "{first} to {then}");
    on_day(&mut g, (year - 1) as f64 * season::YEAR as f64 + 9.0);
    assert_eq!(snow(&g, c), 0);
}

#[test]
fn time_can_be_sped_up_and_sent_on_to_a_season() {
    let (mut g, _) = game();
    let say = |g: &mut Game, line: &str| {
        g.s.handle_command(0, line.into());
        let t = g.s.meta.time_ticks;
        g.tick(1);
        (g.s.meta.time_ticks - t, season::season(g.s.meta.time_ticks))
    };
    assert_eq!(say(&mut g, "time set winter"), (1, (season::Season::Winter, 1)));
    assert_eq!(say(&mut g, "time set spring"), (1, (season::Season::Spring, 1)));
    assert_eq!(say(&mut g, "time speed 100").0, 100);
    assert_eq!(say(&mut g, "time speed 1").0, 1);
    say(&mut g, "time set winter");
    say(&mut g, "time set noon");
    assert!((g.s.time().day_fraction(0.0) - 0.25).abs() < 0.001);
    let told = g.tick(25).into_iter().find_map(|m| if let oc_protocol::ServerMsg::Weather(w) = m { Some(w) } else { None });
    assert!(told.is_some() || g.s.sim.sky.now.cloud >= 0.0);
}
