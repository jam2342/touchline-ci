//! The registration-asset register (spec 07 §5.2; finance plan, "The deal from both
//! sides"): one entry per player a club has paid for, amortised straight line by the month,
//! a part month by its days, until the contract ends or 60 months from acquisition. It is
//! separate from the pooled balance an opening pack puts on 1200 and 1210.

use std::collections::BTreeMap;

use chrono::{Datelike, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use super::books::Books;
use super::deal::{Entry, SellOn};
use super::ledger::{ClubId, Currency, Line, Reason, Request};
use super::money::Pence;
use super::FinanceError;

/// The longest a registration is amortised over, from the day it was acquired.
pub const CAP_MONTHS: u32 = 60;
const AMORTISATION: u16 = 5300;
const COST: u16 = 1200;
const AMORTISED: u16 = 1210;
const DISPOSALS: u16 = 4400;

/// A registration the club already carried on 1200 and 1210 when it was entered in the
/// register: nothing is posted, the entry names its share of those balances.
#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Registration {
    pub key: String,
    pub club: ClubId,
    pub person: u64,
    #[serde(with = "super::date")]
    pub acquired: NaiveDate,
    /// The last day of the contract.
    #[serde(with = "super::date")]
    pub contract_end: NaiveDate,
    pub cost: Pence,
    /// What the books have amortised by the start of `from`; the rest is spread from there.
    pub amortised: Pence,
    #[serde(with = "super::date")]
    pub from: NaiveDate,
}

/// How a registration left the club.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Exit {
    Sold(NaiveDate),
    Released(NaiveDate),
}

/// One registration in the register.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Asset {
    pub key: String,
    pub club: ClubId,
    pub person: u64,
    pub acquired: NaiveDate,
    pub contract_end: NaiveDate,
    pub cost: Pence,
    /// The current spread: `base` was amortised by the start of `from`.
    pub from: NaiveDate,
    pub base: Pence,
    /// What the journals have amortised so far.
    pub posted: Pence,
    pub exit: Option<Exit>,
    /// Shares of the next sale owed to others, agreed when the club bought the player.
    pub sell_ons: Vec<SellOn>,
    /// Extensions applied, as (day, new contract end), so a retry is harmless.
    extensions: Vec<(NaiveDate, NaiveDate)>,
}

impl Asset {
    pub(super) fn new(registration: &Registration, sell_ons: Vec<SellOn>) -> Self {
        let r = registration;
        Self {
            key: r.key.clone(),
            club: r.club,
            person: r.person,
            acquired: r.acquired,
            contract_end: r.contract_end,
            cost: r.cost,
            from: r.from,
            base: r.amortised,
            posted: r.amortised,
            exit: None,
            sell_ons,
            extensions: Vec::new(),
        }
    }

    /// The first day with nothing left to amortise.
    pub fn amortised_by(&self) -> NaiveDate {
        let ends = self.contract_end.succ_opt().unwrap_or(NaiveDate::MAX);
        let cap = self.acquired.checked_add_months(Months::new(CAP_MONTHS)).unwrap_or(NaiveDate::MAX);
        ends.min(cap)
    }

    /// The amortisation due by the start of `day`: `floor(left × elapsed ÷ whole)`, both
    /// in months, so every full month is an equal share and the last penny falls by the end.
    pub fn amortised_at(&self, day: NaiveDate) -> Pence {
        let end = self.amortised_by();
        if day >= end {
            return self.cost;
        }
        if day <= self.from {
            return self.base;
        }
        let (elapsed, month) = months(self.from, day);
        let (whole, last) = months(self.from, end);
        let left = i128::from(self.cost.pence() - self.base.pence());
        // At most `left`, as `day` is before `end`.
        let share = left * elapsed * last / (whole * month);
        Pence::new(self.base.pence() + share as i64)
    }

    /// Cost less what the schedule has amortised by the start of `day`.
    pub fn book_value_at(&self, day: NaiveDate) -> Pence {
        Pence::new(self.cost.pence() - self.amortised_at(day).pence())
    }

    /// The journal that brings the books up to the start of `day`, if anything is due.
    fn charge(&self, day: NaiveDate) -> Option<Entry> {
        let charge = self.amortised_at(day).pence() - self.posted.pence();
        (charge > 0).then(|| {
            let charge = Pence::new(charge);
            let line = |line: Line| Line { player: Some(self.person), ..line };
            Entry::Post(Request {
                key: format!("amortisation/{}/{day}", self.key),
                club: self.club,
                currency: Currency::Gbp,
                // The last day charged.
                effective: day.pred_opt().map_or(self.from, |d| d.max(self.from)),
                reason: Reason::Amortisation,
                memo: format!("amortisation of {}", self.key),
                lines: vec![line(Line::debit(AMORTISATION, charge)), line(Line::credit(AMORTISED, charge))],
                reverses: None,
            })
        })
    }

