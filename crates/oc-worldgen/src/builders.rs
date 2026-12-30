//! What the builders left on the home island: a mill and a lighthouse.

use glam::IVec3;
use oc_core::BlockId;
use oc_core::blocks::*;

use crate::noise::hash2;

/// A block's place in a building whose axle points along `dir` to the
/// river: how far along it, and how far to the side.
fn along(q: IVec3, dir: IVec3) -> (i32, i32) {
    (q.x * dir.x + q.z * dir.z, q.x * dir.z - q.z * dir.x)
}

/// The axle from a building to its wheel in the river.
fn axle(q: IVec3, (dir, len): (IVec3, i32), from: i32) -> Option<BlockId> {
    let (u, v) = along(q, dir);
    if q.y != 1 || v != 0 || u < from {
        return None;
    }
    match u.cmp(&len) {
        std::cmp::Ordering::Less => Some(HARDWOOD_LOG),
        std::cmp::Ordering::Equal => Some(WATER_WHEEL),
        std::cmp::Ordering::Greater => None,
    }
}

/// The stream a wheel stands in, dug clear of its banks.
fn wheel_pit(u: i32, v: i32, y: i32, len: i32, race: BlockId) -> Option<BlockId> {
    if (u - len).abs() > 1 || v.abs() > 3 {
        return None;
    }
    match y {
        -2..=-1 => Some(WATER),
        0 => Some(race),
        1..=3 => Some(AIR),
        _ => None,
    }
}

/// The old mill: a stone room under a timber loft, its wheel still in
/// the river, turning nothing.
pub fn mill(seed: u64, q: IVec3, to_wheel: (IVec3, i32), race: BlockId) -> Option<BlockId> {
    if q.abs().max_element() > 20 {
        return None;
    }
    if let Some(b) = axle(q, to_wheel, 2) {
        return Some(b);
    }
    let (u, v) = along(q, to_wheel.0);
    let (u_abs, v_abs) = (u.abs(), v.abs());
    let k = hash2(seed ^ 0x111, q.x * 9 + q.y, q.z);
    // Lanterns on posts either side of the door.
    if u == -6 && v_abs == 2 && (1..=3).contains(&q.y) {
        return Some(if q.y == 3 { LANTERN } else { HARDWOOD_LOG });
    }
    // The roof: thatch, one step up for each block in, over wide eaves.
    let roof = 11 - u_abs;
    if u_abs <= 5 && v_abs <= 5 && q.y >= 6 {
        let hole = k.is_multiple_of(17) && u_abs > 1 && u_abs < 5;
        return match q.y - roof {
            0 if hole => Some(AIR),
            0 => Some(THATCH),
            1 if u == 0 => Some(HARDWOOD_SLAB),
            // Gable ends of boards, with a window.
            _ if q.y < roof && v_abs == 4 => Some(match (u, q.y) {
                (0, 7 | 8) => GLASS,
                (0, _) => HARDWOOD_LOG,
                _ => PLANKS,
            }),
            _ if q.y < roof && v_abs < 4 => Some(AIR),
            _ => None,
        };
    }
    let ring = u_abs.max(v_abs);
    if ring > 4 || !(-8..=5).contains(&q.y) {
        return wheel_pit(u, v, q.y, to_wheel.1, race);
    }
    let corner = u_abs == 4 && v_abs == 4;
    let stone = if k.is_multiple_of(5) { MOSSY_STONE } else { OLD_BRICK };
    Some(match q.y {
        ..=0 => OLD_BRICK,
        1..=3 if ring == 4 => match (u, v, q.y) {
            (-4, 0, 1 | 2) => AIR,
            (_, -4 | 4, 2) if u_abs == 2 => GLASS,
            (-4, _, 2) if v_abs == 2 => GLASS,
            _ => stone,
        },
        1 => match (u, v) {
            // The millstone.
            (0, 0) => STONE,
            (-3, -3) => CRAFTING_TABLE,
            (-3, 3) => CHEST,
            (3, -3) => THATCH,
            (2, -3) => THATCH_SLAB,
            _ => AIR,
        },
        2 if (u, v) == (3, -3) => THATCH_SLAB,
        2 if (u, v) == (-3, -3) => LANTERN,
        // The loft's frame and what's left of its floor.
        4 if ring == 4 => HARDWOOD_LOG,
        4 if u_abs == 2 => HARDWOOD_LOG,
        4 if v >= 1 && !k.is_multiple_of(6) => PLANKS,
        5 if corner => HARDWOOD_LOG,
        5 if ring == 4 => PLANKS,
        _ => AIR,
    })
}

/// The lighthouse, still lit, standing near the island's edge.
pub fn lighthouse(q: IVec3) -> Option<BlockId> {
    if q.x.abs() > 5 || q.z.abs() > 5 || !(-8..=25).contains(&q.y) {
        return None;
    }
    let r2 = q.x * q.x + q.z * q.z;
    let rope = q.x == 0 && q.z == -1;
    let round = r2 <= 11;
    // Two red bands on the grey.
    let brick = if matches!(q.y, 7..=9 | 14..=16) { BRICKS } else { OLD_BRICK };
    match q.y {
        ..=0 => (r2 <= 27).then_some(OLD_BRICK),
        // A wide foot, stepping in as it rises.
        1..=5 if r2 > 11 && r2 <= 27 - q.y * 3 => {
            let door = q.x == 0 && q.z > 0 && q.y <= 2;
            Some(if door { AIR } else { OLD_BRICK })
        }
        1..=17 => {
            if (6..=11).contains(&r2) {
                let door = q.z == 3 && q.x == 0 && q.y <= 2;
                let window = q.x == 0 && q.z == 3 && matches!(q.y, 8 | 13);
                Some(if door { AIR } else if window { GLASS } else { brick })
            } else if r2 < 6 {
                // Rope up the middle.
                Some(if rope { ROPE } else { AIR })
            } else if q.y == 17 && r2 <= 18 {
                Some(OLD_BRICK)
            } else {
                None
            }
        }
        // A gallery round the lamp room.
        18 => (r2 <= 27).then_some(if rope { ROPE } else { OLD_BRICK }),
        19 if r2 > 18 => (r2 <= 27).then_some(OLD_BRICK_SLAB),
        19..=21 if round => Some(match r2 {
            8 => HARDWOOD_LOG,
            0 if q.y == 19 => LANTERN,
            9.. if q.y > 19 || (q.x, q.z) != (0, 3) => if (q.x, q.z) == (0, 3) { AIR } else { GLASS },
            _ => AIR,
        }),
        22 => (r2 <= 18).then_some(BRICKS),
        23 => (r2 <= 8).then_some(BRICKS),
        24 => (r2 <= 2).then_some(BRICKS),
        25 => (r2 == 0).then_some(OLD_BRICK),
        _ => None,
    }
}
