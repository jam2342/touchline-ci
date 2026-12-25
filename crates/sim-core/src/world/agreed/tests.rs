use chrono::Weekday;

use super::super::market::tests::{career_in, check_deals, london, play_until};
use super::*;
use crate::world::forecast::Scenario;
use crate::{ENGLAND, GERMANY, SPAIN, TURKEY, Until};

const ATLETICO: TeamId = TeamId(202);

/// Everything the agreements promise so far: each was signed on a day the country's rules
/// allow with a man whose contract was ending that June, one a Monday at every club but the
/// manager's; and each man who stayed to see his out was at his new club on 1 July, on those
/// terms and for no fee. Returns how many there are to clubs here and abroad.
fn check_agreed(world: &World) -> (usize, usize) {
    let (state, books) = (world.matchday().unwrap(), world.books().unwrap());
    let noon = |day: NaiveDate| crate::calendar::instant(day.and_hms_opt(12, 0, 0).unwrap());
    let (mut here, mut away) = (0, 0);
    let mut days = BTreeSet::new();
    for a in books.agreements() {
        let (person, from, to) = (PersonId(a.person), TeamId(u64::from(a.from)), TeamId(u64::from(a.to)));
        assert_eq!((a.starts.month(), a.starts.day(), a.starts.year()), (7, 1, a.date.year()));
        assert!(a.date.month() <= 6);
        let (before, eve) = (noon(a.date), noon(a.starts.pred_opt().unwrap()));
        assert_eq!((state.team_at(person, before), state.team_at(person, eve)), (from, from), "he sees his contract out");
        let old = world.contract_at(person, before).unwrap();
        assert_eq!((old.team, old.expires.to_london().date()), (from, a.starts));
        if a.to == ABROAD.0 as u32 {
            away += 1;
            assert!(books.deal(&format!("transfer/{}/{}", a.person, a.starts)).is_none());
            if a.starts <= world.today() {
                assert_eq!(state.team_at(person, noon(a.starts)), TeamId::NONE);
            }
            continue;
        }
        here += 1;
        assert!(world.country().signs_ahead(a.date.year()).is_some_and(|first| a.date >= first));
        assert!(to == state.managed || a.date.weekday() == Weekday::Mon && days.insert((a.date, to)));
        if a.starts > world.today() || world.retired(person, noon(a.starts)) {
            continue;
        }
        let deal = books.deal(&format!("transfer/{}/{}", a.person, a.starts)).unwrap();
        assert!(deal.is_free() && deal.fee().unwrap() == Pence::ZERO);
        assert_eq!((deal.seller, deal.buyer), (a.from, a.to));
        assert_eq!(books.asset(&deal.key).unwrap().cost, a.agent, "he costs what his agent does");
        assert_eq!(state.team_at(person, noon(a.starts)), to);
        // His new club may have gone up or down that day, which moves his wage at once
        // (`apply_division_clauses`), so this is the contract as it was signed.
        let contract = state.contracts.iter().find(|c| c.person == person && c.signed.to_london().date() == a.starts).unwrap();
        assert_eq!((contract.team, contract.weekly, contract::last_day(contract.expires).to_london().date()), (to, a.weekly, a.until));
    }
    (here, away)
}

fn summer(pack: &str) -> (usize, usize) {
    let team = crate::league_clubs(pack).unwrap()[1].id;
    let end = london(2027, 7, 6);
    let worlds = [Until::NextStop, Until::SeasonEnd].map(|until| {
        let mut world = career_in(pack, 1, team);
        play_until(&mut world, end, until);
        world.check().unwrap();
        world
    });
    let signed = |world: &World| world.books().unwrap().agreements().copied().collect::<Vec<_>>();
    assert_eq!(signed(&worlds[0]), signed(&worlds[1]));
    check_deals(&worlds[0]);
    check_agreed(&worlds[0])
}

/// Agreements are kept to the letter, stepped or skipped. How many there are is the market's
/// fit and is judged by `diag_world_health`; the counts here only say there was something to
/// compare.
#[test]
#[ignore = "a season twice; run in release"]
fn english_agreements_are_the_same_stepped_and_skipped() {
    let (here, away) = summer(ENGLAND);
    assert!(here >= 20 && away > 0, "{here} and {away}");
}

#[test]
#[ignore = "a season twice; run in release"]
fn spanish_agreements_are_the_same_stepped_and_skipped() {
    let (here, away) = summer(SPAIN);
    assert!(here >= 20 && away > 0, "{here} and {away}");
}

