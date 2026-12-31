//! What fills a ground (spec 07 §5.8): how many would come to a match, and how many can.
//!
//! The crowd is the demand cut off at the ground's capacity. Demand is log-linear: the club's
//! own pull, the size of the visitor, the day, the side's form and how it is doing against
//! other years, a derby, and what no measure explains. The sizes are fitted on 20,666 league
//! matches (`planning/m7-crowds-plan.md`), in place of spec 07's priors where they differ.
//!
//! A club's pull is never seen where the ground sells out, only its gate is. So the pull is
//! solved from the gate: the one whose crowds over a season's visitors, cut off at the
//! capacity, average the club's usual gate (`pull`). Grounds and usual gates are read from
//! data/grounds/ (`data/import_grounds.py`); a figure no page gives is worked out there by a
//! rule and carries its mark all the way to whoever is shown it (`Ground::guessed`).

use std::collections::BTreeMap;
use std::sync::OnceLock;

use chrono::Weekday;
use serde::Deserialize;

use crate::TeamId;
use crate::medical::normal_cdf;

/// How a country's crowds behave.
#[derive(Clone, Copy, Debug)]
pub struct Country {
    pub pack: &'static str,
    /// The visitor's size: per unit of the log of its own usual gate.
    pub visitor: f64,
    /// Monday, Tuesday to Thursday, Friday and Sunday against Saturday.
    pub days: [f64; 4],
    /// What those come to over the country's opening calendar, so that they move a match
    /// and not the season.
    pub usual_day: f64,
    /// Each point a game the last three matches brought above the season's.
    pub form: f64,
    /// What is left over in the top two divisions, and below them, where a hundred more or
    /// fewer is a larger share.
    pub noise: [f64; 2],
    /// What a gate gains by going up into divisions 1, 2 and 3, and loses the other way.
    pub steps: [f64; 3],
    /// How far a club's pull wanders in a year.
    pub drift: f64,
}

/// Measured on real matches, except these. Friday in England and Turkey is the mean of the
/// other four countries', Monday outside Spain and Italy theirs, and Turkey's midweek the
/// other five's. England's form is Italy's and France's. The noise below the second division
/// was measured in Germany and England at about 1.5 times that above; Turkey's is already
/// three times anyone's and keeps its own. Steps no club took on the pages are what the other
/// countries' came to: 0.12 into the second division, 0.3 into the third, and into Turkey's
/// top division the mean of France, Spain and Italy.
pub const COUNTRIES: [Country; 6] = [
    Country {
        pack: "england", visitor: 0.077, days: [-0.080, -0.084, -0.027, 0.0], usual_day: -0.020,
        form: 0.030, noise: [0.11, 0.17], steps: [0.05, 0.06, 0.05], drift: 0.06,
    },
    Country {
        pack: "germany", visitor: 0.202, days: [-0.080, -0.143, -0.015, -0.026], usual_day: -0.018,
        form: 0.012, noise: [0.12, 0.20], steps: [0.045, 0.215, 0.51], drift: 0.066,
    },
    Country {
        pack: "france", visitor: 0.157, days: [-0.080, -0.072, 0.011, 0.0], usual_day: -0.001,
        form: 0.030, noise: [0.17, 0.25], steps: [0.32, 0.19, 0.3], drift: 0.146,
    },
    Country {
        pack: "spain", visitor: 0.096, days: [-0.079, -0.056, -0.027, 0.0], usual_day: -0.004,
        form: 0.034, noise: [0.13, 0.20], steps: [0.19, 0.015, 0.3], drift: 0.14,
    },
    Country {
        pack: "italy", visitor: 0.164, days: [-0.080, -0.060, -0.076, 0.0], usual_day: -0.012,
        form: 0.030, noise: [0.21, 0.31], steps: [0.35, 0.12, 0.3], drift: 0.157,
    },
    Country {
        pack: "turkey", visitor: 0.282, days: [-0.080, -0.080, -0.027, 0.0], usual_day: -0.008,
        form: 0.069, noise: [0.39, 0.39], steps: [0.29, 0.12, 0.3], drift: 0.27,
    },
];

