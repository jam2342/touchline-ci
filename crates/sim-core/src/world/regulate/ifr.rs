//! The football regulator's yearly look at every English club's money (regulation model 4;
//! `crate::finance::rules::ifr` and `planning/rules/ifr.md`). From May 2028 each club files
//! a plan on 31 May, and it is read under three stresses: income a tenth lower, relegation
//! at the end of next season, and an owner who stops paying in September.
//!
//! A club that falls short has a fortnight to answer. Then the regulator makes a condition
//! on its spending: until the plan holds it adds to its squad only what it has saved (s.21;
//! which costs it cuts is its own choice). In the Premier League a club the league already
//! has under a budget is left to the league (s.25). The condition ends on the 1st of a
//! month in which the plan holds, or when the next one is read. Fines and suspensions are
//! for clubs that break a condition, and here nobody can.

use chrono::Datelike;

use super::*;
use crate::finance::owner::financial_year;
use crate::finance::regulator::Found;
use crate::finance::rules::ifr::{self, Case, Month, Stress};
use crate::world::forecast::Scenario;

/// July's tax is June's wages'.
const NEW_WAGES: u32 = 23;

fn june(season: u16) -> NaiveDate {
    first_of_july(season + 1).pred_opt().expect("a date")
}

/// The end of the first window from `day` on in which somebody could be sold.
fn next_sale(day: NaiveDate) -> NaiveDate {
    let date = |year, month| NaiveDate::from_ymd_opt(year, month, 31).expect("a date");
    [date(day.year(), 1), date(day.year(), 7)].into_iter().find(|&end| day <= end).unwrap_or(date(day.year() + 1, 1))
}

/// When a plan is read.
#[derive(Clone, Copy)]
struct Look<'a> {
    /// The season it was filed in.
    season: u16,
    day: NaiveDate,
    standing: Standing,
    /// The day is over and on the books.
    posted: bool,
    index: &'a CashIndex,
    values: &'a BTreeMap<u32, i128>,
}

impl World {
    /// Whether the football regulator licenses this world's clubs.
    pub fn licensed(&self) -> bool {
        self.cost_country() == Some(Country::England) && self.regulation_rule().is_some_and(|(_, model, _)| model >= 4)
    }

    /// How a club's plan reads today: an estimate, which decides nothing. `None` for a club
    /// in no division this world plays, or one an administrator runs.
    pub fn licence_view(&self, club: u32) -> Result<Option<CostView>, WorldError> {
        if self.cost_country() != Some(Country::England) || self.books().is_none_or(|b| b.turn().is_none()) {
            return Ok(None);
        }
        let (day, index) = (self.now.to_london().date(), CashIndex::new(self));
        let season = season_of(noon(day));
        let values = self.squad_values(day, &index);
        let look = Look { season, day, standing: Standing::Estimate, posted: false, index: &index, values: &values };
        self.plan_of(club, &look)
    }

    /// The day from which the regulator lets a club add only what it has saved, if it does
    /// on `day`.
    pub(super) fn under_condition(&self, club: u32, day: NaiveDate) -> Option<(NaiveDate, NaiveDate)> {
        self.books()?.cases().iter().filter(|c| c.order.club == club && c.order.authority == Authority::Ifr).find_map(|c| {
            match c.in_force(day)? {
                Remedy::SelfFunded { from, until } if from <= day && day <= until => Some((from, until)),
                _ => None,
            }
        })
    }

