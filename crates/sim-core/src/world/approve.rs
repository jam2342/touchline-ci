//! The boards' approval of wages (finance plan step F7), under the spending rule: every
//! renewal, signing, outside recruit and manager's offer goes through one desk before it
//! becomes a contract. `crate::finance::approval` says how a wage can be paid for; the
//! desk reads each club's wage bill, budget, cash forecast and holds as they stand at the
//! event, and counts what it has approved there before. It draws no random numbers.
//!
//! A career without the rule opens no desk, so its contracts are decided as before.

use std::collections::BTreeMap;

use chrono::{Datelike, NaiveDate};

use super::finance::{BANK_RATE_BP, CashIndex, MATCHDAY_COST_PERCENT, account_balances, to_pence};
use super::forecast::Scenario;
use super::regulate::{Allowance, Terms};
use super::{SimInstant, World, WorldError};
use crate::finance::approval::{Answer, Because, Deal, Room, Ruling, Source};
use crate::finance::command::Command;
use crate::finance::deal::Instalment;
use crate::finance::forecast::{Forecast, Payment, Reservation, Verdict, WageTerm};
use crate::finance::money::Pence;
use crate::rules::{RulePayload, RuleRow, RuleSet};
use crate::{PersonId, RuleId, TeamId};

/// The spending model careers created with enforced budgets get. Model 2 (F9) borrows on a
/// facility and leaves bills unpaid where model 1 clubs paid from below zero.
pub const MODEL: u8 = 2;
/// How long a club must be able to pay its opening wages: this season and the next, so an
/// owner cannot be emptied in the first (*prior*).
const OPENING_COVER_MONTHS: u32 = 22;
/// The least an opening payroll is cut to, in percent of the wages drawn.
const OPENING_FLOOR_PERCENT: u32 = 25;
/// The share of its means a club behind with its bills may commit to wages, in percent:
/// the rest clears them (*prior*).
const ARREARS_MEANS_PERCENT: i128 = 80;
/// The steps a board cuts a wage in, £ a week.
const CUT_STEP: u32 = 100;
const YEAR: i64 = 365 * 86_400;

/// A wage a club wants to pay.
#[derive(Clone, Copy, Debug)]
pub(super) struct Ask {
    pub team: TeamId,
    pub person: PersonId,
    /// The wage it replaces, £ a week: 0 for a new player.
    pub was: u32,
    pub weekly: u32,
    pub until: SimInstant,
}

impl Ask {
    /// What it adds to the bill, in pence a week.
    pub(super) fn extra(&self) -> i128 {
        (i128::from(self.weekly) - i128::from(self.was)) * 100
    }

    /// The hold that keeps its extra wage out of the club's cash from `day`.
    pub(super) fn hold(&self, day: NaiveDate) -> Reservation {
        let last = self.until.to_london().date().pred_opt().expect("a date").max(day);
        Reservation {
            key: format!("approve/{}", self.person.0),
            club: self.team.0 as u32,
            memo: String::new(),
            payments: Vec::new(),
            wage: Some(WageTerm { weekly: Pence::new(self.extra() as i64), from: day, until: last }),
        }
    }
}

/// A player a club wants to buy from another: his wage there, and the fee.
#[derive(Clone, Debug)]
pub(super) struct Purchase {
    pub ask: Ask,
    pub instalments: Vec<Instalment>,
    /// The agent's fee, and the day it is paid: `None` if on the day of the deal.
    pub agent: Pence,
    pub agent_due: Option<NaiveDate>,
    /// The day it starts, for a player who has a contract elsewhere to see out first.
    pub starts: Option<NaiveDate>,
}

impl Purchase {
    pub(super) fn fee(&self) -> Pence {
        Pence::new(self.instalments.iter().map(|i| i.amount.pence()).sum())
    }

    fn cost(&self) -> i128 {
        i128::from(self.fee().pence()) + i128::from(self.agent.pence())
    }

    /// The part of the fee's cost that falls between two days, spread over his contract as
    /// the register amortises it.
    fn amortised(&self, day: NaiveDate, days: i64) -> i128 {
        amortised(self.cost(), self.starts.unwrap_or(day), self.ask.until.to_london().date(), days)
    }

    /// Everything it takes out of the club's cash.
    pub(super) fn hold(&self, day: NaiveDate) -> Reservation {
        let mut hold = self.ask.hold(self.starts.unwrap_or(day));
        hold.payments = self.instalments.iter().map(|i| Payment { date: i.date, amount: i.amount }).collect();
        if self.agent.is_positive() {
            hold.payments.push(Payment { date: self.agent_due.unwrap_or(day), amount: self.agent });
        }
        hold
    }
}

/// The part of `cost` that falls in the `days` after `from`, spread to a contract's end.
pub(super) fn amortised(cost: i128, from: NaiveDate, until: NaiveDate, days: i64) -> i128 {
    let term = (until - from).num_days().clamp(1, 5 * 365);
    cost * i128::from(days.clamp(0, term)) / i128::from(term)
}