/// Each point a game over the season above the club's other seasons in the division.
pub const SEASON: f64 = 0.054;
/// A derby (spec 07 §5.8's prior; the fit had no list of them).
pub const DERBY: f64 = 0.15;
/// How much of a year's wandering is left the next: gates two and three seasons apart differ
/// by 1.8 and 2.4 times the variance of one.
pub const KEPT: f64 = 0.8;
/// The FA Cup against the club's league mean: measured in rounds three to five, and held for
/// the quarter-finals.
pub const CUP: f64 = 0.96;
/// A night in Europe's league phase against a usual league match, on the log of demand
/// (spec 07 §5.8's prior). It is always midweek, and who the visitors are is not asked.
pub const EUROPE: f64 = 0.05;
/// A playoff, playout or relegation tie against the usual gate: half as many again, where the
/// ground has the room. The clubs that were usually under three quarters full drew a median
/// of 1.40 to 1.56 times their usual gate.
pub const PLAYOFF: f64 = 1.5;
/// How full such a tie or a final can be: the rows between the two sets of supporters stay
/// empty. Sold-out playoffs were at 0.94 to 0.96 of the ground and Wembley's finals at most 0.954.
pub const SEGREGATED: f64 = 0.95;
/// A final on neutral ground, against the two clubs' usual gates together.
pub const FINAL: f64 = 2.7;
/// Wembley's seats.
pub const WEMBLEY: u32 = 90_000;
/// The pull of a club whose ground is always full is known only from below. It is held at
/// the one that leaves a ticket unsold about one match in forty (two standard deviations).
const HELD: f64 = 2.0;
/// A usual side's points a game, and the matches it takes for a season to outweigh what was
/// expected of it.
pub const POINTS: f64 = 1.37;
const EXPECTED: f64 = 6.0;

/// The country whose clubs these are, by any of its packs' clubs.
pub fn country(pack: &str) -> Option<&'static Country> {
    COUNTRIES.iter().find(|country| country.pack == pack)
}

impl Country {
    /// What a day does to demand, against the season's usual day.
    pub fn day(&self, day: Weekday) -> f64 {
        let [monday, midweek, friday, sunday] = self.days;
        let effect = match day {
            Weekday::Mon => monday,
            Weekday::Tue | Weekday::Wed | Weekday::Thu => midweek,
            Weekday::Fri => friday,
            Weekday::Sat => 0.0,
            Weekday::Sun => sunday,
        };
        effect - self.usual_day
    }

    pub fn noise(&self, division: u8) -> f64 {
        self.noise[usize::from(division > 2)]
    }

    /// The log of what a usual gate drawn in division `from` becomes in division `to`. Below
    /// the fourth, England's National League, a step is the lowest one measured.
    pub fn moved(&self, from: u8, to: u8) -> f64 {
        let step = |upper: u8| self.steps[usize::from(upper.min(3)) - 1];
        let between: f64 = (from.min(to)..from.max(to)).map(step).sum();
        if to < from { between } else { -between }
    }
}

/// A club's ground and usual gate, as data/grounds/ has them.
#[derive(Clone, Debug)]
pub struct Ground {
    pub country: &'static Country,
    pub name: String,
    pub town: String,
    pub capacity: u32,
    /// The average league gate, and the division it was drawn in.
    pub gate: u32,
    pub division: u8,
    /// Whether the capacity and the gate are on no page read, but worked out.
    pub guessed: [bool; 2],
}

