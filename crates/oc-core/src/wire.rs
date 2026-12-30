//! What a wire joins. The server works out grids with this and the client
//! draws with it, so what looks joined is joined.
//!
//! Wire lies on the faces of blocks. It runs on into wire on the same face
//! next door, round corners both ways, and into any machine it touches, over
//! the edge of one that's flush with it too.
//! Lamps, switches and the like sit on a face too, and carry the current
//! through them as wire does, so they can go anywhere along a line. Solar
//! panels side by side need no wire between them, nor do batteries that touch.

use glam::IVec3;

use crate::block::blocks::*;
use crate::block::{Boxes, Shape};
use crate::{BlockId, FACE_DIRS};

/// Somewhere current can be: a face of a cell, or the whole of a machine.
pub type Node = (IVec3, u8);
/// The "face" of a machine that fills its cell.
pub const BODY: u8 = 6;
/// How far apart two insulators may be, and how far a piece of wire goes
/// between them.
pub const SPAN: f64 = 32.0;
const PER_WIRE: f64 = 4.0;

/// The faces of its cell that a block carries current along, as bits.
pub fn faces(b: BlockId) -> u8 {
    match b.def().shape {
        Shape::Wire(mask) => mask,
        Shape::Fitting(face, _) => 1 << face,
        _ => 0,
    }
}

/// Machines, joined by whatever wire touches them.
pub fn is_body(b: BlockId) -> bool {
    matches!(
        b.family(),
        GENERATOR | SMALL_BATTERY | BIG_BATTERY | SOLAR_PANEL | EMBERSTONE_GENERATOR | PUMP | AUTO_DOOR | ELECTRIC_FURNACE | LIFT_WINCH | TOOL_CHARGER | SKIFF_DOCK
    )
}

pub fn is_electric(b: BlockId) -> bool {
    faces(b) != 0 || is_body(b)
}

/// Whether current gets through: a switch that's off is a gap.
pub fn conducts(b: BlockId) -> bool {
    b.switched_on() != Some(false)
}

/// Whether two blocks are the same to a grid, though one may be brighter or
/// fuller than the other.
pub fn alike(a: BlockId, b: BlockId) -> bool {
    a.family() == b.family() && faces(a) == faces(b) && conducts(a) == conducts(b)
}

/// All the places in a block that current can be.
pub fn nodes(p: IVec3, b: BlockId) -> impl Iterator<Item = Node> {
    let mask = faces(b) | (is_body(b) as u8) << BODY;
    (0..=BODY).filter(move |f| mask & 1 << f != 0).map(move |f| (p, f))
}

/// What wire on `face` meets going towards `d`, which lies along that face.
/// Places are offsets from its cell, as `at` takes them.
fn along(at: &impl Fn(IVec3) -> BlockId, face: u8, d: u8, mut found: impl FnMut(Node)) {
    let (to, down) = (FACE_DIRS[d as usize], FACE_DIRS[face as usize]);
    let has = |p: IVec3, f: u8| faces(at(p)) & 1 << f != 0;
    // Up the wall in front, straight on, or over the edge.
    if has(IVec3::ZERO, d) {
        found((IVec3::ZERO, d));
    }
    if has(to, face) {
        found((to, face));
    }
    if is_body(at(to)) {
        found((to, BODY));
    }
    if has(to + down, d ^ 1) {
        found((to + down, d ^ 1));
    }
    if rims(at, to, to + down) {
        found((to + down, BODY));
    }
}

/// Whether wire that comes over `over` meets the rim of a machine at `p`:
/// nothing may stand on it there.
fn rims(at: &impl Fn(IVec3) -> BlockId, over: IVec3, p: IVec3) -> bool {
    is_body(at(p)) && !at(over).is_full()
}

