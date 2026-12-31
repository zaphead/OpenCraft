//! Trees, cut down by a player on a server ticked by hand.

use glam::{DVec3, IVec3};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, blocks::*};
use oc_protocol::{ServerMsg, Topple};
use oc_worldgen::boughs;
use oc_worldgen::trees::{Tree, TreeKind};

use crate::play_tests::Game;

const LANDS: usize = 20 * 6;

/// A tree in the middle of a stone floor, and its root.
fn plant(g: &mut Game, kind: TreeKind, shape: u64) -> IVec3 {
    let root = g.floor() - IVec3::Y;
    let mut cells = vec![(root, DIRT)];
    boughs::raise(&Tree::new(root, kind, shape), |d, b, _| cells.push((root + d, b)));
    g.s.set_blocks(&cells);
    root
}

fn all(g: &Game, root: IVec3, f: impl Fn(BlockId) -> bool) -> Vec<IVec3> {
    let cells = (-16..=16).flat_map(|z| (-16..=16).flat_map(move |x| (-1..24).map(move |y| root + IVec3::new(x, y, z))));
    cells.filter(|p| g.s.world.block(*p).is_some_and(&f)).collect()
}

/// Cuts through the trunk, `up` from the root, standing to the west of it.
fn fell(g: &mut Game, root: IVec3, up: i32) -> Topple {
    g.go(root.as_dvec3() + DVec3::new(-2.5, 1.0, 0.5));
    g.mode(oc_core::GameMode::Creative);
    g.seq += 1;
    let seq = g.seq;
    g.s.handle_break(0, seq, root + IVec3::Y * up);
    let msgs = g.tick(2);
    g.mode(oc_core::GameMode::Survival);
    msgs.into_iter().find_map(|m| if let ServerMsg::Topple(t) = m { Some(*t) } else { None }).expect("the tree goes over")
}

#[test]
fn a_whole_tree_falls_and_its_trunk_lies_there() {
    let mut g = Game::new();
    for (kind, shape) in [(TreeKind::Oak, 3), (TreeKind::Pale, 5), (TreeKind::Fir, 11), (TreeKind::Blossom, 8), (TreeKind::Snag, 2)] {
        let root = plant(&mut g, kind, shape);
        let logs = all(&g, root, BlockId::is_log).len();
        let t = fell(&mut g, root, 2);
        assert_eq!(t.side, 0, "{kind:?}: away from who cut it");
        assert!(all(&g, root, BlockId::is_leaves).is_empty() && all(&g, root, |b| b.is_trunk()).len() == 1, "only its stump is left");
        g.tick(LANDS);
        let lying = all(&g, root, |b| b.is_log() && !b.is_trunk());
        assert!(lying.len() + 3 >= logs && lying.len() < logs, "{kind:?}: {} of {logs}", lying.len());
        assert!(lying.iter().all(|p| p.x >= root.x && g.block(*p).def().variant == 1 && p.y <= root.y + 3), "{kind:?}: {lying:?}");
        assert!(g.lying("stick") >= 2, "{kind:?}: branches break up");
        assert!(all(&g, root, |b| b.grows_from().is_some()).is_empty());
        let leaves = all(&g, root, BlockId::is_leaves).len();
        assert_eq!(leaves > 15, kind != TreeKind::Snag, "{kind:?}: {leaves} leaves");
        g.skip(25);
        assert!(all(&g, root, BlockId::is_leaves).len() * 2 >= leaves, "they last a while");
        g.skip(200);
        assert_eq!(all(&g, root, BlockId::is_leaves).len(), 0, "but not forever");
    }
}

#[test]
fn a_falling_tree_smashes_glass_and_hurts_but_not_who_cut_it() {
    let mut g = Game::new();
    let root = plant(&mut g, TreeKind::Pale, 5);
    let (glass, rock) = (root + IVec3::new(4, 1, 0), root + IVec3::new(3, 1, 2));
    g.build([(glass, GLASS), (rock, STONE)]);
    fell(&mut g, root, 1);
    g.tick(LANDS);
    assert!(g.block(glass) != GLASS && g.block(rock) == STONE);
    assert_eq!(g.s.clients[0].vitals.health, 20.0);
    // In its way, this time.
    let root = plant(&mut g, TreeKind::Pale, 5);
    fell(&mut g, root, 1);
    g.go(root.as_dvec3() + DVec3::new(4.5, 1.0, 0.0));
    // At its worst: wounds heal again.
    let mut health = 20.0f32;
    for _ in 0..LANDS {
        g.tick(1);
        health = health.min(g.s.clients[0].vitals.health);
    }
    assert!((5.0..17.0).contains(&health), "{health}");
}

#[test]
fn a_wall_stops_it_and_posts_never_fall() {
    let mut g = Game::new();
    let root = plant(&mut g, TreeKind::Pale, 5);
    // Walled in on every side, close by.
    let wall = (-2..=2).flat_map(|a| (1..5).flat_map(move |y| [IVec3::new(2, y, a), IVec3::new(a, y, 2), IVec3::new(a, y, -2), IVec3::new(-2, y, a)]));
    g.build(wall.map(|p| (root + p, STONE)));
    g.s.set_blocks(&[(root + IVec3::Y, AIR)]);
    let t = g.tick(2).into_iter().find_map(|m| if let ServerMsg::Topple(t) = m { Some(*t) } else { None }).unwrap();
    assert!(t.end < 1.2, "it leans on the wall: {}", t.end);
    g.tick(LANDS);
    assert!(!all(&g, root, BlockId::is_log).is_empty());
    // A post somebody put up isn't a tree, whatever hangs beside it.
    let c = g.floor() + IVec3::X * 5;
    g.build((0..5).map(|y| (c + IVec3::Y * y, LOG)));
    g.s.set_blocks(&[(c + IVec3::new(0, 4, 1), LEAVES), (c, AIR)]);
    assert!(!g.tick(3).iter().any(|m| matches!(m, ServerMsg::Topple(_))));
}

#[test]
fn a_tree_can_fall_off_the_edge() {
    let mut g = Game::new();
    let c = g.floor() + IVec3::new(9, -1, 0);
    let mut cells = vec![(c, DIRT)];
    boughs::raise(&Tree::new(c, TreeKind::Oak, 3), |d, b, _| cells.push((c + d, b)));
    g.s.set_blocks(&cells);
    let t = fell(&mut g, c, 1);
    assert!(t.side == 0 && t.drop > 3.0, "{} {}", t.side, t.drop);
    g.tick(LANDS * 2);
    assert!(g.s.sim.toppling.is_empty());
}

#[test]
fn whatever_grows_from_a_branch_goes_with_it() {
    let mut g = Game::new();
    let root = plant(&mut g, TreeKind::Snag, 2);
    let branches = all(&g, root, |b| b.grows_from().is_some());
    let first = branches.iter().copied().find(|p| g.block(*p + g.block(*p).grows_from().unwrap()).is_log() && branches.iter().any(|q| *q + g.block(*q).grows_from().unwrap() == *p)).expect("one that goes on");
    g.s.set_blocks(&[(first, AIR)]);
    g.tick(2);
    let left = all(&g, root, |b| b.grows_from().is_some());
    assert!(left.len() < branches.len() - 1 && !left.is_empty(), "{} of {}", left.len(), branches.len());
    assert!(left.iter().all(|p| g.block(*p).is_supported(|d| g.block(*p + d))));
    assert!(g.lying("stick") >= 1);
}
