//! UEFA's squad cost rule in a career that plays Europe (M8 E3): every club of ours in a
//! league phase is tested on 30 June over the calendar year its season started in. The
//! first is found and not punished, since most of that year came before the books opened.
//! From 2027/28 a breach is fined by Annex L's table. Both rules bind: a club answers to its
//! own league as well.

use super::*;
use crate::finance::regulator::Found;
use crate::finance::rules::uefa::{self, Tested};

const CENTRAL: [u16; 5] = [4100, 4110, 4120, 4500, 4510];
const TRADING: [u16; 3] = [4400, 4410, 5500];

impl World {
    /// Whether a filing is UEFA's, by its key.
    pub(super) fn is_uefas(filing: &str) -> bool {
        filing.ends_with(Check::Europe.label())
    }

    /// Where a club stands today against UEFA's rule: an estimate, which decides nothing.
    /// `None` for one that is in no league phase this season.
    pub fn uefa_cost_view(&self, club: u32) -> Result<Option<CostView>, WorldError> {
        if self.books().is_none_or(|b| b.turn().is_none()) || !self.european_league_clubs(self.now)?.contains_key(&club) {
            return Ok(None);
        }
        let day = self.now.to_london().date();
        let (tested, gaps) = self.uefa_test(club, season_of(self.now), day, Standing::Estimate, &CashIndex::new(self))?;
        Ok(Some(CostView { authority: Authority::Uefa, working: tested.working, gaps }))
    }

    fn uefa_test(&self, club: u32, season: u16, day: NaiveDate, standing: Standing, index: &CashIndex)
        -> Result<(Tested, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let rules = uefa::rules(season);
        let january = |y: u16| NaiveDate::from_ymd_opt(y.into(), 1, 1).expect("a date");
        let (from, to) = (january(season), january(season + 1).pred_opt().expect("a date"));
        let s = self.cost_period(club, season, day.min(to), (from, to), index)?;
        let mut gaps = s.gaps.clone();
        let opened = books.ledger().opened(club).expect("checked");
        let income: Vec<u16> = MATCHDAY.iter().chain(&COMMERCIAL).chain(&CUPS).chain(&CENTRAL).copied().collect();
        if opened > from {
            gaps.push(format!("the books open on {opened}: income before then counts at the opening run-rates"));
        }
        let traded = |year: u16| -> i128 {
            let booked = booked(books, club, january(year), january(year + 1).pred_opt().expect("a date"));
            -TRADING.iter().filter_map(|a| booked.get(a)).sum::<i128>()
        };
        let mut transfers = [s.known(s.earned(&TRADING))?, None, None];
        for (back, slot) in (1..).zip(&mut transfers[1..]) {
            *slot = s.known(traded(season - back))?;
            if opened > january(season - back) {
                gaps.push(format!("transfer results of {} before the books opened are not known: they count as nothing", season - back));
            }
        }
        let bill = s.wages + s.tax;
        let before = if opened <= january(season - 1) {
            let last = booked(books, club, january(season - 1), from.pred_opt().expect("a date"));
            [5100, 5110].iter().filter_map(|a| last.get(a)).sum()
        } else {
            gaps.push("the year before's wages are not on the books: this year's stand in".into());
            bill
        };
        if !self.has_packages() {
            gaps.push("the head coach's pay, bonuses and benefits in kind are not modelled: they count as nothing".into());
        }
        let breaches = (season.saturating_sub(rules.looks_back.value)..season)
            .filter_map(|then| books.filing(&Filing::key(club, then, Check::Europe)))
            .filter(|f| matches!(f.found, Found::Over { .. })).count() as u32;
        let inputs = uefa::Inputs {
            assessed: day,
            standing,
            player_wages: s.known(s.wages)?,
            coach_pay: s.known(s.coach)?,
            social_costs: s.known(s.tax)?,
            agent_costs: s.known(s.spent(5200).max(0))?,
            amortisation: s.known(s.amortisation + s.spent(5310))?,
            wages_before: s.known(before)?,
            operating_income: s.known(s.through(books, &income))?,
            transfer_results: transfers,
            breaches: Some(Known { value: breaches, known_on: day }),
        };
        Ok((uefa::test(&rules, &inputs).map_err(rule)?, gaps))
    }