/// Everything that touches a node, whether or not current gets through.
/// `at` gives blocks by their offset from the node's cell, up to one off
/// every way.
pub fn joined(at: impl Fn(IVec3) -> BlockId, face: u8, mut found: impl FnMut(Node)) {
    if face < BODY {
        for d in (0..6).filter(|d| d / 2 != face / 2) {
            along(&at, face, d, &mut found);
        }
        // The machine it lies on.
        let down = FACE_DIRS[face as usize];
        if is_body(at(down)) {
            found((down, BODY));
        }
        return;
    }
    for (e, d) in FACE_DIRS.iter().enumerate() {
        let mask = faces(at(*d));
        for f in (0..6).filter(|f| mask & 1 << f != 0 && *f as usize != e) {
            found((*d, f));
        }
    }
    for (o, _, f) in rim_wires(&at) {
        found((o, f));
    }
    // The rails under one panel run on into the next.
    if at(IVec3::ZERO) == SOLAR_PANEL {
        for d in FACE_DIRS.into_iter().filter(|d| d.y == 0 && at(*d) == SOLAR_PANEL) {
            found((d, BODY));
        }
    }
    // Batteries touch at their cases, over and under each other too.
    let battery = |d| matches!(at(d).family(), SMALL_BATTERY | BIG_BATTERY);
    if battery(IVec3::ZERO) {
        for d in FACE_DIRS.into_iter().filter(|d| battery(*d)) {
            found((d, BODY));
        }
    }
    // Both halves of a door.
    if let Some((d, _)) = at(IVec3::ZERO).other_half()
        && is_body(at(d))
    {
        found((d, BODY));
    }
}

/// The wires that end at the rim of the machine here: their cells, which edge
/// they come over, and the face they're on.
fn rim_wires(at: &impl Fn(IVec3) -> BlockId) -> impl Iterator<Item = (IVec3, u8, u8)> {
    (0..6u8).flat_map(move |f| (0..6u8).filter(move |e| e / 2 != f / 2).map(move |e| (f, e))).filter_map(move |(f, e)| {
        let over = -FACE_DIRS[f as usize];
        let o = over + FACE_DIRS[e as usize];
        (faces(at(o)) & 1 << f != 0 && !at(over).is_full()).then_some((o, e, f))
    })
}

/// How deep and how high a plug is, in sixteenths.
const PLUG: u8 = 3;

/// The plugs of all that's wired to a machine here: those on the ends of wire
/// that runs into one, or on top of the machine where wire comes over its rim.
pub fn plugs(b: BlockId, at: impl Fn(IVec3) -> BlockId) -> Boxes {
    let mut out = Boxes::of(&[]);
    // Against the side of its cell towards `d`, `from` in from there.
    let plug = |face: u8, d: u8, from: u8| {
        let (mut lo, mut hi) = ([5; 3], [11; 3]);
        let a = d as usize / 2;
        (lo[a], hi[a]) = if d.is_multiple_of(2) { (16 - from - PLUG, 16 - from) } else { (from, from + PLUG) };
        flat(face, lo, hi, PLUG)
    };
    for f in (0..6u8).filter(|f| faces(b) & 1 << f != 0) {
        for d in (0..6u8).filter(|d| d / 2 != f / 2) {
            let to = FACE_DIRS[d as usize];
            if is_body(at(to)) || rims(&at, to, to + FACE_DIRS[f as usize]) {
                out.add(plug(f, d, 0));
            }
        }
    }
    if is_body(b) {
        // From above only: that's as far out of its cell as it can be drawn.
        for (_, e, _) in rim_wires(&at).filter(|w| w.2 == 3) {
            if let Some((deep @ 0..=8, 0)) = way_in(b, e, 2) {
                let (mut lo, mut hi) = plug(3, e, deep);
                (lo[1], hi[1]) = (lo[1] + 16, hi[1] + 16);
                out.add((lo, hi));
            }
        }
    }
    out
}