#[test]
#[ignore = "a season twice; run in release"]
fn german_agreements_are_the_same_stepped_and_skipped() {
    let (here, away) = summer(GERMANY);
    assert!(here >= 20 && away > 0, "{here} and {away}");
}

/// In Turkey it takes a club's leave to talk to its player, so only clubs abroad sign
/// anyone ahead.
#[test]
#[ignore = "a season twice; run in release"]
fn only_clubs_abroad_sign_ahead_in_turkey() {
    let (here, away) = summer(TURKEY);
    assert!(here == 0 && away > 0, "{here} and {away}");
}

/// An English club pays compensation for a man under 24 on 30 June whose club wants to keep
/// him, so nobody signs one ahead. From 24 May to 1 July is 38 days, 0.104 of a year.
#[test]
fn a_young_man_who_was_offered_terms_is_not_free_in_england() {
    for (pack, team, bars) in [(ENGLAND, TeamId(102), true), (SPAIN, ATLETICO, false)] {
        let world = career_in(pack, 1, team);
        let (at, turn) = (london(2027, 5, 24), contract::expiry(world.now(), 1));
        let start = SimInstant::from_seconds(world.now().seconds() + 1);
        let lots = world.ending(start, turn, &world.history());
        assert!(lots.values().all(|lot| lot.contract.expires == turn && lot.free.is_some()));
        let mut lot = lots.into_values().next().unwrap();
        for (age, done, free) in [(23.88, false, !bars), (23.90, false, true), (23.88, true, true), (30.0, false, true)] {
            (lot.age, lot.free) = (age, Some(Free { starts: Some(turn), done }));
            assert_eq!(world.may_sign_ahead(&lot, turn, at), free, "{pack}, {age}");
        }
    }
}

/// The men who go on 1 July pay for those who come: a board counts a new man's wage only for
/// what it has over theirs, and a desk that has just said yes reads as one opened after it.
#[test]
fn a_july_signing_is_paid_for_by_the_men_who_go() {
    let mut world = career_in(SPAIN, 1, ATLETICO);
    let day = london(2027, 1, 2);
    play_until(&mut world, day, Until::Instant(day));
    let (at, turn) = (world.now(), contract::expiry(world.now(), 1));
    // The managed club has renewed nobody, so everyone whose contract ends goes.
    let state = world.matchday().unwrap();
    let day = at.to_london().date();
    let going: i128 = state.players.values().filter(|p| p.team == ATLETICO)
        .filter(|p| world.books().unwrap().lent_on(p.id.0, day).is_none())
        .filter_map(|p| world.contract_at(p.id, at)).filter(|c| c.expires == turn).map(|c| 100 * i128::from(c.weekly)).sum();
    let (seller, two): (TeamId, Vec<PersonId>) = state.clubs.keys().filter(|&&t| t != ATLETICO).find_map(|&team| {
        let ends = state.players.values().filter(|p| p.team == team && world.contract_at(p.id, at).is_some_and(|c| c.expires == turn));
        let two: Vec<PersonId> = ends.take(2).map(|p| p.id).collect();
        (two.len() == 2).then_some((team, two))
    }).unwrap();
    let mut desk = Desk::open(&world, at).unwrap();
    let (bill, freed, room) = desk.figures(&world, ATLETICO);
    assert!(going > 0 && freed == going, "{freed} against {going}");
    // One on two thirds of what they earn, then one on as much again: a third over.
    let weekly = (going * 2 / 300) as u32;
    let wage = 100 * i128::from(weekly);
    for (n, person) in two.into_iter().enumerate() {
        let purchase = world.ahead_purchase(turn, ATLETICO, person, weekly, contract::expiry(turn, 2));
        let agents = |n: usize| (n as i128 + 1) * purchase_agent(&purchase);
        desk.bought(&world, &purchase, crate::finance::approval::Source::Budget).unwrap();
        world.agree(at, seller, &purchase).unwrap();
        let said = desk.figures(&world, ATLETICO);
        let fresh = Desk::open(&world, at).unwrap().figures(&world, ATLETICO);
        let come = (n as i128 + 1) * wage;
        assert_eq!((said.0, said.1), (bill + (come - going).max(0), (going - come).max(0)));
        assert_eq!((fresh.0, fresh.1), (said.0, said.1));
        // The headroom falls by the wages over theirs, with their tax, and the agent's fee.
        let tax = 100 + world.pay(ATLETICO.0 as u32, day).tax_percent;
        let gone = room - (come - going).max(0) * 52 * tax / 100;
        assert!((said.2 - gone).abs() <= agents(n) + 2 && said.2 <= gone + 2, "{} against {gone}", said.2);
    }
}

