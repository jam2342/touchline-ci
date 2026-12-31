//! What a club builds with its spare money: its training ground and its academy (spec 09
//! §5.1 and §5.7, planning/m7-facilities-plan.md), and new stands at its ground. Pure
//! arithmetic and the books' side of it; `world::facilities` supplies the days and the clubs.
//!
//! A club opens with what is usual for its size, worth 1, and its running costs keep that
//! up. What it builds comes on top and wears out. What counts is how it stands against
//! the other clubs of its world: everybody builds, and what was modern becomes ordinary.
//! So the effects of all the clubs together always come to nothing, and the growth fitted
//! without facilities keeps its mean.

use std::collections::BTreeMap;

use chrono::{Datelike, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use super::FinanceError;
use super::books::{Books, Schedule};
use super::command::Command;
use super::ledger::{ClubId, Currency, Line, Reason, Receipt, Request};
use super::money::Pence;

/// The facilities model new careers get with `--facilities`. Model 1's ground was only an
/// asset in the books, and model 2's boards put by for a stand before asking if they needed
/// one, and measured what they built as model 1's did.
pub const MODEL: u8 = 3;
/// From this model the ground's half of September's money is put by for new stands.
pub const STANDS: u8 = 2;
/// From this model a board asks whether a stand would pay before it puts anything by, and
/// buildings are measured with `COMMON_3`.
pub const ASKS: u8 = 3;

/// Where a club's grounds, training ground and academy sit in the chart.
const BUILDINGS: u16 = 1300;
/// What the usual training ground is worth at a club, and the usual academy's buildings, in
/// percent of its yearly income when the career opens (a *prior*: a Category 1 complex
/// costs 20 to 30 million euros, at clubs with about 200 million a year).
const WORTH_PERCENT: f64 = 12.0;
/// A pitch costs what it costs, whoever lays it: everybody's buildings are measured with
/// this much of the mean club's on top (a *prior*). Without it a club that earns £1m a year
/// and sells one player for £2m would stand ten times above its size.
const COMMON: f64 = 0.5;
/// The same from model 3, when the mean club's usual comes to six tenths of a year's income:
/// nearer to what training grounds cost (Leicester's was £95m, on about £200m a year), and
/// small clubs that sold a player no longer pass everybody.
const COMMON_3: f64 = 4.0;
/// How much of what was added is gone a year later (a *prior*: ten to fifteen years' life).
const WEAR: f64 = 0.08;
/// A building opens this many months after it is paid for: September's in July.
const BUILDS: u32 = 10;
/// The part of September's money that goes into the ground itself, in thousandths (a
/// *prior*: Premier League clubs' £2.2bn in five years was mostly stands).
const GROUND: i128 = 500;
/// What the best training ground adds to a professional's growth, and the best academy to a
/// boy's (spec 09 §5.7's `f_fac`: a tenth either way; half of it for men, a *prior*).
pub const TRAINS: f64 = 0.05;
pub const TEACHES: f64 = 0.10;
/// What a new seat costs in £: this much anywhere, and this much more at a club that earns
/// `GRAND` a year or above (a *prior* between real stands: £8,900 a seat at Wrexham, £11,400
/// at Anfield Road, £22,600 at the Etihad with all that is round it).
const SEAT: (f64, f64) = (6_000.0, 8_000.0);
const GRAND: f64 = 200e6;
/// The smallest stand worth the builders, and the largest there is land for, in thousandths
/// of the ground as it is.
pub const STAND: (u32, u32) = (100, 250);
/// A stand opens on the second 1 July after it is ordered: two summers and a winter's work.
const STAND_YEARS: i32 = 2;

/// What a club may build.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Site {
    Training,
    Academy,
    Ground,
}

impl Site {
    /// The two that change how players grow.
    pub const ALL: [Site; 2] = [Site::Training, Site::Academy];

    pub fn title(self) -> &'static str {
        match self {
            Site::Training => "training ground",
            Site::Academy => "academy",
            Site::Ground => "ground",
        }
    }
}

/// Money put into a club's training ground, academy and ground on one day.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Works {
    pub club: ClubId,
    #[serde(with = "super::date")]
    pub date: NaiveDate,
    pub training: Pence,
    pub academy: Pence,
    /// Put by for its next stand (from model `STANDS`).
    #[serde(default, skip_serializing_if = "nothing")]
    pub ground: Pence,
    /// Asked for by the manager, out of his squad budget.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asked: bool,
}

fn nothing(amount: &Pence) -> bool {
    amount.is_zero()
}