    fn plan_of(&self, club: u32, look: &Look) -> Result<Option<CostView>, WorldError> {
        let &Look { season, day, standing, index, .. } = look;
        let books = self.books().expect("a career with a cost rule has books");
        let now = season_of(noon(day));
        let Some(&division) = index.divisions.get(&now).and_then(|d| d.get(&club)) else { return Ok(None) };
        if books.in_administration(club).is_some() {
            return Ok(None);
        }
        let midnight = SimInstant::from_london(day.and_hms_opt(0, 0, 0).expect("midnight")).single().expect("midnight");
        let drawn = self.facility_at(club, day);
        let flows = |scenario: Scenario| -> Result<(i128, Vec<crate::finance::forecast::Flow>), WorldError> {
            let mut forecast = self.forecast_at(club, scenario, midnight, index, None)?;
            if look.posted {
                // Today's game is on the books already.
                forecast.flows.retain(|f| f.date != day || !matches!(f.what.as_str(), "home league game" | "away league game" | "European night"));
            }
            Ok((forecast.opening + drawn.0, forecast.flows))
        };
        let owner = books.owner(club).map(|owner| {
            let history = books.funding(club);
            let willing = owner.willingness(history.iter().map(|(_, a)| a).sum());
            let (room, cap, year) = (owner.room(day, history), owner.cap(), financial_year(day));
            // His room this year, and each new year's after it.
            move |on: NaiveDate| ((room + cap * i128::from(financial_year(on) - year)) as f64 * willing) as i128
        });
        let commitment = |on: NaiveDate| owner.as_ref().map_or(0, |of| of(on));
        let sale = next_sale(day);
        let ends = |from: NaiveDate, to: NaiveDate| {
            std::iter::successors(Some(Period::of(day)), |p| Some(p.next()))
                .map(|p| p.last_day())
                .skip_while(move |&end| end < from)
                .take_while(move |&end| end <= to)
        };
        let up_to = |flows: &[crate::finance::forecast::Flow], on: NaiveDate, of: &dyn Fn(&crate::finance::forecast::Flow) -> i128| -> i128 {
            flows.iter().filter(|f| f.date <= on).map(of).sum()
        };
        // The rest of a contract that ends: half of what it would cost to renew.
        let saved = |flows: &[crate::finance::forecast::Flow], on: NaiveDate| {
            -up_to(flows, on, &|f| if f.what == "payroll renewed" { f.amount } else { 0 }) / ifr::SAVED_SHARE
        };
        let month = |on: NaiveDate, cash: i128, owner: i128, saved: i128| -> Result<Month, WorldError> {
            Ok(Month { ends: on, cash: to_pence(cash)?, owner: to_pence(owner)?, saved: to_pence(saved)?, sold: on >= sale })
        };

        let (opening, base) = flows(Scenario::Base)?;
        let next = june(season + 1);
        let mut cases = Vec::new();
        let lower = |f: &crate::finance::forecast::Flow| {
            let owed = f.basis == Basis::Booked || f.amount <= 0 || f.date <= day;
            if owed { f.amount } else { f.amount - f.amount * ifr::INCOME_PERCENT / 100 }
        };
        let months = ends(day, next)
            .map(|on| month(on, opening + up_to(&base, on, &lower), commitment(on), saved(&base, on)))
            .collect::<Result<Vec<_>, _>>()?;
        if !months.is_empty() {
            cases.push(Case { stress: Stress::Income, months });
        }

        // Down at the end of next season, whose turn comes after the coming one while this
        // season lasts and is the coming one from July on.
        let (_, down) = flows(if now > season { Scenario::Relegation } else { Scenario::RelegationNext })?;
        let clause = self.contracts_rule().filter(|&(_, model)| model >= 5)
            .map_or(100, |_| (crate::contract::division_clause(division, division + 1) * 100.0).round() as i128);
        let cut = first_of_july(season + 2).with_day(NEW_WAGES).expect("a date");
        let paid = |f: &crate::finance::forecast::Flow| {
            if f.date >= cut && f.what.starts_with("payroll") { f.amount * clause / 100 } else { f.amount }
        };
        let kept = |on: NaiveDate| -> i128 {
            -up_to(&down, on, &|f| if f.what == "payroll renewed" { paid(f) } else { 0 }) / ifr::SAVED_SHARE
        };
        let months = ends(first_of_july(season + 2), june(season + 2))
            .map(|on| month(on, opening + up_to(&down, on, &paid), commitment(on), kept(on)))
            .collect::<Result<Vec<_>, _>>()?;
        cases.push(Case { stress: Stress::Relegation, months });

        // The owner pays what is missing to the end of August, and then nothing.
        let cash = |on: NaiveDate| opening + up_to(&base, on, &|f| f.amount);
        let september = first_of_july(season + 1).with_month(9).expect("a date");
        let missing = ends(day, september).map(cash).min().unwrap_or(0).min(0);
        let put_in = (-missing).min(commitment(september)).max(0);
        let months = ends(september, june(season + 2))
            .map(|on| month(on, cash(on), put_in, saved(&base, on)))
            .collect::<Result<Vec<_>, _>>()?;
        let needs_him = commitment(next) > 0 && months.iter().any(|m| m.cash.is_negative());
        if needs_him {
            cases.push(Case { stress: Stress::Funder, months });
        }

        let squad = to_pence(look.values.get(&club).copied().unwrap_or(0))?;
        let facility = to_pence((drawn.1 - drawn.0).max(0))?;
        let working = ifr::plan(season, day, standing, facility, squad, &cases).map_err(rule)?;
        let mut gaps = vec![
            "the regulator publishes no figure: a plan holds if the club never runs out of money".to_string(),
            "players sold in a hurry bring a tenth of the squad's market value, and a contract not renewed saves half".into(),
        ];
        if !needs_him {
            gaps.push("it needs no owner's money, so losing him is not tested".into());
        }
        Ok(Some(CostView { authority: Authority::Ifr, working, gaps }))
    }

