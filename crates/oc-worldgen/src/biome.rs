//! What sets one kind of island apart from another: how high it floats, its
//! outline, and what its ground is made of.

use oc_core::BlockId;
use oc_core::blocks::*;

use crate::noise::{splitmix64, unit};

/// What an island is like.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Kind {
    /// Rolling grass and scattered woods.
    Meadow,
    /// Old forest: trees nearly everywhere, some of them enormous.
    Wildwood,
    /// Woods in autumn, on gentle terraces.
    Amberwood,
    /// Red desert under banded cliffs.
    Mesa,
    /// Snow and bare rock, a long way up.
    Frostpeaks,
    /// Giant mushrooms on violet turf, down where it's dim.
    Toadstool,
    /// Broken plates of marble with great crystals standing in them.
    Crystal,
    /// Cloud firm enough to walk on, above everything else.
    Cloud,
    /// Open grass, easy to build on.
    Plains,
    /// Crags, overhangs and ledges, with hollows between.
    Hills,
    /// Sand, on whatever shape the land happens to have.
    Sands,
}

/// The kinds found on every other cell, like the squares of a chessboard:
/// neighbours along x and z always differ. Home is one of the first.
const FIRST: [Kind; 4] = [Kind::Meadow, Kind::Amberwood, Kind::Toadstool, Kind::Crystal];
const SECOND: [Kind; 4] = [Kind::Wildwood, Kind::Mesa, Kind::Frostpeaks, Kind::Cloud];

impl Kind {
    /// Those that have cells of their own.
    pub const ALL: [Kind; 8] =
        [Kind::Meadow, Kind::Wildwood, Kind::Amberwood, Kind::Mesa, Kind::Frostpeaks, Kind::Toadstool, Kind::Crystal, Kind::Cloud];

    /// The kind of a cell's great island. Every kind is found next to home,
    /// though not in the same direction in every world.
    pub(crate) fn of_cell(seed: u64, cx: i32, cz: i32, h: u64) -> Kind {
        let turn = splitmix64(seed ^ 0xB103E);
        // An order of the four, one of 24.
        let nth = |list: [Kind; 4], i: usize, turn: u64| {
            let mut left = list.to_vec();
            let mut k = turn;
            for _ in 0..i {
                let n = left.len() as u64;
                left.remove((k % n) as usize);
                k /= n;
            }
            left[(k % left.len() as u64) as usize]
        };
        match (cx, cz) {
            (0, 0) => Kind::Meadow,
            (1, 0) => nth(SECOND, 0, turn),
            (0, 1) => nth(SECOND, 1, turn),
            (-1, 0) => nth(SECOND, 2, turn),
            (0, -1) => nth(SECOND, 3, turn),
            (1, 1) => nth(FIRST, 0, turn >> 16),
            (-1, 1) => nth(FIRST, 1, turn >> 16),
            (-1, -1) => nth(FIRST, 2, turn >> 16),
            (1, -1) => nth(FIRST, 3, turn >> 16),
            _ => (if (cx + cz) & 1 == 0 { FIRST } else { SECOND })[(h >> 13) as usize % 4],
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Kind::Meadow => "Meadow",
            Kind::Wildwood => "Wildwood",
            Kind::Amberwood => "Amberwood",
            Kind::Mesa => "Red Mesa",
            Kind::Frostpeaks => "Frostpeaks",
            Kind::Toadstool => "Toadstool Isle",
            Kind::Crystal => "Crystal Spires",
            Kind::Cloud => "Cloud Isle",
            Kind::Plains => "Plains",
            Kind::Hills => "Hills",
            Kind::Sands => "Sands",
        }
    }

