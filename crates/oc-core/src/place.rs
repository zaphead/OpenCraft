//! Where a held block goes when it's used on another. The client predicts
//! with this and the server decides with it, so they always agree.

use glam::{DVec3, IVec3};

use crate::block::side_dir;
use crate::physics::{Aabb, PlayerState};
use crate::world::BlockAccess;
use crate::{BlockId, blocks};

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
        for way in if held.hangs() { &[IVec3::NEG_Y][..] } else { &[IVec3::Y, IVec3::NEG_Y] } {
            let end = (1..=EXTEND).map(|i| hit + *way * i).find(|p| world.block(*p) != Some(there));
            if let Some(p) = end.filter(|p| free(*p) && supported(world, *p, there)) {
                return Some(vec![(p, there)]);
            }
        }
        return None;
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

/// What a hoe makes of the ground at `p`.
pub fn tilled(world: &impl BlockAccess, p: IVec3) -> Option<BlockId> {
    let ground = world.block(p).is_some_and(|b| b.is_turf() || b == blocks::DIRT);
    (ground && !world.block(p + IVec3::Y)?.is_opaque()).then_some(blocks::TILLED_SOIL)
}

/// The cells that go when the block at `p` is broken: both halves of a door.
pub fn broken_with(world: &impl BlockAccess, p: IVec3) -> Option<IVec3> {
    let (off, other) = world.block(p)?.other_half()?;
    let there = world.block(p + off)?;
    // It may be open where this one was shut, for a moment.
    (there.is_door() && (there.def().variant ^ other.def().variant) & 8 == 0).then_some(p + off)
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
