use super::*;
use crate::europe::Association;
use crate::europe::lists::WINTER;
use crate::v2::career::MatchEngine;
use crate::world::finance::synthetic_pack;
use crate::{Systems, Until, WorkerCount};

/// A career with Europe, books and a transfer market.
fn career(pack: &str, club: u64, seed: u64) -> World {
    let mut world = World::new_league(pack, seed, TeamId(club), MatchEngine::V2).unwrap();
    Systems { cups: true, europe: true, contracts: true, development: true, sackings: false, ..Systems::new_career(MatchEngine::V2) }
        .enable(&mut world).unwrap();
    world.enable_finance().unwrap();
    world.open_books(&synthetic_pack(pack).unwrap()).unwrap();
    world.enable_spending().unwrap();
    world.enable_market().unwrap();
    world
}

/// By hand: a boy traced to 30 months at his club when the career opens on 9 September has
/// 36 of them 6 × 30.44 days later, on 10 March, and 24 were enough for list B. A move stops
/// one count and starts another, and nothing counts after the season he turns 21 in.
#[test]
fn months_at_a_club_add_up() {
    let mut world = career(crate::GERMANY, 409, 3);
    let state = world.matchday().unwrap();
    let us = TeamId(409);
    let boy = state.players.values().find(|p| p.origin() == us && p.joined.is_none() && (18.0..19.0).contains(&world.start_age(p))).unwrap().id;
    let mut him = state.players[&boy].clone();
    let mut record = world.record_of(&him, None).2;
    record.trained = Some(crate::attributes::Trained { before21: 30, stay: 30, own: Some(30) });
    him.seeded = Some(Box::new(record));
    world.matchday.as_mut().unwrap().players.insert(boy, him.clone());
    let london = |y, m, d| midnight(y, (m, d));
    let none = BTreeMap::new();
    let held = |world: &World, team, at| world.months_at(&him, team, at, &none);
    assert!((held(&world, us, world.now()) - 30.0).abs() < 0.05);
    for (at, how) in [(london(2027, 3, 9), Training::Country), (london(2027, 3, 11), Training::Club)] {
        let is = world.trained_at(&him, us, at, &none);
        assert!(is == how || is == Training::Neither && how == Training::Country, "{is:?}");
    }
    assert!(world.on_list_b(&him, us, world.now(), &none));
    // Nine months here, then with somebody else: 39 and no more, and his count there.
    let moved = Move { person: boy, at: london(2027, 6, 9), from: us, to: TeamId(401) };
    let moves = BTreeMap::from([(boy, vec![moved])]);
    let then = london(2028, 6, 9);
    assert!((world.months_at(&him, us, then, &moves) - 39.0).abs() < 0.1);
    assert!((world.months_at(&him, TeamId(401), then, &moves) - 12.0).abs() < 0.1);
    assert!(world.on_list_b(&him, us, then, &moves) == (world.born_in(&him) >= 2006));
    // To the July after he turned 21 and not a day longer.
    let turned = date(world.born(&him)).checked_add_months(Months::new(252)).unwrap();
    let last = london(i32::from(season_of(crate::calendar::instant(turned.and_hms_opt(12, 0, 0).unwrap()))) + 1, 7, 1);
    let at_last = held(&world, us, last);
    assert_eq!(at_last, held(&world, us, london(2040, 1, 1)));
    assert!((at_last - 30.0 - months(date(world.opened()), date(last))).abs() < 1e-9);
}

/// Where nobody traced a player's club, as many of the men raised here are their club's own
/// as in life: within four standard errors of the measured shares, over all six countries.
#[test]
fn as_many_are_their_clubs_own_as_in_life() {
    let mut seen = [[(0.0, 0.0); 2]; 3];
    for (pack, club) in [(crate::ENGLAND_THREE, 101), (crate::GERMANY, 409), (crate::FRANCE, 501), (crate::SPAIN, 215), (crate::ITALY, 309), (crate::TURKEY, 609)] {
        let world = career(pack, club, 5);
        assert_eq!(world.association(), Association::of_pack(league::league_of(&world.matchday().unwrap().clubs).unwrap()));
        for p in world.matchday().unwrap().players.values().filter(|p| p.joined.is_none() && world.raised_here(p)) {
            let division = usize::from(world.division_in(2026, p.origin()));
            let old = usize::from(world.age_at(p, world.opened()) >= 23.0);
            let cell = &mut seen[division.clamp(1, 3) - 1][old];
            *cell = (cell.0 + 1.0, cell.1 + f64::from(u8::from(world.raised_by_opening_club(p))));
        }
    }
    for (seen, want) in seen.iter().flatten().zip(OWN.iter().flatten()) {
        let share = seen.1 / seen.0;
        assert!(seen.0 > 150.0 && (share - want).abs() < 4.0 * (want * (1.0 - want) / seen.0).sqrt(), "{share} of {}, not {want}", seen.0);
    }
}