/// How far in from edge `e` of its cell, and then away from side `s`, wire has
/// to go to touch a machine.
fn way_in(b: BlockId, e: u8, s: u8) -> Option<(u8, u8)> {
    let (ea, sa) = (e as usize / 2, s as usize / 2);
    let across = 3 - ea - sa;
    // Wire goes to where a door is when it's shut.
    let b = if b.family() == AUTO_DOOR { AUTO_DOOR.with_variant(b.def().variant & !6) } else { b };
    let up_from = |side: u8, lo: u8, hi: u8| if side.is_multiple_of(2) { 16 - hi } else { lo };
    (0..16u8)
        .filter_map(|deep| {
            let at = if e.is_multiple_of(2) { 15 - deep } else { deep };
            let there = |b: &&crate::block::SubBox| b.0[ea] <= at && at < b.1[ea] && b.0[across] < 9 && b.1[across] > 7;
            b.def().shape.boxes().iter().filter(there).map(|b| up_from(s, b.0[sa], b.1[sa])).min().map(|high| (deep, high))
        })
        .min_by_key(|(deep, high)| deep + high)
}

/// Wire inside the cell of a machine that doesn't fill it, from the edges
/// where wire comes in up to the machine itself.
pub fn leads(b: BlockId, at: impl Fn(IVec3) -> BlockId) -> Boxes {
    let mut out = Boxes::of(&[]);
    if !is_body(b) || b.is_full() {
        return out;
    }
    let sides = (0..6u8).flat_map(|e| (0..6u8).filter(move |f| f / 2 != e / 2).map(move |f| (e, f))).filter(|(e, f)| faces(at(FACE_DIRS[*e as usize])) & 1 << f != 0);
    let rims: Vec<_> = rim_wires(&at).map(|(_, e, f)| (e, f ^ 1)).collect();
    for (e, s) in sides.chain(rims) {
        let Some((deep, high)) = way_in(b, e, s) else {
            // It comes along a wall, over something low: down to that.
            let (ea, sa) = (e as usize / 2, s as usize / 2);
            let by_wall = |x: &&crate::block::SubBox| x.0[ea] <= 7 && x.1[ea] >= 9 && if s.is_multiple_of(2) { x.1[sa] == 16 } else { x.0[sa] == 0 };
            let Some(top) = b.def().shape.boxes().iter().filter(by_wall).map(|x| x.1[1]).max().filter(|t| *t < 9 && ea != 1 && sa != 1) else { continue };
            let (mut lo, mut hi) = ([7; 3], [9; 3]);
            (lo[ea], hi[ea]) = if e.is_multiple_of(2) { (7, 16) } else { (0, 9) };
            out.add(flat(s, lo, hi, 1));
            out.add(flat(s, [7, top, 7], [9; 3], 1));
            continue;
        };
        let strip = |from: u8, to: u8, high: u8| {
            let (mut lo, mut hi) = ([7; 3], [9; 3]);
            let a = e as usize / 2;
            (lo[a], hi[a]) = if e.is_multiple_of(2) { (16 - to, 16 - from) } else { (from, to) };
            flat(s, lo, hi, high)
        };
        if deep > 0 {
            out.add(strip(0, deep, 1));
        }
        if high > 0 {
            out.add(strip(deep, deep + 1, high));
        }
    }
    out
}

/// Whether wire on `face` meets anything going towards `d`.
fn meets(at: &impl Fn(IVec3) -> BlockId, face: u8, d: u8) -> bool {
    let mut any = false;
    along(at, face, d, |_| any = true);
    any
}

/// A box lying on `face`: how far it reaches along each axis (only the two
/// along the face count), and how high it stands.
fn flat(face: u8, lo: [u8; 3], hi: [u8; 3], high: u8) -> ([u8; 3], [u8; 3]) {
    let (mut lo, mut hi) = (lo, hi);
    let a = face as usize / 2;
    (lo[a], hi[a]) = if face.is_multiple_of(2) { (16 - high, 16) } else { (0, high) };
    (lo, hi)
}