    /// Its name in a command.
    pub fn word(self) -> &'static str {
        match self {
            Kind::Meadow => "meadow",
            Kind::Wildwood => "wildwood",
            Kind::Amberwood => "amberwood",
            Kind::Mesa => "mesa",
            Kind::Frostpeaks => "frostpeaks",
            Kind::Toadstool => "toadstool",
            Kind::Crystal => "crystal",
            Kind::Cloud => "cloud",
            Kind::Plains => "plains",
            Kind::Hills => "hills",
            Kind::Sands => "sands",
        }
    }

    /// The kind that a word stands for.
    pub fn named(word: &str) -> Option<Kind> {
        Kind::ALL.into_iter().chain([Kind::Plains, Kind::Hills, Kind::Sands]).find(|k| k.word() == word)
    }

    /// How far above or below home its great islands float, at the least
    /// and at the most.
    pub(crate) fn heights(self) -> (f64, f64) {
        match self {
            Kind::Meadow => (-40.0, 60.0),
            Kind::Wildwood => (-140.0, -40.0),
            Kind::Amberwood => (30.0, 120.0),
            Kind::Mesa => (-60.0, 130.0),
            Kind::Frostpeaks => (170.0, 290.0),
            Kind::Toadstool => (-230.0, -110.0),
            Kind::Crystal => (60.0, 220.0),
            Kind::Cloud => (220.0, 340.0),
            // These float where their group puts them.
            Kind::Plains | Kind::Hills | Kind::Sands => (0.0, 0.0),
        }
    }

    /// Its outline: how much it swells and shrinks broadly and finely, as
    /// shares of its radius, and how drawn out it is. They sum to 0.34 at most.
    pub(crate) fn outline(self) -> (f64, f64, f64) {
        match self {
            Kind::Meadow => (0.24, 0.1, 0.0),
            Kind::Wildwood => (0.17, 0.07, 0.1),
            Kind::Amberwood => (0.14, 0.05, 0.15),
            Kind::Mesa => (0.1, 0.06, 0.18),
            Kind::Frostpeaks => (0.16, 0.12, 0.06),
            Kind::Toadstool => (0.2, 0.14, 0.0),
            Kind::Crystal => (0.08, 0.2, 0.06),
            Kind::Cloud => (0.08, 0.16, 0.1),
            Kind::Plains | Kind::Hills | Kind::Sands => (0.0, 0.0, 0.0),
        }
    }

    /// How deep its underside hangs next to a meadow's, and how much of that
    /// gathers into points.
    pub(crate) fn hang(self) -> (f64, f64) {
        match self {
            Kind::Mesa => (0.85, 0.6),
            Kind::Frostpeaks => (1.1, 1.3),
            Kind::Toadstool => (0.9, 1.0),
            Kind::Crystal => (0.8, 2.2),
            Kind::Cloud => (0.3, 0.3),
            _ => (1.0, 1.0),
        }
    }

    /// Whether rivers may rise on it.
    pub(crate) fn has_rivers(self) -> bool {
        !matches!(self, Kind::Mesa | Kind::Frostpeaks | Kind::Crystal)
    }

    /// Whether a rare extra of iron runs through its rock.
    pub(crate) fn is_rich(self) -> bool {
        matches!(self, Kind::Mesa | Kind::Frostpeaks)
    }

    /// How readily woods grow there, against a meadow.
    pub(crate) fn woods(self) -> f64 {
        match self {
            Kind::Meadow => 0.0,
            Kind::Wildwood => 0.5,
            Kind::Amberwood => 0.3,
            Kind::Frostpeaks => 0.08,
            Kind::Crystal => -0.15,
            Kind::Cloud => -0.05,
            Kind::Plains => -0.12,
            Kind::Hills => 0.12,
            Kind::Mesa | Kind::Toadstool | Kind::Sands => -1.0,
        }
    }

    /// The rock boulders are made of, bare and grown over.
    pub(crate) fn boulder(self) -> Option<(BlockId, BlockId)> {
        match self {
            Kind::Mesa => Some((RED_ROCK, OCHRE_ROCK)),
            Kind::Frostpeaks => Some((STONE, SNOW)),
            Kind::Crystal => Some((MARBLE, MARBLE)),
            Kind::Cloud => None,
            Kind::Sands => Some((DRY_ROCK, DRY_ROCK)),
            _ => Some((STONE, MOSSY_STONE)),
        }
    }
}

/// The desert's rock lies in level beds, the same ones right through every
/// mesa.
pub(crate) fn strata(y: i32) -> BlockId {
    match unit(splitmix64(0x57A7 ^ y.div_euclid(3) as u64)) {
        u if u < 0.62 => RED_ROCK,
        u if u < 0.94 => OCHRE_ROCK,
        _ => MARBLE,
    }
}

/// Broad drifts of colour in the clouds; `n` is smooth noise, -1..1.
pub(crate) fn cloud_colour(n: f64) -> BlockId {
    if n > 0.24 { ROSE_CLOUD } else if n < -0.34 { DUSK_CLOUD } else { CLOUD }
}
