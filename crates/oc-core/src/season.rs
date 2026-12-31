//! The year: a week each of spring, summer and fall, and four days of winter.
//!
//! Everything here follows from the time and the world's seed alone, so land
//! nobody has seen for a year looks just as it should when they come back.
//! Blocks take on the look of the season (`dressed`), and are saved without it
//! (`undressed`).

use glam::IVec3;

use crate::BlockId;
use crate::block::LEAF_KINDS;
use crate::blocks::*;

pub const DAY: u64 = 24_000;
/// Days in a year, and where each season begins.
pub const YEAR: u64 = 25;
const BEGINS: [u64; 4] = [0, 7, 14, 21];
/// Snow is counted in years that begin with fall, so that no winter is cut in
/// two, and in quarters of a day.
const QUARTERS: usize = YEAR as usize * 4;
const WINTER: usize = 7 * 4;
const SPRING: usize = 11 * 4;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Season {
    Spring,
    Summer,
    Fall,
    Winter,
}

impl Season {
    pub const ALL: [Season; 4] = [Season::Spring, Season::Summer, Season::Fall, Season::Winter];

    pub fn name(self) -> &'static str {
        ["Spring", "Summer", "Fall", "Winter"][self as usize]
    }

    pub fn days(self) -> u64 {
        [7, 7, 7, 4][self as usize]
    }

    pub fn begins(self) -> u64 {
        BEGINS[self as usize]
    }
}

/// The season, and which day of it this is, from 1.
pub fn season(ticks: u64) -> (Season, u64) {
    let day = ticks / DAY % YEAR;
    let s = Season::ALL.into_iter().rev().find(|s| day >= s.begins()).expect("spring begins the year");
    (s, day - s.begins() + 1)
}

/// How far into the year it is, in days.
pub fn day_of_year(ticks: f64) -> f64 {
    (ticks / DAY as f64).rem_euclid(YEAR as f64)
}

fn smooth(k: f64) -> f64 {
    let k = k.clamp(0.0, 1.0);
    k * k * (3.0 - 2.0 * k)
}

/// Looks up a value between points of the year.
fn over_the_year<const N: usize, const M: usize>(points: &[(f64, [f64; N]); M], day: f64) -> [f64; N] {
    let i = points.iter().rposition(|p| p.0 <= day).unwrap_or(0).min(M - 2);
    let (a, b) = (&points[i], &points[i + 1]);
    let k = smooth((day - a.0) / (b.0 - a.0));
    std::array::from_fn(|c| a.1[c] + (b.1[c] - a.1[c]) * k)
}

/// The share of a day that the sun is up.
pub fn daylight(day: f64) -> f64 {
    const SHARE: [(f64, [f64; 1]); 5] = [(0.0, [0.48]), (10.0, [0.66]), (17.0, [0.52]), (22.5, [0.34]), (25.0, [0.48])];
    over_the_year(&SHARE, day.floor())[0]
}

/// Where the sun is: 0 at sunrise, a quarter at noon, half at sunset. A day
/// always begins with sunrise.
pub fn sun(ticks: f64) -> f64 {
    let (part, light) = ((ticks / DAY as f64).fract(), daylight(day_of_year(ticks)));
    if part < light { part / light * 0.5 } else { 0.5 + (part - light) / (1.0 - light) * 0.5 }
}

/// Ticks into the day `ticks` is in at which the sun is there.
pub fn when(ticks: u64, sun: f64) -> u64 {
    let light = daylight(day_of_year(ticks as f64));
    let part = if sun < 0.5 { sun * 2.0 * light } else { light + (sun - 0.5) * 2.0 * (1.0 - light) };
    (part * DAY as f64).round() as u64
}

/// What grass is tinted by.
pub fn grass(day: f64) -> [f32; 3] {
    const TINT: [(f64, [f64; 3]); 9] = [
        (0.0, [1.42, 1.02, 0.86]),
        (2.5, [1.02, 1.08, 0.84]),
        (6.0, [1.0, 1.07, 0.9]),
        (9.0, [1.0, 1.0, 1.0]),
        (13.0, [1.05, 1.0, 0.95]),
        (16.5, [1.34, 1.0, 0.74]),
        (19.5, [1.5, 0.98, 0.76]),
        (22.0, [1.46, 1.02, 0.9]),
        (25.0, [1.42, 1.02, 0.86]),
    ];
    over_the_year(&TINT, day).map(|v| v as f32)
}

