//! Cases that run from one season into the next: worked figures, and promises that must
//! hold whatever the dates.
use std::collections::{BTreeMap, BTreeSet};

use super::super::market::tests::{career_in, check_deals, london, play_until};
use super::*;
use crate::contract::{self, OfferKind};
use crate::v2::career::MatchEngine;
use crate::{FixtureResult, Position, Score, Until};
use Decision::{Affirm, Deduct, DeductNext, Dismissed, Remit, Stay, Upheld, Vacate, Vary};

const DAY: i64 = 86_400;
const ARS: TeamId = TeamId(102);

fn plus(at: SimInstant, seconds: i64) -> SimInstant {
    SimInstant::from_seconds(at.seconds() + seconds)
}

fn case(id: u32, club: &str, events: &[(SimInstant, Decision)]) -> CaseInput {
    CaseInput {
        id,
        club: club.into(),
        events: events.iter().map(|&(at, decision)| DatedDecision { at: at.to_string(), decision }).collect(),
    }
}

/// End the season with every match goalless, and publish the next one.
fn goalless_turn(world: &mut World) {
    let fixtures: Vec<_> = world.calendar.iter().filter(|e| matches!(e.kind, EventKind::Fixture(_))).map(|e| e.id).collect();
    for id in fixtures {
        world.results.insert(id, FixtureResult { score: Score { home: 0, away: 0 }, laws: RuleId(1) });
    }
    world.now = world.season_end;
    world.schedule_next_season().unwrap();
}

/// The points a case takes off ARS in 2026/27, 2027/28 and 2028/29.
fn taken(world: &World, id: u32, at: SimInstant) -> [u8; 3] {
    let off = world.points_off(2028, at);
    [2026, 2027, 2028].map(|season| off.iter().filter(|p| p.case == id && p.season == season).map(|p| p.points).sum())
}

/// A league of three published seasons, with `cases` written once the club's last kick-offs
/// are known.
fn three_seasons(cases: impl Fn(&BTreeMap<u16, SimInstant>) -> Vec<CaseInput>) -> World {
    let new = || World::new_premier_league(7, ARS, MatchEngine::V2).unwrap();
    let turn = |world: &mut World| (0..2).for_each(|_| goalless_turn(world));
    let mut plain = new();
    turn(&mut plain);
    let mut world = new();
    world.seed_cases(cases(&plain.last_kickoffs(ARS))).unwrap();
    turn(&mut world);
    world
}

/// The tribunal's ten points, by hand, around the last kick-offs of 2026/27 and 2027/28.
#[test]
fn an_order_comes_off_the_table_still_open_to_it() {
    let world = three_seasons(|kicks| {
        let (one, two) = (kicks[&2026], kicks[&2027]);
        let start = plus(one, -200 * DAY);
        let after = |days| plus(start, days * DAY);
        let ordered = [(start, Upheld), (after(1), Deduct(10)), (after(2), Decision::Appeal)];
        let with = |more: &[(SimInstant, Decision)]| [&ordered, more].concat();
        vec![
            // The kick-off itself is too late, and the second before it is not.
            case(1, "ARS", &[(start, Upheld), (one, Deduct(10))]),
            case(2, "ARS", &[(start, Upheld), (plus(one, -1), Deduct(10))]),
            // Cut to six before the close and after it.
            case(3, "ARS", &with(&[(plus(one, -1), Vary(6))])),
            case(4, "ARS", &with(&[(one, Vary(6))])),
            // Stayed over the close, then upheld, cut or set aside.
            case(5, "ARS", &with(&[(after(5), Stay), (plus(one, 90 * DAY), Affirm)])),
            case(6, "ARS", &with(&[(after(5), Stay), (plus(one, 90 * DAY), Vary(4))])),
            case(7, "ARS", &with(&[(after(5), Stay), (plus(one, 90 * DAY), Vacate)])),
            // Served, then sent back after the close and found again: at the same ten, and at
            // twelve, of which ten are paid.
            case(8, "ARS", &with(&[(one, Remit), (plus(two, -20 * DAY), Upheld), (plus(two, -19 * DAY), Deduct(10))])),
            case(9, "ARS", &with(&[(one, Remit), (plus(two, -20 * DAY), Upheld), (plus(two, -19 * DAY), Deduct(12))])),
            // Named for the next season, and cut before it starts.
            case(10, "ARS", &[(start, Upheld), (after(1), DeductNext(6))]),
            case(11, "ARS", &[(start, Upheld), (after(1), DeductNext(6)), (after(2), Decision::Appeal), (after(30), Vary(3))]),
            // Ordered after the second close.
            case(12, "ARS", &[(start, Upheld), (two, Deduct(3))]),
        ]
    });
    let end = world.season_end;
    let expected = [
        [0, 10, 0], [10, 0, 0], [6, 0, 0], [10, 0, 0], [0, 10, 0], [0, 4, 0], [0, 0, 0],
        [10, 0, 0], [10, 2, 0], [0, 6, 0], [0, 3, 0], [0, 0, 3],
    ];
    for (id, by_season) in (1..).zip(expected) {
        assert_eq!(taken(&world, id, end), by_season, "case {id}");
    }
    // Together: 10 + 6 + 10 + 10 + 10, then 10 + 10 + 4 + 2 + 6 + 3, then 3.
    for (season, off) in [(2026, 46), (2027, 35), (2028, 3)] {
        let mut table = vec![Standing { team: ARS, points: 38, ..Standing::default() }, Standing { team: TeamId(103), points: 38, ..Standing::default() }];
        world.adjust_table(&mut table, season, end);
        let row = |team| table.iter().find(|row| row.team == team).unwrap();
        assert_eq!((row(ARS).points, row(ARS).adjustment, row(TeamId(103)).points), (38 - off, -off, 38), "{season}");
    }
}

