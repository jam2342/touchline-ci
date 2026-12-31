//! Squad-cost rules (finance plan, step F8), in observation only: typed inputs in, a full
//! working out. Nothing here is English. Each league's module owns its dated rule rows and
//! its arithmetic and returns the shared [`Working`], so another authority is a new module.
//! Follows [the rule review](../../../../../planning/m5-finance-rules.md).

use std::cmp::Ordering;
use std::collections::BTreeSet;

use chrono::NaiveDate;

use super::money::Pence;
use super::FinanceError;

pub mod bundesliga;
pub mod championship;
pub mod dncg;
pub mod dritte_liga;
pub mod ifr;
pub mod insolvency;
pub mod laliga;
pub mod noif;
pub mod premier_league;
pub mod spending_limit;
pub mod ssr;
pub mod uefa;

/// Basis points in a whole.
pub const WHOLE: u32 = 10_000;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum RuleError {
    #[error("the input `{0}` is missing")]
    Missing(&'static str),
    #[error("`{name}` was known on {known_on}, after the assessment on {assessed}")]
    Unseen { name: String, known_on: NaiveDate, assessed: NaiveDate },
    #[error("the input `{0}` cannot be negative")]
    Negative(&'static str),
    #[error("the input `{0}` is outside what this season's rule allows")]
    OutOfRange(&'static str),
    #[error("the key {0} appears twice")]
    Duplicate(String),
    #[error(transparent)]
    Money(#[from] FinanceError),
}

/// A value and the day it became known, so a later fact cannot change an earlier test.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Known<T> {
    pub value: T,
    pub known_on: NaiveDate,
}

/// A money input; `None` is missing, never zero.
pub type Money = Option<Known<Pence>>;

/// A permitted adjustment or relief, with the clause and evidence it rests on.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Adjustment {
    pub key: String,
    pub clause: String,
    pub amount: Pence,
}

/// A figure from a rule row. `unverified` says what the review has not confirmed.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Figure<T> {
    pub value: T,
    pub clause: &'static str,
    pub unverified: Option<&'static str>,
}

/// Whose figures these are. Only a ruling decides anything.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Standing {
    Estimate,
    Filed,
    Ruled,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Finding {
    /// Inside every threshold.
    Within,
    /// Over a threshold that carries no sporting sanction of its own.
    Over { by: Pence },
    /// A published formula gives the points.
    Points { over: Pence, points: u64 },
    /// Someone must decide what follows; `range` lists what it may be.
    Referred { over: Pence, range: &'static [&'static str] },
    /// The inputs must be adjudicated before the test says anything.
    Adjudicate { reason: &'static str },
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Outcome {
    Estimate(Finding),
    Filed(Finding),
    Ruled(Finding),
}

impl Outcome {
    pub fn new(standing: Standing, finding: Finding) -> Self {
        match standing {
            Standing::Estimate => Self::Estimate(finding),
            Standing::Filed => Self::Filed(finding),
            Standing::Ruled => Self::Ruled(finding),
        }
    }

    pub fn finding(&self) -> Finding {
        match *self {
            Self::Estimate(f) | Self::Filed(f) | Self::Ruled(f) => f,
        }
    }
}

/// A cost over a revenue, kept as the two amounts so that no threshold is decided by a
/// rounded figure.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Ratio {
    cost: Pence,
    revenue: Pence,
}

impl Ratio {
    /// `None` when revenue is not positive: there is no percentage, and no automatic pass.
    pub fn new(cost: Pence, revenue: Pence) -> Option<Self> {
        revenue.is_positive().then_some(Self { cost, revenue })
    }

    /// The ratio against a threshold in basis points, cross-multiplied.
    pub fn compare(&self, bps: u32) -> Ordering {
        let cost = i128::from(self.cost.pence()) * i128::from(WHOLE);
        cost.cmp(&(i128::from(self.revenue.pence()) * i128::from(bps)))
    }

    /// Whole basis points, rounded down. For display only.
    pub fn basis_points(&self) -> i128 {
        (i128::from(self.cost.pence()) * i128::from(WHOLE))
            .div_euclid(i128::from(self.revenue.pence()))
    }
}

/// One line of a calculation.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Line {
    pub name: String,
    pub amount: Pence,
    pub clause: String,
    /// False for a line shown but left out of the totals.
    pub counted: bool,
    pub unverified: Option<&'static str>,
}

impl Line {
    pub fn new(name: impl Into<String>, amount: Pence, clause: impl Into<String>) -> Self {
        Self { name: name.into(), amount, clause: clause.into(), counted: true, unverified: None }
    }

    pub fn flagged(mut self, unverified: Option<&'static str>) -> Self {
        self.unverified = unverified;
        self
    }
}

/// A share of revenue and the largest cost that stays inside it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Threshold {
    pub name: &'static str,
    pub bps: u32,
    pub limit: Pence,
    pub clause: &'static str,
    pub unverified: Option<&'static str>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Period {
    pub name: &'static str,
    pub from: NaiveDate,
    pub to: NaiveDate,
}

