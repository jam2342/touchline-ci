//! The DFL's squad cost rule in a German career (finance plan step X3). The calendar year
//! a season starts in is tested twice: on 10 October, the first half as booked and the
//! rest as planned, and on 10 March as booked. An October penalty stands from the next day
//! and March confirms, changes or cancels it (Anhang 3 I.4-5). The DFB looks at the 3.
//! Liga's equity on that second day. 2026/27 finds breaches and
//! punishes none, 2027/28 fines at half, and from 2028/29 the whole scale applies.

use chrono::Datelike;

use super::*;
use crate::finance::regulator::Found;
use crate::finance::rules::bundesliga::{self as dfl, Part, Penalty, Tested};
use crate::finance::rules::dritte_liga as third;
use crate::finance::statements::balance_sheet;

/// League and other income beside matchday, commercial and cup money.
const CENTRAL: [u16; 5] = [4100, 4110, 4120, 4500, 4510];
/// The three things a breach may lead to, as their orders are keyed.
const REMEDIES: [&str; 3] = ["fine", "points", "ban"];

fn remedies(penalty: &Penalty) -> [Option<Remedy>; 3] {
    [
        penalty.fine.is_positive().then_some(Remedy::Money { amount: penalty.fine }),
        (penalty.points > 0).then_some(Remedy::Points { points: penalty.points }),
        (penalty.ban > 0).then_some(Remedy::Ban { periods: penalty.ban }),
    ]
}

fn part_of(check: Check) -> Part {
    if check == Check::Accounts { Part::Two } else { Part::One }
}

/// What turns an order now taking `now` into one taking `wanted`; `None` if it stands.
fn revision(now: Option<Remedy>, wanted: Option<Remedy>) -> Option<Decision> {
    match wanted {
        _ if now == wanted => None,
        None => Some(Decision::Overturned),
        Some(remedy) => Some(Decision::Varied { remedy }),
    }
}

impl World {
    fn plays_for_the_dfl(club: u32, season: u16, index: &CashIndex) -> bool {
        index.divisions.get(&season).and_then(|d| d.get(&club)).is_some_and(|&d| d <= 2)
    }

    /// Where a club stands today: its year as planned, or as booked once it is over.
    pub(super) fn dfl_view(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex)
        -> Result<Option<CostView>, WorldError> {
        match index.divisions.get(&season).and_then(|d| d.get(&club)) {
            Some(1 | 2) => {}
            Some(3) => {
                let (tested, gaps) = self.third_test(club, season, day, Standing::Estimate, index)?;
                return Ok(Some(CostView { authority: Authority::Dfb, working: tested.working, gaps }));
            }
            _ => return Ok(None),
        }
        let part = if day.year() > i32::from(season) { Part::Two } else { Part::One };
        let (tested, gaps) = self.dfl_test(club, season, day, part, Standing::Estimate, index)?;
        Ok(Some(CostView { authority: Authority::Dfl, working: tested.working, gaps }))
    }

