//! The Premier League's tests of a club's money in a career (regulation model 2, finance
//! plan step F10; `crate::finance::rules::ssr` and `planning/rules/ssr.md`): working
//! capital on 7 July, liquidity and positive equity the same day or, for a promoted club,
//! on 31 October.
//!
//! A club that fails brings a plan 28 days later (C.4, D.3, E.4). Its owner's commitment is
//! counted in the tests already, so what the plan adds is his loans turned into capital. If
//! the tests still fail the league works through F.2.1: first a budget, under which the
//! club adds to its squad only what it has saved, and from a second summer running no new
//! registrations. Either ends on the 1st of a month in which the club passes all three.
//! Past that the league's powers are its own judgement, and nothing here guesses them.

use chrono::Datelike;

use super::*;
use crate::finance::ledger::{Currency, Line, Party, Request};
use crate::finance::regulator::Found;
use crate::finance::rules::ssr::{self, Equity, Funds, Liquidity, Month};

use crate::world::finance::{OnLoan, last_top};
use crate::world::forecast::Scenario;

const TESTS: [Check; 3] = [Check::WorkingCapital, Check::Liquidity, Check::Equity];
/// Owners send, and commit, round sums.
const ROUND: i128 = crate::finance::owner::FUNDING_STEP;
/// Where gate money comes from, and what the squad stands at.
const GATE: [u16; 3] = [4200, 4210, 4220];
const SQUAD: [u16; 3] = [1200, 1210, 1220];

/// The last day of June that ends `season`.
fn june(season: u16) -> NaiveDate {
    first_of_july(season + 1).pred_opt().expect("a date")
}

/// When a test's plan is due.
fn plan_day(tested: NaiveDate) -> NaiveDate {
    ssr::working_day(tested + Days::new(ssr::PLAN_DAYS))
}

/// When and how a club is looked at.
#[derive(Clone, Copy)]
struct Look<'a> {
    season: u16,
    day: NaiveDate,
    standing: Standing,
    /// The day is over and on the books.
    posted: bool,
    /// The plan's figures: what owners have put in as capital since the accounts counts.
    plan: bool,
    index: &'a CashIndex,
    /// Each club's squad at its last valuation.
    values: &'a BTreeMap<u32, i128>,
}

type Tested = (Check, Working, Vec<String>);

impl World {
    /// Where a Premier League club stands today against the three tests: estimates, which
    /// decide nothing. Empty for any other club.
    pub fn resilience_view(&self, club: u32) -> Result<Vec<(Check, CostView)>, WorldError> {
        if self.cost_country() != Some(Country::England) || self.books().is_none_or(|b| b.turn().is_none()) {
            return Ok(Vec::new());
        }
        let (day, index) = (self.now.to_london().date(), CashIndex::new(self));
        let season = season_of(noon(day));
        if index.divisions.get(&season).and_then(|d| d.get(&club)) != Some(&1) || ssr::rules(season).is_none() {
            return Ok(Vec::new());
        }
        let values = self.squad_values(day, &index);
        let look = Look { season, day, standing: Standing::Estimate, posted: false, plan: false, index: &index, values: &values };
        let tested = self.resilience(club, &look)?;
        Ok(tested.into_iter().map(|(check, working, gaps)| (check, CostView { authority: Authority::PremierLeague, working, gaps })).collect())
    }

    /// What each club's players, those it has lent out among them, were worth at the last
    /// valuation by `day`, in pence, or as the books opened if that came later.
    pub(in crate::world) fn squad_values(&self, day: NaiveDate, index: &CashIndex) -> BTreeMap<u32, i128> {
        let state = self.matchday.as_ref().expect("a career with books");
        let opened = self.books().into_iter().flat_map(|b| b.ledger().clubs()).map(|(_, opened)| opened).min();
        let on = ssr::valued_by(day).max(opened.unwrap_or(day));
        let at = noon(on);
        let teams = state.teams_at(at);
        let lens = self.lens_on(at, |player| teams[&player.id]);
        let history = self.history();
        let mut values = BTreeMap::new();
        for (&club, wages) in index.current_contracts(self, at).iter() {
            let worth = |wage: &super::super::finance::Wage| -> f64 {
                let player = &state.players[&wage.person];
                self.valued(player, teams[&wage.person], wage.expires, at, lens.as_ref(), &history)
            };
            // Whole pounds, player by player, so that no order of adding shows.
            let sum: i128 = wages.iter().filter(|w| !matches!(w.loan, Some(OnLoan::Here))).map(|w| worth(w).round() as i128 * 100).sum();
            values.insert(club, sum);
        }
        values
    }

