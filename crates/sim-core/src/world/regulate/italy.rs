//! Italy's cost rules in a career (finance plan step X3). The federation looks at Serie A's
//! labour costs on 30 November and 31 May and at Serie B's and C's three indicators on 1
//! June, each on the accounts two months before, and decides what a club may register in the
//! next window (NOIF art. 90). Money its owners put in after those accounts lifts the
//! measure. Lega Pro looks at Serie C's salary cap three times a season and refers a breach.

use chrono::Datelike;

use super::*;
use crate::finance::regulator::Found;
use crate::finance::rules::noif::{self, Measure, Tested};
use crate::world::finance::{OnLoan, Wage};

const CENTRAL: [u16; 5] = [4100, 4110, 4120, 4500, 4510];
/// How long a club has to appeal. The note gives no time.
const APPEAL_DAYS: u64 = 7;

/// One of the federation's looks at a division.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Look {
    check: Check,
    /// The last day of the accounts it reads.
    figures: NaiveDate,
    /// The season whose rules and registrations it governs, and the window.
    governs: u16,
    window: (NaiveDate, NaiveDate),
}

fn on(year: u16, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(i32::from(year), month, day).expect("a date")
}

/// The look a division gets on `day` of `season`, if it is one of its days. The windows are
/// the sim's: January, and July with August.
fn look(division: u8, season: u16, day: NaiveDate) -> Option<Look> {
    let next = season + 1;
    let summer = Look { check: Check::Accounts, figures: on(next, 3, 31), governs: next, window: (on(next, 7, 1), on(next, 8, 31)) };
    match division {
        1 if day == on(season, 11, 30) => {
            Some(Look { check: Check::Test, figures: on(season, 9, 30), governs: season, window: (on(next, 1, 1), on(next, 1, 31)) })
        }
        1 if day == on(next, 5, 31) => Some(summer),
        2 | 3 if day == on(next, 6, 1) => Some(summer),
        _ => None,
    }
}

/// What a contract costs a club from `day`, and the part of that a borrower pays.
fn left_on(wage: &Wage, day: NaiveDate) -> (i128, i128) {
    let weekly = |pounds: u32| i128::from(pounds) * 100;
    let whole = World::wage_left(weekly(wage.committed()), day, wage.expires.to_london().date());
    let lent = match wage.loan {
        Some(OnLoan::Away { back, full }) => World::wage_left(weekly(full - wage.weekly), day, back),
        _ => 0,
    };
    (whole, lent)
}

/// What departures between two looks at a squad saved over what arrivals cost, in wages from
/// `day` to the end of each contract. A player who stays counts only if he went on loan or
/// came back: a new deal for him is not a registration.
fn wages_saved(then: &[Wage], now: &[Wage], day: NaiveDate) -> i128 {
    let by_person = |wages: &[Wage]| -> BTreeMap<u64, (i128, i128)> { wages.iter().map(|w| (w.person.0, left_on(w, day))).collect() };
    let (then, now) = (by_person(then), by_person(now));
    let went: i128 = then.iter().map(|(person, &(whole, lent))| match now.get(person) {
        Some(&(_, lent_now)) => lent_now - lent,
        None => whole - lent,
    }).sum();
    went - now.iter().filter(|(person, _)| !then.contains_key(person)).map(|(_, &(whole, lent))| whole - lent).sum::<i128>()
}

impl World {
    fn italian_division(club: u32, season: u16, index: &CashIndex) -> Option<u8> {
        index.divisions.get(&season).and_then(|d| d.get(&club)).copied().filter(|&d| d <= 3)
    }

