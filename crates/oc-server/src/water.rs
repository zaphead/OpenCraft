//! Water that is really there.
//!
//! Every gap in a column of the world that holds water has a depth, and
//! water runs between neighbouring columns as their surfaces and the ground
//! between them allow: downhill, over sills, off edges. What leaves one
//! arrives in the next, so a breached lake drains, a dammed river backs up
//! and spills, and a stream splits where its bed does.
//!
//! Only water on the move is worked out. A column that has come to rest is
//! dropped, and lives on in its blocks (see [`oc_core::water`]).

use glam::{IVec2, IVec3};
use oc_core::block::Shape;
use oc_core::blocks::*;
use oc_core::water::{FALL_LENGTH, Surface, Surfaces, fall_length};
use oc_core::world::BlockAccess;
use oc_core::{BlockId, BlockStorage, CHUNK_SIZE, CHUNK_VOLUME, ChunkPos, ColumnPos, UPPER_LAYER_Y, local_xyz};
use oc_protocol::ServerMsg;
use rustc_hash::{FxHashMap, FxHashSet};

use crate::world::ServerWorld;
use crate::{SIDES, Server, TICK_RATE};

const DT: f32 = 1.0 / TICK_RATE as f32;
/// How hard a difference in height pushes.
const PUSH: f32 = 10.0;
/// What slows a stream: its bed, and more so the shallower it is.
const DRAG: f32 = 0.2;
const SHALLOW_DRAG: f32 = 0.05;
/// Speed over a sill, against that of a free fall from the surface.
const OVER_SILL: f32 = 0.8;
const TOP_SPEED: f32 = 6.0;
/// How deep a film gets before it creeps on over dry ground.
const FILM: f32 = 0.07;
/// Surfaces this close to level are level.
const LEVEL: f32 = 0.004;
/// Slower than this is standing still.
const STILL: f32 = 0.012;
/// Drops further than this are falls.
const FALLS: f32 = 1.0;
/// Shallower than this soaks away, so many blocks a second.
const PUDDLE: f32 = 0.15;
const SOAK: f32 = 0.02;
const SOAK_STILL: f32 = 0.03;
/// Ticks without change before water is at rest.
const REST: u8 = 30;
/// Rain fills a lake up again by so many blocks a second.
const RAIN_FILLS: f32 = 0.01;
/// What a bucket holds, how many blocks around it draws from, and how many
/// ticks it takes to pour out.
const BUCKET: f32 = 1.0;
/// This much fills one too: a little always soaks away when it's poured.
const BUCKETFUL: f32 = 0.9;
const DIPS: usize = 3;
const POURS: f32 = 10.0;
/// How far up a gap is looked at.
const TALL: i32 = 32;
/// An unloaded chunk this far down is as good as the open sky.
const DEEP: i32 = 40;
/// Falling water speeds up like this, to so many blocks a second.
const FALL_PULL: f32 = 20.0;
const FALL_TOP_SPEED: f32 = 20.0;

type Id = u32;

/// Water coming down through a gap.
#[derive(Clone, Copy, Debug)]
struct Fall {
    /// It hangs between these heights; both move down.
    top: f32,
    front: f32,
    top_speed: f32,
    front_speed: f32,
    /// On its way down.
    held: f32,
    /// Ticks since any came over the edge.
    starved: u8,
}

/// One gap of one column.
#[derive(Clone, Debug)]
struct Node {
    x: i32,
    z: i32,
    bed: i32,
    /// First closed block above, or how far up was looked.
    ceil: i32,
    /// There's no ground to it: whatever falls here is gone.
    void: bool,
    /// A cell of it that was loaded when it was found.
    seen: i32,
    depth: f32,
    /// How high it would rise if it could: above its level where it's shut in
    /// under a ceiling.
    head: f32,
    awake: bool,
    /// Next to land that isn't loaded, so its level stays as it is.
    held: bool,
    linked: [bool; 4],
    links: Vec<Id>,
    quiet: u8,
    fall: Option<Fall>,
    /// Eighths over the bed that the blocks show, and the cells of its fall.
    shown: i32,
    shown_fall: (i32, i32),
    /// Blocks a second that have been coming down lately.
    pours: f32,
    /// What clients were told.
    sent: (f32, [i8; 2]),
    /// Worked out anew each tick.
    change: f32,
    leaving: f32,
    arriving: f32,
    poured: f32,
    lip: f32,
    run: [f32; 2],
}

impl Node {
    fn level(&self) -> f32 {
        self.bed as f32 + self.depth
    }

    fn room(&self) -> f32 {
        (self.ceil - self.bed) as f32 - self.depth
    }
}

/// Where water can pass between two neighbouring gaps.
#[derive(Clone, Copy, Debug)]
struct Link {
    /// `b` lies towards +x or +z of `a`.
    a: Id,
    b: Id,
    axis: usize,
    sill: f32,
    lintel: f32,
    /// Speed, positive from `a` to `b`.
    speed: f32,
    alive: bool,
}

/// A block that water wells up from.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Spring {
    /// Blocks of water a second.
    pub rate: f32,
    /// It pushes water up to here and no higher, and gives less and less
    /// over the last `ease` blocks.
    pub head: f32,
    pub ease: f32,
}

/// What a tick of water did.
#[derive(Default)]
pub(crate) struct Changes {
    pub blocks: Vec<(IVec3, BlockId)>,
    /// Plants that were in the way.
    pub washed: Vec<(IVec3, BlockId)>,
    pub surfaces: Vec<Surface>,
}

#[derive(Default)]
pub(crate) struct Waters {
    nodes: Vec<Node>,
    free_nodes: Vec<Id>,
    links: Vec<Link>,
    free_links: Vec<Id>,
    columns: FxHashMap<IVec2, Vec<Id>>,
    pub springs: FxHashMap<IVec3, Spring>,
    /// Every moved surface still loaded, just as clients know them. The
    /// world holds them between ticks (see `Server::with_water`).
    pub surfaces: Surfaces,
    /// Buckets being poured out, and what's left in each.
    pouring: Vec<(IVec3, f32)>,
    /// Puddles don't soak away in the rain.
    pub raining: bool,
    out: Changes,
    ticks: u32,
}

/// A block that changed: its height, and what it was and is.
pub(crate) type Swap = (i32, BlockId, BlockId);

/// What stood on which beds, and what was falling where.
struct Before {
    stood: Vec<(i32, f32)>,
    falls: Vec<(i32, Fall)>,
}

/// A gap in a column: its lowest cell, the closed block above it, and
/// whether there's nothing at all below.
type Gap = (i32, i32, bool);

/// Whether water can stand in or pass through a cell; land that isn't
/// loaded counts as closed.
fn open(w: &impl BlockAccess, x: i32, y: i32, z: i32) -> bool {
    w.block(IVec3::new(x, y, z)).is_some_and(|b| !b.holds_water())
}

/// The gap an open cell is in; `None` if its floor isn't loaded yet.
fn gap(w: &impl BlockAccess, x: i32, y: i32, z: i32) -> Option<Gap> {
    if !open(w, x, y, z) {
        return None;
    }
    let floor = (y - FALL_LENGTH..y).rev().find(|q| !open(w, x, *q, z));
    let unloaded = floor.is_some_and(|q| w.block(IVec3::new(x, q, z)).is_none());
    if unloaded && floor.is_some_and(|q| y - q < DEEP) {
        return None;
    }
    // Off an island, it falls and falls.
    let void = floor.is_none() || unloaded;
    let bed = if void { y - fall_length(x, z) } else { floor.unwrap() + 1 };
    let ceil = (y + 1..y + TALL).find(|q| !open(w, x, *q, z)).unwrap_or(y + TALL);
    Some((bed, ceil, void))
}

/// Every gap that reaches into the cells `lo..hi` of a column, and whether
/// all of them could be made out.
fn gaps(w: &impl BlockAccess, x: i32, z: i32, lo: i32, hi: i32) -> (Vec<Gap>, bool) {
    let (mut out, mut whole) = (Vec::new(), true);
    let mut y = lo;
    while y < hi {
        match gap(w, x, y, z) {
            Some(g) => {
                y = g.1 + 1;
                out.push(g);
            }
            None => {
                whole &= w.block(IVec3::new(x, y, z)).is_some_and(|b| b.holds_water());
                y += 1;
            }
        }
    }
    (out, whole)
}

impl Waters {
    // --- gaps and the ways between them -----------------------------------

