//! Late payment and administration in England in a career (regulation model 3, finance plan
//! step F11; `planning/rules/insolvency.md`, `crate::finance::rules::insolvency` for the
//! figures and `crate::finance::administration` for the books).
//!
//! A club that pays its squad, their tax or another club late registers nobody until it has
//! paid, which is read from its books and needs no order. The EFL counts the days: ten
//! bring a warning, twenty a fine and thirty three windows without a fee. A club a month or
//! more behind may go into administration on any 1st. It loses points, its old debts to
//! anybody but football and the bank are frozen, it signs nobody and sells to anybody, and
//! after one to nine months it is sold. The new owner pays football and the bank in full,
//! and the rest what a year of his money allows, up to 25p in the pound.

use chrono::{Datelike, Months};

use super::*;
use crate::finance::administration::{self, Claim, Creditor, Debt, Owed, Process, Sale, Watched, watched};
use crate::finance::books::Obligation;
use crate::finance::regulator::Found;
use crate::finance::rules::insolvency::{self as rules, Falls};
use crate::Standing as Row;

/// Administration's own random stream (spec 07 §9): 1 the monthly hazard, 2 the months to
/// the sale, 3 the buyers.
const SUB_INSOLVENCY: u16 = 0x0770;
const HAZARD: u16 = 1;
const MONTHS: u16 = 2;
const BUYER: u16 = 3;
/// How many buyers look at a club before one is found who can pay football and the bank.
const LOOKS: u32 = 100;

/// A club's record of paying late, for its manager and the league's.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Lateness {
    /// The days of this season, from 1 July, on which something was late.
    pub days: u32,
    /// What is late now of the squad's pay, the tax on it and transfer instalments.
    pub owed: Pence,
    /// Whether that keeps the club from registering anybody today.
    pub embargo: bool,
    /// The last day it may pay no fee for a player.
    pub no_fees: Option<NaiveDate>,
}

fn june(season: u16) -> NaiveDate {
    first_of_july(season + 1).pred_opt().expect("a date")
}

fn owed(bill: &Obligation) -> i128 {
    i128::from(bill.outstanding().pence())
}

fn day_number(day: NaiveDate) -> u64 {
    day.num_days_from_ce() as u64
}

impl World {
    /// Whether the career has England's rules on late payment and administration.
    pub fn late_rules(&self) -> bool {
        self.regulation_rule().is_some_and(|(_, model, enforced)| enforced && model >= 3) && self.cost_country() == Some(Country::England)
    }

    /// The division `club` plays in on `day`, and the one below the lowest for a club that
    /// waits in the pool, which counts as the EFL's too.
    pub(in crate::world) fn tier(&self, club: u32, day: NaiveDate, index: &CashIndex) -> u8 {
        let season = season_of(noon(day));
        let Some(divisions) = index.divisions.get(&season).or_else(|| index.divisions.get(&(season - 1))) else { return 1 };
        divisions.get(&club).copied().unwrap_or_else(|| divisions.values().max().map_or(1, |&lowest| lowest + 1))
    }

    /// Why the league registers nobody for `club` on `day`, if it does not: it is in
    /// administration, or it owes what it should have paid.
    pub(in crate::world) fn embargo(&self, club: u32, day: NaiveDate, index: &CashIndex) -> Option<Because> {
        if !self.late_rules() {
            return None;
        }
        let books = self.books()?;
        if books.in_administration(club).is_some() {
            return Some(Because::Administration);
        }
        let premier = self.tier(club, day, index) == 1;
        let late: i128 = books
            .open_obligations(club)
            .filter(|o| o.due < day)
            .filter(|o| match watched(o) {
                Some(Watched::Transfer { english }) => english || !premier,
                Some(Watched::Wages | Watched::Tax) => !premier && rules::working_days_late(o.due, day) > rules::GRACE,
                None => false,
            })
            .map(owed)
            .sum();
        (late > 0).then(|| Because::Embargo { owed: Pence::new(late as i64) })
    }