// --- chance ---------------------------------------------------------------------

fn hash(x: i32, y: i32, z: i32, salt: u64) -> f32 {
    let h = (x as u64).wrapping_mul(0x9E37_79B9_7F4A_7C15) ^ (y as u64).wrapping_mul(0xC2B2_AE3D_27D4_EB4F) ^ (z as u64).wrapping_mul(0x1656_67B1_9E37_79F9) ^ salt.wrapping_mul(0xD6E8_FEB8_6659_FD93);
    let h = (h ^ (h >> 32)).wrapping_mul(0xD6E8_FEB8_6659_FD93);
    let h = (h ^ (h >> 32)).wrapping_mul(0xD6E8_FEB8_6659_FD93);
    ((h ^ (h >> 32)) >> 40) as f32 / (1u64 << 24) as f32
}

/// Something that changes over about `size` blocks, 0 to 1.
fn drift(x: i32, z: i32, size: i32, salt: u64) -> f32 {
    let (cx, cz) = (x.div_euclid(size), z.div_euclid(size));
    let k = |v: i32| smooth(v.rem_euclid(size) as f64 / size as f64) as f32;
    let (kx, kz) = (k(x), k(z));
    let at = |dx, dz| hash(cx + dx, 0, cz + dz, salt);
    let row = |dz| at(0, dz) + (at(1, dz) - at(0, dz)) * kx;
    row(0) + (row(1) - row(0)) * kz
}

// --- leaves ----------------------------------------------------------------------

/// How the leaves of a tree look.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Look {
    Own,
    Green,
    /// Amber, scarlet or golden.
    Turned(usize),
    Bare,
}

/// `kind`: which of [`LEAF_KINDS`].
fn look(kind: usize, p: IVec3, day: f64) -> Look {
    let day = day as f32;
    // A tree goes much at once, and its leaves one by one.
    let tree = drift(p.x, p.z, 13, 1);
    let own = hash(p.x, p.y, p.z, 2);
    if day < 12.0 {
        if day < 0.3 + tree * 1.1 + own * 0.9 {
            return Look::Bare;
        }
        return match LEAF_KINDS[kind] {
            BLOSSOM_LEAVES if day < 5.2 + tree * 1.6 + own * 1.2 => Look::Own,
            FRUIT_LEAVES if day < 8.0 + own * 3.0 => Look::Green,
            LEAVES | HARDWOOD_LEAVES | FRUIT_LEAVES => Look::Own,
            _ => Look::Green,
        };
    }
    let late = [0.3, 0.9, 0.0, 0.2, 0.4, 0.5, 0.1][kind];
    let turns = 14.2 + late + tree * 1.7 + own * 0.8;
    if day < turns {
        return if matches!(LEAF_KINDS[kind], LEAVES | HARDWOOD_LEAVES | FRUIT_LEAVES) { Look::Own } else { Look::Green };
    }
    if day > turns + 1.5 + hash(p.x, p.y, p.z, 3) * 1.8 {
        return Look::Bare;
    }
    // Trees near each other turn much the same colour, but not every leaf.
    let which = drift(p.x, p.z, 17, 4) + (hash(p.x, p.y, p.z, 5) - 0.5) * 0.3;
    let (few, most) = ([(2, 0), (0, 1), (2, 2), (1, 0), (0, 0), (1, 1), (2, 2)][kind], which > 0.46);
    Look::Turned(if most { few.1 } else { few.0 })
}

/// How a block looks on this day of the year. Leaves only; snow and ice need
/// to know what's over them.
pub fn dressed(b: BlockId, p: IVec3, day: f64) -> BlockId {
    let Some(kind) = b.leaf_kind() else { return b };
    match look(kind, p, day) {
        Look::Own => LEAF_KINDS[kind],
        Look::Green => BlockId(GREEN_LEAVES.0 + kind as u16),
        Look::Turned(c) => BlockId(TURNED_LEAVES.0 + (kind * 3 + c) as u16),
        Look::Bare => BlockId(BARE_LEAVES.0 + kind as u16),
    }
}