/// Four hundred cases at random over three seasons. Whatever is decided and whenever, a
/// table never moves once it is closed, no season gives points back, the open table shows
/// what is in force less what was paid, and over the years a case takes the largest order
/// that stood at a close (`planning/proofs/CasePoints.lean` proves the last from the rule).
#[test]
fn a_case_is_paid_once_whatever_its_dates() {
    let draws = WorldRng::new(3);
    let world = three_seasons(|kicks| {
        (1..=400).map(|id| {
            let unit = |k| draws.stream(7, id.into(), 0, 0).unit(k);
            // Dates bunch round the closes, where they matter.
            let mut at = plus(kicks[&2026], -(unit(0) * 60.0 * DAY as f64) as i64);
            let (mut events, mut stage, mut k) = (Vec::new(), Stage::Finding, 1);
            loop {
                let points = 1 + (unit(k) * 12.0) as u8;
                let choices: Vec<Decision> = [
                    Upheld, Dismissed, Deduct(points), DeductNext(points), Decision::Appeal, Stay, Affirm, Vary(points), Vacate, Remit,
                ].into_iter().filter(|&d| stage.decide(d, at).is_some()).collect();
                let open = matches!(stage, Stage::Ordered(..)) && unit(k + 1) < 0.2;
                if choices.is_empty() || open {
                    break;
                }
                let next = choices[(unit(k + 2) * choices.len() as f64) as usize];
                events.push((at, next));
                stage = stage.decide(next, at).unwrap();
                let wait = if matches!(stage, Stage::Ordered(..)) { 14.0 } else { 200.0 };
                at = plus(at, 1 + (unit(k + 3) * wait * DAY as f64) as i64);
                k += 4;
            }
            case(id, "ARS", &events)
        }).collect()
    });
    let kicks = world.last_kickoffs(ARS);
    let end = plus(world.season_end, 5_000 * DAY);
    let events = world.cases_at(end);
    let mut moved = 0;
    for id in 1..=400 {
        let own: Vec<&CaseEvent> = events.iter().filter(|e| e.id == id).collect();
        let paid = taken(&world, id, end);
        let stood = |season: u16| {
            let last = own.iter().rfind(|e| e.at < kicks[&season]);
            last.filter(|e| e.from <= season).map_or(0, |e| e.deduction)
        };
        let most = [2026, 2027, 2028].map(stood).into_iter().max().unwrap();
        assert_eq!(paid.iter().sum::<u8>(), most, "case {id}: {own:?}");
        moved += usize::from(paid[0] == 0 && most > 0);
        for event in &own {
            let now = taken(&world, id, event.at);
            for (k, season) in (2026_u16..).enumerate().take(3) {
                if event.at >= kicks[&season] {
                    assert_eq!(now[k], paid[k], "case {id} moved {season}'s table at {}", event.at);
                }
            }
            let open = (2026..=2028).find(|season| event.at < kicks[season]);
            if let Some(season) = open.filter(|&season| event.from <= season) {
                let before: u8 = now[..usize::from(season - 2026)].iter().sum();
                assert_eq!(now[usize::from(season - 2026)], event.deduction.saturating_sub(before));
            }
        }
    }
    assert!(moved > 50, "only {moved} cases crossed a close");
}