    /// Whether a club in the division in `season` was elsewhere the season before.
    fn came_up(&self, club: u32, season: u16, index: &CashIndex) -> bool {
        let history = self.books().and_then(|b| b.turn()).and_then(|t| t.history.get(&club).copied());
        last_top(&index.divisions, club, season, history).is_none_or(|(last, _)| last + 1 != season)
    }

    /// The place merit counts at: the club's last three seasons by the world's tables, or
    /// where the pack placed it before those.
    fn merit_place(&self, club: u32, season: u16, index: &CashIndex, gaps: &mut Vec<String>) -> Result<usize, WorldError> {
        let turn = self.books().and_then(|b| b.turn()).expect("a career with a season turn");
        let history = turn.history.get(&club).copied();
        let mut last = [None; 3];
        for (back, place) in (1..).zip(&mut last) {
            let then = season - back;
            if let Some(divisions) = index.divisions.get(&then) {
                if divisions.get(&club) == Some(&1) {
                    let end = june(then).and_hms_opt(23, 59, 59).expect("a time");
                    let table = index.final_table(self, 1, then, SimInstant::from_london(end).single().expect("a time"))?;
                    *place = table.iter().position(|t| t.0 as u32 == club).map(|i| i + 1);
                }
            } else if history.is_some_and(|h| then <= h.last && then + u16::from(h.run) > h.last) {
                gaps.push(format!("its place in {then}/{:02} is not known: 15th stands in", (then + 1) % 100));
                *place = Some(ssr::ASSUMED_PLACE);
            }
        }
        Ok(ssr::assumed_place(last))
    }

    /// The cup money and home cup ties a season is counted to bring, from the last three
    /// (A.1.32(d) and (f)), net of what staging the ties costs.
    fn cup_money(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex, gaps: &mut Vec<String>) -> i128 {
        let books = self.books().expect("a career with a season turn");
        let opened = books.ledger().opened(club).unwrap_or(day);
        let (mut prizes, mut ties) = (0, [0; 3]);
        for (back, ties) in (1..).zip(&mut ties) {
            let then = season - back;
            if !index.divisions.contains_key(&then) {
                continue;
            }
            prizes += -booked(books, club, first_of_july(then).max(opened), june(then)).get(&4140).copied().unwrap_or(0);
            *ties = self.calendar.iter().filter(|event| {
                let super::super::EventKind::Fixture(fixture) = event.kind else { return false };
                fixture.home.0 as u32 == club
                    && self.results.contains_key(&event.id)
                    && season_of(event.at) == then
                    && (crate::league::cup_stage(event.id).is_some_and(|(round, _)| round < 4)
                        || self.cup_round(event.id).is_some_and(|(_, round)| !round.neutral))
            }).count();
        }
        if !index.divisions.contains_key(&(season - 3)) {
            gaps.push("cups before the career began count as nothing".into());
        }
        let gate: i128 = books.schedule_at(club, day).map_or(0, |s| GATE.iter().map(|&a| i128::from(s.annual(a).pence())).sum());
        let homes = index.games(season, club).0.max(1);
        let tie = gate / homes;
        prizes / 3 + (tie - tie * MATCHDAY_COST_PERCENT / 100) * ssr::mean_up(ties) as i128
    }

