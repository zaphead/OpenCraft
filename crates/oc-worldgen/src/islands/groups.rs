//! Where the torn islands are: in groups that came up together, each a few
//! big ones and many small, with open sky between one group and the next.
//!
//! Groups are of several sorts and any size, and lie on no grid. Places for
//! them are drawn by lot, many more than there's room for, the biggest sorts
//! first. One that's too near a luckier one, or one drawn before it, is
//! dropped. Whatever sky that leaves open is given to smaller ones.

use std::sync::OnceLock;

use oc_core::UPPER_LAYER_Y;

use super::*;
use crate::growth;

/// How far from its middle a group like home's reaches.
pub(super) const HOME_REACH: f64 = 860.0;
/// The widest any other is, before it grows with distance.
const WIDEST: f64 = 560.0;
/// The most sky one wants to itself all round.
const MOST_SKY: f64 = 900.0;
/// Side of the squares that remember which groups reach into them.
const TILE: f64 = 1024.0;
/// Islands keep at least so far above the top of the land below.
const CLEARANCE: i32 = 40;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Sort {
    /// One big island with everything else about it, like home.
    Family,
    /// Two about as big as each other.
    Twins,
    /// Many, and none of them big.
    Litter,
    /// One after another in a long curve.
    Chain,
    /// One or two, out on their own.
    Loner,
}

/// A round of the draw: the sorts in it, and the side of the cells that each
/// put one name in.
struct Round {
    sorts: &'static [Sort],
    cell: f64,
}

const ROUNDS: [Round; 7] = [
    Round { sorts: &[Sort::Family, Sort::Twins, Sort::Family, Sort::Chain], cell: 900.0 },
    Round { sorts: &[Sort::Family, Sort::Twins, Sort::Family, Sort::Litter], cell: 800.0 },
    Round { sorts: &[Sort::Family, Sort::Twins, Sort::Litter, Sort::Chain], cell: 700.0 },
    Round { sorts: &[Sort::Twins, Sort::Chain, Sort::Litter], cell: 600.0 },
    Round { sorts: &[Sort::Litter, Sort::Chain, Sort::Loner], cell: 500.0 },
    Round { sorts: &[Sort::Litter, Sort::Loner], cell: 420.0 },
    Round { sorts: &[Sort::Loner], cell: 420.0 },
];

/// The place of one group.
#[derive(Debug)]
pub(super) struct Seat {
    id: u64,
    pub at: DVec2,
    /// Nothing of it is further from there than this.
    pub reach: f64,
    /// About how much of that it fills.
    room: f64,
    /// How far off it likes others to be.
    sky: f64,
    sort: Sort,
    /// How many times bigger than at home it all is.
    size: f64,
    home: bool,
    /// Laid out when somebody first comes near.
    group: OnceLock<Group>,
}

impl Seat {
    fn crowds(&self, o: &Seat) -> bool {
        self.at.distance_squared(o.at) < (self.room + o.room + self.sky.max(o.sky)).powi(2)
    }
}

type Drawn = FxHashMap<(usize, IVec2), Option<Arc<Seat>>>;

#[derive(Default)]
pub(super) struct Seats {
    drawn: Mutex<Drawn>,
    tiles: Mutex<FxHashMap<IVec2, Arc<[Arc<Seat>]>>>,
    home: OnceLock<Arc<Seat>>,
}

fn cells_round(p: DVec2, far: f64, cell: f64) -> impl Iterator<Item = IVec2> {
    let (lo, hi) = (((p - far) / cell).floor().as_ivec2(), ((p + far) / cell).floor().as_ivec2());
    (lo.y..=hi.y).flat_map(move |z| (lo.x..=hi.x).map(move |x| IVec2::new(x, z)))
}

impl Islands {
    // -- which groups there are ----------------------------------------------------

    pub(super) fn home_seat(&self) -> &Arc<Seat> {
        self.seats.home.get_or_init(|| {
            let id = splitmix64(self.seed ^ 0x7042);
            Arc::new(Seat { id, at: DVec2::ZERO, reach: HOME_REACH, room: 560.0, sky: 330.0, sort: Sort::Family, size: 1.0, home: true, group: OnceLock::new() })
        })
    }