/// To the end of February, in two countries whose windows shut on different days: every list
/// keeps to its places, at most three men are new in the winter, nobody is on both lists, and
/// everyone who plays in a league phase or after it is on one of them.
fn a_season_of_lists(pack: &str, club: u64) {
    let mut world = career(pack, club, 4);
    world.set_market_assistant(true).unwrap();
    let end = SimInstant::from_seconds(midnight(2027, (3, 1)).seconds() + 43_200);
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).to_string().parse::<WorkerCount>().unwrap();
    super::super::money::tests::play_until(&mut world, date(end), Until::Instant(end), workers);
    let [autumn, february] = days(2026);
    let moves = world.moves_by_person();
    let state = world.matchday().unwrap();
    let (mut changed, mut left, mut clubs) = (0, 0, 0);
    for team in world.european_league_clubs(world.now()).unwrap().into_keys().map(|club| TeamId(club.into())) {
        let lists = [autumn, february].map(|filed| (filed, world.list_of(team, filed)));
        for (filed, list) in &lists {
            let mut counts = [0; 3];
            for man in list {
                let player = &state.players[&man.key];
                assert_eq!(state.team_at(man.key, *filed), team);
                assert!(!world.on_list_b(player, team, *filed, &moves));
                counts[world.trained_at(player, team, *filed, &moves) as usize] += 1;
            }
            // Two goalkeepers, if it had two too old for list B.
            let keepers = state.players.values().filter(|p| {
                p.position == Position::Goalkeeper && state.team_at(p.id, *filed) == team && !world.on_list_b(p, team, *filed, &moves)
            }).count();
            assert!(list.len() <= LIST_A.most(counts) && list.iter().filter(|man| man.keeper).count() >= keepers.min(2), "{} {counts:?}", team.0);
            let held: BTreeSet<PersonId> = list.iter().map(|man| man.key).collect();
            assert_eq!(*world.list_in_force(team, *filed), held);
        }
        let new = lists[1].1.iter().filter(|man| lists[0].1.iter().all(|old| old.key != man.key)).count();
        assert!(new <= WINTER, "{} let {new} in", team.0);
        clubs += 1;
        changed += new;
        left += state.players.values().filter(|p| p.team == team).filter(|p| world.europe_list(team).unwrap().unwrap().1[&p.id] == EuropePlace::Out).count();
    }
    let (mut men, mut young) = (0, 0);
    for event in &world.calendar {
        let (Some(night), EventKind::Fixture(f)) = (Night::of(event.id), event.kind) else { continue };
        let Some(played) = state.played.get(&event.id).filter(|_| !night.round.is_qualifying()) else { continue };
        let at = kickoff(event.at);
        for a in played.appearances.iter().filter(|a| !a.team.is_guest()) {
            assert!(a.team == f.home || a.team == f.away);
            men += 1;
            if !world.list_in_force(a.team, at).contains(&a.person) {
                young += 1;
                assert!(world.on_list_b(&state.players[&a.person], a.team, at, &moves), "{:?} for {} on {}", a.person, a.team.0, at.to_london());
            }
        }
    }
    println!("{pack}: {men} appearances, {young} from list B, {changed} new in the winter, {left} out now");
    // Six nights each at least, with eleven men. Turkey's clubs have room for everyone here.
    assert!(men >= 66 * clubs && (changed > 0 || pack == crate::TURKEY));
}

#[test]
#[ignore = "half a season with a market: run in release"]
fn english_lists_are_kept() {
    a_season_of_lists(crate::ENGLAND, 101);
}

#[test]
#[ignore = "half a season with a market: run in release"]
fn turkish_lists_are_kept() {
    a_season_of_lists(crate::TURKEY, 609);
}

/// UEFA's list is asked for on its nights and the league's on the others, and whom the
/// manager leaves out goes last.
#[test]
fn each_competition_asks_for_its_own_list() {
    let mut world = career(crate::ENGLAND, 101, 1);
    let state = world.matchday().unwrap();
    let us = TeamId(101);
    let next = |europe: bool| world.calendar.iter().find(|e| {
        e.at > world.now() && Night::of(e.id).is_some() == europe && matches!(e.kind, EventKind::Fixture(f) if f.home == us || f.away == us)
    }).map(|e| kickoff(e.at)).unwrap();
    let (night, league) = (next(true), next(false));
    assert_eq!(world.off_list(state, us, league), world.unlisted(state, us, league));
    let (_, places) = world.europe_list(us).unwrap().unwrap();
    let out: Vec<PersonId> = places.iter().filter(|(_, place)| **place == EuropePlace::Out).map(|(&id, _)| id).collect();
    assert_eq!(world.off_list(state, us, night), out);
    // Too many of one kind, so somebody has to stay out in February: not the manager's man.
    let february = days(2026)[1];
    let extra: Vec<PersonId> = state.players.values()
        .filter(|p| p.team != us && p.position != Position::Goalkeeper && !world.homegrown(p, february)).map(|p| p.id).take(12).collect();
    for person in extra {
        world.move_player(person, us).unwrap();
    }
    let before = world.list_of(us, february);
    let best = before.iter().find(|man| man.training == Training::Neither && !man.keeper).unwrap().key;
    world.leave_out(best, true).unwrap();
    assert!(world.list_of(us, february).iter().all(|man| man.key != best));
}
