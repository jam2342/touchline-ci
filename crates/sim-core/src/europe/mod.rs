//! UEFA's three club competitions, as arithmetic: who gets in, the draws, the tables, the
//! coefficients, the money and the dates. Nothing here knows the world, the store or the
//! books. The rules and their sources are in `planning/rules/uefa.md`, the figures in
//! `data/uefa/`, and `planning/m8-europe-plan.md` says how the world is to use this.
//!
//! Only one country's clubs exist in a career. Everyone else is a name, an association, five
//! seasons of points and a level (`abroad`), and a match between two of them is two draws
//! from the seed. A season is worked out again from the seed and the matches our own clubs
//! played, every time it is asked for, so there is nothing to save but those.

pub mod abroad;
pub mod access;
pub mod calendar;
pub mod coefficients;
pub mod continent;
pub mod draw;
mod data;
pub mod edition;
pub mod lists;
pub mod money;
pub mod table;

pub use abroad::{Domestic, strength_in};
pub use continent::Continent;
pub use data::{Association, KnownClub, associations, club, clubs_of};
pub use edition::{Edition, Fixture, MatchKey};
pub use money::{Payment, payments};

/// The year the first European season of a career begins in: 2026/27.
pub const OPENING: i32 = 2026;

/// The Europe rule's model. From model 2 a club in a league phase sends UEFA its list
/// (`lists`), and its own league's list is not asked for in Europe.
pub const MODEL: u8 = 2;
/// The first local id of our clubs' matches in Europe, in every season's block, and how many
/// there are: two hundred a round of each competition.
pub(crate) const FIRST: u64 = 82_000;
pub(crate) const IDS: u64 = ROUND_IDS * 30;
const ROUND_IDS: u64 = 200;

/// Where one of our matches sits: which match of a round it is, in the order they were drawn.
/// The legs of a tie are two that follow each other, the first an even one.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Night {
    pub competition: Competition,
    pub round: Round,
    pub index: u8,
}

impl Night {
    pub fn id(self, block: u64) -> crate::EventId {
        let round = 10 * self.competition as u64 + self.round as u64;
        crate::EventId(block + FIRST + ROUND_IDS * round + u64::from(self.index))
    }

    /// The place of a fixture id, if it is one of ours in Europe.
    pub fn of(id: crate::EventId) -> Option<Self> {
        let k = (id.0 % crate::world::SEASON_EVENT_SPACING).checked_sub(FIRST).filter(|&k| k < IDS)?;
        let round = (k / ROUND_IDS) as usize;
        Some(Self {
            competition: Competition::ALL[round / 10],
            round: Round::ALL[round % 10],
            index: (k % ROUND_IDS) as u8,
        })
    }

    /// Whether this match settles its tie.
    pub fn decides(self) -> bool {
        self.round == Round::Final || self.round != Round::League && self.index % 2 == 1
    }

    /// The round's whole name.
    pub fn title(self) -> &'static str {
        TITLES[self.competition as usize][self.round as usize]
    }
}

const TITLES: [[&str; 10]; 3] = [
    [
        "Champions League first qualifying round", "Champions League second qualifying round",
        "Champions League third qualifying round", "Champions League play-off", "Champions League",
        "Champions League knockout play-off", "Champions League round of 16",
        "Champions League quarter-final", "Champions League semi-final", "Champions League final",
    ],
    [
        "Europa League first qualifying round", "Europa League second qualifying round",
        "Europa League third qualifying round", "Europa League play-off", "Europa League",
        "Europa League knockout play-off", "Europa League round of 16",
        "Europa League quarter-final", "Europa League semi-final", "Europa League final",
    ],
    [
        "Conference League first qualifying round", "Conference League second qualifying round",
        "Conference League third qualifying round", "Conference League play-off", "Conference League",
        "Conference League knockout play-off", "Conference League round of 16",
        "Conference League quarter-final", "Conference League semi-final", "Conference League final",
    ],
];

/// The three competitions, best first.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Competition {
    Champions,
    Europa,
    Conference,
}

impl Competition {
    pub const ALL: [Self; 3] = [Self::Champions, Self::Europa, Self::Conference];

    pub fn name(self) -> &'static str {
        ["Champions League", "Europa League", "Conference League"][self as usize]
    }

    /// Its key in the files under data/uefa/.
    pub(crate) fn key(self) -> &'static str {
        ["ucl", "uel", "uecl"][self as usize]
    }

    /// Matches a club plays in the league phase.
    pub fn matchdays(self) -> usize {
        if self == Self::Conference { 6 } else { 8 }
    }
}

/// The rounds of a season in the order they are played. `PlayOff` is August's, the last of
/// qualifying; `KnockoutPlayOff` is February's, for 9th to 24th.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub enum Round {
    Q1,
    Q2,
    Q3,
    PlayOff,
    League,
    KnockoutPlayOff,
    Sixteen,
    Quarter,
    Semi,
    Final,
}

impl Round {
    pub const ALL: [Self; 10] = [
        Self::Q1, Self::Q2, Self::Q3, Self::PlayOff, Self::League, Self::KnockoutPlayOff,
        Self::Sixteen, Self::Quarter, Self::Semi, Self::Final,
    ];
    pub const QUALIFYING: [Self; 4] = [Self::Q1, Self::Q2, Self::Q3, Self::PlayOff];
    pub const KNOCKOUTS: [Self; 5] =
        [Self::KnockoutPlayOff, Self::Sixteen, Self::Quarter, Self::Semi, Self::Final];

    /// Its key in the files under data/uefa/.
    pub(crate) fn key(self) -> &'static str {
        ["Q1", "Q2", "Q3", "PO", "league_phase", "KPO", "R16", "QF", "SF", "final"][self as usize]
    }

    pub(crate) fn from_key(key: &str) -> Option<Self> {
        Self::QUALIFYING.into_iter().chain([Self::League]).chain(Self::KNOCKOUTS).find(|r| r.key() == key)
    }

    pub fn is_qualifying(self) -> bool {
        self < Self::League
    }
}

/// How a match ended.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Played {
    /// Home and away, extra time included and the shoot-out left out.
    pub goals: [u8; 2],
    /// It went to extra time.
    pub extra: bool,
    /// Who won the shoot-out, if there was one: 0 for the home side, 1 for the away.
    pub shootout: Option<u8>,
    /// Disciplinary points of each side: red card 3, yellow 1, two yellows in a match 3.
    pub cards: [u8; 2],
}

impl Played {
    pub fn score(home: u8, away: u8) -> Self {
        Self { goals: [home, away], ..Self::default() }
    }
}

#[cfg(test)]
mod engine_check;
#[cfg(test)]
mod facts;
