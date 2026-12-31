//! Turkey's spending limits in a career (finance plan step X3). The TFF announces every
//! club's limit when the season's books open and tests what each has spent on 4 February,
//! three days after the sim's winter window shuts. In between, a contract that would take a
//! club over its limit is not registered. Points follow Annex XIII's bands; a squad cut or a
//! ban, which has no formula, is referred.

use super::*;
use crate::finance::regulator::Found;
use crate::finance::rules::spending_limit::{self as limit, Tested};

/// League money, its prizes included.
const BROADCAST: u16 = 4100;
/// UEFA's, which counts on top of a club's own.
const UEFA_MONEY: u16 = CUPS[0];
const CURRENT_ASSETS: [u16; 5] = [1000, 1010, 1100, 1110, 1400];
const FACILITIES: u16 = 1300;
/// The Süper Lig's clubs last season, and with them the 1. Lig's, in the opening pack's places.
const TOP: u16 = 18;
const TOP_TWO: u16 = 38;

/// A club's own figures, in pence.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct Accounts {
    /// The three seasons' average, and the last one's.
    base: i128,
    income: i128,
    net_debt: i128,
}

fn on(year: u16, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(i32::from(year), month, day).expect("a date")
}

/// Whether a club that finished in `last` (its division and place there, if known) is new to
/// `division`, and whether its limit counts towards the newcomers'.
fn newcomers(division: u8, last: Option<(u8, Option<usize>)>) -> (bool, bool) {
    let stayed = last.is_none_or(|(then, _)| then == division);
    let counts = match (division, last) {
        (1, Some((1, Some(place)))) => (7..=15).contains(&place),
        (1, _) => false,
        _ => stayed,
    };
    (!stayed, counts)
}

impl World {
    fn turkish_division(club: u32, season: u16, index: &CashIndex) -> Option<u8> {
        index.divisions.get(&season).and_then(|d| d.get(&club)).copied().filter(|&d| d <= 3)
    }

    /// Where a club played the season before, and its place if that was the Süper Lig. The
    /// opening pack places last season's top two divisions; it does not say who came up to
    /// the 2. Lig or went down to it.
    fn last_finish(&self, club: u32, season: u16, index: &CashIndex) -> Result<Option<(u8, Option<usize>)>, WorldError> {
        let last = season - 1;
        if let Some(then) = index.divisions.get(&last) {
            let division = then.get(&club).copied().unwrap_or(4);
            let place = if division == 1 {
                let end = noon(first_of_july(season).pred_opt().expect("a date"));
                index.final_table(self, 1, last, end)?.iter().position(|t| t.0 as u32 == club).map(|p| p + 1)
            } else {
                None
            };
            return Ok(Some((division, place)));
        }
        let placed = self.books().and_then(|b| b.turn()).and_then(|t| t.placed.get(&club)).copied();
        Ok(placed.map(|place| match place {
            ..=TOP => (1, Some(usize::from(place))),
            ..=TOP_TWO => (2, None),
            _ => (3, None),
        }))
    }

