//! Managers' contracts (staff model 3; spec 09 §5.21, spec 07 §5.25,
//! `planning/m7-packages-plan.md`): what a club pays the man who picks its side, for how
//! long, what it owes him if it sacks him and what another club owes it if he is taken.
//!
//! This is the arithmetic and the draws. `managers::Market` keeps each club's contracts,
//! `world::packages` puts them in the books. Nothing here is stored: a contract follows
//! from the seed, the club, the day it was agreed and the man's name in the game.

use serde::Serialize;

use crate::fmath::Exact as _;
use crate::managers::{Cause, Id};
use crate::rng::WorldRng;
use crate::{SimInstant, TeamId};

/// Spec 09's manager market (`MGR_MARKET`), and this file's kind of draw.
const MGR_MARKET: u16 = 0x0905;
const TERMS: u16 = 28;

const DAY: i64 = 86_400;
const YEAR: f64 = 365.25 * DAY as f64;

/// What a club usually pays its manager, as a share of what it earns in a year. Reported
/// pay in England runs from about 1% to 3.5% of a club's income in the top division, and
/// averages about 2% in each of the three divisions
/// (`planning/m7-packages-plan.md` has the figures and where they are from).
const SHARE: i128 = 50;
/// What each point of reputation above the club's own adds (§5.17: 3%), up to so many.
const NAME: f64 = 0.03;
const NAMES: f64 = 20.0;
/// The seasons a contract runs (§5.21).
const SEASONS: [f64; 4] = [0.20, 0.40, 0.30, 0.10];
/// The share of contracts that owe a sacked man half of what is left (§5.21), and the most
/// any owes, in years (spec 07 §5.25).
const HALVED: f64 = 0.35;
const MOST_YEARS: f64 = 2.0;
/// The pay-off at which an owner is as slow to sack as it makes him, as a share of the
/// club's income (spec 07 §5.25).
const DEAR: f64 = 0.04;

/// One manager's contract with a club.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Package {
    pub who: Id,
    /// When it was agreed, which sets what he is paid, and when he started on it.
    pub agreed: SimInstant,
    pub from: SimInstant,
    pub until: SimInstant,
    /// His reputation over the club's when they agreed.
    pub name: f64,
    /// Whether a pay-off is half of what is left on it.
    halved: bool,
    /// The part of what is left on it that another club pays to have him.
    clause: f64,
    /// When he stopped working on it, and why; `None` in the cause if he signed another.
    pub ended: Option<(SimInstant, Option<Cause>)>,
    /// The club that had to be paid for him.
    pub bought: Option<TeamId>,
}

/// What a club earning `revenue` a year pays a manager of no more and no less name than its
/// own, in the same money.
pub fn usual(revenue: i128) -> i128 {
    revenue.max(0) / SHARE
}

/// What a man `name` points above his club asks, to the usual man's 1.
pub fn scale(name: f64) -> f64 {
    (NAME * name.clamp(-NAMES, NAMES)).exact_exp()
}

/// The seasons a contract drawn at `unit` runs.
fn seasons(mut unit: f64) -> u16 {
    SEASONS.iter().position(|p| { unit -= p; unit < 0.0 }).unwrap_or(SEASONS.len() - 1) as u16 + 1
}

impl Package {
    /// The contract `team` and a man agree at `agreed`, for him to start at `from`.
    pub(crate) fn new(rng: &WorldRng, team: TeamId, who: Id, agreed: SimInstant, from: SimInstant, name: f64) -> Self {
        let draw = rng.stream(MGR_MARKET, team.0, from.seconds() as u64, TERMS);
        let until = crate::staff::term(from, seasons(draw.unit(0)));
        // The second least of four throws has §5.21's Beta(2, 3), whose mean is 0.4.
        let mut throws = [2, 3, 4, 5].map(|k| draw.unit(k));
        throws.sort_by(f64::total_cmp);
        Self { who, agreed, from, until, name, halved: draw.unit(1) < HALVED, clause: throws[1], ended: None, bought: None }
    }

    /// The contract the manager a career opens with has had for some of its seasons at `at`.
    pub(crate) fn running(rng: &WorldRng, team: TeamId, who: Id, at: SimInstant, name: f64) -> Self {
        let draw = rng.stream(MGR_MARKET, team.0, at.seconds() as u64, TERMS);
        let all = seasons(draw.unit(0));
        let gone = (draw.unit(6) * f64::from(all)) as u16;
        Self { until: crate::contract::expiry(at, all - gone), ..Self::new(rng, team, who, at, at, name) }
    }

    /// What he earns in a year at a club that earned `revenue` a year when they agreed.
    pub fn yearly(&self, revenue: i128) -> i128 {
        (usual(revenue) as f64 * scale(self.name)).round() as i128
    }

    /// The years left on it at `at`.
    fn left(&self, at: SimInstant) -> f64 {
        (self.until.seconds() - at.seconds()).max(0) as f64 / YEAR
    }

    /// The years' pay he is owed if he is sacked at `at`.
    fn owed(&self, at: SimInstant) -> f64 {
        (self.left(at) * if self.halved { 0.5 } else { 1.0 }).min(MOST_YEARS)
    }

    /// His pay-off if he is sacked at `at`, in the money of `revenue`.
    pub fn payoff(&self, revenue: i128, at: SimInstant) -> i128 {
        (self.yearly(revenue) as f64 * self.owed(at)).round() as i128
    }

    /// What another club pays his own to have him at `at`.
    pub fn compensation(&self, revenue: i128, at: SimInstant) -> i128 {
        (self.yearly(revenue) as f64 * self.left(at) * self.clause).round() as i128
    }