    /// Why `club` can register nobody today: a bar its league ordered, or an embargo.
    pub(in crate::world) fn registration_bar(&self, club: u32, day: NaiveDate, index: &CashIndex) -> Option<Because> {
        self.signing_ban(club, day, index).map(|until| Because::Banned { until }).or_else(|| self.embargo(club, day, index))
    }

    /// The last day `club` may pay no fee for a player, if one is on. It is the EFL's rule
    /// and binds in its divisions.
    pub(in crate::world) fn fee_ban(&self, club: u32, day: NaiveDate, index: &CashIndex) -> Option<NaiveDate> {
        let until = self.books().filter(|_| self.late_rules())?.no_fees_until(club, day)?;
        (self.tier(club, day, index) > 1).then_some(until)
    }

    /// The days of `season` up to `day` on which `club` had something late. What it owed the
    /// day it went into administration is out of its hands from then on.
    fn days_late(&self, club: u32, season: u16, day: NaiveDate) -> u32 {
        let Some(books) = self.books() else { return 0 };
        let entered: Vec<NaiveDate> = books.administrations().iter().filter(|p| p.club == club).map(|p| p.entered).collect();
        let bills: Vec<(NaiveDate, Option<NaiveDate>)> = books
            .obligations_of(club)
            .filter(|o| o.due < day && watched(o).is_some())
            .map(|o| {
                let last = o.settlements.iter().chain(&o.adjustments).map(|m| m.date).max();
                let cleared = last.filter(|_| o.outstanding().is_zero());
                let stops = entered.iter().copied().filter(|&on| books.raised_on(o) <= on).min();
                (o.due, [cleared, stops].into_iter().flatten().min())
            })
            .collect();
        rules::days_late(&bills, first_of_july(season), day)
    }

    /// How late `club` pays, as it stands today. `None` in a career without the rules or a
    /// club without books.
    pub fn lateness(&self, club: u32) -> Option<Lateness> {
        let books = self.books().filter(|_| self.late_rules())?;
        books.ledger().opened(club)?;
        // Today's bills are paid tonight.
        let (today, index) = (self.now.to_london().date(), CashIndex::new(self));
        let late: i128 = books.open_obligations(club).filter(|o| o.due < today && watched(o).is_some()).map(owed).sum();
        Some(Lateness {
            days: self.days_late(club, season_of(self.now), today.pred_opt()?),
            owed: Pence::new(late as i64),
            embargo: self.embargo(club, today, &index).is_some(),
            no_fees: self.fee_ban(club, today, &index),
        })
    }

    /// The day's business: who has paid late, who is sold, who goes in, and whose points
    /// wait for next season.
    pub(super) fn regulate_insolvency(&mut self, season: u16, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        if !self.late_rules() {
            return Ok(());
        }
        self.count_late_days(season, day, index)?;
        if day.day() == 1 {
            let sold = self.sell_clubs(season, day, index)?;
            self.enter_clubs(season, day, &sold, index)?;
        }
        if day == june(season) {
            self.defer_points(season, day, index)?;
        }
        Ok(())
    }

    /// The EFL's warnings, fines and bans on fees. A club's count moves only on a day
    /// something of its was late: still open, or cleared today.
    fn count_late_days(&mut self, season: u16, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let books = self.books().expect("a career that posts has books");
        let late = |o: &&Obligation| o.due < day && watched(o).is_some();
        let open = books.due_by(day).filter(late).map(|o| o.club);
        let journals = books.ledger().journals();
        let today = journals.iter().rev().take_while(|j| j.request.effective == day);
        let cleared = today.filter_map(|j| books.moved_by(j.id)).filter(late).map(|o| o.club);
        let mut clubs: Vec<u32> = open.chain(cleared).collect();
        clubs.sort_unstable();
        clubs.dedup();
        for club in clubs {
            let division = self.tier(club, day, index);
            if division == 1 {
                continue;
            }
            let days = self.days_late(club, season, day);
            for step in [rules::WARNED, rules::FINED, rules::NO_FEES].into_iter().filter(|&step| days >= step) {
                self.act_on_lateness(club, division, season, day, (days, step))?;
            }
        }
        Ok(())
    }

