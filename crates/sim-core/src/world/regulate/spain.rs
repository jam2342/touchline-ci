//! LaLiga's squad cost limit in a Spanish career (finance plan step X3). The limits are
//! filed on the day LaLiga publishes them, and again after the winter window. In an
//! enforcing career every new player is tested as he signs, on the figures of the day: a
//! club without the room is refused him. Nothing else follows from the rule.

use super::*;
use crate::finance::register::Exit;
use crate::finance::rules::laliga::{self, Change, Division};

/// What counts as net turnover.
const CENTRAL: [u16; 5] = [4100, 4110, 4120, 4500, 4510];
/// Gains on players sold and loan fees, both ways.
const TRADING: [u16; 3] = [4400, 4410, 5500];
/// Every cost that is not the squad's.
const OUTSIDE_SQUAD: [u16; 11] = [5130, 5140, 5400, 5410, 5420, 5430, 5440, 5450, 5600, 5700, 5800];

/// What a division's clubs made on players sold in 2024/25 over their net turnover, in basis
/// points: (711.1 − 208.7) / 3,987.1 and (86.9 − 22.5) / 335.8 (LaLiga's economic report,
/// tables 14 and 20). It stands in for the seasons before a career's books.
const TRADED_BPS: [i128; 2] = [1_260, 1_918];

/// A club's squad cost as the season began, and what has changed since.
#[derive(Default)]
struct Changes {
    first: i128,
    shed: Vec<Change>,
    added: Vec<Change>,
}

impl World {
    fn laliga_rules(club: u32, season: u16, index: &CashIndex) -> Option<laliga::Rules> {
        let division = match index.divisions.get(&season).and_then(|d| d.get(&club)) {
            Some(1) => Division::Primera,
            Some(2) => Division::Segunda,
            _ => return None,
        };
        Some(laliga::rules(season, division))
    }

    pub(super) fn laliga_view(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex)
        -> Result<Option<CostView>, WorldError> {
        let Some(rules) = Self::laliga_rules(club, season, index) else { return Ok(None) };
        let (working, gaps) = self.laliga_test(club, &rules, day, Standing::Estimate, index)?;
        Ok(Some(CostView { authority: Authority::LaLiga, working, gaps }))
    }

    /// Whose cost has fallen and risen since the season began, from the contracts in force
    /// on each day one was signed or ended, and from the register of transfers.
    fn squad_changes(&self, s: &Season, rules: &laliga::Rules, index: &CashIndex) -> Result<Changes, WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let start = books.ledger().opened(s.club).expect("checked").max(s.from);
        let close = rules.summer_close.value;
        let tax = books.payroll_tax(s.club, s.day);
        let after = s.to.succ_opt().expect("a date");
        let state = self.matchday.as_ref().expect("a career with books has squads");

        let mut days: std::collections::BTreeSet<NaiveDate> = state
            .contracts
            .iter()
            .map(|c| c.signed)
            .chain(self.releases().into_values().flatten())
            .map(|at| at.to_london().date())
            .filter(|&at| at > start && at <= s.day)
            .collect();
        days.insert(start);
        let days: Vec<NaiveDate> = days.into_iter().collect();
        let squad = |at: NaiveDate| -> BTreeMap<PersonId, i128> {
            let mut out = BTreeMap::new();
            for wage in index.current_contracts(self, noon(at)).get(&s.club).into_iter().flatten() {
                *out.entry(wage.person).or_default() += i128::from(wage.weekly) * 100;
            }
            out
        };
        let opening = squad(start);
        // By person: what he costs less and more over the season, and whether each began by
        // the summer close.
        let mut moved: BTreeMap<PersonId, [(i128, bool); 2]> = BTreeMap::new();
        for (k, &from) in days.iter().enumerate() {
            let to = days.get(k + 1).map_or(s.to, |next| next.pred_opt().expect("a date"));
            let now = squad(from);
            for person in opening.keys().chain(now.keys().filter(|p| !opening.contains_key(p))) {
                let less = opening.get(person).unwrap_or(&0) - now.get(person).unwrap_or(&0);
                if less == 0 {
                    continue;
                }
                let entry = &mut moved.entry(*person).or_default()[usize::from(less < 0)];
                entry.1 |= from <= close;
                let wages = accrued(less.abs(), from, to);
                entry.0 += wages + wages * tax / 100;
            }
        }

