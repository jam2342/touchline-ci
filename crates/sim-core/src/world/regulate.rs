//! The leagues' squad-cost tests in a career (finance plan step F8), under the regulation
//! rule. `crate::finance::rules` has each league's arithmetic; this reads its inputs from
//! the books, the contracts, the run-rates and the table, files what it finds on the days
//! the rules name, and in enforcing careers makes the orders that follow.
//!
//! The Premier League looks on 1 October and tests on 1 March. The EFL gives no dates the
//! review could confirm, so the sim files on 1 January, when its registration control
//! starts, and tests on 30 June, when the cost period ends. Premier League accounts are
//! filed on 30 June too, with the levy they lead to from 2027/28.
//!
//! Only a published formula makes an order: the Premier League's points over Red and its
//! levy. A Championship deficit refuses registrations while it lasts and is otherwise
//! referred, never priced. Each other country's rules are in a module of its own.

use std::collections::BTreeMap;

use chrono::{Days, NaiveDate};

use super::european::money::Worth;
use super::finance::{AMORTISATION_DAYS, BANK_RATE_BP, CashIndex, MATCHDAY_COST_PERCENT, account_balances, to_pence};
use super::{DomainEvent, DomainEventKind, EventId, SimInstant, World, WorldError, season_of};
use crate::finance::approval::Because;
use crate::finance::books::{Books, Kind, Side};
use crate::finance::command::Command;
use crate::finance::deal::Deal;
use crate::finance::forecast::{Basis, PayCalendar};
use crate::finance::ledger::{Period, Reason};
use crate::finance::money::Pence;
use crate::finance::regulator::{Authority, Check, DECISION_DAYS, Decision, Entry, Filing, Order, Remedy};
use crate::finance::rules::championship::{self as efl, Instalment, Proposal, Registration};
use crate::finance::rules::premier_league::{self as pl, LevyInputs, Notice, PriorSeason, Received};
use crate::finance::rules::{Finding, Known, Money, RuleError, Standing, Working};
use crate::finance::turn::{COMMERCIAL, MATCHDAY};
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::{PersonId, RuleId, TeamId};

mod france;
mod germany;
mod ifr;
mod insolvency;
mod spain;
mod italy;
mod ssr;
mod turkey;
mod uefa;

pub use insolvency::Lateness;
#[cfg(test)]
pub(super) use insolvency::tests::late_lines;

/// The regulation model new careers get in England: 2 adds the Premier League's tests of a
/// club's money (`ssr`), and 3, where the rules are enforced, late payment and
/// administration (`insolvency`), and 4 the football regulator's plans (`ifr`). The other countries have one model.
pub const MODEL: u8 = 4;
/// The model of a career that only files the tests.
const OBSERVED: u8 = 2;
const CUPS: [u16; 2] = [4130, 4140];

/// The country whose cost rules a world runs under. The others have none here yet.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Country {
    England,
    France,
    Germany,
    Spain,
    Italy,
    Turkey,
}

/// The division a season's cost rules reach down to.
fn covered(country: Option<Country>) -> u8 {
    if matches!(country, Some(Country::Italy | Country::Turkey)) { 3 } else { 2 }
}

/// How a league counts a new contract against what it lets a club spend.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(super) enum Terms {
    /// By the rest of this season, with the employer's tax (England, Spain).
    Season { tax_percent: i128 },
    /// By everything left on it to its end; and nobody's wage may rise (Italy).
    Contract { until: NaiveDate },
    /// By everything left on it to its end, a raise as much as a signing (the Premier
    /// League's budget for a club that failed its tests).
    Budget,
    /// By the rest of this season with the employer's tax, raises too, and nothing for a
    /// player under 21 when the season started (Turkey).
    Adults { season: u16, tax_percent: i128 },
}

/// What a league lets a club add to its squad today, in pence.
#[derive(Clone, Copy, Debug)]
pub(super) struct Allowance {
    pub left: i128,
    pub terms: Terms,
}

/// How a club stands against its league's rule on a day.
#[derive(Clone, Debug)]
pub struct CostView {
    pub authority: Authority,
    pub working: Working,
    /// What the figures stand in for.
    pub gaps: Vec<String>,
}

/// One club's season as the rule reads it on a day.
struct Season {
    club: u32,
    season: u16,
    day: NaiveDate,
    from: NaiveDate,
    to: NaiveDate,
    /// What the books carry from `from` to `day`, by account (debits positive).
    booked: BTreeMap<u16, i128>,
    /// The season's wages and employer's tax, and its amortisation: booked, and to come.
    wages: i128,
    tax: i128,
    amortisation: i128,
    /// The head coach's wages, where managers have contracts (staff model 3).
    coach: i128,
    /// Europe in the season as far as the books don't have it.
    europe: Worth,
    gaps: Vec<String>,
}

fn rule(error: RuleError) -> WorldError {
    WorldError::Finance(format!("squad cost: {error}"))
}

fn noon(day: NaiveDate) -> SimInstant {
    SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon")
}

fn first_of_july(year: u16) -> NaiveDate {
    NaiveDate::from_ymd_opt(i32::from(year), 7, 1).expect("a date")
}

