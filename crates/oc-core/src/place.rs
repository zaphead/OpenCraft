//! Where a held block goes when it's used on another. The client predicts
//! with this and the server decides with it, so they always agree.

use glam::{DVec3, IVec3};

use crate::block::{face_of, side_dir};
use crate::physics::{Aabb, PlayerState};
use crate::world::BlockAccess;
use crate::{BlockId, ItemId, blocks, wire};

/// How many cells of a bridge, rope or ladder you can add to the end of
/// without going there.
const EXTEND: i32 = 6;

/// The cells that using `held` on a face of the block at `hit` would fill,
/// or `None` if it can't go there. `look` is the side the user faces.
pub fn plan(world: &impl BlockAccess, held: BlockId, hit: IVec3, normal: IVec3, look: u8) -> Option<Vec<(IVec3, BlockId)>> {
    if normal == IVec3::ZERO || held.is_air() || !held.is_valid() {
        return None;
    }
    let held = held.family();
    let there = world.block(hit)?;
    let free = |p: IVec3| world.block(p).is_some_and(|b| b.def().replaceable);
    if wire::faces(held) != 0 {
        return fixed(world, held, hit, normal, there).map(|c| vec![c]);
    }
    // Two slabs make a block.
    if held.is_slab() {
        let onto = (normal == IVec3::Y && there == held).then_some(hit);
        let beside = Some(hit + normal).filter(|p| world.block(*p) == Some(held));
        if let Some(p) = onto.or(beside) {
            return Some(vec![(p, held.doubled()?)]);
        }
    }
    // Bridges go on from their far end, or out from the edge you stand on.
    if held.is_bridge() {
        let step = side_dir(look);
        let edge = normal == IVec3::Y && there.is_full() && free(hit + step) && free(hit + step - IVec3::Y);
        if there.is_bridge() || edge {
            let end = (1..=EXTEND).map(|i| hit + step * i).find(|p| world.block(*p).is_none_or(|b| !b.is_bridge()))?;
            return free(end).then(|| vec![(end, held.with_variant(look / 2))]);
        }
    }
    // Ropes and ladders carry on from the one you point at.
    if held.climbable() && there.family() == held {
        let ends = |way: IVec3| (1..=EXTEND).map(|i| hit + way * i).find(|p| world.block(*p) != Some(there)).filter(|p| free(*p) && supported(world, *p, there));
        if held.hangs() {
            return ends(IVec3::NEG_Y).map(|p| vec![(p, there)]);
        }
        // Up, or down if it's pointed at from below. Either way it would
        // rather follow a wall than go on by itself.
        let ways = if normal == IVec3::NEG_Y { [IVec3::NEG_Y, IVec3::Y] } else { [IVec3::Y, IVec3::NEG_Y] };
        let ends = ways.map(ends).into_iter().flatten();
        let wall = side_dir(there.def().variant);
        let walled = ends.clone().find(|p| world.block(*p + wall).is_some_and(|b| b.is_opaque()));
        return walled.or(ends.clone().next()).map(|p| vec![(p, there)]);
    }
    // Building into long grass replaces it.
    let (mut pos, normal) = if there.def().replaceable { (hit, IVec3::Y) } else { (hit + normal, normal) };
    if held == blocks::LILY_PAD {
        while world.block(pos).is_some_and(|b| b.is_water()) {
            pos += IVec3::Y;
        }
    }
    let block = held.placed_variant(normal, look)?;
    if !free(pos) || !supported(world, pos, block) {
        return None;
    }
    let mut cells = vec![(pos, block)];
    if let Some((off, other)) = block.other_half() {
        if !free(pos + off) {
            return None;
        }
        cells.push((pos + off, other));
    }
    Some(cells)
}

/// Where wire or a small electric part goes: on the face pointed at. Wire
/// can lie on several faces of a cell, and other parts go in the middle of a
/// line of it.
fn fixed(world: &impl BlockAccess, held: BlockId, hit: IVec3, normal: IVec3, there: BlockId) -> Option<(IVec3, BlockId)> {
    let (pos, face) = match wire::faces(there) {
        _ if there.def().replaceable => (hit, 3),
        0 => (hit + normal, face_of(-normal)?),
        lies if held != blocks::WIRE && there.family() == blocks::WIRE => {
            (hit, face_of(-normal).filter(|f| lies & 1 << f != 0).unwrap_or(lies.trailing_zeros() as u8))
        }
        _ => return None,
    };
    let old = world.block(pos)?;
    let lies = if old.family() == blocks::WIRE { wire::faces(old) } else { 0 };
    let block = if held == blocks::WIRE { BlockId::wire(lies | 1 << face) } else { held.with_variant(face) };
    let fits = old.def().replaceable || lies != 0 && if held == blocks::WIRE { block != old } else { lies == 1 << face };
    (fits && supported(world, pos, block)).then_some((pos, block))
}