    /// The league money in a schedule that is UEFA's, in a career that plays no Europe.
    fn european(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> i128 {
        if self.europe_rule().is_some() {
            return 0;
        }
        let books = self.books().expect("a career with a cost rule has books");
        let division = index.divisions.get(&season).and_then(|d| d.get(&club)).copied().unwrap_or(4);
        let equal = books.turn().and_then(|t| t.division(division)).map_or(0, |m| i128::from(m.central.pence()));
        books.schedule_at(club, day).map_or(0, |s| (i128::from(s.annual(BROADCAST).pence()) - equal).max(0))
    }

    fn tff_accounts(&self, club: u32, season: u16, index: &CashIndex) -> Result<(Accounts, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let opened = books.ledger().opened(club).ok_or_else(|| WorldError::Finance(format!("club {club} has no books")))?;
        let own: Vec<u16> = MATCHDAY.iter().chain(&COMMERCIAL).chain(&CUPS).chain(&[BROADCAST]).copied().collect();
        let first = season_of(noon(opened));
        // A season before the books, or the one they opened in.
        let stand_in = {
            let rates: i128 = books.schedule_at(club, opened).map_or(0, |r| own.iter().map(|&a| i128::from(r.annual(a).pence())).sum());
            let turn = books.turn().expect("a career with a cost rule has a turn");
            let prize = turn.placed.get(&club).filter(|&&place| place <= TOP).zip(turn.division(1))
                .map_or(0, |(&place, money)| money.place_money(usize::from(place), usize::from(TOP)));
            let nights = books.schedule_at(club, opened).map_or(0, |r| self.usual_year(club, r, noon(opened)).gate);
            rates - self.european(club, first, opened, index) + prize + nights
        };
        let mut gaps = Vec::new();
        let mut earned = [0; 3];
        for (back, earned) in (1..).zip(&mut earned) {
            let then = season - back;
            let (from, to) = (first_of_july(then), first_of_july(then + 1).pred_opt().expect("a date"));
            *earned = if opened <= from {
                let booked = booked(books, club, from, to);
                -own.iter().filter(|&&a| a != UEFA_MONEY).filter_map(|a| booked.get(a)).sum::<i128>() - self.european(club, then, on(then, 10, 1), index)
            } else {
                stand_in
            };
        }
        if opened > first_of_july(season - 3) {
            gaps.push(format!("the books open on {opened}: seasons not wholly on them count at the opening run-rates"));
        }
        gaps.push("the accounts are read on the day the limits are set, not 31 May, and the cost of goods sold is not split out".into());
        let owed: i128 = -(2000..3000).map(|a| books.ledger().balance(club, a)).sum::<i128>();
        let held: i128 = account_balances(books, club, &CURRENT_ASSETS).into_iter().sum();
        let net_debt = owed - held - books.ledger().balance(club, FACILITIES);
        Ok((Accounts { base: earned.iter().sum::<i128>() / 3, income: earned[0], net_debt }, gaps))
    }

    /// The part of a club's wage bill on `day` that goes to players who were 21 when the
    /// season started, and all of it.
    fn adult_share(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> (i128, i128) {
        let contracts = index.current_contracts(self, noon(day));
        contracts.get(&club).into_iter().flatten().fold((0, 0), |(adults, all), wage| {
            let weekly = i128::from(wage.weekly);
            (adults + if self.under_21(wage.person, season, day) { 0 } else { weekly }, all + weekly)
        })
    }

    /// Test what a club has spent this season against a limit set on `basis`.
    fn tff_test(&self, club: u32, season: u16, day: NaiveDate, basis: limit::Basis, standing: Standing, index: &CashIndex)
        -> Result<(Tested, Vec<String>), WorldError> {
        let books = self.books().expect("a career with a cost rule has books");
        let s = self.cost_season(club, season, day, index)?;
        let mut gaps = s.gaps.clone();
        let (adults, all) = self.adult_share(club, season, day, index);
        let part = |amount: i128| if all > 0 { amount.max(0) * adults / all } else { amount.max(0) };
        gaps.push("players under 21 on 1 July are left out as their share of today's wage bill, in amortisation too".into());
        if !self.has_packages() {
            gaps.push("the coaches' pay is not modelled: it counts as nothing".into());
        }
        // What this season's deals raise, less what they cost.
        let traded: i128 = books
            .obligations_of(club)
            .filter(|o| o.kind == Kind::TransferFee)
            .filter(|o| {
                let raised = &books.ledger().journal(o.raised).expect("an obligation's journal exists").request;
                raised.reason != Reason::Opening && (s.from..=day).contains(&raised.effective)
            })
            .map(|o| {
                let amount = i128::from(o.amount.pence()) - o.adjustments.iter().map(|m| i128::from(m.amount.pence())).sum::<i128>();
                if o.side == Side::Receivable { amount } else { -amount }
            })
            .sum();
        let inputs = limit::Inputs {
            assessed: day,
            standing,
            basis: Some(Known { value: basis, known_on: day }),
            capital: s.known(s.earned(&[3200]).max(0))?,
            uefa: s.known(self.european(club, season, day, index) + s.earned(&[UEFA_MONEY]) + s.europe.money)?,
            transfer_surplus: s.known(traded.max(0))?,
            player_wages: s.known(part(s.wages))?,
            coach_pay: s.known(s.coach)?,
            taxes: s.known(part(s.tax))?,
            agent_costs: s.known(s.spent(5200).max(0))?,
            amortisation: s.known(part(s.amortisation))?,
        };
        Ok((limit::test(&limit::rules(season), &inputs).map_err(rule)?, gaps))
    }

    /// Every club's basis for `season`, with its division: its own accounts, or the average
    /// of others' limits if it is new to its division.
    fn tff_bases(&self, season: u16, index: &CashIndex) -> Result<BTreeMap<u32, (limit::Basis, Vec<String>)>, WorldError> {
        let rules = limit::rules(season);
        let mut own: BTreeMap<u32, (u8, Accounts, Vec<String>)> = BTreeMap::new();
        for (&club, &division) in index.divisions.get(&season).into_iter().flatten().filter(|&(_, &d)| d <= 3) {
            let (accounts, gaps) = self.tff_accounts(club, season, index)?;
            own.insert(club, (division, accounts, gaps));
        }
        let mut averages: [Vec<Pence>; 3] = Default::default();
        let mut new = std::collections::BTreeSet::new();
        for (&club, (division, accounts, _)) in &own {
            let (is_new, counts) = newcomers(*division, self.last_finish(club, season, index)?);
            if is_new {
                new.insert(club);
            }
            let class = limit::class(to_pence(accounts.net_debt)?, to_pence(accounts.income)?);
            // An exempt club has no limit to average.
            if counts && let Some(rate) = rules.rate(class) {
                averages[usize::from(*division) - 1].push(to_pence(accounts.base.max(0) * i128::from(rate.value) / 10_000)?);
            }
        }
        let averages = averages.map(|limits| limit::newcomer(&limits));
        own.into_iter().map(|(club, (division, accounts, mut gaps))| {
            let (net_debt, operating_income) = (to_pence(accounts.net_debt)?, to_pence(accounts.income)?);
            let average = averages[usize::from(division) - 1].filter(|_| new.contains(&club));
            if average.is_none() && new.contains(&club) {
                gaps.push("too few clubs have a limit to average for one new to the division: it is set on its own accounts".into());
            }
            let basis = match average {
                Some(limit) => limit::Basis::Newcomer { limit, net_debt, operating_income },
                None => limit::Basis::Own { net_debt, operating_income, base: to_pence(accounts.base)? },
            };
            Ok((club, (basis, gaps)))
        }).collect()
    }

    /// The basis of the limit announced for a club, as it was filed.
    fn announced(&self, club: u32, season: u16) -> Option<limit::Basis> {
        let filing = self.books()?.filing(&Filing::key(club, season, Check::Monitor))?;
        let (net_debt, operating_income) = (filing.amount("net debt")?, filing.amount("net operating income")?);
        Some(match filing.amount("newcomers' limit") {
            Some(limit) => limit::Basis::Newcomer { limit, net_debt, operating_income },
            None => limit::Basis::Own { net_debt, operating_income, base: filing.amount("income base")? },
        })
    }

    /// Where a club stands today against its limit.
    pub(super) fn tff_view(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> Result<Option<CostView>, WorldError> {
        if Self::turkish_division(club, season, index).is_none() {
            return Ok(None);
        }
        let (basis, mut gaps) = match self.announced(club, season) {
            Some(basis) => (basis, Vec::new()),
            None => self.tff_bases(season, index)?.remove(&club).expect("a club in a covered division"),
        };
        let (tested, more) = self.tff_test(club, season, day, basis, Standing::Estimate, index)?;
        gaps.extend(more);
        Ok(Some(CostView { authority: Authority::Tff, working: tested.working, gaps }))
    }

    /// The TFF's business on `day`: the season's limits once its run-rates are in, and the
    /// test after the winter window.
    pub(super) fn regulate_turkey(&mut self, season: u16, day: NaiveDate, enforced: bool, index: &CashIndex) -> Result<(), WorldError> {
        let books = self.books().expect("a career that posts has books");
        let tests = day == on(season + 1, 2, 4);
        let Some(clubs) = index.divisions.get(&season) else { return Ok(()) };
        let mut clubs: Vec<u32> = clubs.iter().filter(|&(_, &d)| d <= 3).map(|(&club, _)| club).collect();
        clubs.sort_unstable();
        let Some(&first) = clubs.first() else { return Ok(()) };
        let announces = books.filing(&Filing::key(first, season, Check::Monitor)).is_none() && books.schedule_at(first, day).is_some();
        if announces {
            for (club, (basis, mut gaps)) in self.tff_bases(season, index)? {
                let (tested, more) = self.tff_test(club, season, day, basis, Standing::Estimate, index)?;
                gaps.extend(more);
                let filing = Filing::new(club, Authority::Tff, Check::Monitor, &tested.working, gaps);
                self.post(Command::File { filing: Box::new(filing) })?;
            }
        }
        if !tests {
            return Ok(());
        }
        let standing = if enforced { Standing::Filed } else { Standing::Estimate };
        for club in clubs {
            let basis = self.announced(club, season).ok_or_else(|| WorldError::Finance(format!("club {club} was given no limit")))?;
            let (tested, gaps) = self.tff_test(club, season, day, basis, standing, index)?;
            let filing = Filing::new(club, Authority::Tff, Check::Test, &tested.working, gaps);
            let key = filing.key.clone();
            let points = match filing.found {
                Found::Points { points, .. } if enforced => u32::try_from(points).expect("at most three"),
                _ => 0,
            };
            self.post(Command::File { filing: Box::new(filing) })?;
            if points > 0 {
                self.post(Command::Order {
                    order: Order {
                        key: format!("order/{club}/{season}/points"),
                        club,
                        authority: Authority::Tff,
                        season,
                        filing: key,
                        remedy: Remedy::Points { points },
                        notified: day,
                        dispute_by: day + Days::new(limit::rules(season).appeal_days.value),
                        immediate: false,
                        if_safe: false,
                    },
                })?;
            }
        }
        Ok(())
    }

    /// What a club may still commit to this season under its limit. `None` for an exempt one,
    /// and before the season's limits are set.
    pub(super) fn under_limit(&self, club: u32, season: u16, day: NaiveDate, index: &CashIndex) -> Result<Option<Allowance>, WorldError> {
        if !self.regulation_enforced() || Self::turkish_division(club, season, index).is_none() {
            return Ok(None);
        }
        let Some(basis) = self.announced(club, season) else { return Ok(None) };
        let (tested, _) = self.tff_test(club, season, day, basis, Standing::Estimate, index)?;
        let tax_percent = self.books().expect("checked").payroll_tax(club, day);
        Ok(tested.limit.map(|limit| Allowance {
            left: i128::from(limit.pence()) - i128::from(tested.used.pence()),
            terms: Terms::Adults { season, tax_percent },
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::rules::spending_limit::Class;
    use crate::world::approve::{Ask, Desk};
    use crate::world::regulate::tests::{clubs, d, play_until, spend};
    use crate::{TURKEY, Until, v2::career::MatchEngine};

    fn career(enforced: Option<bool>) -> World {
        let managed = crate::league_clubs(TURKEY).unwrap()[0].id;
        let mut world = World::new_league(TURKEY, 4, managed, MatchEngine::V2).unwrap();
        let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        world.enable_finance().unwrap();
        world.open_books(&crate::world::finance::synthetic_pack(TURKEY).unwrap()).unwrap();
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

    fn code(world: &World, club: u32) -> &str {
        &world.matchday().unwrap().clubs[&TeamId(u64::from(club))].code
    }

    /// The nine whose limits the TFF averaged for 2026/27, the three clubs it gave the
    /// average in the Süper Lig and the seven in the 1. Lig.
    #[test]
    fn the_clubs_new_to_a_division_are_the_published_ones() {
        let world = career(None);
        let index = CashIndex::new(&world);
        let of = |division: u8, pick: &dyn Fn((bool, bool)) -> bool| -> Vec<&str> {
            let all = clubs(&world, division).into_iter();
            let mut codes: Vec<&str> = all
                .filter(|&c| pick(newcomers(division, world.last_finish(c, 2026, &index).unwrap())))
                .map(|c| code(&world, c)).collect();
            codes.sort_unstable();
            codes
        };
        assert_eq!(of(1, &|(new, _)| new), ["AME", "COR", "ERZ"]);
        assert_eq!(of(1, &|(_, counts)| counts), ["ALN", "EYU", "GAZ", "GNC", "KAS", "KOC", "KON", "RIZ", "SAM"]);
        assert_eq!(of(2, &|(new, _)| new), ["ANT", "BPS", "BRS", "KGM", "KYS", "MDN", "MUG"]);
        assert_eq!(of(2, &|(_, counts)| counts).len(), 13);
        // Nobody is both, and everybody in the 1. and 2. Lig is one of the two.
        for division in 1..=3 {
            assert!(of(division, &|(new, counts)| new && counts).is_empty());
        }
        assert!(of(2, &|(new, counts)| !new && !counts).is_empty() && of(3, &|(new, _)| new).is_empty());
    }

    /// The opening accounts another way: what a club owes beyond its current assets and its
    /// grounds is what its registrations are carried at less its equity.
    #[test]
    fn the_opening_accounts_follow_from_the_balance_sheet_and_the_run_rates() {
        let world = career(None);
        let (index, books) = (CashIndex::new(&world), world.books().unwrap());
        let pack = crate::world::finance::synthetic_pack(TURKEY).unwrap();
        let bases = world.tff_bases(2026, &index).unwrap();
        assert_eq!(bases.len(), 18 + 20 + 35);
        let mut classes: BTreeMap<(u8, Class), usize> = BTreeMap::new();
        for opening in pack.clubs.iter().filter(|c| bases.contains_key(&c.club)) {
            let club = opening.club;
            let (accounts, _) = world.tff_accounts(club, 2026, &index).unwrap();
            let registered: i128 = account_balances(books, club, &[1200, 1210]).iter().sum();
            assert_eq!(accounts.net_debt, registered - i128::from(opening.totals.equity.pence()), "club {club}");
            // Every season before the books stands at the opening's rates: gate, sponsors and
            // the domestic pot, with a prize for the first six.
            let place = pack.turn.placed.get(&club).copied().unwrap_or(99);
            let rate = |accounts: &[u16]| -> i128 {
                opening.run_rates.iter().filter(|f| accounts.contains(&f.account)).map(|f| i128::from(f.amount.pence())).sum()
            };
            let division = index.divisions[&2026][&club];
            let money = pack.turn.division(division).unwrap();
            let prize = if place <= 6 { money.local.as_ref().unwrap().prizes[usize::from(place) - 1].pence() } else { 0 };
            let expected = rate(&MATCHDAY) + rate(&COMMERCIAL) + i128::from(money.central.pence()) + i128::from(prize);
            assert_eq!((accounts.base, accounts.income), (expected, expected), "club {club}");
            let class = limit::class(to_pence(accounts.net_debt).unwrap(), to_pence(accounts.income).unwrap());
            *classes.entry((division, class)).or_default() += 1;
        }
        // Every club that filed for 2026/27 was given a limit, so none may open exempt.
        assert!(classes.keys().all(|&(_, class)| class != Class::A), "{classes:?}");
        // The newcomers' limit is their division's trimmed average, sorted out by hand.
        for (division, new) in [(1, "ERZ"), (2, "ANT")] {
            let mut limits: Vec<i128> = Vec::new();
            let mut given = None;
            for club in clubs(&world, division) {
                let (_, counts) = newcomers(division, world.last_finish(club, 2026, &index).unwrap());
                let tested = world.tff_test(club, 2026, world.today(), bases[&club].0, Standing::Estimate, &index).unwrap().0;
                if counts && let Some(limit) = tested.limit {
                    limits.push(i128::from(limit.pence()));
                }
                if code(&world, club) == new {
                    let limit::Basis::Newcomer { limit, .. } = bases[&club].0 else { panic!("{new} is new") };
                    given = Some(i128::from(limit.pence()));
                }
            }
            if division == 2 {
                // Nobody there has money from Europe, so each limit is its base's share.
                limits.sort_unstable();
                let inner = &limits[1..limits.len() - 1];
                let off = given.unwrap() * inner.len() as i128 - inner.iter().sum::<i128>();
                assert!(2 * off.abs() <= inner.len() as i128, "{off}");
            }
        }
        // The TFF gave the three clubs new to the Süper Lig 893,261,956 lira; the pack's
        // figures, from accounts two years older, come within an eighth of it.
        let new = clubs(&world, 1).into_iter().find(|&c| code(&world, c) == "ERZ").unwrap();
        let limit::Basis::Newcomer { limit, .. } = bases[&new].0 else { panic!("it is new") };
        let lira = limit.pence() as f64 / 100.0 / 0.86 * 53.4042;
        assert!((lira / 893_261_956.0 - 1.0).abs() < 0.125, "{lira}");
    }

    /// A club brought by agents' fees to a penny over 115% of its limit loses a point, from
    /// the day after its week to appeal; at 115% it does not. Watching makes no order.
    #[test]
    fn spending_past_fifteen_per_cent_costs_a_point() {
        let test_day = d(2027, 2, 4);
        for (enforced, extra) in [(true, 1), (true, 0), (false, 1)] {
            let mut world = career(Some(enforced));
            let opening = world.today();
            regulate(&mut world, opening);
            assert_eq!(world.books().unwrap().filings().len(), 73);
            // Each announcement gives back the basis it was made on.
            for (club, (basis, _)) in world.tff_bases(2026, &CashIndex::new(&world)).unwrap() {
                assert_eq!(world.announced(club, 2026), Some(basis), "club {club}");
            }
            // Its season to 4 February as its contracts stand, and what that leaves of 115%.
            let club = clubs(&world, 1).into_iter().find(|&c| code(&world, c) == "GNC").unwrap();
            let index = CashIndex::new(&world);
            let (now, _) = world.tff_test(club, 2026, test_day, world.announced(club, 2026).unwrap(), Standing::Filed, &index).unwrap();
            let most = now.limit.unwrap().pence() * 115 / 100;
            spend(&mut world, club, most - now.used.pence() + extra);
            regulate(&mut world, test_day);
            let books = world.books().unwrap();
            assert_eq!(books.filings().len(), 2 * 73);
            let filing = books.filing(&Filing::key(club, 2026, Check::Test)).unwrap();
            assert_eq!(filing.amount("spending").unwrap().pence(), most + extra);
            assert_eq!(matches!(filing.found, Found::Points { points: 1, .. }), extra == 1, "{:?}", filing.found);
            let order = books.case(&format!("order/{club}/2026/points"));
            assert_eq!(order.map(|c| c.order.remedy), (enforced && extra == 1).then_some(Remedy::Points { points: 1 }));
            if order.is_some() {
                assert_eq!((books.points_off(club, 2026, d(2027, 2, 11)), books.points_off(club, 2026, d(2027, 2, 12))), (0, 1));
            }
            // Every order is a filing's own points, and no filing with points is let off.
            for filing in books.filings().iter().filter(|f| f.check == Check::Test) {
                let points = if let Found::Points { points, .. } = filing.found { points as u32 } else { 0 };
                let order = books.case(&format!("order/{}/2026/points", filing.club)).map(|c| c.order.remedy);
                assert_eq!(order, (enforced && points > 0).then_some(Remedy::Points { points }));
            }
        }
    }

    /// At the desk a wage that would take the club over its limit is refused, to a new
    /// player or to one of its own; one a penny inside is not, and nor is any wage to a
    /// player who was under 21 in July.
    #[test]
    fn a_contract_over_the_limit_is_not_registered() {
        let mut world = career(Some(true));
        let opening = world.today();
        regulate(&mut world, opening);
        let club = clubs(&world, 1).into_iter().find(|&c| code(&world, c) == "GNC").unwrap();
        let team = TeamId(u64::from(club));
        let left = |world: &World| world.under_limit(club, 2026, world.today(), &CashIndex::new(world)).unwrap().unwrap().left;
        let mine: Vec<PersonId> = world.matchday().unwrap().players.values().filter(|p| p.team == team).map(|p| p.id).collect();
        let pick = |young: bool| *mine.iter().find(|&&p| world.under_21(p, 2026, opening) == young).unwrap();
        let (man, boy) = (pick(false), pick(true));
        // What £1,000 a week costs to June with 2% on top, and room for just that.
        let until = noon(d(2028, 6, 30));
        let cost = World::season_cost(100_000, opening, d(2028, 6, 30), 2);
        let weeks = i128::from((d(2027, 7, 1) - opening).num_days());
        assert!((cost - 100_000 * weeks / 7 * 102 / 100).abs() < 100_000, "{cost}");
        let room = left(&world);
        spend(&mut world, club, i64::try_from(room - cost).unwrap());
        assert_eq!(left(&world), cost);
        let refused = |world: &World, person, was, weekly| {
            let ask = Ask { team, person, was, weekly, until };
            let answer = Desk::open(world, noon(opening)).unwrap().test(world, &ask).unwrap();
            if let Err(Because::League { short_by }) = answer { Some(short_by) } else { None }
        };
        assert_eq!((refused(&world, man, 0, 1_000), refused(&world, man, 500, 1_500)), (None, None));
        let penny = |weekly: i128| World::season_cost(weekly * 100, opening, d(2028, 6, 30), 2) - cost;
        assert_eq!(refused(&world, man, 0, 1_001).map(|p| i128::from(p.pence())), Some(penny(1_001)));
        assert_eq!(refused(&world, man, 500, 1_501).map(|p| i128::from(p.pence())), Some(penny(1_001)));
        assert_eq!((refused(&world, boy, 0, 50_000), refused(&world, boy, 500, 50_000)), (None, None));
    }

    /// Three seasons, stepped and skipped, with a club overspending in each: every limit,
    /// test and order the same, and each order its filing's band.
    #[test]
    #[ignore = "three seasons twice; run in release"]
    fn three_turkish_seasons_file_and_order_the_same_stepped_and_skipped() {
        let run = |until: Until| {
            let mut world = career(Some(true));
            let club = clubs(&world, 1)[6];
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
        assert_eq!(books.cases(), skipped.books().unwrap().cases());
        let index = CashIndex::new(&world);
        for season in 2026..2029u16 {
            let members = index.divisions[&season].values().filter(|&&d| d <= 3).count();
            let of = |check: Check| filings(&world).iter().filter(|f| f.season == season && f.check == check).cloned().collect::<Vec<_>>();
            assert_eq!((of(Check::Monitor).len(), of(Check::Test).len()), (members, members));
            // As many are new to a division as left it, but for the fourth.
            let new = of(Check::Monitor).iter().filter(|f| f.amount("newcomers' limit").is_some()).count();
            let points: Vec<u64> = of(Check::Test).iter().filter_map(|f| if let Found::Points { points, .. } = f.found { Some(points) } else { None }).collect();
            let exempt = of(Check::Monitor).iter().filter(|f| f.limit("limit").is_none()).count();
            eprintln!("{season}: {new} on the newcomers' limit, {exempt} exempt, points {points:?}, {} over", of(Check::Test).iter().filter(|f| f.found != Found::Within).count());
            assert!(new >= 10, "{season}");
        }
        assert!(books.cases().iter().any(|c| c.order.club == club), "the overspender was never held to it");
        for case in books.cases() {
            let filing = books.filing(&case.order.filing).unwrap();
            let (used, limit) = (i128::from(filing.amount("spending").unwrap().pence()), i128::from(filing.amount("limit").unwrap().pence()));
            let Remedy::Points { points } = case.order.remedy else { panic!("only points are ordered") };
            // One point past 115% of the limit, two past 120, three past 125.
            let expected = [115, 120, 125].iter().filter(|&&percent| 100 * used > percent * limit).count();
            assert_eq!(points as usize, expected, "{}", filing.key);
        }
        for (club, _) in books.ledger().clubs() {
            assert!(books.reconcile(club).is_empty(), "club {club}");
        }
        world.check().unwrap();
    }
}