    fn find(&self, x: i32, z: i32, bed: i32) -> Option<Id> {
        self.columns.get(&IVec2::new(x, z))?.iter().copied().find(|i| self.nodes[*i as usize].bed == bed)
    }

    /// The node for a gap, made from what the blocks and surfaces say.
    fn node(&mut self, w: &impl BlockAccess, x: i32, z: i32, (bed, ceil, void): Gap) -> Id {
        if let Some(i) = self.find(x, z, bed) {
            return i;
        }
        if void {
            // The open sky is one gap, from however high it's come into.
            let list = self.columns.get(&IVec2::new(x, z)).into_iter().flatten();
            let same = list.copied().find(|i| {
                let n = &self.nodes[*i as usize];
                n.void && n.bed < ceil && bed < n.ceil
            });
            if let Some(i) = same {
                let n = &mut self.nodes[i as usize];
                n.ceil = n.ceil.max(ceil);
                return i;
            }
        }
        let block = |y: i32| w.block(IVec3::new(x, y, z)).unwrap_or(AIR);
        let mut stands = 0;
        while !void && stands < TALL {
            // Things can stand in the water.
            let here = block(bed + stands);
            let within = !here.is_water() && !here.is_air() && !here.holds_water() && block(bed + stands + 1).water_depth() > 0.0;
            if here != WATER && !within {
                break;
            }
            stands += 1;
        }
        let shown = if void { 0 } else { stands * 8 + block(bed + stands).flow_depth().unwrap_or(0) as i32 };
        let exact = self.surfaces.column(x, z).iter().find(|s| s.bed == bed);
        let depth = exact.map_or(shown as f32 / 8.0, |s| s.top - bed as f32).min((ceil - bed) as f32);
        // A fall that was here before.
        let first = bed + (shown + 7) / 8;
        let falling = (first..ceil).rev().find(|y| block(*y) == WATERFALL);
        let lowest = falling.map(|top| (first..=top).rev().take_while(|y| block(*y) == WATERFALL).last().unwrap_or(top));
        let fall = falling.zip(lowest).map(|(top, low)| Fall {
            top: top as f32 + 0.9,
            front: low as f32,
            top_speed: 0.0,
            front_speed: FALL_TOP_SPEED,
            held: 0.0,
            starved: 0,
        });
        let node = Node {
            x,
            z,
            bed,
            ceil,
            void,
            seen: if void { bed + fall_length(x, z) } else { bed },
            depth,
            head: bed as f32 + depth,
            awake: false,
            held: false,
            linked: [false; 4],
            links: Vec::new(),
            quiet: 0,
            fall,
            shown,
            shown_fall: falling.zip(lowest).map_or((0, 0), |(t, l)| (l, t + 1)),
            pours: 0.0,
            sent: exact.map_or((bed as f32 + depth, [0; 2]), |s| (s.top, s.flow)),
            change: 0.0,
            leaving: 0.0,
            arriving: 0.0,
            poured: 0.0,
            lip: f32::MIN,
            run: [0.0; 2],
        };
        let id = match self.free_nodes.pop() {
            Some(i) => {
                self.nodes[i as usize] = node;
                i
            }
            None => {
                self.nodes.push(node);
                self.nodes.len() as Id - 1
            }
        };
        self.columns.entry(IVec2::new(x, z)).or_default().push(id);
        id
    }

    fn drop_node(&mut self, id: Id) {
        for l in std::mem::take(&mut self.nodes[id as usize].links) {
            let link = &mut self.links[l as usize];
            link.alive = false;
            // The other one looks this way through one of its `SIDES`.
            let (other, side) = if link.a == id { (link.b, 1) } else { (link.a, 0) };
            let other = &mut self.nodes[other as usize];
            other.links.retain(|o| *o != l);
            other.linked[link.axis * 2 + side] = false;
            self.free_links.push(l);
        }
        let n = &mut self.nodes[id as usize];
        n.awake = false;
        let at = IVec2::new(n.x, n.z);
        if let Some(c) = self.columns.get_mut(&at) {
            c.retain(|i| *i != id);
            if c.is_empty() {
                self.columns.remove(&at);
            }
        }
        self.free_nodes.push(id);
    }

    fn wake(&mut self, w: &impl BlockAccess, id: Id) {
        let n = &mut self.nodes[id as usize];
        n.quiet = 0;
        if !n.awake {
            n.awake = true;
            self.join(w, id);
        }
    }

    /// Finds the ways out of a gap that haven't been looked at yet.
    fn join(&mut self, w: &impl BlockAccess, id: Id) {
        let n = &self.nodes[id as usize];
        if n.void {
            return;
        }
        let (x, z, bed, ceil, linked) = (n.x, n.z, n.bed, n.ceil, n.linked);
        let hi = ceil.min(bed + TALL).min(self.nodes[id as usize].level() as i32 + 12);
        let mut held = false;
        for (d, side) in SIDES.iter().enumerate() {
            if linked[d] {
                continue;
            }
            let (nx, nz) = (x + side.x, z + side.z);
            if w.block(IVec3::new(nx, bed, nz)).is_none() {
                held = true;
                continue;
            }
            let (list, whole) = gaps(w, nx, nz, bed, hi);
            self.nodes[id as usize].linked[d] = whole;
            held |= !whole;
            for g in list {
                let other = self.node(w, nx, nz, g);
                let known = self.nodes[id as usize].links.iter().any(|l| {
                    let l = &self.links[*l as usize];
                    l.a == other || l.b == other
                });
                if known {
                    continue;
                }
                let on = side.x + side.z > 0;
                let link = Link {
                    a: if on { id } else { other },
                    b: if on { other } else { id },
                    axis: (side.z != 0) as usize,
                    sill: bed.max(g.0) as f32,
                    lintel: ceil.min(g.1) as f32,
                    speed: 0.0,
                    alive: true,
                };
                let l = match self.free_links.pop() {
                    Some(i) => {
                        self.links[i as usize] = link;
                        i
                    }
                    None => {
                        self.links.push(link);
                        self.links.len() as Id - 1
                    }
                };
                self.nodes[id as usize].links.push(l);
                self.nodes[other as usize].links.push(l);
            }
        }
        self.nodes[id as usize].held = held;
    }

    // --- what goes on outside ------------------------------------------------

    /// Sets running the water around a cell, if there is any.
    pub fn stir(&mut self, w: &impl BlockAccess, p: IVec3) -> Option<()> {
        let g = gap(w, p.x, p.y, p.z)?;
        let id = self.node(w, p.x, p.z, g);
        let n = &self.nodes[id as usize];
        if n.level() > p.y as f32 - 1.0 && n.depth > 0.0 || n.fall.is_some() {
            self.wake(w, id);
            return Some(());
        }
        None
    }

    /// Starts the current of a river that has just been loaded.
    pub fn start_river(&mut self, w: &impl BlockAccess, p: IVec3, speed: [f32; 2]) {
        if self.stir(w, p).is_none() {
            return;
        }
        let Some(id) = gap(w, p.x, p.y, p.z).and_then(|g| self.find(p.x, p.z, g.0)) else { return };
        for l in self.nodes[id as usize].links.clone() {
            let link = &mut self.links[l as usize];
            link.speed = speed[link.axis];
        }
    }

    /// Pours water into the gap a cell is in.
    pub fn pour(&mut self, w: &impl BlockAccess, p: IVec3, amount: f32) {
        if let Some(g) = gap(w, p.x, p.y, p.z).filter(|g| !g.2) {
            let id = self.node(w, p.x, p.z, g);
            let n = &mut self.nodes[id as usize];
            n.depth = (n.depth + amount).min((n.ceil - n.bed) as f32);
            self.wake(w, id);
        }
    }