/// New seats at a club's ground, paid for out of what it has put by.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Stand {
    pub club: ClubId,
    #[serde(with = "super::date")]
    pub date: NaiveDate,
    pub seats: u32,
    pub cost: Pence,
    /// Ordered by the manager and not by the board.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub asked: bool,
}

impl Stand {
    /// The first season it is open.
    pub fn season(&self) -> u16 {
        let summer = NaiveDate::from_ymd_opt(self.date.year(), 7, 1).expect("a date");
        (self.date.year() + STAND_YEARS - i32::from(self.date < summer)) as u16
    }
}

/// What `seats` new seats cost a club that earned `income` pence a year when the career
/// opened, in pence.
pub fn stand_cost(income: i128, seats: u32) -> i128 {
    let pounds = SEAT.0 + SEAT.1 * (income as f64 / 100.0 / GRAND).clamp(0.0, 1.0);
    i128::from(seats) * (pounds * 100.0).round() as i128
}

impl Works {
    fn key(&self) -> String {
        format!("works/{}/{}{}", self.club, self.date, if self.asked { "/asked" } else { "" })
    }

    pub fn total(&self) -> i128 {
        Site::ALL.into_iter().chain([Site::Ground]).map(|site| self.part(site)).sum()
    }

    /// The first day it is in use.
    pub fn opens(&self) -> NaiveDate {
        self.date.checked_add_months(Months::new(BUILDS)).expect("a date")
    }

    fn part(&self, site: Site) -> i128 {
        i128::from(match site {
            Site::Training => self.training,
            Site::Academy => self.academy,
            Site::Ground => self.ground,
        }.pence())
    }
}

/// September's money in three: the ground, the training ground and the academy, whose part
/// of the last two is `academy` thousandths. The parts add up to `money` to the penny. A
/// club with nothing to build at its ground (`needs`) puts it all into the other two.
pub fn split(money: i128, academy: u16, needs: bool) -> (i128, i128, i128) {
    let ground = if needs { money * GROUND / 1_000 } else { 0 };
    let boys = (money - ground) * i128::from(academy.min(1_000)) / 1_000;
    (ground, money - ground - boys, boys)
}

/// What every club of a world has built, and its size when the career opened. The world
/// keeps a copy beside the books', because its players' growth is replayed before the books
/// are rebuilt.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Facilities {
    model: u8,
    income: BTreeMap<ClubId, i128>,
    built: BTreeMap<ClubId, Vec<Works>>,
    stands: BTreeMap<ClubId, Vec<Stand>>,
}

impl Facilities {
    /// From the saved commands: a club's first schedule says what it earns a year.
    pub fn read<'a>(commands: impl IntoIterator<Item = &'a Command>) -> Facilities {
        let mut out = Facilities::default();
        for command in commands {
            match command {
                Command::Schedule { schedule } => out.size(schedule),
                Command::Works { works } => out.add(*works),
                Command::Stand { stand } => out.order(*stand),
                _ => {}
            }
        }
        out
    }

    /// Measured as facilities model `model` does.
    pub(crate) fn of_model(self, model: u8) -> Facilities {
        Facilities { model, ..self }
    }

    /// A club's size is what its first schedule plans to earn.
    pub(super) fn size(&mut self, schedule: &Schedule) {
        self.income.entry(schedule.club).or_insert_with(|| schedule.revenue());
    }

    pub fn add(&mut self, works: Works) {
        self.built.entry(works.club).or_default().push(works);
    }

    pub fn order(&mut self, stand: Stand) {
        self.stands.entry(stand.club).or_default().push(stand);
    }

    pub fn stands(&self, club: ClubId) -> &[Stand] {
        self.stands.get(&club).map_or(&[][..], Vec::as_slice)
    }

    /// The seats a club has added by `season`.
    pub fn added(&self, club: ClubId, season: u16) -> u32 {
        self.stands(club).iter().filter(|s| s.season() <= season).map(|s| s.seats).sum()
    }

    /// What it has put by for its ground and not spent on a stand, in pence.
    pub fn saved(&self, club: ClubId) -> i128 {
        self.built(club).iter().map(|w| w.part(Site::Ground)).sum::<i128>()
            - self.stands(club).iter().map(|s| i128::from(s.cost.pence())).sum::<i128>()
    }

    pub fn clubs(&self) -> impl Iterator<Item = ClubId> {
        self.income.keys().copied()
    }

    pub fn income(&self, club: ClubId) -> i128 {
        self.income.get(&club).copied().unwrap_or(0)
    }

    pub fn built(&self, club: ClubId) -> &[Works] {
        self.built.get(&club).map_or(&[][..], Vec::as_slice)
    }

    /// What a club has on `day` against what is usual for its size, 1 at the opening: its
    /// own, kept up, and what it has added since, less the wear.
    pub fn stock(&self, club: ClubId, site: Site, day: NaiveDate) -> f64 {
        let mean = self.income.values().sum::<i128>() as f64 / self.income.len().max(1) as f64;
        let common = if self.model >= ASKS { COMMON_3 } else { COMMON };
        let usual = (self.income(club) as f64 + common * mean) * WORTH_PERCENT / 100.0;
        let added: f64 = self.built(club).iter().filter(|w| w.opens() <= day).map(|w| {
            let years = (day - w.opens()).num_days() as f64 / 365.25;
            w.part(site) as f64 / usual.max(1.0) * libm::exp(years * libm::log(1.0 - WEAR))
        }).sum();
        1.0 + added
    }

    /// How each club stands on `day` against the others, from about -1 to 1. They add up to
    /// nothing. Twice what is usual is worth three quarters of the way to the best.
    pub fn standing(&self, site: Site, day: NaiveDate) -> BTreeMap<ClubId, f64> {
        let logs: Vec<(ClubId, f64)> =
            self.clubs().map(|club| (club, libm::log(self.stock(club, site, day)) / std::f64::consts::LN_2)).collect();
        let mean = |values: &[(ClubId, f64)]| values.iter().map(|(_, v)| v).sum::<f64>() / values.len().max(1) as f64;
        let usual = mean(&logs);
        let bent: Vec<(ClubId, f64)> = logs.iter().map(|&(club, log)| (club, libm::tanh(log - usual))).collect();
        let middle = mean(&bent);
        bent.into_iter().map(|(club, v)| (club, v - middle)).collect()
    }
}