        // A sold or released player's fee stops being written down; a new one's starts.
        let mut fees: BTreeMap<PersonId, i128> = BTreeMap::new();
        for asset in books.assets().filter(|a| a.club == s.club && a.acquired <= s.to) {
            let spread = |from: NaiveDate, to: NaiveDate| {
                i128::from(asset.amortised_at(to.max(from)).pence() - asset.amortised_at(from).pence())
            };
            let left = asset.exit.map(|e| match e { Exit::Sold(on) | Exit::Released(on) => on });
            if left.is_some_and(|on| on < start) {
                continue;
            }
            if asset.acquired >= start {
                let entry = &mut moved.entry(PersonId(asset.person)).or_default()[1];
                entry.0 += spread(asset.acquired, left.unwrap_or(after).min(after));
                entry.1 |= asset.acquired <= close;
            } else {
                *fees.entry(PersonId(asset.person)).or_default() += spread(s.from, after);
                if let Some(on) = left.filter(|&on| on < after) {
                    let entry = &mut moved.entry(PersonId(asset.person)).or_default()[0];
                    entry.0 += spread(on, after);
                    entry.1 |= on <= close;
                }
            }
        }

        let first = |person: PersonId| -> i128 {
            let wages = opening.get(&person).map_or(0, |&weekly| accrued(weekly, s.from, s.to));
            wages + wages * tax / 100 + fees.get(&person).copied().unwrap_or(0)
        };
        let mut out = Changes::default();
        for (&person, sides) in &moved {
            for (side, &(amount, early)) in sides.iter().enumerate().filter(|(_, (amount, _))| *amount > 0) {
                let change = Change { key: person.0.to_string(), amount: to_pence(amount)?, first: to_pence(first(person))?, early };
                if side == 0 { out.shed.push(change) } else { out.added.push(change) }
            }
        }
        // Agents are part of a new player's cost.
        let by_close = booked(books, s.club, s.from, close.min(s.day)).get(&5200).copied().unwrap_or(0);
        for (key, amount, early) in [("agents by the close", by_close, true), ("agents since", s.spent(5200) - by_close, false)] {
            if amount > 0 {
                out.added.push(Change { key: key.into(), amount: to_pence(amount)?, first: Pence::ZERO, early });
            }
        }
        let sum = |changes: &[Change]| changes.iter().map(|c| i128::from(c.amount.pence())).sum::<i128>();
        // What the squad costs now, with every change undone.
        out.first = (s.wages + s.coach + s.tax + s.amortisation + s.spent(5310) + s.spent(5200) + sum(&out.shed) - sum(&out.added)).max(0);
        Ok(out)
    }

    fn laliga_test(&self, club: u32, rules: &laliga::Rules, day: NaiveDate, standing: Standing, index: &CashIndex)
        -> Result<(Working, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let season = rules.season;
        let s = self.cost_season(club, season, day, index)?;
        let mut gaps = s.gaps.clone();
        let opened = books.ledger().opened(club).expect("checked");
        let income: Vec<u16> = MATCHDAY.iter().chain(&COMMERCIAL).chain(&CUPS).chain(&CENTRAL).copied().collect();
        if opened > s.from {
            gaps.push(format!("the books open on {opened}: money before then counts at the opening run-rates"));
        }

        // Every cost but the squad's, with the staging and interest the run-rates leave out.
        let rate = |a: u16| books.schedule_at(club, day).map_or(0, |r| i128::from(r.annual(a).pence()));
        let debt = -account_balances(books, club, &[2100, 2105]).iter().sum::<i128>();
        let yearly = (rate(4200) + rate(4220)) * MATCHDAY_COST_PERCENT / 100 + debt.max(0) * BANK_RATE_BP / 10_000;
        let ahead = i128::from((opened - s.from).num_days().max(0) + (s.to - day).num_days().max(0));
        // The run-rates have the usual coach among the staff, and he is in the squad's cost.
        let coach = self.usual_coach(club, day, ahead as i64);
        let other = s.through(books, &OUTSIDE_SQUAD) - coach + yearly * ahead / 365 + s.europe.cost;

        // Finished seasons on the books: their transfer results and the last one's result.
        let played = |then: u16| index.divisions.get(&then).and_then(|d| d.get(&club)).copied();
        let then = |back: u16| {
            let then = season.checked_sub(back)?;
            let (from, to) = (first_of_july(then), first_of_july(then + 1).pred_opt().expect("a date"));
            (opened <= to).then(|| (then, booked(books, club, from, to), opened <= from))
        };
        let earned = |accounts: &BTreeMap<u16, i128>, of: &[u16]| -of.iter().filter_map(|a| accounts.get(a)).sum::<i128>();
        let mut before = Vec::new();
        let mut contributions = [s.known(s.earned(&[3200]).max(0))?, s.known(0)?, s.known(0)?];
        let mut loss = 0;
        let turnover = s.through(books, &income);
        let usual = turnover.max(0) * TRADED_BPS[usize::from(played(season) != Some(1))] / 10_000;
        for back in 1..=3u16 {
            let Some((year, accounts, whole)) = then(back) else {
                if back == 1 {
                    gaps.push("last season is not on the books: its result counts as nothing".into());
                }
                before.extend(s.known(usual)?);
                gaps.push(format!("transfer results of {} seasons back are not on the books: its division's usual share of turnover stands in", back));
                continue;
            };
            if !whole {
                gaps.push(format!("the books open during {year}/{:02}: that season counts from then", (year + 1) % 100));
            }
            if back == 1 {
                let result: i128 = -accounts.range(4000..6000).map(|(_, v)| v).sum::<i128>();
                loss = (-result).max(0);
            }
            if let Some(slot) = contributions.get_mut(usize::from(back)) {
                *slot = s.known(earned(&accounts, &[3200]).max(0))?;
            }
            // Only seasons in LaLiga count, and none from a higher division but the last.
            let (was, now) = (played(year), played(season));
            if was.is_some_and(|d| d <= 2) && (was >= now || back == 1) {
                before.extend(s.known(earned(&accounts, &TRADING))?);
            }
        }
        // A career that opens after the summer has its sales behind it, off the books.
        let mut trading = s.earned(&TRADING);
        if opened > rules.summer_close.value {
            let cap = turnover.max(0) * i128::from(rules.trading_cap_bps.value) / 10_000;
            trading += (usual * i128::from(rules.trading_bps.value) / 10_000).min(cap);
            gaps.push(format!("the books open on {opened}: the summer before counts as having made its budgeted transfer profit"));
        }
        let changes = self.squad_changes(&s, rules, index)?;
        let known = |list: Vec<Change>| Some(list.into_iter().map(|value| Known { value, known_on: day }).collect());
        if !self.has_packages() {
            gaps.push("coaches' pay is not modelled: it counts as nothing".into());
        }
        gaps.push("money still to come counts at today's run-rates, not at a validated budget".into());
        gaps.push("only owners' equity counts as a contribution, not their loans".into());
        let inputs = laliga::Inputs {
            assessed: day,
            standing,
            turnover: s.known(turnover)?,
            trading_before: Some(before),
            trading: s.known(trading)?,
            other_costs: s.known(other.max(0))?,
            last_loss: s.known(loss)?,
            contributions,
            player_wages: s.known(s.wages)?,
            coach_pay: s.known(s.coach)?,
            social_costs: s.known(s.tax)?,
            agent_costs: s.known(s.spent(5200))?,
            amortisation: s.known(s.amortisation + s.spent(5310))?,
            first_cost: s.known(changes.first)?,
            shed: known(changes.shed),
            added: known(changes.added),
        };
        Ok((laliga::test(rules, &inputs).map_err(rule)?, gaps))
    }

    /// LaLiga's business on `day`: the published limits, and the look after the winter.
    pub(super) fn regulate_spain(&mut self, season: u16, day: NaiveDate, enforced: bool, index: &CashIndex)
        -> Result<(), WorldError> {
        let standing = if enforced { Standing::Filed } else { Standing::Estimate };
        for club in top_two(season, index) {
            let rules = Self::laliga_rules(club, season, index).expect("one of the top two divisions");
            let check = match day {
                _ if day == rules.published.value => Check::Test,
                _ if day == rules.updated.value => Check::Monitor,
                _ => return Ok(()),
            };
            let (working, gaps) = self.laliga_test(club, &rules, day, standing, index)?;
            self.post(Command::File { filing: Box::new(Filing::new(club, Authority::LaLiga, check, &working, gaps)) })?;
        }
        Ok(())
    }

    /// The cost of new players LaLiga would register for `club` on `day`, in pence.
    pub(super) fn laliga_room(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> Result<Option<i128>, WorldError> {
        let Some(rules) = Self::laliga_rules(club, season, index) else { return Ok(None) };
        let (working, _) = self.laliga_test(club, &rules, day, Standing::Estimate, index)?;
        Ok(working.line("registration room").map(|room| i128::from(room.pence())))
    }

    /// What a deal's fee and direct costs add to the buyer's squad cost this season.
    pub(super) fn laliga_cost(&self, deal: &Deal, day: NaiveDate) -> i128 {
        let cost: i128 = deal.hold().payments.iter().map(|p| i128::from(p.amount.pence())).sum();
        let term = ((deal.contract_end - day).num_days() + 1).clamp(1, 5 * 365);
        let june = first_of_july(season_of(noon(day)) + 1);
        cost * i128::from((june - day).num_days().min(term)) / i128::from(term)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::deal::Instalment;
    use crate::finance::regulator::Found;
    use crate::world::approve::{Ask, Desk};
    use crate::world::regulate::tests::{abroad, clubs, d, spend};
    use crate::SPAIN;

    fn line(view: &CostView, name: &str) -> i64 {
        view.working.line(name).unwrap().pence()
    }

    /// The opening view worked out another way: a season of today's wages, today's
    /// run-rates, and nothing yet shed or added.
    #[test]
    fn a_seasons_inputs_are_the_contracts_and_the_run_rates() {
        let world = abroad(SPAIN, None);
        let today = world.today();
        let books = world.books().unwrap();
        let contracts = CashIndex::new(&world).current_contracts(&world, noon(today));
        for division in [1, 2] {
            for club in clubs(&world, division) {
                let view = world.cost_view(club).unwrap().unwrap();
                assert_eq!(view.authority, Authority::LaLiga);
                let year: i64 = contracts[&club].iter().map(|c| i64::from(c.weekly) * 100 * 52).sum();
                let rates = books.schedule_at(club, today).unwrap();
                let near = |a: i64, b: i64, slack: i64| assert!((a - b).abs() <= slack, "club {club}: {a} against {b}");
                near(line(&view, "player wages"), year, 3_000);
                near(line(&view, "social costs"), year * i64::from(rates.payroll_tax.unwrap()) / 100, 3_000);
                let income: i64 = (4000..5000).filter(|&a| a != 4400).map(|a| rates.annual(a).pence()).sum();
                near(line(&view, "turnover"), income, income / 365 + 2);
                // Costs outside the squad: the run-rates, 22% of a gate and 6.5% on debt.
                let running: i64 = (5130..5500).filter(|&a| !(5200..5400).contains(&a)).map(|a| rates.annual(a).pence()).sum();
                let gates = rates.annual(4200).pence() + rates.annual(4220).pence();
                let debt: i128 = -(books.ledger().balance(club, 2100) + books.ledger().balance(club, 2105));
                let other = running + gates * 22 / 100 + debt as i64 * 65 / 1_000;
                near(line(&view, "other costs"), other, other / 300 + 3);
                assert_eq!(line(&view, "squad cost the season began with"), line(&view, "squad cost"));
                // Three unknown seasons at the division's share of 2024/25: 12.6% of turnover in
                // Primera, under its cap of 25%, and four fifths of 19.2% in Segunda, over its 10%.
                let share = line(&view, "transfer profit budgeted") as f64 / line(&view, "turnover") as f64;
                let published = if division == 1 { (711.1 - 208.7) / 3_987.1 } else { 0.10 };
                assert!((share - published).abs() < 0.000_1, "club {club}: {share}");
                near(line(&view, "transfer profit counted"), line(&view, "transfer profit budgeted"), 1);
                assert_eq!((line(&view, "capacity generated"), line(&view, "capacity used")), (0, 0));
            }
        }
        assert!(clubs(&world, 3).into_iter().all(|club| world.cost_view(club).unwrap().is_none()));
    }

    /// The limits are filed in September and February, and no breach costs anyone a point
    /// or a penny, however far over.
    #[test]
    fn a_breach_is_filed_and_orders_nothing() {
        let mut world = abroad(SPAIN, Some(true));
        let club = clubs(&world, 1)[3];
        spend(&mut world, club, 60_000_000_000);
        for day in [d(2026, 9, 9), d(2026, 9, 10), d(2027, 2, 10), d(2027, 6, 30)] {
            let index = CashIndex::new(&world);
            world.regulate(day, &index).unwrap();
        }
        let books = world.books().unwrap();
        assert_eq!(books.filings().len(), 2 * 42);
        assert!(matches!(books.filing(&Filing::key(club, 2026, Check::Test)).unwrap().found, Found::Over { .. }));
        assert!(books.cases().is_empty());
    }

    /// A club past its limit signs nobody new, whatever its board says, and may renew. The
    /// same career observing refuses nobody for it.
    #[test]
    fn a_club_over_its_limit_signs_nobody_new() {
        for enforced in [true, false] {
            let mut world = abroad(SPAIN, Some(enforced));
            let club = clubs(&world, 1)[3];
            spend(&mut world, club, 60_000_000_000);
            let index = CashIndex::new(&world);
            let room = world.registration_room(club, world.today(), &index).unwrap();
            assert_eq!(room.map(|r| r.left), enforced.then_some(0));
            if !enforced {
                continue;
            }
            let mut desk = Desk::open(&world, world.now()).unwrap();
            let ask = |was: u32| Ask {
                team: TeamId(u64::from(club)),
                person: PersonId(1),
                was,
                weekly: was + 1_000,
                until: noon(d(2028, 6, 30)),
            };
            assert!(matches!(desk.test(&world, &ask(0)).unwrap(), Err(Because::League { .. })));
            assert!(!matches!(desk.test(&world, &ask(5_000)).unwrap(), Err(Because::League { .. })));
            // Clubs in Primera Federación are under another body's rules.
            let third = clubs(&world, 3)[3];
            assert!(world.registration_room(third, world.today(), &index).unwrap().is_none());
        }
    }

    /// A released player's cost comes off by hand, and half of it is room for a club over
    /// its limit. He goes on the first day the books are open.
    #[test]
    fn a_players_release_makes_room_for_half_of_him() {
        let mut world = abroad(SPAIN, Some(true));
        world.enable_market().unwrap();
        let club = clubs(&world, 1)[5];
        let today = world.today();
        let rules = laliga::rules(2026, Division::Primera);
        let weekly = {
            let index = CashIndex::new(&world);
            let contracts = index.current_contracts(&world, noon(today));
            let cheapest = contracts[&club].iter().min_by_key(|c| (c.weekly, c.person)).unwrap();
            (cheapest.person, cheapest.weekly)
        };
        spend(&mut world, club, 60_000_000_000);
        // He leaves the game tomorrow.
        let tomorrow = today.succ_opt().unwrap();
        world.now = noon(tomorrow);
        world.move_player(weekly.0, TeamId::NONE).unwrap();
        world.now = noon(tomorrow.succ_opt().unwrap());
        let index = CashIndex::new(&world);
        let day = world.today();
        let (working, _) = world.laliga_test(club, &rules, day, Standing::Estimate, &index).unwrap();
        // Tomorrow to 30 June 2027, at a seventh of his week a day, with the social charge.
        let days = i64::from((d(2027, 7, 1) - tomorrow).num_days() as i32);
        let wages = i64::from(weekly.1) * 100 * days / 7;
        let tax = world.books().unwrap().payroll_tax(club, day) as i64;
        let half = (wages + wages * tax / 100) / 2;
        let made = working.line("capacity generated").unwrap().pence();
        assert!((made - half).abs() <= half / 50, "{made} against {half}");
        // The agents' money used it all.
        assert_eq!(working.line("registration room"), Some(Pence::ZERO));
    }

    /// Three enforced seasons with a market: nobody is billed or docked, stepping and
    /// skipping file the same limits, clubs do get refused, and every side stays whole.
    #[test]
    #[ignore = "three seasons twice; run in release"]
    fn three_spanish_seasons_refuse_players_and_skip_exactly() {
        let world = crate::world::regulate::tests::three_enforced_seasons(SPAIN, 2 * 42);
        let books = world.books().unwrap();
        let refused: Vec<_> = books.rulings().iter().filter(|r| matches!(r.because, Because::League { .. })).collect();
        assert!(!refused.is_empty(), "no registration was ever refused");
        let index = CashIndex::new(&world);
        for ruling in refused {
            let season = season_of(noon(ruling.date));
            assert!(index.divisions[&season][&ruling.club] <= 2, "{ruling:?}");
        }
    }

    /// A £10m fee on a contract of exactly five seasons, bought on 1 July, costs £2m a
    /// season, and one bought halfway through a season half of its yearly share.
    #[test]
    fn a_deals_fee_is_spread_over_the_contract() {
        let world = abroad(SPAIN, None);
        let deal = |on: NaiveDate, ends: NaiveDate| Deal {
            key: "transfer/1/x".into(),
            buyer: 1,
            seller: 2,
            person: 1,
            registered: on,
            contract_end: ends,
            instalments: vec![Instalment { date: on, amount: Pence::new(1_000_000_000) }],
            direct: None,
            seller_asset: None,
            sell_ons: Vec::new(),
            training: Vec::new(),
            player_share: 0,
        };
        let near = |a: i128, b: i128| assert!((a - b).abs() <= b / 200, "{a} against {b}");
        near(world.laliga_cost(&deal(d(2026, 7, 1), d(2031, 6, 30)), d(2026, 7, 1)), 200_000_000);
        near(world.laliga_cost(&deal(d(2026, 7, 1), d(2027, 6, 30)), d(2026, 7, 1)), 1_000_000_000);
        // 1 January to 30 June is 181 days of the 1,642 to June 2031.
        near(world.laliga_cost(&deal(d(2027, 1, 1), d(2031, 6, 30)), d(2027, 1, 1)), 1_000_000_000 * 181 / 1_642);
    }
}
