use chrono::Weekday;

use super::*;
use crate::rng::Stream;
use crate::v2::career::MatchEngine;
use crate::{FixtureResult, RuleId, Score, Systems, Until, WorkerCount, calibration::play_out};

const WORLDS: [&str; 6] =
    [crate::ENGLAND_THREE, crate::GERMANY, crate::FRANCE, crate::SPAIN, crate::ITALY, crate::TURKEY];

fn opened(pack: &str, seed: u64) -> World {
    let managed = crate::league_clubs(pack).unwrap()[0].id;
    World::new_league(pack, seed, managed, MatchEngine::V2).unwrap()
}

/// Give every league match a score without playing it: a crowd reads the scores and nothing
/// else of a match. Home sides take 45 in 100, and 26 are drawn.
fn settle(world: &mut World, shift: u64) {
    let ids: Vec<EventId> = world.calendar.iter().filter(|e| league::division_of(e.id).is_some()).map(|e| e.id).collect();
    for id in ids {
        let roll = world.rng.stream(0x07ff, id.0, shift, 9).draw(0) % 100;
        let [home, away] = if roll < 45 { [2, 0] } else if roll < 71 { [1, 1] } else { [0, 1] };
        world.results.insert(id, FixtureResult { score: Score { home, away }, laws: RuleId(1) });
    }
}

fn draws(stream: Stream, n: u32) -> impl Iterator<Item = f64> {
    (0..n).map(move |k| hidden::normal(stream, k))
}

/// The mean and the variance of one match's crowd when the log of demand is normal about
/// `middle`, by the closed form: the square of a lognormal is one too, about twice the middle.
fn moments(middle: f64, noise: f64, seats: f64) -> [f64; 2] {
    let mean = crowds::mean_crowd(middle, noise, seats);
    let square = crowds::mean_crowd(2.0 * middle, 2.0 * noise, seats * seats);
    [mean, square - mean * mean]
}

/// A season in each country gives every club the gate it came with. The spread of a season's
/// mean is worked out from the closed form, visitor by visitor, so each club's miss is known
/// in standard errors: none beyond 4.5, and their squares average 1 as a standard normal's
/// do (four standard errors of that mean, √(2/n)). A club that came with a gate from another
/// division is held to that gate moved.
#[test]
fn a_season_gives_each_club_its_usual_gate() {
    let mut squares = Vec::new();
    let mut bias = Vec::new();
    for pack in WORLDS {
        for seed in 1..=3 {
            let mut world = opened(pack, seed);
            settle(&mut world, 0);
            let year = season_of(world.now);
            let season = Season::of(&world, year).unwrap();
            for division in 1..=3 {
                let view = world.crowds(Some(year), division).unwrap();
                assert!(view.clubs.len() >= 18, "{pack} {division}");
                for club in &view.clubs {
                    let ground = season.grounds[&club.team];
                    let seats = f64::from(ground.capacity);
                    let noise = season.country.noise(division);
                    let host = season.host(club.team).unwrap();
                    let visits: Vec<f64> = season.visitors[&club.team].iter()
                        .map(|&away| host.league + season.visit(club.team, away, host.visitor)).collect();
                    let n = visits.len() as f64;
                    assert_eq!(visits.len(), club.matches as usize);
                    let (mean, variance) = visits.iter().map(|&m| moments(m, noise, seats))
                        .fold((0.0, 0.0), |sum, [m, v]| (sum.0 + m / n, sum.1 + v / n / n));
                    let target = usual(ground, division);
                    // The solver's own promise, to a part in a million, unless held full.
                    let held = host.league >= libm::log(seats) + 2.0 * noise - 1e-9;
                    assert!(held && mean <= target || (mean / target - 1.0).abs() < 1e-6, "{pack} {}", club.club);
                    let miss = (club.average - mean) / variance.sqrt();
                    assert!(miss.abs() < 4.5, "{pack} {}: {:.0} for {mean:.0}, {miss:.2} errors", club.club, club.average);
                    squares.push(miss * miss);
                    bias.push(club.average / mean - 1.0);
                }
            }
        }
    }
    let n = squares.len() as f64;
    let chi = squares.iter().sum::<f64>() / n;
    let bias = bias.iter().sum::<f64>() / n;
    println!("{n} club-seasons: mean square miss {chi:.3}, mean bias {bias:.5}");
    // Form and days add a little to the noise, and the held clubs' crowds are far from normal.
    assert!((chi - 1.0).abs() < 4.0 * (2.0 / n).sqrt() + 0.1, "{chi}");
    assert!(bias.abs() < 0.01, "{bias}");
}