/// Whether using `held` on what's at `p` starts or ends a hung wire.
pub fn hangs_from(held: BlockId, there: BlockId) -> bool {
    held == blocks::WIRE && there.family() == blocks::INSULATOR
}

fn supported(world: &impl BlockAccess, p: IVec3, b: BlockId) -> bool {
    b.is_supported(|d| world.block(p + d).unwrap_or(blocks::AIR))
}

/// Whether a block at `p` would be in a player's way.
pub fn overlaps(state: &PlayerState, p: IVec3, b: BlockId) -> bool {
    let me = state.aabb();
    b.body_at(|_| blocks::AIR).iter().any(|(l, h)| {
        let at = |c: &[u8; 3]| p.as_dvec3() + DVec3::new(c[0] as f64, c[1] as f64, c[2] as f64) / 16.0;
        me.intersects(&Aabb { min: at(l) + 1e-6, max: at(h) - 1e-6 })
    })
}

/// Whether the air at `p`, or right beside it, puts flames out.
pub fn foul_air(world: &impl BlockAccess, p: IVec3) -> bool {
    std::iter::once(IVec3::ZERO).chain(crate::FACE_DIRS).any(|d| world.block(p + d) == Some(blocks::BAD_AIR))
}

/// Whether using a block with this in hand puts something into it, or takes
/// it out again. Blocks in hand are for building with.
pub fn fills(b: BlockId, held: Option<ItemId>) -> bool {
    let tool = |i: ItemId| i.tool().is_some_and(|t| t.kind.is_charged());
    match b.family() {
        blocks::TOOL_CHARGER => held.is_some_and(tool) || b.charging().is_some() && held.is_none_or(|i| i.block().is_none()),
        blocks::EMBERSTONE_GENERATOR => held.is_none_or(|i| i.def().name == "emberstone"),
        _ => false,
    }
}

/// What a hoe makes of the ground at `p`.
pub fn tilled(world: &impl BlockAccess, p: IVec3) -> Option<BlockId> {
    let ground = world.block(p).is_some_and(|b| b.is_turf() || b == blocks::DIRT);
    (ground && !world.block(p + IVec3::Y)?.is_opaque()).then_some(blocks::TILLED_SOIL)
}