impl Period {
    pub fn holds(&self, date: NaiveDate) -> bool {
        self.from <= date && date <= self.to
    }
}

/// Everything a test looked at and what it concluded.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Working {
    pub source: &'static str,
    /// The calendar year the season starts in.
    pub season: u16,
    pub assessed: NaiveDate,
    /// The dated periods the rule names; empty where the review gives none.
    pub periods: Vec<Period>,
    pub lines: Vec<Line>,
    pub ratio: Option<Ratio>,
    pub thresholds: Vec<Threshold>,
    pub outcome: Outcome,
    pub reason: String,
    /// Parts of the rule this calculation leaves out, so none is silently assumed.
    pub not_covered: &'static [&'static str],
}

impl Working {
    pub fn line(&self, name: &str) -> Option<Pence> {
        self.lines.iter().find(|l| l.name == name).map(|l| l.amount)
    }

    /// What this working rests on that nobody has confirmed.
    pub fn unverified(&self) -> BTreeSet<&'static str> {
        let lines = self.lines.iter().filter_map(|l| l.unverified);
        lines.chain(self.thresholds.iter().filter_map(|t| t.unverified)).collect()
    }
}

pub(crate) const fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    match NaiveDate::from_ymd_opt(year, month, day) {
        Some(date) => date,
        None => panic!("a rule row names a day that does not exist"),
    }
}

/// The value of a required input, refused if it was not yet known.
pub(crate) fn need<'a, T>(
    name: &'static str,
    input: &'a Option<Known<T>>,
    assessed: NaiveDate,
) -> Result<&'a T, RuleError> {
    let known = input.as_ref().ok_or(RuleError::Missing(name))?;
    seen(name, known, assessed)
}

pub(crate) fn seen<'a, T>(
    name: &str,
    known: &'a Known<T>,
    assessed: NaiveDate,
) -> Result<&'a T, RuleError> {
    if known.known_on > assessed {
        let name = name.to_string();
        return Err(RuleError::Unseen { name, known_on: known.known_on, assessed });
    }
    Ok(&known.value)
}

/// A required amount that cannot be negative, added to the working.
pub(crate) fn cost(
    lines: &mut Vec<Line>,
    name: &'static str,
    input: &Money,
    assessed: NaiveDate,
    clause: &'static str,
) -> Result<Pence, RuleError> {
    let amount = *need(name, input, assessed)?;
    if amount.is_negative() {
        return Err(RuleError::Negative(name));
    }
    lines.push(Line::new(name, amount, clause));
    Ok(amount)
}

/// Adds each adjustment to the working once and returns their sum.
pub(crate) fn adjust(
    lines: &mut Vec<Line>,
    name: &'static str,
    input: &Option<Vec<Known<Adjustment>>>,
    assessed: NaiveDate,
) -> Result<Pence, RuleError> {
    let list = input.as_ref().ok_or(RuleError::Missing(name))?;
    let mut keys = BTreeSet::new();
    let mut amounts = Vec::with_capacity(list.len());
    for known in list {
        let item = seen(&known.value.key, known, assessed)?;
        if !keys.insert(item.key.as_str()) {
            return Err(RuleError::Duplicate(item.key.clone()));
        }
        lines.push(Line::new(format!("{name}: {}", item.key), item.amount, item.clause.clone()));
        amounts.push(item.amount);
    }
    Ok(Pence::sum(amounts)?)
}

/// An exact amount in ten-thousandths of a penny, rounded down to a penny.
pub(crate) fn floor_pence(scaled: i128) -> Result<Pence, RuleError> {
    let pence = scaled.div_euclid(i128::from(WHOLE));
    i64::try_from(pence).map(Pence::new).map_err(|_| RuleError::Money(FinanceError::Overflow))
}

/// The same, rounded up, so that an excess of part of a penny never shows as nothing.
pub(crate) fn ceil_pence(scaled: i128) -> Result<Pence, RuleError> {
    floor_pence(scaled + i128::from(WHOLE) - 1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_ratio_is_compared_exactly_and_never_over_nothing() {
        // 85p of £1.00 is 85%; a penny more is over it, though it displays the same way.
        let at = Ratio::new(Pence::new(85_000_000), Pence::new(100_000_000)).unwrap();
        assert_eq!(at.compare(8_500), Ordering::Equal);
        let over = Ratio::new(Pence::new(85_000_001), Pence::new(100_000_000)).unwrap();
        assert_eq!(over.compare(8_500), Ordering::Greater);
        assert_eq!(over.basis_points(), 8_500);
        assert_eq!(Ratio::new(Pence::new(1), Pence::ZERO), None);
        assert_eq!(Ratio::new(Pence::ZERO, Pence::new(-1)), None);
    }

    #[test]
    fn rounding_to_pence_goes_the_way_it_says() {
        assert_eq!(floor_pence(-1).unwrap(), Pence::new(-1));
        assert_eq!(floor_pence(9_999).unwrap(), Pence::ZERO);
        assert_eq!(ceil_pence(1).unwrap(), Pence::new(1));
        assert!(floor_pence(i128::MAX / 2).is_err());
    }
}
