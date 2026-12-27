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
pub mod money;
pub mod table;

pub use abroad::{Domestic, strength_in};
pub use continent::Continent;
pub use data::{Association, KnownClub, associations, club, clubs_of};
pub use edition::{Edition, Fixture, MatchKey};
pub use money::{Payment, payments};

/// The year the first European season of a career begins in: 2026/27.
pub const OPENING: i32 = 2026;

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
