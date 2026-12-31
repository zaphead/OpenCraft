//! Loose ground giving way: see [`oc_core::rubble`].
//!
//! Where every piece comes to rest is worked out as it lets go, and kept for
//! it until it gets there, so that pieces in the air pile up on each other.

use glam::IVec3;
use oc_core::rubble::{self, Heights, WHOLE, cell, crumbled, foot, heap};
use oc_core::world::BlockAccess;
use oc_core::blocks::SNOW;
use oc_core::{BlockId, season};
use oc_protocol::{Piece, ServerMsg};
use rustc_hash::FxHashSet;

use crate::{SIDES, Server, TICK_RATE};

/// Most pieces let go in a tick.
const MAX_PIECES: usize = 900;
/// Furthest one falls. What would drop off the island holds on instead.
const MAX_FALL: i32 = 240;

/// A piece on its way to where it's kept.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Flying {
    pub base: BlockId,
    pub lands: u64,
}

/// The pieces on their way to one cell, by quarter + 4 for the upper ones.
pub(crate) type Coming = [Option<Flying>; 8];

/// A cell while it breaks up.
struct Breaking {
    at: IVec3,
    left: Heights,
}

fn slot(h: IVec3) -> (IVec3, usize) {
    let (c, q) = cell(h);
    (c, q + (h.y & 1) as usize * 4)
}

fn scramble(p: IVec3, salt: u64) -> u32 {
    let h = (p.x as u64).wrapping_mul(0x9E37_79B9) ^ (p.y as u64).wrapping_mul(0x85EB_CA6B) ^ (p.z as u64).wrapping_mul(0xC2B2_AE35) ^ salt;
    ((h ^ h >> 15).wrapping_mul(0x2545_F491_4F6C_DD1D) >> 33) as u32
}

impl Server {
    /// Whether half a block's worth of ground is at `h`; `None` past what's
    /// loaded.
    fn filled(&self, h: IVec3, own: Option<&Breaking>) -> Option<bool> {
        let (c, q) = cell(h);
        let up = (h.y & 1) as u8;
        let there = match own {
            Some(o) if o.at == c => o.left[q] > up,
            _ => {
                let b = self.world.block(c)?;
                b.heap_heights().map_or(b.def().solid, |n| n[q] > up)
            }
        };
        Some(there || self.sim.pieces.get(&c).is_some_and(|p| p[q + up as usize * 4].is_some()) || self.sim.airborne.contains_key(&c))
    }

    /// Whether something that isn't loose itself is there to stand on. Past
    /// what's loaded, trust it.
    fn firm(&self, c: IVec3) -> bool {
        self.world.block(c).is_none_or(|b| b.def().solid && b.material().loose.is_none())
    }

    /// Whether a piece lies on firm ground, or on so few others that they
    /// stand by themselves. However far it drops beside that doesn't matter.
    fn founded(&self, h: IVec3, repose: i32) -> bool {
        (1..=repose).any(|k| self.firm(cell(h - IVec3::Y * k).0))
    }

    /// A side a piece at `h` would tumble down.
    fn tumbles(&self, h: IVec3, repose: i32, own: Option<&Breaking>) -> Option<IVec3> {
        let first = scramble(h, self.tick) as usize;
        (0..4).map(|i| SIDES[(first + i) % 4]).find(|d| (0..=repose).all(|k| self.filled(h + *d - IVec3::Y * k, own) == Some(false)))
    }

    /// The way from `h` to somewhere it can rest, or `None` if there's no
    /// such place.
    fn tumble(&self, h: IVec3, repose: i32, own: &Breaking) -> Option<Vec<IVec3>> {
        let mut path = vec![h];
        let mut at = h;
        for _ in 0..40 {
            let from = at;
            while !self.filled(at - IVec3::Y, Some(own))? {
                at -= IVec3::Y;
                if from.y - at.y > MAX_FALL {
                    return None;
                }
            }
            if at != from {
                // One hop from the last place it touched.
                if path.len() > 1 && from.y == path[path.len() - 2].y {
                    path.pop();
                }
                path.push(at);
            }
            match self.tumbles(at, repose, Some(own)) {
                Some(d) => {
                    at += d;
                    path.push(at);
                }
                None => break,
            }
        }
        Some(path)
    }