    /// What `step` days late in a season brings, once.
    fn act_on_lateness(&mut self, club: u32, division: u8, season: u16, day: NaiveDate, (days, step): (u32, u32)) -> Result<(), WorldError> {
        let books = self.books().expect("books");
        let key = format!("late/{club}/{season}/{step}");
        if books.filing(&key).is_some() {
            return Ok(());
        }
        // What was late as the day began, some of which may have been paid since.
        let yesterday = day.pred_opt();
        let late: i128 = books
            .obligations_of(club)
            .filter(|o| o.due < day && watched(o).is_some() && books.raised_on(o) < day)
            .map(|o| i128::from(o.outstanding_at(yesterday).pence()))
            .sum();
        let (remedy, what) = if step == rules::FINED {
            (Some(Remedy::Money { amount: to_pence(rules::fine(late, division))? }), "a fine of 5% of it")
        } else if step == rules::NO_FEES {
            let from = day.succ_opt().expect("a date");
            (Some(Remedy::NoFees { from, until: rules::no_fees_until(day) }), "no fee for a player until three windows have passed")
        } else {
            (None, "a warning")
        };
        self.post(Command::File {
            filing: Box::new(Filing {
                key: key.clone(),
                club,
                authority: Authority::Efl,
                season,
                check: Check::Late,
                assessed: day,
                source: rules::SOURCE.into(),
                entries: vec![Entry { name: "late".into(), amount: to_pence(late)?, clause: "52.6.3".into(), counted: true }],
                limits: Vec::new(),
                ratio: None,
                found: Found::Late { days },
                reason: format!("wages, their tax or transfer instalments late on {days} days since 1 July: {what}"),
                gaps: Vec::new(),
            }),
        })?;
        let Some(remedy) = remedy else { return Ok(()) };
        self.order_now(format!("{key}/order"), key, (club, Authority::Efl, season), remedy, day, false)
    }

    /// Make an order that takes effect tomorrow and that nothing suspends.
    fn order_now(&mut self, key: String, filing: String, (club, authority, season): (u32, Authority, u16), remedy: Remedy, day: NaiveDate, if_safe: bool)
        -> Result<(), WorldError> {
        self.post(Command::Order {
            order: Order { key, club, authority, season, filing, remedy, notified: day, dispute_by: day, immediate: true, if_safe },
        })
    }

    /// The day `club` plays its last league match of `season`, if its division is played.
    fn last_match(&self, club: u32, season: u16, index: &CashIndex) -> Option<NaiveDate> {
        index.league_games(season, club).iter().map(|&(day, _)| day).max()
    }

    /// The clubs that go into administration today: a draw for each that has something a
    /// month or more late.
    fn enter_clubs(&mut self, season: u16, day: NaiveDate, sold: &[u32], index: &CashIndex) -> Result<(), WorldError> {
        let books = self.books().expect("books");
        // The oldest such bill of each club, and whether any of them is the taxman's.
        let mut behind: BTreeMap<u32, (u32, bool)> = BTreeMap::new();
        for bill in books.due_by(day - Months::new(1)) {
            let Some(what) = watched(bill) else { continue };
            let (months, tax) = behind.entry(bill.club).or_default();
            *months = rules::months_late(bill.due, day).max(*months);
            *tax |= what == Watched::Tax;
        }
        behind.retain(|club, _| !sold.contains(club) && books.in_administration(*club).is_none());
        for (club, (months, tax)) in behind {
            if self.rng.stream(SUB_INSOLVENCY, u64::from(club), day_number(day), HAZARD).unit(0) < rules::hazard(months, tax) {
                self.enter(club, season, day, index)?;
            }
        }
        Ok(())
    }