    /// Takes a bucketful from the water a cell is in, a little from each
    /// column around so that no hole is left. False if there isn't enough.
    pub fn scoop(&mut self, w: &impl BlockAccess, p: IVec3) -> bool {
        let Some(g) = gap(w, p.x, p.y, p.z).filter(|g| !g.2) else { return false };
        let first = self.node(w, p.x, p.z, g);
        // Blocks show water a touch higher or lower than it is.
        let n = &self.nodes[first as usize];
        if n.depth <= 0.0 || n.level() < p.y as f32 - 0.1 {
            return false;
        }
        let mut from = vec![first];
        let mut ring = 0..1;
        for _ in 0..DIPS {
            for i in ring.clone() {
                let id = from[i];
                self.wake(w, id);
                for l in &self.nodes[id as usize].links {
                    let l = &self.links[*l as usize];
                    let n = if l.a == id { l.b } else { l.a };
                    let o = &self.nodes[n as usize];
                    if !o.void && o.depth > 0.0 && o.level() > l.sill && self.nodes[id as usize].level() > l.sill && !from.contains(&n) {
                        from.push(n);
                    }
                }
            }
            ring = ring.end..from.len();
        }
        // The shallowest give what they have, and the others make up for it.
        from.sort_by(|a, b| self.nodes[*a as usize].depth.total_cmp(&self.nodes[*b as usize].depth));
        if from.iter().map(|i| self.nodes[*i as usize].depth).sum::<f32>() < BUCKETFUL {
            return false;
        }
        let mut left = BUCKET;
        for (i, id) in from.iter().enumerate() {
            let n = &mut self.nodes[*id as usize];
            let take = n.depth.min(left / (from.len() - i) as f32);
            n.depth -= take;
            left -= take;
            self.wake(w, *id);
        }
        true
    }

    /// Starts pouring a bucketful out at a cell. False if it has no room.
    pub fn pour_bucket(&mut self, w: &impl BlockAccess, p: IVec3) -> bool {
        let Some(g) = gap(w, p.x, p.y, p.z) else { return false };
        let level = self.level_at(w, p).unwrap_or(g.0 as f32);
        if !g.2 && (g.1 as f32 - level) < BUCKET {
            return false;
        }
        self.pouring.push((p, BUCKET));
        true
    }

    /// Lets water run out at a cell in the gap `g`, down to whatever is
    /// below.
    fn let_out(&mut self, w: &impl BlockAccess, at: IVec3, g: Gap, some: f32) {
        let id = self.node(w, at.x, at.z, g);
        let n = &mut self.nodes[id as usize];
        if g.2 || at.y as f32 - n.level() > FALLS {
            // From up here it comes down as a fall.
            let y = at.y as f32;
            let f = n.fall.get_or_insert(Fall { top: y + 0.5, front: y, top_speed: 0.0, front_speed: 0.0, held: 0.0, starved: 0 });
            f.held += some;
            if f.top <= y + 0.5 {
                (f.top, f.top_speed, f.starved) = (y + 0.5, 0.0, 0);
            }
            self.wake(w, id);
        } else {
            self.pour(w, at, some);
        }
    }

    /// Whether water could run out at a cell, with room for some more.
    pub fn takes(&self, w: &impl BlockAccess, p: IVec3) -> bool {
        let Some(g) = gap(w, p.x, p.y, p.z) else { return false };
        g.2 || g.1 as f32 - self.level_at(w, p).unwrap_or(g.0 as f32) > 0.05
    }

    /// Lets out a little at a cell, as a pipe does. False if it can't.
    pub fn trickle(&mut self, w: &impl BlockAccess, p: IVec3, some: f32) -> bool {
        let fits = self.takes(w, p);
        if let Some(g) = gap(w, p.x, p.y, p.z).filter(|_| fits) {
            self.let_out(w, p, g, some);
        }
        fits
    }

    /// Takes up to so much of the water that covers a cell, and says how
    /// much that was.
    pub fn draw(&mut self, w: &impl BlockAccess, p: IVec3, most: f32) -> f32 {
        let Some(g) = gap(w, p.x, p.y, p.z).filter(|g| !g.2) else { return 0.0 };
        let id = self.node(w, p.x, p.z, g);
        let n = &mut self.nodes[id as usize];
        let took = most.min(n.depth).min((n.level() - p.y as f32).max(0.0));
        if took > 0.0 {
            n.depth -= took;
            self.wake(w, id);
        }
        took
    }

    /// Blocks a second coming down a column, lately.
    pub fn falling(&self, x: i32, z: i32) -> f32 {
        self.columns.get(&IVec2::new(x, z)).into_iter().flatten().map(|i| self.nodes[*i as usize].pours).sum()
    }

    fn pour_buckets(&mut self, w: &impl BlockAccess) {
        for (p, mut left) in std::mem::take(&mut self.pouring) {
            // A block put where it was going leaves it to come out above.
            let Some((at, g)) = [p, p + IVec3::Y].into_iter().find_map(|q| Some((q, gap(w, q.x, q.y, q.z)?))) else { continue };
            let some = left.min(BUCKET / POURS);
            self.let_out(w, at, g, some);
            left -= some;
            if left > 1e-4 {
                self.pouring.push((p, left));
            }
        }
    }

    /// Height of the water in the gap a cell is in.
    fn level_at(&self, w: &impl BlockAccess, p: IVec3) -> Option<f32> {
        let g = gap(w, p.x, p.y, p.z)?;
        if let Some(i) = self.find(p.x, p.z, g.0) {
            return Some(self.nodes[i as usize].level());
        }
        if let Some(s) = self.surfaces.column(p.x, p.z).iter().find(|s| s.bed == g.0) {
            return Some(s.top);
        }
        let at = |y: i32| w.block(IVec3::new(p.x, y, p.z)).unwrap_or(AIR);
        let mut y = g.0;
        while at(y) == WATER && y < g.1 {
            y += 1;
        }
        Some(y as f32 + if at(y) == WATERFALL { 0.0 } else { at(y).water_depth() as f32 })
    }

    /// Blocks have changed, by whatever hand but water's own.
    pub fn disturb(&mut self, w: &impl BlockAccess, columns: &[((i32, i32), Vec<Swap>)]) {
        // What stood in all of them comes first: settling one already looks
        // at those beside it, with their blocks as they are now.
        let before: Vec<Before> = columns.iter().map(|(c, swaps)| self.before(w, *c, swaps)).collect();
        for ((c, swaps), b) in columns.iter().zip(before) {
            self.resettle(w, *c, swaps, b);
        }
    }

    /// The water in and right under the changed part of a column, once what
    /// was put in and taken out is counted.
    fn before(&self, w: &impl BlockAccess, (x, z): (i32, i32), swaps: &[Swap]) -> Before {
        let lo = swaps.iter().map(|s| s.0).min().unwrap_or(0);
        let hi = swaps.iter().map(|s| s.0).max().unwrap_or(0);
        let before = |y: i32| {
            let old = swaps.iter().find(|s| s.0 == y).map(|s| s.1);
            old.unwrap_or_else(|| w.block(IVec3::new(x, y, z)).unwrap_or(STONE))
        };
        let wet = |y: i32| before(y) != WATERFALL && before(y).water_depth() > 0.0;
        // How much stood on which beds.
        let mut stood: Vec<(i32, f32)> = Vec::new();
        let mut falls = Vec::new();
        let ids = self.columns.get(&IVec2::new(x, z)).cloned().unwrap_or_default();
        for id in &ids {
            let n = &self.nodes[*id as usize];
            if n.bed <= hi + 1 && n.ceil >= lo {
                stood.push((n.bed, n.depth));
                falls.extend(n.fall.filter(|f| f.held > 0.0).map(|f| (n.bed, f)));
            }
        }
        let mut y = lo - 1;
        while y > lo - TALL && wet(y - 1) && wet(y) {
            y -= 1;
        }
        while y <= hi + 1 {
            if !wet(y) {
                y += 1;
                continue;
            }
            let bed = y;
            while wet(y + 1) && y < bed + TALL {
                y += 1;
            }
            let covered = ids.iter().any(|i| {
                let n = &self.nodes[*i as usize];
                (n.bed..n.ceil).contains(&bed)
            });
            if !covered {
                let exact = self.surfaces.column(x, z).iter().find(|s| s.bed == bed).map(|s| s.top);
                stood.push((bed, exact.unwrap_or(y as f32 + before(y).water_depth() as f32) - bed as f32));
            }
            y += 1;
        }
        // Water put there or taken away outright.
        for (y, old, new) in swaps {
            let had = if *old == WATERFALL { 0.0 } else { old.water_depth() as f32 };
            if new.is_water() && *new != WATERFALL {
                stood.push((*y, new.water_depth() as f32 - had));
            } else if new.is_air() && had > 0.0
                && let Some(s) = stood.iter_mut().filter(|s| s.0 <= *y).max_by_key(|s| s.0)
            {
                s.1 = (s.1 - had).max(0.0);
            }
        }
        stood.retain(|s| s.1 != 0.0);
        Before { stood, falls }
    }