    /// Whether a whole block of loose ground can't stay as it is, looking
    /// only `towards` one side if that's all that changed.
    fn gives_way(&self, p: IVec3, b: BlockId, towards: Option<IVec3>) -> Option<bool> {
        let face = b.material().loose? as i32;
        let mut hollow = 0;
        for q in 0..4 {
            hollow += !self.filled(foot(p, q) - IVec3::Y, None)? as usize;
        }
        if hollow >= 2 {
            return Some(true);
        }
        if !self.clear(p + IVec3::Y)? && self.world.block(p + IVec3::Y)?.heap_heights().is_none() {
            return Some(false); // Held down by what's on it, unless that's loose too.
        }
        let wet = SIDES.iter().any(|d| {
            let q = p + *d;
            self.world.water_top(q) > q.y as f64
        });
        let face = if wet { (face - 1).max(1) } else { face };
        // A face is only as high as the loose ground in it: what's firm holds
        // up what's on it, however far down it goes itself.
        if (1..=face).any(|h| self.firm(p - IVec3::Y * h)) {
            return Some(false);
        }
        Some(SIDES.iter().filter(|d| towards.is_none_or(|t| t == **d)).any(|d| (0..=face).all(|h| self.clear(p + *d - IVec3::Y * h) == Some(true))))
    }

    /// Breaks up what can't stay at `p`, if anything.
    fn crumble(&mut self, p: IVec3, towards: Option<IVec3>, out: &mut Vec<Piece>) {
        let Some(b) = self.world.block(p) else { return };
        if b.material().loose.is_none() {
            return;
        }
        let heights = b.heap_heights();
        if heights.is_none() && self.gives_way(p, b, towards) != Some(true) {
            return;
        }
        let base = crumbled(b);
        let rests = base.repose();
        // Snow clings to where it lies, or one slip would take it off every
        // slope there is. Where it waits to slide, all of it goes.
        let year = self.sim.seasons.winter.as_ref().filter(|_| self.world.seasons && base == SNOW).map(|w| w.year);
        let waits = year.is_some_and(|y| season::waits_to_slide(p.x, p.z, y));
        let clings = year.is_some() && !waits;
        let repose = rests + clings as i32;
        let mut own = Breaking { at: p, left: heights.unwrap_or(WHOLE) };
        let before = out.len();
        for round in 0..8 {
            let gone = out.len();
            for i in 0..4 {
                let q = (scramble(p, round) as usize + i) % 4;
                let n = own.left[q] as i32;
                if n == 0 {
                    continue;
                }
                let low = foot(p, q);
                if self.filled(low - IVec3::Y, Some(&own)) == Some(false) {
                    // Nothing under it: all of this quarter goes, lowest first.
                    for up in 0..n {
                        let mut without = Breaking { at: p, left: own.left };
                        without.left[q] = 0;
                        let Some(path) = self.tumble(low + IVec3::Y * up, rests, &without) else { break };
                        own.left[q] -= 1;
                        self.let_go(b, base, path, out, before);
                    }
                    continue;
                }
                let h = low + IVec3::Y * (n - 1);
                if self.filled(h + IVec3::Y, Some(&own)) != Some(false) || !waits && self.founded(h, repose) || self.tumbles(h, repose, Some(&own)).is_none() {
                    continue;
                }
                own.left[q] -= 1;
                match self.tumble(h, rests, &own) {
                    Some(path) => self.let_go(b, base, path, out, before),
                    None => own.left[q] += 1,
                }
            }
            if out.len() == gone {
                break;
            }
        }
        if out.len() > before {
            self.set_blocks(&[(p, heap(base, own.left))]);
            self.pop_unsupported(p, true);
        }
    }

    fn let_go(&mut self, block: BlockId, base: BlockId, path: Vec<IVec3>, out: &mut Vec<Piece>, first: usize) {
        let rest = *path.last().unwrap();
        let ticks = (rubble::path_secs(&path) * TICK_RATE as f64).ceil() as u64;
        // One after another, a little unevenly.
        let mut delay = 2 + (out.len() - first) as u64 * 2 / 3 + scramble(path[0], self.tick) as u64 % 3;
        // Not before what it comes to rest on.
        let (under, s) = slot(rest - IVec3::Y);
        if let Some(f) = self.sim.pieces.get(&under).and_then(|p| p[s]) {
            delay = delay.max((f.lands + 1).saturating_sub(self.tick + ticks));
        }
        let (c, s) = slot(rest);
        self.sim.pieces.entry(c).or_default()[s] = Some(Flying { base, lands: self.tick + delay + ticks });
        out.push(Piece { block, delay: delay as u16, path });
    }