/// The same block out of season, as it's saved: all but snow on the ground.
pub fn undressed(b: BlockId) -> BlockId {
    match b.leaf_kind() {
        Some(kind) => LEAF_KINDS[kind],
        None if b == SNOWY_NEEDLES => NEEDLES,
        None => b.thawed(),
    }
}

/// Whether any leaves change between two days of a year.
pub fn leaves_change(from: f64, to: f64) -> bool {
    let busy = |lo: f64, hi: f64| from < hi && to > lo;
    to < from || to - from > 5.0 || busy(0.2, 11.2) || busy(14.1, 21.5)
}

/// Changes whenever land looks different enough to be seen from far off.
pub fn look_from_afar(ticks: u64) -> u64 {
    let (year, day) = (ticks / DAY / YEAR, day_of_year(ticks as f64));
    let step = |from: f64, to: f64, wide: f64| ((day.clamp(from, to) - from) / wide) as u64;
    // Leaves come out, blossoms go, snow melts; then they turn and fall, and
    // it snows. In between it stays as it is.
    year * 1000 + step(0.0, 11.0, 0.7) * 30 + step(14.2, 25.0, 0.5)
}

// --- cold ------------------------------------------------------------------------

/// Water freezes here, in degrees Fahrenheit.
pub const FREEZING: f32 = 32.0;
/// How much warmer it is for snow the sun shines on.
const SUNSHINE: f32 = 10.0;
/// Eighths of a block of snow that melt in a quarter of a day, for every
/// degree over freezing.
const MELTS: f32 = 0.12;

/// How warm it is outdoors, in degrees Fahrenheit. It goes by the season, with
/// milder and colder days, and by the hour. It never snows while it's warm.
pub fn temperature(seed: u64, ticks: f64) -> f32 {
    const MEAN: [(f64, [f64; 1]); 10] = [
        (0.0, [35.0]),
        (2.0, [42.0]),
        (5.0, [56.0]),
        (8.0, [69.0]),
        (11.0, [79.0]),
        (14.0, [70.0]),
        (18.0, [52.0]),
        (21.0, [33.0]),
        (23.0, [23.0]),
        (25.0, [35.0]),
    ];
    let days = ticks / DAY as f64;
    let n = days.floor();
    let own = |n: f64| hash(n as i32, 3, 0, seed ^ 21) - 0.5;
    let spell = own(n) + (own(n + 1.0) - own(n)) * smooth(days - n) as f32;
    // Warmest after noon, and coldest before sunrise.
    let hour = ((sun(ticks) - 0.32) * std::f64::consts::TAU).cos() as f32;
    let t = over_the_year(&MEAN, day_of_year(ticks))[0] as f32 + spell * 22.0 + hour * 7.0;
    let (year, q) = quarter(ticks);
    let (i, part) = (q as usize, q.fract());
    let snow = |q: usize| ((26..SPRING).contains(&q) && spell_of(seed, year, q) == Spell::Snow) as i32 as f32;
    // It turns cold before the snow comes, and warms up after it's gone.
    let before = snow(i + 1) * smooth((part - 0.5) / 0.3) as f32;
    let after = snow(i.max(1) - 1) * (1.0 - smooth(part / 0.3)) as f32;
    let snow = snow(i).max(before).max(after);
    t + (t.min(FREEZING - 1.0) - t) * snow
}

/// Whether what falls from the sky is snow.
pub fn snows(seed: u64, ticks: f64) -> bool {
    temperature(seed, ticks) < FREEZING + 2.0
}

/// Water has stopped running. It takes a while longer to be all ice.
pub fn still(day: f64) -> bool {
    !(1.05..21.1).contains(&day)
}

/// Too cold for anything to grow out in the open.
pub fn cold(day: f64) -> bool {
    !(0.5..21.3).contains(&day)
}

