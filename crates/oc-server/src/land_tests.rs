//! Worlds have to outlive the version that made them.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use glam::{DVec3, IVec2, IVec3};
use oc_core::entity::Animal;
use oc_core::inventory::Button;
use oc_core::world::BlockAccess;
use oc_core::{BlockId, CHUNK_AREA, CHUNK_VOLUME, ChunkPos, ColumnPos, GameMode, InvAction, ItemStack, SlotRef, Window, blocks::*, codec};
use oc_protocol::ServerMsg;
use oc_worldgen::islands::old::OldLook;
use oc_worldgen::biome::Kind;
use oc_worldgen::islands::columns_within;
use oc_worldgen::{GENERATOR_VERSION, Generator};
use rustc_hash::FxHashMap;

use crate::Server;
use crate::play_tests::{Game, config, item};
use crate::storage::{LEVEL_FORMAT, OLDEST_FORMAT, SavedChunk, read_level_meta};

fn open(dir: &Path, later: u32) -> anyhow::Result<Server> {
    let twist = if later == 0 { 0 } else { 0xD1FF * later as u64 };
    crate::open_with(config(dir), crossbeam_channel::unbounded().1, GENERATOR_VERSION + later, twist)
}

fn play(dir: &Path, later: u32) -> Game {
    Game::join(open(dir, later).unwrap(), None)
}

fn samples() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/worlds")
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for f in std::fs::read_dir(from).unwrap().flatten() {
        let to = to.join(f.file_name());
        if f.path().is_dir() {
            copy(&f.path(), &to);
        } else {
            std::fs::copy(f.path(), to).unwrap();
        }
    }
}

/// Every file of a world with what's in it, leaving out backups.
fn files(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut out: Vec<_> = ["", "chunks", "columns"]
        .iter()
        .flat_map(|d| std::fs::read_dir(dir.join(d)).unwrap().flatten())
        .filter(|f| f.path().is_file() && f.file_name() != "session.lock")
        .map(|f| (f.path().strip_prefix(dir).unwrap().to_path_buf(), std::fs::read(f.path()).unwrap()))
        .collect();
    out.sort();
    out
}

/// Where things are in the sample worlds, from where you wake.
struct Sample {
    pit: IVec3,
    room: IVec3,
    chest: IVec3,
    fire: IVec3,
}

impl Sample {
    fn of(s: &Server) -> Self {
        let feet = DVec3::from_array(s.meta.spawn).floor().as_ivec3();
        let room = feet + IVec3::Y * 14;
        Self { pit: feet + IVec3::new(2, -1, 0), room, chest: room + IVec3::new(-3, 0, 0), fire: room + IVec3::new(2, 0, 3) }
    }
}

/// Makes a sample world of today's format, for when it has become an old one:
/// `cargo test -p oc-server write_sample_world -- --ignored`
#[test]
#[ignore = "writes into the source tree"]
fn write_sample_world() {
    let dir = samples().join(format!("format-{LEVEL_FORMAT}"));
    assert!(!dir.exists(), "there is one already");
    let temp = tempfile::tempdir().unwrap();
    let mut g = play(temp.path(), 0);
    let at = Sample::of(&g.s);
    g.go(DVec3::from_array(g.s.meta.spawn));
    g.s.set_blocks(&[(at.pit, AIR), (at.pit - IVec3::Y, GLASS)]);
    let c = g.floor();
    assert_eq!(c, at.room);
    g.build([(c + IVec3::new(3, 0, 0), GLASS), (c + IVec3::new(3, 1, 0), PLANKS), (c + IVec3::new(4, 0, 0), LANTERN)]);
    g.hold("chest", 1);
    g.place(at.chest - IVec3::Y, IVec3::Y, 0);
    g.hold("iron", 9);
    g.act(InvAction::Open(Window::Chest(at.chest)));
    g.act(InvAction::Click { slot: SlotRef::Inv(0), button: Button::Left, shift: true });
    g.act(InvAction::Close);
    g.build([(at.fire, FURNACE)]);
    g.hold("coal", 4);
    g.act(InvAction::Open(Window::Furnace(at.fire)));
    g.act(InvAction::Click { slot: SlotRef::Inv(0), button: Button::Left, shift: true });
    g.act(InvAction::Close);
    g.s.add_animal(Animal::Sheep, c.as_dvec3() + DVec3::new(-2.5, 0.0, -4.5), false);
    g.s.add_bag(c.as_dvec3() + DVec3::new(5.5, 0.5, 5.5), vec![ItemStack::new(item("steel"), 3)], true, None);
    g.hold("stone_axe", 1);
    g.s.clients[0].inv.slots[0].as_mut().unwrap().damage = 5;
    g.tick(20);
    // Whole islands would make it a big one. A few columns do.
    g.s.save(true);
    drop(g);
    copy(temp.path(), &dir);
    let _ = std::fs::remove_file(dir.join("session.lock"));
}