    /// Starts a changed column afresh.
    fn resettle(&mut self, w: &impl BlockAccess, (x, z): (i32, i32), swaps: &[Swap], Before { mut stood, falls }: Before) {
        let lo = swaps.iter().map(|s| s.0).min().unwrap_or(0);
        let hi = swaps.iter().map(|s| s.0).max().unwrap_or(0);
        for id in self.columns.get(&IVec2::new(x, z)).cloned().unwrap_or_default() {
            let n = &self.nodes[id as usize];
            if n.bed <= hi + 1 && n.ceil >= lo {
                self.drop_node(id);
            }
        }
        for s in self.surfaces.column(x, z).to_vec() {
            if s.bed <= hi + 1 && s.top > lo as f32 - 1.0 {
                self.tell(Surface { top: s.bed as f32, flow: [0; 2], ..s });
            }
        }
        if !stood.is_empty() || !falls.is_empty() {
            stood.sort_unstable_by_key(|s| s.0);
            let from = stood.first().map_or(lo, |s| s.0.min(lo));
            let to = stood.iter().map(|s| s.0 + s.1.ceil() as i32 + 2).max().unwrap_or(hi).max(hi + 2);
            for g in gaps(w, x, z, from, to).0 {
                let id = self.node(w, x, z, g);
                let n = &mut self.nodes[id as usize];
                (n.depth, n.shown, n.fall) = (0.0, -1, None);
                self.wake(w, id);
            }
        }
        for (bed, mut water) in stood {
            // Lowest first; what doesn't fit is pushed up over it.
            for g in gaps(w, x, z, bed, (bed as f32 + water.max(0.0)).ceil() as i32 + 2).0 {
                let id = self.node(w, x, z, g);
                let n = &mut self.nodes[id as usize];
                if g.2 || g.0 < bed - 1 && n.level() < bed as f32 - 1.0 {
                    // The bottom fell out: it follows.
                    let f = n.fall.get_or_insert(Fall { top: bed as f32, front: bed as f32, top_speed: 0.0, front_speed: 0.0, held: 0.0, starved: 9 });
                    f.top = f.top.max((bed as f32 + water).min(g.1 as f32));
                    f.held += water;
                    water = 0.0;
                } else {
                    let depth = (n.depth + water).clamp(0.0, (g.1 - g.0) as f32);
                    water -= depth - n.depth;
                    n.depth = depth;
                }
                if water <= 1e-6 {
                    break;
                }
            }
        }
        for (bed, f) in falls {
            if let Some(g) = gap(w, x, f.top.floor() as i32, z).or_else(|| gap(w, x, bed, z)) {
                let id = self.node(w, x, z, g);
                let n = &mut self.nodes[id as usize];
                n.fall = Some(Fall { front: f.front.max(n.level()), top: f.top.max(n.level()), ..f });
                self.wake(w, id);
            }
        }
        // And whatever is beside or on it.
        for (y, _, _) in swaps {
            let p = IVec3::new(x, *y, z);
            for q in [p, p + IVec3::Y, p - IVec3::Y] {
                self.stir(w, q);
            }
        }
        // Next door: there may be a new way through, or one less.
        for (d, side) in SIDES.iter().enumerate() {
            let at = IVec2::new(x + side.x, z + side.z);
            for id in self.columns.get(&at).cloned().unwrap_or_default() {
                let n = &mut self.nodes[id as usize];
                n.linked[d ^ 1] = false;
                if n.awake {
                    n.quiet = 0;
                    self.join(w, id);
                }
            }
            for (y, _, _) in swaps {
                for dy in [-1, 0, 1] {
                    self.stir(w, IVec3::new(at.x, y + dy, at.y));
                }
            }
        }
    }

    /// Forgets water in chunks that have been unloaded.
    pub fn unload(&mut self, w: &impl BlockAccess, gone: impl Fn(IVec2) -> bool) {
        let lost: Vec<Id> = self.columns.values().flatten().copied().filter(|i| {
            let n = &self.nodes[*i as usize];
            w.block(IVec3::new(n.x, n.seen, n.z)).is_none()
        }).collect();
        for id in lost {
            // Those beside it now stand at the edge.
            for l in self.nodes[id as usize].links.clone() {
                let l = self.links[l as usize];
                let other = if l.a == id { l.b } else { l.a };
                self.nodes[other as usize].held = true;
            }
            self.drop_node(id);
        }
        self.springs.retain(|p, _| w.block(*p).is_some());
        self.surfaces.forget_where(gone);
    }

    /// Lets water at the edge of what was loaded run on into new chunks at
    /// these columns.
    pub fn load(&mut self, w: &impl BlockAccess, c: IVec2) {
        let lo = c * CHUNK_SIZE;
        for z in -1..=CHUNK_SIZE {
            for x in -1..=CHUNK_SIZE {
                let at = lo + IVec2::new(x, z);
                for id in self.columns.get(&at).cloned().unwrap_or_default() {
                    let n = &self.nodes[id as usize];
                    if n.void && gap(w, n.x, n.seen, n.z).is_some_and(|g| !g.2) {
                        // There's land down there after all.
                        for l in n.links.clone() {
                            let l = self.links[l as usize];
                            let other = if l.a == id { l.b } else { l.a };
                            let o = &mut self.nodes[other as usize];
                            o.held = true;
                            o.quiet = 0;
                        }
                        self.drop_node(id);
                    }
                }
            }
        }
        for z in -1..=CHUNK_SIZE {
            for x in -1..=CHUNK_SIZE {
                for id in self.columns.get(&(lo + IVec2::new(x, z))).cloned().unwrap_or_default() {
                    let n = &self.nodes[id as usize];
                    if n.held && n.awake {
                        self.join(w, id);
                    }
                }
            }
        }
    }

    /// Sets going again what was moving when a chunk was saved.
    pub fn resume(&mut self, w: &impl BlockAccess, blocks: &BlockStorage, origin: IVec3) {
        if !blocks.palette().iter().any(|b| b.thawed().is_water()) {
            return;
        }
        for i in 0..CHUNK_VOLUME {
            let b = blocks.get(i).thawed();
            if !b.is_water() {
                continue;
            }
            let p = origin + IVec3::from(local_xyz(i));
            let beside = |d: &IVec3| w.block(p + *d).filter(|b| !b.holds_water()).is_some_and(|o| o.water_depth() + 0.2 < b.water_depth());
            if b == WATERFALL || SIDES.iter().any(beside) {
                self.stir(w, p);
            }
        }
    }

    // --- a tick -----------------------------------------------------------------

    /// Moves all the water that is moving on by one tick.
    pub fn tick(&mut self, w: &impl BlockAccess) -> Changes {
        self.ticks += 1;
        self.well_up(w);
        self.pour_buckets(w);
        self.push();
        let woken = self.carry();
        for id in woken {
            self.wake(w, id);
        }
        self.settle(w);
        if self.ticks.is_multiple_of(64) {
            self.tidy();
        }
        std::mem::take(&mut self.out)
    }

    fn well_up(&mut self, w: &impl BlockAccess) {
        let springs: Vec<(IVec3, Spring)> = self.springs.iter().map(|(p, s)| (*p, *s)).collect();
        for (p, s) in springs {
            // Up if it can, or else out of its sides.
            let ways = [IVec3::Y, IVec3::X, IVec3::NEG_X, IVec3::Z, IVec3::NEG_Z];
            let Some(out) = ways.iter().map(|d| p + *d).find(|q| open(w, q.x, q.y, q.z)) else { continue };
            let Some(level) = self.level_at(w, out) else { continue };
            let gives = s.rate * DT * ((s.head - level) / s.ease).clamp(0.0, 1.0);
            // One that has filled its pool lies still.
            let awake = gap(w, out.x, out.y, out.z).and_then(|g| self.find(out.x, out.z, g.0)).is_some_and(|i| self.nodes[i as usize].awake);
            if gives > if awake { 0.0 } else { s.rate * DT * 0.1 } {
                self.pour(w, out, gives);
            }
        }
    }