/// Wire as it's drawn: along each face, a strip to whatever it meets.
pub(crate) fn boxes(mask: u8, at: impl Fn(IVec3) -> BlockId) -> Boxes {
    let mut out = Boxes::of(&[]);
    for face in (0..6u8).filter(|f| mask & 1 << f != 0) {
        let mut drawn = false;
        let axes = (0..3u8).filter(|a| *a != face / 2);
        for a in axes {
            let (up, down) = (meets(&at, face, a * 2), meets(&at, face, a * 2 + 1));
            if !up && !down {
                continue;
            }
            let (mut lo, mut hi) = ([7; 3], [9; 3]);
            // Alone at its end, it stops at the middle.
            lo[a as usize] = if down { 0 } else { 7 };
            hi[a as usize] = if up { 16 } else { 9 };
            out.push(flat(face, lo, hi, 1));
            drawn = true;
        }
        if !drawn {
            out.push(flat(face, [6; 3], [10; 3], 1));
        }
    }
    out
}

/// A fitting as it's drawn: itself, and strips of wire to what it meets.
pub(crate) fn fitting(face: u8, own: &[crate::block::SubBox], at: impl Fn(IVec3) -> BlockId) -> Boxes {
    let mut out = Boxes::of(own);
    for d in (0..6u8).filter(|d| d / 2 != face / 2 && meets(&at, face, *d)) {
        let (mut lo, mut hi) = ([7; 3], [9; 3]);
        let a = d as usize / 2;
        (lo[a], hi[a]) = if d.is_multiple_of(2) { (own[0].1[a], 16) } else { (0, own[0].0[a]) };
        out.push(flat(face, lo, hi, 1));
    }
    out
}

/// Where a hung wire is tied to an insulator.
pub fn tie(p: IVec3, b: BlockId) -> glam::DVec3 {
    // Round its waist.
    let up = match b.def().shape {
        Shape::Fitting(face, _) => -FACE_DIRS[face as usize],
        _ => IVec3::Y,
    };
    p.as_dvec3() + 0.5 - up.as_dvec3() * 0.25
}