impl Allowance {
    /// Whether the league counts the player at all.
    fn covers(&self, world: &World, ask: &Ask, day: NaiveDate) -> bool {
        !matches!(self.terms, Terms::Adults { season, .. } if world.under_21(ask.person, season, day))
    }

    /// Whether it is this one that a purchase counts against: a season's room is not next
    /// season's.
    fn tests(&self, purchase: &Purchase) -> bool {
        purchase.starts.is_none() || matches!(self.terms, Terms::Contract { .. } | Terms::Budget)
    }

    /// What a wage, and `fee` for the player, take from it.
    fn counts(&self, ask: &Ask, fee: i128, day: NaiveDate) -> i128 {
        let (extra, until) = (ask.extra().max(0), ask.until.to_london().date());
        match self.terms {
            Terms::Season { tax_percent } | Terms::Adults { tax_percent, .. } => World::season_cost(extra, day, until, tax_percent) + fee,
            Terms::Contract { .. } | Terms::Budget => World::wage_left(extra, day, until) + fee,
        }
    }

    /// What a purchase takes from it: the fee's part of this season, or all of it.
    fn costs(&self, purchase: &Purchase, day: NaiveDate) -> i128 {
        let fee = match self.terms {
            Terms::Season { .. } | Terms::Adults { .. } => purchase.amortised(day, days_to_june(day)),
            Terms::Contract { .. } | Terms::Budget => purchase.cost(),
        };
        self.counts(&purchase.ask, fee, purchase.starts.unwrap_or(day))
    }
}

/// One club's figures at the desk.
struct File {
    room: Room,
    forecast: Forecast,
    floor: i128,
    /// Its live holds, and what the desk has approved.
    held: Vec<Reservation>,
    /// What its league's cost allowance has left for new players this season, in pence,
    /// where registrations are tested as they are made (F8).
    allowance: Option<Allowance>,
    /// Why its league registers no new players for it, where it does not.
    banned: Option<Because>,
    /// The end of its league's order that it pay no fee, where one is in force.
    no_fees: Option<NaiveDate>,
    /// Bills overdue this morning (spending model 2).
    arrears: i128,
    /// The weekly wages its yearly income carries after every other cost, in pence
    /// (spending model 2).
    means: Option<i128>,
    /// New squad cost its board allows this year, in pence: wages with their tax and
    /// amortisation together (spec 07 §5.14).
    headroom: i128,
    /// How much lower than `room` has it the weekly bill will be on 1 July, for a contract
    /// that starts then (`World::wages_ahead`).
    freed: i128,
    /// The days and rates its payroll is paid on.
    pay: crate::finance::forecast::PayCalendar,
}

/// The boards' desk at one contract event.
pub(super) struct Desk {
    at: SimInstant,
    day: NaiveDate,
    index: CashIndex,
    files: BTreeMap<TeamId, File>,
    rulings: Vec<Ruling>,
}

impl Desk {
    /// Open the desk at `at`, before the event changes any contract.
    pub(super) fn open(world: &World, at: SimInstant) -> Option<Desk> {
        world.spending_rule()?;
        let desk = Desk {
            at,
            day: at.to_london().date(),
            index: CashIndex::new(world),
            files: BTreeMap::new(),
            rulings: Vec::new(),
        };
        // The contracts as they stand now, and a year ago: later reads come from the index.
        desk.index.current_contracts(world, desk.noon());
        desk.index.current_contracts(world, desk.year_ago(world));
        Some(desk)
    }