/// The live calendar takes on a season's decisions with its fixtures, each exactly once and
/// in its season, and a career without cases has none.
#[test]
fn decisions_join_the_calendar_with_their_season() {
    let world = three_seasons(|kicks| {
        let turn = london(2027, 7, 1);
        vec![case(1, "ARS", &[
            (plus(kicks[&2026], -DAY), Upheld), (turn, Deduct(2)), (plus(turn, DAY), Decision::Appeal), (plus(kicks[&2028], 400 * DAY), Affirm),
        ])]
    });
    let rules: Vec<SimInstant> = world.calendar.iter()
        .filter(|e| matches!(e.kind, EventKind::RuleEffective(id) if id.0 > 1 && world.rules.rows()[id.0 as usize - 1].payload.kind() == crate::RuleKind::CaseDecision(1)))
        .map(|e| e.at).collect();
    let kicks = world.last_kickoffs(ARS);
    assert_eq!(rules, [plus(kicks[&2026], -DAY), london(2027, 7, 1), plus(london(2027, 7, 1), DAY)]);
    assert!(world.calendar.is_sorted_by_key(|e| (e.at, e.kind.phase(), e.id)));
    assert_eq!(world.calendar.last().unwrap().at, world.season_end);
}

/// From model 2 a hearing runs its course over the summer. Its length is the triangle's
/// (21 to 120 days, likeliest 55), whose mean is (21 + 55 + 120)/3 and whose variance is
/// (a² + b² + c² - ab - ac - bc)/18; whole days take half a day off the mean. A hearing on
/// this season's points that even the shortest course would beat is over a day before the
/// last kick-off, and no other is hurried.
#[test]
fn a_hearing_takes_its_time_unless_the_table_is_closing() {
    let rng = WorldRng::new(11);
    let kick = "2027-05-23T15:00:00Z".parse::<SimInstant>().unwrap();
    let order = Order::Points { points: 10, from: 0 };
    let days = |from: SimInstant, to: SimInstant| (to.seconds() - from.seconds()) as f64 / DAY as f64;
    let n = 20_000;
    let (mut free, mut hurried) = (Vec::new(), 0);
    for k in 0..n {
        let at = plus(kick, -160 * DAY + i64::from(k) * 700);
        let filing = Appeal { case: 1, at, stay: false, by: None, before: None, withdrawn: None };
        let (first, last) = filing.expected();
        assert!(days(at, first) > 20.0 && days(at, last) < 121.0);
        let decided = |appeal: Appeal| {
            let course = appeal.course(&rng, order);
            assert!(course.windows(2).all(|w| w[0].0 < w[1].0) && course[0] == (at, Decision::Appeal));
            if course.len() > 2 {
                assert!(days(course[1].0, course[2].0) < 151.0);
            }
            course[1].0
        };
        let own = decided(filing);
        assert!(first <= own && own <= last);
        free.push(days(at, own));
        let pressed = filing.hurried(kick);
        // Noon on the twenty-first day after filing must come a day before the kick-off.
        assert_eq!(pressed.before.is_some(), plus(first, DAY) <= kick);
        if pressed.before.is_some() {
            assert_eq!(decided(pressed), own.min(plus(kick, -DAY)));
            assert!(first <= decided(pressed));
            hurried += usize::from(own > plus(kick, -DAY));
        } else {
            assert_eq!(decided(pressed), own);
        }
    }
    let mean = free.iter().sum::<f64>() / f64::from(n);
    let (a, c, b) = (21.0_f64, 55.0, 120.0);
    let sd = ((a * a + b * b + c * c - a * b - a * c - b * c) / 18.0).sqrt();
    // The decision is at noon and the filings spread over the day, so those cancel out.
    assert!((mean - ((a + b + c) / 3.0 - 0.5)).abs() < 4.0 * sd / f64::from(n).sqrt() + 0.05, "{mean}");
    assert!(hurried > 1_000, "{hurried}");
}