    /// The name one cell puts in the draw, and its luck.
    fn name(&self, round: usize, c: IVec2) -> (Seat, u64) {
        let id = hash2(self.seed ^ 0x5EA7 ^ (round as u64) << 40, c.x, c.y);
        let u = |k: u64| unit(splitmix64(id ^ splitmix64(k)));
        let Round { sorts, cell } = ROUNDS[round];
        let at = (c.as_dvec2() + DVec2::new(u(1), u(2))) * cell;
        let sort = sorts[(u(3) * sorts.len() as f64) as usize];
        let size = self.growth.at(at, growth::ISLANDS);
        let (least, most) = match sort {
            Sort::Family => (400.0, WIDEST),
            Sort::Twins => (360.0, 520.0),
            Sort::Litter => (190.0, 360.0),
            Sort::Chain => (320.0, 540.0),
            Sort::Loner => (125.0, 180.0),
        };
        let reach = lerp(least, most, u(4)) * size;
        let sky = if sort == Sort::Loner { 130.0 + 250.0 * u(5) } else { 240.0 + (MOST_SKY - 240.0) * u(5).powi(3) };
        (Seat { id, at, reach, room: reach * 0.92, sky: sky * size.sqrt(), sort, size, home: false, group: OnceLock::new() }, splitmix64(id ^ 0x10C4))
    }

    /// The group of one cell of a round, if it came through the draw.
    fn drawn(&self, round: usize, c: IVec2) -> Option<Arc<Seat>> {
        if let Some(s) = self.seats.drawn.lock().get(&(round, c)) {
            return s.clone();
        }
        let (me, luck) = self.name(round, c);
        let far = me.reach + (WIDEST + MOST_SKY / 1.5) * growth::ISLANDS;
        let beaten = || {
            cells_round(me.at, far, ROUNDS[round].cell).filter(|o| *o != c).any(|o| {
                let (other, its) = self.name(round, o);
                its > luck && me.crowds(&other)
            })
        };
        let taken = || (0..round).any(|r| cells_round(me.at, far, ROUNDS[r].cell).any(|o| self.drawn(r, o).is_some_and(|s| me.crowds(&s))));
        let out = !me.crowds(self.home_seat()) && !beaten() && !taken();
        let out = out.then(|| Arc::new(me));
        // Another thread may have been quicker.
        self.seats.drawn.lock().entry((round, c)).or_insert(out).clone()
    }

    /// The groups that may reach into a square.
    pub(super) fn seats_in(&self, lo: DVec2, hi: DVec2) -> Vec<Arc<Seat>> {
        let mut out: Vec<Arc<Seat>> = Vec::new();
        for c in cells_round((lo + hi) / 2.0, (hi - lo).max_element() / 2.0, TILE) {
            for s in self.seats_of(c).iter() {
                if s.at.distance(s.at.clamp(lo, hi)) < s.reach && !out.iter().any(|o| Arc::ptr_eq(o, s)) {
                    out.push(Arc::clone(s));
                }
            }
        }
        out
    }

    fn seats_of(&self, tile: IVec2) -> Arc<[Arc<Seat>]> {
        if let Some(t) = self.seats.tiles.lock().get(&tile) {
            return Arc::clone(t);
        }
        let (lo, hi) = (tile.as_dvec2() * TILE, (tile + 1).as_dvec2() * TILE);
        let far = HOME_REACH.max(WIDEST * growth::ISLANDS) + TILE / 2.0;
        let names = (0..ROUNDS.len()).flat_map(|r| cells_round((lo + hi) / 2.0, far, ROUNDS[r].cell).map(move |c| (r, c)));
        let all = names.filter_map(|(r, c)| self.drawn(r, c)).chain([Arc::clone(self.home_seat())]);
        let out: Arc<[Arc<Seat>]> = all.filter(|s| s.at.distance(s.at.clamp(lo, hi)) < s.reach).collect();
        let mut tiles = self.seats.tiles.lock();
        make_room(&mut tiles, 1024);
        tiles.insert(tile, Arc::clone(&out));
        out
    }