/// Everything `club` posted between two days (both included), by account, less its opening.
fn booked(books: &Books, club: u32, from: NaiveDate, to: NaiveDate) -> BTreeMap<u16, i128> {
    let mut out = BTreeMap::new();
    for journal in books.ledger().journals_of(club) {
        let request = &journal.request;
        if request.reason == Reason::Opening || request.effective < from || request.effective > to {
            continue;
        }
        for line in &request.lines {
            *out.entry(line.account).or_default() += i128::from(line.amount.pence());
        }
    }
    out
}

/// Every account of `club` at the end of `at` (debits positive), or as its books opened if
/// that came later.
fn stood(books: &Books, club: u32, at: NaiveDate) -> BTreeMap<u16, i128> {
    let mut out = BTreeMap::new();
    for journal in books.ledger().journals_of(club) {
        let request = &journal.request;
        if request.reason == Reason::Opening || request.effective <= at {
            for line in &request.lines {
                *out.entry(line.account).or_default() += i128::from(line.amount.pence());
            }
        }
    }
    out
}

/// The clubs of a country's top two divisions, in order.
fn top_two(season: u16, index: &CashIndex) -> Vec<u32> {
    let mut clubs: Vec<u32> =
        index.divisions.get(&season).into_iter().flatten().filter(|&(_, &d)| d <= 2).map(|(&club, _)| club).collect();
    clubs.sort_unstable();
    clubs
}

/// What a weekly wage in pence costs from `from` to `to`, before tax, as the payroll
/// counts it.
fn accrued(weekly: i128, from: NaiveDate, to: NaiveDate) -> i128 {
    let untaxed = PayCalendar { tax_percent: 0, ..super::forecast::PAY };
    let mut flows = Vec::new();
    untaxed.push(&mut flows, weekly, (from, to), Basis::Contracted, None);
    -flows.iter().map(|f| f.amount).sum::<i128>()
}

impl Season {
    fn earned(&self, accounts: &[u16]) -> i128 {
        -accounts.iter().filter_map(|a| self.booked.get(a)).sum::<i128>()
    }

    fn spent(&self, account: u16) -> i128 {
        self.booked.get(&account).copied().unwrap_or(0)
    }

    /// What these accounts earn or spend over the whole season: as booked while the books
    /// cover it, and by the day at the run-rates before they opened and after today.
    fn through(&self, books: &Books, accounts: &[u16]) -> i128 {
        let by_rate = |at: NaiveDate, days: i64| -> i128 {
            let rates = books.schedule_at(self.club, at);
            let yearly: i128 = rates.map_or(0, |r| accounts.iter().map(|&a| i128::from(r.annual(a).pence())).sum());
            yearly * i128::from(days.max(0)) / 365
        };
        let booked: i128 = accounts.iter().map(|&a| if a < 5000 { self.earned(&[a]) } else { self.spent(a) }).sum();
        let opened = books.ledger().opened(self.club).unwrap_or(self.from);
        let europe = if accounts.contains(&CUPS[0]) { self.europe.money + self.europe.gate } else { 0 };
        booked + europe + by_rate(opened, (opened - self.from).num_days()) + by_rate(self.day, (self.to - self.day).num_days())
    }

    fn known(&self, amount: i128) -> Result<Money, WorldError> {
        Ok(Some(Known { value: to_pence(amount)?, known_on: self.day }))
    }
}