    /// Speeds of the water between columns.
    fn push(&mut self) {
        // Pressure passes along water shut in between floor and ceiling.
        for id in 0..self.nodes.len() {
            let n = &self.nodes[id];
            if !n.awake {
                continue;
            }
            let mut head = n.level();
            if n.room() < 0.01 && !n.void {
                let beside = |l: &Id| {
                    let l = &self.links[*l as usize];
                    let o = &self.nodes[if l.a == id as Id { l.b } else { l.a } as usize];
                    if o.level() > l.sill { o.head } else { l.sill }
                };
                let sum: f32 = n.links.iter().map(beside).sum();
                head = head.max(sum / n.links.len().max(1) as f32);
            }
            self.nodes[id].head = head;
        }
        for l in self.links.iter_mut().filter(|l| l.alive) {
            let (a, b) = (&self.nodes[l.a as usize], &self.nodes[l.b as usize]);
            if !a.awake && !b.awake {
                continue;
            }
            // How deep each side stands in the opening.
            let (la, lb) = (a.level(), b.level());
            let (da, db) = (la.min(l.lintel) - l.sill, lb.min(l.lintel) - l.sill);
            let (ha, hb) = (a.head, b.head);
            let over = |from: &Node, to: &Node, depth: f32, speed: f32| {
                let flat = to.bed as f32 >= l.sill && !to.void;
                let least = if flat { FILM } else { 0.01 };
                if depth <= least && from.fall.is_none() || depth <= 0.002 {
                    return 0.0;
                }
                speed + (OVER_SILL * (PUSH * depth.max(from.head - l.sill)).sqrt() - speed) * 0.35
            };
            l.speed = if da <= 0.0 && db <= 0.0 {
                0.0
            } else if db <= 0.0 {
                over(a, b, da, l.speed.max(0.0))
            } else if da <= 0.0 {
                -over(b, a, db, (-l.speed).max(0.0))
            } else {
                let depth = da.max(db);
                let v = (l.speed + PUSH * (ha - hb) * DT) / (1.0 + DT * (DRAG + SHALLOW_DRAG / depth));
                if (ha - hb).abs() < LEVEL && v.abs() < STILL { 0.0 } else { v.clamp(-TOP_SPEED, TOP_SPEED) }
            };
        }
    }

    /// Moves the water; returns the nodes it reached that were at rest.
    fn carry(&mut self) -> Vec<Id> {
        let depth_at = |n: &Node, l: &Link| (n.level().min(l.lintel) - l.sill).max(0.0);
        let mut woken = Vec::new();
        let flux = |nodes: &[Node], l: &Link| {
            let from = &nodes[if l.speed > 0.0 { l.a } else { l.b } as usize];
            l.speed * depth_at(from, l) * DT
        };
        for l in self.links.iter().filter(|l| l.alive && l.speed != 0.0) {
            let q = flux(&self.nodes, l);
            let (from, to) = if q > 0.0 { (l.a, l.b) } else { (l.b, l.a) };
            self.nodes[from as usize].leaving += q.abs();
            self.nodes[to as usize].arriving += q.abs();
        }
        for l in self.links.iter_mut().filter(|l| l.alive && l.speed != 0.0) {
            let full = flux(&self.nodes, l).abs();
            let (from, to) = if l.speed > 0.0 { (l.a, l.b) } else { (l.b, l.a) };
            // Never more than there is, nor more than there's room for.
            let (f, t) = (&self.nodes[from as usize], &self.nodes[to as usize]);
            let mut share = (f.depth * 0.9 / f.leaving.max(1e-9)).min(1.0);
            if !t.void && t.arriving > t.room() {
                share = share.min((t.room() + t.leaving * 0.9).max(0.0) / t.arriving);
            }
            let q = full * share;
            if q <= 1e-7 {
                l.speed = 0.0;
                continue;
            }
            let depth = depth_at(f, l);
            let falls = t.void || l.sill - t.level() > FALLS;
            if share < 1.0 {
                l.speed *= share.max(0.2);
            }
            let v = l.speed;
            for i in [from, to] {
                let n = &mut self.nodes[i as usize];
                if !(falls && i == to) {
                    n.run[l.axis] += v * 0.5;
                }
            }
            let f = &mut self.nodes[from as usize];
            f.change -= q;
            if !f.awake {
                woken.push(from);
            }
            let t = &mut self.nodes[to as usize];
            if falls {
                t.poured += q;
                t.lip = t.lip.max(l.sill + depth.min(0.9));
            } else {
                t.change += q;
            }
            if !t.awake {
                woken.push(to);
            }
        }
        woken
    }

    /// Takes on the new depths, moves falls, and notes what changed.
    fn settle(&mut self, w: &impl BlockAccess) {
        for id in 0..self.nodes.len() {
            let n = &mut self.nodes[id];
            if !n.awake {
                (n.change, n.leaving, n.arriving, n.poured, n.lip, n.run) = (0.0, 0.0, 0.0, 0.0, f32::MIN, [0.0; 2]);
                n.pours = 0.0;
                continue;
            }
            n.pours += (n.poured / DT - n.pours) * 0.03;
            let moved = n.change.abs() > 2e-5 || n.leaving > 2e-5 || n.poured > 0.0;
            if !n.held {
                n.depth += n.change;
            }
            if n.void {
                n.depth = 0.0;
            }
            fall(n);
            if n.depth < PUDDLE && !n.held && !self.raining {
                let still = n.arriving < 1e-5 && n.leaving < 1e-5;
                n.depth = (n.depth - if still { SOAK_STILL } else { SOAK } * DT).max(0.0);
                if n.depth < 0.004 && still {
                    n.depth = 0.0;
                }
            }
            let busy = moved || n.fall.is_some() && !(n.void && n.poured == 0.0 && n.fall.is_none()) || n.depth > 0.0 && n.depth < PUDDLE;
            n.quiet = if busy { 0 } else { n.quiet.saturating_add(1) };
            let rests = n.quiet >= REST;
            n.awake = !rests;

            // The blocks, to the nearest eighth, without wavering between two.
            let eighths = n.depth * 8.0;
            let near = eighths.round() as i32;
            let show = if n.shown < 0 || (eighths - n.shown as f32).abs() > 0.7 || rests { near } else { n.shown };
            let show = if n.void { 0 } else { show };
            let cells = n.fall.map_or((0, 0), |f| (f.front.floor() as i32, f.top.ceil() as i32));
            if show != n.shown || cells != n.shown_fall {
                let old = n.shown.max(0);
                let mut touched: Vec<i32> = Vec::new();
                if n.shown < 0 {
                    touched.extend(n.bed..n.ceil);
                } else if show != old {
                    touched.extend(n.bed + show.min(old) / 8..n.bed + (show.max(old) + 7) / 8);
                }
                let (c, o) = (cells, n.shown_fall);
                touched.extend((c.0..c.1).filter(|y| !(o.0..o.1).contains(y)));
                touched.extend((o.0..o.1).filter(|y| !(c.0..c.1).contains(y)));
                n.shown = show;
                n.shown_fall = cells;
                let (x, z, bed) = (n.x, n.z, n.bed);
                for y in touched {
                    let p = IVec3::new(x, y, z);
                    let Some(b) = w.block(p) else { continue };
                    let new = match BlockId::water(show - (y - bed) * 8) {
                        AIR if (cells.0..cells.1).contains(&y) => WATERFALL,
                        b => b,
                    };
                    let plant = b.def().shape == Shape::Cross && b != REEDS || b == LILY_PAD;
                    if new == b || !(b.is_air() || matches!(b, UPDRAFT | BAD_AIR) || b.is_water() || plant && !new.is_air()) {
                        continue;
                    }
                    if plant {
                        self.out.washed.push((p, b));
                    }
                    self.out.blocks.push((p, new));
                }
            }

            // And the exact surface for those who see it.
            let n = &mut self.nodes[id];
            let flow = n.run.map(|v| (v * 16.0).round().clamp(-127.0, 127.0) as i8);
            let flow = if rests || n.depth <= 0.0 { [0; 2] } else { flow };
            let turned = (0..2).any(|i| (flow[i] as i32 - n.sent.1[i] as i32).abs() > 1) || rests && flow != n.sent.1;
            let top = n.level();
            if !n.void && ((top - n.sent.0).abs() > 0.004 || turned || n.depth <= 0.0 && n.sent.0 > top) {
                n.sent = (top, flow);
                let s = Surface { x: n.x, z: n.z, bed: n.bed, top, flow };
                self.surfaces.set(s);
                self.out.surfaces.push(s);
            }
            (n.change, n.leaving, n.arriving, n.poured, n.lip, n.run) = (0.0, 0.0, 0.0, 0.0, f32::MIN, [0.0; 2]);
        }
    }

    fn tell(&mut self, s: Surface) {
        self.surfaces.set(s);
        self.out.surfaces.push(s);
    }