/// An order served nine days before the last match can be appealed for fourteen. The ruling
/// comes next season; the points come off this one, and the club, not the man, has the
/// appeal: he cannot withdraw it from a new club, and it is decided all the same.
#[test]
fn an_appeal_outlives_the_season_and_the_manager() {
    let mut world = World::new_premier_league(7, ARS, MatchEngine::V2).unwrap();
    let kick = world.last_kickoffs(ARS)[&2026];
    world.seed_cases(vec![
        case(1, "ARS", &[(plus(kick, -10 * DAY), Upheld), (plus(kick, -9 * DAY), Deduct(10))]),
        case(2, "ARS", &[(plus(kick, -10 * DAY), Upheld), (plus(kick, 2 * DAY), Deduct(4))]),
    ]).unwrap();
    world.now = plus(kick, 3 * DAY);
    assert_eq!(world.appealable(), [(1, plus(kick, 5 * DAY)), (2, plus(kick, 16 * DAY))]);
    let (one, two) = (world.appeal(1, false).unwrap(), world.appeal(2, false).unwrap());
    for receipt in [one, two] {
        assert!(receipt.last.seconds() - world.now.seconds() > 119 * DAY && season_of(receipt.last) == 2027);
    }
    goalless_turn(&mut world);
    world.now = plus(world.now, DAY);
    // He takes another job over the summer.
    world.matchday.as_mut().unwrap().managed = TeamId(103);
    assert!(world.withdraw_appeal(1).is_err() && world.appealable().is_empty());
    let end = plus(kick, 400 * DAY);
    let ruled = world.appeal_events(world.now, end);
    assert!([1, 2].iter().all(|id| ruled.iter().any(|e| matches!(e.kind, DomainEventKind::AppealRuling { club: ARS, case } if case == *id))));
    // The ten were in force at the close and stay paid; the four go on 2027/28's table, or
    // what is left of them does.
    let points = |id| taken(&world, id, end);
    assert_eq!(points(1)[0], 10);
    assert_eq!(points(1)[1..], [0, 0]);
    assert!(points(2)[0] == 0 && points(2)[1] <= 4 && points(2)[2] == 0);
    // His old club's appeal stays open to its next manager.
    world.matchday.as_mut().unwrap().managed = ARS;
    world.withdraw_appeal(2).unwrap();
    assert_eq!(taken(&world, 2, end), [0, 4, 0]);
}

/// Who came to `team` while it was banned, by how.
#[derive(Debug, Default)]
struct Arrivals {
    graduates: usize,
    home_from_loan: usize,
    to_make_up_a_side: usize,
}

/// Check everything a ban on `team` from `from` to `until` promises: the only men to join
/// are its own graduates, players whose loans ran out, and free agents for the places a
/// full side lacks, counted by hand from who was fit that day.
fn check_ban(world: &World, team: TeamId, from: SimInstant, until: SimInstant) -> Arrivals {
    let (state, books) = (world.matchday().unwrap(), world.books().unwrap());
    let history = world.history();
    let joined = state.players.values().filter_map(|p| Some((p.id, p.joined?.at, p.origin())));
    let moved = state.moves.iter().map(|m| (m.person, m.at, m.to));
    let mut seen = Arrivals::default();
    let mut signed: BTreeMap<SimInstant, BTreeSet<crate::PersonId>> = BTreeMap::new();
    for (person, at, to) in joined.chain(moved) {
        if to != team || at < from || at >= until {
            continue;
        }
        let day = at.to_london().date();
        let back = books.loans_of(person.0).iter()
            .any(|l| u64::from(l.loan.parent) == team.0 && l.ended == Some(day) && l.loan.back == day);
        if contract::joined_from_outside(person) == Some(false) && state.players[&person].joined.is_some_and(|j| j.at == at) {
            seen.graduates += 1;
        } else if back {
            seen.home_from_loan += 1;
        } else {
            seen.to_make_up_a_side += 1;
            assert!(signed.entry(at).or_default().insert(person));
        }
    }
    for (at, new) in signed {
        let horizon = plus(at, contract::AVAILABLE_DAYS * DAY);
        let fit = |keeper: bool| state.players.values()
            .filter(|p| state.team_at(p.id, at) == team && !new.contains(&p.id))
            .filter(|p| (p.position == Position::Goalkeeper) == keeper)
            .filter(|p| !history.spells(p.id, at, &world.rng).iter().any(|s| s.covers(at) && s.until > horizon))
            .count();
        let short = 2_usize.saturating_sub(fit(true)) + 14_usize.saturating_sub(fit(false));
        assert!(new.len() <= short, "{team:?} signed {} for {short} places at {at}", new.len());
        assert!(new.iter().all(|p| books.deal(&format!("transfer/{}/{}", p.0, at.to_london().date())).is_none()));
    }
    seen
}