    /// The regulator's business on `day`: plans read on 31 May, and conditions that end.
    pub(super) fn regulate_licence(&mut self, season: u16, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        if !self.licensed() {
            return Ok(());
        }
        if day.day() == 1 {
            return self.lift_conditions(day, index);
        }
        if ifr::filed(season) != Some(day) {
            return Ok(());
        }
        self.read_plans(season, day, index)
    }

    /// Read every club's plan, and make conditions for those that fall short.
    fn read_plans(&mut self, season: u16, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let mut clubs: Vec<u32> = index.divisions.get(&season).into_iter().flatten().map(|(&club, _)| club).collect();
        clubs.sort_unstable();
        let values = self.squad_values(day, index);
        let enforced = self.regulation_enforced();
        let standing = if enforced { Standing::Filed } else { Standing::Estimate };
        for club in clubs {
            let look = Look { season, day, standing, posted: true, index, values: &values };
            let Some(CostView { authority, working, gaps }) = self.plan_of(club, &look)? else { continue };
            let filing = Filing::new(club, authority, Check::Plan, &working, gaps);
            let (short, filed) = (matches!(filing.found, Found::Over { .. }), filing.key.clone());
            self.post(Command::File { filing: Box::new(filing) })?;
            let books = self.books().expect("books");
            let by_league = books.self_funded(club, day).is_some() && self.under_condition(club, day).is_none()
                || books.banned_until(club, day).is_some();
            if !enforced || !short || by_league {
                continue;
            }
            let dispute_by = day + Days::new(ifr::ANSWER_DAYS);
            let next = day.with_year(day.year() + 1).expect("31 May");
            let until = next + Days::new(ifr::ANSWER_DAYS);
            self.post(Command::Order {
                order: Order {
                    key: format!("order/{club}/{season}/licence"),
                    club,
                    authority: Authority::Ifr,
                    season,
                    filing: filed,
                    remedy: Remedy::SelfFunded { from: dispute_by.succ_opt().expect("a date"), until },
                    notified: day,
                    dispute_by,
                    immediate: false,
                    if_safe: false,
                },
            })?;
        }
        Ok(())
    }