    fn dfl_test(&self, club: u32, season: u16, day: NaiveDate, part: Part, standing: Standing, index: &CashIndex)
        -> Result<(Tested, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let year = i32::from(season);
        let january = |y: i32| NaiveDate::from_ymd_opt(y, 1, 1).expect("a date");
        let (from, to) = (january(year), january(year + 1).pred_opt().expect("a date"));
        let s = self.cost_period(club, season, day, (from, to), index)?;
        let mut gaps = s.gaps.clone();
        let opened = books.ledger().opened(club).expect("checked");

        // Income by the books while they cover the year, and by the day at the run-rates
        // before they opened and after today.
        let income: Vec<u16> = MATCHDAY.iter().chain(&COMMERCIAL).chain(&CUPS).chain(&CENTRAL).copied().collect();
        let by_rate = |at: NaiveDate, days: i64| -> i128 {
            let yearly: i128 = books
                .schedule_at(club, at)
                .map_or(0, |r| income.iter().map(|&a| i128::from(r.annual(a).pence())).sum());
            yearly * i128::from(days.max(0)) / 365
        };
        let mut earned = s.earned(&income) + s.europe.money + s.europe.gate;
        if opened > from {
            earned += by_rate(opened, (opened - from).num_days());
            gaps.push(format!("the books open on {opened}: income before then counts at the opening run-rates"));
        }
        if day < to {
            earned += by_rate(day, (to - day).num_days());
        }

        let traded = |accounts: &BTreeMap<u16, i128>| -> i128 {
            -[4400, 4410, 5500].iter().filter_map(|a| accounts.get(a)).sum::<i128>()
        };
        let mut transfers = [s.known(traded(&s.booked))?, None, None];
        for (back, slot) in transfers.iter_mut().enumerate().skip(1) {
            let then = year - back as i32;
            let booked = booked(books, club, january(then), january(then + 1).pred_opt().expect("a date"));
            *slot = s.known(traded(&booked))?;
            if opened > january(then) {
                gaps.push(format!("transfer results of {then} before the books opened are not known: they count as nothing"));
            }
        }

        let result: i128 = -s.booked.iter().filter(|&(&a, _)| (4000..6000).contains(&a)).map(|(_, v)| v).sum::<i128>();
        if part == Part::One {
            gaps.push("the year's result and equity are read as they stand today".into());
        }
        let sheet = balance_sheet(books.ledger(), club, Period::of(day.min(to))).map_err(|e| WorldError::Finance(e.to_string()))?;
        if !self.has_packages() {
            gaps.push("the head coach's pay, bonuses and benefits in kind are not modelled: they count as nothing".into());
        }
        let in_europe = self.plays_in_europe(club, season, day)?;
        if self.europe_rule().is_none() {
            // Its words are in old careers' filings.
            gaps.push("no UEFA competition is played yet: no club is judged as a participant".into());
        }
        let breaches = books
            .filings()
            .iter()
            .filter(|f| f.club == club && f.authority == Authority::Dfl && f.check == Check::Accounts && f.season < season)
            .filter(|f| matches!(f.found, Found::Over { .. } | Found::Points { .. }))
            .map(|f| f.season)
            .collect();
        let inputs = dfl::Inputs {
            assessed: day,
            standing,
            player_wages: s.known(s.wages)?,
            coach_pay: s.known(s.coach)?,
            social_costs: s.known(s.tax)?,
            bonuses: s.known(0)?,
            agent_costs: s.known(s.spent(5200))?,
            amortisation: s.known(s.amortisation)?,
            impairment: s.known(s.spent(5310))?,
            cost_adjustments: Some(Vec::new()),
            operating_income: s.known(earned)?,
            income_adjustments: Some(Vec::new()),
            transfer_results: transfers,
            in_europe: Some(Known { value: in_europe, known_on: day }),
            result: s.known(result)?,
            equity: Some(Known { value: sheet.total_equity, known_on: day }),
            breaches: Some(Known { value: breaches, known_on: day }),
        };
        Ok((dfl::test(&dfl::rules(season), part, &inputs).map_err(rule)?, gaps))
    }

    /// The DFL's business on `day`: the season's two tests, and the orders each leads to.
    pub(super) fn regulate_germany(&mut self, season: u16, day: NaiveDate, enforced: bool, index: &CashIndex)
        -> Result<(), WorldError> {
        let rules = dfl::rules(season);
        let check = match day {
            _ if day == rules.part_one.value => Check::Test,
            _ if day == rules.part_two.value => Check::Accounts,
            _ => return Ok(()),
        };
        let standing = if enforced { Standing::Filed } else { Standing::Estimate };
        let mut clubs: Vec<u32> = index.divisions.get(&season).into_iter().flatten().map(|(&club, _)| club).collect();
        clubs.retain(|&club| Self::plays_for_the_dfl(club, season, index));
        clubs.sort_unstable();
        for club in clubs {
            let (tested, gaps) = self.dfl_test(club, season, day, part_of(check), standing, index)?;
            let filing = Filing::new(club, Authority::Dfl, check, &tested.working, gaps);
            let key = filing.key.clone();
            self.post(Command::File { filing: Box::new(filing) })?;
            if !enforced {
                continue;
            }
            let order = Order {
                key: String::new(),
                club,
                authority: Authority::Dfl,
                season,
                filing: key,
                remedy: Remedy::Points { points: 0 },
                notified: day,
                dispute_by: day + Days::new(rules.appeal_days.value),
                immediate: true,
                if_safe: false,
            };
            self.bring_orders(&order, remedies(&tested.penalty))?;
        }
        if check == Check::Accounts {
            self.regulate_third(season, day, enforced, index)?;
        }
        Ok(())
    }

