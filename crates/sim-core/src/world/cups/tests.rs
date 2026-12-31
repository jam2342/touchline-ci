use super::*;
use crate::v2::career::MatchEngine;
use crate::{Systems, Until, WorkerCount};

/// Each country's world and the club the tests manage there.
const PACKS: [(&str, u64); 7] = [
    (league::ENGLAND, 101), (league::ENGLAND_THREE, 101), (crate::GERMANY, 409), (crate::FRANCE, 501),
    (crate::SPAIN, 215), (crate::ITALY, 309), (crate::TURKEY, 609),
];

fn new_world(pack: &str, club: u64, seed: u64) -> World {
    let mut world = World::new_league(pack, seed, TeamId(club), MatchEngine::V2).unwrap();
    Systems { cups: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
    world
}

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

fn noon(day: NaiveDate) -> SimInstant {
    calendar::instant(day.and_hms_opt(12, 0, 0).unwrap())
}

/// The ties of a round in the season being played: each one's place and clubs.
fn ties(world: &World, round: u8) -> Vec<(Place, Fixture, SimInstant)> {
    let edition = world.cup_edition(world.cup_season()).unwrap();
    edition.ties(round).map(|(place, event, fixture)| (place, fixture, kickoff(event.at))).collect()
}

/// The shortest time between two matches of one club this season, in hours, among those
/// still to be played after `from`, and whether each pair is `calendar::rested` or at least
/// the 40 hours a moved league match may leave.
fn shortest_rest(world: &World, from: SimInstant) -> i64 {
    let mut by_club: BTreeMap<TeamId, Vec<(NaiveDateTime, EventId)>> = BTreeMap::new();
    for event in world.current_edition() {
        if let EventKind::Fixture(f) = event.kind {
            for club in [f.home, f.away] {
                by_club.entry(club).or_default().push((kickoff(event.at).to_london(), event.id));
            }
        }
    }
    let mut shortest = i64::MAX;
    for (club, mut games) in by_club {
        games.sort_unstable();
        for two in games.windows(2).filter(|two| calendar::instant(two[1].0) > from) {
            let hours = (calendar::instant(two[1].0).seconds() - calendar::instant(two[0].0).seconds()) / 3600;
            let least = if calendar::rested(two[0].0, two[1].0) { 0 } else { calendar::MOVED_REST_HOURS };
            // A tie never stands closer than the calendar's own rest to anything.
            assert!(hours >= least && (least == 0 || !two.iter().any(|(_, id)| Place::of(*id).is_some())),
                "club {}: {} {:?} then {} {:?}", club.0, two[0].0, two[0].1, two[1].0, two[1].1);
            shortest = shortest.min(hours);
        }
    }
    shortest
}

/// The opening season starts from the real draws: the rounds, the ties and the clubs of
/// rules/cups.md, each club once, everyone rested, and the world still sound.
#[test]
fn careers_open_on_the_real_draws() {
    let clubs = |ties: &[(Place, Fixture, SimInstant)]| -> BTreeSet<TeamId> {
        ties.iter().flat_map(|(_, f, _)| [f.home, f.away]).collect()
    };
    for (pack, club) in PACKS {
        let world = new_world(pack, club, 3);
        let cup = world.national_cup().unwrap();
        let drawn: Vec<(u8, usize)> = (0..=cup.last()).map(|r| (r, ties(&world, r).len())).filter(|(_, n)| *n > 0).collect();
        let expected: &[(u8, usize)] = match pack {
            "england" | "england-3" => &[(2, 11)],
            "germany" => &[(1, 16)],
            "italy" => &[(2, 2)],
            _ => &[],
        };
        assert_eq!(drawn, expected, "{pack}");
        for &(round, count) in expected {
            assert_eq!(clubs(&ties(&world, round)).len(), 2 * count);
        }
        if pack.starts_with("england") {
            let games = ties(&world, 2);
            // Chelsea v Leeds on the opening evening, 9 September at 20:00.
            assert_eq!(games[0].1, Fixture { home: TeamId(106), away: TeamId(113) });
            assert_eq!(games[0].2.to_london(), day(2026, 9, 9).and_hms_opt(20, 0, 0).unwrap());
            let through: BTreeSet<TeamId> = [101, 108, 804, 119, 117].map(TeamId).into();
            assert!(clubs(&games).is_disjoint(&through));
            // Fleetwood in the world of three divisions, a club of the pool in the other.
            let host = games.iter().find(|(_, f, _)| f.away == TeamId(716)).unwrap().1.home;
            assert_eq!(host == TeamId(cups::FLEETWOOD), pack == "england-3");
            assert!(world.pool_clubs_at(world.now).contains(&host));
        }
        let rest = shortest_rest(&world, world.now);
        println!("{pack}: {drawn:?}, shortest rest {rest} h");
        world.check().unwrap();
        // The same seed draws the same.
        assert_eq!(new_world(pack, club, 3).calendar, world.calendar);
    }
}

/// The first rounds drawn in play, on the day the table names and not before: their size by hand
/// from the rules, each club once, the home side the rule names, and rest for all.
#[test]
fn autumn_draws_follow_the_rules() {
    for (pack, club, (month, date), sizes) in [
        (crate::FRANCE, 501, (11, 1), (14, 32)),
        (crate::SPAIN, 215, (10, 5), (18, 38)),
        (crate::TURKEY, 609, (10, 9), (36, 0)),
    ] {
        let mut world = new_world(pack, club, 3);
        assert!(!world.publish_cups(noon(day(2026, month, date).pred_opt().unwrap()), NOTICE).unwrap(), "{pack} drew early");
        assert!(world.publish_cups(noon(day(2026, month, date)), NOTICE).unwrap());
        assert!(!world.publish_cups(noon(day(2026, month, date)), NOTICE).unwrap(), "{pack} drew twice");
        let games = ties(&world, 0);
        let playing: BTreeSet<TeamId> = games.iter().flat_map(|(_, f, _)| [f.home, f.away]).collect();
        assert_eq!((games.len(), playing.len()), (sizes.0, 2 * sizes.0), "{pack}");
        let view = world.cup_views(None).unwrap().pop().unwrap();
        assert_eq!(view.rounds[0].through.len(), sizes.1, "{pack}");
        let tiers = world.cup_tiers(2026);
        let tier = |team: TeamId| tiers.get(&team).copied().unwrap_or(4);
        for (_, f, _) in &games {
            let (home, away) = (tier(f.home), tier(f.away));
            match pack {
                // Two divisions apart: the lower club is at home (Coupe de France).
                crate::FRANCE => assert!(home + 2 > away, "{home} v {away}"),
                // The lower club is always at home (Copa del Rey).
                crate::SPAIN => assert!(home >= away, "{home} v {away}"),
                _ => {}
            }
        }
        if pack == crate::SPAIN {
            // The Supercopa clubs wait for the last 32, and second teams are never in it.
            assert!(playing.is_disjoint(&[203, 206, 215, 217].map(TeamId).into()));
            // 16 clubs of the first division and the first two of the second meet the 17 of
            // the fourth and one of the third.
            assert_eq!(playing.iter().filter(|&&team| tier(team) == 1).count(), 16);
            assert_eq!(playing.iter().filter(|&&team| tier(team) == 4).count(), 17);
        }
        shortest_rest(&world, world.now);
        world.check().unwrap();
    }
}

fn ranks(sizes: &[usize]) -> BTreeMap<TeamId, Rank> {
    (1_u8..).zip(sizes).flat_map(|(tier, &size)| (0..size).map(move |k| (TeamId(u64::from(tier) * 100 + k as u64), (tier, k)))).collect()
}

/// Draw one round of the table many times on a field of the given clubs.
fn draws(pack: &str, round: usize, sizes: &[usize], n: u64) -> Vec<Vec<(TeamId, TeamId)>> {
    let ranks = ranks(sizes);
    let field: Field = ranks.keys().zip(1..).map(|(&team, number)| (team, number)).collect();
    let rng = crate::rng::WorldRng::new(11);
    (0..n).map(|k| {
        let (balls, coin) = (rng.stream(SUB_CUPS, k, 1, BALLS), rng.stream(SUB_CUPS, k, 1, COIN));
        pair(&cups::of(pack).unwrap().rounds[round], &field, &ranks, |k, n| balls.below(k, n), |k| coin.unit(k) < 0.5).unwrap()
    }).collect()
}

/// An open draw is fair: over n draws of the EFL Cup's third round, each of the 32 clubs is
/// at home n/2 times and meets a given other n/31 times. With n = 4,000 the standard
/// deviations are √(n/4) = 32 and √(n·(1/31)(30/31)) = 11.2; five of them leave less than one
/// chance in 1,000 of a false alarm over all 32 + 496 counts (6e-7 each).
#[test]
fn an_open_draw_is_fair() {
    let n = 4_000;
    let mut home: BTreeMap<TeamId, u32> = BTreeMap::new();
    let mut met: BTreeMap<[TeamId; 2], u32> = BTreeMap::new();
    for ties in draws(league::ENGLAND, 2, &[20, 12], n) {
        let clubs: BTreeSet<TeamId> = ties.iter().flat_map(|&(a, b)| [a, b]).collect();
        assert_eq!((ties.len(), clubs.len()), (16, 32));
        for (a, b) in ties {
            *home.entry(a).or_default() += 1;
            *met.entry([a.min(b), a.max(b)]).or_default() += 1;
        }
    }
    for (&team, &times) in &home {
        assert!((f64::from(times) - 2_000.0).abs() < 5.0 * 31.7, "{} at home {times}", team.0);
    }
    assert_eq!(met.len(), 32 * 31 / 2);
    for (pair, &times) in &met {
        assert!((f64::from(times) - 4_000.0 / 31.0).abs() < 5.0 * 11.2, "{pair:?} {times}");
    }
}

/// The pots and the home side of each country's rules, on fields small enough to check by
/// hand, in every one of 300 draws.
#[test]
fn pots_and_home_sides_follow_the_rules() {
    let tier = |team: TeamId| team.0 / 100;
    // Germany's first round: the 32 lower places (4 of the second division, 4 of the third
    // and 24 below) are at home against the 32 better.
    for ties in draws(crate::GERMANY, 0, &[18, 18, 4, 24], 300) {
        assert!(ties.iter().all(|&(home, away)| {
            let better = |t: TeamId| t.0 < 200 || (200..214).contains(&t.0);
            better(away) && !better(home)
        }));
    }
    // Its second: every club of the third division or below meets one from above, at home,
    // and the rest play each other: 5 amateurs and 27 others are 5 + 11 ties.
    for ties in draws(crate::GERMANY, 1, &[15, 12, 5], 300) {
        assert_eq!(ties.iter().filter(|&&(home, away)| tier(home) == 3 && tier(away) < 3).count(), 5);
        assert!(ties.iter().all(|&(_, away)| tier(away) < 3));
    }
    // From the last 16 on the draw is open: two amateurs may meet, but never go away to a
    // professional side.
    let mut together = 0;
    for ties in draws(crate::GERMANY, 2, &[10, 2, 4], 300) {
        assert!(ties.iter().all(|&(home, away)| !(tier(away) >= 3 && tier(home) < 3)));
        together += ties.iter().filter(|&&(home, away)| tier(home) >= 3 && tier(away) >= 3).count();
    }
    assert!(together > 0);
    // France: the club two divisions below is at home, and one division below may be away.
    let mut away_below = 0;
    for ties in draws(crate::FRANCE, 1, &[18, 16, 14, 16], 300) {
        assert!(ties.iter().all(|&(home, away)| tier(away) < tier(home) + 2));
        away_below += ties.iter().filter(|&&(home, away)| tier(away) == tier(home) + 1).count();
    }
    assert!(away_below > 0);
    // Spain's last 32, 20 of the first division, 8 of the second and 4 of the third: the 4
    // and the 8 meet first-division clubs at home, and the other 8 play each other.
    for ties in draws(crate::SPAIN, 2, &[20, 8, 4], 300) {
        assert_eq!(ties.iter().filter(|&&(home, away)| tier(home) > 1 && tier(away) == 1).count(), 12);
        assert_eq!(ties.iter().filter(|&&(home, away)| tier(home) == 1 && tier(away) == 1).count(), 4);
    }
    // Turkey: the better half against the other, and a coin for the ground. 300 draws of 16
    // ties are 4,800 coins: 2,400 ± 5 × √1,200 = 173.
    let mut seeds_at_home = 0;
    for ties in draws(crate::TURKEY, 2, &[18, 14], 300) {
        let better = |t: TeamId| t.0 < 116;
        assert!(ties.iter().all(|&(home, away)| better(home) != better(away)));
        seeds_at_home += ties.iter().filter(|&&(home, _)| better(home)).count();
    }
    assert!((seeds_at_home as i64 - 2_400).abs() < 173, "{seeds_at_home}");
    // Italy's last 16 is no draw: 1 v 16, 2 v 15, ..., the lower number at home; in the
    // semi-finals 1 v 4 and 2 v 3 with the lower number at home in the second leg.
    let number = |team: TeamId| team.0 - 99;
    assert_eq!(draws(crate::ITALY, 3, &[16], 1)[0].iter().map(|&(a, b)| (number(a), number(b))).collect::<Vec<_>>(),
        (1..=8).map(|k| (k, 17 - k)).collect::<Vec<_>>());
    assert_eq!(draws(crate::ITALY, 5, &[4], 1)[0].iter().map(|&(a, b)| (number(a), number(b))).collect::<Vec<_>>(), [(4, 1), (3, 2)]);
}

/// Every round has the clubs its ties need, also when second teams, which may not enter, hold
/// places in a division: here one and two clubs fewer in each. Italy's numbers go to 44
/// exactly: with 19 first teams in Serie B they are 20 + 19 + the first 5 of Serie C.
#[test]
fn second_teams_leave_no_place_empty() {
    for (pack, club) in [(crate::ITALY, 301), (crate::SPAIN, 201), (crate::GERMANY, 401)] {
        let world = new_world(pack, club, 1);
        let cup = world.national_cup().unwrap();
        for (tier, fewer) in [(2, 0), (2, 1), (2, 2), (3, 1), (3, 2)] {
            let mut ranks = world.cup_ranks(cup, cups::OPENING).unwrap();
            let size = ranks.values().filter(|rank| rank.0 == tier).count();
            ranks.retain(|_, rank| rank.0 != tier || rank.1 < size - fewer);
            let entries = world.cup_entries(cup, cups::OPENING + 1, &ranks).unwrap();
            let (mut held, mut seen) = (0, BTreeSet::new());
            for (rule, new) in cup.rounds.iter().zip(&entries) {
                assert!(new.iter().all(|&team| seen.insert(team)), "{} twice", rule.title);
                held += new.len();
                // A tie puts one club out, and nobody is in two.
                let ties = held - rule.left;
                assert!(ties > 0 && 2 * ties <= held, "{tier} {fewer} {}: {held} clubs", rule.title);
                held = rule.left;
            }
            assert_eq!(held, 1);
            if pack == crate::ITALY {
                let third: Vec<usize> = entries[0].iter().map(|t| ranks[t]).filter(|r| r.0 == 3).map(|r| r.1).collect();
                let extra = if tier == 2 { fewer } else { 0 };
                assert_eq!((entries[0].len(), third), (44, (0..4 + extra).collect()));
            }
        }
    }
}

/// Play `SEASONS` seasons (default 3) of `PACK` (default every country) with the cups on, and
/// hold each season to the rules: 2ᵏ winners, each club once a round, every tie won, rest
/// for all, nobody after the season's end, and every league match played. Prints each cup.
#[test]
#[ignore]
fn diag_cup_seasons() {
    let seasons: u32 = std::env::var("SEASONS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
    let seed: u64 = std::env::var("SEED").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
    let only = std::env::var("PACK").ok();
    let workers = std::env::var("WORKERS").ok().and_then(|v| v.parse().ok()).map_or(WorkerCount::ONE, crate::world::WorkerCount);
    for (pack, club) in PACKS.into_iter().filter(|(pack, _)| only.as_deref().is_none_or(|only| only == *pack)) {
        let mut world = World::new_league(pack, seed, TeamId(club), MatchEngine::V2).unwrap();
        let cups = std::env::var("CUPS").as_deref() != Ok("0");
        Systems { cups, contracts: true, development: true, sackings: false, ..Systems::new_career(MatchEngine::V2) }
            .enable(&mut world).unwrap();
        for season in 0..seasons {
            if season > 0 {
                world.advance(Until::FullTime, workers).unwrap();
            }
            let mut moved = 0;
            while !world.season_ended() {
                if let Some(view) = world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    world.submit_lineup(fixture.id, lineup).unwrap();
                }
                let times: BTreeMap<EventId, SimInstant> = world.calendar.iter().map(|e| (e.id, e.at)).collect();
                world.advance(Until::FullTime, workers).unwrap();
                moved += world.calendar.iter().filter(|e| times.get(&e.id).is_some_and(|&at| at != e.at)).count();
            }
            world.check().unwrap();
            world.validate_editions().unwrap();
            if cups {
                check_season(&world, moved);
            }
            println!("  {pack} {}: mean level by division, the pool last: {}", world.cup_season(), levels(&world));
        }
    }
}

/// The season's one-leg ties at the lower or higher club, by how many divisions lay between
/// them: won by the lower, by the higher.
pub(in crate::world) fn upsets(world: &World) -> [[u32; 2]; 3] {
    let (cup, year) = (world.national_cup().unwrap(), world.cup_season());
    let edition = world.cup_edition(year).unwrap();
    let tiers = world.cup_tiers(year);
    let pool = tiers.values().max().unwrap() + 1;
    let tier = |team: TeamId| tiers.get(&team).copied().unwrap_or(pool);
    let mut gaps = [[0; 2]; 3];
    for (round, _) in (0_u8..).zip(cup.rounds).filter(|(_, rule)| !rule.neutral && rule.legs.len() == 1) {
        for (place, f, _) in ties(world, round) {
            let Some(winner) = world.tie_winner(&(place.id(edition.block()), f)) else { continue };
            let loser = if winner == f.home { f.away } else { f.home };
            let gap = usize::from(tier(winner).abs_diff(tier(loser)));
            if gap > 0 {
                gaps[gap.min(3) - 1][usize::from(tier(winner) < tier(loser))] += 1;
            }
        }
    }
    gaps
}

/// The mean level of each division's clubs, by the public's estimates.
pub(in crate::world) fn levels(world: &World) -> String {
    let tiers = world.cup_tiers(world.cup_season());
    let clubs = world.matchday.as_ref().unwrap().clubs.keys().copied().collect();
    let mut by_tier: BTreeMap<u8, Vec<f64>> = BTreeMap::new();
    for (team, level) in world.pool_levels(&clubs, world.now).unwrap() {
        by_tier.entry(tiers.get(&team).copied().unwrap_or(u8::MAX)).or_default().push(level);
    }
    by_tier.values().map(|all| format!("{:.1}", all.iter().sum::<f64>() / all.len() as f64)).collect::<Vec<_>>().join(" ")
}

/// Every rule of a finished season's cup.
fn check_season(world: &World, moved: usize) {
    let cup = world.national_cup().unwrap();
    let year = world.cup_season();
    let edition = world.cup_edition(year).unwrap();
    let end = calendar::instant(day(year + 1, 7, 1).and_hms_opt(0, 0, 0).unwrap());
    assert!(edition.events.iter().all(|e| !matches!(e.kind, EventKind::Fixture(_)) || (world.results.contains_key(&e.id) && e.at < end)));
    let tiers = world.cup_tiers(year);
    let first = if year == cups::OPENING { cup.opening.round } else { 0 };
    let mut left: Option<BTreeSet<TeamId>> = None;
    let (mut extra, mut shootouts, mut upsets) = (0, 0, 0);
    let mut late: BTreeMap<&str, usize> = BTreeMap::new();
    let gaps = self::upsets(world);
    let pool = tiers.values().max().unwrap() + 1;
    for (round, rule) in (0_u8..).zip(cup.rounds).skip(usize::from(first)) {
        let played = ties(world, round);
        let mut winners = BTreeSet::new();
        let mut clubs = BTreeSet::new();
        for (place, f, at) in &played {
            if (at.to_london().date() - rule.legs[usize::from(place.leg)].date(year)).num_days() > 3 {
                *late.entry(rule.name).or_default() += 1;
            }
            if place.leg == 0 {
                assert!(clubs.insert(f.home) && clubs.insert(f.away), "{} twice", rule.title);
            }
            let decided = world.tie_winner(&(place.id(edition.block()), *f));
            assert_eq!(decided.is_some(), usize::from(place.leg) + 1 == rule.legs.len());
            if let Some(winner) = decided {
                winners.insert(winner);
                let how = world.matchday.as_ref().unwrap().played[&place.id(edition.block())].knockout().unwrap();
                assert!(!how.extra_time || rule.level == crate::v2::Level::ExtraTime, "{} has no extra time", rule.title);
                extra += usize::from(how.extra_time);
                shootouts += usize::from(how.shootout.is_some());
                let loser = if winner == f.home { f.away } else { f.home };
                let tier = |team: TeamId| tiers.get(&team).copied().unwrap_or(pool);
                upsets += usize::from(tier(winner) > tier(loser));
                // The winner over two legs scored more in all, or won on penalties.
                if place.leg == 1 && how.shootout.is_none() {
                    let score = |leg: u8| world.results[&Place { leg, ..*place }.id(edition.block())].score;
                    let (one, two) = (score(0), score(1));
                    let (home, away) = (one.away + two.home, one.home + two.away);
                    assert_eq!(winner == f.home, home > away, "{} {home}-{away}", rule.title);
                }
            }
        }
        assert_eq!(winners.len(), played.len() / rule.legs.len());
        // The winners and the clubs without a tie are what the round leaves.
        if let Some(before) = &left {
            assert!(clubs.is_subset(before) || !rule.enter.is_empty(), "{}: clubs from nowhere", rule.title);
        }
        let ranks = world.cup_ranks(cup, year).unwrap();
        if round > first || cup.opening.ties.is_empty() || year > cups::OPENING {
            let field = world.cup_field(cup, year, round, &ranks).unwrap();
            assert_eq!(world.left_after(cup, edition, round, &field).len(), rule.left, "{}", rule.title);
        }
        let through = if left.is_none() && year == cups::OPENING && !cup.opening.ties.is_empty() {
            cup.opening.through.iter().map(|&(_, id)| TeamId(id)).collect()
        } else {
            let field = world.cup_field(cup, year, round, &ranks).unwrap();
            field.into_keys().filter(|team| !clubs.contains(team)).collect::<BTreeSet<_>>()
        };
        left = Some(winners.into_iter().chain(through).collect());
    }
    let honours = world.cup_honours(year as u16);
    let national = honours.last().unwrap();
    let name = |team| world.known_as(team);
    // No player took part in a match he was suspended for, as his competition counts it.
    let history = world.history();
    let state = world.matchday.as_ref().unwrap();
    let (mut banned, mut released) = ([0; 3], 0);
    for event in edition.events {
        let (EventKind::Fixture(f), Some(played)) = (event.kind, state.played.get(&event.id)) else { continue };
        for club in [f.home, f.away] {
            let out = history.suspended(club, kickoff(event.at));
            for a in played.appearances.iter().filter(|a| a.team == club && out.contains_key(&a.person)) {
                // The one exception: a squad without a goalkeeper or 13 outfielders to pick
                // from gets its suspended men back last (`World::injured`).
                let keeper = |id| state.players[&id].position == crate::Position::Goalkeeper;
                let ready = state.players.values().filter(|p| {
                    keeper(p.id) == keeper(a.person) && state.team_at(p.id, kickoff(event.at)) == club && !out.contains_key(&p.id)
                        && !history.spells(p.id, kickoff(event.at), &world.rng).iter().any(|spell| spell.covers(kickoff(event.at)))
                }).count();
                let needed = if keeper(a.person) { 1 } else { 13 };
                assert!(ready < needed, "{:?} of {} played {:?} while banned, with {ready} others", a.person, name(club), event.id);
                released += 1;
            }
            banned[if league::cup_stage(event.id).is_some() { 1 } else { 2 * usize::from(Place::of(event.id).is_some()) }] += out.len();
        }
    }
    println!("  suspended in the league, the FA Cup and the {}: {banned:?}, {released} played in a crisis", cup.name);
    println!(
        "{} {year}: {} beat {} (division {}); {extra} in extra time, {shootouts} shootouts, {upsets} lower winners, by gap {gaps:?}; {moved} league matches moved, ties late {late:?}, shortest rest {} h",
        cup.name, name(national.winner), name(national.finalist), tiers.get(&national.winner).copied().unwrap_or(9),
        shortest_rest(world, SimInstant::from_seconds(0)),
    );
}

/// Which of UEFA's midweeks (the Tuesdays of 2026/27's three competitions, and the same weeks
/// a year on) the top division or its cup is on, for the European competitions to come.
#[test]
#[ignore = "a reading of the calendars: --nocapture"]
fn diag_uefa_midweeks() {
    let weeks = [
        (2026, 9, 8), (2026, 9, 15), (2026, 10, 13), (2026, 10, 20), (2026, 11, 3), (2026, 11, 24), (2026, 12, 8), (2026, 12, 15),
        (2027, 1, 19), (2027, 1, 26), (2027, 2, 16), (2027, 2, 23), (2027, 3, 9), (2027, 3, 16), (2027, 4, 6), (2027, 4, 13),
        (2027, 4, 27), (2027, 5, 4),
    ];
    for (pack, club) in PACKS {
        let world = new_world(pack, club, 1);
        let cup = world.national_cup().unwrap();
        for (year, first) in [(2026, world.now()), (2027, SimInstant::from_seconds(0))] {
            let league: Vec<NaiveDate> = if year == 2026 {
                world.calendar.iter().filter(|e| league::division_of(e.id) == Some(1) && e.at > first)
                    .map(|e| kickoff(e.at).to_london().date()).collect()
            } else {
                let count = if matches!(pack, "germany" | "france" | "turkey") { 34 } else { 38 };
                let days = cup.days(year, 1);
                let rounds = if pack.starts_with("england") { calendar::rounds(year, count) } else { calendar::rounds_off_the_cup(year, count, &days) };
                rounds.unwrap().iter().map(|round| round.core.date()).collect()
            };
            let ties: Vec<(NaiveDate, &str)> = cup.rounds.iter()
                .flat_map(|round| round.legs.iter().map(|leg| (leg.date(year), round.name))).collect();
            let taken: Vec<String> = weeks.iter().filter_map(|&(y, m, d)| {
                let tuesday = day(y, m, d) + Duration::days(364 * i64::from(year - 2026));
                let midweek = |date: &NaiveDate| (0..=2).contains(&(*date - tuesday).num_days());
                let games = league.iter().filter(|date| midweek(date)).count();
                let rounds: Vec<&str> = ties.iter().filter(|(date, _)| midweek(date)).map(|(_, name)| *name).collect();
                (games > 0 || !rounds.is_empty()).then(|| {
                    let what = if year == 2026 { format!("{games} league matches") } else { format!("{games} league rounds") };
                    format!("{} ({}{})", tuesday.format("%-d %b"), if games > 0 { what } else { String::new() }, rounds.join(", "))
                })
            }).collect();
            println!("{pack} {year}: {} of {} midweeks taken: {}", taken.len(), weeks.len(), taken.join("; "));
        }
    }
}
