//! League-level behaviour of generated squads and the v1 shot model.

use std::collections::BTreeMap;

use sim_core::{
    EventId, PersonId, Position, SimInstant, Substitution, TeamId, Until, WorkerCount, World,
    WorldError,
    calibration::{TARGETS, calibrate_premier_league, play_out},
    v2::career::MatchEngine,
};

const ARSENAL: TeamId = TeamId(102);

#[test]
fn pooled_seasons_meet_the_calibration_targets() {
    let report = calibrate_premier_league(500, 20, "4".parse().unwrap(), MatchEngine::V1).unwrap();
    assert_eq!(report.matches, 20 * 350);
    let shots = report.shots_per_match();
    assert!((22.0..30.0).contains(&shots), "shots per match {shots}");
    for target in TARGETS {
        let value = report.value(target.metric);
        assert!(target.passes(value), "{}: {value} vs {}", target.metric.label(), target.real);
    }
}

#[test]
fn generated_squads_follow_the_club_strength_priors() {
    let world = World::new_premier_league(3, ARSENAL, MatchEngine::V1).unwrap();
    let state = world.matchday().unwrap();
    let mut by_club: BTreeMap<TeamId, Vec<u8>> = BTreeMap::new();
    for player in state.players.values() {
        assert!((1..=20).contains(&player.ability));
        assert!(player.estimate.abs_diff(player.ability) <= 2, "{player:?}");
        by_club.entry(player.team).or_default().push(player.ability);
    }
    assert_eq!(by_club.len(), 20);
    let mean = |team: u64| {
        let abilities = &by_club[&TeamId(team)];
        abilities.iter().map(|&a| f64::from(a)).sum::<f64>() / abilities.len() as f64
    };
    // Arsenal and Manchester City (the strongest priors) are well above the three
    // promoted clubs (Coventry, Hull, Ipswich).
    for strong in [102, 115] {
        for promoted in [107, 111, 112] {
            assert!(mean(strong) > mean(promoted) + 1.5, "{strong} vs {promoted}");
        }
    }
    let names: std::collections::BTreeSet<_> =
        state.players.values().map(|player| player.name.as_str()).collect();
    assert_eq!(names.len(), state.players.len(), "every generated name is unique");
}

#[test]
fn suggested_elevens_start_the_strongest_players() {
    for team in (101..=120).map(TeamId) {
        let world = World::new_premier_league(11, team, MatchEngine::V1).unwrap();
        let state = world.matchday().unwrap();
        let lineup = world.matchday_view().unwrap().unwrap().lineup.unwrap();
        let starters = lineup
            .starters
            .iter()
            .map(|id| f64::from(state.players[id].estimate))
            .sum::<f64>()
            / 11.0;
        let outfield_bench: Vec<_> = lineup
            .bench
            .iter()
            .map(|id| &state.players[id])
            .filter(|player| player.position != Position::Goalkeeper)
            .collect();
        let bench = outfield_bench.iter().map(|p| f64::from(p.estimate)).sum::<f64>()
            / outfield_bench.len() as f64;
        assert!(starters > bench, "{team:?}: XI {starters} bench {bench}");
    }
}

/// A world at Arsenal's first simulated match with the suggested sheet submitted.
fn at_first_match(seed: u64) -> (World, EventId) {
    let mut world = World::new_premier_league(seed, ARSENAL, MatchEngine::V1).unwrap();
    world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
    let view = world.matchday_view().unwrap().unwrap();
    let fixture = view.next_fixture.unwrap().id;
    world.submit_lineup(fixture, view.lineup.unwrap()).unwrap();
    (world, fixture)
}

#[test]
fn watching_every_stop_matches_skipping_to_full_time() {
    let play = |watch: bool| {
        let (mut world, fixture) = at_first_match(42);
        if watch {
            for minute in [45, 60, 70, 80] {
                let report = world.advance(Until::NextStop, WorkerCount::ONE).unwrap();
                assert_eq!(report.paused, Some(fixture));
                let paused = world.matchday_view().unwrap().unwrap().paused.unwrap();
                assert_eq!(paused.minute, minute);
            }
        }
        world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
        world.check().unwrap();
        (world.matchday().unwrap().played[&fixture].clone(), world.state_hash())
    };
    assert_eq!(play(true), play(false));
}