    /// Put `club` in administration, with the points it costs.
    pub(super) fn enter(&mut self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        self.post(Command::Administration { club, date: day })?;
        let process = self.books().and_then(|b| b.in_administration(club)).expect("just entered").clone();
        let (key, total) = (process.key(), to_pence(process.owed.total())?);
        let authority = administration::authority(self.tier(club, day, index));
        let premier = authority == Authority::PremierLeague;
        let falls = rules::falls(premier, season, day, self.last_match(club, season, index));
        let (season, when) = match falls {
            Falls::Now => (season, "off this season's table"),
            Falls::IfSafe => (season, "off this season's table if it stays up without them, or else off the next"),
            Falls::Next => (season + 1, "off next season's table"),
        };
        let points = if premier { rules::PREMIER_POINTS } else { rules::EFL_POINTS };
        let entry = |name: &str, amount| Entry { name: name.into(), amount, clause: String::new(), counted: true };
        self.post(Command::File {
            filing: Box::new(Filing {
                key: key.clone(),
                club,
                authority,
                season,
                check: Check::Administration,
                assessed: day,
                source: rules::SOURCE.into(),
                entries: vec![
                    entry("football creditors", process.owed.football),
                    entry("the bank", process.owed.bank),
                    entry("everybody else", process.owed.rest),
                ],
                limits: Vec::new(),
                ratio: None,
                found: Found::Insolvent { owed: total },
                reason: format!("the club went into administration: {points} points {when}"),
                gaps: vec!["an appeal by an event nobody could foresee (EFL 12.12, Premier League E.37) is not modelled".into()],
            }),
        })?;
        self.order_now(format!("{key}/points"), key, (club, authority, season), Remedy::Points { points }, day, falls == Falls::IfSafe)
    }

    /// The day a club that went in on `entered` is sold.
    fn sale_day(&self, club: u32, entered: NaiveDate) -> NaiveDate {
        let u = self.rng.stream(SUB_INSOLVENCY, u64::from(club), day_number(entered), MONTHS).unit(0);
        rules::sale_day(entered, rules::months_to_sale(u))
    }

    /// Sell the clubs whose day it is. Returns them.
    fn sell_clubs(&mut self, season: u16, day: NaiveDate, index: &CashIndex) -> Result<Vec<u32>, WorldError> {
        let books = self.books().expect("books");
        let due: Vec<Process> = books
            .administrations()
            .iter()
            .filter(|p| p.sale.is_none() && self.sale_day(p.club, p.entered) <= day)
            .cloned()
            .collect();
        for process in &due {
            self.sell(process, season, day, index)?;
        }
        Ok(due.into_iter().map(|p| p.club).collect())
    }

    /// Somebody who can pay `need` in a year beside what he has lent already: the first of
    /// the division's buyers to look who can, or the one with the most.
    fn find_buyer(&self, club: u32, division: u8, day: NaiveDate, need: i128) -> crate::finance::owner::Owner {
        let stream = self.rng.stream(SUB_INSOLVENCY, u64::from(club), day_number(day), BUYER);
        let mut best = None;
        for look in 0..LOOKS {
            let first = look * rules::BUYER_DRAWS;
            let owner = rules::buyer(division, std::array::from_fn(|k| stream.unit(first + k as u32)));
            if owner.cap() >= need {
                return owner;
            }
            if best.is_none_or(|b: crate::finance::owner::Owner| owner.cap() > b.cap()) {
                best = Some(owner);
            }
        }
        best.expect("somebody looked")
    }