    /// UEFA's business on `day`: the season's test and the fines it leads to.
    pub(super) fn regulate_uefa(&mut self, season: u16, day: NaiveDate, enforced: bool, index: &CashIndex)
        -> Result<(), WorldError> {
        let rules = uefa::rules(season);
        if self.europe_rule().is_none() || i32::from(season) < crate::europe::OPENING || day != rules.decided.value {
            return Ok(());
        }
        let standing = if enforced { Standing::Filed } else { Standing::Estimate };
        let clubs: Vec<u32> = self.european_league_clubs(noon(day))?.keys().copied().collect();
        for club in clubs {
            if self.books().is_none_or(|b| b.ledger().opened(club).is_none()) {
                continue;
            }
            let (tested, gaps) = self.uefa_test(club, season, day, standing, index)?;
            let filing = Filing::new(club, Authority::Uefa, Check::Europe, &tested.working, gaps);
            let key = filing.key.clone();
            self.post(Command::File { filing: Box::new(filing) })?;
            if enforced && tested.fine.is_positive() && i32::from(season) > crate::europe::OPENING {
                self.post(Command::Order {
                    order: Order {
                        key: format!("order/{club}/{season}/uefa"),
                        club,
                        authority: Authority::Uefa,
                        season,
                        filing: key,
                        remedy: Remedy::Money { amount: tested.fine },
                        notified: day,
                        dispute_by: day + Days::new(rules.appeal_days.value),
                        immediate: false,
                        if_safe: false,
                    },
                })?;
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::career::MatchEngine;
    use crate::world::regulate::tests::{d, play_until, spend};
    use crate::{GERMANY, Until};

    fn career(pack: &str, club: u64, enforced: bool) -> World {
        let mut world = World::new_league(pack, 4, TeamId(club), MatchEngine::V2).unwrap();
        let systems = crate::Systems { cups: true, europe: true, contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(&crate::world::finance::synthetic_pack(pack).unwrap()).unwrap();
        if enforced {
            world.enable_spending().unwrap();
        }
        world.enable_regulation(enforced).unwrap();
        world
    }

    /// The opening view worked out another way: a calendar year of today's wages, and the
    /// run-rates with a usual year of Europe for the days gone, and what is to come to
    /// Christmas after them. A club that is in no league phase is not tested.
    #[test]
    fn a_years_inputs_are_the_contracts_the_run_rates_and_europe() {
        for (pack, club) in [(GERMANY, 409), (crate::ENGLAND, 101)] {
            let world = career(pack, club, false);
            let today = world.today();
            let index = CashIndex::new(&world);
            let books = world.books().unwrap();
            let contracts = index.current_contracts(&world, noon(today));
            let there = world.european_league_clubs(world.now()).unwrap();
            for club in index.divisions[&2026].keys().copied() {
                let view = world.uefa_cost_view(club).unwrap();
                assert_eq!(view.is_some(), there.contains_key(&club));
                let Some(view) = view else { continue };
                let line = |name: &str| i128::from(view.working.line(name).unwrap().pence());
                let near = |a: i128, b: i128, slack: i128| assert!((a - b).abs() <= slack, "club {club}: {a} against {b}");
                let year: i128 = contracts[&club].iter().map(|c| i128::from(c.weekly) * 100 * 52).sum();
                near(line("player wages"), year, 3_000);
                let rates = books.schedule_at(club, today).unwrap();
                let own: i128 = (4000..5000).filter(|&a| a != 4400).map(|a| i128::from(rates.annual(a).pence())).sum();
                let usual = world.europe_usual(club, rates, noon(today));
                let gone = i128::from((today - d(2026, 1, 1)).num_days());
                let to_come = world.europe_unbooked(club, (today, d(2026, 12, 31)), today, today, &index).unwrap();
                near(line("operating income"), own + usual * gone / 365 + to_come.money + to_come.gate, own / 365 + 4);
                assert!(to_come.money > 0 && to_come.gate > 0 && usual > 0);
                assert_eq!(line("squad cost"), line("player wages") + line("social costs") + line("agent costs") + line("amortisation"));
            }
        }
    }

    /// Two seasons stepped and skipped, with a club overspending in each: the first finds
    /// it and fines nobody, the second fines it what Annex L says of its own filing, UEFA is
    /// owed it, and nobody outside a league phase hears from UEFA.
    #[test]
    #[ignore = "two seasons twice; run in release"]
    fn two_seasons_of_uefas_rule_fine_and_skip_exactly() {
        let run = |until: Until| {
            let mut world = career(GERMANY, 409, true);
            // Germany's champion is in the league phase each season the career is likely to see.
            for year in 2026..2028 {
                play_until(&mut world, noon(d(year, 11, 20)), Until::NextStop);
                let club = *world.european_league_clubs(world.now()).unwrap().keys().next().unwrap();
                spend(&mut world, club, 30_000_000_000);
                play_until(&mut world, noon(d(year + 1, 7, 9)), until);
            }
            // Past the ten days to appeal, when the bill comes.
            play_until(&mut world, noon(d(2028, 7, 20)), until);
            world
        };
        let (world, skipped) = std::thread::scope(|s| {
            let skipped = s.spawn(|| run(Until::FullTime));
            (run(Until::NextStop), skipped.join().unwrap())
        });
        let books = world.books().unwrap();
        let ours = |f: &&Filing| f.authority == Authority::Uefa;
        let filings: Vec<&Filing> = books.filings().iter().filter(ours).collect();
        assert_eq!(filings, skipped.books().unwrap().filings().iter().filter(ours).collect::<Vec<_>>());
        let orders: Vec<&Order> = books.cases().iter().map(|c| &c.order).filter(|o| o.authority == Authority::Uefa).collect();
        for year in [2026, 2027] {
            let there = world.european_league_clubs(noon(d(i32::from(year) + 1, 6, 30))).unwrap();
            let tested: Vec<u32> = filings.iter().filter(|f| f.season == year).map(|f| f.club).collect();
            assert_eq!(tested, there.keys().copied().collect::<Vec<_>>());
            for filing in filings.iter().filter(|f| f.season == year) {
                let fine = filing.amount("fine").filter(|f| f.is_positive());
                println!("  {year} club {}: {:?}% {}", filing.club, filing.ratio.map(|r| r / 100), filing.reason);
                let order = orders.iter().find(|o| o.filing == filing.key);
                assert_eq!(order.map(|o| o.remedy), fine.filter(|_| year > 2026).map(|amount| Remedy::Money { amount }));
                if let Some(order) = order {
                    let bill = books.obligations_of(order.club).find(|o| o.key.starts_with(&format!("{}/", order.key))).unwrap();
                    assert_eq!((bill.party, Some(bill.amount)), (crate::world::european::money::UEFA, fine));
                }
            }
            assert!(filings.iter().any(|f| f.season == year && matches!(f.found, Found::Over { .. })), "the overspender got away in {year}");
        }
        assert!(!orders.is_empty() && orders.iter().all(|o| o.season == 2027));
        for (club, _) in books.ledger().clubs() {
            assert!(books.reconcile(club).is_empty(), "club {club}");
        }
        world.check().unwrap();
    }
}