impl World {
    /// The regulation rule: when it took effect, its model and whether it makes orders.
    pub fn regulation_rule(&self) -> Option<(SimInstant, u8, bool)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Regulation { model, enforced } => Some((row.effective_from, model, enforced)),
            _ => None,
        })
    }

    pub(super) fn regulation_enforced(&self) -> bool {
        self.regulation_rule().is_some_and(|(_, _, enforced)| enforced)
    }

    fn cost_country(&self) -> Option<Country> {
        let state = self.matchday.as_ref()?;
        match crate::league::league_of(&state.clubs).ok()? {
            crate::ENGLAND | crate::ENGLAND_THREE => Some(Country::England),
            crate::FRANCE => Some(Country::France),
            crate::GERMANY => Some(Country::Germany),
            crate::SPAIN => Some(Country::Spain),
            crate::ITALY => Some(Country::Italy),
            crate::TURKEY => Some(Country::Turkey),
            _ => None,
        }
    }

    /// Run the leagues' cost tests from the start of a new career: filing only, or with
    /// the orders that follow, which needs boards that approve every wage.
    pub fn enable_regulation(&mut self, enforced: bool) -> Result<(), WorldError> {
        self.enable_regulation_model(enforced, if enforced { MODEL } else { OBSERVED })
    }

    /// The same on an earlier `model` of England's rules, for tests of what it still does.
    pub(crate) fn enable_regulation_model(&mut self, enforced: bool, model: u8) -> Result<(), WorldError> {
        if self.regulation_rule().is_some() {
            return Ok(());
        }
        let refuse = |why: &str| Err(WorldError::Finance(format!("the leagues' cost rules need {why}")));
        if self.finance_rule().is_none_or(|(_, model)| model < 4) || self.books().is_none_or(|b| b.turn().is_none()) {
            return refuse("books opened from a pack (--finance)");
        }
        if self.cost_country().is_none() {
            return refuse("one of the six countries' worlds");
        }
        if enforced && self.spending_rule().is_none() {
            return refuse("boards that approve every wage before they are enforced (--budgets enforce)");
        }
        if !self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.played.is_empty() {
            return refuse("a new career");
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Regulation { model: if self.cost_country() == Some(Country::England) { model } else { 1 }, enforced },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// Where a club stands today against its league's squad-cost rule: an estimate, which
    /// decides nothing. `None` for a club in no division the rules cover.
    pub fn cost_view(&self, club: u32) -> Result<Option<CostView>, WorldError> {
        if self.books().is_none_or(|b| b.turn().is_none()) {
            return Err(WorldError::Finance("this career has no books with a season turn".into()));
        }
        self.cost_view_at(club, self.now.to_london().date(), &CashIndex::new(self))
    }

    fn cost_view_at(&self, club: u32, day: NaiveDate, index: &CashIndex) -> Result<Option<CostView>, WorldError> {
        let season = season_of(noon(day));
        match self.cost_country() {
            Some(Country::England) => {}
            Some(Country::France) => return self.dncg_view(club, season, day, index),
            Some(Country::Germany) => return self.dfl_view(club, season, day, index),
            Some(Country::Spain) => return self.laliga_view(club, season, day, index),
            Some(Country::Italy) => return self.noif_view(club, season, day, index),
            Some(Country::Turkey) => return self.tff_view(club, season, day, index),
            None => return Ok(None),
        }
        let (authority, working, gaps) = match index.divisions.get(&season).and_then(|d| d.get(&club)) {
            Some(1) => {
                let (inputs, gaps) = self.premier_inputs(club, season, day, Check::Monitor, Standing::Estimate, index)?;
                (Authority::PremierLeague, pl::test(&pl::carried(season), &inputs).map_err(rule)?, gaps)
            }
            Some(2) => {
                let (inputs, gaps) = self.efl_inputs(club, season, day, Standing::Estimate, index)?;
                (Authority::Efl, efl::test(&efl::carried(season), &inputs).map_err(rule)?, gaps)
            }
            _ => return Ok(None),
        };
        Ok(Some(CostView { authority, working, gaps }))
    }

    /// The club's season to `day` and the rest of it as its contracts stand.
    fn cost_season(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> Result<Season, WorldError> {
        let (from, to) = (first_of_july(season), first_of_july(season + 1).pred_opt().expect("a date"));
        self.cost_period(club, season, day, (from, to), index)
    }

    /// The club's costs from `from` to `to`: booked as far as `day` goes, and the rest as
    /// its contracts stand.
    fn cost_period(&self, club: u32, season: u16, day: NaiveDate, (from, to): (NaiveDate, NaiveDate), index: &CashIndex)
        -> Result<Season, WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let opened = books.ledger().opened(club).ok_or_else(|| WorldError::Finance(format!("club {club} has no books")))?;
        let booked = booked(books, club, from, day.min(to));
        let mut gaps = Vec::new();
        // Closed months are on the books; the rest runs on today's contracts.
        let mut open = Period::of(day);
        if books.ledger().is_closed(club, open) {
            open = open.next();
        }
        let ahead = open.first_day().max(opened);
        let bill = |at: NaiveDate| -> i128 {
            let contracts = index.current_contracts(self, noon(at));
            contracts.get(&club).into_iter().flatten().map(|c| i128::from(c.weekly) * 100).sum()
        };
        let yesterday = opened.pred_opt().expect("a date");
        let before = opened > from;
        let mut wages = booked.get(&5100).copied().unwrap_or(0);
        let mut tax = booked.get(&5110).copied().unwrap_or(0);
        let mut extra = if ahead <= to { accrued(bill(day), ahead, to) } else { 0 };
        if before {
            extra += accrued(bill(opened), from, yesterday);
            gaps.push(format!("the books open on {opened}: the days before count at the opening wage bill"));
        }
        wages += extra;
        tax += extra * books.payroll_tax(club, day) / 100;

        // The opening's pooled registrations by time, the registered ones by the month.
        let balances = account_balances(books, club, &[1200, 1210]);
        let (cost, posted) = books.registered(club);
        let (cost, left) = (balances[0] - cost, balances[0] - cost + balances[1] + posted);
        let mut amortisation = booked.get(&5300).copied().unwrap_or(0);
        if ahead <= to {
            let days = i128::from((to - ahead).num_days() + 1);
            amortisation += (cost * days / AMORTISATION_DAYS).min(left).max(0);
            amortisation += books.amortised_between(club, ahead, to.succ_opt().expect("a date"));
        }
        if before {
            amortisation += (cost * i128::from((opened - from).num_days()) / AMORTISATION_DAYS).max(0);
        }
        let europe = self.europe_unbooked(club, (from, to), day, opened, index)?;
        let coach = self.coach_pay(club, (from, to), day);
        Ok(Season { club, season, day, from, to, booked, wages, tax, amortisation, coach, europe, gaps })
    }

    /// Merit at the club's place in its division's table on `day`.
    fn merit_at(&self, club: u32, division: u8, season: u16, day: NaiveDate, index: &CashIndex) -> Result<i128, WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let Some(money) = books.turn().and_then(|t| t.division(division)).filter(|m| m.pays_places()) else { return Ok(0) };
        let table = index.final_table(self, division, season, noon(day))?;
        let place = table.iter().position(|t| t.0 as u32 == club).unwrap_or(table.len().saturating_sub(1));
        Ok(money.place_money(place + 1, table.len()))
    }

    /// The Premier League's inputs for `club` on `day`: the season's costs, last season's
    /// club income and the league's estimates, or for the accounts what was booked.
    fn premier_inputs(&self, club: u32, season: u16, day: NaiveDate, check: Check, standing: Standing, index: &CashIndex)
        -> Result<(pl::Inputs, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let s = self.cost_season(club, season, day, index)?;
        let mut gaps = s.gaps.clone();
        let opened = books.ledger().opened(club).expect("checked");
        let run_rate = |accounts: &[u16]| -> i128 {
            books.schedule_at(club, day).map_or(0, |r| accounts.iter().map(|&a| i128::from(r.annual(a).pence())).sum())
        };
        let own: Vec<u16> = MATCHDAY.iter().chain(&COMMERCIAL).copied().collect();
        let last = season - 1;
        let was_here = index.divisions.get(&last).and_then(|d| d.get(&club)) == Some(&1);
        let (club_revenue, league) = if check == Check::Accounts && opened <= s.from {
            (s.earned(&own) + s.earned(&CUPS), s.earned(&[4100, 4120]))
        } else {
            let club_revenue = if check != Check::Accounts && was_here && opened <= first_of_july(last) {
                let then = booked(books, club, first_of_july(last), s.from.pred_opt().expect("a date"));
                -own.iter().chain(&CUPS).filter_map(|a| then.get(a)).sum::<i128>()
            } else {
                gaps.push("no booked Premier League season to read the club's own income from: this season's run-rates stand in".into());
                run_rate(&own) + s.earned(&CUPS) + s.europe.money + s.europe.gate
            };
            (club_revenue, run_rate(&[4100, 4120]) + self.merit_at(club, 1, season, day, index)?)
        };
        if !self.has_packages() {
            gaps.push("the manager's pay, bonuses and benefits in kind are not modelled: they count as nothing".into());
        }
        gaps.push("the margin is 30 points for every club: feedback is not modelled".into());
        let notices = books
            .cases()
            .iter()
            .filter(|c| c.order.club == club && c.order.season < season && matches!(c.order.remedy, Remedy::Points { .. }))
            // An insolvent club's points are no breach of the cost rule.
            .filter(|c| books.filing(&c.order.filing).is_some_and(|f| f.check == Check::Test))
            .map(|c| Notice { season: c.order.season, overturned: c.in_force(day).is_none() })
            .collect();
        let known = |amount: i128| s.known(amount);
        let inputs = pl::Inputs {
            assessed: day,
            standing,
            player_wages: known(s.wages)?,
            manager_pay: known(s.coach)?,
            benefits: known(s.tax)?,
            bonuses: known(0)?,
            agent_costs: known(s.spent(5200))?,
            amortisation: known(s.amortisation)?,
            impairment: known(s.spent(5310))?,
            cost_adjustments: Some(Vec::new()),
            club_revenue: known(club_revenue)?,
            league_estimates: known(league)?,
            disposal_result: known(s.earned(&[4400]))?,
            revenue_adjustments: Some(Vec::new()),
            margin_bps: Some(Known { value: pl::carried(season).margin_bps.value, known_on: day }),
            notices: Some(Known { value: notices, known_on: day }),
        };
        Ok((inputs, gaps))
    }

    /// The EFL's inputs for `club` on `day`.
    fn efl_inputs(&self, club: u32, season: u16, day: NaiveDate, standing: Standing, index: &CashIndex)
        -> Result<(efl::Inputs, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let turn = books.turn().ok_or_else(|| WorldError::Finance("the books have no season turn".into()))?;
        let s = self.cost_season(club, season, day, index)?;
        let mut gaps = s.gaps.clone();
        let opened = books.ledger().opened(club).expect("checked");
        // A season wholly on the books is read from them once it is over.
        let turnover = if day == s.to && opened <= s.from {
            s.earned(&MATCHDAY) + s.earned(&COMMERCIAL) + s.earned(&CUPS) + s.earned(&[4100, 4120, 4410])
        } else {
            let rates = books.schedule_at(club, day);
            let rate = |a: u16| rates.map_or(0, |r| i128::from(r.annual(a).pence()));
            MATCHDAY.iter().chain(&COMMERCIAL).map(|&a| rate(a)).sum::<i128>()
                + rate(4100) + rate(4120)
                + s.earned(&CUPS) + s.earned(&[4410]) + s.europe.money + s.europe.gate
                + self.merit_at(club, 2, season, day, index)?
        };
        let trading = books
            .obligations_of(club)
            .filter(|o| o.kind == Kind::TransferFee)
            .filter_map(|o| {
                let raised = books.ledger().journal(o.raised).expect("an obligation's journal exists").request.effective;
                let adjusted: i64 = o.adjustments.iter().map(|m| m.amount.pence()).sum();
                let amount = o.amount.pence() - adjusted;
                (raised <= day && amount != 0).then(|| Known {
                    value: Instalment {
                        key: o.key.clone(),
                        agreed: raised,
                        due: o.due,
                        amount: Pence::new(if o.side == Side::Receivable { amount } else { -amount }),
                    },
                    known_on: raised,
                })
            })
            .collect();
        let counted_before: i128 = [season.checked_sub(1), season.checked_sub(2)]
            .into_iter()
            .flatten()
            .filter_map(|then| books.filing(&Filing::key(club, then, Check::Test)))
            .filter(|f| f.authority == Authority::Efl)
            .filter_map(|f| f.amount("equity counted"))
            .map(|a| i128::from(a.pence()))
            .sum();
        let share = turn.parachute.shares.first().copied().unwrap_or(0);
        let parachute = i128::from(turn.parachute.base.pence()) * i128::from(share) / 100;
        let solidarity = turn.division(2).map_or(0, |d| i128::from(d.solidarity.pence()));
        if !self.has_packages() {
            gaps.push("the manager's pay is not modelled: it counts as nothing".into());
        }
        gaps.push("the opening pack does not say when its transfer instalments were agreed".into());
        let known = |amount: i128| s.known(amount);
        let inputs = efl::Inputs {
            assessed: day,
            standing,
            turnover: known(turnover)?,
            trading: Some(trading),
            player_costs: known(s.wages + s.tax)?,
            manager_costs: known(s.coach)?,
            agent_fees: known(s.spent(5200))?,
            cost_adjustments: Some(Vec::new()),
            parachute_year_one: known(parachute)?,
            solidarity: known(solidarity)?,
            equity_funds: known(s.earned(&[3200]).max(0))?,
            equity_used_before: known(counted_before)?,
        };
        debug_assert_eq!(s.club, club);
        debug_assert_eq!(s.season, season);
        Ok((inputs, gaps))
    }

    /// The cost rules' business for a day, once the books have posted it: challenges to
    /// decide, tests to file and the orders and levies that follow.
    pub(super) fn regulate(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let Some((_, _, enforced)) = self.regulation_rule() else { return Ok(()) };
        if enforced {
            self.decide_challenges(day, index)?;
        }
        let season = season_of(noon(day));
        self.regulate_uefa(season, day, enforced, index)?;
        self.regulate_country(season, day, enforced, index)?;
        self.bill_orders(day, enforced)
    }

    fn regulate_country(&mut self, season: u16, day: NaiveDate, enforced: bool, index: &CashIndex) -> Result<(), WorldError> {
        match self.cost_country() {
            Some(Country::France) => return self.regulate_france(season, day, enforced, index),
            Some(Country::Germany) => return self.regulate_germany(season, day, enforced, index),
            Some(Country::Spain) => return self.regulate_spain(season, day, enforced, index),
            Some(Country::Italy) => return self.regulate_italy(season, day, enforced, index),
            Some(Country::Turkey) => return self.regulate_turkey(season, day, enforced, index),
            Some(Country::England) | None => {}
        }
        let premier = pl::carried(season);
        let june = first_of_july(season + 1).pred_opt().expect("a date");
        let new_year = NaiveDate::from_ymd_opt(i32::from(season) + 1, 1, 1).expect("a date");
        let checks: Vec<(u8, Check)> = [
            (premier.monitor_from.value, 1, Check::Monitor),
            (premier.test_date.value, 1, Check::Test),
            (june, 1, Check::Accounts),
            (new_year, 2, Check::Monitor),
            (june, 2, Check::Test),
        ]
        .into_iter()
        .filter(|&(on, ..)| on == day)
        .map(|(_, division, check)| (division, check))
        .collect();
        for (division, check) in checks {
            let mut clubs: Vec<u32> = index
                .divisions
                .get(&season)
                .into_iter()
                .flatten()
                .filter(|&(_, &d)| d == division)
                .map(|(&club, _)| club)
                .collect();
            clubs.sort_unstable();
            for club in clubs {
                let filing = if division == 1 {
                    self.premier_filing(club, season, day, check, enforced, index)?
                } else {
                    let standing = if enforced { Standing::Filed } else { Standing::Estimate };
                    let (inputs, gaps) = self.efl_inputs(club, season, day, standing, index)?;
                    let working = efl::test(&efl::carried(season), &inputs).map_err(rule)?;
                    Filing::new(club, Authority::Efl, check, &working, gaps)
                };
                let order = if enforced { Self::order_on(&filing, &premier)? } else { None };
                self.post(Command::File { filing: Box::new(filing) })?;
                if let Some(order) = order {
                    self.post(Command::Order { order })?;
                }
            }
        }
        self.regulate_resilience(season, day, enforced, index)?;
        self.regulate_licence(season, day, index)?;
        self.regulate_insolvency(season, day, index)
    }

    /// Bring the bills of money orders into line with what is in force on `day`.
    fn bill_orders(&mut self, day: NaiveDate, enforced: bool) -> Result<(), WorldError> {
        if enforced {
            for command in self.books().expect("a career that posts has books").levies(day) {
                self.post(command)?;
            }
        }
        Ok(())
    }

    fn premier_filing(&self, club: u32, season: u16, day: NaiveDate, check: Check, enforced: bool, index: &CashIndex)
        -> Result<Filing, WorldError> {
        let rules = pl::carried(season);
        let standing = if enforced && check != Check::Monitor { Standing::Filed } else { Standing::Estimate };
        let (inputs, gaps) = self.premier_inputs(club, season, day, check, standing, index)?;
        let working = pl::test(&rules, &inputs).map_err(rule)?;
        let mut filing = Filing::new(club, Authority::PremierLeague, check, &working, gaps);
        if check == Check::Accounts
            && let Some(ratio) = filing.ratio.and_then(|r| u32::try_from(r).ok())
        {
            let books = self.books().expect("a career with a cost rule has books");
            let overspend = |f: &Filing| -> Result<Pence, WorldError> {
                let (Some(cost), Some(green)) = (f.amount("squad cost"), f.limit("Green")) else { return Ok(Pence::ZERO) };
                Ok(cost.checked_sub(green.limit).map_err(|e| WorldError::Finance(e.to_string()))?.max(Pence::ZERO))
            };
            let tested = books.filing(&Filing::key(club, season, Check::Test));
            let green = tested.map_or(Ok(Pence::ZERO), overspend)?;
            let prior = |then: u16| {
                let ratio_bps = books
                    .filing(&Filing::key(club, then, Check::Accounts))
                    .and_then(|f| f.ratio)
                    .and_then(|r| u32::try_from(r).ok());
                let value = ratio_bps.map_or(PriorSeason::Ineligible, |ratio_bps| PriorSeason::Eligible { ratio_bps });
                Some(Known { value, known_on: day })
            };
            let known = |value: Pence| Some(Known { value, known_on: day });
            let levy = pl::levy(&rules, &LevyInputs {
                assessed: day,
                standing,
                green_overspend: known(green),
                confirmation_overspend: known(overspend(&filing)?),
                accounts_ratio_bps: Some(Known { value: ratio, known_on: day }),
                priors: [prior(season - 2), prior(season - 1)],
            })
            .map_err(rule)?;
            filing.entries.extend(levy.working.lines.iter().map(|l| Entry {
                name: l.name.clone(),
                amount: l.amount,
                clause: l.clause.clone(),
                counted: false,
            }));
            filing.reason.push_str(&format!("; levy: {}", levy.working.reason));
        }
        Ok(filing)
    }

    /// The order a filing leads to, if a published formula gives one.
    fn order_on(filing: &Filing, rules: &pl::Rules) -> Result<Option<Order>, WorldError> {
        use crate::finance::regulator::Found;
        let (what, remedy) = match (filing.authority, filing.check, &filing.found) {
            (Authority::PremierLeague, Check::Test, &Found::Points { points, .. }) => {
                ("points", Remedy::Points { points: u32::try_from(points).unwrap_or(u32::MAX) })
            }
            (Authority::PremierLeague, Check::Accounts, _) => match filing.amount("levy") {
                Some(amount) if amount.is_positive() => ("levy", Remedy::Money { amount }),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let dispute_by = pl::dispute_by(rules, Received::FinalDecision, filing.assessed).map_err(rule)?.value;
        Ok(Some(Order {
            key: format!("order/{}/{}/{what}", filing.club, filing.season),
            club: filing.club,
            authority: filing.authority,
            season: filing.season,
            filing: filing.key.clone(),
            remedy,
            notified: filing.assessed,
            dispute_by,
            immediate: false,
            if_safe: false,
        }))
    }

    /// Decide each challenge that has had its four weeks. What a club can dispute here is
    /// the league's own estimate of its income (G.1): the test runs again on the figures it
    /// filed with that estimate as it stands today, and nothing else changes, so a sale or
    /// a release after the test cannot undo it. An order is never made worse.
    fn decide_challenges(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let books = self.books().expect("a career that posts has books");
        let due: Vec<(String, u32, u16, String, Remedy)> = books
            .cases()
            .iter()
            .filter(|c| c.undecided(day))
            .filter(|c| c.challenged.is_some_and(|on| on.checked_add_days(Days::new(DECISION_DAYS)) == Some(day)))
            .map(|c| (c.order.key.clone(), c.order.club, c.order.season, c.order.filing.clone(), c.order.remedy))
            .collect();
        for (key, club, season, filing, remedy) in due {
            if self.cost_country() == Some(Country::Germany) && !Self::is_uefas(&filing) {
                let decision = self.dfl_appeal(club, season, &filing, remedy, day, index)?;
                self.post(Command::Decide { order: key, date: day, decision })?;
                continue;
            }
            let decision = match remedy {
                // The limit and what the club spent are both its own figures.
                _ if self.cost_country() == Some(Country::Turkey) => Decision::Upheld,
                // The levy rests on the club's own booked accounts.
                Remedy::Money { .. } => Decision::Upheld,
                Remedy::Points { points } => match self.retest(club, season, &filing, day, index)? {
                    Finding::Points { points: now, .. } if now < u64::from(points) => {
                        Decision::Varied { remedy: Remedy::Points { points: now as u32 } }
                    }
                    Finding::Within | Finding::Over { .. } => Decision::Overturned,
                    _ => Decision::Upheld,
                },
                Remedy::Ban { .. } | Remedy::SelfFunded { .. } | Remedy::Barred { .. } | Remedy::NoFees { .. } => Decision::Upheld,
            };
            self.post(Command::Decide { order: key, date: day, decision })?;
        }
        Ok(())
    }

    /// A filed Premier League test with the league's estimate of the club's income as it
    /// stands on `day`.
    fn retest(&self, club: u32, season: u16, filing: &str, day: NaiveDate, index: &CashIndex) -> Result<Finding, WorldError> {
        let filed = self
            .books()
            .and_then(|b| b.filing(filing))
            .ok_or_else(|| WorldError::Finance(format!("{filing} is not on the books")))?;
        let (now, _) = self.premier_inputs(club, season, day, Check::Test, Standing::Ruled, index)?;
        let kept = |name: &str| filed.amount(name).map(|value| Known { value, known_on: filed.assessed });
        let inputs = pl::Inputs {
            player_wages: kept("player wages"),
            manager_pay: kept("manager pay"),
            benefits: kept("benefits"),
            bonuses: kept("bonuses"),
            agent_costs: kept("agent costs"),
            amortisation: kept("amortisation"),
            impairment: kept("impairment"),
            club_revenue: kept("club revenue"),
            disposal_result: kept("disposal result"),
            ..now
        };
        Ok(pl::test(&pl::carried(season), &inputs).map_err(rule)?.outcome.finding())
    }

    /// The orders notified to the manager's club, and the challenges decided, on the days
    /// the books posted between two instants.
    pub(super) fn cost_events(&self, from: SimInstant, to: SimInstant) -> Vec<DomainEvent> {
        let (Some(books), Some(club)) = (self.books(), self.matchday.as_ref().and_then(|s| s.managed_at(to))) else {
            return Vec::new();
        };
        let days = from.to_london().date()..to.to_london().date();
        let event = |day: NaiveDate, decided: bool| {
            let at = noon(day);
            DomainEvent {
                id: EventId(super::COST_EVENT_BASE + 2 * at.seconds() as u64 + u64::from(decided)),
                at,
                kind: DomainEventKind::CostOrder { club, decided },
            }
        };
        let mut out = Vec::new();
        for case in books.cases().iter().filter(|c| u64::from(c.order.club) == club.0) {
            out.extend(days.contains(&case.order.notified).then(|| event(case.order.notified, false)));
            out.extend(case.decisions.iter().filter(|(day, _)| days.contains(day)).map(|&(day, _)| event(day, true)));
        }
        if self.late_rules() {
            // Two orders on one day stop the advance once.
            let mut seen = std::collections::BTreeSet::new();
            out.retain(|event: &DomainEvent| seen.insert(event.id));
        }
        out
    }

    /// The manager's challenge to an order on his club, today.
    pub(super) fn check_challenge(&self, order: &str, day: NaiveDate) -> Result<(), WorldError> {
        let refuse = |why: &str| Err(WorldError::Finance(format!("{order}: {why}")));
        let Some(case) = self.books().and_then(|b| b.case(order)) else { return refuse("there is no such order") };
        let managed = self.matchday.as_ref().and_then(|s| s.managed_at(self.now));
        if managed != Some(TeamId(u64::from(case.order.club))) {
            return refuse("only the club's own manager can challenge it");
        }
        if day != self.now.to_london().date() {
            return refuse("a challenge is made today");
        }
        Ok(())
    }

    /// What a club's league lets it add to its squad on `day`, where registrations are
    /// tested as they are made: a Championship club's room under its allowance from January,
    /// a Spanish or Turkish club's under its spending limit, or what an Italian one has
    /// saved in a window that must pay for itself. `None` where no such control applies.
    pub(super) fn registration_room(&self, club: u32, day: NaiveDate, index: &CashIndex) -> Result<Option<Allowance>, WorldError> {
        let season = season_of(noon(day));
        // On 1 July the season's run-rates arrive with the day's posting.
        let ready = self.regulation_enforced() && self.books().is_some_and(|b| b.schedule_at(club, day).is_some());
        let terms = Terms::Season { tax_percent: self.pay(club, day).tax_percent };
        if let Some(allowance) = self.budgeted(club, day, index) {
            return Ok(Some(allowance));
        }
        match self.cost_country() {
            Some(Country::Italy) => return Ok(self.saved_in_window(club, day, index)),
            Some(Country::Turkey) => return self.under_limit(club, season, day, index),
            Some(Country::Spain) if ready => {
                return Ok(self.laliga_room(club, season, day, index)?.map(|left| Allowance { left, terms }));
            }
            _ => {}
        }
        let tested = ready
            && self.cost_country() == Some(Country::England)
            && index.divisions.get(&season).and_then(|d| d.get(&club)) == Some(&2)
            && day >= efl::carried(season).real_time_from.value;
        if !tested {
            return Ok(None);
        }
        let (inputs, _) = self.efl_inputs(club, season, day, Standing::Estimate, index)?;
        let working = efl::test(&efl::carried(season), &inputs).map_err(rule)?;
        Ok(working.line("headroom").map(|h| Allowance { left: i128::from(h.pence()), terms }))
    }

    /// The last day of the order that keeps a club from registering new players on `day`,
    /// if one does. It binds in the divisions of the league that made it.
    pub(super) fn signing_ban(&self, club: u32, day: NaiveDate, index: &CashIndex) -> Option<NaiveDate> {
        let until = self.books()?.banned_until(club, day)?;
        let division = index.divisions.get(&season_of(noon(day))).and_then(|d| d.get(&club));
        // Only the Premier League bars a club in England, and only its own.
        let reach = if self.cost_country() == Some(Country::England) { 1 } else { covered(self.cost_country()) };
        division.is_some_and(|&d| d <= reach).then_some(until)
    }

    /// What a new weekly wage adds to this season's cost from `day` to `until`, with tax.
    pub(super) fn season_cost(weekly: i128, day: NaiveDate, until: NaiveDate, tax_percent: i128) -> i128 {
        let june = first_of_july(season_of(noon(day)) + 1).pred_opt().expect("a date");
        let wages = accrued(weekly, day, until.min(june));
        wages + wages * tax_percent / 100
    }

    /// Whether a player was under 21 when `season` started. One who would join today is as
    /// old as he is on the day he does.
    pub(super) fn under_21(&self, person: PersonId, season: u16, day: NaiveDate) -> bool {
        let start = noon(first_of_july(season));
        let players = &self.matchday.as_ref().expect("a career with books").players;
        let age = match (players.get(&person), self.age_on_joining(person)) {
            (Some(player), _) => self.age_at(player, start),
            (None, Some(age)) => age - (day - first_of_july(season)).num_days() as f64 / 365.25,
            (None, None) => return false,
        };
        age < 21.0
    }

    /// What a weekly wage in pence comes to from `day` to the day before `until`.
    pub(super) fn wage_left(weekly: i128, day: NaiveDate, until: NaiveDate) -> i128 {
        weekly * i128::from((until - day).num_days().max(0)) / 7
    }

    /// Refuse a purchase whose registration the buyer's league would refuse.
    pub(super) fn check_registration(&self, deal: &Deal) -> Result<(), WorldError> {
        let day = self.now.to_london().date();
        let index = CashIndex::new(self);
        let fee = deal.fee().map_err(|e| WorldError::Finance(e.to_string()))?;
        let no_fees = self.fee_ban(deal.buyer, day, &index).filter(|_| fee.is_positive()).map(|until| Because::NoFees { until });
        if let Some(because) = self.registration_bar(deal.buyer, day, &index).or(no_fees) {
            return Err(WorldError::Finance(format!("refused: {because} ({})", deal.key)));
        }
        let Some(allowance) = self.registration_room(deal.buyer, day, &index)? else { return Ok(()) };
        if self.cost_country() != Some(Country::England) || matches!(allowance.terms, Terms::Budget) {
            // The board has counted his wage with the fee: this is the fee alone.
            let paid: i128 = deal.hold().payments.iter().map(|p| i128::from(p.amount.pence())).sum();
            let fee = match allowance.terms {
                Terms::Adults { season, .. } if self.under_21(PersonId(deal.person), season, day) => return Ok(()),
                Terms::Adults { .. } => super::approve::amortised(paid, day, deal.contract_end, super::approve::days_to_june(day)),
                Terms::Season { .. } => self.laliga_cost(deal, day),
                Terms::Contract { .. } | Terms::Budget => paid,
            };
            if fee > allowance.left {
                let short_by = to_pence(fee - allowance.left)?;
                return Err(WorldError::Finance(format!("refused: {} ({})", Because::League { short_by }, deal.key)));
            }
            return Ok(());
        }
        let season = season_of(noon(day));
        let (inputs, _) = self.efl_inputs(deal.buyer, season, day, Standing::Estimate, &index)?;
        let instalments = deal
            .hold()
            .payments
            .iter()
            .enumerate()
            .map(|(k, p)| Known {
                value: Instalment {
                    key: format!("{}/proposed/{k}", deal.key),
                    agreed: deal.registered,
                    due: p.date,
                    amount: Pence::new(-p.amount.pence()),
                },
                known_on: deal.registered,
            })
            .collect();
        let proposal = Proposal { costs: Vec::new(), instalments };
        let quote = efl::quote(&efl::carried(season), &inputs, &proposal).map_err(rule)?;
        match quote.registration {
            Registration::Refused { short_by } => {
                Err(WorldError::Finance(format!("refused: {} ({})", Because::League { short_by }, deal.key)))
            }
            Registration::Unavailable => Err(WorldError::Finance(format!(
                "refused: the EFL's cost test of club {} cannot be run ({})", deal.buyer, quote.after.reason
            ))),
            Registration::Allowed { .. } | Registration::NotYetTested => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests;