/// Every club of every world has its ground, the pools too, and no ground is left over.
#[test]
fn every_club_has_a_ground() {
    let clubs: BTreeSet<TeamId> = WORLDS.into_iter()
        .flat_map(|pack| opened(pack, 1).matchday.unwrap().clubs.into_keys()).collect();
    assert_eq!(clubs, crowds::grounds().keys().copied().collect());
}

/// Over a country's opening calendar the days come to nothing, so they move a match and
/// leave the season's mean alone, to one per cent.
#[test]
fn the_days_cancel_over_a_season() {
    for pack in WORLDS {
        let world = opened(pack, 1);
        let mut days: BTreeMap<u8, Vec<f64>> = BTreeMap::new();
        let country = Season::of(&world, season_of(world.now)).unwrap().country;
        for event in &world.calendar {
            let Some(division) = league::division_of(event.id) else { continue };
            days.entry(division).or_default().push(country.day(kickoff(event.at).to_london().weekday()));
        }
        assert_eq!(days.len(), 3);
        for (division, days) in days {
            let mean = days.iter().sum::<f64>() / days.len() as f64;
            assert!(mean.abs() < 0.01, "{pack} {division}: {mean}");
        }
    }
    let spain = crowds::country("spain").unwrap();
    assert!((spain.day(Weekday::Mon) - spain.day(Weekday::Sat) + 0.079).abs() < 1e-12);
}

/// A crowd fits the ground, a bigger visitor never draws fewer, and neither does a derby.
#[test]
fn a_bigger_visitor_draws_no_fewer() {
    for pack in WORLDS {
        let mut world = opened(pack, 2);
        settle(&mut world, 0);
        let year = season_of(world.now);
        let season = Season::of(&world, year).unwrap();
        let mut by_size: Vec<(f64, TeamId)> = season.size.iter().map(|(&team, &size)| (size, team)).collect();
        by_size.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (&home, visitors) in season.visitors.iter().take(12) {
            let host = season.host(home).unwrap();
            let derby = |team: TeamId| season.derbies.contains(&(home, team));
            let visits: Vec<f64> = by_size.iter().filter(|(_, away)| *away != home && !derby(*away))
                .map(|&(_, away)| season.visit(home, away, host.visitor)).collect();
            assert!(visits.windows(2).all(|w| w[1] >= w[0]), "{pack} {home:?}");
            // Against the usual visitor nothing is added or taken.
            let sum: f64 = visitors.iter().map(|&away| {
                season.visit(home, away, host.visitor) - if derby(away) { crowds::DERBY } else { 0.0 }
            }).sum();
            assert!(sum.abs() < 1e-9, "{pack} {home:?}: {sum}");
        }
        for division in 1..=3 {
            for club in world.crowds(None, division).unwrap().clubs {
                let of = world.crowds_at(club.team, None).unwrap();
                assert!(of.matches.iter().all(|c| c.crowd > 0 && c.crowd <= c.capacity), "{}", club.club);
                let (best, worst) = (club.best.unwrap().crowd, club.worst.unwrap().crowd);
                assert!(f64::from(worst) <= club.average && club.average <= f64::from(best));
            }
        }
    }
    // Both of Sheffield's clubs, and no club of London's by its town alone.
    let world = opened(crate::ENGLAND_THREE, 1);
    let season = Season::of(&world, season_of(world.now)).unwrap();
    let named = |name: &str| world.matchday.as_ref().unwrap().clubs.values().find(|c| c.name == name).unwrap().id;
    let derby = |a, b| season.derbies.contains(&(named(a), named(b))) && season.derbies.contains(&(named(b), named(a)));
    assert!(derby("Sheffield United", "Sheffield Wednesday") && derby("Arsenal", "Tottenham Hotspur"));
    assert!(!derby("Millwall", "Barnet"));
}