    /// The islands of a group, worked out only once however many ask.
    pub(super) fn group_of<'a>(&self, seat: &'a Seat) -> &'a Group {
        seat.group.get_or_init(|| {
            let mut g = self.lay_group(seat);
            g.isles.retain(|i| self.is_free(i.center, i.reach()));
            g.drafts.retain(|d| self.is_free(d.center, DRAFT_RADIUS + 1.0));
            g
        })
    }

    // -- how one is laid out -------------------------------------------------------

    /// How high the islands of a place float: in waves, down from home at
    /// first, and up again a long way out.
    fn afloat(&self, seat: &Seat) -> f64 {
        if seat.home {
            return ISLAND_Y as f64;
        }
        let d = seat.at.length();
        let wave = self.hills.fbm2(seat.at.x / 2300.0 + 90.0, seat.at.y / 2300.0, 2);
        let down = 30.0 + 90.0 * smoothstep(900.0, 3600.0, d);
        let up = 90.0 * (seat.size - 1.0);
        let y = ISLAND_Y as f64 - down + up + wave * lerp(45.0, 150.0, smoothstep(1500.0, 6000.0, d));
        // Nobody near home looks up at another.
        if d < 3200.0 { y.min(ISLAND_Y as f64 - 25.0) } else { y }
    }

    /// The widths of the islands of a group in the order they're put there, the
    /// great ones first, or nothing when that was all.
    fn width(sort: Sort, n: u64, u: impl Fn(u64) -> f64, home: bool) -> Option<f64> {
        let k = u(1);
        let small = || 5.0 + 13.0 * k * k;
        let many = if home { 71 } else { 0 };
        Some(match (sort, n) {
            (Sort::Family, 0) if home => HOME_RADIUS,
            (Sort::Family, 0) => 135.0 + 120.0 * k,
            (Sort::Family, 1) if home => 225.0 + 45.0 * k,
            (Sort::Family, 1) => 110.0 + 110.0 * k,
            (Sort::Family, 2) => 120.0 + 45.0 * k,
            (Sort::Family, 3) => 85.0 + 30.0 * k,
            (Sort::Family, 4..9) => 46.0 + 34.0 * k,
            (Sort::Family, 9..19) => 20.0 + 24.0 * k,
            (Sort::Family, _) if n < many.max(48) => small(),
            (Sort::Twins, 0 | 1) => 140.0 + 70.0 * k,
            (Sort::Twins, 2..6) => 30.0 + 40.0 * k,
            (Sort::Twins, 6..34) => small() + 4.0,
            (Sort::Litter, 0..4) => 45.0 + 35.0 * k,
            (Sort::Litter, 4..14) => 16.0 + 26.0 * k,
            (Sort::Litter, 14..38) => small(),
            (Sort::Chain, 0..12) => if n % 3 == 1 { 60.0 + 65.0 * k } else { 14.0 + 40.0 * k },
            (Sort::Chain, 12..34) => small(),
            (Sort::Loner, 0) => 18.0 + 95.0 * k * k,
            (Sort::Loner, 1..5) => 4.0 + 9.0 * k,
            _ => return None,
        })
    }

    /// Everything that came up together.
    fn lay_group(&self, seat: &Seat) -> Group {
        let (seed, home, sort) = (seat.id, seat.home, seat.sort);
        let afloat = self.afloat(seat);
        let luck = |k: u64| unit(splitmix64(seed ^ splitmix64(k ^ 0x9E0)));
        // In most the biggest is the highest, as at home. Not in all.
        let topped = home || luck(1) < 0.6;
        let mut isles: Vec<Isle> = Vec::new();
        let mut edges: Vec<Vec<DVec2>> = Vec::new();
        // A chain goes on and on in some direction, turning as it goes.
        let mut ahead = luck(2) * TAU;
        for n in 0..80u64 {
            for i in 0..50u64 {
                // Home counts from its second.
                let h = if home && n == 0 { seed } else { splitmix64(seed ^ splitmix64((n - home as u64) * 64 + i + 1)) };
                let u = |k: u64| unit(splitmix64(h ^ splitmix64(k)));
                let Some(wide) = Self::width(sort, n, u, home) else { break };
                // Crumbs hardly grow.
                let size = if wide > 19.0 { seat.size } else { 1.0 + (seat.size - 1.0) * 0.3 };
                let radius = wide * size;
                if n == 0 {
                    let start = if sort == Sort::Chain { polar(ahead + TAU / 2.0, seat.reach - radius * 1.1) } else { DVec2::ZERO };
                    let mut isle = self.torn_isle(h, seat.at + start, radius, size, home);
                    isle.base = afloat as i32;
                    edges.push(self.edge_of(&isle));
                    isles.push(isle);
                    break;
                }
                let great = if sort == Sort::Family { 3 + home as u64 } else { 2 };
                let chained = sort == Sort::Chain && n < 12;
                // The small ones lie off any of the others, the big off big.
                let near = if chained { isles.len() - 1 } else if n < great { 0 } else { (u(2) * isles.len() as f64) as usize };
                let from = &isles[near];
                let gap = match u(3) {
                    k if k < 0.7 => 7.0 + 18.0 * u(4),
                    k if k < 0.93 => 25.0 + 35.0 * u(4),
                    _ => 60.0 + 70.0 * u(4),
                } * size.sqrt();
                let angle = if chained { ahead + (u(5) - 0.5) * 1.5 } else { u(5) * TAU };
                let edge = self.torn_rim(from, from.torn.as_ref().unwrap(), angle);
                let mut isle = self.torn_isle(h, from.center + polar(angle, edge + gap + radius * 0.8), radius, size, false);
                // Its outline depends on where it is, so it takes a few tries
                // to put it where it's meant to be.
                for _ in 0..3 {
                    let back = self.torn_rim(&isle, isle.torn.as_ref().unwrap(), angle + TAU / 2.0);
                    isle.center = from.center + polar(angle, edge + gap + back);
                }
                isle.source = isle.center;
                if isle.center.distance(seat.at) + radius > seat.reach || !self.is_clear(&isle, &isles, &edges, 6.0) {
                    continue;
                }
                // Lower the bigger it is, so that the first looks over all of
                // it, and in waves with distance.
                let out = isle.center.distance(seat.at) / seat.reach;
                let wave = self.shape.noise2(isle.center.x / (270.0 * size), isle.center.y / (270.0 * size) + 800.0);
                let own = 9.0 + radius / size.sqrt() * 0.27 + out * 55.0 + wave * 30.0 * out.sqrt();
                let own = if topped { own } else { own * -0.6 };
                let beside = if wide < 20.0 { (isles[0].base - from.base) as f64 + (u(6) - 0.4) * 16.0 } else { own };
                let least = if topped { 7.0 + radius / size * 0.2 } else { -120.0 };
                isle.base = isles[0].base - beside.max(least) as i32;
                if chained {
                    ahead += (u(7) - 0.5) * 0.9;
                }
                edges.push(self.edge_of(&isle));
                isles.push(isle);
                break;
            }
        }
        // Clear of whatever stands on the land below.
        let low = isles.iter().map(|i| UPPER_LAYER_Y + CLEARANCE + i.depth() as i32 + (i.radius / i.size().sqrt() * 0.4) as i32 + 60 - i.base).max().unwrap_or(0);
        isles.iter_mut().for_each(|i| i.base += low.max(0));
        // Some are drier than others, and some hillier.
        let lean = if home { (0.0, 0.0) } else { (0.5 * luck(3).powi(3) - 0.05, 0.4 * (luck(4) - 0.5)) };
        for i in &mut isles {
            self.settle(i, lean);
        }
        let drafts = self.torn_drafts(&isles);
        for i in &mut isles {
            i.hall = self.find_hall(i);
            i.mouths = self.mouths(i);
            i.lodes = self.find_lodes(i);
        }
        Group { isles: isles.into_iter().map(Arc::new).collect(), drafts }
    }

    /// Points along an island's edge, a few blocks from each other.
    fn edge_of(&self, isle: &Isle) -> Vec<DVec2> {
        let torn = isle.torn.as_ref().expect("a torn island");
        let n = 24.0 + isle.radius * 1.8;
        (0..n as i32).map(|i| i as f64 * TAU / n).map(|a| isle.center + polar(a, self.torn_rim(isle, torn, a))).collect()
    }

    /// Whether an island has at least so much air between it and those
    /// already there, whose edges are given.
    fn is_clear(&self, isle: &Isle, others: &[Isle], edges: &[Vec<DVec2>], air: f64) -> bool {
        let near = |o: &Isle| isle.center.distance(o.center) < (isle.radius + o.radius) * 1.36 + air;
        if !others.iter().any(near) {
            return true;
        }
        let mine = self.edge_of(isle);
        let reach = isle.radius * 1.36 + air;
        others.iter().zip(edges).filter(|(o, _)| near(o)).all(|(o, edge)| {
            let torn = o.torn.as_ref().expect("a torn island");
            mine.iter().all(|p| self.shore(o, torn, *p) < 0.0)
                && edge.iter().filter(|p| p.distance(isle.center) < reach).all(|p| mine.iter().all(|q| p.distance_squared(*q) > air * air))
        })
    }

    /// Rising air beside the bigger islands, to get up to the highest of them.
    fn torn_drafts(&self, isles: &[Isle]) -> Vec<Updraft> {
        let Some(home) = isles.iter().filter(|i| i.great).max_by_key(|i| i.base) else { return Vec::new() };
        let rim = |i: &Isle, a: f64| self.torn_rim(i, i.torn.as_ref().unwrap(), a);
        let mut out: Vec<Updraft> = Vec::new();
        for isle in isles.iter().filter(|i| i.great && home.base - i.base > 16) {
            let to = home.center - isle.center;
            let ahead = to.y.atan2(to.x);
            let spot = (0..20).find_map(|i| {
                let a = ahead + 0.12 * ((i + 1) / 2) as f64 * if i % 2 == 0 { 1.0 } else { -1.0 };
                let c = isle.center + polar(a, rim(isle, a) + DRAFT_RADIUS + 5.0);
                let clear = isles.iter().all(|o| c.distance(o.center) > o.radius * 1.36 + DRAFT_RADIUS || self.shore(o, o.torn.as_ref().unwrap(), c) < -DRAFT_RADIUS - 2.0);
                let dry = isle.rivers.is_empty() || isle.river_point(0, isle.rivers[0].lip).distance(c) > 24.0;
                (clear && dry && out.iter().all(|d| d.center.distance(c) > 40.0)).then_some(c)
            });
            let Some(center) = spot else { continue };
            let back = center - home.center;
            let away = (back.length() - rim(home, back.y.atan2(back.x))).max(0.0);
            if away < DRAFT_ACROSS {
                out.push(Updraft { center, to: home.center, low: isle.base - 50, high: home.base + 45 + (away * DRAFT_RISE) as i32 });
            }
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Generator;

    fn torn(seed: u64) -> Generator {
        Generator::around(seed, Terrain::Torn, FxHashSet::default())
    }

    /// The groups within some way of home.
    fn seats(w: &Islands, far: f64) -> Vec<Arc<Seat>> {
        w.seats_in(DVec2::splat(-far), DVec2::splat(far)).into_iter().filter(|s| s.at.length() < far).collect()
    }

    #[test]
    fn groups_keep_apart_and_leave_uneven_gaps() {
        for seed in [1, 7, 42, 99] {
            let g = torn(seed);
            let w = g.islands();
            let near = seats(w, 5000.0);
            // From rim to rim, as their islands lie.
            let laid: Vec<(&Seat, &Group)> = std::thread::scope(|scope| {
                let jobs: Vec<_> = near.chunks(near.len() / 6 + 1).map(|some| scope.spawn(move || some.iter().map(|s| (&**s, w.group_of(s))).collect::<Vec<_>>())).collect();
                jobs.into_iter().flat_map(|j| j.join().unwrap()).collect()
            });
            let apart = |a: &Group, b: &Group| {
                let two = a.isles.iter().flat_map(|i| b.isles.iter().map(move |j| i.center.distance(j.center) - i.radius - j.radius));
                two.fold(f64::MAX, f64::min)
            };
            let mut gaps: Vec<f64> = Vec::new();
            for (s, g) in laid.iter().filter(|(s, _)| s.at.length() < 3500.0) {
                assert!(!g.isles.is_empty() && g.isles.iter().all(|i| i.center.distance(s.at) + i.radius <= s.reach + 1.0), "seed {seed}: {:?} at {}", s.sort, s.at);
                let next = laid.iter().filter(|(o, _)| o.id != s.id).map(|(_, o)| apart(g, o)).fold(f64::MAX, f64::min);
                assert!(next > 60.0, "seed {seed}: two groups {next:.0} apart");
                if s.sort != Sort::Loner {
                    gaps.push(next);
                }
            }
            gaps.sort_by(f64::total_cmp);
            let sorts = |s: Sort| laid.iter().filter(|(o, _)| o.sort == s).count();
            println!("seed {seed}: {} groups within 5000 ({} loners), gaps to the nearest {:?}", laid.len(), sorts(Sort::Loner), gaps.iter().map(|g| *g as i32).collect::<Vec<_>>());
            assert!(gaps[gaps.len() - 1] > gaps[0] * 1.6, "seed {seed}: all about as far apart");
        }
    }

    #[test]
    fn islands_grow_with_distance_and_home_looks_over_those_near_it() {
        for seed in [7, 42] {
            let g = torn(seed);
            let w = g.islands();
            let widest = |ring: std::ops::Range<f64>| {
                let of: Vec<_> = seats(w, ring.end).into_iter().filter(|s| ring.contains(&s.at.length()) && s.sort == Sort::Family).take(4).collect();
                let all: Vec<f64> = of.iter().map(|s| w.group_of(s).isles.iter().map(|i| i.radius).fold(0.0, f64::max)).collect();
                all.iter().sum::<f64>() / all.len().max(1) as f64
            };
            let far = widest(8600.0..14000.0);
            println!("seed {seed}: the widest of a family is {far:.0} far out");
            assert!(far > HOME_RADIUS * 2.0, "seed {seed}: only {far:.0} far out");
            let home = w.home().unwrap();
            for s in seats(w, 2600.0).iter().filter(|s| !s.home) {
                assert!(w.group_of(s).isles.iter().filter(|i| i.great).all(|i| i.base < home.base + 40), "seed {seed}: a group towers over home");
            }
        }
    }
}
