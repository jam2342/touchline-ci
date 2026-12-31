//! A club's cash forecast and the affordability quote (finance plan step F6), built from
//! the same rules the books post by: what it holds and is owed, the payroll its contracts
//! guarantee (renewed at the same wage once they expire, as an estimate), its run-rates
//! with each published league game's money on the day, and the season turns ahead under a
//! scenario. `crate::finance::forecast` checks the flows; this only builds them.

use std::collections::HashMap;

use chrono::{Datelike, Months, NaiveDate};

use super::finance::{
    OnLoan,
    AMORTISATION_DAYS, CashIndex, LEAGUE_DAY, MATCHDAY_COST_PERCENT, NI_PERCENT, POOL_HOME_GAMES, TAX_DAY, WAGES_DAY, account_balances, last_top,
    seasons_up,
};
use super::{SimInstant, World, WorldError, season_of};
use crate::finance::books::{Schedule, Side};
use crate::finance::forecast::{Basis, Flow, Forecast, PayCalendar, Reservation, Support, Verdict};
use crate::finance::ledger::Period;
use crate::finance::money::Pence;
use crate::finance::owner::{Budget, Owner};
use crate::finance::turn::{OVERHEADS, STAFF};

/// How far the forecast looks: this month and the 35 after it (finance plan, "Five
/// separate questions").
pub const HORIZON_MONTHS: u32 = 36;
/// The cash a top-division club's board keeps in hand (spec 07 §5.13's £12.5m runway
/// line); other clubs' boards hold none yet.
pub const CASH_FLOOR_TOP: i128 = 12_500_000 * 100;
/// The payroll's pay days and England's employer's tax, as the books post them;
/// `World::pay` has each club's.
pub const PAY: PayCalendar = PayCalendar { wages_day: WAGES_DAY, tax_day: TAX_DAY, tax_percent: NI_PERCENT };
/// The bank's rate, as the books charge it (basis points a year).
const BANK_RATE_BP: i128 = 650;

/// A Premier League board keeps squad cost three points under the levy line, 85% of
/// football revenue (the rule review's green line; spec 07 §5.14's "Red − 3pp" predates it).
pub const TOP_STANCE_CAP: u16 = 8_200;
/// Where UEFA's 70% is enforced, a club in one of its league phases keeps as far inside it
/// (`rules::uefa`), whatever its own league allows.
pub const EUROPE_STANCE_CAP: u16 = 6_700;
/// The months of wages and running costs a board keeps in hand above its floor before it
/// counts money as spare (spec 07 §5.14's transfer cash line).
const RESERVE_MONTHS: i128 = 3;
/// The fee steps the board's cash guidance searches in: £100,000.
const FEE_STEP: i128 = 10_000_000;
/// The largest fee it looks for: £1bn.
const FEE_STEPS: i128 = 10_000;

/// A club's budget as its board sets it now (spec 07 §5.14), with the cash it can pay.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClubBudget {
    pub club: u32,
    pub budget: Budget,
    pub owner: Option<Owner>,
    /// What the owner could still put in this financial year, at his present willingness.
    pub owner_room: i128,
    /// The largest fee, paid a third on the 1st of next month and a third a year later for
    /// two years, that a quote
    /// accepts with the club's live holds.
    pub fee_by_cash: i128,
    /// The board's transfer guidance: the lower of that and the squad-cost line.
    pub transfer: i128,
    /// New weekly wages the wage budget pays for, before employer's tax.
    pub weekly_wages: i128,
}

/// What the seasons ahead hold.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    /// The club stays where it is.
    Base,
    /// It goes down at the next turn and stays down.
    Relegation,
    /// It stays up for a season, then goes down and stays down.
    RelegationNext,
    /// It goes up at the next turn and stays up.
    Promotion,
}

impl World {
    /// The cash floor a club's board keeps: by the division it plays in now.
    pub fn cash_floor(&self, club: u32) -> i128 {
        self.cash_floor_at(&CashIndex::new(self), club, self.now)
    }