/// The cells that go when the block at `p` is broken: both halves of a door.
pub fn broken_with(world: &impl BlockAccess, p: IVec3) -> Option<IVec3> {
    let b = world.block(p)?;
    let (off, _) = b.other_half()?;
    // It may be open where this one was shut, for a moment.
    world.block(p + off)?.is_half_of(b).then_some(p + off)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::blocks::*;
    use rustc_hash::FxHashMap;

    /// Ground below y = 0 for x < 0, and a drop beyond.
    #[derive(Default)]
    struct Cliff(FxHashMap<IVec3, BlockId>);

    impl BlockAccess for Cliff {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(self.0.get(&p).copied().unwrap_or(if p.y < 0 && p.x < 0 { GRASS } else { AIR }))
        }
    }

    const EAST: u8 = 0;

    #[test]
    fn ladders_stand_by_themselves_and_grow_from_either_end() {
        let mut w = Cliff::default();
        // On open ground, facing away from whoever puts it there.
        let foot = IVec3::new(-3, 0, 0);
        let up = LADDER.with_variant(EAST);
        assert_eq!(plan(&w, LADDER, foot - IVec3::Y, IVec3::Y, EAST), Some(vec![(foot, up)]));
        for y in 0..12 {
            w.0.insert(foot + IVec3::Y * y, up);
            let from = foot + IVec3::Y * (y - 4).max(0);
            assert_eq!(plan(&w, LADDER, from, IVec3::NEG_X, 2), Some(vec![(foot + IVec3::Y * (y + 1), up)]), "from any side");
        }
        // Over the edge, one that goes down the cliff does so from the top.
        let top = IVec3::new(0, -1, 0);
        let down = LADDER.placed_variant(IVec3::X, EAST).unwrap();
        assert_eq!(plan(&w, LADDER, top - IVec3::X, IVec3::X, 2), Some(vec![(top, down)]));
        w.0.insert(top, down);
        for n in [IVec3::Y, IVec3::X] {
            assert_eq!(plan(&w, LADDER, top, n, 2), Some(vec![(top - IVec3::Y, down)]));
        }
        // Out in the open, from below it goes down.
        let air = IVec3::new(9, 9, 9);
        w.0.insert(air, up);
        assert_eq!(plan(&w, LADDER, air, IVec3::NEG_Y, 1), Some(vec![(air - IVec3::Y, up)]));
        assert_eq!(plan(&w, LADDER, air, IVec3::X, 1), Some(vec![(air + IVec3::Y, up)]));
        // And under a roof.
        w.0.insert(air + IVec3::Y, STONE);
        assert_eq!(plan(&w, LADDER, air, IVec3::X, 1), Some(vec![(air - IVec3::Y, up)]));
    }

    #[test]
    fn bridges_grow_out_from_an_edge() {
        let mut w = Cliff::default();
        let edge = IVec3::new(-1, -1, 0);
        for i in 0..4 {
            // Always aiming at the ground underfoot, then at the first piece.
            let hit = if i == 0 { edge } else { IVec3::new(0, -1, 0) };
            let cells = plan(&w, ROPE_BRIDGE, hit, IVec3::Y, EAST).unwrap();
            assert_eq!(cells, vec![(IVec3::new(i, -1, 0), ROPE_BRIDGE)]);
            w.0.extend(cells);
        }
        // Facing along the edge, it's set down on top like anything else.
        assert_eq!(plan(&w, ROPE_BRIDGE, edge, IVec3::Y, 2).unwrap()[0].0, IVec3::new(-1, 0, 0));
    }

    #[test]
    fn slabs_double_and_doors_stand_two_high() {
        let mut w = Cliff::default();
        let on = IVec3::new(-3, -1, 0);
        let slab = plan(&w, PLANK_SLAB, on, IVec3::Y, EAST).unwrap();
        w.0.extend(slab.clone());
        assert_eq!(plan(&w, PLANK_SLAB, slab[0].0, IVec3::Y, EAST).unwrap(), vec![(slab[0].0, PLANKS)]);
        assert_eq!(plan(&w, COBBLESTONE_SLAB, slab[0].0, IVec3::Y, EAST).unwrap()[0].0, slab[0].0 + IVec3::Y);

        let door = plan(&w, DOOR, IVec3::new(-5, -1, 0), IVec3::Y, EAST).unwrap();
        assert_eq!(door.len(), 2);
        w.0.extend(door.clone());
        assert_eq!(broken_with(&w, door[0].0), Some(door[1].0));
        assert_eq!(broken_with(&w, door[1].0), Some(door[0].0));
        // No room for one under a ceiling.
        w.0.insert(IVec3::new(-7, 1, 0), STONE);
        assert!(plan(&w, DOOR, IVec3::new(-7, -1, 0), IVec3::Y, EAST).is_none());
    }

    #[test]
    fn wire_is_laid_face_by_face_and_parts_go_in_its_middle() {
        let mut w = Cliff::default();
        let (floor, wall) = (IVec3::new(-3, -1, 0), IVec3::new(-2, 0, 0));
        w.0.insert(wall, STONE);
        let at = floor + IVec3::Y;
        let one = |w: &Cliff, held, hit, normal| plan(w, held, hit, normal, EAST).map(|c| c[0]);
        assert_eq!(one(&w, WIRE, floor, IVec3::Y), Some((at, BlockId::wire(1 << 3))));
        w.0.insert(at, BlockId::wire(1 << 3));
        assert_eq!(one(&w, WIRE, floor, IVec3::Y), None, "it's there already");
        // A lamp takes its place, whether you point at it or past it.
        for (hit, normal) in [(floor, IVec3::Y), (at, IVec3::Y), (at, IVec3::X)] {
            assert_eq!(one(&w, ELECTRIC_LAMP, hit, normal), Some((at, ELECTRIC_LAMP.with_variant(3))));
        }
        // Up the wall in the same cell: then there's no room for anything else.
        assert_eq!(one(&w, WIRE, wall, IVec3::NEG_X), Some((at, BlockId::wire(1 << 3 | 1))));
        w.0.insert(at, BlockId::wire(1 << 3 | 1));
        assert_eq!(one(&w, ELECTRIC_LAMP, at, IVec3::Y), None);
        assert_eq!(one(&w, WIRE, IVec3::new(4, 4, 4), IVec3::Y), None, "nothing to fix it to");
    }

    #[test]
    fn crops_want_tilled_soil_and_ropes_hang_on() {
        let mut w = Cliff::default();
        let ground = IVec3::new(-3, -1, 0);
        assert!(plan(&w, WHEAT, ground, IVec3::Y, EAST).is_none());
        w.0.insert(ground, tilled(&w, ground).unwrap());
        assert_eq!(plan(&w, WHEAT, ground, IVec3::Y, EAST).unwrap(), vec![(ground + IVec3::Y, WHEAT)]);
        w.0.insert(IVec3::new(2, 9, 0), ROPE);
        assert_eq!(plan(&w, ROPE, IVec3::new(2, 9, 0), IVec3::X, EAST).unwrap(), vec![(IVec3::new(2, 8, 0), ROPE)]);
    }
}