    /// Order each remedy a test calls for, on the terms of `order`, or change what an
    /// earlier look at the same season ordered.
    fn bring_orders(&mut self, order: &Order, wanted: [Option<Remedy>; 3]) -> Result<(), WorldError> {
        let day = order.notified;
        let tomorrow = day.succ_opt().expect("a date");
        for (what, wanted) in REMEDIES.into_iter().zip(wanted) {
            let key = format!("order/{}/{}/{what}", order.club, order.season);
            let command = match self.books().and_then(|b| b.case(&key)).map(|c| c.in_force(tomorrow)) {
                Some(now) => revision(now, wanted).map(|decision| Command::Decide { order: key, date: day, decision }),
                None => wanted.map(|remedy| Command::Order { order: Order { key, remedy, ..order.clone() } }),
            };
            if let Some(command) = command {
                self.post(command)?;
            }
        }
        Ok(())
    }

    /// The 3. Liga's capital condition for a club: its net equity at the turn of the year.
    fn third_test(&self, club: u32, season: u16, day: NaiveDate, standing: Standing, index: &CashIndex)
        -> Result<(third::Tested, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let opened = books.ledger().opened(club).ok_or_else(|| WorldError::Finance(format!("club {club} has no books")))?;
        let year = i32::from(season);
        let december = |y: i32| NaiveDate::from_ymd_opt(y, 12, 31).expect("a date");
        let equity = |at: NaiveDate| -> Result<Pence, WorldError> {
            let sheet = balance_sheet(books.ledger(), club, Period::of(at)).map_err(|e| WorldError::Finance(e.to_string()))?;
            Ok(sheet.total_equity)
        };
        let mut gaps = Vec::new();
        let before = if opened <= december(year - 1) {
            equity(december(year - 1))?
        } else {
            gaps.push(format!("the books open on {opened}: the equity they open with stands in for the year before's"));
            let opening = books.ledger().journals_of(club).filter(|j| j.request.reason == Reason::Opening);
            let lines = opening.flat_map(|j| &j.request.lines).filter(|l| l.account < 3000);
            to_pence(lines.map(|l| i128::from(l.amount.pence())).sum())?
        };
        let spent = booked(books, club, NaiveDate::from_ymd_opt(year, 1, 1).expect("a date"), day.min(december(year)));
        let cost = |from: u16, to: u16| to_pence(spent.range(from..to).map(|(_, v)| v).sum::<i128>().max(0));

        let last = season - 1;
        let relegated = match index.divisions.get(&last) {
            Some(then) => then.get(&club) == Some(&2),
            // Places run through the divisions, and the DFL's two have 36 clubs.
            None => books.turn().and_then(|t| t.placed.get(&club)).is_some_and(|&place| place <= 36),
        };
        // Back through its seasons in the division, until two in a row met the condition.
        let (mut repeat, mut clean) = (false, 0);
        for then in (0..season).rev().take_while(|s| index.divisions.get(s).and_then(|d| d.get(&club)) == Some(&3)) {
            let filing = books.filing(&Filing::key(club, then, Check::Accounts)).filter(|f| f.authority == Authority::Dfb);
            if filing.is_some_and(|f| f.found != Found::Within) {
                repeat = true;
                break;
            }
            clean += 1;
            if clean == 2 {
                break;
            }
        }
        let known = |value: Pence| Some(Known { value, known_on: day });
        let inputs = third::Inputs {
            assessed: day,
            standing,
            before: known(before),
            now: known(equity(day.min(december(year)))?),
            playing_wages: known(cost(5100, 5120)?),
            all_costs: known(cost(5000, 6000)?),
            relegated: Some(Known { value: relegated, known_on: day }),
            repeat: Some(Known { value: repeat, known_on: day }),
        };
        Ok((third::test(&third::rules(season), &inputs).map_err(rule)?, gaps))
    }

