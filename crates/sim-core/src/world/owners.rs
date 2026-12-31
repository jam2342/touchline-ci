//! Clubs that change hands in a career (owners model 1, `planning/m7-owners-plan.md`;
//! `crate::finance::takeover` has the arithmetic and the books' record).
//!
//! On the 1st of each month an owner may put his club up for sale: more likely if he is a
//! fund near the end of its term, has put in more than he meant to, or cannot pay the
//! club's bills. Months later buyers come forward, the best offer from one who can pay is
//! agreed, and the league and the regulator look at him. If they pass him the club is his:
//! his wealth, his board's stance on spending and his patience with managers replace the
//! old owner's.
//!
//! Every step is a dated command in the books, and every draw comes from the seed, the
//! club and the day of the step before, so a career steps, skips and reloads alike.

#[cfg(test)]
use std::collections::BTreeMap;

use chrono::{Datelike, Days, Months, NaiveDate};
use serde::{Deserialize, Serialize};

use super::finance::{CashIndex, account_balances, to_pence};
use super::{DomainEvent, DomainEventKind, EventId, SimInstant, World, WorldError};
use crate::board::Owner as Seat;
use crate::finance::administration::watched;
use crate::finance::command::Command;
use crate::finance::owner::Owner;
use crate::finance::rules::insolvency;
use crate::finance::takeover::{self as rules, Bid, Step};
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::{RuleId, TeamId};

/// Takeovers' random stream: 1 the months an owner puts his club up for sale, 2 how long
/// he has had it when the career opens, 3 the days talks take, 4 who comes forward, 5 the
/// days he is looked at, 6 whether he passes.
const SUB_TAKEOVER: u16 = 0x0780;
const SELLS: u16 = 1;
const HELD: u16 = 2;
const TALKS: u16 = 3;
const BIDDERS: u16 = 4;
const REVIEW: u16 = 5;
const PASSES: u16 = 6;
/// What a club owes the bank, and what it has.
const BANK: [u16; 2] = [2100, 2105];
const CASH: u16 = 1000;
/// Fees still to come and to pay.
const FEES: [u16; 2] = [1110, 2010];

/// What the manager is told of his own club's sale.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum SaleNews {
    Listed,
    Agreed,
    Failed,
    Withdrawn,
    Sold,
}

/// A club's owner today.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerRow {
    pub club: u32,
    pub name: String,
    pub owner: Owner,
    /// Whole years he has had it.
    pub years: u32,
    /// What he has put in since the books opened or he took over, in pence.
    pub put_in: i128,
    pub sale: Option<SaleRow>,
}

/// A club up for sale.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SaleRow {
    #[serde(with = "crate::finance::date")]
    pub since: NaiveDate,
    pub failed: u8,
    pub bid: Option<Bid>,
}

/// A change of hands.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SoldRow {
    pub club: u32,
    pub name: String,
    #[serde(with = "crate::finance::date")]
    pub date: NaiveDate,
    pub from: Option<crate::finance::owner::OwnerKind>,
    pub to: Owner,
    /// What was paid for the shares, in pence; `None` if an administrator sold it.
    pub price: Option<i64>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnersView {
    /// Every club, by id.
    pub clubs: Vec<OwnerRow>,
    /// The newest first.
    pub sold: Vec<SoldRow>,
}

fn day_number(day: NaiveDate) -> u64 {
    day.num_days_from_ce() as u64
}

