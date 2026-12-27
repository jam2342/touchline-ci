use super::*;
use crate::finance::ledger::{Currency, Line, Request};
use crate::finance::regulator::Found;
use crate::world::approve::{Ask, Desk};
use crate::{ENGLAND, PersonId, Until, WorkerCount, v2::career::MatchEngine};

pub(super) fn d(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// `rules`: nothing, filings only, or filings and orders.
pub(super) fn career(managed: u64, rules: Option<bool>) -> World {
    let mut world = World::new_league(ENGLAND, 4, TeamId(managed), MatchEngine::V2).unwrap();
    let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
    systems.enable(&mut world).unwrap();
    world.enable_finance().unwrap();
    world.open_books(&crate::world::finance::england_synthetic()).unwrap();
    if rules == Some(true) {
        world.enable_spending().unwrap();
    }
    if let Some(enforced) = rules {
        world.enable_regulation(enforced).unwrap();
    }
    world
}

/// The same in another country, under its synthetic pack.
pub(super) fn abroad(country: &str, rules: Option<bool>) -> World {
    let managed = crate::league_clubs(country).unwrap()[0].id;
    let mut world = World::new_league(country, 4, managed, MatchEngine::V2).unwrap();
    let systems = crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) };
    systems.enable(&mut world).unwrap();
    world.enable_finance().unwrap();
    world.open_books(&crate::world::finance::synthetic_pack(country).unwrap()).unwrap();
    if rules == Some(true) {
        world.enable_spending().unwrap();
    }
    if let Some(enforced) = rules {
        world.enable_regulation(enforced).unwrap();
    }
    world
}

/// Three enforced seasons with a market in a country whose rules make no orders, stepped
/// and skipped: `filings` a season, no case and no bill, and a side at every club.
pub(super) fn three_enforced_seasons(country: &str, filings: usize) -> World {
    let last = d(2029, 7, 1);
    let run = |until: Until| {
        let mut world = abroad(country, Some(true));
        world.enable_market().unwrap();
        for year in 2026..2029 {
            play_until(&mut world, noon(d(year + 1, 7, 9)), until);
            let state = world.matchday().unwrap();
            for &team in state.clubs.keys() {
                let squad = state.players.values().filter(|p| p.team == team).count();
                assert!(squad >= 16, "{team:?} has {squad} at {}", world.now());
            }
        }
        world
    };
    let (world, skipped) = (run(Until::NextStop), run(Until::FullTime));
    let of = |world: &World| world.books().unwrap().filings().iter().filter(|f| f.assessed < last).cloned().collect::<Vec<_>>();
    assert_eq!(of(&world), of(&skipped));
    assert_eq!(of(&world).len(), 3 * filings);
    let books = world.books().unwrap();
    assert!(books.cases().is_empty());
    let mut found = BTreeMap::new();
    for filing in of(&world) {
        let kind = match filing.found { Found::Within => "within", Found::Over { .. } => "over", Found::Referred { .. } => "referred", _ => "other" };
        *found.entry((filing.season, filing.check.label(), kind)).or_insert(0) += 1;
    }
    println!("{country}: {found:?}");
    let june = Period { year: 2029, month: 6 };
    for (club, _) in books.ledger().clubs() {
        assert!(books.reconcile(club).is_empty(), "club {club}");
        let closes = |world: &World| world.books().unwrap().ledger().closes(club).iter().filter(|c| c.period <= june).cloned().collect::<Vec<_>>();
        assert_eq!(closes(&world), closes(&skipped), "club {club}");
    }
    world
}