/// Whether water in this column is ice. Edges and stretches freeze first.
pub fn frozen(x: i32, z: i32, day: f64) -> bool {
    let k = (drift(x, z, 11, 6) * 0.75 + hash(x, 0, z, 7) * 0.25) as f64;
    !(1.0 - k * 0.7..21.15 + k * 0.7).contains(&day)
}

// --- the weather of a winter --------------------------------------------------------

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Spell {
    Snow,
    Grey,
    Sun,
}

/// Snow, wind and cloud, each 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct WinterSky {
    pub snow: f32,
    pub wind: f32,
    pub cloud: f32,
}

/// The most eighths of snow that come to lie anywhere by themselves.
pub const DEEPEST: i32 = 24;

/// The snow of one winter, from the start of the fall before.
#[derive(Clone, Debug)]
pub struct Winter {
    /// Which year it's in, counted like that.
    pub year: u64,
    sky: [WinterSky; QUARTERS + 1],
    /// Eighths of a block by each quarter of a day: all that has fallen, and
    /// all that would have melted in the sun and in the shade.
    fell: [f32; QUARTERS + 1],
    melts: [[f32; QUARTERS + 1]; 2],
    /// What lies there undisturbed, likewise.
    lies: [[f32; QUARTERS + 1]; 2],
}

/// Which year that begins with fall this is in, and how many quarters of a
/// day into it.
fn quarter(ticks: f64) -> (u64, f64) {
    let days = ticks / DAY as f64 + (YEAR - Season::Fall.begins()) as f64;
    ((days / YEAR as f64) as u64, days.rem_euclid(YEAR as f64) * 4.0)
}

/// What the sky does in a quarter of a day.
fn spell_of(seed: u64, year: u64, q: usize) -> Spell {
    match q {
        // It announces itself at the end of the fall.
        26 | 30 => Spell::Snow,
        27..=29 => Spell::Grey,
        31..SPRING => match hash(year as i32, q as i32, 0, seed ^ 11) {
            // The sun can only come out by day.
            r if r < 0.24 && q % 4 < 2 => Spell::Sun,
            r if r < 0.42 => Spell::Grey,
            _ => Spell::Snow,
        },
        _ => Spell::Sun,
    }
}

impl Winter {
    pub fn at(seed: u64, ticks: u64) -> Self {
        Self::of(seed, quarter(ticks as f64).0)
    }

    fn of(seed: u64, year: u64) -> Self {
        let roll = |q: usize, salt: u64| hash(year as i32, q as i32, 0, seed ^ salt);
        let spell = |q: usize| spell_of(seed, year, q);
        let mut raw = [0.0; QUARTERS];
        for (q, r) in raw.iter_mut().enumerate().take(SPRING).skip(WINTER) {
            *r = if spell(q) == Spell::Snow { 0.6 + roll(q, 12) } else { 0.0 };
        }
        // About two blocks altogether, and more in a hard winter.
        let all = if roll(0, 15) < 0.33 { 17.0 + 3.0 * roll(0, 13) } else { 13.0 + 5.0 * roll(0, 13) };
        let scale = all / raw.iter().sum::<f32>().max(1.0);
        raw.iter_mut().for_each(|r| *r *= scale);
        raw[26] = 1.6;
        let mut w = Self {
            year,
            sky: [WinterSky::default(); QUARTERS + 1],
            fell: [0.0; QUARTERS + 1],
            melts: [[0.0; QUARTERS + 1]; 2],
            lies: [[0.0; QUARTERS + 1]; 2],
        };
        for q in 0..QUARTERS {
            let s = spell(q);
            if (26..SPRING).contains(&q) {
                w.sky[q] = match s {
                    Spell::Snow => WinterSky { snow: (raw[q] / 2.2).clamp(0.35, 1.0), wind: 0.15 + 0.85 * roll(q, 14).powi(3), cloud: 1.0 },
                    Spell::Grey => WinterSky { snow: 0.0, wind: 0.1, cloud: 0.85 },
                    Spell::Sun => WinterSky { snow: 0.0, wind: 0.05, cloud: 0.1 },
                };
            }
            // Snow melts by how warm it is, wherever it lies, and where the sun
            // gets to it as if it were warmer.
            const LOOKS: usize = 8;
            let from = (year * YEAR * 4 + q as u64) as f64 - ((YEAR - Season::Fall.begins()) * 4) as f64;
            let mut melts = [0.0f32; 2];
            for i in 0..LOOKS {
                let t = (from + (i as f64 + 0.5) / LOOKS as f64) * DAY as f64 / 4.0;
                let warm = temperature(seed, t.max(0.0)) - FREEZING;
                let shines = if s == Spell::Sun && sun(t.max(0.0)) < 0.5 { SUNSHINE } else { 0.0 };
                for (m, over) in melts.iter_mut().zip([warm + shines, warm]) {
                    *m += over.max(0.0) * MELTS / LOOKS as f32;
                }
            }
            w.fell[q + 1] = w.fell[q] + raw[q];
            for (i, m) in melts.into_iter().enumerate() {
                w.melts[i][q + 1] = w.melts[i][q] + m;
                w.lies[i][q + 1] = (w.lies[i][q] + raw[q] - m).max(0.0);
            }
        }
        w
    }