    fn regulate_third(&mut self, season: u16, day: NaiveDate, enforced: bool, index: &CashIndex) -> Result<(), WorldError> {
        let standing = if enforced { Standing::Filed } else { Standing::Estimate };
        let mut clubs: Vec<u32> =
            index.divisions.get(&season).into_iter().flatten().filter(|&(_, &d)| d == 3).map(|(&club, _)| club).collect();
        clubs.sort_unstable();
        for club in clubs {
            let (tested, gaps) = self.third_test(club, season, day, standing, index)?;
            let filing = Filing::new(club, Authority::Dfb, Check::Accounts, &tested.working, gaps);
            let order = Order {
                key: String::new(),
                club,
                authority: Authority::Dfb,
                season,
                filing: filing.key.clone(),
                remedy: Remedy::Points { points: 0 },
                notified: day,
                dispute_by: day + Days::new(third::rules(season).appeal_days.value),
                immediate: false,
                if_safe: false,
            };
            self.post(Command::File { filing: Box::new(filing) })?;
            if enforced {
                let penalty = &tested.penalty;
                let fine = penalty.fine.is_positive().then_some(Remedy::Money { amount: penalty.fine });
                let points = (penalty.points > 0).then_some(Remedy::Points { points: penalty.points });
                self.bring_orders(&order, [fine, points, None])?;
            }
        }
        Ok(())
    }

