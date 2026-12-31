//! How much a thing deserves to be news (spec 10 §5.1, planning/m9-news-plan.md). Pure
//! arithmetic; `world::news` finds the facts and `sim_store`'s words write them up.
//!
//! A score from 0 to 100 is the logistic of a base for its kind and what was new about it:
//! how unlikely it was, what hung on it, how well known those in it are, whether they are
//! rivals and whether it went wrong for somebody. Nobody's view of it is in the score.

use serde::{Deserialize, Serialize};

use crate::fmath::sigmoid;

/// What kind of thing happened.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Kind {
    Result,
    /// Somebody scored three or more.
    Goals,
    /// A title or a cup.
    Trophy,
    /// Promoted or relegated.
    Moved,
    Manager,
    Transfer,
    /// Points taken off a club.
    Order,
    /// A club changed hands, or its company failed.
    Owner,
    Protest,
    Award,
    Injury,
    /// Somebody was sent off.
    Card,
    /// Wins or defeats in a row.
    Run,
    /// A new name at the top of a table.
    Top,
    /// A new contract for one of a club's best paid.
    Contract,
    /// A round number of matches or goals.
    Milestone,
}

impl Kind {
    /// Spec 10 §5.1's base: what the kind is worth with nothing special about it. A trophy
    /// is a decider's -0.2 with the 0.6 of a story that has run all season. An award, a run,
    /// a new leader and a man's hundredth match are *priors* beside its table: most clubs
    /// have a few who reach one every year, so it is no front page.
    fn base(self) -> f64 {
        match self {
            Kind::Result => -2.6,
            Kind::Goals => -0.4,
            Kind::Trophy => 0.4,
            Kind::Moved | Kind::Manager => 0.0,
            Kind::Transfer => -2.4,
            Kind::Order => 0.2,
            Kind::Owner => 0.4,
            Kind::Protest => -0.6,
            Kind::Award | Kind::Injury | Kind::Run => -1.6,
            Kind::Card | Kind::Top | Kind::Milestone => -1.4,
            Kind::Contract => -2.2,
        }
    }
}

/// What was special about it, each from 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Factors {
    pub surprise: f64,
    pub stakes: f64,
    pub fame: f64,
    pub rivalry: f64,
    pub negativity: f64,
    /// The goal that decided it came in the last five minutes.
    pub drama: bool,
    /// For a transfer: how far its fee is from a small one to a big one. For a contract, how
    /// far he is from a starter to a star; for a milestone, how rare it is.
    pub size: f64,
}

/// What each factor adds at 1 (spec 10 §5.1). `size` spans its two transfers: -2.4 at £5m
/// or less and -0.6 past £20m.
const SURPRISE: f64 = 1.20;
const STAKES: f64 = 1.00;
const FAME: f64 = 0.90;
const RIVALRY: f64 = 0.70;
const NEGATIVITY: f64 = 0.50;
const DRAMA: f64 = 0.60;
const SIZE: f64 = 1.80;

/// From 0 to 100.
pub fn importance(kind: Kind, f: Factors) -> f64 {
    let z = kind.base() + SURPRISE * f.surprise + STAKES * f.stakes + FAME * f.fame + RIVALRY * f.rivalry
        + NEGATIVITY * f.negativity + SIZE * f.size + if f.drama { DRAMA } else { 0.0 };
    100.0 * sigmoid(z)
}

/// Where a story runs.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Band {
    /// Kept, and no news.
    Fact,
    /// The local paper.
    Item,
    /// Whoever covers it.
    Story,
    /// The front page.
    Headline,
}

pub fn band(importance: f64) -> Band {
    match importance {
        s if s >= 60.0 => Band::Headline,
        s if s >= 35.0 => Band::Story,
        s if s >= 15.0 => Band::Item,
        _ => Band::Fact,
    }
}

/// What the public thought of a match beforehand: a home win, a draw and an away win, from
/// the points each side was expected to take. They follow from the two: with `3w + d` and
/// `3l + d` known and the three adding up to 1, the draw is `3 - home - away`.
pub fn chances(home: f64, away: f64) -> [f64; 3] {
    let draw = (3.0 - home - away).clamp(0.0, 1.0);
    [(home - draw) / 3.0, draw, (away - draw) / 3.0]
}

/// How surprising a thing of that chance is: `-log2(p)/6`, full at one in 64.
pub fn surprise(chance: f64) -> f64 {
    (-libm::log2(chance.max(1.0 / 64.0)) / 6.0).clamp(0.0, 1.0)
}

/// The size of a star's new contract: the spec's -1.0 where a starter's is -2.2.
pub const STAR: f64 = 1.2 / SIZE;

/// The size of the `k`-th round number of matches or goals from the first: a fiftieth goal
/// is worth -0.8, a little under the spec's broken record, and each number after it 0.24 more.
pub fn rare(k: usize, goals: bool) -> f64 {
    ((if goals { 0.6 } else { 0.0 } + 0.24 * k as f64) / SIZE).min(1.0)
}

/// How big a fee is, from £5m to £20m, in pence.
pub fn size(fee: i64) -> f64 {
    ((fee as f64 / 100.0 - 5e6) / 15e6).clamp(0.0, 1.0)
}

#[cfg(test)]
mod tests;