    /// End the condition of every club whose plan holds now.
    fn lift_conditions(&mut self, day: NaiveDate, index: &CashIndex) -> Result<(), WorldError> {
        let running: Vec<(String, u32, u16)> = self.books().expect("books").cases().iter()
            .filter(|c| c.order.authority == Authority::Ifr)
            .filter(|c| matches!(c.in_force(day), Some(Remedy::SelfFunded { from, until }) if from <= day && day <= until))
            .map(|c| (c.order.key.clone(), c.order.club, c.order.season))
            .collect();
        if running.is_empty() {
            return Ok(());
        }
        let values = self.squad_values(day, index);
        for (order, club, season) in running {
            let look = Look { season, day, standing: Standing::Ruled, posted: true, index, values: &values };
            let view = self.plan_of(club, &look)?;
            if view.is_some_and(|v| v.working.outcome.finding() == Finding::Within) {
                self.post(Command::Decide { order, date: day, decision: Decision::Overturned })?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::ledger::{Currency, Line, Request};
    use crate::world::regulate::tests::{clubs, d};
    use crate::{ENGLAND, v2::career::MatchEngine};

    /// The last day of the first season's May: the arithmetic is the same a year before the
    /// first plan, and no season has to be played.
    const MAY: (i32, u32, u32) = (2027, 5, 31);

    fn career(model: u8) -> World {
        let mut world = World::new_league(ENGLAND, 4, TeamId(102), MatchEngine::V2).unwrap();
        let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(&crate::world::finance::england_synthetic()).unwrap();
        world.enable_spending().unwrap();
        world.enable_regulation_model(true, model).unwrap();
        world
    }

    fn may() -> NaiveDate {
        d(MAY.0, MAY.1, MAY.2)
    }

    fn found(world: &World, club: u32) -> Found {
        world.books().unwrap().filing(&Filing::key(club, 2026, Check::Plan)).unwrap().found.clone()
    }

    /// Money lost on running the club, which no league's squad-cost test counts.
    fn lose(world: &mut World, club: u32, day: NaiveDate, amount: i64) {
        let amount = Pence::new(amount);
        world.post(Command::Post {
            request: Request {
                key: format!("test/loss/{club}/{day}"),
                club,
                currency: Currency::Gbp,
                effective: day,
                reason: Reason::Payment,
                memo: "test".into(),
                lines: vec![Line::debit(5420, amount), Line::credit(1000, amount)],
                reverses: None,
            },
        }).unwrap();
    }

    fn put_in(world: &mut World, club: u32, day: NaiveDate, amount: i64) {
        let amount = Pence::new(amount);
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

    #[test]
    fn sales_wait_for_a_window_to_close() {
        for (day, sale) in [
            (d(2028, 5, 31), d(2028, 7, 31)),
            (d(2028, 8, 1), d(2029, 1, 31)),
            (d(2029, 1, 31), d(2029, 1, 31)),
            (d(2029, 2, 1), d(2029, 7, 31)),
        ] {
            assert_eq!(next_sale(day), sale);
        }
    }

    /// The club's own forecast, a tenth taken off everything that comes in but what it is
    /// owed already, worked out another way for every club; and the relegated year from the
    /// same club's wages after its contracts are cut.
    #[test]
    fn a_plan_is_the_forecast_under_stress() {
        let world = career(4);
        let day = world.today();
        let mut funders = 0;
        for club in clubs(&world, 1).into_iter().chain(clubs(&world, 2)) {
            let view = world.licence_view(club).unwrap().unwrap();
            let line = |name: &str| i128::from(view.working.line(name).unwrap().pence());
            let counted: i64 = view.working.lines.iter().filter(|l| l.counted).map(|l| l.amount.pence()).sum();
            let least = view.working.lines.iter().filter(|l| l.name.ends_with(": least")).map(|l| l.amount.pence()).min().unwrap();
            assert_eq!(counted, least, "club {club}");

            // Walk the days once, keeping what a tenth less income leaves at each month's end.
            let forecast = world.forecast(club, Scenario::Base).unwrap();
            let owner = world.books().unwrap().owner(club).copied().unwrap();
            let paid = world.books().unwrap().funding(club);
            let (room, cap) = (owner.room(day, paid), owner.cap());
            let willing = owner.willingness(paid.iter().map(|(_, a)| a).sum());
            let squad = world.squad_values(day, &CashIndex::new(&world))[&club];
            let facility = line("undrawn facility");
            let (mut cash, mut saved, mut low) = (forecast.opening, 0, i128::MAX);
            let mut on = day;
            while on <= d(2028, 6, 30) {
                for f in forecast.flows.iter().filter(|f| f.date == on) {
                    let owed = f.basis == Basis::Booked || on == day;
                    cash += if f.amount > 0 && !owed { f.amount - f.amount / 10 } else { f.amount };
                    if f.what == "payroll renewed" {
                        saved -= f.amount;
                    }
                }
                if on.succ_opt().unwrap().day() == 1 {
                    let years = i128::from(on.year() - 2026) + i128::from(on.month() >= 7) - i128::from(day.month() >= 7);
                    let owner = ((room + cap * years) as f64 * willing) as i128;
                    let held = cash + saved / 2 + owner + facility;
                    // The career opens in September, and the next window closes in January.
                    low = low.min(held + if on >= d(2027, 1, 31) { squad / 10 } else { 0 });
                }
                on = on.succ_opt().unwrap();
            }
            assert_eq!(line("income a tenth lower: least"), low, "club {club}");
            funders += usize::from(view.working.line("the owner stops paying: least").is_some());
        }
        assert!(funders > 0);
        assert_eq!(world.licence_view(9_999).unwrap().map(|_| ()), None);
    }

    /// A club that cannot stand it has a fortnight, then adds only what it saves, in any
    /// division. The condition ends on the 1st after the money is there.
    #[test]
    fn a_plan_that_falls_short_brings_a_condition() {
        let mut world = career(4);
        let (club, sound) = (clubs(&world, 2)[0], clubs(&world, 2)[1]);
        lose(&mut world, club, d(2027, 5, 1), 200_000_000_000);
        put_in(&mut world, sound, d(2027, 5, 1), 200_000_000_000);
        // Nobody has played the season, so next year's divisions are this year's.
        let mut index = CashIndex::new(&world);
        let same = index.divisions[&2026].clone();
        index.divisions.insert(2027, same);
        world.read_plans(2026, may(), &index).unwrap();
        assert!(matches!(found(&world, club), Found::Over { .. }));
        assert_eq!(found(&world, sound), Found::Within);
        let books = world.books().unwrap();
        // Everybody files once; only plans that fall short are answered.
        assert_eq!(books.filings().len(), index.divisions[&2026].len());
        let over = books.filings().iter().filter(|f| matches!(f.found, Found::Over { .. })).count();
        assert_eq!(books.cases().len(), over);
        let order = books.case(&format!("order/{club}/2026/licence")).unwrap().order.clone();
        assert_eq!(order.remedy, Remedy::SelfFunded { from: d(2027, 6, 15), until: d(2028, 6, 14) });

        // What it may add: nothing under the condition, whose terms are the budget's, until
        // it saves something.
        let room = |world: &World, day: NaiveDate| {
            let room = world.registration_room(club, day, &CashIndex::new(world)).unwrap();
            room.filter(|r| r.terms == Terms::Budget).map(|r| r.left)
        };
        assert_eq!([room(&world, d(2027, 6, 14)), room(&world, d(2027, 6, 15))], [None, Some(0)]);
        world.lift_conditions(d(2027, 7, 1), &index).unwrap();
        assert_eq!(room(&world, d(2027, 7, 2)), Some(0));
        put_in(&mut world, club, d(2027, 7, 20), 400_000_000_000);
        world.lift_conditions(d(2027, 8, 1), &index).unwrap();
        assert_eq!(room(&world, d(2027, 8, 2)), None);
        world.check().unwrap();
    }

    /// Two seasons played in many stops and in one file the same plans on 31 May 2028, one
    /// for each club nobody else runs, and make the same conditions.
    #[test]
    #[ignore = "two full seasons, twice"]
    fn plans_of_2028_skip_exactly() {
        let run = |until: crate::Until| {
            let mut world = career(4);
            crate::world::regulate::tests::play_until(&mut world, noon(d(2028, 7, 2)), until);
            world
        };
        let (world, skipped) = rayon::join(|| run(crate::Until::NextStop), || run(crate::Until::FullTime));
        let (books, other) = (world.books().unwrap(), skipped.books().unwrap());
        let day = |command: &&Command| command.latest_day() <= d(2028, 7, 1);
        assert!(books.log().iter().filter(day).eq(other.log().iter().filter(day)));
        let filed = |club: u32| books.filing(&Filing::key(club, 2027, Check::Plan));
        let index = CashIndex::new(&world);
        let mut short = 0;
        for &club in index.divisions[&2027].keys() {
            let run = books.administrations().iter().any(|p| p.club == club && p.entered <= d(2028, 5, 31) && p.sale.is_none_or(|s| s.date > d(2028, 5, 31)));
            let Some(filing) = filed(club) else {
                assert!(run, "club {club} filed nothing");
                continue;
            };
            assert!(!run && filing.assessed == d(2028, 5, 31));
            let over = matches!(filing.found, Found::Over { .. });
            short += usize::from(over);
            let ordered = books.case(&format!("order/{club}/2027/licence")).is_some();
            assert!(!ordered || over);
            // Only a club its league holds already is left alone.
            if over && !ordered {
                assert!(books.cases().iter().any(|c| c.order.club == club && c.order.authority != Authority::Ifr));
            }
        }
        println!("{short} plans of {} fell short", index.divisions[&2027].len());
        assert!(books.filings().iter().filter(|f| f.check == Check::Plan).all(|f| f.season == 2027));
    }

    /// Nothing is filed before the first plan is due, nor ever under an older model.
    #[test]
    fn plans_wait_for_2028_and_for_the_model() {
        for model in [3, 4] {
            let mut world = career(model);
            let index = CashIndex::new(&world);
            world.regulate_licence(2026, may(), &index).unwrap();
            assert!(world.books().unwrap().filings().is_empty());
            assert_eq!(world.licensed(), model == 4);
        }
    }
}