    /// The sale: football and the bank in full, the bills since the club went in, and a
    /// share for the rest. The buyer's money goes first, then the club's.
    fn sell(&mut self, process: &Process, season: u16, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let (club, division) = (process.club, self.tier(process.club, day, index));
        let books = self.books().expect("books");
        let cash = account_balances(books, club, &[1000])[0];
        let (mut full, mut rest) = (Vec::new(), Vec::new());
        for claim in books.claims(club) {
            let old = claim.bill.is_none_or(|(raised, _)| raised <= process.entered);
            match claim.creditor {
                Creditor::Rest if old => rest.push(claim),
                // What is not due yet stays owed on its day.
                Creditor::Football | Creditor::Rest if claim.bill.is_some_and(|(_, due)| due > day) => {}
                _ => full.push(claim),
            }
        }
        let sum = |claims: &[Claim]| claims.iter().map(|c| c.owed).sum::<i128>();
        let of = |creditor| full.iter().filter(|c: &&Claim| c.creditor == creditor).map(|c| c.owed).sum::<i128>();
        let (in_full, claimed) = (sum(&full), sum(&rest));
        let fair: i128 = rest.iter().map(|c| rules::fair_share(c.owed)).sum();
        let lent = i128::from(process.lent.pence());
        let owner = self.find_buyer(club, division, day, lent + (in_full - cash).max(0));
        let price = rules::price(owner.cap() - lent, cash, in_full, claimed, fair);
        let shares = rules::shares(&rest.iter().map(|c| c.owed).collect::<Vec<_>>(), price.rest);
        let paid = shares.iter().sum::<i128>();
        let sale = Sale {
            date: day,
            owner,
            capital: to_pence(price.capital)?,
            paid: Owed { football: to_pence(of(Creditor::Football))?, bank: to_pence(of(Creditor::Bank))?, rest: to_pence(paid)? },
            since: to_pence(of(Creditor::Rest))?,
            claimed: to_pence(claimed)?,
        };
        self.post(Command::Takeover { club, sale: Box::new(sale) })?;
        self.seats.entry(club).or_default().push((day, sale.owner.ambition));
        for request in Books::sale_capital(process, &sale) {
            self.post(Command::Post { request })?;
        }
        let in_full = full.iter().map(|claim| (claim, claim.owed));
        for (claim, amount) in in_full.chain(rest.iter().zip(shares)) {
            self.pay_claim(process, claim, amount, day)?;
        }
        self.file_sale(process, &sale, division, season, day, index, paid < fair)?;
        // He looks after the club from today, as any owner does on the 1st.
        self.fund_clubs(vec![club], day, index)
    }

    /// Pay `amount` of a claim and write off the rest.
    fn pay_claim(&mut self, process: &Process, claim: &Claim, amount: i128, day: NaiveDate) -> Result<(), WorldError> {
        let key = match &claim.debt {
            Debt::Loan { account, party } => {
                let request = Books::settle_loan(process, day, *account, *party, claim.owed, amount)
                    .map_err(|e| WorldError::Finance(e.to_string()))?;
                return self.post(Command::Post { request });
            }
            Debt::Bill(key) => key,
        };
        if let Some(leg) = self.books().and_then(|b| b.leg_of(key)).map(str::to_string) {
            return self.post(Command::SettleLeg { leg, date: day });
        }
        let at = process.key();
        if amount > 0 {
            self.post(Command::Settle { key: format!("{at}/paid/{key}"), obligation: key.clone(), amount: to_pence(amount)?, date: day })?;
        }
        if amount < claim.owed {
            let left = to_pence(claim.owed - amount)?;
            self.post(Command::WriteOff { key: format!("{at}/written-off/{key}"), obligation: key.clone(), amount: left, date: day })?;
        }
        Ok(())
    }