    /// Where a club stands today, on the twelve months to today.
    pub(super) fn noif_view(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> Result<Option<CostView>, WorldError> {
        let Some(division) = Self::italian_division(club, season, index) else { return Ok(None) };
        let winter = division == 1 && day <= on(season, 11, 30);
        let governs = if winter { season } else { season + 1 };
        let look = Look { check: Check::Monitor, figures: day, governs, window: (day, day) };
        let (tested, gaps) = self.noif_test(club, season, division, day, &look, Standing::Estimate, index)?;
        Ok(Some(CostView { authority: Authority::Figc, working: tested.working, gaps }))
    }

    /// The part of a club's wage bill on `day` that goes to its country's players under `age`.
    fn young_share(&self, club: u32, age: u8, day: NaiveDate, index: &CashIndex) -> (i128, i128) {
        let at = noon(day);
        let players = &self.matchday.as_ref().expect("a career with books").players;
        let contracts = index.current_contracts(self, at);
        let home = self.home().map_or("", |home| home.nation);
        contracts.get(&club).into_iter().flatten().fold((0, 0), |(young, all), wage| {
            let weekly = i128::from(wage.weekly);
            let is_young = players.get(&wage.person).is_some_and(|p| self.nation(p) == home && self.age_at(p, at) < f64::from(age));
            (young + if is_young { weekly } else { 0 }, all + weekly)
        })
    }

    #[allow(clippy::too_many_arguments)]
    fn noif_test(&self, club: u32, season: u16, division: u8, day: NaiveDate, look: &Look, standing: Standing, index: &CashIndex)
        -> Result<(Tested, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let to = look.figures;
        let year_before = |y: i32| to.with_year(to.year() - y).unwrap_or(to - Days::new(365 * y as u64 + 1)).succ_opt().expect("a date");
        let from = year_before(1);
        let s = self.cost_period(club, season, to, (from, to), index)?;
        let mut gaps = s.gaps.clone();
        let opened = books.ledger().opened(club).expect("checked");
        let rules = noif::rules(season, division, look.governs);

        let income: Vec<u16> = MATCHDAY.iter().chain(&COMMERCIAL).chain(&CUPS).chain(&CENTRAL).copied().collect();
        let mut earned = s.earned(&income) + s.europe.money + s.europe.gate;
        if opened > from {
            let yearly: i128 = books.schedule_at(club, opened).map_or(0, |r| income.iter().map(|&a| i128::from(r.annual(a).pence())).sum());
            earned += yearly * i128::from((opened - from).num_days()) / 365;
            gaps.push(format!("the books open on {opened}: income before then counts at the opening run-rates"));
        }
        let since = year_before(3);
        let traded = booked(books, club, since, to);
        let transfers: i128 = -[4400, 4410, 5500].iter().filter_map(|a| traded.get(a)).sum::<i128>();
        if opened > since {
            gaps.push("transfer income before the books opened is not known: it counts as nothing in the 36 months".into());
        }

        let (young, all) = self.young_share(club, rules.young.value, to, index);
        let left_out = if all > 0 { (s.wages + s.amortisation) * young / all } else { 0 };
        gaps.push("young Italians count as their share of the wage bill on the accounts' last day, in amortisation too".into());
        gaps.push("the coaches' pay is not modelled, and employers' contributions are left out: the note does not say they count".into());

        // Serie B and C: what falls due within a year, on both sides, from the obligations.
        let balances = account_balances(books, club, &[1000, 1010, 1400, 2030, 2105, 2300, 2100, 2110, 2120]);
        let sponsors = -account_balances(books, club, &[2035])[0];
        let year_on = to + Days::new(365);
        let (mut assets, mut owed) = (balances[0] + balances[1] + balances[2], -balances[3] - balances[4] - balances[5] + sponsors);
        // Its loans run longer than a year.
        let mut debts = -balances[4] - balances[6..].iter().sum::<i128>();
        if division > 1 {
            for o in books.obligations_of(club) {
                let raised = books.ledger().journal(o.raised).expect("an obligation's journal exists").request.effective;
                if raised > to {
                    continue;
                }
                let amount = i128::from(books.outstanding_known(o, to).pence());
                match o.side {
                    Side::Receivable if o.due <= year_on => assets += amount,
                    Side::Receivable => {}
                    Side::Payable => {
                        debts += amount;
                        owed += if o.due <= year_on { amount } else { 0 };
                    }
                }
            }
            gaps.push("current means due within a year, season tickets still to be played included: the note does not list the lines".into());
        }

        // Only a filing on the same indicator, no more than a season back, can be worsened.
        let before = books
            .filings()
            .iter()
            .filter(|f| f.club == club && f.authority == Authority::Figc && f.assessed < day && (day - f.assessed).num_days() < 300)
            .max_by_key(|f| f.assessed)
            .filter(|f| f.limit("liquidity").is_none() && matches!(f.found, Found::Over { .. }))
            .and_then(|f| f.amount("labour cost").zip(f.amount("revenue")));
        let whole = |amount: i128| s.known(amount.max(0));
        let inputs = noif::Inputs {
            assessed: day,
            standing,
            player_wages: whole(s.wages)?,
            coach_pay: whole(s.spent(5120))?,
            amortisation: whole(s.amortisation)?,
            write_downs: whole(s.spent(5310))?,
            agent_costs: whole(s.spent(5200))?,
            young: whole(left_out)?,
            revenue: whole(earned)?,
            transfer_income: s.known(transfers / 3)?,
            current_assets: whole(assets)?,
            current_liabilities: whole(owed)?,
            debts: whole(debts)?,
            over_before: Some(Known { value: before, known_on: day }),
        };
        Ok((noif::test(&rules, &inputs).map_err(rule)?, gaps))
    }

    /// Lega Pro's look at a club's pay for its players this season.
    fn cap_test(&self, club: u32, season: u16, day: NaiveDate, standing: Standing, index: &CashIndex)
        -> Result<(Working, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let s = self.cost_season(club, season, day, index)?;
        let mut gaps = s.gaps.clone();
        let income: Vec<u16> = MATCHDAY.iter().chain(&COMMERCIAL).chain(&CENTRAL).copied().collect();
        let yearly: i128 = books.schedule_at(club, day).map_or(0, |r| income.iter().map(|&a| i128::from(r.annual(a).pence())).sum());
        gaps.push("the season's income is its run-rates, with the cup money and player gains booked so far".into());
        let inputs = noif::CapInputs {
            assessed: day,
            standing,
            player_pay: s.known(s.wages.max(0))?,
            production: s.known((yearly + s.earned(&CUPS) + s.earned(&[4400, 4410])).max(0))?,
        };
        Ok((noif::capped(season, &inputs).map_err(rule)?, gaps))
    }

    /// The federation's and Lega Pro's business on `day`.
    pub(super) fn regulate_italy(&mut self, season: u16, day: NaiveDate, enforced: bool, index: &CashIndex) -> Result<(), WorldError> {
        let standing = if enforced { Standing::Filed } else { Standing::Estimate };
        if enforced {
            self.lift_paid_measures(day)?;
        }
        let cap = [(on(season, 11, 30), Check::Monitor), (on(season + 1, 3, 31), Check::Test), (on(season + 1, 5, 31), Check::Cap)]
            .into_iter()
            .find(|&(date, _)| date == day)
            .map(|(_, check)| check);
        if cap.is_none() && (1..=3).all(|division| look(division, season, day).is_none()) {
            return Ok(());
        }
        let mut clubs: Vec<(u32, u8)> =
            index.divisions.get(&season).into_iter().flatten().filter(|&(_, &d)| d <= 3).map(|(&club, &d)| (club, d)).collect();
        clubs.sort_unstable();
        for (club, division) in clubs {
            if let Some(look) = look(division, season, day) {
                let (tested, gaps) = self.noif_test(club, season, division, day, &look, standing, index)?;
                let filing = Filing::new(club, Authority::Figc, look.check, &tested.working, gaps);
                let key = filing.key.clone();
                self.post(Command::File { filing: Box::new(filing) })?;
                let (from, until) = look.window;
                let remedy = match tested.measure.filter(|_| enforced) {
                    Some(Measure::SelfFunded) => Remedy::SelfFunded { from, until },
                    Some(Measure::Barred) => Remedy::Barred { from, until },
                    None => continue,
                };
                self.post(Command::Order {
                    order: Order {
                        key: format!("order/{club}/{season}/{}", look.check.label()),
                        club,
                        authority: Authority::Figc,
                        season,
                        filing: key,
                        remedy,
                        notified: day,
                        dispute_by: day + Days::new(APPEAL_DAYS),
                        immediate: true,
                        if_safe: false,
                    },
                })?;
            } else if let Some(check) = cap.filter(|_| division == 3) {
                let (working, gaps) = self.cap_test(club, season, day, standing, index)?;
                let filing = Filing::new(club, Authority::LegaPro, check, &working, gaps);
                self.post(Command::File { filing: Box::new(filing) })?;
            }
        }
        Ok(())
    }

    /// End each measure whose club's owners have put in, since the accounts it rests on, as
    /// much as it was over by.
    fn lift_paid_measures(&mut self, day: NaiveDate) -> Result<(), WorldError> {
        let books = self.books().expect("a career that posts has books");
        let mut lifted = Vec::new();
        for case in books.cases().iter().rev().take_while(|c| (day - c.order.notified).num_days() < 100) {
            let (Some(Remedy::SelfFunded { until, .. } | Remedy::Barred { until, .. }), order) = (case.in_force(day), &case.order) else {
                continue;
            };
            let filing = books.filing(&order.filing).expect("an order rests on a filing");
            let Found::Over { by } = filing.found else { continue };
            let accounts = if filing.assessed.month() == 11 { on(order.season, 9, 30) } else { on(order.season + 1, 3, 31) };
            let put_in: i128 = books.funding(order.club).iter().filter(|(on, _)| *on > accounts && *on < day).map(|(_, amount)| amount).sum();
            if day <= until && put_in >= i128::from(by.pence()) {
                lifted.push(order.key.clone());
            }
        }
        for order in lifted {
            self.post(Command::Decide { order, date: day, decision: Decision::Overturned })?;
        }
        Ok(())
    }

    /// What a club whose window must pay for itself has saved in it so far: the wages and
    /// fees still to be written off on those who left, less those on the ones who came.
    pub(super) fn saved_in_window(&self, club: u32, day: NaiveDate, index: &CashIndex) -> Option<Allowance> {
        if !self.regulation_enforced() || Self::italian_division(club, season_of(noon(day)), index).is_none() {
            return None;
        }
        let (from, until) = self.books()?.self_funded(club, day)?;
        Some(Allowance { left: self.saved_since(club, from, day, index), terms: Terms::Contract { until } })
    }

    /// The wages and fees still to be written off on those who left since `from`, less
    /// those on the ones who came.
    pub(super) fn saved_since(&self, club: u32, from: NaiveDate, day: NaiveDate, index: &CashIndex) -> i128 {
        let squad = |on: NaiveDate| index.current_contracts(self, noon(on)).get(&club).cloned().unwrap_or_default();
        let since = booked(self.books().expect("a club with an order has books"), club, from, day);
        // Registrations bought less those sold, at what the books carried them for.
        let bought: i128 = [1200, 1210, 5300].iter().filter_map(|a| since.get(a)).sum();
        wages_saved(&squad(from), &squad(day), day) - bought
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::ledger::{Currency, Line, Request};
    use crate::world::approve::{Ask, Desk};
    use crate::world::regulate::tests::{clubs, d, play_until, spend};
    use crate::{ITALY, PersonId, Until, v2::career::MatchEngine};

    fn career(enforced: Option<bool>) -> World {
        let managed = crate::league_clubs(ITALY).unwrap()[0].id;
        let mut world = World::new_league(ITALY, 4, managed, MatchEngine::V2).unwrap();
        let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(&crate::world::finance::synthetic_pack(ITALY).unwrap()).unwrap();
        if enforced == Some(true) {
            world.enable_spending().unwrap();
        }
        if let Some(enforced) = enforced {
            world.enable_regulation(enforced).unwrap();
        }
        world
    }

    fn regulate(world: &mut World, day: NaiveDate) {
        let index = CashIndex::new(world);
        world.regulate(day, &index).unwrap();
    }

    /// Money the owner puts in.
    fn fund(world: &mut World, club: u32, day: NaiveDate, amount: Pence) {
        let request = Request {
            key: format!("test/capital/{club}/{day}"),
            club,
            currency: Currency::Gbp,
            effective: day,
            reason: Reason::OwnerFunding,
            memo: "test".into(),
            lines: vec![Line::debit(1000, amount), Line::credit(3200, amount)],
            reverses: None,
        };
        world.post(Command::Post { request }).unwrap();
    }

    #[test]
    fn each_division_is_looked_at_on_its_own_days() {
        let days = |division: u8| -> Vec<(NaiveDate, Look)> {
            let year = (0..365).map(|k| d(2026, 7, 1) + Days::new(k));
            year.filter_map(|day| look(division, 2026, day).map(|look| (day, look))).collect()
        };
        let winter = Look { check: Check::Test, figures: d(2026, 9, 30), governs: 2026, window: (d(2027, 1, 1), d(2027, 1, 31)) };
        let summer = Look { check: Check::Accounts, figures: d(2027, 3, 31), governs: 2027, window: (d(2027, 7, 1), d(2027, 8, 31)) };
        assert_eq!(days(1), vec![(d(2026, 11, 30), winter), (d(2027, 5, 31), summer)]);
        for division in [2, 3] {
            assert_eq!(days(division), vec![(d(2027, 6, 1), summer)]);
        }
        assert!(days(4).is_empty());
        // The sim's windows are open on every day a measure binds.
        for look in [winter, summer] {
            assert!([look.window.0, look.window.1].into_iter().all(|day| crate::contract::window_open(noon(day))));
        }
    }

    /// Seven weeks from a contract's end, a player on £1,000 a week has £7,000 left on it.
    /// One who leaves saves it and one who comes costs it; one lent for three of the seven
    /// weeks at £400 of his wage saves £1,200, whoever else moves; staying saves nothing.
    #[test]
    fn a_window_saves_what_is_left_on_the_contracts_that_went() {
        let day = d(2027, 1, 4);
        let wage = |person, weekly, loan| Wage { person: PersonId(person), weekly, expires: noon(day + Days::new(49)), loan, later: None };
        let own = |person| wage(person, 1_000, None);
        let away = |person| wage(person, 600, Some(OnLoan::Away { back: day + Days::new(21), full: 1_000 }));
        assert_eq!(wages_saved(&[own(1), own(2)], &[own(1), own(2)], day), 0);
        assert_eq!(wages_saved(&[own(1), own(2)], &[own(1)], day), 700_000);
        assert_eq!(wages_saved(&[own(1)], &[own(1), own(2)], day), -700_000);
        assert_eq!(wages_saved(&[own(1)], &[away(1)], day), 120_000);
        assert_eq!(wages_saved(&[away(1)], &[own(1)], day), -120_000);
        assert_eq!(wages_saved(&[own(1), own(2)], &[away(1), own(3)], day), 120_000);
        // A borrowed player costs what his borrower pays, and a raise is not a registration.
        assert_eq!(wages_saved(&[], &[wage(4, 400, Some(OnLoan::Here))], day), -280_000);
        assert_eq!(wages_saved(&[own(1)], &[wage(1, 3_000, None)], day), 0);
        // Swapping the two squads turns the sum round.
        let (a, b) = ([own(1), away(2), own(3)], [own(2), own(4)]);
        assert_eq!(wages_saved(&a, &b, day), -wages_saved(&b, &a, day));
    }

    /// The opening view worked out another way: a year of today's wages and run-rates, since
    /// nothing has been earned, and the balance sheet's own totals.
    #[test]
    fn a_years_inputs_are_the_contracts_and_the_run_rates() {
        let world = career(None);
        let today = world.today();
        let books = world.books().unwrap();
        let contracts = CashIndex::new(&world).current_contracts(&world, noon(today));
        for division in [1, 2, 3] {
            for club in clubs(&world, division) {
                let view = world.cost_view(club).unwrap().unwrap();
                assert_eq!(view.authority, Authority::Figc);
                let line = |name: &str| view.working.line(name).unwrap().pence();
                let near = |a: i64, b: i64, slack: i64| assert!((a - b).abs() <= slack, "club {club}: {a} against {b}");
                near(line("player wages"), contracts[&club].iter().map(|c| i64::from(c.weekly) * 100 * 52).sum(), 3_000);
                let rates = books.schedule_at(club, today).unwrap();
                let income: i64 = (4000..5000).filter(|&a| a != 4400).map(|a| rates.annual(a).pence()).sum();
                // Today is on the books, which have earned nothing yet.
                near(line("revenue"), income, income / 365 + 2);
                // Those left out are young, and never more than everybody.
                let young = -line("young Italians, left out");
                assert!((0..=line("player wages") + line("amortisation")).contains(&young));
                assert_eq!(line("labour cost"), line("player wages") + line("amortisation") - young);
                assert_eq!(view.working.line("debts").is_some(), division > 1);
                if division > 1 {
                    // All it owes but for season tickets and sponsors' advances, and no more than that is current.
                    let owed: i128 = -(2000..3000).filter(|a| ![2030, 2035, 2300].contains(a)).map(|a| books.ledger().balance(club, a)).sum::<i128>();
                    let tickets = -books.ledger().balance(club, 2030) - books.ledger().balance(club, 2035);
                    assert_eq!(i128::from(line("debts")), owed, "club {club}");
                    assert!(i128::from(line("current liabilities")) <= owed + tickets);
                }
            }
        }
        // Serie D has no rule here.
        let pool = clubs(&world, 1).into_iter().chain(clubs(&world, 2)).chain(clubs(&world, 3)).collect::<Vec<_>>();
        let amateur = world.matchday().unwrap().clubs.keys().map(|t| t.0 as u32).find(|c| !pool.contains(c)).unwrap();
        assert!(world.cost_view(amateur).unwrap().is_none());
    }

    /// A Serie A club over its labour share in November pays for January by itself: with
    /// nobody gone it signs nobody and raises nobody, and once its owner has covered the
    /// excess it is free. Worse in May, it signs nobody all summer.
    #[test]
    fn an_overspent_club_pays_for_its_own_window() {
        for enforced in [false, true] {
            let mut world = career(Some(enforced));
            let club = clubs(&world, 1)[3];
            spend(&mut world, club, 60_000_000_000);
            regulate(&mut world, d(2026, 11, 30));
            let books = world.books().unwrap();
            // Serie A's labour share, and Serie C's first look at its cap.
            let count = |authority| books.filings().iter().filter(|f| f.authority == authority).count();
            assert_eq!((count(Authority::Figc), count(Authority::LegaPro)), (20, clubs(&world, 3).len()));
            let Found::Over { by } = books.filing(&Filing::key(club, 2026, Check::Test)).unwrap().found else { panic!("inside") };
            let order = books.case(&format!("order/{club}/2026/test")).map(|c| c.order.remedy);
            assert_eq!(order, enforced.then_some(Remedy::SelfFunded { from: d(2027, 1, 1), until: d(2027, 1, 31) }));
            // Nobody is punished by Lega Pro, whose formula is not published.
            assert!(books.cases().iter().all(|c| c.order.authority == Authority::Figc));

            let answer = |world: &World, day: NaiveDate, was: u32| {
                let person = PersonId(1);
                let ask = Ask { team: TeamId(u64::from(club)), person, was, weekly: was + 1, until: noon(d(2028, 6, 30)) };
                Desk::open(world, noon(day)).unwrap().test(world, &ask).unwrap().err()
            };
            if !enforced {
                assert!(world.registration_room(club, d(2027, 1, 4), &CashIndex::new(&world)).unwrap().is_none());
                continue;
            }
            let league = |because: Option<Because>| matches!(because, Some(Because::League { .. }));
            let january = d(2027, 1, 4);
            // 77 weeks and a day at £1, with nothing saved.
            let weeks = World::wage_left(100, january, d(2028, 6, 30));
            assert_eq!(weeks, 100 * 543 / 7);
            assert_eq!(answer(&world, january, 0), Some(Because::League { short_by: Pence::new(weeks as i64) }));
            assert_eq!(answer(&world, january, 500), Some(Because::Frozen { until: d(2027, 1, 31) }));
            assert!(!league(answer(&world, d(2026, 12, 28), 0)) && !league(answer(&world, d(2027, 2, 1), 0)));

            // A penny short of the excess lifts nothing; the penny does.
            fund(&mut world, club, d(2026, 12, 1), Pence::new(by.pence() - 1));
            regulate(&mut world, d(2026, 12, 2));
            assert!(world.books().unwrap().self_funded(club, january).is_some());
            fund(&mut world, club, d(2026, 12, 2), Pence::new(1));
            regulate(&mut world, d(2026, 12, 3));
            assert!(world.books().unwrap().self_funded(club, january).is_none());
            assert!(!league(answer(&world, january, 0)));

            // Its clock still stands at the opening, so in May the same spending is set
            // against half a year's income: worse than in November, and a bar.
            regulate(&mut world, d(2027, 5, 31));
            let books = world.books().unwrap();
            let summer = Remedy::Barred { from: d(2027, 7, 1), until: d(2027, 8, 31) };
            assert_eq!(books.case(&format!("order/{club}/2026/accounts")).unwrap().order.remedy, summer);
            assert_eq!(books.banned_until(club, d(2027, 6, 30)), None);
            assert_eq!(books.banned_until(club, d(2027, 7, 1)), Some(d(2027, 8, 31)));
            assert_eq!(books.banned_until(club, d(2027, 9, 1)), None);
        }
    }

    /// Three seasons, stepped and skipped, with a club overspending in each: every filing
    /// and order the same, and each measure the one its filing's figures call for.
    #[test]
    #[ignore = "three seasons twice; run in release"]
    fn three_italian_seasons_file_and_order_the_same_stepped_and_skipped() {
        let run = |until: Until| {
            let mut world = career(Some(true));
            let club = clubs(&world, 1)[3];
            for year in 2026..2029 {
                play_until(&mut world, noon(d(year, 9, 20)), Until::NextStop);
                spend(&mut world, club, 20_000_000_000);
                play_until(&mut world, noon(d(year + 1, 7, 9)), until);
            }
            (world, club)
        };
        let ((world, club), (skipped, _)) = (run(Until::NextStop), run(Until::FullTime));
        let books = world.books().unwrap();
        let last = d(2029, 7, 8);
        let filings = |world: &World| world.books().unwrap().filings().iter().filter(|f| f.assessed <= last).cloned().collect::<Vec<_>>();
        assert_eq!(filings(&world), filings(&skipped));
        assert_eq!(books.cases(), skipped.books().unwrap().cases());
        // Serie A twice, Serie B once, Serie C once and its cap three times, each season.
        let third = clubs(&world, 3).len();
        assert_eq!(filings(&world).len(), 3 * (2 * 20 + 20 + third + 3 * third));
        let count = |found: &dyn Fn(&Filing) -> bool| filings(&world).iter().filter(|f| found(f)).count();
        eprintln!("over: {} by the FIGC, {} referred by Lega Pro; {} orders, {} lifted",
            count(&|f| f.authority == Authority::Figc && f.found != Found::Within), count(&|f| f.authority == Authority::LegaPro && f.found != Found::Within),
            books.cases().len(), books.cases().iter().filter(|c| !c.decisions.is_empty()).count());
        assert!(books.cases().iter().any(|c| c.order.club == club), "the overspender was never held to it");
        for case in books.cases() {
            let filing = books.filing(&case.order.filing).unwrap();
            let amount = |name: &str| i128::from(filing.amount(name).unwrap().pence());
            let (labour, revenue) = (amount("labour cost"), amount("revenue"));
            if filing.limit("liquidity").is_none() {
                assert!(10 * labour > 7 * revenue, "{}", filing.key);
            } else {
                let least = i128::from(filing.limit("liquidity").unwrap().bps);
                assert!(10_000 * amount("current assets") < least * amount("current liabilities"), "{}", filing.key);
                let all = 10 * labour > 7 * revenue && 10 * amount("debts") > 12 * revenue;
                assert_eq!(matches!(case.order.remedy, Remedy::Barred { .. }), all, "{}", filing.key);
            }
        }
        for (club, _) in books.ledger().clubs() {
            assert!(books.reconcile(club).is_empty(), "club {club}");
        }
        world.check().unwrap();
    }
}
