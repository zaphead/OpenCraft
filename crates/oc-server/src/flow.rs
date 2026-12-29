//! Running water. It spreads from rivers and lakes, thinner with every
//! block, falls where it can, and dries up when it's cut off.

use glam::IVec3;
use oc_core::BlockId;
use oc_core::block::Shape;
use oc_core::blocks::*;
use oc_core::world::BlockAccess;

use crate::{SIDES, Server};

/// Ticks between steps of running water.
const FLOW_STEP: u64 = 4;
/// Water falling further than this blows away as mist.
const LONGEST_FALL: i32 = 110;

/// The running water that belongs in a cell, going by what's around it.
fn flow_at(p: IVec3, at: impl Fn(IVec3) -> Option<BlockId>) -> BlockId {
    let block = |q: IVec3| at(q).unwrap_or(STONE);
    let still = |b: BlockId| b == WATER || b.is_river();
    // Water rests on ground and on other standing water.
    let rests = |q: IVec3| {
        let b = block(q - IVec3::Y);
        b.holds_water() || still(b)
    };
    let grounded = rests(p);
    let above = block(p + IVec3::Y);
    let (mut depth, mut sources) = (0, 0);
    for d in SIDES {
        let q = p + d;
        let b = block(q);
        depth = depth.max(match b.flow_depth() {
            _ if still(b) => {
                sources += 1;
                7
            }
            Some(n) if rests(q) => n - 1,
            _ => 0,
        });
    }
    // A hole in a lake fills up again. On top of water it takes more, or a
    // river would creep over its own lower stretches.
    let below = block(p - IVec3::Y);
    if sources >= if below.holds_water() || still(above) { 2 } else { 3 } && grounded {
        return WATER;
    }
    if above.is_water() {
        return match grounded {
            true => FLOW_7,
            false if (1..=LONGEST_FALL).all(|n| block(p + IVec3::Y * n) == WATERFALL) => AIR,
            false => WATERFALL,
        };
    }
    match depth {
        0 => AIR,
        _ if !grounded => WATERFALL,
        n => BlockId::flowing(n),
    }
}

impl Server {
    pub(crate) fn tick_flow(&mut self) {
        if !self.tick.is_multiple_of(FLOW_STEP) || self.sim.flow.is_empty() {
            return;
        }
        let cells = std::mem::take(&mut self.sim.flow);
        let mut changes = Vec::new();
        let mut washed = Vec::new();
        for p in cells {
            let Some(old) = self.world.block(p) else { continue };
            let runs = old.flow_depth().is_some() || old == WATERFALL;
            let plant = old.def().shape == Shape::Cross && old != REEDS;
            if !(old.is_air() || runs || plant) {
                continue;
            }
            let new = flow_at(p, |q| self.world.block(q));
            if new == old || new.is_air() && !runs {
                continue;
            }
            if plant {
                washed.push((p, old));
            }
            changes.push((p, new));
        }
        self.set_blocks(&changes);
        for (p, b) in washed {
            self.break_effect(p, b);
            self.drop_from(p, b, None);
        }
    }
}