impl World {
    /// When clubs started to change hands, and under which model.
    pub fn owners_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Owners { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Let owners sell their clubs from the start of a new career.
    pub fn enable_owners(&mut self) -> Result<(), WorldError> {
        if self.owners_rule().is_some() {
            return Ok(());
        }
        let refuse = |why: &str| Err(WorldError::Finance(why.into()));
        if self.spending_rule().is_none() {
            return refuse("owners sell clubs whose boards approve every wage (--budgets enforce)");
        }
        if !self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.played.is_empty() {
            return refuse("sales of clubs can only be switched on for a new career");
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Owners { model: rules::MODEL },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// Whose board judges `team`'s manager at `at`: whoever has owned the club for
    /// `SEAT_DAYS`. Reviews are on Mondays and never run more than a week ahead of the
    /// books, so a review never misses a sale it should have read.
    pub(super) fn owner_at(&self, team: TeamId, at: SimInstant) -> Seat {
        let day = at.to_london().date();
        let sold = self.seats.get(&(team.0 as u32)).filter(|_| self.owners_rule().is_some());
        let nth = sold.map_or(0, |s| s.partition_point(|(date, _)| (day - *date).num_days() >= rules::SEAT_DAYS));
        let mut seat = self.drawn_owner(team, nth as u64);
        if let Some(&(_, ambition)) = nth.checked_sub(1).and_then(|k| sold?.get(k)) {
            seat.ambition = f64::from(ambition) / 1000.0;
        }
        seat
    }

    fn sale_draw(&self, club: u32, day: NaiveDate, kind: u16, nth: u32) -> f64 {
        self.rng.stream(SUB_TAKEOVER, u64::from(club), day_number(day), kind).unit(nth)
    }

    /// How many years `club`'s owner has had it on `day`.
    fn years_owned(&self, club: u32, owner: &Owner, day: NaiveDate) -> f64 {
        let books = self.books().expect("books");
        let days = |from: NaiveDate| (day - from).num_days() as f64 / 365.25;
        match books.owner_changes().iter().rev().find(|c| c.club == club) {
            Some(change) => days(change.date),
            None => {
                let opened = books.ledger().opened(club).unwrap_or(day);
                let stream = self.rng.stream(SUB_TAKEOVER, u64::from(club), 0, HELD);
                rules::years_held(owner.kind, stream.unit(0)) + days(opened)
            }
        }
    }

    /// Run the sales of clubs on `day`: who puts his up on the 1st, and the steps that fall
    /// due in the sales already under way.
    pub(super) fn trade_clubs(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        if self.owners_rule().is_none() {
            return Ok(());
        }
        let nation = self.country().nation;
        if rules::buyers(nation, 1).is_none() {
            return Ok(());
        }
        let books = self.books().expect("a career that posts has books");
        let under_way: Vec<_> = books.listings().copied().collect();
        for listing in under_way {
            let club = listing.club;
            let step = match listing.bid {
                Some(bid) if bid.decision > day => continue,
                Some(_) if self.sale_draw(club, listing.last, PASSES, 0) >= rules::FALLS_THROUGH => Step::Sold,
                Some(_) => self.no_sale(listing.failed),
                None => {
                    let talks = rules::triangular(self.sale_draw(club, listing.last, TALKS, 0), rules::TALKS);
                    if rules::after(listing.last, talks) > day {
                        continue;
                    }
                    match self.best_bid(club, nation, day, index)? {
                        Some(bid) => Step::Agreed { bid },
                        None => self.no_sale(listing.failed),
                    }
                }
            };
            self.post(Command::Ownership { club, date: day, step })?;
            if step == Step::Sold {
                let ambition = listing.bid.expect("sold to a bidder").owner.ambition;
                self.seats.entry(club).or_default().push((day, ambition));
            }
        }
        if day.day() == 1 { self.put_up_clubs(day) } else { Ok(()) }
    }

    fn no_sale(&self, failed: u8) -> Step {
        if failed + 1 >= rules::TRIES { Step::Withdrawn } else { Step::Failed }
    }

    /// The owners who decide to sell today.
    fn put_up_clubs(&mut self, day: NaiveDate) -> Result<(), WorldError> {
        let books = self.books().expect("books");
        let mut late: Vec<u32> = books.due_by(day - Months::new(1)).filter(|o| watched(o).is_some()).map(|o| o.club).collect();
        late.sort_unstable();
        late.dedup();
        let mut selling = Vec::new();
        for (club, owner) in books.owners() {
            if books.listing(club).is_some() || books.in_administration(club).is_some() {
                continue;
            }
            let put_in: i128 = books.funding(club).iter().map(|(_, a)| a).sum();
            let fatigue = owner.tolerance().map_or(0.0, |t| put_in as f64 / t);
            let years = self.years_owned(club, owner, day);
            let hazard = rules::hazard(owner.kind, years, fatigue, late.binary_search(&club).is_ok());
            if self.sale_draw(club, day, SELLS, 0) < rules::monthly(hazard) {
                selling.push(club);
            }
        }
        for club in selling {
            self.post(Command::Ownership { club, date: day, step: Step::Listed })?;
        }
        Ok(())
    }

    /// The best offer for `club` from whoever comes forward and can pay it: each has his own
    /// idea of what it is worth.
    fn best_bid(&self, club: u32, nation: &str, day: NaiveDate, index: &CashIndex) -> Result<Option<Bid>, WorldError> {
        let division = self.tier(club, day, index);
        let Some(mix) = rules::buyers(nation, division) else { return Ok(None) };
        let books = self.books().expect("books");
        let at = SimInstant::from_london(day.and_hms_opt(0, 0, 0).expect("midnight")).single().expect("midnight");
        let income = self.board_budget(club, at, index).revenue;
        let squad = self.squad_values(day, index).get(&club).copied().unwrap_or(0);
        let sum = |accounts: &[u16]| account_balances(books, club, accounts).iter().sum::<i128>();
        let net_debt = -(sum(&BANK) + sum(&FEES) + sum(&[CASH]));
        let year = day - Days::new(365);
        let support: i128 = books.funding(club).iter().filter(|(d, _)| *d > year).map(|(_, a)| a).sum();
        let multiple = rules::multiple(nation == crate::market::country::ENGLAND.nation, division);
        let draw = |n: u32| self.sale_draw(club, day, BIDDERS, n);
        let mut best: Option<(i128, Owner)> = None;
        for k in 0..rules::bidders(division, draw(0)) {
            let first = 1 + k * (insolvency::BUYER_DRAWS + 1);
            let owner = insolvency::buyer_from(mix, std::array::from_fn(|n| draw(first + n as u32)));
            let opinion = 1.0 + rules::OPINION * (2.0 * draw(first + insolvency::BUYER_DRAWS) - 1.0);
            let price = rules::price(multiple, income, squad, net_debt, opinion);
            if rules::can_pay(&owner, price, support) && best.is_none_or(|(most, _)| price > most) {
                best = Some((price, owner));
            }
        }
        let Some((price, owner)) = best else { return Ok(None) };
        let review = rules::triangular(self.sale_draw(club, day, REVIEW, 0), rules::REVIEW);
        Ok(Some(Bid { owner, price: to_pence(price)?, decision: rules::after(day, review) }))
    }

    /// Every club's owner, who is selling, and who has sold.
    pub fn owners(&self) -> Result<OwnersView, WorldError> {
        let books = self.books().filter(|_| self.owners_rule().is_some())
            .ok_or_else(|| WorldError::Finance("this career's clubs do not change hands (it was created without --owners)".into()))?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let name = |club: u32| state.clubs[&TeamId(u64::from(club))].name.clone();
        let today = self.now.to_london().date();
        let clubs = books.owners().map(|(club, owner)| OwnerRow {
            club,
            name: name(club),
            owner: *owner,
            years: self.years_owned(club, owner, today).floor() as u32,
            put_in: books.funding(club).iter().map(|(_, a)| a).sum(),
            sale: books.listing(club).map(|l| SaleRow { since: l.since, failed: l.failed, bid: l.bid }),
        }).collect();
        let sold = books.owner_changes().iter().rev().map(|c| SoldRow {
            club: c.club, name: name(c.club), date: c.date, from: c.from, to: c.to, price: c.price.map(|p| p.pence()),
        }).collect();
        Ok(OwnersView { clubs, sold })
    }

    /// The steps in the sale of the manager's club on the days the books posted between two
    /// instants.
    pub(super) fn sale_events(&self, from: SimInstant, to: SimInstant) -> Vec<DomainEvent> {
        let (Some(books), Some(managed)) = (
            self.books().filter(|_| self.owners_rule().is_some()),
            self.matchday.as_ref().and_then(|s| s.managed_at(to)),
        ) else {
            return Vec::new();
        };
        let days = from.to_london().date()..to.to_london().date();
        let steps = books.log().iter().rev().map_while(|command| {
            // The log is in the order of its days, near enough to stop a month behind.
            (command.latest_day() == NaiveDate::MIN || command.latest_day() + Days::new(31) >= days.start).then_some(command)
        });
        let mut out: Vec<DomainEvent> = steps.filter_map(|command| {
            let Command::Ownership { club, date, step } = command else { return None };
            if u64::from(*club) != managed.0 || !days.contains(date) {
                return None;
            }
            let at = SimInstant::from_london(date.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon");
            let news = match step {
                Step::Listed => SaleNews::Listed,
                Step::Agreed { .. } => SaleNews::Agreed,
                Step::Failed => SaleNews::Failed,
                Step::Withdrawn => SaleNews::Withdrawn,
                Step::Sold => SaleNews::Sold,
            };
            Some(DomainEvent {
                id: EventId(super::SALE_EVENT_BASE + at.seconds() as u64),
                at,
                kind: DomainEventKind::ClubSale { club: managed, news },
            })
        }).collect();
        out.reverse();
        out
    }

    /// The seats the books' record gives, to check those kept beside it.
    #[cfg(test)]
    fn seats_in_books(&self) -> BTreeMap<u32, Vec<(NaiveDate, u16)>> {
        let mut out: BTreeMap<u32, Vec<(NaiveDate, u16)>> = BTreeMap::new();
        for change in self.books().expect("books").owner_changes() {
            out.entry(change.club).or_default().push((change.date, change.to.ambition));
        }
        out
    }
}

#[cfg(test)]
mod tests;