fn check_sample(g: &mut Game, name: &str) {
    let at = Sample::of(&g.s);
    let c = at.room;
    let me = &g.s.clients[0];
    let axe = me.inv.slots[0].unwrap();
    assert_eq!((axe.item, axe.damage), (item("stone_axe"), 5), "{name}");
    assert_eq!(me.state.pos.floor().as_ivec3(), c, "{name}: you are where you were");
    g.go(c.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
    assert_eq!((g.block(at.pit), g.block(at.pit - IVec3::Y)), (AIR, GLASS), "{name}");
    assert_eq!([(3, 0), (3, 1), (4, 0)].map(|(x, y)| g.block(c + IVec3::new(x, y, 0))), [GLASS, PLANKS, LANTERN], "{name}");
    assert_eq!(g.block(c - IVec3::Y), STONE, "{name}");
    assert!(g.s.sim.built.contains(&(c + IVec3::new(3, 0, 0))), "{name}: still counts as built");
    g.act(InvAction::Open(Window::Chest(at.chest)));
    assert_eq!(g.s.clients[0].inv.chest.iter().flatten().map(|s| (s.item, s.count)).collect::<Vec<_>>(), [(item("iron"), 9)], "{name}");
    g.act(InvAction::Close);
    let fuel = g.s.sim.furnaces[&at.fire].slots.iter().flatten().map(|s| (s.item, s.count)).collect::<Vec<_>>();
    assert_eq!(fuel, [(item("coal"), 4)], "{name}");
    assert!(g.s.animals.values().any(|b| b.kind == Animal::Sheep), "{name}");
    assert!(g.s.bags.values().any(|b| b.items == [ItemStack::new(item("steel"), 3)]), "{name}");
}

#[test]
fn every_older_format_still_opens() {
    for format in OLDEST_FORMAT..=LEVEL_FORMAT {
        let name = format!("format-{format}");
        let sample = samples().join(&name);
        assert!(sample.exists(), "no sample of format {format}: see write_sample_world");
        let dir = tempfile::tempdir().unwrap();
        copy(&sample, dir.path());
        assert_eq!(read_level_meta(dir.path()).unwrap().format, format);
        // Twice over, and then after the land has changed too.
        for (round, later) in [0, 0, 1].into_iter().enumerate() {
            let mut g = play(dir.path(), later);
            check_sample(&mut g, &format!("{name}, round {round}"));
            g.go(Sample::of(&g.s).room.as_dvec3() + DVec3::new(0.5, 0.0, 0.5));
            g.s.shutdown();
        }
        assert_eq!(read_level_meta(dir.path()).unwrap().format, LEVEL_FORMAT);
        if format < LEVEL_FORMAT {
            assert_eq!(files(&dir.path().join("backups").join(&name)), files(&sample), "as it was before");
        }
    }
}

#[test]
fn a_file_that_cant_be_read_is_never_written_over() {
    let dir = tempfile::tempdir().unwrap();
    copy(&samples().join("format-3"), dir.path());
    play(dir.path(), 0).s.shutdown();
    for (name, bytes) in [("world.bin", &b"OCW\0\x63later"[..]), ("world.bin", b"OCW\0\x01"), ("world.bin", b""), ("land.json", b"{ \"format\": 9 }"), ("land.json", b"")] {
        let path = dir.path().join(name);
        let good = std::fs::read(&path).unwrap();
        std::fs::write(&path, bytes).unwrap();
        assert!(open(dir.path(), 0).is_err(), "{name}");
        assert_eq!(std::fs::read(&path).unwrap(), bytes);
        std::fs::write(&path, good).unwrap();
    }
    check_sample(&mut play(dir.path(), 0), "after all that");
}

/// Waits until all the land that's to be kept is.
fn settle(g: &mut Game) {
    g.tick(21);
    g.s.world.finish_land(Instant::now() + Duration::from_secs(60));
    assert_eq!(g.s.world.land.left(), 0);
}

/// The saved chunks of some columns.
fn on_disk(s: &Server, columns: &[ColumnPos]) -> FxHashMap<ChunkPos, SavedChunk> {
    let all = s.storage.all_chunks().unwrap().into_iter().filter(|p| columns.contains(&p.column()));
    all.map(|p| (p, s.storage.load_chunk(p).unwrap())).collect()
}

#[test]
fn land_people_have_been_to_outlives_the_generator() {
    let dir = tempfile::tempdir().unwrap();
    let before = Generator::new(7);
    let w = before.islands();
    let home = w.isles_in(glam::DVec2::ZERO, glam::DVec2::ZERO).into_iter().find(|i| i.home).unwrap();
    let mut g = play(dir.path(), 0);
    let start = g.s.clients[0].state.pos;
    g.go(start);
    g.mode(GameMode::Creative);
    let feet = start.floor().as_ivec3();
    let top = |x: i32| (-6..6).rev().map(|y| feet + IVec3::new(x, y, 0)).find(|p| g.block(*p).def().solid).unwrap();
    let (dug, put) = (top(2), top(-2) + IVec3::Y);
    g.s.handle_break(0, 1, dug);
    g.hold("glass", 1);
    g.place(put - IVec3::Y, IVec3::Y, 0);
    assert_eq!((g.block(dug), g.block(put)), (AIR, GLASS));
    settle(&mut g);
    g.s.shutdown();
    let kept: Vec<ColumnPos> = columns_within(home.center, home.reach()).map(|c| ColumnPos(c, 1)).collect();
    assert!(kept.iter().all(|c| g.s.world.land.keeps(*c)));
    // Whole, and just as it was made wherever nothing has happened.
    let mut left = on_disk(&g.s, &kept);
    let mut untouched = 0;
    for col in &kept {
        for y in w.span(col.0).map(|(lo, hi)| lo..=hi).into_iter().flatten() {
            let c = &left[&col.chunk(y)];
            assert!(c.touched || c.blocks == before.generate(col.chunk(y)), "{col:?}, {y}");
            untouched += !c.touched as usize;
        }
    }
    assert!(untouched > 500, "{untouched}");
    drop(g);

    // Three generators later.
    let mut was: Option<FxHashMap<ChunkPos, SavedChunk>> = None;
    for later in 1..=3 {
        let mut g = play(dir.path(), later);
        let storage = &g.s.storage;
        let now = on_disk(&g.s, &kept);
        // All of home is as I left it.
        let (mut land, mut strays) = (0, 0);
        for col in &kept {
            let n = w.nature(col.0);
            let Some((lo, hi)) = w.span(col.0) else { continue };
            let heights = storage.load_column(*col).unwrap();
            for y in lo..=hi {
                let pos = col.chunk(y);
                let (made, is) = (&left[&pos].blocks, &now[&pos].blocks);
                for i in 0..CHUNK_VOLUME {
                    let p = pos.origin() + IVec3::from(oc_core::local_xyz(i));
                    let mine = n.owner.get(i % CHUNK_AREA).is_none_or(|o| *o == 0 || n.isles[*o as usize - 1] == home.id);
                    if mine {
                        assert_eq!(is.get(i), made.get(i), "{later}: at {p}");
                        land += (is.get(i) != AIR) as usize;
                    } else {
                        // Neighbours are there whole, or not at all.
                        assert!(is.get(i) == AIR || is.get(i) == made.get(i), "{later}: at {p}");
                        strays += (is.get(i) != made.get(i)) as usize;
                    }
                    assert!(is.get(i).opacity() == 0 || heights.top[i % CHUNK_AREA] >= p.y, "{later}: heights at {p}");
                }
            }
        }
        assert!(land > 1_000_000, "{land} blocks");
        println!("{later}: {land} blocks of home as they were, {strays} of others cleared away");
        // And where nobody goes, not even that changes from then on.
        for (p, c) in was.iter().flatten().filter(|(p, _)| (p.0.x * 32).abs().max((p.0.z * 32).abs()) > 160) {
            assert!(now[p].blocks == c.blocks, "{later}: {p:?} changed");
        }
        was = Some(now);

        // The new generator has kept clear of it.
        let generator = g.s.world.generator();
        let new = generator.islands();
        assert!(!new.has_home() && kept.iter().all(|c| new.span(c.0).is_none()));
        let msg = g.s.old_land().unwrap();
        if later == 1 {
            old_land_is_seen_from_afar(&mut g, was.as_ref().unwrap());
        }
        assert!(msg.home.is_some() && msg.isles.iter().any(|i| i.middle.x == 0.0 && i.kind == "meadow"));

        // It's still home: rivers run, animals would know it, and so on.
        g.go(start);
        assert_eq!((g.block(dug), g.block(put)), (AIR, GLASS));
        let c = IVec2::new(start.x as i32, start.z as i32) >> 5;
        let near = (-3..=3).flat_map(|z| (-3..=3).map(move |x| c + IVec2::new(x, z)));
        assert!(near.clone().any(|c| !g.s.world.rivers_in(c).is_empty()));
        for c in near {
            assert_eq!(g.s.world.rivers_in(c), w.rivers_in(c));
            assert_eq!(g.s.world.lakes_in(c), w.lakes_in(c));
        }
        for (x, z) in (0..32).flat_map(|x| (0..32).map(move |z| (x - 16, z - 16))) {
            assert_eq!(g.s.world.spring(x, z), w.spring(x, z));
        }
        assert_eq!(g.s.world.kind_at(0, 60), Some(Kind::Meadow));
        assert_eq!(g.s.world.land.places.chest, w.mill_chest());
        for place in ["home", "mill", "lighthouse", "orchard", "falls", "island", "stony", "mesa"] {
            g.s.handle_command(0, format!("goto {place}"));
            let at = g.s.clients[0].state.pos;
            assert!(place == "home" || at.distance(start) > 20.0, "{later}: {place} is at {at}");
            g.s.teleport(0, start);
        }
        settle(&mut g);
        // Whatever has flowed or grown since counts from here.
        g.s.shutdown();
        left = on_disk(&g.s, &kept);
    }
    assert!(dir.path().join(format!("backups/generator-{GENERATOR_VERSION}/level.json")).exists());
}

#[test]
fn rivers_keep_their_level_on_older_land() {
    let dir = tempfile::tempdir().unwrap();
    let mut depths = Vec::new();
    for later in [0, 1] {
        let mut g = play(dir.path(), later);
        let p = DVec3::from_array(g.s.meta.spawn);
        g.go(p);
        g.tick(600);
        let c = p.floor().as_ivec3();
        let water = |x: i32, z: i32| (-12..4).map(|y| g.s.world.block(c + IVec3::new(x, y, z)).unwrap().water_depth()).sum::<f64>();
        depths.push((-20..=20).flat_map(|x| (-20..=20).map(move |z| (x, z))).map(|(x, z)| water(x, z)).sum::<f64>());
        settle(&mut g);
        g.s.shutdown();
    }
    println!("{depths:?}");
    assert!(depths[0] > 100.0 && (depths[0] - depths[1]).abs() < depths[0] * 0.03, "{depths:?}");
}

#[test]
fn land_only_seen_from_afar_is_made_anew() {
    let dir = tempfile::tempdir().unwrap();
    let before = Generator::new(7);
    let far = before.islands().isles_in(glam::DVec2::splat(-1100.0), glam::DVec2::splat(1100.0));
    let far = far.iter().find(|i| i.great && i.center.length() > 1000.0).unwrap();
    let mut g = play(dir.path(), 0);
    // Some way off, in the open, so chunks of it load.
    let to = far.center - far.center.normalize() * (far.radius * 1.36 + 70.0);
    g.go(DVec3::new(to.x, far.base as f64 + 60.0, to.y));
    g.tick(21);
    assert!(!g.s.world.land.old_isles().any(|_| true));
    assert!(!g.s.world.land.keeps(ColumnPos::from_block(far.center.x as i32, 1000, far.center.y as i32)));
    settle(&mut g);
    g.s.shutdown();
    drop(g);
    let g = play(dir.path(), 1);
    for p in g.s.storage.all_chunks().unwrap() {
        assert!(g.s.world.land.keeps(p.column()), "{p:?} was left behind");
    }
}

/// Whoever joins gets to know what it looks like, as it is on disk.
fn old_land_is_seen_from_afar(g: &mut Game, now: &FxHashMap<ChunkPos, SavedChunk>) {
    let start = Instant::now();
    let mut look = OldLook::default();
    let (mut bytes, mut done) = (0, false);
    while !done {
        assert!(start.elapsed() < Duration::from_secs(60), "it never came");
        std::thread::sleep(Duration::from_millis(2));
        for m in g.tick(1) {
            if let ServerMsg::OldLook { at, data, left } = m {
                look.add(at, codec::decode_blocks(&data, None).unwrap(), false);
                (bytes, done) = (bytes + data.len(), left == 0);
            }
        }
    }
    println!("{} parts, {bytes} bytes, after {:?}", look.len(), start.elapsed());
    assert!(look.len() > 50 && bytes < look.len() * 12_000, "{} parts, {bytes} bytes", look.len());
    // The ground is as high as it is, give or take.
    let (mut close, mut all) = (0, 0);
    for x in (-60..60).step_by(6) {
        let at = IVec2::new(x, x / 2);
        let cube = |b: BlockId| b != AIR && (b.is_water() || b.def().shape == oc_core::block::Shape::Cube);
        let top = (900..1300).rev().find(|y| {
            let p = IVec3::new(at.x, *y, at.y);
            now.get(&ChunkPos::from_block(p)).is_some_and(|c| cube(c.blocks.get(oc_core::local_index(p.x & 31, p.y & 31, p.z & 31))))
        });
        let chunk = at.div_euclid(IVec2::splat(64));
        let s = look.draw_over(None, chunk, 2, false).unwrap();
        let c = (at - chunk * 64) / 2;
        let seen = (s.low..s.low + s.layers()).rev().find(|y| s.at(c.x, *y, c.y) != AIR).map(|y| y * 2 + 2);
        all += 1;
        close += top.zip(seen).is_some_and(|(a, b)| (a + 1 - b).abs() <= 4) as i32;
    }
    assert!(close * 10 >= all * 8, "{close} of {all}");
}

#[test]
fn a_bridge_into_the_open_stays_and_nothing_new_runs_into_it() {
    let dir = tempfile::tempdir().unwrap();
    let mut g = play(dir.path(), 0);
    let c = g.floor();
    // Out over the edge, a long way from any island.
    let w = g.s.world.generator();
    let open = (0..).map(|i| IVec3::new(300 + i * 16, c.y + 60, 340)).find(|p| {
        let at = glam::DVec2::new(p.x as f64, p.z as f64);
        w.islands().isles_in(at - 60.0, at + 60.0).is_empty()
    });
    let p = open.unwrap();
    g.go(p.as_dvec3());
    g.mode(GameMode::Creative);
    g.s.handle_command(0, format!("fill {} {} {} {} {} {} planks", p.x, p.y, p.z, p.x + 40, p.y, p.z));
    assert_eq!(g.block(p + IVec3::X * 40), PLANKS);
    settle(&mut g);
    g.s.shutdown();
    drop(g);
    let mut g = play(dir.path(), 1);
    g.go(p.as_dvec3() + DVec3::Y * 2.0);
    g.s.world.apply_job_results();
    assert!((0..=30).all(|x| g.block(p + IVec3::X * x) == PLANKS));
    for x in 0..=40 {
        let col = ColumnPos::from_block(p.x + x, p.y, p.z);
        assert!(g.s.world.generator().islands().span(col.0).is_none());
        assert!(g.s.storage.load_column(col).unwrap().top[((p.x + x) & 31 | (p.z & 31) << 5) as usize] >= p.y);
    }
}