    /// Whether it's this winter's year.
    pub fn covers(&self, ticks: u64) -> bool {
        quarter(ticks as f64).0 == self.year
    }

    /// The sky over this winter, or nothing outside of it.
    pub fn sky(&self, ticks: f64) -> Option<WinterSky> {
        let (year, q) = quarter(ticks);
        if year != self.year || !(26.0..SPRING as f64).contains(&q) {
            return None;
        }
        // Each quarter has its weather, and the next moves in at its end.
        let (i, k) = (q as usize, smooth((q.fract() - 0.8) / 0.2) as f32);
        let (a, b) = (self.sky[i], self.sky[i + 1]);
        let mix = |a: f32, b: f32| a + (b - a) * k;
        Some(WinterSky { snow: mix(a.snow, b.snow), wind: mix(a.wind, b.wind), cloud: mix(a.cloud, b.cloud) })
    }

    fn of_table(t: &[f32; QUARTERS + 1], q: f64) -> f32 {
        let (i, k) = (q as usize, q.fract() as f32);
        t[i.min(QUARTERS)] * (1.0 - k) + t[(i + 1).min(QUARTERS)] * k
    }

    /// Eighths of a block of snow lying where nobody has touched it. `shade`:
    /// 0 out in the sun all day, 1 where it never comes.
    pub fn depth(&self, ticks: u64, shade: f32) -> f32 {
        let (year, q) = quarter(ticks as f64);
        if year != self.year {
            return 0.0;
        }
        let [sun, dark] = [0, 1].map(|i| Self::of_table(&self.lies[i], q));
        sun + (dark - sun) * shade
    }

    /// How much more snow the wind leaves in a place than elsewhere: 1 for
    /// most of them, and nearly twice as much in the middle of a drift.
    fn blown(&self, (x, z): (i32, i32)) -> f32 {
        let k = drift(x, z, 20, 300 + self.year) * 0.75 + drift(x, z, 8, 500 + self.year) * 0.25;
        1.0 + 0.9 * smooth(((k - 0.66) / 0.18) as f64) as f32
    }

    /// The same for one cell, in whole eighths.
    pub fn lies(&self, ticks: u64, shade: f32, p: (i32, i32)) -> i32 {
        let d = self.depth(ticks, shade);
        if d <= 0.0 { 0 } else { (d * self.blown(p) + hash(p.0, 1, p.1, 8) * 1.4 - 0.7).max(0.0).round().min(DEEPEST as f32) as i32 }
    }

    /// What `had` eighths of snow at time `from` have become by now.
    pub fn becomes(&self, had: i32, from: u64, now: u64, shade: f32, p: (i32, i32)) -> i32 {
        // Left alone, it goes by the book.
        let from = if self.covers(from) { from } else { (self.year * YEAR - (YEAR - Season::Fall.begins())) * DAY };
        if had == self.lies(from, shade, p) {
            return self.lies(now, shade, p);
        }
        let own = hash(p.0, 2, p.1, 9);
        let (mut at, end) = (quarter(from as f64).1, quarter(now as f64).1);
        let step = |v: f32, w: f32| (w + own).floor() as i32 - (v + own).floor() as i32;
        let blown = self.blown(p);
        let fell = |q: f64| Self::of_table(&self.fell, q) * blown;
        let melts = |q: f64| Self::of_table(&self.melts[0], q) * (1.0 - shade) + Self::of_table(&self.melts[1], q) * shade;
        let mut n = had;
        while at < end {
            let next = (at.floor() + 1.0).min(end);
            n = (n + step(fell(at), fell(next)) - step(melts(at), melts(next))).max(0);
            at = next;
        }
        n
    }
}