    /// Pieces get where they were going: those due, or all of them.
    pub(crate) fn land_pieces(&mut self, all: bool) {
        let tick = self.tick;
        let mut due: Vec<(IVec3, BlockId)> = Vec::new();
        self.sim.pieces.retain(|c, list| {
            for (i, f) in list.iter_mut().enumerate() {
                if let Some(x) = f.filter(|f| all || f.lands <= tick) {
                    due.push((foot(*c, i % 4) + IVec3::Y * (i as i32 / 4), x.base));
                    *f = None;
                }
            }
            list.iter().any(|f| f.is_some())
        });
        due.sort_unstable_by_key(|(h, _)| (h.y, h.x, h.z));
        for (h, base) in due {
            self.pile_up(h, base);
        }
    }

    fn pile_up(&mut self, mut h: IVec3, base: BlockId) {
        let filled = |s: &Self, h: IVec3| {
            let (c, q) = cell(h);
            s.world.block(c).map(|b| b.heap_heights().map_or(b.def().solid, |n| n[q] > (h.y & 1) as u8))
        };
        // Somebody may have built there, or dug the ground away.
        let top = h.y + 128;
        while filled(self, h) == Some(true) && h.y < top {
            h += IVec3::Y;
        }
        for _ in 0..MAX_FALL {
            if filled(self, h - IVec3::Y) != Some(false) {
                break;
            }
            h -= IVec3::Y;
        }
        let (c, q) = cell(h);
        let Some(old) = self.world.block(c) else { return };
        let (base, mut n) = match old.heap_heights() {
            Some(n) => (old.family(), n),
            None => (base, [0; 4]),
        };
        if old.heap_heights().is_none() {
            self.drop_from(c, old, None);
        }
        n[q] = (h.y & 1) as u8 + 1;
        self.lift_out(h);
        self.set_blocks(&[(c, heap(base, n))]);
    }

    /// Whoever stands where a piece comes down is struck, and pushed up on
    /// top of it.
    fn lift_out(&mut self, h: IVec3) {
        let lo = h.as_dvec3() * 0.5;
        for ci in 0..self.clients.len() {
            let c = &mut self.clients[ci];
            let b = c.state.aabb();
            let hit = b.min.cmplt(lo + 0.5).all() && b.max.cmpgt(lo).all();
            if c.state.is_spectator() || !hit {
                continue;
            }
            let mut up = c.state;
            up.pos.y = lo.y + 0.5;
            if up.pos.y - c.state.pos.y < 0.8 && !oc_core::physics::any_solid(&self.world, &up.aabb()) {
                c.state.pos = up.pos;
            }
            self.hurt(ci, 0.25, "was buried in a landslide");
        }
    }

    /// Lets undermined and overly steep ground go.
    pub(crate) fn tick_ground(&mut self) {
        self.tick_airborne();
        self.land_pieces(false);
        let mut seen: FxHashSet<(IVec3, Option<IVec3>)> = FxHashSet::default();
        let mut pieces = Vec::new();
        // Looking is cheap; it's the falling that has to be spread out.
        for _ in 0..20_000 {
            if pieces.len() >= MAX_PIECES {
                break;
            }
            let Some((p, towards)) = self.sim.loose.pop_front() else { break };
            if seen.insert((p, towards)) {
                self.crumble(p, towards, &mut pieces);
            }
        }
        if !pieces.is_empty() {
            self.broadcast(ServerMsg::Rubble(pieces));
        }
    }
}

/// How many pieces of `base` there are in a block.
#[cfg(test)]
pub(crate) fn pieces_in(b: BlockId, base: BlockId) -> u32 {
    match b.heap_heights() {
        Some(n) if b.family() == base => n.iter().map(|n| *n as u32).sum(),
        None if b == base => 8,
        _ => 0,
    }
}