    /// Lets go of columns at rest that nothing beside them needs.
    fn tidy(&mut self) {
        let all: Vec<Id> = self.columns.values().flatten().copied().collect();
        for id in all {
            let n = &self.nodes[id as usize];
            let needed = n.links.iter().any(|l| {
                let l = &self.links[*l as usize];
                self.nodes[l.a as usize].awake || self.nodes[l.b as usize].awake
            });
            if !n.awake && !needed {
                self.drop_node(id);
            }
        }
    }

    /// Columns being worked out, for the debug overlay and tests.
    #[cfg(test)]
    pub fn moving(&self) -> usize {
        self.nodes.iter().filter(|n| n.awake).count()
    }
}

/// What the land gives a column of chunks: lake surfaces as they first were.
type Lakes = Vec<(IVec2, f32)>;

/// Lakes loaded, by column of chunks.
#[derive(Default)]
pub(crate) struct Shores(FxHashMap<IVec2, Lakes>);

impl Server {
    /// Lends the solver the world's surfaces while it works. It knows nothing
    /// of ice: that's water that stands still.
    pub(crate) fn with_water<R>(&mut self, f: impl FnOnce(&mut Waters, &ServerWorld) -> R) -> R {
        self.world.thawed = true;
        std::mem::swap(&mut self.world.water, &mut self.sim.water.surfaces);
        let r = f(&mut self.sim.water, &self.world);
        self.world.thawed = false;
        std::mem::swap(&mut self.world.water, &mut self.sim.water.surfaces);
        r
    }

    /// Water near blocks that others have changed.
    pub(crate) fn disturb_water(&mut self, edits: &[crate::sim::Edit]) {
        let mut columns: FxHashMap<(i32, i32), Vec<Swap>> = FxHashMap::default();
        for e in edits {
            let e = &crate::sim::Edit { pos: e.pos, old: e.old.thawed(), new: e.new.thawed() };
            // A door swinging in the dry is nothing to water.
            let same = e.old.holds_water() == e.new.holds_water() && !e.old.is_water() && !e.new.is_water();
            if !same {
                let list = columns.entry((e.pos.x, e.pos.z)).or_default();
                match list.iter_mut().find(|s| s.0 == e.pos.y) {
                    Some(s) => s.2 = e.new,
                    None => list.push((e.pos.y, e.old, e.new)),
                }
            }
            if e.old == SPRING {
                self.sim.water.springs.remove(&e.pos);
            }
            if e.new == SPRING {
                self.add_spring(e.pos);
            }
        }
        if !columns.is_empty() {
            let columns: Vec<_> = columns.into_iter().collect();
            self.with_water(|water, w| water.disturb(w, &columns));
        }
    }

    fn add_spring(&mut self, p: IVec3) {
        // One that somebody put there gives a brook's worth.
        let (rate, head, ease) = self.world.spring(p.x, p.z).filter(|s| (0.0..16.0).contains(&(s.1 - p.y as f32))).unwrap_or((2.0, p.y as f32 + 2.5, 1.0));
        self.sim.water.springs.insert(p, Spring { rate, head, ease });
    }

    /// Looks for water in chunks that have just been loaded.
    fn meet_water(&mut self) {
        let arrived = std::mem::take(&mut self.world.arrived);
        if arrived.is_empty() {
            return;
        }
        let columns: FxHashSet<IVec2> = arrived.iter().map(|(p, _)| IVec2::new(p.0.x, p.0.z)).collect();
        for (pos, _) in &arrived {
            let o = pos.origin();
            let Some(c) = self.world.chunks.get(pos).and_then(|c| c.ready()) else { continue };
            if c.blocks.palette().contains(&SPRING) {
                let found: Vec<IVec3> = (0..CHUNK_VOLUME).filter(|i| c.blocks.get(*i) == SPRING).map(|i| o + IVec3::from(local_xyz(i))).collect();
                found.into_iter().for_each(|p| self.add_spring(p));
            }
        }
        let wet: FxHashSet<ChunkPos> = arrived
            .iter()
            .filter(|(p, _)| p.origin().y >= UPPER_LAYER_Y)
            .filter(|(p, _)| self.world.chunks.get(p).and_then(|c| c.ready()).is_some_and(|c| c.blocks.palette().iter().any(|b| b.thawed().is_water())))
            .map(|(p, _)| *p)
            .collect();
        for c in wet.iter().map(|p| IVec2::new(p.0.x, p.0.z)) {
            self.sim.shores.0.entry(c).or_insert_with(|| self.world.lakes_in(c));
        }
        self.with_water(|water, w| {
            for c in &columns {
                water.load(w, *c);
            }
            for p in &wet {
                for (at, speed) in w.rivers_in(IVec2::new(p.0.x, p.0.z)) {
                    if ChunkPos::from_block(at) == *p {
                        water.start_river(w, at, speed);
                    }
                }
            }
            for (p, touched) in &arrived {
                if let Some(c) = w.chunks.get(p).and_then(|c| c.ready()).filter(|_| *touched) {
                    water.resume(w, &c.blocks, p.origin());
                }
            }
        });
    }

    pub(crate) fn tick_water(&mut self) {
        self.meet_water();
        if self.frozen_over() {
            return;
        }
        let rain = self.sim.sky.now.rain;
        let turn = (self.tick % 64) as i32;
        let shores = std::mem::take(&mut self.sim.shores);
        let changes = self.with_water(|water, w| {
            water.raining = rain > 0.1;
            if water.raining {
                for (at, top) in shores.0.values().flatten().filter(|(at, _)| (at.x + at.y * 9) & 63 == turn) {
                    let p = IVec3::new(at.x, top.floor() as i32, at.y);
                    if water.level_at(w, p).is_some_and(|l| l < top - 0.03) {
                        water.pour(w, p, RAIN_FILLS * rain * 64.0 * DT);
                    }
                }
            }
            water.tick(w)
        });
        self.sim.shores = shores;
        for (p, b) in &changes.washed {
            self.break_effect(*p, *b);
            self.drop_from(*p, *b, None);
            self.sim.edits.push(crate::sim::Edit { pos: *p, old: *b, new: AIR });
        }
        // Water changes nothing about light, heights or what holds things
        // up, so its blocks go in quietly.
        let mut bare = Vec::new();
        for (p, b) in &changes.blocks {
            if self.world.set_block(*p, *b).is_ok() {
                self.dirty_cells.insert(*p);
                if b.water_depth() < 0.5 && self.world.block(*p + IVec3::Y) == Some(LILY_PAD) {
                    bare.push(*p);
                }
            }
        }
        for c in &mut self.clients {
            let blocks: Vec<_> = changes.blocks.iter().filter(|(p, _)| c.sent.contains(&ChunkPos::from_block(*p))).copied().collect();
            if !blocks.is_empty() {
                c.send(ServerMsg::BlockUpdates(blocks));
            }
            let surfaces: Vec<_> = changes.surfaces.iter().filter(|s| c.sent_columns.contains_key(&water_column(s))).copied().collect();
            if !surfaces.is_empty() {
                c.send(ServerMsg::Water(surfaces));
            }
        }
        for p in bare {
            self.pop_unsupported(p, true);
        }
    }

    /// Lets go of water that isn't loaded any more.
    pub(crate) fn sweep_water(&mut self) {
        let loaded: FxHashSet<IVec2> = self.world.chunks.keys().map(|p| IVec2::new(p.0.x, p.0.z)).collect();
        self.with_water(|water, w| water.unload(w, |c| !loaded.contains(&c)));
        self.sim.shores.0.retain(|c, _| loaded.contains(c));
    }
}

/// The column of chunks a surface is sent with.
pub(crate) fn water_column(s: &Surface) -> ColumnPos {
    ChunkPos::from_block(IVec3::new(s.x, s.bed, s.z)).column()
}