pub(super) fn play_until(world: &mut World, end: SimInstant, until: Until) {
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

/// Clubs of a division, in order.
pub(super) fn clubs(world: &World, division: u8) -> Vec<u32> {
    let index = CashIndex::new(world);
    let mut clubs: Vec<u32> = index.divisions[&2026].iter().filter(|&(_, &d)| d == division).map(|(&c, _)| c).collect();
    clubs.sort_unstable();
    clubs
}

/// Settle every bill on the books today, so that nobody pays late when a test jumps to a
/// later day.
pub(super) fn pay_everybody(world: &mut World) {
    let day = world.today();
    let bills: Vec<(String, Pence)> = world.books().unwrap().obligations().iter()
        .filter(|o| o.side == Side::Payable && o.outstanding().is_positive())
        .map(|o| (o.key.clone(), o.outstanding()))
        .collect();
    for (key, amount) in bills {
        world.post(Command::Settle { key: format!("{key}/settle"), obligation: key, amount, date: day }).unwrap();
    }
}

/// Spend `amount` on agents today, straight from cash.
pub(super) fn spend(world: &mut World, club: u32, amount: i64) {
    let day = world.today();
    world
        .post(Command::Post {
            request: Request {
                key: format!("test/agents/{club}/{day}"),
                club,
                currency: Currency::Gbp,
                effective: day,
                reason: Reason::Payment,
                memo: "test".into(),
                lines: vec![Line::debit(5200, Pence::new(amount)), Line::credit(1000, Pence::new(amount))],
                reverses: None,
            },
        })
        .unwrap();
}

/// The leagues' business on `day`, on the books as they stand.
fn regulate(world: &mut World, day: NaiveDate) {
    let index = CashIndex::new(world);
    world.regulate(day, &index).unwrap();
}

fn off(world: &World, club: u32, day: NaiveDate) -> i32 {
    let mut table = world.division_table(1).unwrap();
    world.adjust_table(&mut table, 2026, noon(day));
    table.iter().find(|r| r.team.0 as u32 == club).unwrap().adjustment
}

#[test]
fn the_rules_need_a_new_career_with_books_and_approving_boards_to_enforce() {
    let mut world = World::new_league(ENGLAND, 4, TeamId(102), MatchEngine::V2).unwrap();
    assert!(world.enable_regulation(false).is_err());
    assert!(world.cost_view(102).is_err());
    let mut world = career(102, None);
    assert!(world.enable_regulation(true).unwrap_err().to_string().contains("--budgets enforce"));
    world.enable_regulation(false).unwrap();
    assert_eq!(world.regulation_rule().map(|(_, model, enforced)| (model, enforced)), Some((2, false)));
}

/// The opening figures against the contracts and the pack, worked out another way.
#[test]
fn a_seasons_inputs_are_the_contracts_and_the_run_rates() {
    let world = career(102, None);
    let today = world.today();
    let books = world.books().unwrap();
    let contracts = CashIndex::new(&world).current_contracts(&world, noon(today));
    for division in [1, 2] {
        for club in clubs(&world, division) {
            let view = world.cost_view(club).unwrap().unwrap();
            let year: i64 = contracts[&club].iter().map(|c| i64::from(c.weekly) * 100 * 52).sum();
            let line = |name: &str| view.working.line(name).unwrap().pence();
            let rate = |a: u16| books.schedule_at(club, today).unwrap().annual(a).pence();
            // Twelve months of rounding, for each stretch, at most.
            let near = |a: i64, b: i64| assert!((a - b).abs() < 3_000, "club {club}: {a} against {b}");
            let own: i64 = [4200, 4210, 4220, 4300, 4310, 4320, 4330, 4340].into_iter().map(rate).sum();
            let turn = books.turn().unwrap();
            let merit = turn.division(division).unwrap().merit.pence();
            if division == 1 {
                near(line("player wages"), year);
                near(line("benefits"), year * 14 / 100);
                assert_eq!(line("club revenue"), own);
                // Nobody has played, so merit falls in the table's opening order.
                let shares = (line("league estimates") - rate(4100) - rate(4120)) / merit;
                assert!((1..=20).contains(&shares), "club {club} has {shares} shares");
                let assets = account_balances(books, club, &[1200]);
                near(line("amortisation"), (assets[0] / 4) as i64);
            } else {
                near(line("player costs"), year * 114 / 100);
                assert_eq!(line("turnover"), own + rate(4100) + rate(4120));
                assert_eq!(line("equity counted"), 0);
            }
            assert!(matches!(view.working.outcome, crate::finance::rules::Outcome::Estimate(_)));
        }
    }
    // A pool club has no rule here.
    let pool = world.matchday().unwrap().clubs.keys().map(|t| t.0 as u32)
        .find(|c| !clubs(&world, 1).contains(c) && !clubs(&world, 2).contains(c)).unwrap();
    assert!(world.cost_view(pool).unwrap().is_none());
}

/// A breach is notified, waits out its week, comes off that season's table once and only
/// for that club; an observing career files the same finding and does nothing about it.
#[test]
fn a_breach_costs_points_only_where_the_rules_are_enforced() {
    for enforced in [false, true] {
        let mut world = career(102, Some(enforced));
        pay_everybody(&mut world);
        let club = clubs(&world, 1)[3];
        spend(&mut world, club, 60_000_000_000);
        let day = d(2027, 3, 1);
        regulate(&mut world, day);
        let books = world.books().unwrap();
        assert_eq!(books.filings().len(), 20);
        let filing = books.filing(&Filing::key(club, 2026, Check::Test)).unwrap();
        let &Found::Points { over, points } = &filing.found else { panic!("{:?}", filing.found) };
        // F.4: six and the £6.5m bands begun.
        assert_eq!(points, 6 + (over.pence() as u64).div_ceil(650_000_000));
        assert_eq!(books.cases().len(), usize::from(enforced));
        let points = if enforced { -(points as i32) } else { 0 };
        assert_eq!(off(&world, club, d(2027, 3, 8)), 0);
        assert_eq!(off(&world, club, d(2027, 3, 9)), points);
        assert_eq!(off(&world, 102, d(2027, 3, 9)), 0);
        // Run again, the day files and orders nothing new.
        let log = world.books().unwrap().log().len();
        regulate(&mut world, day);
        assert_eq!(world.books().unwrap().log().len(), log);
        assert_eq!(off(&world, club, d(2027, 5, 9)), points);
    }
}

/// The manager's challenge stays his order for four weeks; it is decided on the figures he
/// filed, so what he sells or spends afterwards changes nothing.
#[test]
fn a_challenge_stays_the_order_and_only_the_leagues_estimate_can_change_it() {
    let mut world = career(102, Some(true));
    pay_everybody(&mut world);
    spend(&mut world, 102, 60_000_000_000);
    regulate(&mut world, d(2027, 3, 1));
    let key = "order/102/2026/points".to_string();
    let filed = world.books().unwrap().case(&key).unwrap().order.remedy;
    // He is told once, on the day.
    let told = |from: NaiveDate, to: NaiveDate| world.cost_events(noon(from), noon(to)).into_iter().map(|e| e.kind).collect::<Vec<_>>();
    assert_eq!(told(d(2027, 2, 27), d(2027, 3, 2)), vec![DomainEventKind::CostOrder { club: TeamId(102), decided: false }]);
    assert!(told(d(2027, 2, 27), d(2027, 3, 1)).is_empty() && told(d(2027, 3, 2), d(2027, 3, 9)).is_empty());
    // Nobody else can challenge it, nor decide it, nor file.
    let other = clubs(&world, 1).into_iter().find(|&c| c != 102).unwrap();
    assert!(world.finance(&Command::Challenge { order: format!("order/{other}/2026/points"), date: world.today() }).is_err());
    assert!(world.finance(&Command::Decide { order: key.clone(), date: world.today(), decision: Decision::Overturned }).is_err());
    // His clock is still in September here, so the challenge goes to the books directly.
    assert!(world.check_challenge(&key, d(2027, 3, 4)).is_err());
    assert!(world.check_challenge(&key, world.today()).is_ok());
    world.post(Command::Challenge { order: key.clone(), date: d(2027, 3, 4) }).unwrap();
    assert_eq!(off(&world, 102, d(2027, 3, 20)), 0);
    regulate(&mut world, d(2027, 3, 31));
    assert!(world.books().unwrap().case(&key).unwrap().decisions.is_empty());
    let (cash, disposals) = (Line::debit(1000, Pence::new(90_000_000_000)), Line::credit(4400, Pence::new(90_000_000_000)));
    world
        .post(Command::Post {
            request: Request {
                key: "test/sale".into(),
                club: 102,
                currency: Currency::Gbp,
                effective: world.today(),
                reason: Reason::Receipt,
                memo: "test".into(),
                lines: vec![cash, disposals],
                reverses: None,
            },
        })
        .unwrap();
    regulate(&mut world, d(2027, 4, 1));
    let case = world.books().unwrap().case(&key).unwrap();
    // The table has not moved, so neither has the league's estimate.
    assert_eq!(case.decisions, vec![(d(2027, 4, 1), Decision::Upheld)]);
    let Remedy::Points { points } = filed else { panic!("{filed:?}") };
    assert_eq!(off(&world, 102, d(2027, 4, 1)), 0);
    assert_eq!(off(&world, 102, d(2027, 4, 2)), -(points as i32));
}

/// From January a Championship club past its allowance registers nobody new, whatever its
/// board would pay, and can still renew. In December, and in an observing career, it can.
#[test]
fn a_championship_deficit_refuses_new_players_from_january() {
    let ask = |club: u32, was: u32| Ask {
        team: TeamId(u64::from(club)),
        person: PersonId(1),
        was,
        weekly: was + 1,
        until: noon(d(2028, 6, 30)),
    };
    let test = |world: &World, club: u32, day: NaiveDate, was: u32| {
        let mut desk = Desk::open(world, noon(day)).unwrap();
        desk.test(world, &ask(club, was)).unwrap()
    };
    let league = |answer: &Result<_, Because>| matches!(answer, Err(Because::League { .. }));
    let mut world = career(102, Some(true));
    pay_everybody(&mut world);
    let club = clubs(&world, 2)[0];
    assert!(world.registration_room(club, d(2027, 1, 4), &CashIndex::new(&world)).unwrap().unwrap().left > 0);
    spend(&mut world, club, 60_000_000_000);
    assert!(!league(&test(&world, club, d(2026, 12, 28), 0)));
    assert!(league(&test(&world, club, d(2027, 1, 4), 0)));
    assert!(!league(&test(&world, club, d(2027, 1, 4), 500)));
    // The Premier League has no such control.
    let top = clubs(&world, 1)[3];
    spend(&mut world, top, 60_000_000_000);
    assert!(!league(&test(&world, top, d(2027, 1, 4), 0)));
    let mut watched = career(102, Some(false));
    spend(&mut watched, club, 60_000_000_000);
    assert!(watched.registration_room(club, d(2027, 1, 4), &CashIndex::new(&watched)).unwrap().is_none());
}

/// 2027/28 is the first season with a levy: notified on the accounts, owed after a week.
#[test]
fn the_levy_is_filed_with_the_accounts_and_billed_once() {
    let rules = pl::carried(2027);
    let filing = |amount: i64, season: u16| {
        let mut filing = Filing {
            key: Filing::key(102, season, Check::Accounts),
            club: 102,
            authority: Authority::PremierLeague,
            season,
            check: Check::Accounts,
            assessed: d(i32::from(season) + 1, 6, 30),
            source: String::new(),
            entries: Vec::new(),
            limits: Vec::new(),
            ratio: Some(9_500),
            found: Found::Within,
            reason: String::new(),
            gaps: Vec::new(),
        };
        filing.entries.push(Entry { name: "levy".into(), amount: Pence::new(amount), clause: "E".into(), counted: false });
        filing
    };
    assert!(World::order_on(&filing(0, 2027), &rules).unwrap().is_none());
    let order = World::order_on(&filing(1_000_000, 2027), &rules).unwrap().unwrap();
    assert_eq!(order.remedy, Remedy::Money { amount: Pence::new(1_000_000) });
    assert_eq!((order.notified, order.dispute_by), (d(2028, 6, 30), d(2028, 7, 7)));
}

/// Observing files what it sees and changes nothing else, however far each advance goes.
#[test]
fn observation_files_the_same_tests_and_changes_nothing() {
    let end = noon(d(2026, 10, 3));
    let mut world = career(102, Some(false));
    play_until(&mut world, end, Until::NextStop);
    let mut skipped = career(102, Some(false));
    play_until(&mut skipped, end, Until::FullTime);
    let filings = |world: &World| world.books().unwrap().filings().to_vec();
    assert_eq!(filings(&world).len(), 20);
    assert_eq!(filings(&world), filings(&skipped));
    assert!(filings(&world).iter().all(|f| f.check == Check::Monitor && f.assessed == d(2026, 10, 1)));
    let mut plain = career(102, None);
    play_until(&mut plain, end, Until::NextStop);
    assert_eq!(world.results, plain.results);
    assert_eq!(world.matchday().unwrap().contracts, plain.matchday().unwrap().contracts);
    assert_eq!(world.books().unwrap().ledger().journals(), plain.books().unwrap().ledger().journals());
}

/// Three enforced seasons, stepped and skipped: the same filings, orders and money, sides
/// for every club, a bill for every levy, and no order without a formula behind it.
#[test]
#[ignore = "three seasons twice; run in release"]
fn three_regulated_seasons_skip_exactly_and_keep_every_side() {
    let end = noon(d(2029, 7, 9));
    let mut world = career(102, Some(true));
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
    let mut skipped = career(102, Some(true));
    play_until(&mut skipped, end, Until::FullTime);
    let last = d(2029, 7, 8);
    let filings = |world: &World| world.books().unwrap().filings().iter().filter(|f| f.assessed <= last).cloned().collect::<Vec<_>>();
    assert_eq!(filings(&world), filings(&skipped));
    // Late payment and administration are `insolvency`'s own.
    let costs = |f: &&Filing| !matches!(f.check, Check::Late | Check::Administration);
    // Three checks a season for 20 clubs, two for 24; the tests of a club's money: two of
    // the three who came up in 2026, then three of everybody a season; and the football
    // regulator's plans of 2028 and 2029.
    assert_eq!(filings(&world).iter().filter(costs).count(), 3 * (20 * 3 + 24 * 2) + 3 * 2 + 2 * 20 * 3 + 2 * 44);
    assert_eq!(world.books().unwrap().cases(), skipped.books().unwrap().cases());
    let books = world.books().unwrap();
    for case in books.cases() {
        let filing = books.filing(&case.order.filing).unwrap();
        if !costs(&filing) {
            continue;
        }
        let by = if filing.check == Check::Plan { Authority::Ifr } else { Authority::PremierLeague };
        assert_eq!(filing.authority, by);
        if let Remedy::Money { amount } = case.order.remedy {
            assert!(case.order.season >= 2027);
            let bills: Vec<_> = books.obligations_of(case.order.club).filter(|o| o.key.starts_with(&case.order.key)).collect();
            assert_eq!(bills.len(), 1);
            assert_eq!(bills[0].amount, amount);
        }
    }
    // An order for money for every levy filed and no other. Whether anyone owes one is up to
    // the clubs; `the_levy_is_filed_with_the_accounts_and_billed_once` bills one for certain.
    let mut owed: Vec<_> = books.filings().iter()
        .filter(|f| f.amount("levy").is_some_and(|amount| amount.is_positive())).map(|f| f.key.clone()).collect();
    let mut ordered: Vec<_> = books.cases().iter()
        .filter(|c| matches!(c.order.remedy, Remedy::Money { .. })).map(|c| c.order.filing.clone())
        // A fine for paying late is no levy.
        .filter(|key| costs(&books.filing(key).unwrap())).collect();
    ordered.sort();
    owed.sort();
    assert_eq!(ordered, owed);
    for (club, _) in books.ledger().clubs() {
        assert!(books.reconcile(club).is_empty(), "club {club}");
    }
    world.check().unwrap();
}