/// Whatever happens after a kick-off, the crowd is the one that was there: other scores for
/// every later match, and for the match itself, and none at all for those to come.
#[test]
fn a_crowd_never_reads_a_later_match() {
    for pack in [crate::SPAIN, crate::TURKEY, crate::ENGLAND_THREE] {
        let (mut world, mut other) = (opened(pack, 3), opened(pack, 3));
        settle(&mut world, 0);
        settle(&mut other, 1);
        let league: Vec<(SimInstant, EventId)> = world.calendar.iter()
            .filter(|e| league::division_of(e.id).is_some()).map(|e| (e.at, e.id)).collect();
        for of in [league.len() / 5, league.len() / 2, league.len() - 5] {
            let (at, event) = league[of];
            let seen = world.crowd_of(event).unwrap();
            let mut later = opened(pack, 3);
            for &(end, id) in &league {
                if end <= kickoff(at) {
                    later.results.insert(id, world.results[&id]);
                } else {
                    later.results.insert(id, other.results[&id]);
                }
            }
            assert_eq!(later.crowd_of(event), Some(seen.clone()), "{pack}");
            later.results.retain(|&id, _| id == event || league.iter().any(|&(end, l)| l == id && end <= kickoff(at)));
            assert_eq!(later.crowd_of(event), Some(seen), "{pack}");
        }
        // Nobody has come to a match that has not been played.
        let fresh = opened(pack, 3);
        let next = league.iter().find(|(_, id)| !fresh.results.contains_key(id)).unwrap().1;
        assert_eq!(fresh.crowd_of(next), None);
    }
}

/// A club's pull starts where its data left it and wanders as measured. The first step has
/// Italy's deviation, 0.157. After many years the variance is that of the sum of the steps
/// with 0.64 of each left the year after: 0.157²/(1 − 0.64); and years one, two and three
/// apart differ by variances of 1 : 1.8 : 2.44, that is 1 + ρ and 1 + ρ + ρ².
#[test]
fn a_club_wanders_as_far_as_measured() {
    let italy = crowds::country("italy").unwrap();
    let rng = WorldRng::new(5);
    let clubs = 4_000u64;
    let at = |year: u16| -> Vec<f64> { (0..clubs).map(|t| drift(&rng, italy, TeamId(t), 2026, year)).collect() };
    let square = |xs: &[f64]| xs.iter().map(|x| x * x).sum::<f64>() / xs.len() as f64;
    // Four standard errors of a normal's variance over 4,000 clubs: 4·√(2/4000).
    let error = 4.0 * (2.0 / clubs as f64).sqrt();
    let close = |got: f64, want: f64| (got / want - 1.0).abs() < error;
    assert!(at(2026).iter().all(|&d| d == 0.0));
    assert!(close(square(&at(2027)), 0.157 * 0.157));
    let settled = at(2056);
    assert!(close(square(&settled), 0.157 * 0.157 / 0.36), "{}", square(&settled));
    let apart = |years: u16| {
        let then = at(2056 + years);
        square(&then.iter().zip(&settled).map(|(a, b)| a - b).collect::<Vec<_>>())
    };
    // 2(1 − ρ)·σ² with σ² = τ²/0.36 is 1.1111 τ².
    let one = 0.157 * 0.157 * 0.4 / 0.36;
    assert!(close(apart(1), one) && close(apart(2), 1.8 * one) && close(apart(3), 2.44 * one));
}

/// The left-over draws are a standard normal's, match by match.
#[test]
fn what_is_left_over_is_a_standard_normal() {
    let rng = WorldRng::new(9);
    let xs: Vec<f64> = (0..20_000).flat_map(|id| draws(rng.stream(CROWDS, id, 0, MATCH), 1)).collect();
    let n = xs.len() as f64;
    let mean = xs.iter().sum::<f64>() / n;
    let variance = xs.iter().map(|x| x * x).sum::<f64>() / n;
    assert!(mean.abs() < 4.0 / n.sqrt() && (variance - 1.0).abs() < 4.0 * (2.0 / n).sqrt(), "{mean} {variance}");
}