/// Pieces of wire it takes to go from one insulator to another; `None` if
/// they're too far apart.
pub fn span_cost(a: IVec3, b: IVec3) -> Option<u32> {
    let far = (a - b).as_dvec3().length();
    (a != b && far <= SPAN).then(|| (far / PER_WIRE).ceil() as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use rustc_hash::{FxHashMap, FxHashSet};

    type Map = FxHashMap<IVec3, BlockId>;

    fn on(faces: &[u8]) -> BlockId {
        BlockId::wire(faces.iter().fold(0, |m, f| m | 1 << f))
    }

    /// Everything joined to a node, over and over.
    fn reach(m: &Map, from: Node) -> FxHashSet<Node> {
        let mut seen = FxHashSet::from_iter([from]);
        let mut todo = vec![from];
        while let Some((p, f)) = todo.pop() {
            joined(|d| m.get(&(p + d)).copied().unwrap_or(AIR), f, |(d, g)| {
                if seen.insert((p + d, g)) {
                    todo.push((p + d, g));
                }
            });
        }
        seen
    }

    const DOWN: u8 = 3;

    #[test]
    fn wire_runs_on_and_turns_corners_both_ways() {
        // Along the floor, up a wall, and over the top of it.
        let mut m = Map::default();
        m.insert(IVec3::new(0, 0, 0), on(&[DOWN]));
        m.insert(IVec3::new(1, 0, 0), on(&[DOWN, 0]));
        m.insert(IVec3::new(1, 1, 0), on(&[0]));
        m.insert(IVec3::new(2, 2, 0), on(&[DOWN]));
        let all = reach(&m, (IVec3::ZERO, DOWN));
        assert_eq!(all.len(), 5);
        // Side by side but on different faces, they have nothing to do with
        // each other; nor on opposite faces of one cell.
        let mut m = Map::default();
        m.insert(IVec3::ZERO, on(&[DOWN, 2]));
        m.insert(IVec3::X, on(&[2]));
        assert_eq!(reach(&m, (IVec3::ZERO, DOWN)).len(), 1);
        assert_eq!(reach(&m, (IVec3::X, 2)).len(), 2);
    }

    #[test]
    fn joining_goes_both_ways() {
        // Everything there is, in every way round, beside everything else.
        let kinds: Vec<BlockId> = (1..64u8).step_by(5).map(BlockId::wire).chain((0..6).map(|f| ELECTRIC_LAMP.with_variant(f))).chain([GENERATOR, PUMP, SMALL_BATTERY, BIG_BATTERY, SOLAR_PANEL, STONE]).collect();
        for x in -1..=1 {
            for y in -1..=1 {
                for z in -1..=1 {
                    let d = IVec3::new(x, y, z);
                    if d == IVec3::ZERO {
                        continue;
                    }
                    for (a, b) in kinds.iter().flat_map(|a| kinds.iter().map(move |b| (*a, *b))) {
                        let m = Map::from_iter([(IVec3::ZERO, a), (d, b)]);
                        let at = |p: IVec3| m.get(&p).copied().unwrap_or(AIR);
                        for n in nodes(IVec3::ZERO, a) {
                            joined(at, n.1, |(to, f)| {
                                let mut back = false;
                                joined(|o| at(to + o), f, |(o, g)| back |= (to + o, g) == n);
                                assert!(back, "{} to {} at {d}", a.def().name, b.def().name);
                            });
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn wire_joins_a_machine_it_touches_but_not_one_it_passes() {
        let mut m = Map::default();
        m.insert(IVec3::ZERO, GENERATOR);
        // Into its side, on its top, and behind a block's far face.
        m.insert(IVec3::X, on(&[DOWN]));
        m.insert(IVec3::Y, on(&[DOWN]));
        m.insert(IVec3::Z, on(&[4]));
        let all = reach(&m, (IVec3::ZERO, BODY));
        assert_eq!(all.len(), 3);
        // Machines side by side need a wire.
        m.remove(&IVec3::Y);
        m.insert(IVec3::NEG_X, SMALL_BATTERY);
        assert!(!reach(&m, (IVec3::ZERO, BODY)).contains(&(IVec3::NEG_X, BODY)));
    }

    #[test]
    fn wire_joins_a_machine_that_is_flush_with_it() {
        // A winch let into the floor, and wire on the floor up to its edge.
        let mut m = Map::from_iter([(IVec3::ZERO, LIFT_WINCH), (IVec3::new(-1, 1, 0), on(&[DOWN]))]);
        let seen = |m: &Map| reach(m, (IVec3::ZERO, BODY)).len();
        assert_eq!(seen(&m), 2);
        let near = |m: &Map, p: IVec3, d: IVec3| m.get(&(p + d)).copied().unwrap_or(AIR);
        // It runs right up to it, with a plug at its end.
        let end = IVec3::new(-1, 1, 0);
        assert_eq!(boxes(1 << DOWN, |d| near(&m, end, d)).to_vec(), [([7, 0, 7], [16, 1, 9])]);
        assert_eq!(plugs(on(&[DOWN]), |d| near(&m, end, d)).to_vec(), [([13, 0, 5], [16, 3, 11])]);
        assert_eq!(plugs(LIFT_WINCH, |d| near(&m, IVec3::ZERO, d)).to_vec(), [([0, 16, 5], [3, 19, 11])]);
        // Not under a block that stands on it, nor over a corner.
        m.insert(IVec3::Y, STONE);
        assert_eq!(seen(&m), 1);
        let m = Map::from_iter([(IVec3::ZERO, LIFT_WINCH), (IVec3::new(-1, 1, 1), on(&[DOWN]))]);
        assert_eq!(seen(&m), 1);
    }

    #[test]
    fn no_wire_stops_short_of_a_machine() {
        // From every side of every machine, on every face it could come on,
        // there's wire from the edge of its cell till it touches it.
        for b in BlockId::all().filter(|b| is_body(*b)) {
            for (e, f) in (0..6u8).flat_map(|e| (0..6u8).filter(move |f| f / 2 != e / 2).map(move |f| (e, f))) {
                for o in [FACE_DIRS[e as usize], FACE_DIRS[e as usize] - FACE_DIRS[f as usize]] {
                    let at = |d: IVec3| if d == o { on(&[f]) } else { AIR };
                    let side = if o.length_squared() == 1 { f } else { f ^ 1 };
                    let shut = if b.family() == AUTO_DOOR { AUTO_DOOR.with_variant(b.def().variant & !6) } else { b };
                    let own = if b.is_full() { Boxes::of(&[([0; 3], [16; 3])]) } else { Boxes::of(shut.def().shape.boxes()) };
                    let all: Vec<_> = own.iter().map(|b| (*b, true)).chain(leads(b, at).iter().map(|b| (*b, false))).collect();
                    // Flood from where the wire comes in.
                    let (mut lo, mut hi) = ([7; 3], [9; 3]);
                    let a = e as usize / 2;
                    (lo[a], hi[a]) = if e.is_multiple_of(2) { (16, 16) } else { (0, 0) };
                    let mut seen = vec![flat(side, lo, hi, 1)];
                    let touch = |a: &crate::block::SubBox, b: &crate::block::SubBox| (0..3).all(|i| a.0[i] <= b.1[i] && b.0[i] <= a.1[i]);
                    let mut found = false;
                    for _ in 0..4 {
                        for (x, machine) in &all {
                            if seen.iter().any(|s| touch(s, x)) {
                                found |= machine;
                                seen.push(*x);
                            }
                        }
                    }
                    assert!(found, "{} from {o} on {f}: {all:?}", b.def().name);
                }
            }
        }
    }

    #[test]
    fn solar_panels_side_by_side_are_joined() {
        let mut m = Map::from_iter([(0, 0), (1, 0), (2, 0), (2, 1)].map(|(x, z)| (IVec3::new(x, 0, z), SOLAR_PANEL)));
        // Not corner to corner, nor over one another, nor to anything else.
        for p in [IVec3::new(-1, 0, -1), IVec3::new(0, 1, 0)] {
            m.insert(p, SOLAR_PANEL);
        }
        m.insert(IVec3::NEG_X, SMALL_BATTERY);
        assert_eq!(reach(&m, (IVec3::ZERO, BODY)).len(), 4);
    }

    #[test]
    fn batteries_that_touch_are_joined_every_way() {
        // Both sizes, whichever way round they are.
        for d in FACE_DIRS {
            for (a, b) in [(SMALL_BATTERY, SMALL_BATTERY), (SMALL_BATTERY, BIG_BATTERY.with_variant(2)), (BIG_BATTERY, BIG_BATTERY)] {
                let m = Map::from_iter([(IVec3::ZERO, a), (d, b)]);
                assert_eq!(reach(&m, (IVec3::ZERO, BODY)).len(), 2, "{} to {} at {d}", a.def().name, b.def().name);
            }
        }
        // Not corner to corner, nor to other machines.
        let m = Map::from_iter([(IVec3::ZERO, SMALL_BATTERY), (IVec3::new(1, 1, 0), SMALL_BATTERY), (IVec3::NEG_X, SOLAR_PANEL), (IVec3::Z, GENERATOR)]);
        assert_eq!(reach(&m, (IVec3::ZERO, BODY)).len(), 1);
    }

    #[test]
    fn wire_reaches_the_edge_only_where_it_meets_something() {
        let line = boxes(1 << DOWN, |d| if d == IVec3::X { on(&[DOWN]) } else { AIR });
        assert_eq!(line.to_vec(), [([7, 0, 7], [16, 1, 9])]);
        assert_eq!(boxes(1 << DOWN, |_| AIR).to_vec(), [([6, 0, 6], [10, 1, 10])]);
        // All the way round, it still fits the list.
        assert_eq!(boxes(63, |_| BlockId::wire(63)).len(), 12);
    }

    #[test]
    fn a_long_span_costs_more_wire_and_there_is_an_end_to_it() {
        assert_eq!(span_cost(IVec3::ZERO, IVec3::X * 9), Some(3));
        assert_eq!(span_cost(IVec3::ZERO, IVec3::X * 33), None);
        assert_eq!(span_cost(IVec3::ZERO, IVec3::ZERO), None);
    }
}