    /// Amortise to `day` and take cost and amortisation off the books, the book value
    /// against the disposal account. Proceeds are recognised there separately.
    pub(super) fn disposal(&self, day: NaiveDate, key: String) -> Result<Vec<Entry>, FinanceError> {
        self.movable(day)?;
        let amortised = self.amortised_at(day);
        let value = self.book_value_at(day);
        let mut lines = vec![Line::credit(COST, self.cost)];
        if !amortised.is_zero() {
            lines.push(Line::debit(AMORTISED, amortised));
        }
        if !value.is_zero() {
            lines.push(Line::debit(DISPOSALS, value));
        }
        for line in &mut lines {
            line.player = Some(self.person);
        }
        let mut entries: Vec<Entry> = self.charge(day).into_iter().collect();
        entries.push(Entry::Post(Request {
            key,
            club: self.club,
            currency: Currency::Gbp,
            effective: day,
            reason: Reason::Transfer,
            memo: format!("{} leaves at a book value of {value}", self.key),
            lines,
            reverses: None,
        }));
        Ok(entries)
    }

    /// Whether the asset can change on `day`: still held, acquired, and not amortised past it.
    fn movable(&self, day: NaiveDate) -> Result<(), FinanceError> {
        let refuse = |why: &str| Err(FinanceError::BadRegistration(self.key.clone(), why.into()));
        if self.exit.is_some() {
            return refuse("the player has already left");
        }
        if day < self.from {
            return refuse("the day is before its current terms began");
        }
        if self.posted > self.amortised_at(day) {
            return refuse("the books are already amortised past that day");
        }
        Ok(())
    }
}

/// Months from `from` to a later `to`, as (days in months, days in the part month's month).
fn months(from: NaiveDate, to: NaiveDate) -> (i128, i128) {
    let anchor = |n: i32| from.checked_add_months(Months::new(n as u32)).expect("a date");
    let mut n = (to.year() - from.year()) * 12 + to.month() as i32 - from.month() as i32;
    if anchor(n) > to {
        n -= 1;
    }
    let length = i128::from((anchor(n + 1) - anchor(n)).num_days());
    (i128::from(n) * length + i128::from((to - anchor(n)).num_days()), length)
}

impl Books {
    /// Every registration ever entered, by key.
    pub fn assets(&self) -> impl Iterator<Item = &Asset> {
        self.transfers.assets.values()
    }

    pub fn asset(&self, key: &str) -> Option<&Asset> {
        self.transfers.assets.get(key)
    }

    /// What a club's held registrations make up of its balances: their cost, and what has
    /// been amortised of it. The rest of 1200 and 1210 is the opening's pooled balance.
    pub fn registered(&self, club: ClubId) -> (i128, i128) {
        self.assets()
            .filter(|a| a.club == club && a.exit.is_none())
            .fold((0, 0), |(cost, posted), a| (cost + i128::from(a.cost.pence()), posted + i128::from(a.posted.pence())))
    }

    /// What a club's held registrations amortise in the year from `day`.
    pub fn amortisation_ahead(&self, club: ClubId, day: NaiveDate) -> i128 {
        self.amortised_between(club, day, day.checked_add_months(Months::new(12)).unwrap_or(NaiveDate::MAX))
    }

    /// What a club's held registrations amortise from the start of `from` to the start of `to`.
    pub fn amortised_between(&self, club: ClubId, from: NaiveDate, to: NaiveDate) -> i128 {
        self.assets()
            .filter(|a| a.club == club && a.exit.is_none())
            .map(|a| i128::from(a.amortised_at(to).pence() - a.amortised_at(from).pence()))
            .sum()
    }

    /// The registration of `person` that some club still holds.
    pub fn held_asset(&self, person: u64) -> Option<&Asset> {
        self.assets().find(|a| a.person == person && a.exit.is_none())
    }

    /// Everybody's `held_asset` at once.
    pub fn held_assets(&self) -> BTreeMap<u64, &Asset> {
        let mut held = BTreeMap::new();
        for asset in self.assets().filter(|a| a.exit.is_none()) {
            held.entry(asset.person).or_insert(asset);
        }
        held
    }