    /// The committee looks at the whole matter again on today's figures, and may find for
    /// the club or against it (§14(4)).
    pub(super) fn dfl_appeal(&self, club: u32, season: u16, filing: &str, remedy: Remedy, day: NaiveDate, index: &CashIndex)
        -> Result<Decision, WorldError> {
        let (check, authority) = self.books().and_then(|b| b.filing(filing)).map(|f| (f.check, f.authority))
            .ok_or_else(|| WorldError::Finance(format!("{filing} is not on the books")))?;
        if authority == Authority::Dfb {
            // The condition reads a closed year's accounts, which no appeal changes.
            return Ok(Decision::Upheld);
        }
        let (tested, _) = self.dfl_test(club, season, day, part_of(check), Standing::Ruled, index)?;
        let kind = match remedy {
            Remedy::Money { .. } => 0,
            Remedy::Points { .. } => 1,
            Remedy::Ban { .. } => 2,
            Remedy::SelfFunded { .. } | Remedy::Barred { .. } | Remedy::NoFees { .. } => return Ok(Decision::Upheld),
        };
        Ok(revision(Some(remedy), remedies(&tested.penalty)[kind]).unwrap_or(Decision::Upheld))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::regulator::Stage;
    use crate::world::approve::{Ask, Desk};
    use crate::world::regulate::tests::{clubs, d, play_until, spend};
    use crate::{GERMANY, PersonId, Until, v2::career::MatchEngine};

    fn career(enforced: Option<bool>) -> World {
        let managed = crate::league_clubs(GERMANY).unwrap()[0].id;
        let mut world = World::new_league(GERMANY, 4, managed, MatchEngine::V2).unwrap();
        let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(&crate::world::finance::synthetic_pack(GERMANY).unwrap()).unwrap();
        if enforced == Some(true) {
            world.enable_spending().unwrap();
        }
        if let Some(enforced) = enforced {
            world.enable_regulation(enforced).unwrap();
        }
        world
    }

    #[test]
    fn a_country_without_rules_here_is_refused() {
        let managed = crate::league_clubs("serie-a").unwrap()[0].id;
        let mut world = World::new_league("serie-a", 4, managed, MatchEngine::V2).unwrap();
        assert!(world.enable_regulation(false).is_err());
        assert_eq!(world.cost_country(), None);
    }

    /// The opening view worked out another way: a calendar year of today's wages, and
    /// today's run-rates, since nothing has been earned.
    #[test]
    fn a_years_inputs_are_the_contracts_and_the_run_rates() {
        let world = career(None);
        let today = world.today();
        let books = world.books().unwrap();
        let contracts = CashIndex::new(&world).current_contracts(&world, noon(today));
        for division in [1, 2] {
            for club in clubs(&world, division) {
                let view = world.cost_view(club).unwrap().unwrap();
                assert_eq!(view.authority, Authority::Dfl);
                let line = |name: &str| view.working.line(name).unwrap().pence();
                let year: i64 = contracts[&club].iter().map(|c| i64::from(c.weekly) * 100 * 52).sum();
                let rates = books.schedule_at(club, today).unwrap();
                let near = |a: i64, b: i64, slack: i64| assert!((a - b).abs() <= slack, "club {club}: {a} against {b}");
                near(line("player wages"), year, 3_000);
                near(line("social costs"), year * i64::from(rates.payroll_tax.unwrap()) / 100, 3_000);
                let income: i64 = (4000..5000).filter(|&a| a != 4400).map(|a| rates.annual(a).pence()).sum();
                // Each side of today is a share of a year in days, and today is on the books.
                near(line("operating income"), income, income / 365 + 2);
                assert_eq!(line("transfer result counted"), 0);
                // Assets less liabilities, from the other side of the balance sheet.
                let net: i128 = (1000..3000).map(|a| books.ledger().balance(club, a)).sum();
                assert_eq!(i128::from(line("net equity")), net);
            }
        }
        for club in clubs(&world, 3) {
            let view = world.cost_view(club).unwrap().unwrap();
            assert_eq!(view.authority, Authority::Dfb);
            // On the opening day the equity is the one the books open with, so a club in
            // credit meets the condition.
            let equity = view.working.line("net equity").unwrap();
            assert_eq!(view.working.line("net equity a year before"), Some(equity));
            assert_eq!(view.working.outcome.finding() == Finding::Within, !equity.is_negative(), "club {club}");
        }
    }

    /// 2026/27 finds a breach and punishes nobody, however far over the club is.
    #[test]
    fn the_first_season_files_and_orders_nothing() {
        let mut world = career(Some(true));
        let club = clubs(&world, 1)[3];
        spend(&mut world, club, 60_000_000_000);
        for day in [d(2026, 10, 10), d(2027, 3, 10)] {
            let index = CashIndex::new(&world);
            world.regulate(day, &index).unwrap();
        }
        let books = world.books().unwrap();
        // The DFL's 36 twice, and the 3. Liga's 20 once.
        assert_eq!(books.filings().len(), 2 * 36 + 20);
        for check in [Check::Test, Check::Accounts] {
            assert!(matches!(books.filing(&Filing::key(club, 2026, check)).unwrap().found, Found::Over { .. }));
        }
        assert!(books.cases().iter().all(|c| c.order.authority == Authority::Dfb));
    }

    /// A ban runs from the 1 July after its season, refuses new players and not renewals,
    /// and does not follow a club into the 3. Liga.
    #[test]
    fn a_ban_refuses_new_players_for_its_transfer_periods() {
        let mut world = career(Some(true));
        let (top, third) = (clubs(&world, 1)[3], clubs(&world, 3)[3]);
        let index = CashIndex::new(&world);
        let (tested, _) = world.dfl_test(top, 2026, world.today(), Part::One, Standing::Estimate, &index).unwrap();
        let opened = world.today();
        for (club, periods) in [(top, 1), (third, 2)] {
            let mut filing = Filing::new(club, Authority::Dfl, Check::Test, &tested.working, Vec::new());
            filing.season = 2025;
            filing.key = Filing::key(club, 2025, Check::Test);
            let order = Order {
                key: format!("order/{club}/2025/ban"),
                club,
                authority: Authority::Dfl,
                season: 2025,
                filing: filing.key.clone(),
                remedy: Remedy::Ban { periods },
                notified: opened,
                dispute_by: opened + Days::new(5),
                immediate: true,
                if_safe: false,
            };
            world.post(Command::File { filing: Box::new(filing) }).unwrap();
            world.post(Command::Order { order }).unwrap();
        }
        let books = world.books().unwrap();
        assert_eq!(books.banned_until(top, opened), None);
        assert_eq!(books.banned_until(top, d(2026, 12, 31)), Some(d(2026, 12, 31)));
        assert_eq!(books.banned_until(top, d(2027, 1, 1)), None);
        assert_eq!(books.banned_until(third, d(2027, 6, 30)), Some(d(2027, 6, 30)));
        assert_eq!(books.banned_until(third, d(2027, 7, 1)), None);

        let refused = |club: u32, was: u32| {
            let ask = Ask {
                team: TeamId(u64::from(club)), person: PersonId(1), was, weekly: was + 1, until: noon(d(2028, 6, 30)),
            };
            let mut desk = Desk::open(&world, noon(d(2026, 10, 1))).unwrap();
            matches!(desk.test(&world, &ask).unwrap(), Err(Because::Banned { .. }))
        };
        assert!(refused(top, 0));
        assert!(!refused(top, 500));
        assert!(!refused(third, 0));
        assert!(!refused(clubs(&world, 1)[4], 0));
    }

    /// Three seasons, stepped and skipped, with a club overspending in each: the same
    /// filings and orders, nothing in 2026/27, fines alone in 2027/28, and after March
    /// every order takes what the booked year says it should.
    #[test]
    #[ignore = "three seasons twice; run in release"]
    fn three_seasons_phase_the_penalties_in_and_skip_exactly() {
        let run = |until: Until| {
            let mut world = career(Some(true));
            let club = clubs(&world, 2)[3];
            for year in 2026..2029 {
                play_until(&mut world, noon(d(year, 9, 20)), Until::NextStop);
                spend(&mut world, club, 2_000_000_000);
                play_until(&mut world, noon(d(year + 1, 7, 9)), until);
            }
            (world, club)
        };
        let ((world, club), (skipped, _)) = (run(Until::NextStop), run(Until::FullTime));
        let books = world.books().unwrap();
        let last = d(2029, 7, 8);
        let filings = |world: &World| world.books().unwrap().filings().iter().filter(|f| f.assessed <= last).cloned().collect::<Vec<_>>();
        assert_eq!(filings(&world), filings(&skipped));
        assert_eq!(filings(&world).len(), 3 * (2 * 36 + 20));
        assert_eq!(books.cases(), skipped.books().unwrap().cases());
        assert!(books.cases().iter().any(|c| c.order.club == club), "the overspender was never fined");
        for case in books.cases() {
            let order = &case.order;
            let dfb = order.authority == Authority::Dfb;
            assert_eq!(order.immediate, !dfb);
            assert!(dfb || order.season > 2026);
            assert!(dfb || order.season > 2027 || matches!(order.remedy, Remedy::Money { .. }), "{order:?}");
            let year = books.filing(&Filing::key(order.club, order.season, Check::Accounts)).unwrap();
            let takes = case.in_force(d(i32::from(order.season) + 1, 3, 18));
            match order.remedy {
                Remedy::Money { .. } => {
                    let fine = year.amount("fine").filter(|f| f.is_positive());
                    assert_eq!(takes, fine.map(|amount| Remedy::Money { amount }));
                    // The bills less the credits come to what stands.
                    let net: i64 = books
                        .obligations_of(order.club)
                        .filter(|o| o.key.starts_with(&format!("{}/", order.key)))
                        .map(|o| {
                            let left = o.amount.pence() - o.adjustments.iter().map(|m| m.amount.pence()).sum::<i64>();
                            if o.side == Side::Payable { left } else { -left }
                        })
                        .sum();
                    assert_eq!(net, fine.map_or(0, Pence::pence));
                }
                Remedy::Points { .. } => {
                    let points = match year.found { Found::Points { points, .. } => points as u32, _ => 0 };
                    assert_eq!(takes, (points > 0).then_some(Remedy::Points { points }));
                    assert_eq!(books.points_off(order.club, order.season, d(i32::from(order.season) + 1, 5, 1)), points);
                }
                Remedy::Ban { .. } => {}
                Remedy::SelfFunded { .. } | Remedy::Barred { .. } | Remedy::NoFees { .. } => panic!("{order:?}"),
            }
            assert!(!matches!(case.stage(world.today()), Stage::Notified | Stage::Stayed));
        }
        for (club, _) in books.ledger().clubs() {
            assert!(books.reconcile(club).is_empty(), "club {club}");
        }
        world.check().unwrap();
    }
}