#[test]
fn changes_at_a_stop_set_minutes_and_respect_the_windows() {
    let (mut world, fixture) = at_first_match(7);
    let sheet = world.matchday().unwrap().lineups[&fixture].lineup.clone();
    let state = world.matchday().unwrap();
    let outfield = |ids: &[PersonId]| -> Vec<PersonId> {
        ids.iter()
            .copied()
            .filter(|id| state.players[id].position != Position::Goalkeeper)
            .collect()
    };
    let (starters, bench) = (outfield(&sheet.starters), outfield(&sheet.bench));
    let change = |off: usize, on: usize| Substitution {
        off: starters[off],
        on: bench[on],
        second: 0,
    };
    for (minute, index) in [(60, 0), (70, 1), (80, 2)] {
        while world.matchday_view().unwrap().unwrap().paused.map(|p| p.minute) != Some(minute) {
            world.advance(Until::NextStop, WorkerCount::ONE).unwrap();
        }
        world.substitute(fixture, change(index, index)).unwrap();
    }
    // A substitute who has already come on cannot be used again. A fourth change at 80′
    // shares that stop's window, so it is allowed.
    assert!(matches!(
        world.substitute(fixture, change(3, 0)),
        Err(WorldError::InvalidSubstitution(_))
    ));
    world.substitute(fixture, change(3, 3)).unwrap();
    let paused = world.matchday_view().unwrap().unwrap().paused.unwrap();
    assert_eq!((paused.used, paused.windows_used), (4, 3));
    let report = &paused.report;
    assert!(report.players.iter().any(|p| p.line.person == starters[0] && !p.line.on_pitch));
    world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
    world.check().unwrap();
    let played = &world.matchday().unwrap().played[&fixture];
    let minutes = |person| {
        played.appearances.iter().find(|a| a.person == person).unwrap().minutes
    };
    assert_eq!((minutes(starters[0]), minutes(bench[0])), (60, 30));
    assert_eq!((minutes(starters[2]), minutes(bench[2])), (80, 10));
    let ours: u32 = played
        .appearances
        .iter()
        .filter(|a| a.team == ARSENAL)
        .map(|a| u32::from(a.minutes))
        .sum();
    assert_eq!(ours, 990);
}

#[test]
fn a_season_is_identical_however_far_each_advance_reaches() {
    let (mut stepped, _) = at_first_match(9);
    let (mut leaping, _) = at_first_match(9);
    for world in [&mut stepped, &mut leaping] {
        world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
    }
    // Step through the next month a day at a time on one copy and in one call on the other,
    // submitting the sheet whenever a deadline stops the advance.
    let finish = stepped.now().seconds() + 30 * 86_400;
    let run = |world: &mut World, step: i64| {
        while world.now().seconds() < finish {
            let view = world.matchday_view().unwrap().unwrap();
            if view.at_deadline && !view.sheet_submitted {
                world.submit_lineup(view.next_fixture.unwrap().id, view.lineup.unwrap()).unwrap();
            }
            let target = (world.now().seconds() + step).min(finish);
            world
                .advance(Until::Instant(SimInstant::from_seconds(target)), WorkerCount::ONE)
                .unwrap();
        }
    };
    run(&mut stepped, 86_400);
    run(&mut leaping, 30 * 86_400);
    assert_eq!(stepped.state_hash(), leaping.state_hash());
}

#[test]
fn a_season_is_identical_across_worker_counts() {
    let season = |workers: &str| {
        let mut world = World::new_premier_league(5, ARSENAL, MatchEngine::V1).unwrap();
        play_out(&mut world, workers.parse().unwrap()).unwrap();
        world.check().unwrap();
        world.state_hash()
    };
    assert_eq!(season("1"), season("4"));
}

#[test]
fn injured_players_cannot_be_named_and_early_sheets_go_stale() {
    let mut world = World::new_premier_league(4, ARSENAL, MatchEngine::V1).unwrap();
    let (mut stale, mut refused) = (0, 0);
    while !world.season_ended() {
        let view = world.matchday_view().unwrap().unwrap();
        if let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
            && view.paused.is_none()
        {
            stale += usize::from(view.sheet_stale);
            let kickoff: SimInstant = fixture.kickoff.parse().unwrap();
            let hurt: Vec<_> = view
                .players
                .iter()
                .filter(|p| {
                    p.injury
                        .as_ref()
                        .is_some_and(|injury| injury.back.parse::<SimInstant>().unwrap() > kickoff)
                })
                .collect();
            if !view.sheet_submitted
                && (1..=4).contains(&hurt.len())
                && hurt[0].position != Position::Goalkeeper
            {
                let mut named = lineup.clone();
                named.bench.pop();
                named.bench.push(hurt[0].id);
                assert!(matches!(
                    world.submit_lineup(fixture.id, named),
                    Err(WorldError::InvalidLineup(_))
                ));
                refused += 1;
            }
            if !view.sheet_submitted {
                // Submitted as early as possible, so later injuries can invalidate it.
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
        }
        world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
    }
    world.check().unwrap();
    assert!(refused > 3, "{refused} sheets refused");
    assert!(stale > 0, "no sheet went stale");
}