    /// Keep what the creditors got, and take the EFL's points if it was too little.
    #[allow(clippy::too_many_arguments)]
    fn file_sale(&mut self, process: &Process, sale: &Sale, division: u8, season: u16, day: NaiveDate, index: &CashIndex, short: bool)
        -> Result<(), WorldError> {
        let (club, authority) = (process.club, administration::authority(division));
        // The next season is the one about to start, for a club sold before its first match.
        let games = index.league_games(season, club);
        let begun = games.iter().map(|&(on, _)| on).min().is_none_or(|first| first <= day);
        let next = season + u16::from(begun);
        let key = format!("{}/exit", process.key());
        let points = short && authority == Authority::Efl;
        let entry = |name: &str, amount| Entry { name: name.into(), amount, clause: String::new(), counted: true };
        self.post(Command::File {
            filing: Box::new(Filing {
                key: key.clone(),
                club,
                authority,
                season: if points { next } else { season },
                check: Check::Administration,
                assessed: day,
                source: rules::SOURCE.into(),
                entries: vec![
                    entry("paid to football creditors", sale.paid.football),
                    entry("paid to the bank", sale.paid.bank),
                    entry("owed to everybody else", sale.claimed),
                    entry("paid to everybody else", sale.paid.rest),
                    entry("the buyer's money", sale.capital),
                ],
                limits: Vec::new(),
                ratio: None,
                found: Found::Compromised { rate: sale.in_the_pound().unwrap_or(10_000) },
                reason: if points {
                    format!("sold with less than 25p in the pound for the rest: {} points off next season's table", rules::SHORT_POINTS)
                } else {
                    "the club was sold".into()
                },
                gaps: Vec::new(),
            }),
        })?;
        if points {
            self.order_now(format!("{key}/points"), key, (club, authority, next), Remedy::Points { points: rules::SHORT_POINTS }, day, false)?;
        }
        Ok(())
    }

    /// The clubs in a finished `season` table, ranked without them, whose waiting points
    /// come off it: those that stay up. Each is judged on the table as it stands before any
    /// of them.
    pub(in crate::world) fn safe_clubs(&self, table: &[Row], season: u16, day: NaiveDate) -> Vec<(TeamId, u32)> {
        let Some(books) = self.books() else { return Vec::new() };
        let games = 2 * (table.len().max(1) - 1) as u32;
        let waiting: Vec<(usize, TeamId, u32)> = table
            .iter()
            .enumerate()
            .map(|(place, row)| (place, row.team, books.points_if_safe(row.team.0 as u32, season, day)))
            .filter(|&(_, _, points)| points > 0)
            .collect();
        if waiting.is_empty() || table.iter().any(|row| row.played != games) {
            return Vec::new();
        }
        let pack = self.matchday.as_ref().and_then(|state| crate::league::league_of(&state.clubs).ok()).unwrap_or(crate::ENGLAND);
        let division = CashIndex::new(self).divisions.get(&season).and_then(|d| d.get(&(waiting[0].1.0 as u32)).copied()).unwrap_or(1);
        let safe = table.len() - crate::league::relegation_places(pack, division);
        waiting.into_iter().filter(|&(place, ..)| place < safe).map(|(_, team, points)| (team, points)).collect()
    }

    /// On the season's last day, the points that waited for a club to stay up and did not
    /// come off go to its next season.
    fn defer_points(&mut self, season: u16, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let books = self.books().expect("books");
        let waiting: Vec<(String, u32)> = books
            .cases()
            .iter()
            .filter(|c| c.order.if_safe && c.order.season == season && c.decisions.is_empty())
            .map(|c| (c.order.key.clone(), c.order.club))
            .collect();
        for (order, club) in waiting {
            if !self.stayed_up(club, season, day, index)? {
                self.post(Command::Decide { order, date: day, decision: Decision::Deferred })?;
            }
        }
        Ok(())
    }

    /// Whether `club` stayed up in `season` before any points that waited for it.
    fn stayed_up(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> Result<bool, WorldError> {
        let Some(&division) = index.divisions.get(&season).and_then(|d| d.get(&club)) else { return Ok(false) };
        let (entrants, games) = self.division_games(division, season);
        let mut table = crate::standings::table(entrants, games)?;
        self.adjust_by_orders(&mut table, season, noon(day));
        Ok(self.safe_clubs(&table, season, day).iter().any(|&(team, _)| team.0 as u32 == club))
    }
}

#[cfg(test)]
pub(in crate::world) mod tests;