/// Slopes where more snow lies than can hold, until something touches it.
pub fn waits_to_slide(x: i32, z: i32, year: u64) -> bool {
    drift(x, z, 26, 100 + year) > 0.72
}

/// So many eighths of snow, as the cells it fills from the ground up. The
/// last is part of one.
pub fn snow_cell(eighths: i32, up: i32, p: (i32, i32)) -> BlockId {
    match eighths - up * 8 {
        ..=0 => AIR,
        n @ 1..=3 => BlockId(SNOW_COVER.0 + n as u16 - 1),
        n @ 4..=7 => {
            // A layer of pieces, and some on top of it.
            let mut h = [1u8; 4];
            let first = (hash(p.0, up, p.1, 10) * 4.0) as usize;
            for i in 0..n as usize - 4 {
                h[(first + i) % 4] = 2;
            }
            crate::rubble::heap(SNOW, h)
        }
        _ => SNOW,
    }
}

/// Eighths of snow in a cell, or `None` if it's something else.
pub fn snow_in(b: BlockId) -> Option<i32> {
    match b {
        SNOW => Some(8),
        _ if b.is_snow_cover() => Some((b.0 - SNOW_COVER.0) as i32 + 1),
        _ if b.family() == SNOW => b.heap_heights().map(|h| h.iter().map(|n| *n as i32).sum()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T: fn(f64) -> u64 = |day| (day * DAY as f64) as u64;

    #[test]
    fn the_year_goes_round() {
        assert_eq!((season(0), season(T(6.9)), season(T(7.0))), ((Season::Spring, 1), (Season::Spring, 7), (Season::Summer, 1)));
        assert_eq!((season(T(21.0)), season(T(24.99)), season(T(25.0))), ((Season::Winter, 1), (Season::Winter, 4), (Season::Spring, 1)));
        assert_eq!(Season::ALL.iter().map(|s| s.days()).sum::<u64>(), YEAR);
        // Long summer days, short winter ones, and no jumps between.
        assert!(daylight(10.0) > 0.63 && daylight(22.5) < 0.37);
        for d in 0..50 {
            assert!((daylight((d % 25) as f64) - daylight(((d + 1) % 25) as f64)).abs() < 0.09, "day {d}");
        }
    }

    #[test]
    fn the_sun_keeps_to_the_day_and_times_can_be_looked_up() {
        for d in 0..25 {
            let mut last = -1.0;
            for i in 0..48 {
                let s = sun((d * DAY + i * 500) as f64);
                assert!(s > last && s < 1.0);
                last = s;
            }
            for want in [0.05, 0.25, 0.5, 0.6, 0.75] {
                let t = d * DAY + when(d * DAY + 77, want);
                assert!((sun(t as f64) - want).abs() < 1e-3, "{want} on day {d}");
            }
        }
    }

    #[test]
    fn leaves_come_turn_and_go_and_come_back_the_same() {
        let cells: Vec<IVec3> = (0..4000).map(|i| IVec3::new(i * 7 % 311, i % 9, i * 13 % 293)).collect();
        for (k, own) in LEAF_KINDS.into_iter().enumerate() {
            let share = |day: f64, f: &dyn Fn(BlockId) -> bool| cells.iter().filter(|p| f(dressed(own, **p, day))).count() as f32 / cells.len() as f32;
            assert_eq!((share(24.0, &BlockId::is_bare), share(21.4, &BlockId::is_bare), share(0.0, &BlockId::is_bare)), (1.0, 1.0, 1.0), "{own:?}");
            assert_eq!((share(3.0, &BlockId::is_bare), share(12.0, &BlockId::is_bare)), (0.0, 0.0));
            let turned = |b: BlockId| b.is_turned();
            assert!(share(16.5, &turned) > 0.5 && share(13.9, &turned) == 0.0, "{own:?}: {}", share(16.5, &turned));
            for (i, p) in cells.iter().enumerate() {
                let b = dressed(own, *p, i as f64 * 0.00625);
                assert_eq!((undressed(b), b.leaf_kind(), b.opacity()), (own, Some(k), own.opacity()));
                assert!(b.is_bare() != b.is_leaves());
            }
        }
        assert_eq!((dressed(NEEDLES, IVec3::ONE, 23.0), dressed(STONE, IVec3::ONE, 23.0)), (NEEDLES, STONE));
        // Nothing changes when it's said that nothing does.
        for (a, b) in [(11.3, 14.0), (21.6, 24.9)] {
            assert!(!leaves_change(a, b));
            assert!(cells.iter().all(|p| LEAF_KINDS.iter().all(|l| dressed(*l, *p, a) == dressed(*l, *p, b))));
        }
    }

    #[test]
    fn a_winter_brings_a_block_or_two_and_spring_melts_it() {
        for seed in 0..40 {
            let w = Winter::of(seed, seed % 5 + 1);
            let day = |d: f64| ((w.year * YEAR) as f64 + d - 25.0).mul_add(DAY as f64, 0.0) as u64;
            assert!(w.covers(day(14.1)) && w.covers(day(25.0 + 13.9)) && !w.covers(day(39.1)));
            let most = (84..100).map(|q| w.depth(day(q as f64 / 4.0 + 0.2), 0.5)).fold(0.0, f32::max);
            assert!((7.0..22.0).contains(&most), "seed {seed}: {most}");
            assert_eq!((w.depth(day(20.0), 0.0), w.depth(day(25.0 + 7.0), 1.0)), (0.0, 0.0));
            let kept = (0..50).map(|i| day(25.0 + i as f64 / 10.0)).map(|t| w.depth(t, 1.0) - w.depth(t, 0.0)).fold(0.0, f32::max);
            assert!(kept > 2.0, "shade keeps it longer: {kept}");
            assert!((0..400).all(|i| w.sky(day(21.0 + i as f64 / 100.0) as f64).is_some()));
            assert!(w.sky(day(18.0) as f64).is_none());
            // It lasts for as long as it's counted, however it's looked at.
            for shade in [0.0, 1.0] {
                let p = (seed as i32, 5);
                let had = w.lies(day(23.0), shade, p);
                assert_eq!(w.becomes(had, day(23.0), day(24.5), shade, p), w.lies(day(24.5), shade, p));
                assert_eq!(w.becomes(30, day(23.0), day(25.0 + 13.0), shade, p), 0, "even a drift is gone by summer");
                assert!(w.becomes(0, day(22.0), day(24.9), shade, p) > 0, "a path is snowed under again");
            }
        }
    }

    /// Three blocks deep is for the dead of winter, and not for everywhere.
    #[test]
    fn some_snow_piles_up_three_blocks_high() {
        // How much of the land has that much on it at the end of a day.
        let share = |w: &Winter, d: f64| {
            let t = (((w.year * YEAR) as f64 + d - 25.0) * DAY as f64) as u64;
            let deep = (0..200 * 200).map(|i| w.lies(t, 0.5, (i % 200, i / 200))).inspect(|n| assert!(*n <= DEEPEST));
            deep.filter(|n| *n >= DEEPEST - 1).count() as f32 / 40_000.0
        };
        let winters: Vec<Winter> = (1..60).map(|y| Winter::of(7, y)).collect();
        let last: Vec<f32> = winters.iter().map(|w| share(w, 24.9)).collect();
        println!("{last:.2?}");
        let some = last.iter().filter(|s| **s > 0.01).count();
        let mean = last.iter().sum::<f32>() / last.len() as f32;
        assert!(some > 20 && (0.03..0.15).contains(&mean), "{some} of {}, {mean} of the land", last.len());
        assert!(last.iter().all(|s| *s < 0.5), "{last:?}");
        // At the start of the second day it's hardly ever so.
        assert!(winters.iter().filter(|w| share(w, 22.1) > 0.01).count() < 3, "too early");
    }

    #[test]
    fn it_is_warm_in_summer_and_freezes_in_winter() {
        let mean = |seed: u64, from: f64, to: f64| (0..400).map(|i| temperature(seed, (100.0 + from + (to - from) * i as f64 / 400.0) * DAY as f64)).sum::<f32>() / 400.0;
        for seed in 0..20 {
            let (spring, summer, fall, winter) = (mean(seed, 0.0, 7.0), mean(seed, 7.0, 14.0), mean(seed, 14.0, 21.0), mean(seed, 21.0, 25.0));
            assert!(summer > 65.0 && winter < FREEZING && (40.0..60.0).contains(&spring) && (40.0..65.0).contains(&fall), "{spring} {summer} {fall} {winter}");
            // It never jumps, and what falls while it snows is snow.
            let w = Winter::of(seed, 5);
            let t = |i: i32| (100.0 + i as f64 / 200.0) * DAY as f64;
            for i in 0..5000 {
                let (a, b) = (temperature(seed, t(i)), temperature(seed, t(i + 1)));
                assert!((a - b).abs() < 3.0, "from {a} to {b} on day {}", i as f64 / 200.0);
                assert!((-15.0..105.0).contains(&a));
                assert!(w.sky(t(i)).is_none_or(|s| s.snow < 0.3) || snows(seed, t(i)), "day {} at {a}", i as f64 / 200.0);
            }
            assert!(!snows(seed, t(2200)));
        }
    }

    /// Mild weather gets to the snow in the shade as well, and hard frost
    /// leaves it alone out in the sun.
    #[test]
    fn snow_melts_when_it_is_warm_and_stays_when_it_is_not() {
        let (mut thaws, mut frosts) = (0, 0);
        for seed in 0..60 {
            let w = Winter::of(seed, 5);
            for q in 28..SPRING {
                let at = |k: f64| ((5 * YEAR * 4 - 44 + q as u64) as f64 + k) * DAY as f64 / 4.0;
                let temps: Vec<f32> = (0..=8).map(|i| temperature(seed, at(i as f64 / 8.0 * 0.99))).collect();
                let left = |shade: f32| w.depth(at(0.99) as u64, shade) - w.depth(at(0.0) as u64, shade);
                if w.depth(at(0.0) as u64, 0.0) < 3.0 || spell_of(seed, 5, q) == Spell::Snow {
                    continue;
                }
                if temps.iter().all(|t| *t > FREEZING + 2.0) {
                    assert!(left(1.0) < -0.1 && left(0.0) < -0.1);
                    thaws += 1;
                } else if temps.iter().all(|t| *t < FREEZING - SUNSHINE) {
                    assert!(left(1.0).abs() < 0.01 && left(0.0).abs() < 0.01);
                    frosts += 1;
                }
            }
        }
        println!("{thaws} thaws and {frosts} hard frosts in 60 winters");
        assert!(thaws > 5 && frosts > 5, "{thaws} {frosts}");
    }

    #[test]
    fn snow_is_as_deep_as_its_cells() {
        for n in 0..40 {
            let cells: Vec<BlockId> = (0..6).map(|up| snow_cell(n, up, (3, 4))).collect();
            assert_eq!(cells.iter().filter_map(|b| snow_in(*b)).sum::<i32>(), n);
        }
        assert!(snow_in(AIR).is_none() && snow_in(DIRT).is_none());
    }

    #[test]
    fn water_freezes_and_thaws_a_bit_at_a_time() {
        let share = |day: f64| (0..2000).filter(|i| frozen(i * 3, i * 7 % 90, day)).count() as f32 / 2000.0;
        assert_eq!((share(21.1), share(22.0), share(24.9), share(0.2), share(1.05), share(10.0)), (0.0, 1.0, 1.0, 1.0, 0.0, 0.0));
        assert!((0.1..0.9).contains(&share(21.5)) && (0.1..0.9).contains(&share(0.65)));
        // It stands still for as long as any of it is ice.
        assert!((0..2500).map(|i| i as f64 / 100.0).all(|d| still(d) || share(d) == 0.0));
    }
}
