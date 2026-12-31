//! Under the islands: the great hall at the heart of each, the ways down to
//! it, and what grows and gathers in the dark.

use super::*;
use crate::caves::{Caves, Hole};

/// A great chamber under an island.
#[derive(Clone, Copy, Debug)]
pub(super) struct Hall {
    pub center: DVec3,
    /// Half its width, and its height above the floor.
    pub wide: f64,
    pub tall: f64,
    pub kind: Kind,
    /// Water, or ice, in the middle.
    pub pool: bool,
}

impl Hall {
    fn floor(&self) -> i32 {
        self.center.y.floor() as i32
    }
}

/// How far below the ground caves stop, by what's on it.
fn roof(g: &Ground, cliff: i32) -> i32 {
    // They open in hillsides, not underfoot in the grass.
    if g.water.is_some() || g.bank || g.ice { 10 } else if cliff < 3 { 6 } else { 0 }
}

impl Islands {
    /// Where an island's great hall is, if it has room for one.
    pub(super) fn find_hall(&self, isle: &Isle) -> Option<Hall> {
        if isle.radius < 75.0 || isle.kind == Kind::Cloud {
            return None;
        }
        (0..24u64).find_map(|i| {
            let h = splitmix64(isle.id ^ splitmix64(0x4A11 + i));
            let u = |k: u64| unit(splitmix64(h ^ splitmix64(k)));
            let at = isle.center + polar(u(1) * TAU, isle.radius * (0.12 + 0.36 * u(2)));
            let wide = (isle.radius * (0.15 + 0.06 * u(3))).min(40.0);
            let tall = wide * lerp(0.5, 0.95, u(4));
            let top = isle.base as f64 - 13.0;
            let floor = top - tall - isle.depth() * 0.12 * u(5);
            let zone = self.zone(isle, at);
            // Rock all round it: islands are ragged underneath.
            let n = (wide * 1.1 / 4.0).ceil() as i32;
            let fits = (-n..=n).flat_map(|z| (-n..=n).map(move |x| DVec2::new(x as f64, z as f64) * 4.0)).filter(|d| d.length() < wide * 1.15).all(|d| {
                self.ground_of(isle, 0, at + d).is_some_and(|g| (g.bottom as f64) < floor - 11.0 && g.edge > 9.0)
            });
            (fits && zone.kind != Kind::Cloud).then_some(Hall { center: DVec3::new(at.x, floor, at.y), wide, tall, kind: zone.kind, pool: zone.kind != Kind::Mesa && u(6) < 0.75 })
        })
    }

    /// Ways down from the surface, to the great hall if there is one.
    pub(super) fn mouths(&self, isle: &Isle) -> Vec<Vec<(DVec3, f64)>> {
        if isle.radius < 60.0 || isle.kind == Kind::Cloud {
            return Vec::new();
        }
        let mut out = Vec::new();
        // Torn islands have more of them, and some start down in a crack.
        let torn = isle.torn.is_some();
        let (tries, most) = if torn { (120, (isle.radius / 45.0) as usize) } else { (40, (isle.radius / 80.0) as usize) };
        for i in 0..tries {
            if out.len() > most {
                break;
            }
            let h = splitmix64(isle.id ^ splitmix64(0xCAFE + i));
            let start = isle.center + polar(unit(h) * TAU, isle.radius * (0.2 + 0.5 * unit(splitmix64(h))));
            let Some(ground) = self.ground_of(isle, 0, start).filter(|g| g.gaps == NO_GAPS) else { continue };
            if torn && i < tries / 2 && ground.top > isle.base - 14 {
                continue;
            }
            let mut p = DVec3::new(start.x, ground.top as f64 + 1.6, start.y);
            let mut heading = unit(splitmix64(h ^ 1)) * TAU;
            let bottom = isle.hall.map_or(p.y - isle.depth() * 0.6, |h| h.center.y + 2.6);
            let mut path = Vec::new();
            let mut there = isle.hall.is_none();
            for k in 0..150 {
                path.push((p, 2.1 + 0.8 * unit(splitmix64(h ^ (k as u64 / 4 + 9)))));
                heading += self.detail.noise2(k as f64 / 9.0, (h % 997) as f64) * 0.3;
                let mut down = 0.8;
                if let Some(hall) = isle.hall {
                    let to = hall.center - p;
                    let left = to.x.hypot(to.z) - hall.wide * 0.75;
                    if left < 1.0 && p.y < hall.center.y + hall.tall * 0.6 {
                        there = true;
                        break;
                    }
                    // Winds at first, then makes for it, as gently as it can.
                    let want = to.z.atan2(to.x);
                    let off = (want - heading + TAU * 1.5).rem_euclid(TAU) - TAU / 2.0;
                    heading += off * smoothstep(0.0, 24.0, k as f64) * 0.35;
                    down = ((p.y - bottom) / (left.max(1.0) / 1.5)).clamp(0.0, 0.9);
                } else if k > 34 + (h >> 9) as usize % 24 {
                    break;
                }
                p += DVec3::new(heading.cos() * 1.5, -down, heading.sin() * 1.5);
                if p.y < bottom - 1.0 {
                    there |= isle.hall.is_none();
                    break;
                }
            }
            // Not through a lake, off the edge, or into anyone's cellar.
            let fine = there && path.iter().step_by(4).all(|(p, _)| {
                [(0.0, 0.0), (7.0, 0.0), (-7.0, 0.0), (0.0, 7.0), (0.0, -7.0)].iter().all(|(dx, dz)| {
                    let at = DVec2::new(p.x + dx, p.z + dz);
                    let c = whole(at, 0);
                    self.ground_of(isle, 0, at).is_some_and(|g| {
                        let deep = g.top as f64 - p.y;
                        g.edge > 8.0 && (g.bottom as f64) < p.y - 6.0 && (deep > 16.0 || g.water.is_none() && !g.ice)
                    }) && !(isle.home && (self.near_ruin(c.x, c.z) || self.on_path(c.x, c.z)))
                })
            });
            if fine {
                out.push(path);
            }
        }
        out
    }