#[derive(Deserialize)]
struct Pack {
    clubs: Vec<Row>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Row {
    id: u64,
    ground: String,
    town: String,
    capacity: u32,
    gate: u32,
    gate_division: u8,
    #[serde(default)]
    estimated: Vec<String>,
}

/// Every club's ground, in all six countries.
pub fn grounds() -> &'static BTreeMap<TeamId, Ground> {
    static GROUNDS: OnceLock<BTreeMap<TeamId, Ground>> = OnceLock::new();
    const PACKS: [&str; 6] = [
        include_str!("../../../data/grounds/england.json"),
        include_str!("../../../data/grounds/germany.json"),
        include_str!("../../../data/grounds/france.json"),
        include_str!("../../../data/grounds/spain.json"),
        include_str!("../../../data/grounds/italy.json"),
        include_str!("../../../data/grounds/turkey.json"),
    ];
    GROUNDS.get_or_init(|| {
        COUNTRIES.iter().zip(PACKS).flat_map(|(country, text)| {
            let pack: Pack = serde_json::from_str(text).expect("the bundled grounds");
            pack.clubs.into_iter().map(move |row| {
                let guessed = ["capacity", "gate"].map(|what| row.estimated.iter().any(|e| e == what));
                (TeamId(row.id), Ground {
                    country, name: row.ground, town: row.town, capacity: row.capacity,
                    gate: row.gate, division: row.gate_division, guessed,
                })
            })
        }).collect()
    })
}

/// How many come when `demand` (a log) would, into `seats`.
pub fn crowd(demand: f64, seats: f64) -> u32 {
    libm::exp(demand).min(seats) as u32
}

/// The mean crowd when the log of demand is normal about `middle`: those who come to matches
/// short of a full ground, and a full ground for the rest. With `s` the deviation and
/// `u = (ln seats − middle)/s`, that is `e^(middle + s²/2)·Φ(u − s) + seats·(1 − Φ(u))`.
pub fn mean_crowd(middle: f64, noise: f64, seats: f64) -> f64 {
    let full = (libm::log(seats) - middle) / noise;
    libm::exp(middle + noise * noise / 2.0) * normal_cdf(full - noise) + seats * normal_cdf(-full)
}

/// The log of the demand for a usual match, from which a season of matches that differ from
/// it by `effects` averages `gate`. The mean rises with the pull, so halving finds it. A
/// club that fills its ground is held at `HELD`.
pub fn pull(gate: f64, seats: f64, noise: f64, effects: &[f64]) -> f64 {
    let mean = |middle: f64| {
        effects.iter().map(|e| mean_crowd(middle + e, noise, seats)).sum::<f64>() / effects.len() as f64
    };
    let highest = libm::log(seats) + HELD * noise;
    if effects.is_empty() {
        return pull(gate, seats, noise, &[0.0]);
    }
    if mean(highest) <= gate {
        return highest;
    }
    let (mut low, mut high) = (libm::log(gate) - 3.0, highest);
    for _ in 0..50 {
        let middle = 0.5 * (low + high);
        if mean(middle) < gate { low = middle } else { high = middle }
    }
    0.5 * (low + high)
}

/// A side's league season before a match, in points a game.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Run {
    pub matches: u32,
    pub points: u32,
    /// The last three matches', or as many as there were.
    pub last: (u32, u32),
    /// What it took in its earlier seasons in the division, if it had any.
    pub before: Option<f64>,
}

impl Run {
    /// What the results so far add to demand: the last matches against the season's, and the
    /// season against the club's others. Early on the season's figure is mostly what was
    /// expected, and a first match says nothing.
    pub fn effect(&self, country: &Country) -> f64 {
        let expected = self.before.unwrap_or(POINTS);
        let season = (EXPECTED * expected + f64::from(self.points)) / (EXPECTED + f64::from(self.matches));
        let (n, points) = self.last;
        // Fewer than three matches are that much weaker a sign.
        let last = f64::from(points) - f64::from(n) * season;
        let year = if self.before.is_some() { SEASON * (season - expected) } else { 0.0 };
        country.form * last / 3.0 + year
    }
}

#[cfg(test)]
mod tests;