    /// How dear a sacking at `at` is to the owner, from 0 to 1 (spec 07 §5.25's term). The
    /// income he was signed on stands for the club's own, so it is in no money.
    pub fn dearness(&self, at: SimInstant) -> f64 {
        (self.owed(at) * scale(self.name) / SHARE as f64 / DEAR).min(1.0)
    }
}

/// The terms of a job offered: £ a year, and the contract's last day.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TermsView {
    pub yearly: i64,
    pub until: SimInstant,
}

/// A contract as the pages show it, in £.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PackageView {
    pub yearly: i64,
    pub until: SimInstant,
    /// What sacking him today would cost his club.
    pub payoff: i64,
    /// What another club would pay his to have him today.
    pub compensation: i64,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(year: i32, month: u32, day: u32) -> SimInstant {
        crate::calendar::instant(chrono::NaiveDate::from_ymd_opt(year, month, day).unwrap().and_hms_opt(0, 0, 0).unwrap())
    }

    fn package(until: SimInstant, name: f64, halved: bool, clause: f64) -> Package {
        let agreed = at(2026, 7, 1);
        Package { who: 1, agreed, from: agreed, until, name, halved, clause, ended: None, bought: None }
    }

    /// Worked by hand: a club earning £200m pays the usual man £4m a year. Sacked with two
    /// years of 365.25 days to go he is owed £8m, or £4m on half terms, and never more than
    /// two years' pay. At a quarter, another club pays £2m for him.
    #[test]
    fn the_sums_are_the_ones_on_paper() {
        let revenue = 20_000_000_000; // pence
        let now = at(2027, 1, 1);
        let two_years = SimInstant::from_seconds(now.seconds() + 2 * 365 * DAY + DAY / 2);
        let plain = package(two_years, 0.0, false, 0.25);
        assert_eq!(plain.yearly(revenue), 400_000_000);
        assert_eq!(plain.payoff(revenue, now), 800_000_000);
        assert_eq!(package(two_years, 0.0, true, 0.25).payoff(revenue, now), 400_000_000);
        assert_eq!(plain.compensation(revenue, now), 200_000_000);
        let long = SimInstant::from_seconds(now.seconds() + 4 * 365 * DAY + DAY);
        assert_eq!(package(long, 0.0, false, 0.25).payoff(revenue, now), 800_000_000);
        // Run out, it owes nobody anything.
        let over = package(now, 0.0, false, 0.25);
        assert_eq!((over.payoff(revenue, now), over.compensation(revenue, now), over.dearness(now)), (0, 0, 0.0));
        // Ten points of name are e^0.3 = 1.349859 times the pay, and past twenty no more.
        assert_eq!(package(two_years, 10.0, false, 0.25).yearly(revenue), 539_943_523);
        assert_eq!(scale(35.0), scale(20.0));
        // Two years at 2% of income are 4% of it: as dear as a pay-off gets.
        assert!((plain.dearness(now) - 1.0).abs() < 1e-12);
        assert!((package(two_years, 0.0, true, 0.25).dearness(now) - 0.5).abs() < 1e-12);
    }

    /// Over many clubs the contracts run as long as §5.21 says and the clauses have the mean
    /// and spread of Beta(2, 3): 2/5, and √(6/150) = 0.2.
    #[test]
    fn the_draws_have_their_spreads() {
        let rng = WorldRng::new(9);
        let from = at(2026, 7, 1);
        let all: Vec<Package> = (0..20_000).map(|k| Package::new(&rng, TeamId(k), 1, from, from, 0.0)).collect();
        let n = all.len() as f64;
        for (k, p) in SEASONS.iter().enumerate() {
            let until = crate::staff::term(from, k as u16 + 1);
            let share = all.iter().filter(|x| x.until == until).count() as f64 / n;
            assert!((share - p).abs() < 5.0 * (p * (1.0 - p) / n).sqrt(), "{k}: {share}");
        }
        let halved = all.iter().filter(|x| x.halved).count() as f64 / n;
        assert!((halved - HALVED).abs() < 5.0 * (HALVED * (1.0 - HALVED) / n).sqrt());
        let mean = all.iter().map(|x| x.clause).sum::<f64>() / n;
        let sd = (all.iter().map(|x| (x.clause - mean).powi(2)).sum::<f64>() / n).sqrt();
        assert!((mean - 0.4).abs() < 5.0 * 0.2 / n.sqrt() && (sd - 0.2).abs() < 0.005, "{mean} {sd}");
    }

    /// A career opens in the middle of its managers' contracts. If a man is equally likely to
    /// be in any season of his, one of n seasons has 1, 2 … n of them left alike, so the
    /// chance of k left is Σ p(n)/n over n ≥ k: 0.5250, 0.3250, 0.1250 and 0.0250.
    #[test]
    fn a_career_opens_part_way_through_them() {
        let rng = WorldRng::new(4);
        let now = at(2026, 8, 10);
        let n = 20_000;
        let mut left = [0; 4];
        for k in 0..n {
            let until = Package::running(&rng, TeamId(k), 1, now, 0.0).until;
            left[(1..=4).position(|s| crate::contract::expiry(now, s) == until).unwrap()] += 1;
        }
        for (count, p) in left.into_iter().zip([0.525, 0.325, 0.125, 0.025_f64]) {
            assert!((f64::from(count) / n as f64 - p).abs() < 5.0 * (p * (1.0 - p) / n as f64).sqrt(), "{left:?}");
        }
    }
}