/// Seasons really played in England and Germany (ignored: minutes): every match has a crowd
/// that fits, finals are at Wembley, playoffs leave the segregated rows empty, and the
/// first season's crowds read the same after the others.
#[test]
#[ignore]
fn three_seasons_of_crowds_stay_as_they_were() {
    for pack in [crate::ENGLAND_THREE, crate::GERMANY] {
        let mut world = opened(pack, 6);
        Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
        let mut given: BTreeMap<EventId, Crowd> = BTreeMap::new();
        for _ in 0..3 {
            play_out(&mut world, WorkerCount::all()).unwrap();
            let fixtures: Vec<(EventId, Fixture)> = world.calendar.iter().filter_map(|e| match e.kind {
                EventKind::Fixture(f) if world.results.contains_key(&e.id) => Some((e.id, f)),
                _ => None,
            }).collect();
            let year = season_of(SimInstant::from_seconds(world.now.seconds() - 86_400 * 7));
            let clubs: BTreeSet<TeamId> = fixtures.iter().flat_map(|(_, f)| [f.home, f.away]).collect();
            let mut now = BTreeMap::new();
            for back in 2026..=year {
                for &team in &clubs {
                    if let Ok(view) = world.crowds_at(team, Some(back)) {
                        now.extend(view.matches.into_iter().map(|c| (c.event, c)));
                    }
                }
            }
            assert_eq!(now.len(), fixtures.len(), "{pack}: a match without a crowd");
            for (event, crowd) in &given {
                assert_eq!(now.get(event), Some(crowd), "{pack}");
            }
            for crowd in now.values() {
                let most = if crowd.round.is_some() && league::cup_stage(crowd.event).is_none() { crowds::SEGREGATED } else { 1.0 };
                assert!(crowd.crowd > 0 && crowd.fill <= most, "{crowd:?}");
                assert_eq!(crowd.neutral && pack == crate::ENGLAND_THREE, crowd.ground == "Wembley Stadium");
            }
            if pack == crate::ENGLAND_THREE {
                // A final a division with playoffs, and the cup's three matches there.
                let finals = now.values().filter(|c| c.neutral && season_of(c.kickoff) == year).count();
                assert_eq!(finals, 5);
            }
            // One match asked for alone is the match of the club's list.
            for crowd in now.values().step_by(97) {
                assert_eq!(world.crowd_of(crowd.event).as_ref(), Some(crowd));
            }
            given = now;
            world.advance(Until::NextStop, WorkerCount::all()).unwrap();
        }
    }
}

/// Measures the crowds against the figures they were not fitted on (ignored diagnostic): the
/// mean gate as a share of the season's best, the share of matches sold out, the spread of a
/// club's crowds, and how full each division is.
#[test]
#[ignore]
fn diag_crowds() {
    for pack in WORLDS {
        for division in 1..=3 {
            let (mut shares, mut fills, mut full, mut spreads) = (vec![], vec![], vec![], vec![]);
            for seed in 1..=4 {
                let mut world = opened(pack, seed);
                settle(&mut world, 0);
                for club in world.crowds(None, division).unwrap().clubs {
                    shares.push(club.average / f64::from(club.best.as_ref().unwrap().crowd));
                    fills.push(club.fill);
                    full.push(f64::from(club.full) / f64::from(club.matches));
                    if club.fill < 0.9 {
                        let logs: Vec<f64> = world.crowds_at(club.team, None).unwrap().matches.iter()
                            .map(|c| f64::from(c.crowd).ln()).collect();
                        let mean = logs.iter().sum::<f64>() / logs.len() as f64;
                        spreads.push((logs.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (logs.len() - 1) as f64).sqrt());
                    }
                }
            }
            let mean = |xs: &[f64]| xs.iter().sum::<f64>() / xs.len().max(1) as f64;
            println!("{pack} {division}: mean of best {:.3}, fill {:.3}, sold out {:.3}, spread {:.3}",
                mean(&shares), mean(&fills), mean(&full), mean(&spreads));
        }
    }
}