    /// What a club's contracts would cut from next season's wages, with their tax, if it
    /// went down (`contract::division_clause`).
    fn relegation_cut(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> i128 {
        if self.contracts_rule().is_none_or(|(_, model)| model < 5) {
            return 0;
        }
        let (from, to) = (first_of_july(season + 1), first_of_july(season + 2));
        let kept = (crate::contract::division_clause(1, 2) * 100.0).round() as i128;
        let wages: i128 = index.current_contracts(self, noon(day)).get(&club).into_iter().flatten()
            .filter(|w| !matches!(w.loan, Some(OnLoan::Here)))
            .map(|w| World::wage_left(i128::from(w.committed()) * 100, from, w.expires.to_london().date().min(to)))
            .sum();
        wages * (100 - kept) / 100 * (100 + self.pay(club, day).tax_percent) / 100
    }

    /// The three tests of a club, as `look` has it.
    fn resilience(&self, club: u32, look: &Look) -> Result<Vec<Tested>, WorldError> {
        let &Look { season, day, standing, index, .. } = look;
        let rules = ssr::rules(season).ok_or_else(|| WorldError::Finance(format!("no tests in {season}")))?;
        let books = self.books().expect("a career with a cost rule has books");
        let turn = books.turn().ok_or_else(|| WorldError::Finance("the books have no season turn".into()))?;
        let money = to_pence;
        let mut gaps = Vec::new();

        // The club's cash as its forecast has it, without its owner, and with the league's
        // assumptions about places and cups in its income.
        let midnight = SimInstant::from_london(day.and_hms_opt(0, 0, 0).expect("midnight")).single().expect("midnight");
        let mut forecast = self.forecast_at(club, Scenario::Base, midnight, index, None)?;
        let ends = [june(season), june(season + 1)];
        if look.posted {
            // Today's game is on the books already.
            forecast.flows.retain(|f| f.date != day || !matches!(f.what.as_str(), "home league game" | "away league game" | "European night"));
        }
        let place = self.merit_place(club, season, index, &mut gaps)?;
        let size = index.divisions.get(&season).map_or(0, |d| d.values().filter(|&&d| d == 1).count());
        if let (Some(merit), Some(first)) = (forecast.flows.iter_mut().find(|f| f.what == "merit"), turn.division(1)) {
            merit.amount = first.place_money(place, size);
        }
        let cups = self.cup_money(club, season, day, index, &mut gaps);
        let drawn = self.facility_at(club, day);
        let cash = |on: NaiveDate| -> i128 {
            let flows: i128 = forecast.flows.iter().filter(|f| f.date <= on).map(|f| f.amount).sum();
            // Cups pay in May.
            let paid = ends.iter().map(|end| end.with_day(1).expect("a date")).filter(|&end| day < end && end <= on).count();
            forecast.opening + drawn.0 + flows + cups * paid as i128
        };
        let receivable = |after: NaiveDate| -> i128 {
            books.open_obligations(club)
                .filter(|o| o.kind == Kind::TransferFee && o.side == Side::Receivable && o.due > after)
                .map(|o| i128::from(o.outstanding().pence()))
                .sum()
        };
        let owner = books.owner(club).filter(|_| books.in_administration(club).is_none()).map_or(0, |owner| {
            let history = books.funding(club);
            let put_in: i128 = history.iter().map(|(_, a)| a).sum();
            (owner.room(day, history) as f64 * owner.willingness(put_in)) as i128 / ROUND * ROUND
        });
        let funds = Funds { facility: money((drawn.1 - drawn.0).max(0))?, owner: money(owner)? };
        let months = std::iter::successors(Some(Period::of(day)), |p| Some(p.next()))
            .map(|p| p.last_day())
            .take_while(|&end| end <= ends[0])
            .map(|end| Ok(Month { ends: end, cash: money(cash(end))?, receivable: money(receivable(end))? }))
            .collect::<Result<Vec<_>, WorldError>>()?;
        gaps.push(format!("merit counts at place {place}; televised games are in the league's equal shares"));
        gaps.push("gate and commercial income are this season's run-rates, not contracts read one by one".into());
        gaps.push("owners' loans are taken as not called for: each has promised the league so (A.1.29)".into());
        let first = ssr::working_capital(&rules, day, standing, &months, &funds).map_err(rule)?;

        let squad = look.values.get(&club).copied().unwrap_or(0);
        let second = ssr::liquidity(&rules, day, standing, &Liquidity {
            cash: money(cash(ends[1]))?,
            receivable: money(receivable(ends[1]))?,
            funds,
            squad: money(squad)?,
            relegation: money(self.relegation_cut(club, season, day, index))?,
        }).map_err(rule)?;
        let valued = "one valuer, the public's view of each player, stands for the league's providers".to_string();
        let mut more = gaps.clone();
        more.push(valued.clone());

        // The accounts of the season that ended, or as the books opened.
        let closed = june(season - 1);
        let accounts = stood(books, club, closed);
        let total = |range: std::ops::Range<u16>| accounts.range(range).map(|(_, v)| v).sum::<i128>();
        let overdrawn = accounts.get(&1000).copied().unwrap_or(0).min(0);
        let since = if look.plan {
            let put_in = booked(books, club, first_of_july(season), day);
            -[3000, 3200].iter().filter_map(|a| put_in.get(a)).sum::<i128>()
        } else {
            0
        };
        let mut last = vec![valued];
        if books.ledger().opened(club).is_some_and(|opened| opened > closed) {
            last.push("the books opened after the accounts: they are read as they opened".into());
        }
        let third = ssr::equity(&rules, day, standing, &Equity {
            liabilities: money(-total(2000..3000) - overdrawn)?,
            assets: money(total(1000..2000) - overdrawn)?,
            carried: money(SQUAD.iter().filter_map(|a| accounts.get(a)).sum())?,
            squad: money(squad)?,
            since: money(since)?,
        }).map_err(rule)?;
        Ok(TESTS.into_iter().zip([(first, gaps), (second, more), (third, last)]).map(|(check, (w, g))| (check, w, g)).collect())
    }

    /// The tests' business on `day`: what is filed, the plans that are due and the orders
    /// that end.
    pub(super) fn regulate_resilience(&mut self, season: u16, day: NaiveDate, enforced: bool, index: &CashIndex)
        -> Result<(), WorldError> {
        if self.regulation_rule().is_none_or(|(_, model, _)| model < 2) {
            return Ok(());
        }
        let Some(rules) = ssr::rules(season) else { return Ok(()) };
        let testing = day == rules.tested || day == rules.promoted;
        let planning = enforced && (day == plan_day(rules.tested) || day == plan_day(rules.promoted));
        let lifting = enforced && day.day() == 1;
        if !(testing || planning || lifting) {
            return Ok(());
        }
        let mut clubs: Vec<u32> =
            index.divisions.get(&season).into_iter().flatten().filter(|&(_, &d)| d == 1).map(|(&club, _)| club).collect();
        clubs.sort_unstable();
        if testing {
            let values = self.squad_values(day, index);
            let standing = if enforced { Standing::Filed } else { Standing::Estimate };
            let look = Look { season, day, standing, posted: true, plan: false, index, values: &values };
            for &club in &clubs {
                let up = self.came_up(club, season, index);
                for (check, working, gaps) in self.resilience(club, &look)? {
                    let on = if up && check != Check::WorkingCapital { rules.promoted } else { rules.tested };
                    if on == day {
                        let filing = Filing::new(club, Authority::PremierLeague, check, &working, gaps);
                        self.post(Command::File { filing: Box::new(filing) })?;
                    }
                }
            }
        }
        if planning {
            for &club in &clubs {
                let failed: Vec<Filing> = TESTS.iter()
                    .filter_map(|&check| self.books().expect("books").filing(&Filing::key(club, season, check)))
                    .filter(|f| plan_day(f.assessed) == day && matches!(f.found, Found::Over { .. }))
                    .cloned()
                    .collect();
                // An administrator has nobody to bring one with.
                let run = self.books().is_some_and(|b| b.in_administration(club).is_some());
                if !failed.is_empty() && !run {
                    self.bring_plan(club, season, day, &failed, index)?;
                }
            }
        }
        if lifting {
            self.lift_budgets(season, day, index)?;
        }
        Ok(())
    }

    /// Whether a club passes the tests on its plan's figures.
    fn cured(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> Result<bool, WorldError> {
        let values = self.squad_values(day, index);
        let look = Look { season, day, standing: Standing::Ruled, posted: true, plan: true, index, values: &values };
        Ok(self.resilience(club, &look)?.iter().all(|(_, working, _)| working.outcome.finding() == Finding::Within))
    }

    /// A club's plan for the tests it failed: its owner turns loans into capital for what
    /// it owes too much, and if that does not cure it the league gives it a budget, or
    /// after one it never came out of, bars it.
    fn bring_plan(&mut self, club: u32, season: u16, day: NaiveDate, failed: &[Filing], index: &CashIndex) -> Result<(), WorldError> {
        let books = self.books().expect("books");
        let over = failed.iter().filter(|f| f.check == Check::Equity).find_map(|f| match f.found {
            Found::Over { by } => Some(by),
            _ => None,
        });
        let loans = to_pence(-account_balances(books, club, &[2110])[0])?;
        let capital = ssr::converted(over.unwrap_or(Pence::ZERO), loans);
        if capital.is_positive() {
            let mut loan = Line::debit(2110, capital);
            loan.party = Some(Party::Owner(club));
            self.post(Command::Post {
                request: Request {
                    key: format!("resilience/{club}/{season}/capital"),
                    club,
                    currency: Currency::Gbp,
                    effective: day,
                    reason: Reason::Capital,
                    memo: "the owner's loans turned into capital under the club's plan".into(),
                    lines: vec![loan, Line::credit(3200, capital)],
                    reverses: None,
                },
            })?;
        }
        if self.cured(club, season, day, index)? {
            return Ok(());
        }
        let books = self.books().expect("books");
        let key = |season: u16| format!("order/{club}/{season}/budget");
        if books.case(&key(season)).is_some() {
            return Ok(());
        }
        let still = books.case(&key(season - 1)).is_some_and(|case| case.in_force(day).is_some());
        let dispute_by = day + Days::new(ssr::DISPUTE_DAYS);
        let next = ssr::rules(season + 1).expect("the rules go on").tested;
        let (from, until) = (dispute_by.succ_opt().expect("a date"), plan_day(next));
        self.post(Command::Order {
            order: Order {
                key: key(season),
                club,
                authority: Authority::PremierLeague,
                season,
                filing: failed[0].key.clone(),
                remedy: if still { Remedy::Barred { from, until } } else { Remedy::SelfFunded { from, until } },
                notified: day,
                dispute_by,
                immediate: false,
                if_safe: false,
            },
        })
    }

    /// End the budget or bar of each club that passes all three tests now (F.2).
    fn lift_budgets(&mut self, season: u16, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let running: Vec<(String, u32)> = self.books().expect("books").cases().iter()
            .filter(|case| case.order.authority != Authority::Ifr)
            .filter(|case| match case.in_force(day) {
                Some(Remedy::SelfFunded { from, until } | Remedy::Barred { from, until }) => from <= day && day <= until,
                _ => false,
            })
            .map(|case| (case.order.key.clone(), case.order.club))
            .collect();
        for (order, club) in running {
            let here = index.divisions.get(&season).and_then(|d| d.get(&club)) == Some(&1);
            if here && self.cured(club, season, day, index)? {
                self.post(Command::Decide { order, date: day, decision: Decision::Overturned })?;
            }
        }
        Ok(())
    }

    /// What a club under the league's budget has saved since it began, which is all it may
    /// add to its squad. The league's binds in the Premier League alone, and the football
    /// regulator's everywhere.
    pub(super) fn budgeted(&self, club: u32, day: NaiveDate, index: &CashIndex) -> Option<Allowance> {
        if self.cost_country() != Some(Country::England) || !self.regulation_enforced() {
            return None;
        }
        let premier = index.divisions.get(&season_of(noon(day))).and_then(|d| d.get(&club)) == Some(&1);
        let books = self.books()?;
        let (from, _) = books.self_funded(club, day).filter(|_| premier).or_else(|| self.under_condition(club, day))?;
        Some(Allowance { left: self.saved_since(club, from, day, index), terms: Terms::Budget })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::pack::Pack;
    use crate::world::approve::{Ask, Desk};
    use crate::world::regulate::tests::{clubs, d, spend};
    use crate::{ENGLAND, PersonId, v2::career::MatchEngine};

    /// The two days that matter to a club that came up in 2026: 31 October is a Saturday.
    const TESTED: (i32, u32, u32) = (2026, 11, 2);
    const PLANNED: (i32, u32, u32) = (2026, 11, 30);

    fn date((year, month, day): (i32, u32, u32)) -> NaiveDate {
        d(year, month, day)
    }

    fn career(enforced: bool, pack: &Pack) -> World {
        let mut world = World::new_league(ENGLAND, 4, TeamId(102), MatchEngine::V2).unwrap();
        let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(pack).unwrap();
        world.enable_spending().unwrap();
        world.enable_regulation_model(enforced, 2).unwrap();
        world
    }

    fn pack() -> Pack {
        crate::world::finance::england_synthetic()
    }

    fn regulate(world: &mut World, day: NaiveDate) {
        let index = CashIndex::new(world);
        world.regulate(day, &index).unwrap();
    }

    fn promoted(world: &World) -> Vec<u32> {
        let index = CashIndex::new(world);
        clubs(world, 1).into_iter().filter(|&c| world.came_up(c, 2026, &index)).collect()
    }

    fn put_in(world: &mut World, club: u32, day: NaiveDate, amount: Pence) {
        world.post(Command::Post {
            request: Request {
                key: format!("test/capital/{club}/{day}"),
                club,
                currency: Currency::Gbp,
                effective: day,
                reason: Reason::OwnerFunding,
                memo: "test".into(),
                lines: vec![Line::debit(1000, amount), Line::credit(3200, amount)],
                reverses: None,
            },
        }).unwrap();
    }

    /// The equity test against the opening pack, and the squad's value against its
    /// players, both worked out another way.
    #[test]
    fn the_tests_read_the_books_the_squad_and_the_forecast() {
        let (world, pack) = (career(true, &pack()), pack());
        let index = CashIndex::new(&world);
        let state = world.matchday().unwrap();
        for club in clubs(&world, 1) {
            let tests = world.resilience_view(club).unwrap();
            assert_eq!(tests.iter().map(|t| t.0).collect::<Vec<_>>(), TESTS);
            let line = |k: usize, name: &str| i128::from(tests[k].1.working.line(name).unwrap().pence());
            let row = pack.clubs.iter().find(|c| c.club == club).unwrap();
            let opening = |range: std::ops::Range<u16>| -> i128 {
                let held = row.balances.iter().map(|b| (b.account, b.amount)).chain(row.controls.iter().map(|b| (b.account, b.amount)));
                held.filter(|(a, _)| range.contains(a)).map(|(_, v)| i128::from(v.pence())).sum()
            };
            assert_eq!(line(2, "liabilities"), opening(2000..3000), "club {club}");
            assert_eq!(line(2, "assets"), opening(1000..2000), "club {club}");

            let at = noon(world.today());
            let lens = world.lens_on(at, |p| p.team);
            let worth: i128 = index.current_contracts(&world, at)[&club].iter().map(|w| {
                let player = &state.players[&w.person];
                assert_eq!(player.team.0 as u32, club);
                world.valued(player, player.team, w.expires, at, lens.as_ref(), &world.history()).round() as i128 * 100
            }).sum();
            assert!(worth > 0);
            assert_eq!(line(1, "40% of the squad's market value"), worth * 4 / 10);

            // The forecast's own path, with no owner's money in it, below the test's by no
            // more than what the league assumes of merit.
            let mut forecast = world.forecast(club, Scenario::Base).unwrap();
            forecast.support = None;
            let june = d(2028, 6, 30);
            let cash = forecast.path(&[]).into_iter().take_while(|&(on, _)| on <= june).last().unwrap().1;
            let share = i128::from(world.books().unwrap().turn().unwrap().division(1).unwrap().merit.pence());
            let apart = line(1, "cash at the end of next season") - cash;
            assert_eq!(apart % share, 0, "club {club}");
            assert!((apart / share).abs() < 20);
        }
        let second = clubs(&world, 2)[0];
        assert!(world.resilience_view(second).unwrap().is_empty());
    }

    /// In the autumn only the three who came up are tested, and only for liquidity and
    /// equity; an observing career files the same and orders nothing.
    #[test]
    fn a_promoted_club_is_tested_in_the_autumn() {
        for enforced in [false, true] {
            let mut world = career(enforced, &pack());
            let up = promoted(&world);
            assert_eq!(up.len(), 3);
            spend(&mut world, up[0], 200_000_000_000);
            regulate(&mut world, date(TESTED));
            let filings: Vec<_> = world.books().unwrap().filings().iter().map(|f| (f.club, f.check)).collect();
            let wanted: Vec<_> = up.iter().flat_map(|&c| [(c, Check::Liquidity), (c, Check::Equity)]).collect();
            assert_eq!(filings, wanted);
            regulate(&mut world, date(PLANNED));
            assert_eq!(world.books().unwrap().cases().len(), usize::from(enforced));
        }
    }

    /// A club that cannot stand the shock is given a budget: it may sign, or give a raise,
    /// only out of what it saves. The budget ends on the 1st after the money is there.
    #[test]
    fn a_failed_test_leads_to_a_budget_until_it_is_passed() {
        let mut world = career(true, &pack());
        let club = promoted(&world)[0];
        spend(&mut world, club, 200_000_000_000);
        regulate(&mut world, date(TESTED));
        let filing = Filing::key(club, 2026, Check::Liquidity);
        assert!(matches!(world.books().unwrap().filing(&filing).unwrap().found, Found::Over { .. }));
        assert!(world.books().unwrap().cases().is_empty());
        regulate(&mut world, date(PLANNED));
        let order = world.books().unwrap().cases()[0].order.clone();
        assert_eq!((order.club, order.filing, order.dispute_by), (club, filing, d(2026, 12, 7)));
        // To the day next summer's plans are due: 28 days after 7 July 2027.
        assert_eq!(order.remedy, Remedy::SelfFunded { from: d(2026, 12, 8), until: d(2027, 8, 4) });

        let refused = |world: &World, day: NaiveDate, was: u32| {
            let ask = Ask { team: TeamId(u64::from(club)), person: PersonId(1), was, weekly: was + 1, until: noon(d(2028, 6, 30)) };
            let mut desk = Desk::open(world, noon(day)).unwrap();
            matches!(desk.test(world, &ask).unwrap(), Err(Because::League { .. }))
        };
        assert!(!refused(&world, d(2026, 12, 7), 0));
        assert!(refused(&world, d(2026, 12, 8), 0) && refused(&world, d(2026, 12, 8), 500));

        regulate(&mut world, d(2027, 1, 1));
        assert!(refused(&world, d(2027, 1, 2), 0));
        put_in(&mut world, club, d(2027, 1, 20), Pence::new(200_000_000_000));
        regulate(&mut world, d(2027, 2, 1));
        assert!(!refused(&world, d(2027, 2, 2), 0));
        assert_eq!(world.books().unwrap().cases()[0].decisions, vec![(d(2027, 2, 1), Decision::Overturned)]);
    }

    /// A club that owes too much turns its owner's loans into capital, by what it is over
    /// and in round sums, and that is the end of it.
    #[test]
    fn loans_become_capital_under_a_plan() {
        let mut pack = pack();
        let club = promoted(&career(true, &pack))[0];
        // Less ground, and the reserves that paid for it: what it owes stays.
        let row = pack.clubs.iter_mut().find(|c| c.club == club).unwrap();
        let ground = row.balances.iter().find(|b| b.account == 1300).unwrap().amount.pence();
        for balance in &mut row.balances {
            if [1300, 3100].contains(&balance.account) {
                balance.amount = balance.amount.checked_sub(Pence::new(ground)).unwrap();
            }
        }
        for total in [&mut row.totals.assets, &mut row.totals.equity] {
            *total = total.checked_sub(Pence::new(ground)).unwrap();
        }
        pack.deficits = Some("the test's".into());
        let mut world = career(true, &pack);
        let index = CashIndex::new(&world);
        let owed = |world: &World| -account_balances(world.books().unwrap(), club, &[2110])[0];
        let before = owed(&world);
        // The rest of the club is sound, so that only the debt is in question.
        put_in(&mut world, club, d(2026, 10, 1), Pence::new(1_000_000));
        regulate(&mut world, date(TESTED));
        let books = world.books().unwrap();
        let filing = books.filing(&Filing::key(club, 2026, Check::Equity)).unwrap().clone();
        let Found::Over { by } = filing.found else { panic!("{:?} {:?}", filing.found, filing.ratio) };
        assert_eq!(books.filing(&Filing::key(club, 2026, Check::Liquidity)).unwrap().found, Found::Within);
        regulate(&mut world, date(PLANNED));
        let turned = before - owed(&world);
        assert_eq!(turned % 1_000_000, 0);
        assert!((0..1_000_000).contains(&(turned - i128::from(by.pence()))), "{turned} for {by}");
        assert!(world.books().unwrap().cases().is_empty());
        assert!(world.cured(club, 2026, date(PLANNED), &index).unwrap());
        world.check().unwrap();
    }
}