impl Books {
    /// Pay for `works`. The same again changes nothing.
    pub(super) fn build(&mut self, works: Works) -> Result<Receipt, FinanceError> {
        for part in [works.training, works.academy, works.ground] {
            if part.pence() < 0 {
                return Err(FinanceError::NotPositive(part));
            }
        }
        let total = works.training.checked_add(works.academy)?.checked_add(works.ground)?;
        let receipt = self.post(Request {
            key: works.key(),
            club: works.club,
            currency: Currency::Gbp,
            effective: works.date,
            reason: Reason::Payment,
            memo: format!(
                "{}{} into the training ground and {} into the academy",
                if works.ground.is_zero() { String::new() } else { format!("{} for the ground, ", works.ground) },
                works.training, works.academy,
            ),
            lines: vec![Line::debit(BUILDINGS, total), Line::credit(super::chart::CASH, total)],
            reverses: None,
        })?;
        if !receipt.retry {
            self.facilities.add(works);
        }
        Ok(receipt)
    }

    /// Order a stand out of what the club has put by, which must cover it. The same again
    /// changes nothing.
    pub(super) fn raise_stand(&mut self, stand: Stand) -> Result<bool, FinanceError> {
        self.ledger().opened(stand.club).ok_or(FinanceError::NotOpen(stand.club))?;
        if self.facilities.stands(stand.club).contains(&stand) {
            return Ok(false);
        }
        if stand.seats == 0 || stand.cost.pence() <= 0 || i128::from(stand.cost.pence()) > self.facilities.saved(stand.club) {
            return Err(FinanceError::NotPutBy(stand.club));
        }
        self.facilities.order(stand);
        Ok(true)
    }

    /// What each club has built since the books opened (`Command::Works`).
    pub fn works(&self, club: ClubId) -> &[Works] {
        self.facilities.built(club)
    }

    /// How the club's September money is shared between its training ground and its academy
    /// on `day`: the academy's part in thousandths, once its manager has said.
    pub fn leaning(&self, club: ClubId, day: NaiveDate) -> Option<u16> {
        self.leanings.get(&club)?.iter().rev().find(|(from, _)| *from <= day).map(|&(_, part)| part)
    }

    pub(super) fn lean(&mut self, club: ClubId, date: NaiveDate, academy: u16) -> Result<bool, FinanceError> {
        self.ledger().opened(club).ok_or(FinanceError::NotOpen(club))?;
        if academy > 1_000 {
            return Err(FinanceError::BadShare(club));
        }
        let said = self.leanings.entry(club).or_default();
        if said.last() == Some(&(date, academy)) {
            return Ok(false);
        }
        said.retain(|(from, _)| *from != date);
        said.push((date, academy));
        Ok(true)
    }
}

#[cfg(test)]
mod tests;