    /// Takes the caves out of a chunk's rock.
    pub(super) fn hollow_out(&self, blocks: &mut [BlockId], o: IVec3, col: &Column, caves: &Caves) {
        let mut kinds: Vec<Kind> = Vec::new();
        for g in col.ground.iter().flatten() {
            if !kinds.contains(&g.kind) {
                kinds.push(g.kind);
            }
        }
        let lattice = caves.lattice(o, &kinds);
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let Some(g) = col.at(lx, lz).filter(|g| col.isles[g.isle as usize].radius > 45.0 && g.top - g.bottom > 12) else { continue };
                let (x, z) = (o.x + lx, o.z + lz);
                let isle = &col.isles[g.isle as usize];
                // A pool's bed is no cliff to come out in.
                let holds = isle.torn.is_some() && self.dry(isle, middle(x, z), 2.0) < 0.9;
                let roof = if holds { 10 } else { roof(&g, col.cliff(lx, lz, g.top)) };
                let crack = (g.kind == Kind::Crystal).then(|| self.plates(middle(x, z), PLATE, 0x91A7E)).filter(|(a, b, ..)| (a ^ b) % 5 < 2).map(|p| p.2);
                let shaft = caves.shaft(g.kind, g.own, x, z, crack, o.y);
                // Cloud is thin, and never far from daylight.
                let sill = if g.kind == Kind::Cloud { 3 } else { 6 };
                for ly in (g.rock + sill + 1 - o.y).max(0)..(g.top + 1 - o.y).min(CHUNK_SIZE) {
                    let y = o.y + ly;
                    let i = local_index(lx, ly, lz);
                    let depth = g.surface(y) - y;
                    if blocks[i] == AIR || depth < roof {
                        continue;
                    }
                    match caves.hole(&lattice, &shaft, IVec3::new(lx, ly, lz), y, depth, o.y) {
                        Hole::Open => blocks[i] = AIR,
                        Hole::Lined(b) if depth > 4 => blocks[i] = b,
                        _ => {}
                    }
                }
            }
        }
        for kind in kinds {
            for h in caves.hollows(kind, o, o + CHUNK_SIZE - 1) {
                let r = h.r + if h.geode { 1.8 } else { 0.0 };
                self.each(blocks, o, col, h.from.min(h.to) - r, h.from.max(h.to) + r, |p, g, b| {
                    let depth = g.surface(p.y) - p.y;
                    if g.kind != kind || g.own < 0.5 || depth < roof(&g, 0) + 2 || p.y <= g.bottom + 6 {
                        return None;
                    }
                    let off = h.off(p.as_dvec3() + 0.5);
                    if off < h.r {
                        return Some(AIR);
                    }
                    // A geode's skin: pale rock, then crystal, some alight.
                    (off < r && b != AIR).then(|| {
                        let k = hash3(self.seed ^ 0x6E0, p.x, p.y, p.z);
                        let sky = (h.from.x as i64 ^ h.from.z as i64) & 1 == 0;
                        match k % 100 {
                            _ if off > h.r + 1.1 => MARBLE,
                            0..6 => if sky { AZURE_CRYSTAL } else { ROSE_CRYSTAL },
                            _ => if sky { SKY_QUARTZ } else { DAWN_QUARTZ },
                        }
                    })
                });
            }
        }
        for isle in &col.isles {
            if let Some(hall) = &isle.hall {
                self.open_hall(blocks, o, col, hall);
            }
            // Passages come in over the hall's floor, not through it.
            let floor = isle.hall.map_or(i32::MIN, |h| h.floor());
            for (c, r) in isle.mouths.iter().flatten() {
                self.each(blocks, o, col, *c - *r, *c + *r, |p, g, b| {
                    let beside_water = || isle.torn.is_some() && self.dry(isle, middle(p.x, p.z), 2.0) < 0.9;
                    let dry = g.top - p.y > 10 || g.water.is_none() && !g.bank && !g.ice && !beside_water();
                    (dry && p.y >= floor && !b.is_water() && (p.as_dvec3() + 0.5 - *c).length_squared() < r * r).then_some(AIR)
                });
            }
        }
    }

    /// Goes over a chunk's part of a box, where there's ground, putting in
    /// whatever `f` says.
    fn each(&self, blocks: &mut [BlockId], o: IVec3, col: &Column, lo: DVec3, hi: DVec3, f: impl Fn(IVec3, Ground, BlockId) -> Option<BlockId>) {
        let lo = lo.floor().as_ivec3().max(o);
        let hi = hi.floor().as_ivec3().min(o + CHUNK_SIZE - 1);
        for z in lo.z..=hi.z {
            for x in lo.x..=hi.x {
                let Some(g) = col.at(x - o.x, z - o.z) else { continue };
                for y in lo.y..=hi.y {
                    let i = local_index(x - o.x, y - o.y, z - o.z);
                    if let Some(b) = f(IVec3::new(x, y, z), g, blocks[i]) {
                        blocks[i] = b;
                    }
                }
            }
        }
    }

    /// A great hall: a vault over a level floor, with pillars left standing
    /// and a pool in the middle.
    fn open_hall(&self, blocks: &mut [BlockId], o: IVec3, col: &Column, hall: &Hall) {
        let (c, floor) = (hall.center, hall.floor());
        let reach = DVec3::new(hall.wide * 1.2, 0.0, hall.wide * 1.2);
        self.each(blocks, o, col, c - reach - DVec3::Y * 7.0, c + reach + DVec3::Y * (hall.tall * 1.15), |p, g, b| {
            let at = middle(p.x, p.z);
            let d = at.distance(DVec2::new(c.x, c.z)) / hall.wide + self.under.noise2(at.x / 24.0, at.y / 24.0) * 0.16;
            if d >= 1.0 || p.y <= g.bottom + 3 || g.surface(p.y) - p.y < 8 {
                return None;
            }
            // Deepest in the middle, shelving up to a shore.
            let wet = if hall.pool { smoothstep(0.62, 0.4, d) * 4.4 } else { 0.0 };
            let bed = floor - wet as i32;
            if p.y < floor {
                return Some(match hall.kind {
                    // The basin has to hold.
                    _ if p.y < bed => if b == AIR || p.y == bed - 1 && wet >= 1.0 { STONE } else { b },
                    Kind::Frostpeaks => ICE,
                    _ => WATER,
                });
            }
            let shelf = match hall.kind {
                // Ledges up the walls, or a plain vault.
                Kind::Amberwood | Kind::Mesa => ((d * 6.0).floor() / 6.0).powi(2),
                _ => d * d,
            };
            let roof = (1.0 - shelf).max(0.0).sqrt() * hall.tall * (1.0 + self.under.noise2(at.x / 11.0, at.y / 11.0) * 0.12);
            let up = (p.y - floor) as f64;
            // Pillars, waisted in the middle.
            let waist = (up / roof.max(1.0) - 0.5).abs() * 0.5;
            let pillar = d > 0.5 && self.under.noise2(at.x / 13.0 + 33.0, at.y / 13.0) > 0.62 - waist * 0.55;
            (up < roof && !pillar).then_some(AIR)
        });
    }

    /// What lies on the floors of caves and hangs from their roofs. Only what
    /// can be told from inside the chunk is dressed.
    pub(super) fn dress(&self, blocks: &mut [BlockId], o: IVec3, col: &Column, caves: &Caves) {
        for lz in 0..CHUNK_SIZE {
            for lx in 0..CHUNK_SIZE {
                let Some(g) = col.at(lx, lz).filter(|g| g.top - g.bottom > 12 && g.kind != Kind::Cloud) else { continue };
                let (x, z) = (o.x + lx, o.z + lz);
                let at = middle(x, z);
                let drift = |scale: f64, off: f64| caves.drift(at, scale, off + (o.y / 96) as f64 * 3.0);
                let (hi, lo) = ((g.top - 7 - o.y).min(CHUNK_SIZE - 2), (g.bottom - o.y).max(1));
                let mut ly = hi;
                while ly >= lo {
                    let i = |y: i32| local_index(lx, y, lz);
                    let y = o.y + ly;
                    let depth = g.surface(y) - y;
                    if blocks[i(ly)] != AIR || depth < 5 {
                        ly -= 1;
                        continue;
                    }
                    let k = hash3(self.seed ^ 0xD4E55, x, y, z);
                    let roll = unit(k);
                    let rock = |b: BlockId| b.is_opaque() && !b.is_water();
                    if rock(blocks[i(ly + 1)]) {
                        let mut room = 0;
                        while ly - room >= 0 && blocks[i(ly - room)] == AIR {
                            room += 1;
                        }
                        let bunch = smoothstep(0.1, 0.6, drift(9.0, 20.0));
                        let (what, chance, long) = match g.kind {
                            Kind::Wildwood => if drift(23.0, 5.0) > 0.35 { (HARDWOOD_LOG, 0.05, 40) } else { (VINE, 0.02 + 0.25 * bunch, 8) },
                            Kind::Frostpeaks => (ICE, 0.03 + 0.2 * bunch, 5),
                            Kind::Mesa => (strata(y), 0.015 + 0.06 * bunch, 3),
                            Kind::Crystal => (MARBLE, 0.02 + 0.08 * bunch, 3),
                            Kind::Toadstool => (GLOWCAP, 0.004 + 0.02 * bunch, 1),
                            _ => (STONE, 0.02 + 0.14 * bunch, 5),
                        };
                        if roll < chance && room > 2 {
                            // Roots go all the way down if they can.
                            let root = what == HARDWOOD_LOG;
                            let n = if root && room < 14 { room } else { (1 + (k >> 40) as i32 % long).min(if root { 9 } else { room - 2 }) };
                            for d in 0..n {
                                blocks[i(ly - d)] = what;
                            }
                        }
                    }
                    if rock(blocks[i(ly - 1)]) && blocks[i(ly)] == AIR {
                        self.lay(blocks, i(ly - 1), i(ly), g.kind, k, roll, drift);
                    }
                    ly -= 1;
                }
            }
        }
    }

    /// Lays a cave's floor, and what grows on it.
    #[allow(clippy::too_many_arguments)]
    fn lay(&self, blocks: &mut [BlockId], floor: usize, over: usize, kind: Kind, k: u64, roll: f64, drift: impl Fn(f64, f64) -> f64) {
        let under = blocks[floor];
        if !matches!(under, STONE | ICE | RED_ROCK | OCHRE_ROCK | MARBLE | DIRT | FLOATSTONE) {
            return;
        }
        let (wide, fine) = (drift(26.0, 60.0), drift(8.0, 80.0));
        let (ground, plant) = match kind {
            Kind::Meadow | Kind::Plains | Kind::Hills | Kind::Sands => (if wide > 0.3 { GRAVEL } else if wide < -0.45 { CLAY } else { under }, None),
            Kind::Wildwood => {
                let ground = if wide > 0.45 { GRASS } else if wide > -0.35 { MOSSY_STONE } else { under };
                let plant = match roll {
                    r if ground == GRASS && r < 0.35 => Some(FERN),
                    r if ground == MOSSY_STONE && fine > 0.45 && r < 0.18 => Some(GLOWSHROOM),
                    r if r > 0.985 => Some(TOADSTOOL),
                    _ => None,
                };
                (ground, plant)
            }
            // Leaves that blew in, and nobody swept out.
            Kind::Amberwood => {
                let ground = if wide > 0.22 { LEAF_LITTER } else if wide < -0.4 { GRAVEL } else { under };
                (ground, (ground == LEAF_LITTER && roll < 0.05).then_some(TOADSTOOL))
            }
            Kind::Mesa => {
                let ground = if wide > -0.35 { RED_SAND } else { under };
                (ground, (ground == RED_SAND && roll < 0.02).then_some(DRY_SHRUB))
            }
            Kind::Frostpeaks => (if wide > -0.1 { SNOW } else { under }, None),
            Kind::Toadstool => {
                let ground = if wide > -0.45 { SPORE_TURF } else { under };
                let plant = match roll {
                    r if r < 0.02 + 0.25 * smoothstep(0.2, 0.6, fine) => Some(GLOWSHROOM),
                    r if r > 0.95 => Some(TOADSTOOL),
                    _ => None,
                };
                (ground, plant)
            }
            Kind::Crystal => (if wide > 0.1 && under == STONE { MARBLE } else { under }, (roll < 0.01 + 0.16 * smoothstep(0.3, 0.65, fine)).then_some(PRISM_SHARD)),
            Kind::Cloud => (under, None),
        };
        blocks[floor] = ground;
        if let Some(p) = plant.filter(|_| k & 1 == 0 || kind != Kind::Mesa) {
            blocks[over] = p;
        }
    }
}