    fn noon(&self) -> SimInstant {
        SimInstant::from_london(self.day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon")
    }

    /// A year before, or the career's opening contracts if they are younger.
    fn year_ago(&self, world: &World) -> SimInstant {
        let start = world.contracts_rule().map_or(self.at, |(start, _)| start);
        SimInstant::from_seconds(self.noon().seconds() - YEAR).max(start)
    }

    fn file(&mut self, world: &World, team: TeamId) -> Result<&mut File, WorldError> {
        if !self.files.contains_key(&team) {
            let club = team.0 as u32;
            let bill = |at: SimInstant| -> i128 {
                self.index.current_contracts(world, at).get(&club).into_iter().flatten()
                    .map(|c| i128::from(c.committed()) * 100)
                    .sum()
            };
            let budget = world.board_budget(club, self.at, &self.index);
            let pay = world.pay(club, self.day);
            let (come, go) = world.wages_ahead(club, self.at, &self.index);
            let room = Room::new(bill(self.noon()) + (come - go).max(0), bill(self.year_ago(world)), World::weekly_wages(&budget, pay.tax_percent));
            let forecast = world.forecast_at(club, Scenario::Base, self.at, &self.index, None)?;
            let floor = world.floor_at(&self.index, club, self.at);
            let held = world.books().map(|books| books.reservations(club).cloned().collect()).unwrap_or_default();
            let allowance = world.registration_room(club, self.day, &self.index)?;
            let banned = world.registration_bar(club, self.day, &self.index);
            let no_fees = world.fee_ban(club, self.day, &self.index);
            let arrears = if world.solvency() { world.books().map_or(0, |books| books.arrears(club, self.day).owed) } else { 0 };
            let means = world.solvency().then(|| world.wage_means(club, self.day));
            self.files.insert(team, File { room, forecast, floor, held, allowance, banned, no_fees, arrears, means, headroom: budget.headroom, freed: (go - come).max(0), pay });
        }
        Ok(self.files.get_mut(&team).expect("just filed"))
    }

    /// Would the board pay this wage, and from where?
    pub(super) fn test(&mut self, world: &World, ask: &Ask) -> Result<Result<Source, Because>, WorldError> {
        let extra = ask.extra();
        if extra <= 0 {
            return Ok(Ok(Source::Nothing));
        }
        let hold = ask.hold(self.day);
        let day = self.day;
        let file = self.file(world, ask.team)?;
        // The league looks at a new registration, not a player's new contract.
        if ask.was == 0
            && let Some(because) = file.banned
        {
            return Ok(Err(because));
        }
        if let Some(allowance) = file.allowance.filter(|a| a.covers(world, ask, day)) {
            if let Terms::Contract { until } = allowance.terms
                && ask.was > 0
            {
                return Ok(Err(Because::Frozen { until }));
            }
            let cost = allowance.counts(ask, 0, day);
            if (ask.was == 0 || matches!(allowance.terms, Terms::Adults { .. } | Terms::Budget)) && cost > allowance.left {
                return Ok(Err(Because::League { short_by: Pence::new((cost - allowance.left) as i64) }));
            }
        }
        let after = file.room.bill + extra;
        if file.arrears > 0 {
            // It still needs a side it can pay: a total ban would only sink it further.
            let carried = file.means.is_some_and(|means| after <= means * ARREARS_MEANS_PERCENT / 100);
            return Ok(if carried { Ok(Source::Means) } else { Err(Because::Arrears { owed: Pence::new(file.arrears as i64) }) });
        }
        Ok(match file.room.source(extra) {
            Err(room) => Err(Because::Budget { room: Pence::new(room as i64) }),
            // Last year's bill is no measure once the income behind it has gone.
            Ok(Source::Replacement) if file.means.is_none_or(|means| after <= means) => Ok(Source::Replacement),
            Ok(source @ (Source::Budget | Source::Replacement)) => match file.forecast.quote(&file.held, &hold, file.floor, &file.pay) {
                Verdict::Fits { .. } => Ok(source),
                Verdict::Refused(short) => Err(Because::Cash { date: short.date, gap: Pence::new(short.gap as i64) }),
            },
            Ok(source) => Ok(source),
        })
    }

    /// Count a wage as agreed: whatever is asked after it comes on top.
    pub(super) fn take(&mut self, world: &World, ask: &Ask, source: Source) -> Result<(), WorldError> {
        let extra = ask.extra();
        let hold = ask.hold(self.day);
        let day = self.day;
        let file = self.file(world, ask.team)?;
        file.room.take(extra, source);
        file.headroom -= with_tax(extra, file.pay.tax_percent);
        file.allowance = file.allowance.map(|a| if a.covers(world, ask, day) { Allowance { left: a.left - a.counts(ask, 0, day), ..a } } else { a });
        if extra > 0 {
            file.held.push(hold);
        }
        Ok(())
    }

    /// Would the board pay this fee and wage? The two together must fit the year's squad
    /// budget, or replace what the club has shed; its league must have room for the player;
    /// what is due today must be in the bank; and cash must hold every day until the last
    /// instalment is paid, with every live hold.
    pub(super) fn afford(&mut self, world: &World, purchase: &Purchase) -> Result<Result<Source, Because>, WorldError> {
        let (day, extra) = (self.day, purchase.ask.extra());
        let hold = purchase.hold(day);
        let today: i128 = hold.payments.iter().filter(|p| p.date <= day).map(|p| i128::from(p.amount.pence())).sum();
        let cash = account_balances(world.books().expect("a desk has books"), purchase.ask.team.0 as u32, &[1000])[0];
        let file = self.file(world, purchase.ask.team)?;
        if let Some(because) = file.banned {
            return Ok(Err(because));
        }
        if let Some(until) = file.no_fees.filter(|_| purchase.fee().is_positive()) {
            return Ok(Err(Because::NoFees { until }));
        }
        if file.arrears > 0 {
            return Ok(Err(Because::Arrears { owed: to_pence(file.arrears)? }));
        }
        if let Some(allowance) = file.allowance.filter(|a| a.tests(purchase) && a.covers(world, &purchase.ask, day)) {
            let cost = allowance.costs(purchase, day);
            if cost > allowance.left {
                return Ok(Err(Because::League { short_by: to_pence(cost - allowance.left)? }));
            }
        }
        let yearly = with_tax(extra, file.pay.tax_percent) + purchase.amortised(day, 365);
        let weekly = yearly * 100 / (100 + file.pay.tax_percent) / 52;
        let freed = if purchase.starts.is_some() { file.freed } else { 0 };
        let after = file.room.bill + weekly - freed;
        let headroom = file.headroom + with_tax(freed, file.pay.tax_percent);
        let source = if yearly <= headroom {
            Source::Budget
        } else if after <= file.room.replaced_to && file.means.is_none_or(|means| after <= means) {
            Source::Replacement
        } else {
            return Ok(Err(Because::Squad { room: to_pence(headroom.max(0))? }));
        };
        if today > cash {
            return Ok(Err(Because::Cash { date: day, gap: to_pence(today - cash)? }));
        }
        Ok(match file.forecast.quote(&file.held, &hold, file.floor, &file.pay) {
            Verdict::Fits { .. } => Ok(source),
            Verdict::Refused(short) => Err(Because::Cash { date: short.date, gap: to_pence(short.gap)? }),
        })
    }

    /// Count a purchase as done.
    pub(super) fn bought(&mut self, world: &World, purchase: &Purchase, source: Source) -> Result<(), WorldError> {
        let day = self.day;
        let file = self.file(world, purchase.ask.team)?;
        // The wages of those who go on 1 July pay for those who come first.
        let mut extra = purchase.ask.extra();
        if purchase.starts.is_some() {
            let paid = extra.clamp(0, file.freed);
            (extra, file.freed) = (extra - paid, file.freed - paid);
        }
        file.room.take(extra, source);
        file.headroom -= with_tax(extra, file.pay.tax_percent) + purchase.amortised(day, 365);
        file.allowance = file.allowance
            .map(|a| if a.tests(purchase) && a.covers(world, &purchase.ask, day) { Allowance { left: a.left - a.costs(purchase, day), ..a } } else { a });
        file.held.push(purchase.hold(day));
        Ok(())
    }

    /// The bill as its board counts it, what 1 July takes off it, and the headroom.
    #[cfg(test)]
    pub(super) fn figures(&mut self, world: &World, team: TeamId) -> (i128, i128, i128) {
        let file = self.file(world, team).unwrap();
        (file.room.bill, file.freed, file.headroom)
    }

    /// Count a player on `weekly` as sold. What the sale brings in is not spent again until
    /// the next event opens the club's books afresh.
    pub(super) fn sold(&mut self, world: &World, team: TeamId, weekly: u32) -> Result<(), WorldError> {
        let wage = i128::from(weekly) * 100;
        let file = self.file(world, team)?;
        file.room.take(-wage, Source::Nothing);
        file.headroom += with_tax(wage, file.pay.tax_percent);
        Ok(())
    }

    /// The most the board would pay up to `ask`, no less than the wage it replaces, in
    /// steps of `CUT_STEP`.
    pub(super) fn most(&mut self, world: &World, ask: &Ask) -> Result<u32, WorldError> {
        let (mut lo, mut hi) = (0, ask.weekly.saturating_sub(ask.was).saturating_sub(1) / CUT_STEP);
        while lo < hi {
            let mid = (lo + hi).div_ceil(2);
            let tried = Ask { weekly: ask.was + mid * CUT_STEP, ..*ask };
            if self.test(world, &tried)?.is_ok() { lo = mid } else { hi = mid - 1 }
        }
        Ok(ask.was + lo * CUT_STEP)
    }

    /// Keep a ruling. Signings are asked about every week, so a club's refusals of them
    /// are kept once a month.
    pub(super) fn rule(&mut self, ask: &Ask, deal: Deal, because: Because, answer: Answer) {
        let club = ask.team.0 as u32;
        let key = match (deal, answer) {
            (Deal::Signing | Deal::Recruit, Answer::Refused) => {
                format!("approve/{club}/refused/{}", crate::finance::ledger::Period::of(self.day))
            }
            (Deal::Purchase, Answer::Refused) => {
                format!("approve/{club}/purchase/{}", crate::finance::ledger::Period::of(self.day))
            }
            _ => format!("approve/{club}/{}/{}", ask.person.0, self.day),
        };
        self.rulings.push(Ruling {
            key,
            club,
            date: self.day,
            deal,
            player: ask.person.0,
            was: Pence::new(i64::from(ask.was) * 100),
            asked: Pence::new(i64::from(ask.weekly) * 100),
            because,
            answer,
        });
    }
}

/// A year of `weekly` with employer's tax, in pence.
fn with_tax(weekly: i128, tax_percent: i128) -> i128 {
    weekly * 52 * (100 + tax_percent) / 100
}

/// Days from `day` to the end of its season, both counted.
pub(super) fn days_to_june(day: NaiveDate) -> i64 {
    let end = NaiveDate::from_ymd_opt(day.year() + i32::from(day.month() >= 7), 7, 1).expect("1 July");
    (end - day).num_days()
}

impl World {
    /// The spending rule: when it took effect, and its model.
    pub fn spending_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Spending { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Have the boards approve every wage from the start of a new career. It needs the
    /// books open, with owners, and contracts that count available players.
    pub fn enable_spending(&mut self) -> Result<(), WorldError> {
        if self.spending_rule().is_some() {
            return Ok(());
        }
        let refuse = |why: &str| Err(WorldError::Finance(format!("enforced budgets need {why}")));
        if self.finance_rule().is_none_or(|(_, model)| model < 4) || self.books().is_none_or(|b| b.owners().next().is_none()) {
            return refuse("books opened from a pack with owners (--finance)");
        }
        if self.contracts_rule().is_none_or(|(_, model)| model < 4) {
            return refuse("contracts (--contracts)");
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
            payload: RulePayload::Spending { model: MODEL },
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        self.fit_opening_payrolls()
    }

    /// The opening contracts follow squad strength alone, so a strong squad at a small
    /// club can open on a payroll its income and owner could never have paid. Such a club's
    /// opening wages are cut together to the largest share of them that its forecast, with
    /// its owner's support and its bank facility, carries for `OPENING_COVER_MONTHS`. A
    /// club that can pay keeps every wage as drawn.
    fn fit_opening_payrolls(&mut self) -> Result<(), WorldError> {
        let clubs: Vec<u32> = self.books().expect("spending needs books").ledger().clubs().map(|(club, _)| club).collect();
        let drawn: Vec<(TeamId, u32)> = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?
            .contracts.iter().map(|c| (c.team, c.weekly)).collect();
        // Each club's share of its drawn wages, in hundredths: known to be paid, and the
        // most still to try.
        let mut range: BTreeMap<TeamId, (u32, u32)> = clubs.iter().map(|&c| (TeamId(u64::from(c)), (100, 100))).collect();
        let index = CashIndex::new(self);
        for (&team, (lo, _)) in &mut range {
            if !self.carries_payroll(team, &index)? {
                *lo = OPENING_FLOOR_PERCENT;
            }
        }
        while range.values().any(|(lo, hi)| lo < hi) {
            let tried = range.iter().map(|(&t, &(lo, hi))| { let mid = (lo + hi).div_ceil(2); (t, (mid, mid)) }).collect();
            self.set_opening_wages(&drawn, &tried);
            let index = CashIndex::new(self);
            for (&team, (lo, hi)) in range.iter_mut().filter(|(_, (lo, hi))| lo < hi) {
                let mid = tried[&team].0;
                if self.carries_payroll(team, &index)? { *lo = mid } else { *hi = mid - 1 }
            }
        }
        self.set_opening_wages(&drawn, &range);
        Ok(())
    }

    fn set_opening_wages(&mut self, drawn: &[(TeamId, u32)], shares: &BTreeMap<TeamId, (u32, u32)>) {
        let state = self.matchday.as_mut().expect("a career with contracts");
        for (contract, &(team, weekly)) in state.contracts.iter_mut().zip(drawn) {
            let share = shares.get(&team).map_or(100, |s| s.0);
            contract.weekly = if share == 100 { weekly } else { crate::contract::weekly(f64::from(weekly) * 0.52 * f64::from(share)) };
        }
        *self.standings.get_mut().unwrap_or_else(|e| e.into_inner()) = None;
    }

    /// Whether a club's cash and bank facility last `OPENING_COVER_MONTHS` on its contracts.
    fn carries_payroll(&self, team: TeamId, index: &CashIndex) -> Result<bool, WorldError> {
        let mut last = crate::finance::ledger::Period::of(self.today());
        for _ in 1..OPENING_COVER_MONTHS {
            last = last.next();
        }
        let forecast = self.forecast_at(team.0 as u32, Scenario::Base, self.now, index, Some(last.last_day()))?;
        Ok(forecast.low(&[]).1 >= -i128::from(self.facility(team.0 as u32).1.pence()))
    }

    /// The weekly wages, in pence before tax, that a club's income for the year carries
    /// after its running costs and interest. League prize money on the final table and what
    /// an owner may add are left out.
    fn wage_means(&self, club: u32, day: NaiveDate) -> i128 {
        let Some(books) = self.books() else { return 0 };
        let schedule = books.schedule_at(club, day).or_else(|| books.schedule_at(club, day.pred_opt()?));
        let Some(schedule) = schedule else { return 0 };
        let sum = |accounts: &[u16]| accounts.iter().map(|&a| i128::from(schedule.annual(a).pence())).sum::<i128>();
        let running = sum(&crate::finance::turn::OVERHEADS) + sum(&[crate::finance::turn::STAFF]);
        let staging = sum(&[4200, 4220]) * MATCHDAY_COST_PERCENT / 100;
        let debt = -account_balances(books, club, &[2100, 2105]).iter().sum::<i128>();
        let left = self.yearly_income(club, schedule, day) - running - staging - debt * BANK_RATE_BP / 10_000;
        left.max(0) * 100 / (100 + books.payroll_tax(club, day)) / 52
    }

    /// Put the desk's rulings on the books.
    pub(super) fn file_rulings(&mut self, desk: Option<Desk>) -> Result<(), WorldError> {
        for ruling in desk.map(|desk| desk.rulings).unwrap_or_default() {
            self.post(Command::Rule { ruling })?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::contract::OfferKind;
    use crate::{ENGLAND, OfferStatus, Until, WorkerCount, v2::career::MatchEngine};

    fn career(managed: u64, enforced: bool) -> World {
        let mut world = World::new_league(ENGLAND, 4, TeamId(managed), MatchEngine::V2).unwrap();
        let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(&super::super::finance::england_synthetic()).unwrap();
        if enforced {
            world.enable_spending().unwrap();
        }
        world
    }

    fn london(y: i32, m: u32, d: u32) -> SimInstant {
        SimInstant::from_london(NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(12, 0, 0).unwrap()).single().unwrap()
    }

    fn play_until(world: &mut World, end: SimInstant, until: Until) {
        while world.now() < end {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(until, WorkerCount::ONE).unwrap();
        }
    }

    fn bill(world: &World, club: u32, at: SimInstant) -> i128 {
        CashIndex::new(world).current_contracts(world, at).get(&club).into_iter().flatten().map(|c| i128::from(c.weekly) * 100).sum()
    }

    #[test]
    fn enforced_budgets_need_books_with_owners_and_a_new_career() {
        let mut world = World::new_league(ENGLAND, 4, TeamId(102), MatchEngine::V2).unwrap();
        assert!(world.enable_spending().unwrap_err().to_string().contains("--finance"));
        world.enable_finance().unwrap();
        assert!(world.enable_spending().is_err());
        assert!(career(102, false).spending_rule().is_none());
        assert_eq!(career(102, true).spending_rule().unwrap().1, MODEL);
    }

    /// The boards rule on the same wages however far each advance reaches, a cut raise is
    /// what its contract pays at most, and a club without budget or shed wages pays no
    /// more than it did.
    #[test]
    fn boards_cut_and_refuse_the_same_wages_stepped_and_skipped() {
        let end = london(2026, 10, 14);
        let mut world = career(102, true);
        let start = world.now();
        let clubs: Vec<u32> = world.books().unwrap().ledger().clubs().map(|(club, _)| club).collect();
        let over: Vec<u32> = clubs.iter().copied().filter(|&c| world.budget(c).unwrap().weekly_wages == 0).collect();
        assert!(over.len() >= 5, "only {} clubs start over their line", over.len());
        play_until(&mut world, end, Until::NextStop);
        let mut skipped = career(102, true);
        play_until(&mut skipped, end, Until::FullTime);
        let (state, other) = (world.matchday().unwrap(), skipped.matchday().unwrap());
        let by = |state: &crate::MatchdayState| -> Vec<_> { state.contracts.iter().filter(|c| c.signed < end).copied().collect() };
        assert_eq!(by(state), by(other));
        let rulings = |world: &World| -> Vec<Ruling> {
            world.books().unwrap().rulings().iter().filter(|r| r.date < end.to_london().date()).cloned().collect()
        };
        assert_eq!(rulings(&world), rulings(&skipped));
        let mut cuts = 0;
        for ruling in rulings(&world) {
            if let Answer::Cut { to } = ruling.answer {
                cuts += 1;
                assert!(ruling.was <= to && to < ruling.asked);
                let signed = state.contracts.iter().find(|c| c.person.0 == ruling.player && c.signed.to_london().date() == ruling.date);
                assert!(signed.is_none_or(|c| i64::from(c.weekly) * 100 == to.pence()));
            }
        }
        assert!(cuts >= 5, "only {cuts} cuts");
        for club in over {
            let emergency = rulings(&world).iter().any(|r| r.club == club && r.answer == Answer::Emergency);
            assert!(emergency || bill(&world, club, end) <= bill(&world, club, start), "club {club} spent past its line");
        }
        // The observed career signs what the boards refused here.
        let mut observed = career(102, false);
        play_until(&mut observed, end, Until::NextStop);
        assert!(observed.books().unwrap().rulings().is_empty());
        assert_ne!(by(observed.matchday().unwrap()), by(state));
        assert_no_free_overdraft(&world);
        world.check().unwrap();
    }

    /// Every club's cash after each journal, in order: never below zero.
    fn assert_no_free_overdraft(world: &World) {
        let books = world.books().unwrap();
        for (club, _) in books.ledger().clubs() {
            let mut cash = 0i128;
            for journal in books.ledger().journals_of(club) {
                cash += journal.request.lines.iter().filter(|l| l.account == 1000).map(|l| i128::from(l.amount.pence())).sum::<i128>();
                assert!(cash >= 0, "club {club} has {cash} after {}", journal.request.key);
            }
            let (drawn, limit) = world.facility(club);
            assert!(!drawn.is_negative());
            // A club that goes down keeps what it drew on the larger income.
            assert!(drawn <= limit || drawn.pence() < limit.pence() * 20, "club {club} has drawn {drawn} of {limit}");
            assert!(books.reconcile(club).is_empty(), "club {club}");
        }
    }

    /// A club whose cash runs out borrows to its limit, then leaves bills unpaid and signs
    /// nobody while it does. It never pays from below zero.
    #[test]
    fn a_club_out_of_cash_borrows_then_owes_and_signs_only_what_its_income_carries() {
        let mut world = career(102, true);
        let club = world.books().unwrap().ledger().clubs().last().unwrap().0;
        let cash = super::super::finance::account_balances(world.books().unwrap(), club, &[1000])[0];
        assert!(cash > 0);
        let gone = Pence::new(cash as i64);
        let day = world.today();
        world
            .post(Command::Post {
                request: crate::finance::ledger::Request {
                    key: "test/gone".into(),
                    club,
                    currency: crate::finance::ledger::Currency::Gbp,
                    effective: day,
                    reason: crate::finance::ledger::Reason::Payment,
                    memo: "test".into(),
                    lines: vec![crate::finance::ledger::Line::debit(5420, gone), crate::finance::ledger::Line::credit(1000, gone)],
                    reverses: None,
                },
            })
            .unwrap();
        // No owner steps in for this one.
        let limit = world.facility(club).1;
        assert!(limit.is_positive());
        // Before the opening pack's own bills, from the 28th.
        let day = day.checked_add_days(chrono::Days::new(10)).unwrap();
        let bill = |key: &str, kind, amount: i64, due| crate::finance::books::Raise {
            key: key.into(),
            club,
            side: crate::finance::books::Side::Payable,
            kind,
            account: 2000,
            party: crate::finance::ledger::Party::External(1),
            counter: 5420,
            amount: Pence::new(amount),
            effective: world.today(),
            due,
            reason: crate::finance::ledger::Reason::Payment,
            memo: "test".into(),
        };
        use crate::finance::books::Kind;
        let raises = [
            bill("test/supplier", Kind::Other, limit.pence(), day),
            bill("test/wages", Kind::Wages, limit.pence() / 2, day),
        ];
        for raise in raises {
            world.post(Command::Raise { raise }).unwrap();
        }
        world.pay_bills(day).unwrap();
        let tomorrow = day.succ_opt().unwrap();
        let books = world.books().unwrap();
        // The wages in full and what is left of the facility to the supplier.
        assert!(books.obligation_by_key("test/wages").unwrap().outstanding().is_zero());
        assert_eq!(world.facility(club).0, limit);
        let arrears = books.arrears(club, tomorrow);
        assert!(arrears.owed > 0 && arrears.wages == 0 && arrears.oldest >= 1, "{arrears:?}");
        assert_no_free_overdraft(&world);
        // Nothing more to pay with: the next day changes nothing.
        let log = books.log().len();
        world.pay_bills(tomorrow).unwrap();
        assert_eq!(world.books().unwrap().log().len(), log);
        let at = london(tomorrow.year(), tomorrow.month(), tomorrow.day());
        let mut desk = Desk::open(&world, at).unwrap();
        let ask = Ask { team: TeamId(u64::from(club)), person: PersonId(1), was: 0, weekly: 1, until: london(2028, 6, 30) };
        assert!(matches!(desk.test(&world, &ask).unwrap(), Err(Because::Arrears { .. })));
        assert!(desk.test(&world, &Ask { was: 1, ..ask }).unwrap().is_ok());
        // With its wages down to what its income carries it may sign again, and no further.
        let means = world.wage_means(club, tomorrow);
        assert!(means > 0);
        for contract in world.matchday.as_mut().unwrap().contracts.iter_mut().filter(|c| c.team == ask.team) {
            contract.weekly = 0;
        }
        let mut desk = Desk::open(&world, at).unwrap();
        let most = (means * ARREARS_MEANS_PERCENT / 100 / 100) as u32;
        assert_eq!(desk.test(&world, &Ask { weekly: most, ..ask }).unwrap(), Ok(Source::Means));
        assert!(matches!(desk.test(&world, &Ask { weekly: most + 1, ..ask }).unwrap(), Err(Because::Arrears { .. })));
        desk.take(&world, &Ask { weekly: most, ..ask }, Source::Means).unwrap();
        assert!(desk.test(&world, &ask).unwrap().is_err());
    }

    /// The manager's offers go to his board: one past its budget is refused with the most
    /// it would pay, which it then accepts; his open offers count against the next one and
    /// against any hold; and an offer the club can no longer afford on the day is refused.
    #[test]
    fn the_managers_offers_need_his_board() {
        // The managed club: one with a budget and little enough of it to reach.
        let probe = career(102, true);
        let club = probe.books().unwrap().ledger().clubs().map(|(club, _)| club)
            .filter(|&c| probe.managed_club().is_some_and(|_| c < 200))
            .filter(|&c| {
                let b = probe.budget(c).unwrap();
                b.weekly_wages > 5_000_00 && b.weekly_wages < bill(&probe, c, probe.now()) / 12 && b.fee_by_cash > 0
            })
            .min()
            .expect("a club with a small budget");
        let mut world = career(u64::from(club), true);
        let review = super::super::contracts::next_review(world.now());
        let mut ours: Vec<_> = world.matchday().unwrap().players.values()
            .filter(|p| p.team.0 == u64::from(club))
            .map(|p| (world.contract_at(p.id, world.now()).unwrap().expires, p.id))
            .collect();
        ours.sort();
        let (first, second) = (ours[0].1, ours[1].1);
        let wage = |world: &World, person| world.contract_at(person, world.now()).unwrap().weekly;
        let room = (world.budget(club).unwrap().weekly_wages / 100) as u32;
        let refused = world.offer(first, OfferKind::Renew, wage(&world, first) + room + 100, 3).unwrap_err().to_string();
        assert!(refused.contains("the board refuses"), "{refused}");
        let most: u32 = refused.split("up to £").nth(1).unwrap().split(' ').next().unwrap().parse().unwrap();
        assert!(most > wage(&world, first), "{refused}");
        // A hold that fits now does not once the offer is open.
        let day = world.now().to_london().date();
        let hold = |pounds: i64| Reservation {
            key: "bid".into(),
            club,
            memo: "fee".into(),
            payments: vec![Payment { date: day, amount: Pence::new(pounds * 100) }],
            wage: None,
        };
        let fits = |world: &World, pounds: i64| matches!(world.quote(&hold(pounds)).unwrap(), Verdict::Fits { .. });
        let (mut lo, mut hi) = (0i64, 2_000_000_000);
        while lo + 1 < hi {
            let mid = (lo + hi) / 2;
            if fits(&world, mid) { lo = mid } else { hi = mid }
        }
        world.offer(first, OfferKind::Renew, most, 3).unwrap();
        assert!(lo == 0 || !fits(&world, lo), "an open offer's wage is not held");
        // What is left does not stretch to the same raise again.
        let raise = most - wage(&world, first);
        assert!(world.offer(second, OfferKind::Renew, wage(&world, second) + raise, 3).is_err());
        // The cash goes elsewhere before he answers (past the quote, as nothing else can).
        world.post(Command::Reserve { reservation: hold(lo.max(1)) }).unwrap();
        play_until(&mut world, review, Until::NextStop);
        let row = &world.offers().unwrap()[0];
        assert!(matches!(row.status, OfferStatus::Refused | OfferStatus::Declined), "{:?}", row.status);
        assert!(row.status == OfferStatus::Refused, "he turned it down before the board looked: pick another seed");
        assert!(world.contract_at(first, world.now()).unwrap().weekly < most);
    }

    /// A club over its line and short of a keeper still fields one: the board pays the
    /// cheapest who will come and the ruling says why.
    #[test]
    fn a_club_short_of_a_side_pays_and_the_books_say_so() {
        let mut world = career(102, true);
        let review = super::super::contracts::next_review(world.now());
        let club = world.books().unwrap().ledger().clubs().map(|(club, _)| club)
            .find(|&c| c != 102 && world.budget(c).unwrap().weekly_wages == 0)
            .unwrap();
        let keepers = |world: &World| world.matchday().unwrap().players.values()
            .filter(|p| p.team.0 == u64::from(club) && p.position == crate::Position::Goalkeeper)
            .map(|p| p.id)
            .collect::<Vec<_>>();
        for keeper in keepers(&world).into_iter().skip(1) {
            world.move_player(keeper, TeamId::NONE).unwrap();
        }
        assert_eq!(keepers(&world).len(), 1);
        play_until(&mut world, review, Until::NextStop);
        assert!(keepers(&world).len() >= 2);
        let paid: Vec<_> = world.books().unwrap().rulings().iter().filter(|r| r.club == club && r.answer == Answer::Emergency).collect();
        assert!(!paid.is_empty(), "no emergency on the books");
    }

    /// Three seasons under enforced budgets: every club can always field a side, the
    /// books reconcile, and stepped and skipped careers end the same.
    #[test]
    #[ignore = "three seasons twice: run in release"]
    fn three_enforced_seasons_keep_every_side_and_skip_exactly() {
        let end = london(2029, 7, 3);
        let mut world = career(102, true);
        while world.now() < end {
            let next = SimInstant::from_seconds(world.now().seconds() + 1);
            play_until(&mut world, next, Until::NextStop);
            let state = world.matchday().unwrap();
            for &team in state.clubs.keys() {
                let squad: Vec<_> = state.players.values().filter(|p| p.team == team).collect();
                let keepers = squad.iter().filter(|p| p.position == crate::Position::Goalkeeper).count();
                assert!(keepers >= 2 && squad.len() - keepers >= 14, "{team:?} has {keepers} of {} at {}", squad.len(), world.now());
            }
        }
        let mut skipped = career(102, true);
        play_until(&mut skipped, end, Until::FullTime);
        let june = crate::finance::ledger::Period { year: 2029, month: 6 };
        for (club, _) in world.books().unwrap().ledger().clubs() {
            let closes = |world: &World| world.books().unwrap().ledger().closes(club).iter().filter(|c| c.period <= june).cloned().collect::<Vec<_>>();
            assert_eq!(closes(&world), closes(&skipped), "club {club}");
            assert!(world.books().unwrap().reconcile(club).is_empty(), "club {club}");
        }
        let turn = NaiveDate::from_ymd_opt(2029, 7, 1).unwrap();
        let rulings = |world: &World| world.books().unwrap().rulings().iter().filter(|r| r.date <= turn).cloned().collect::<Vec<_>>();
        assert_eq!(rulings(&world), rulings(&skipped));
        assert_no_free_overdraft(&world);
    }
}