    /// Enter a registration the club's balances already carry. The same entry again changes
    /// nothing (`Ok(false)`).
    pub fn register(&mut self, registration: &Registration) -> Result<bool, FinanceError> {
        let r = registration;
        if self.transfers.registrations.get(&r.key) == Some(r) {
            return Ok(false);
        }
        let refuse = |why: &str| Err(FinanceError::BadRegistration(r.key.clone(), why.into()));
        if r.key.is_empty() {
            return Err(FinanceError::MissingKey);
        }
        if self.asset(&r.key).is_some() {
            return Err(FinanceError::KeyConflict(r.key.clone()));
        }
        let opened = self.ledger().opened(r.club).ok_or(FinanceError::NotOpen(r.club))?;
        if r.from < opened {
            return Err(FinanceError::BeforeOpening { date: r.from, opened });
        }
        if !r.cost.is_positive() || r.amortised.is_negative() || r.amortised > r.cost {
            return refuse("cost must be positive and amortisation between nothing and cost");
        }
        if r.acquired > r.from || r.contract_end < r.acquired {
            return refuse("the dates are out of order");
        }
        if self.held_asset(r.person).is_some() {
            return refuse("the player is already registered");
        }
        let held = || self.assets().filter(|a| a.club == r.club && a.exit.is_none());
        let cost: i128 = held().map(|a| i128::from(a.cost.pence())).sum();
        let posted: i128 = held().map(|a| i128::from(a.posted.pence())).sum();
        if cost + i128::from(r.cost.pence()) > self.ledger().balance(r.club, COST)
            || posted + i128::from(r.amortised.pence()) > -self.ledger().balance(r.club, AMORTISED)
        {
            return refuse("the club's balances do not carry it");
        }
        self.transfers.registrations.insert(r.key.clone(), r.clone());
        self.transfers.assets.insert(r.key.clone(), Asset::new(r, Vec::new()));
        Ok(true)
    }

    /// Post each of the club's registrations up to the start of `day`. Nothing due changes
    /// nothing (`Ok(false)`).
    pub fn amortise(&mut self, club: ClubId, day: NaiveDate) -> Result<bool, FinanceError> {
        self.ledger().opened(club).ok_or(FinanceError::NotOpen(club))?;
        let held = self.assets().filter(|a| a.club == club && a.exit.is_none());
        let (keys, entries): (Vec<String>, Vec<Entry>) =
            held.filter_map(|a| Some((a.key.clone(), a.charge(day)?))).unzip();
        let changed = !entries.is_empty();
        self.commit(entries)?;
        for key in keys {
            let asset = self.transfers.assets.get_mut(&key).expect("just charged");
            asset.posted = asset.amortised_at(day);
        }
        Ok(changed)
    }

    /// A longer contract from `day`: the value left is spread afresh to the new end, within
    /// 60 months of acquisition.
    pub fn extend(&mut self, key: &str, day: NaiveDate, contract_end: NaiveDate) -> Result<bool, FinanceError> {
        let asset = self.asset(key).ok_or_else(|| FinanceError::UnknownKey(key.to_string()))?;
        if asset.extensions.contains(&(day, contract_end)) {
            return Ok(false);
        }
        asset.movable(day)?;
        if contract_end <= asset.contract_end || contract_end < day {
            return Err(FinanceError::BadRegistration(key.to_string(), "an extension must end later".into()));
        }
        let amortised = asset.amortised_at(day);
        self.commit(asset.charge(day).into_iter().collect())?;
        let asset = self.transfers.assets.get_mut(key).expect("found above");
        (asset.from, asset.base, asset.posted) = (day, amortised, amortised);
        asset.contract_end = contract_end;
        asset.extensions.push((day, contract_end));
        Ok(true)
    }

    /// Let a player go for nothing: the book value left is a loss, and any sell-on lapses.
    pub fn free_release(&mut self, key: &str, day: NaiveDate) -> Result<bool, FinanceError> {
        let asset = self.asset(key).ok_or_else(|| FinanceError::UnknownKey(key.to_string()))?;
        if asset.exit == Some(Exit::Released(day)) {
            return Ok(false);
        }
        let amortised = asset.amortised_at(day);
        self.commit(asset.disposal(day, format!("release/{key}"))?)?;
        let asset = self.transfers.assets.get_mut(key).expect("found above");
        (asset.posted, asset.exit) = (amortised, Some(Exit::Released(day)));
        Ok(true)
    }
}
