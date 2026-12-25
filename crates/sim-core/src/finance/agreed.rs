//! Contracts agreed before they start (market model 10, `planning/m5-market-plan.md`, step
//! T10): a player in the last months of his deal signs for another club from the day after
//! it ends. The books keep the agreement, because it commits the club to a wage and an
//! agent's fee it does not pay yet. No fee passes between the clubs. When the day comes the
//! signing is a `Deal` with no instalments.

use chrono::{Months, NaiveDate};
use serde::{Deserialize, Serialize};

use super::FinanceError;
use super::books::Books;
use super::deal::abroad;
use super::ledger::ClubId;
use super::money::Pence;

/// How long before a contract ends its player may sign with somebody else (RSTP art. 18(3)).
pub const MONTHS: u32 = 6;

/// A contract that starts when its player's present one has run out.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Agreed {
    pub person: u64,
    /// The club he leaves, and the one he joins: `deal::ABROAD` for any abroad.
    pub from: ClubId,
    pub to: ClubId,
    #[serde(with = "super::date")]
    pub date: NaiveDate,
    /// Its first day and its last.
    #[serde(with = "super::date")]
    pub starts: NaiveDate,
    #[serde(with = "super::date")]
    pub until: NaiveDate,
    /// £ a week.
    pub weekly: u32,
    /// What the agent is owed once it starts, and when he is paid.
    pub agent: Pence,
    #[serde(with = "super::date")]
    pub due: NaiveDate,
}

impl Agreed {
    /// Whether it is signed on `day` and still to start.
    pub fn waits(&self, day: NaiveDate) -> bool {
        self.date <= day && day < self.starts
    }

    fn check(&self) -> Result<(), FinanceError> {
        let refuse = |why: &str| Err(FinanceError::BadDeal(format!("agreed/{}/{}", self.person, self.date), why.into()));
        if self.from == self.to || abroad(self.from) {
            return refuse("he leaves a club here for another");
        }
        if self.date >= self.starts || self.date < self.starts.checked_sub_months(Months::new(MONTHS)).expect("a date") {
            return refuse("he may sign for another club in the last six months of his contract");
        }
        if self.until < self.starts || self.due < self.starts || self.agent.is_negative() {
            return refuse("a term falls before it starts");
        }
        Ok(())
    }
}

impl Books {
    /// Keep an agreement. The same one again changes nothing (`Ok(false)`).
    pub(super) fn agree(&mut self, agreed: &Agreed) -> Result<bool, FinanceError> {
        agreed.check()?;
        let refuse = |why: &str| Err(FinanceError::BadDeal(format!("agreed/{}/{}", agreed.person, agreed.date), why.into()));
        self.ledger().opened(agreed.from).ok_or(FinanceError::NotOpen(agreed.from))?;
        if !abroad(agreed.to) {
            self.ledger().opened(agreed.to).ok_or(FinanceError::NotOpen(agreed.to))?;
        }
        let his = self.agreements.entry(agreed.person).or_default();
        match his.last() {
            Some(last) if last == agreed => return Ok(false),
            Some(last) if last.starts >= agreed.starts => return refuse("he has signed for somebody already"),
            _ => his.push(*agreed),
        }
        Ok(true)
    }

    /// What `person` has signed and not started by `day`.
    pub fn agreed(&self, person: u64, day: NaiveDate) -> Option<&Agreed> {
        self.agreements.get(&person)?.iter().rev().find(|a| a.waits(day))
    }

    /// Every agreement, by player, the earliest first.
    pub fn agreements(&self) -> impl Iterator<Item = &Agreed> {
        self.agreements.values().flatten()
    }

    /// What `club` has agreed by `day` and not started: the men it is to have, and those it
    /// is to lose.
    pub fn agreed_at(&self, club: ClubId, day: NaiveDate) -> (Vec<Agreed>, Vec<Agreed>) {
        let live = self.agreements().filter(|a| a.waits(day) && (a.to == club || a.from == club)).copied();
        live.partition(|a| a.to == club)
    }
}