fn purchase_agent(purchase: &Purchase) -> i128 {
    i128::from(purchase.agent.pence())
}

/// The manager may talk to them from January, names a wage, and the man who takes it is his
/// on 1 July. Until then he is somebody else's, but his wage is in the forecast.
#[test]
fn the_manager_signs_a_man_who_comes_in_july() {
    // The club whose board has most to give.
    let us = {
        let world = career_in(SPAIN, 1, ATLETICO);
        let clubs = crate::league_clubs(SPAIN).unwrap();
        clubs.iter().map(|c| c.id).max_by_key(|c| world.budget(c.0 as u32).unwrap().weekly_wages).unwrap()
    };
    let mut world = career_in(SPAIN, 1, us);
    let day = london(2026, 12, 18);
    play_until(&mut world, day, Until::Instant(day));
    assert!(world.ending_contracts().unwrap().is_empty());
    let anyone = world.matchday().unwrap().players.values().find(|p| ![us, TeamId::NONE].contains(&p.team)).unwrap().id;
    assert!(world.sign_from_july(anyone, 10_000, 2).unwrap_err().to_string().contains("last months"));
    let day = london(2027, 1, 2);
    play_until(&mut world, day, Until::Instant(day));
    let week = |world: &mut World| {
        let review = next_review(world.now());
        play_until(world, review, Until::Instant(review));
    };
    let rows = world.ending_contracts().unwrap();
    assert!(rows.len() > 20 && rows.windows(2).all(|w| w[0].adds >= w[1].adds));
    let wanted: Vec<PersonId> = rows.iter().take(8).map(|r| r.person).collect();
    for &person in &wanted {
        let receipt = world.sign_from_july(person, 100, 2).unwrap();
        assert_eq!((receipt.fee, receipt.answer), (0, next_review(world.now())));
        assert!(world.sign_from_july(person, 100, 2).unwrap_err().to_string().contains("not answered"));
    }
    week(&mut world);
    let replies = |world: &World, person| world.dealings().unwrap().bids.iter().find(|b| b.person == person).unwrap().reply.unwrap();
    let mut offered = Vec::new();
    for &person in &wanted {
        // Nobody signs for £100 a week, and no club is asked to name a price.
        match replies(&world, person) {
            Reply::Wage { wants } => if world.sign_from_july(person, wants, 2).is_ok() { offered.push((person, wants)) },
            reply => assert!(matches!(reply, Reply::Unwilling | Reply::NotForSale), "{reply:?}"),
        }
    }
    assert!(!offered.is_empty());
    week(&mut world);
    let signed: Vec<(PersonId, u32)> = offered.into_iter().filter(|&(person, _)| replies(&world, person) == Reply::Done).collect();
    let &(person, weekly) = signed.first().expect("one who took what he asked for");
    let state = world.matchday().unwrap();
    assert!(state.players[&person].team != us, "he sees his contract out");
    assert!(world.sign_from_july(person, 100_000, 2).unwrap_err().to_string().contains("signed for another club"));
    assert!(world.agreements().unwrap().iter().any(|a| a.person == person && a.waits && a.weekly == weekly));
    // Two years and no more: 24 months of 52/12 weeks, each rounded down to a penny.
    let coming: i128 = world.forecast(us.0 as u32, Scenario::Base).unwrap().flows.iter()
        .filter(|f| f.what.starts_with("payroll of players to come") && f.what.ends_with("wages")).map(|f| -f.amount).sum();
    let due: i128 = signed.iter().map(|&(_, weekly)| i128::from(weekly) * 100 * 104).sum();
    assert!((0..24 * signed.len() as i128).contains(&(due - coming)), "{coming} against {due}");
    let day = london(2027, 7, 2);
    play_until(&mut world, day, Until::Instant(day));
    for &(person, weekly) in &signed {
        if world.retired(person, day) {
            continue;
        }
        let contract = world.contract_at(person, day).unwrap();
        assert_eq!((contract.team, contract.weekly), (us, weekly));
        assert_eq!(contract.expires, contract::expiry(contract.signed, 2));
        assert_eq!(world.transfers().unwrap().iter().find(|t| t.person == person).unwrap().fee, 0);
    }
    check_agreed(&world);
    world.check().unwrap();
}