/// Lets the water falling into a gap down by a tick.
fn fall(n: &mut Node) {
    let level = n.level();
    if n.poured > 1e-5 {
        let f = n.fall.get_or_insert(Fall { top: n.lip, front: n.lip.floor(), top_speed: 0.0, front_speed: 2.0, held: 0.0, starved: 0 });
        f.starved = 0;
        f.held += n.poured;
        // The lip follows the river; a gap that opened in it closes.
        f.top += (n.lip - f.top) * if n.lip > f.top + 1.0 { 1.0 } else { 0.2 };
        f.top_speed = 0.0;
    }
    let Some(f) = &mut n.fall else { return };
    f.front_speed = (f.front_speed + FALL_PULL * DT).min(FALL_TOP_SPEED);
    let lowest = if n.void { n.bed as f32 } else { level };
    f.front = (f.front - f.front_speed * DT).max(lowest);
    let landed = f.front <= lowest + 0.01;
    if landed {
        let lands = if f.held < 0.002 { f.held } else { f.held * 0.35 };
        f.held -= lands;
        if !n.void {
            n.depth = (n.depth + lands).min((n.ceil - n.bed) as f32);
        }
    }
    f.starved = f.starved.saturating_add(1);
    if f.starved > 6 {
        f.top_speed = (f.top_speed + FALL_PULL * DT).min(FALL_TOP_SPEED);
        f.top -= f.top_speed * DT;
        if f.top <= f.front.max(level) {
            if !n.void {
                n.depth = (n.depth + f.held).min((n.ceil - n.bed) as f32);
            }
            n.fall = None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oc_worldgen::Generator;

    /// A small world of explicit blocks over an endless floor below y = 0.
    #[derive(Default)]
    struct Pit {
        blocks: FxHashMap<IVec3, BlockId>,
        water: Waters,
        floor: bool,
    }

    impl BlockAccess for Pit {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(self.blocks.get(&p).copied().unwrap_or(if self.floor && p.y < 0 { STONE } else { AIR }))
        }
    }

    struct Blocks<'a>(&'a FxHashMap<IVec3, BlockId>, bool);

    impl BlockAccess for Blocks<'_> {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            Some(self.0.get(&p).copied().unwrap_or(if self.1 && p.y < 0 { STONE } else { AIR }))
        }
    }

    impl Pit {
        fn new() -> Self {
            Self { floor: true, ..Default::default() }
        }

        /// A basin with walls around `x0..=x1, z0..=z1`, `deep` blocks high.
        fn basin(&mut self, (x0, x1): (i32, i32), (z0, z1): (i32, i32), deep: i32, water: f32) {
            for z in z0 - 1..=z1 + 1 {
                for x in x0 - 1..=x1 + 1 {
                    let wall = x < x0 || x > x1 || z < z0 || z > z1;
                    for y in 0..deep {
                        let b = if wall { STONE } else { BlockId::water((water * 8.0) as i32 - y * 8) };
                        self.blocks.insert(IVec3::new(x, y, z), b);
                    }
                }
            }
        }

        fn set(&mut self, p: IVec3, b: BlockId) {
            let old = self.blocks.insert(p, b).unwrap_or(if p.y < 0 { STONE } else { AIR });
            self.water.disturb(&Blocks(&self.blocks, self.floor), &[((p.x, p.z), vec![(p.y, old, b)])]);
        }

        fn run(&mut self, ticks: usize) -> usize {
            let mut n = 0;
            for _ in 0..ticks {
                let c = self.water.tick(&Blocks(&self.blocks, self.floor));
                n += c.blocks.len();
                self.blocks.extend(c.blocks);
            }
            n
        }

        fn top(&self, x: i32, z: i32) -> f32 {
            let w = Blocks(&self.blocks, self.floor);
            (0..3).find_map(|y| self.water.level_at(&w, IVec3::new(x, y, z))).unwrap_or(-1.0)
        }

        /// All the water there is, moving or not.
        fn total(&self) -> f32 {
            let mut cells: FxHashMap<IVec2, f32> = Default::default();
            for (p, b) in &self.blocks {
                if *b != WATERFALL {
                    *cells.entry(IVec2::new(p.x, p.z)).or_default() += b.water_depth() as f32;
                }
            }
            for (c, l) in &self.water.columns {
                let n: f32 = l.iter().map(|i| &self.water.nodes[*i as usize]).map(|n| n.depth + n.fall.map_or(0.0, |f| f.held)).sum();
                cells.insert(*c, n);
            }
            cells.values().sum()
        }
    }

    #[test]
    fn a_lake_left_alone_is_no_work_at_all() {
        let mut p = Pit::new();
        p.basin((0, 9), (0, 9), 4, 2.875);
        assert_eq!((p.run(20), p.water.moving()), (0, 0));
        // Poked, it wakes, and goes back to sleep just as it was.
        p.set(IVec3::new(4, 3, 4), STONE);
        p.set(IVec3::new(4, 3, 4), AIR);
        p.run(200);
        assert_eq!(p.water.moving(), 0);
        assert!((p.top(8, 8) - 2.875).abs() < 0.02);
    }

    #[test]
    fn a_bucket_takes_from_all_around_and_gives_it_all_back() {
        let mut p = Pit::new();
        p.basin((0, 9), (0, 9), 4, 2.0);
        p.set(IVec3::new(12, 0, 4), STONE);
        // Blocks at rest only tell to the nearest eighth.
        let all = |p: &Pit| (0..10).flat_map(|x| (0..10).map(move |z| (x, z))).map(|(x, z)| p.top(x, z)).sum::<f32>();
        let before = all(&p);
        let at = IVec3::new(4, 1, 4);
        assert!(p.water.scoop(&Blocks(&p.blocks, true), at));
        p.run(1);
        assert!((all(&p) - before + BUCKET).abs() < 0.01, "{} of {before}", all(&p));
        assert!(p.top(4, 4) > 1.9, "no hole where it was dipped: {}", p.top(4, 4));
        p.run(300);
        assert!((p.top(0, 0) - 1.99).abs() < 0.01 && (p.top(4, 4) - 1.99).abs() < 0.01);
        // Back it goes, from above and into the thick of it.
        for y in [3, 0] {
            let before = all(&p);
            assert!(p.water.pour_bucket(&Blocks(&p.blocks, true), IVec3::new(4, y, 4)));
            p.run(200);
            assert!((all(&p) - before - BUCKET).abs() < 0.01, "from {y}: {} of {before}", all(&p));
        }
        p.run(1200);
        assert_eq!(p.water.moving(), 0);
        // A cupful isn't a bucketful, and a full tank has no room.
        let mut p = Pit::new();
        p.basin((0, 1), (0, 0), 2, 0.375);
        assert!(!p.water.scoop(&Blocks(&p.blocks, true), IVec3::ZERO));
        let mut p = Pit::new();
        p.basin((0, 0), (0, 0), 1, 0.5);
        p.set(IVec3::Y, STONE);
        assert!(!p.water.pour_bucket(&Blocks(&p.blocks, true), IVec3::ZERO));
    }

    #[test]
    fn a_bucket_emptied_over_the_edge_is_gone() {
        let mut p = Pit { floor: false, ..Default::default() };
        p.blocks.insert(IVec3::ZERO, STONE);
        assert!(p.water.pour_bucket(&Blocks(&p.blocks, false), IVec3::X));
        p.run(5);
        assert_eq!(p.blocks.get(&IVec3::X), Some(&WATERFALL));
        p.run(400);
        assert!(p.blocks.values().all(|b| !b.is_water()) && p.water.moving() == 0, "nothing hangs in the air");
    }

    #[test]
    fn a_breached_lake_drains_to_the_foot_of_the_gap_and_stays_level() {
        let mut p = Pit::new();
        p.basin((0, 11), (0, 11), 5, 3.875);
        let before = p.total();
        // A notch in the wall, down to y = 2, over a drop into a trough.
        p.basin((13, 40), (0, 11), 2, 0.0);
        (2..5).for_each(|y| (5..=6).for_each(|z| p.set(IVec3::new(12, y, z), AIR)));
        p.run(100);
        let level = |p: &Pit| (0..12).flat_map(|x| (0..12).map(move |z| (x, z))).map(|(x, z)| p.top(x, z)).fold((9.0f32, 0.0f32), |a, v| (a.0.min(v), a.1.max(v)));
        let (lo, hi) = level(&p);
        println!("after 5 s: {lo} to {hi}");
        assert!(hi < 3.85 && lo > 2.2, "it takes its time: {lo} to {hi}");
        assert!(hi - lo < 0.45, "one body: {lo} to {hi}");
        assert!((p.total() - before).abs() < before * 0.02, "{} of {before}", p.total());
        p.run(20 * 120);
        let (lo, hi) = level(&p);
        println!("after 2 min: {lo} to {hi}, {} moving", p.water.moving());
        assert!((1.98..2.2).contains(&lo) && hi - lo < 0.03, "{lo} to {hi}");
        assert!((p.total() - before).abs() < before * 0.03, "{} of {before}", p.total());
    }

    #[test]
    fn two_basins_joined_find_one_level() {
        let mut p = Pit::new();
        p.basin((0, 5), (0, 5), 5, 4.0);
        p.basin((7, 12), (0, 5), 5, 1.0);
        p.set(IVec3::new(6, 0, 3), AIR);
        p.set(IVec3::new(6, 1, 3), AIR);
        p.run(20 * 90);
        println!("{} and {}", p.top(0, 0), p.top(12, 5));
        assert!((p.top(0, 0) - p.top(12, 5)).abs() < 0.03 && (p.top(0, 0) - 2.5).abs() < 0.1);
        assert_eq!(p.water.moving(), 0);
    }

    #[test]
    fn a_spring_feeds_a_stream_that_falls_and_stops_with_it() {
        let mut p = Pit::new();
        p.floor = false;
        // A trough open at one end, high over nothing.
        for x in -1..=20 {
            for z in -1..=1 {
                p.blocks.insert(IVec3::new(x, 0, z), STONE);
                if z != 0 || x == -1 {
                    p.blocks.insert(IVec3::new(x, 1, z), STONE);
                    p.blocks.insert(IVec3::new(x, 2, z), STONE);
                }
            }
        }
        p.blocks.insert(IVec3::new(0, 0, 0), SPRING);
        p.water.springs.insert(IVec3::ZERO, Spring { rate: 0.8, head: 4.0, ease: 1.0 });
        p.run(20 * 40);
        let fall = |p: &Pit| (-120..3).filter(|y| p.blocks.get(&IVec3::new(21, *y, 0)) == Some(&WATERFALL)).count() as i32;
        assert!((fall_length(21, 0)..fall_length(21, 0) + 3).contains(&fall(&p)), "{} cells of {}", fall(&p), fall_length(21, 0));
        let wet = |p: &Pit| (0..=20).filter(|x| p.blocks.get(&IVec3::new(*x, 1, 0)).is_some_and(|b| b.is_water())).count();
        assert_eq!(wet(&p), 21);
        // Steady: nothing changes any more though it all runs.
        let n = p.run(200);
        assert!(n < 4 && p.water.moving() > 20, "{n} changes, {} moving", p.water.moving());
        // The spring is broken: the stream runs dry, and the fall's end drops.
        p.water.springs.clear();
        p.run(20 * 120);
        assert_eq!((wet(&p), fall(&p), p.water.moving()), (0, 0, 0));
    }

    #[test]
    fn a_dam_backs_water_up_until_it_spills() {
        let mut p = Pit::new();
        p.floor = false;
        for x in -1..=30 {
            for z in -3..=3 {
                p.blocks.insert(IVec3::new(x, 0, z), STONE);
                if z.abs() == 3 || x == -1 {
                    p.blocks.extend((1..6).map(|y| (IVec3::new(x, y, z), STONE)));
                }
            }
        }
        p.water.springs.insert(IVec3::new(1, 0, 0), Spring { rate: 4.0, head: 10.0, ease: 1.0 });
        p.run(20 * 90);
        let before = p.top(10, 0);
        for z in -2..=2 {
            p.set(IVec3::new(15, 1, z), STONE);
            p.set(IVec3::new(15, 2, z), STONE);
        }
        p.run(20 * 20);
        assert!(p.top(20, 0) < before - 0.1, "it runs low below the dam: {} of {before}", p.top(20, 0));
        p.run(20 * 40);
        println!("{before} -> {} behind, {} below", p.top(10, 0), p.top(20, 0));
        assert!(p.top(10, 0) > 3.0 && p.top(20, 0) > 1.1, "it backs up and goes over");
        // Taken away again, the river finds its old level.
        for z in -2..=2 {
            p.set(IVec3::new(15, 2, z), AIR);
            p.set(IVec3::new(15, 1, z), AIR);
        }
        for _ in 0..4 {
            p.run(20 * 30);
        }
        assert!((p.top(10, 0) - before).abs() < 0.05, "{} but was {before}", p.top(10, 0));
    }

    #[test]
    fn a_hole_under_a_lake_empties_it() {
        let mut p = Pit::new();
        p.floor = false;
        for x in -1..=6 {
            for z in -1..=6 {
                p.blocks.insert(IVec3::new(x, -1, z), STONE);
            }
        }
        p.basin((0, 5), (0, 5), 3, 1.875);
        p.set(IVec3::new(2, -1, 2), AIR);
        p.run(20 * 60);
        assert!(p.total() < 0.1 && p.water.moving() == 0, "{} left", p.total());
        assert!(p.blocks.values().all(|b| !b.is_water()));
    }

    /// Generated land, made as it's looked at, with changes on top.
    struct Land {
        g: Generator,
        chunks: std::cell::RefCell<FxHashMap<ChunkPos, BlockStorage>>,
        changed: FxHashMap<IVec3, BlockId>,
        middle: IVec2,
        reach: i32,
    }

    impl BlockAccess for Land {
        fn block(&self, p: IVec3) -> Option<BlockId> {
            let (c, i) = oc_core::split_block(p);
            if (c.0.x - self.middle.x).abs().max((c.0.z - self.middle.y).abs()) > self.reach {
                return None;
            }
            if let Some(b) = self.changed.get(&p) {
                return Some(*b);
            }
            Some(self.chunks.borrow_mut().entry(c).or_insert_with(|| self.g.generate(c)).get(i))
        }
    }

    #[test]
    fn rivers_run_as_they_were_made() {
        rivers_keep_running(oc_core::Terrain::Cells, 20, 0.12, &[7, 42]);
    }

    #[test]
    fn streams_on_torn_islands_run_as_they_were_made() {
        rivers_keep_running(oc_core::Terrain::Torn, 200, 0.16, &[1, 3, 5, 7, 42, 99, 1234, 2024]);
    }

    /// Springs are looked for so far from the middle of home, and the water may
    /// settle so far from where it was made, on average.
    fn rivers_keep_running(terrain: oc_core::Terrain, far: i32, off_by: f32, seeds: &[u64]) {
        for &seed in seeds {
            let g = Generator::around(seed, terrain, Default::default());
            let mut land = Land { g, chunks: Default::default(), changed: Default::default(), middle: IVec2::ZERO, reach: 7 };
            let mut water = Waters::default();
            let mut first: FxHashMap<IVec2, (i32, f32)> = Default::default();
            for cz in -7..=7 {
                for cx in -7..=7 {
                    for (p, v) in land.g.islands().rivers_in(IVec2::new(cx, cz)) {
                        water.start_river(&land, p, v);
                        // Not where the mill's wheel stands in it.
                        let Some(l) = water.level_at(&land, p) else { continue };
                        first.insert(IVec2::new(p.x, p.z), (p.y, l));
                    }
                }
            }
            // The pool's springs lie under water that isn't river.
            for (x, z) in (-far..far).flat_map(|z| (-far..far).map(move |x| (x, z))) {
                if let Some((rate, head, ease)) = land.g.islands().spring(x, z) {
                    let y = (700..1050).rev().find(|y| land.block(IVec3::new(x, *y, z)) == Some(SPRING));
                    water.springs.insert(IVec3::new(x, y.expect("a spring"), z), Spring { rate, head, ease });
                }
            }
            let t = std::time::Instant::now();
            let mut n = 0;
            for tick in 0..20 * 150 {
                let c = water.tick(&land);
                n += c.blocks.len();
                land.changed.extend(c.blocks);
                if tick % 600 == 599 {
                    let off: Vec<f32> = first.iter().map(|(c, (y, l))| water.level_at(&land, IVec3::new(c.x, *y, c.y)).map_or(9.0, |now| now - l)).collect();
                    let mean = off.iter().sum::<f32>() / off.len() as f32;
                    let (lo, hi) = off.iter().fold((9.0f32, -9.0f32), |a, v| (a.0.min(*v), a.1.max(*v)));
                    println!("seed {seed}, {} s: {mean:.3} ({lo:.3} to {hi:.3}), {} moving, {n} block changes, {:.2} ms a tick, springs {}", tick / 20 + 1, water.moving(), t.elapsed().as_secs_f64() * 1000.0 / (tick + 1) as f64, water.springs.len());
                    let changes = std::mem::take(&mut n);
                    assert!(mean.abs() < off_by && lo > -0.5 && hi < 0.6, "seed {seed}: off by {mean} ({lo} to {hi})");
                    if tick > 2900 {
                        assert!(changes < 600, "seed {seed}: still {changes} block changes in 30 s");
                    }
                }
            }
        }
    }
}