/// Three clubs of `pack` are banned from the career's third day for five hundred: the
/// manager's, one in the first division, whose ban covers renewals, and one in the second.
/// That is a January window, a whole summer and most of the next January. Stepped and skipped agree, and
/// the same clubs do buy when nobody bans them.
fn banned_for_five_hundred_days(pack: &str) {
    let clubs = crate::league_clubs(pack).unwrap();
    let (us, first, second) = (clubs[0].id, clubs[3].id, clubs[25].id);
    let from = plus(career_in(pack, 5, us).now(), 2 * DAY);
    let until = plus(from, 500 * DAY);
    let new = |banned: bool| {
        let mut world = career_in(pack, 5, us);
        if banned {
            let cases = [(us, false), (first, true), (second, false)].into_iter().zip(1..).map(|((team, renewals), id)| {
                let code = world.matchday().unwrap().clubs[&team].code.clone();
                case(id, &code, &[(plus(from, -DAY), Upheld), (from, Decision::RegistrationBan { days: 500, renewals })])
            }).collect();
            world.seed_cases(cases).unwrap();
        }
        world
    };
    let (one, two) = (london(2027, 7, 2), london(2028, 1, 31));
    let mut world = new(true);
    play_until(&mut world, one, Until::Instant(one));
    assert_eq!(world.season_end.to_london().date().to_string(), "2028-07-01");
    // The manager's own ways in: a bid, a loan and a free agent.
    let player = world.matchday().unwrap().players.values().find(|p| p.team == second).unwrap().id;
    let free = world.matchday().unwrap().players.values().find(|p| p.team == TeamId::NONE).map(|p| p.id);
    let refused = |result: Result<String, WorldError>| {
        let error = result.expect_err("he is banned").to_string();
        assert!(error.contains("case 1"), "{error}");
    };
    refused(world.bid(player, 5_000_000, 10_000, 3).map(|r| format!("{r:?}")));
    refused(world.borrow_player(player, 5_000, 0).map(|r| format!("{r:?}")));
    if let Some(free) = free {
        refused(world.offer(free, OfferKind::Sign, 5_000, 1).map(|r| format!("{r:?}")));
    }
    while world.now() < two {
        let next = plus(world.now(), 1);
        play_until(&mut world, next, Until::NextStop);
    }
    play_until(&mut world, plus(two, DAY), Until::Instant(plus(two, DAY)));
    let mut skipped = new(true);
    let end = world.now();
    play_until(&mut skipped, end, Until::Instant(end));
    assert_eq!((skipped.now(), skipped.state_hash()), (world.now(), world.state_hash()));
    let mut graduates = 0;
    for team in [us, first, second] {
        let seen = check_ban(&world, team, from, until);
        println!("{pack} {team:?}: {seen:?}");
        graduates += seen.graduates;
        assert!(world.registration_block(team, plus(until, -1), OfferKind::Sign).is_some());
        assert!(world.registration_block(team, until, OfferKind::Sign).is_none());
    }
    assert_eq!(graduates, 3 * contract::YOUTH_INTAKE, "one July's graduates each");
    // No deal of the second club's was made longer.
    let state = world.matchday().unwrap();
    for deal in state.contracts.iter().filter(|c| c.team == first && c.signed >= from && c.signed < until) {
        let before = state.contracts.iter()
            .filter(|c| c.person == deal.person && c.team == first && c.signed < deal.signed).max_by_key(|c| c.signed);
        assert!(before.is_none_or(|b| b.expires >= deal.expires || b.expires <= deal.signed), "{deal:?} renewed {before:?}");
    }
    check_deals(&world);
    world.check().unwrap();
    // Left alone, they trade.
    let mut free = new(false);
    play_until(&mut free, end, Until::Instant(end));
    let bought = |world: &World, team: TeamId| world.matchday().unwrap().players.values()
        .filter(|p| p.joined.is_some_and(|j| j.at >= from && j.at < until) && p.origin() == team && contract::joined_from_outside(p.id) != Some(false))
        .count() + world.matchday().unwrap().moves.iter().filter(|m| m.to == team && m.at >= from && m.at < until).count();
    let (with, without) = [first, second].map(|team| (bought(&world, team), bought(&free, team)))
        .into_iter().fold((0, 0), |a, b| (a.0 + b.0, a.1 + b.1));
    println!("{pack}: {with} arrivals under the bans, {without} without");
    assert!(without > with, "{without} against {with}");
}

#[test]
#[ignore = "two seasons three times: run in release"]
fn a_long_ban_holds_over_two_english_seasons() {
    banned_for_five_hundred_days(crate::ENGLAND);
}

#[test]
#[ignore = "two seasons three times: run in release"]
fn a_long_ban_holds_over_two_german_seasons() {
    banned_for_five_hundred_days(crate::GERMANY);
}