    /// The moment a club's figures are read at for a decision at `at`: `at` itself, or, on
    /// the first day of a season whose run-rates the books have not set yet, the day before.
    pub(super) fn figures_at(&self, club: u32, at: SimInstant) -> SimInstant {
        let day = at.to_london().date();
        let yesterday = day.pred_opt().expect("a date");
        let turning = self.books().is_some_and(|books| {
            books.schedule_at(club, day).is_none() && books.schedule_at(club, yesterday).is_some()
        });
        if turning {
            SimInstant::from_london(yesterday.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon")
        } else {
            at
        }
    }

    /// The floor a club's board keeps at `at`, by the season its figures are read in.
    pub(super) fn floor_at(&self, index: &CashIndex, club: u32, at: SimInstant) -> i128 {
        self.cash_floor_at(index, club, self.figures_at(club, at))
    }

    fn cash_floor_at(&self, index: &CashIndex, club: u32, at: SimInstant) -> i128 {
        let season = season_of(at);
        let seasons = &index.divisions;
        let division = seasons.get(&season).and_then(|d| d.get(&club)).copied();
        let turn = self.books().and_then(|b| b.turn());
        let pool = || turn.and_then(|t| t.divisions.iter().map(|d| d.division).max()).unwrap_or(1);
        let money = turn.and_then(|t| t.division(division.unwrap_or_else(pool)));
        match money.and_then(|m| m.local.as_ref()) {
            Some(local) => i128::from(local.floor.pence()),
            None if division == Some(1) => CASH_FLOOR_TOP,
            None => 0,
        }
    }

    /// Would `reservation` fit with the club's live holds, the manager's open offers among
    /// them under the spending rule? Changes nothing.
    pub fn quote(&self, reservation: &Reservation) -> Result<Verdict, WorldError> {
        reservation.check().map_err(|e| WorldError::Finance(format!("reservation {}: {e}", reservation.key)))?;
        let today = self.now.to_london().date();
        if reservation.payments.iter().any(|p| p.date < today) || reservation.wage.as_ref().is_some_and(|w| w.from < today) {
            return Err(WorldError::Finance(format!("reservation {} pays before today ({today})", reservation.key)));
        }
        let index = CashIndex::new(self);
        let forecast = self.forecast_at(reservation.club, Scenario::Base, self.now, &index, None)?;
        let books = self.books().expect("forecast checked the books");
        let mut held: Vec<Reservation> = books.reservations(reservation.club).cloned().collect();
        held.extend(self.offer_holds(reservation.club));
        Ok(forecast.quote(&held, reservation, self.cash_floor_at(&index, reservation.club, self.now), &self.pay(reservation.club, today)))
    }

    /// A club's budget for new players now: its board's stance on this season's football
    /// revenue (at one place lower than today, for merit) less the wages its contracts
    /// pay and the amortisation it carries, 65% of the rest for wages and 35% for fees
    /// amortised over five years, and the largest fee its cash takes in a standard profile.
    pub fn budget(&self, club: u32) -> Result<ClubBudget, WorldError> {
        let index = CashIndex::new(self);
        let forecast = self.forecast_at(club, Scenario::Base, self.now, &index, None)?;
        let budget = self.board_budget(club, self.now, &index);
        let books = self.books().expect("forecast checked the books");
        let today = self.now.to_london().date();
        let owner = books.owner(club).copied();
        let owner_room = owner.map_or(0, |o| {
            let history = books.funding(club);
            let put_in: i128 = history.iter().map(|(_, a)| a).sum();
            (o.room(today, history) as f64 * o.willingness(put_in)) as i128
        });
        // The largest standard fee a quote accepts, searched in £100,000 steps.
        let held: Vec<Reservation> = books.reservations(club).cloned().collect();
        let floor = self.cash_floor_at(&index, club, self.now);
        let pay = self.pay(club, today);
        let fits = |steps: i128| -> bool {
            let fee = steps * FEE_STEP;
            let third = fee / 3;
            // From the 1st of next month, when the owner next decides.
            let first = Period::of(today).next().first_day();
            let payments = [(0u32, fee - 2 * third), (12, third), (24, third)]
                .into_iter()
                .map(|(months, amount)| crate::finance::forecast::Payment {
                    date: first.checked_add_months(Months::new(months)).expect("a date"),
                    amount: Pence::new(amount as i64),
                })
                .collect();
            let probe = Reservation { key: "budget/standard-fee".into(), club, memo: "the board's guidance".into(), payments, wage: None };
            matches!(forecast.quote(&held, &probe, floor, &pay), Verdict::Fits { .. })
        };
        let (mut lo, mut hi) = (0i128, FEE_STEPS);
        if !fits(1) {
            hi = 0;
        }
        while lo < hi {
            let mid = (lo + hi + 1) / 2;
            if fits(mid) { lo = mid } else { hi = mid - 1 }
        }
        let fee_by_cash = lo * FEE_STEP;
        Ok(ClubBudget {
            club,
            budget,
            owner,
            owner_room,
            fee_by_cash,
            transfer: fee_by_cash.min(budget.fee_by_squad_cost),
            weekly_wages: Self::weekly_wages(&budget, pay.tax_percent),
        })
    }

    /// New weekly wages a wage budget pays for, before employer's tax.
    pub(super) fn weekly_wages(budget: &Budget, tax_percent: i128) -> i128 {
        budget.wage_budget * 100 / (100 + tax_percent) / 52
    }

    /// The board's budget for a club at `at` (spec 07 §5.14): its stance on this season's
    /// football revenue, at one place lower than the table has it, less the wages its
    /// contracts pay and the amortisation it carries.
    pub(super) fn board_budget(&self, club: u32, at: SimInstant, index: &CashIndex) -> Budget {
        let books = self.books().expect("a club with a budget has books");
        let day = at.to_london().date();
        let at = self.figures_at(club, at);
        let today = at.to_london().date();
        let season = season_of(at);
        let division = index.divisions.get(&season).and_then(|d| d.get(&club)).copied();
        let mut stance = books.owner(club).map_or(8_500, |o| o.stance);
        let money = books.turn().and_then(|t| t.division(division?));
        match money.and_then(|m| m.local.as_ref()) {
            Some(local) => stance = stance.min(local.stance_cap.unwrap_or(stance)),
            None if division == Some(1) => stance = stance.min(TOP_STANCE_CAP),
            None => {}
        }
        if self.regulation_enforced() && self.european_league_clubs(at).is_ok_and(|clubs| clubs.contains_key(&club)) {
            stance = stance.min(EUROPE_STANCE_CAP);
        }
        let mut revenue: i128 = books
            .schedule_at(club, today)
            .map_or(0, |s| {
                s.revenue() + self.europe_income(club, s, at, index)
            });
        if let (Some(d), Some(money)) = (division, money) {
            if money.pays_places()
                && let Ok(table) = index.final_table(self, d, season, at)
            {
                let n = table.len();
                let place = table.iter().position(|t| t.0 as u32 == club).map_or(n, |i| i + 1);
                revenue += money.place_money((place + 1).min(n), n);
            }
        }
        let noon = SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon");
        let current = index.current_contracts(self, noon);
        let wages: i128 = current
            .get(&club)
            .into_iter()
            .flatten()
            .map(|c| i128::from(c.committed()) * 100 * 52)
            .sum::<i128>();
        // What those who have signed to come add to it, over those who will have gone.
        let (come, go) = self.wages_ahead(club, at, index);
        let wages = (wages + (come - go).max(0) * 52)
            * (100 + books.payroll_tax(club, today))
            / 100;
        let assets = account_balances(books, club, &[1200, 1210]);
        let (cost, posted) = books.registered(club);
        let pooled = (assets[0] - cost, assets[1] + posted);
        let amortisation = (pooled.0 * 365 / AMORTISATION_DAYS).min(pooled.0 + pooled.1).max(0)
            + books.amortisation_ahead(club, today);
        // What the manager has given up for the training ground and the academy this year.
        Budget::new(stance, revenue, wages, amortisation).less(self.given_up(club, today))
    }

    /// Whether money held for a day gone by still counts (finance model 6).
    fn holds_stay(&self) -> bool {
        self.finance_rule().is_some_and(|(_, model)| model >= 6)
    }

    /// What a club holds on `day` that it will not need: the lowest its cash goes over the
    /// forecast with its holds and without its owner, less the reserve its board keeps,
    /// the floor and `RESERVE_MONTHS` of wages and running costs (spec 07 §5.14).
    pub(super) fn spare(&self, club: u32, day: NaiveDate, index: &CashIndex)
        -> Result<i128, WorldError> {
        let midnight = day.and_hms_opt(0, 0, 0).expect("midnight");
        let start = SimInstant::from_london(midnight).single().expect("midnight");
        let mut forecast = self.forecast_at(club, Scenario::Base, start, index, None)?;
        forecast.support = None;
        let books = self.books().expect("forecast checked the books");
        let holds: Vec<Flow> = books.reservations(club).flat_map(|r| r.flows(&PAY, forecast.due())).collect();
        let running: i128 = books.schedule_at(club, day).map_or(0, |s| {
            OVERHEADS.iter().chain([&STAFF]).map(|&a| i128::from(s.annual(a).pence())).sum()
        });
        let fixed = self.board_budget(club, start, index).wages + running;
        let reserve = self.floor_at(index, club, start) + fixed * RESERVE_MONTHS / 12;
        Ok(forecast.low(&holds).1 - reserve)
    }

    /// A club's cash from today over the horizon, under `scenario`, with its owner's
    /// support.
    pub fn forecast(&self, club: u32, scenario: Scenario) -> Result<Forecast, WorldError> {
        self.forecast_at(club, scenario, self.now, &CashIndex::new(self), None)
    }

    /// The forecast as it stands at `at`, which may be earlier than now: the books post a
    /// day once it is over, so the owner's decision on the 1st reads the world as of the
    /// start of that day. It reads only what was known then: contracts signed by noon,
    /// the table at `at`, and every league game from that day on.
    ///
    /// With `until` (the last day of a month) it builds only the flows dated by then, the
    /// same ones, unlabelled, and ends its horizon there: enough for an owner's decision.
    pub(super) fn forecast_at(&self, club: u32, scenario: Scenario, at: SimInstant, index: &CashIndex, until: Option<NaiveDate>)
        -> Result<Forecast, WorldError> {
        let books = self.books().ok_or_else(|| WorldError::Finance("this career has no books".into()))?;
        let opened = books.ledger().opened(club).ok_or_else(|| WorldError::Finance(format!("club {club} has no books")))?;
        if self.matchday.is_none() {
            return Err(WorldError::NoMatchday);
        }
        let day = at.to_london().date();
        let at = self.figures_at(club, at);
        let today = at.to_london().date();
        // Nobody funds a club in administration, and its old debts wait for its sale.
        let support = books.owner(club).filter(|_| books.in_administration(club).is_none()).map(|&owner| Support {
            owner,
            floor: self.cash_floor_at(index, club, at),
            history: books.funding(club).to_vec(),
            opened,
        });
        let this_month = Period::of(today);
        let whole = this_month.first_day().checked_add_months(Months::new(HORIZON_MONTHS)).expect("a date").pred_opt().expect("a date");
        let horizon = until.map_or(whole, |day| day.min(whole));
        let label = until.is_none();
        let what = |text: &str| if label { text.to_string() } else { String::new() };
        let mut flows: Vec<Flow> = Vec::new();
        let pay = self.pay(club, today);

        // What it is owed and owes, on the day it falls due (today if overdue).
        for o in books.open_obligations(club).filter(|o| o.outstanding().is_positive() && !books.frozen(o)) {
            let amount = i128::from(o.outstanding().pence());
            let amount = if o.side == Side::Receivable { amount } else { -amount };
            flows.push(Flow { date: o.due.max(today), amount, basis: Basis::Booked, what: what(&o.key) });
        }

        // A levy its league has notified, before it is billed.
        for (date, amount) in books.levies_expected(club, today) {
            flows.push(Flow { date, amount: -i128::from(amount.pence()), basis: Basis::Contracted, what: what("a notified levy") });
        }

        // The payroll: each contract to its expiry, then renewed at the same wage. This
        // month's is raised at its end, so it counts from the month's first day (or the
        // next one's if the books have closed it already).
        let counting = if books.ledger().is_closed(club, this_month) { this_month.next() } else { this_month };
        let from = counting.first_day().max(opened);
        let noon = SimInstant::from_london(day.and_hms_opt(12, 0, 0).expect("noon")).single().expect("noon");
        let current = index.current_contracts(self, noon);
        for wage in current.get(&club).into_iter().flatten() {
            let mut weekly = i128::from(wage.weekly) * 100;
            let mut from = from;
            let ends = wage.expires.to_london().date().pred_opt().expect("a date");
            if let Some(OnLoan::Away { back, full }) = wage.loan {
                // The borrower pays the rest until he is back.
                let last = back.pred_opt().expect("a date").min(horizon);
                pay.push(&mut flows, weekly, (from, last), Basis::Contracted, label.then_some("payroll of players on loan"));
                (weekly, from) = (i128::from(full) * 100, from.max(back));
            }
            // A long deal signed under 18 pays a tenth more from its fourth season.
            if let Some((rise, more)) = wage.later.filter(|&(rise, _)| rise > from && rise <= ends) {
                let last = rise.pred_opt().expect("a date").min(horizon);
                pay.push(&mut flows, weekly, (from, last), Basis::Contracted, label.then_some("payroll"));
                (weekly, from) = (i128::from(more) * 100, rise);
            }
            pay.push(&mut flows, weekly, (from, ends.min(horizon)), Basis::Contracted, label.then_some("payroll"));
            // One who has signed for somebody else is not renewed.
            if ends < horizon && !matches!(wage.loan, Some(OnLoan::Here)) && books.agreed(wage.person.0, day).is_none() {
                let renewed = (ends.succ_opt().expect("a date"), horizon);
                pay.push(&mut flows, weekly, renewed, Basis::Estimated, label.then_some("payroll renewed"));
            }
        }

        // Those who have signed to come once their contracts elsewhere are up.
        for a in books.agreed_at(club, day).0 {
            let weekly = i128::from(a.weekly) * 100;
            pay.push(&mut flows, weekly, (a.starts, a.until.min(horizon)), Basis::Contracted, label.then_some("payroll of players to come"));
            if a.until < horizon {
                let renewed = (a.until.succ_opt().expect("a date"), horizon);
                pay.push(&mut flows, weekly, renewed, Basis::Estimated, label.then_some("payroll renewed"));
            }
            if a.agent.is_positive() && a.due <= horizon {
                flows.push(Flow { date: a.due, amount: -i128::from(a.agent.pence()), basis: Basis::Contracted, what: what("agents of players to come") });
            }
        }

        // Interest on today's bank debt, each month.
        let debt = -account_balances(books, club, &[2100, 2105]).iter().sum::<i128>();
        let mut period = counting;
        while period.first_day() <= horizon {
            let days = i128::from((period.last_day() - period.first_day().max(opened)).num_days() + 1);
            let interest = debt * BANK_RATE_BP * days / (10_000 * 365);
            if interest > 0 {
                flows.push(Flow { date: period.last_day(), amount: -interest, basis: Basis::Scheduled, what: what("interest") });
            }
            period = period.next();
        }

        // The seasons: this one's schedule, then each turn's under the scenario.
        let cut = |flows: &mut Vec<Flow>| {
            if let Some(day) = until {
                flows.retain(|f| f.date <= day);
            }
        };
        // Cash less what is drawn on the bank facility: a surplus repays it first.
        let opening = account_balances(books, club, &[1000, 2105]).iter().sum();
        let Some(now) = books.schedule_at(club, today).cloned() else {
            cut(&mut flows);
            return Ok(Forecast { club, start: today, horizon, opening, flows, support, overdue: self.holds_stay() });
        };
        let seasons = &index.divisions;
        let season = season_of(at);
        let pool = seasons.get(&season).and_then(|d| d.values().max()).map_or(1, |&lowest| lowest + 1);
        let division = seasons.get(&season).and_then(|d| d.get(&club)).copied().unwrap_or(pool);
        let mut plan: Vec<(Schedule, u8, Basis)> = vec![(now.clone(), division, Basis::Scheduled)];
        if let Some(turn) = books.turn() {
            let mut top = last_top(seasons, club, season + 1, turn.history.get(&club).copied());
            let ahead_in = |t: u16| match scenario {
                Scenario::Base => division,
                Scenario::RelegationNext if t == season + 1 => division,
                Scenario::Relegation | Scenario::RelegationNext => (division + 1).min(pool),
                Scenario::Promotion => division.saturating_sub(1).max(1),
            };
            let (mut last, mut from_division, mut t) = (now, division, season + 1);
            while last.until < whole {
                let ahead = ahead_in(t);
                let parachute = if ahead == 1 { None } else { top.and_then(|(l, run)| turn.parachute_year(t, l, run)) };
                let relief = turn.parachute.bands.as_ref().filter(|_| from_division == 1 && ahead != 1).and_then(|bands| {
                    let up = seasons_up(turn, seasons, club);
                    Some(bands.pay(bands.cap, &[bands.due(t, &up)?]).0[0])
                });
                let start = last.until.succ_opt().expect("a date");
                let until = last.until.with_year(last.until.year() + 1).unwrap_or(last.until + chrono::Duration::days(365));
                let mut next = turn
                    .next_schedule_with(&last, (from_division, ahead), parachute, relief.unwrap_or(Pence::ZERO), None,
                        self.next_sponsors(&last, (from_division, ahead), day, index)?, (start, until))
                    .map_err(|e| WorldError::Finance(format!("club {club}'s forecast: {e}")))?;
                if t == season + 1 {
                    self.foresee_prices(club, season, &mut next)?;
                }
                if ahead == 1 {
                    top = Some((t, top.filter(|&(l, _)| l + 1 == t).map_or(1, |(_, run)| run.saturating_add(1))));
                }
                plan.push((next.clone(), ahead, Basis::Estimated));
                (last, from_division, t) = (next, ahead, t + 1);
            }
        }

        // League games still to play this season, by club and month.
        let mut games_by_month: HashMap<Period, i128> = HashMap::new();
        let mut matchdays: Vec<(NaiveDate, bool)> = Vec::new();
        for &(day, home) in index.league_games(season, club) {
            *games_by_month.entry(Period::of(day)).or_default() += 1;
            // The books post a game's money when its day is over, so every game from
            // today on is still to come, played or not.
            if day >= today {
                matchdays.push((day, home));
            }
        }
        let (home_games, all_games) = index.games(season, club);
        let league_money_day = |p: Period| {
            let next = p.next();
            NaiveDate::from_ymd_opt(next.year, next.month, LEAGUE_DAY).expect("a valid day")
        };
        // Its place in a division it plays in, from the bottom.
        let from_bottom = |d: u8| -> usize {
            let Ok(table) = index.final_table(self, d, season, at) else { return 0 };
            match scenario {
                Scenario::Relegation if d == 1 => 3,
                _ => table.len() - table.iter().position(|t| t.0 as u32 == club).unwrap_or(table.len().saturating_sub(1)),
            }
        };
        let managers = self.managers_bill(club, today);
        for (k, (schedule, div, basis)) in plan.iter().enumerate() {
            let is_now = k == 0;
            let in_pool = if is_now { all_games == 0 } else { *div == pool };
            let annual = |a: u16| i128::from(schedule.by_time(a).pence());
            if !is_now && annual(4210) > 0 {
                flows.push(Flow { date: schedule.from, amount: annual(4210), basis: *basis, what: what("season tickets sold") });
            }
            // The sponsors' invoices to come: those raised are among what it is owed.
            for (date, amount) in self.sponsors_to_pay(schedule, club, today) {
                flows.push(Flow { date, amount, basis: if is_now { Basis::Contracted } else { *basis }, what: what("sponsors") });
            }
            let mut period = Period::of(schedule.from.max(today)).max(counting);
            while period.first_day() <= schedule.until && period.first_day() <= horizon {
                let first = period.first_day().max(schedule.from).max(opened);
                let days = i128::from((period.last_day() - first).num_days() + 1);
                let by_time = |a: u16| annual(a) * days / 365;
                let end = period.last_day();
                let mut income: Vec<u16> = vec![4300, 4310, 4320, 4340];
                let mut costs: Vec<u16> = vec![5130, 5140, 5420, 5430];
                if in_pool {
                    income.extend([4200, 4220]);
                    costs.push(5410);
                }
                let earned: i128 = income.iter().map(|&a| by_time(a)).sum();
                let staff = self.staff_costs(club, first, end, today).max(-by_time(STAFF));
                let head = managers.as_ref()
                    .map(|bill| self.manager_costs(bill, club, schedule, (first, end), by_time(STAFF) + staff)).unwrap_or_default();
                let spent: i128 = costs.iter().map(|&a| by_time(a)).sum::<i128>() + staff + head.staff + head.coach;
                if head.sold > 0 {
                    flows.push(Flow { date: end, amount: head.sold, basis: Basis::Contracted, what: what("another club's money for the manager") });
                }
                if earned > 0 {
                    flows.push(Flow { date: end, amount: earned, basis: *basis, what: what("commercial income") });
                }
                if spent > 0 {
                    flows.push(Flow { date: end, amount: -spent, basis: *basis, what: what("overheads") });
                }
                let league = if in_pool || !is_now {
                    by_time(4100)
                } else {
                    annual(4100) * games_by_month.get(&period).copied().unwrap_or(0) / all_games.max(1)
                };
                let central = league + by_time(4120);
                if central > 0 {
                    flows.push(Flow { date: league_money_day(period), amount: central, basis: *basis, what: what("league money") });
                }
                if !is_now && !in_pool {
                    // A season not yet scheduled: its games' money by time.
                    let gate = (annual(4200) + annual(4220)) * days / 365;
                    let net = gate - gate * MATCHDAY_COST_PERCENT / 100 - by_time(5410);
                    if net != 0 {
                        flows.push(Flow { date: end, amount: net, basis: *basis, what: what("matchday, by time") });
                    }
                }
                period = period.next();
            }
            if is_now && !in_pool {
                let homes = if home_games > 0 { home_games } else { POOL_HOME_GAMES };
                let aways = if all_games - home_games > 0 { all_games - home_games } else { POOL_HOME_GAMES };
                let part = self.league_part(Some(*div));
                for &(day, home) in &matchdays {
                    if home {
                        let gate = annual(4200) / homes * part / 1_000 + annual(4220) / homes * part / 1_000;
                        let cost = gate * MATCHDAY_COST_PERCENT / 100;
                        flows.push(Flow { date: day, amount: gate - cost, basis: Basis::Contracted, what: what("home league game") });
                    } else {
                        let travel = annual(5410) / aways;
                        if travel > 0 {
                            flows.push(Flow { date: day, amount: -travel, basis: Basis::Contracted, what: what("away league game") });
                        }
                    }
                }
            }
            // The cup ties it is drawn in: what is sure of them, under the cups rule.
            for tie in index.cup_ties(club, today).filter(|_| is_now) {
                let games = |club| {
                    let (home, all) = index.games(season, club);
                    (if home > 0 { home } else { POOL_HOME_GAMES }, if all > home { all - home } else { POOL_HOME_GAMES })
                };
                let usual = |club| [4200, 4220].map(|account| {
                    let yearly = books.schedule_at(club, today).map_or(0, |s| i128::from(s.annual(account).pence()));
                    yearly / games(club).0
                });
                let (gate, prize) = self.cup_tie_money(tie, annual(5410) / games(club).1, usual, club);
                for (date, amount, about) in [(tie.day, gate, "cup tie"), (league_money_day(Period::of(tie.day)), prize, "cup prize money")] {
                    if amount != 0 {
                        flows.push(Flow { date, amount, basis: Basis::Contracted, what: what(about) });
                    }
                }
            }
            // Merit on the final table: this season's at today's place, later ones the same.
            // The books have it already once the season's last month is closed.
            if is_now && schedule.until < counting.first_day() {
                continue;
            }
            if let Some(money) = books.turn().and_then(|t| t.division(*div)).filter(|m| m.pays_places()) {
                let shares = if is_now || division == 1 { from_bottom(division.min(*div)) } else { 3 };
                let size = seasons.get(&season).map_or(0, |d| d.values().filter(|&&d| d == *div).count()).max(shares);
                let amount = if shares == 0 { 0 } else { money.place_money(size + 1 - shares, size) };
                if amount > 0 {
                    let paid = league_money_day(Period::of(schedule.until));
                    flows.push(Flow { date: paid, amount, basis: if is_now { Basis::Scheduled } else { Basis::Estimated }, what: what("merit") });
                }
            }
        }
        let ahead: Vec<(&Schedule, bool)> = plan.iter().map(|(schedule, division, _)| (schedule, *division == 1)).collect();
        flows.extend(self.europe_flows(club, at, index, &ahead)?);
        cut(&mut flows);
        flows.sort_by(|a, b| a.date.cmp(&b.date).then(b.amount.cmp(&a.amount)));
        Ok(Forecast { club, start: today, horizon, opening, flows, support, overdue: self.holds_stay() })
    }
}
