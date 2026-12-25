use sim_core::{
    EventKind, TeamId, Until, World, calibration::{league_targets, play_out},
    league_clubs, league_names, v2::career::MatchEngine,
};

#[test]
fn fresh_packs_have_distinct_team_ids_and_only_seed_opening_scores() {
    let mut ids = std::collections::BTreeSet::new();
    for (name, size, opening) in [
        ("premier-league", 20, 30),
        ("la-liga", 20, 41),
        ("serie-a", 20, 30),
        ("bundesliga", 18, 18),
        ("ligue-1", 18, 27),
        ("super-lig", 18, 36),
    ] {
        let clubs = league_clubs(name).unwrap();
        assert_eq!(clubs.len(), size);
        assert!(clubs.iter().all(|c| ids.insert(c.id)));
        assert_eq!(league_targets(name).unwrap().len(), 7);
        let world = World::new_league(name, 17, clubs[0].id, MatchEngine::V2).unwrap();
        assert_eq!(world.results().len(), opening);
        let fixtures = world.calendar().iter().filter(|e| matches!(e.kind, EventKind::Fixture(_)));
        assert_eq!(fixtures.clone().count(), size * (size - 1));
        for event in fixtures {
            assert_eq!(world.results().contains_key(&event.id), event.at <= world.now());
        }
    }
    assert_eq!(ids.len(), 114);
    assert!(World::new_league("bundesliga", 17, TeamId(102), MatchEngine::V2).is_err());
    assert!(league_clubs("unknown").is_err());
}

#[test]
fn every_expansion_pack_plays_through_rollover() {
    let workers = "4".parse().unwrap();
    for pack in league_names().filter(|p| *p != sim_core::PREMIER_LEAGUE) {
        let clubs = league_clubs(pack).unwrap();
        let n = clubs.len() * (clubs.len() - 1);
        let mut world = World::new_league(pack, 1, clubs[0].id, MatchEngine::V1).unwrap();
        play_out(&mut world, workers).unwrap();
        assert_eq!(world.results().len(), n);
        world.advance(Until::NextStop, workers).unwrap();
        assert!(!world.season_ended());
        let fixtures = world.calendar().iter().filter(|e| {
            e.at > world.now() && matches!(e.kind, EventKind::Fixture(_))
        });
        assert_eq!(fixtures.clone().count(), n);
        if pack == "serie-a" {
            for shared in [["MIL", "INT"], ["ROM", "LAZ"]] {
                let ids = shared.map(|code| clubs.iter().find(|c| c.code == code).unwrap().id);
                let mut days = std::collections::BTreeSet::new();
                for event in fixtures.clone() {
                    if let EventKind::Fixture(f) = event.kind
                        && ids.contains(&f.home)
                    {
                        assert!(days.insert(event.at.seconds() / 86400));
                    }
                }
                assert_eq!(days.len(), 38);
            }
        }
        assert_eq!(world.results().len(), n);
    }
}

/// M4c P2: three played divisions over a Regionalliga pool, on one scale.
#[test]
fn the_german_world_has_three_divisions_and_a_pool() {
    let clubs = league_clubs(sim_core::GERMANY).unwrap();
    assert_eq!(clubs.len(), 18 + 18 + 20);
    let third = clubs.iter().find(|club| club.id.0 > 4300).unwrap().id;
    let world = World::new_league(sim_core::GERMANY, 17, third, MatchEngine::V2).unwrap();
    assert_eq!(world.managed_division(), 3);
    let fixtures = world.calendar().iter().filter(|e| matches!(e.kind, EventKind::Fixture(_)));
    assert_eq!(fixtures.count(), 306 + 306 + 380);
    let tables: Vec<_> = (1..=3).map(|tier| world.division_table(tier).unwrap().len()).collect();
    assert_eq!(tables, [18, 18, 20]);
    let state = world.matchday().unwrap();
    assert_eq!(state.clubs.len(), 80);
    let level = |range: std::ops::Range<u64>| {
        let players: Vec<_> = state.players.values().filter(|p| range.contains(&p.team.0)).collect();
        players.iter().map(|p| f64::from(p.ability)).sum::<f64>() / players.len() as f64
    };
    let levels = [level(401..419), level(4201..4219), level(4301..4321), level(4401..4425)];
    assert!(levels.windows(2).all(|pair| pair[0] > pair[1] + 0.5), "levels {levels:?}");
    assert_eq!(world.board().unwrap().len(), 56);
}

/// M4c P3: Ligues 1, 2 and 3 over a National 1 pool.
#[test]
fn the_french_world_has_three_divisions_and_a_pool() {
    let clubs = league_clubs(sim_core::FRANCE).unwrap();
    assert_eq!(clubs.len(), 3 * 18);
    let world = World::new_league(sim_core::FRANCE, 17, TeamId(5201), MatchEngine::V2).unwrap();
    assert_eq!(world.managed_division(), 2);
    let fixtures = world.calendar().iter().filter(|e| matches!(e.kind, EventKind::Fixture(_)));
    assert_eq!(fixtures.count(), 3 * 306);
    assert!((1..=3).all(|tier| world.division_table(tier).unwrap().len() == 18));
    assert_eq!(world.matchday().unwrap().clubs.len(), 78);
}

/// M4c P4 to P6: Spain's, Turkey's and Italy's third divisions play in groups, each with its
/// own fixtures and table; an odd-sized group's clubs each have two weeks off.
#[test]
fn three_countries_play_their_third_divisions_in_groups() {
    for (pack, managed, sizes, groups, pool, opening) in [
        (sim_core::SPAIN, TeamId(2321), [20, 22, 40], &[20, 20][..], 40, 41 + 44 + 40),
        (sim_core::TURKEY, TeamId(6319), [18, 20, 35], &[18, 17], 24, 36 + 60 + 17),
        (sim_core::ITALY, TeamId(3321), [20, 20, 60], &[20, 20, 20], 36, 30 + 30 + 90),
    ] {
        assert_eq!(league_clubs(pack).unwrap().len(), sizes.iter().sum::<usize>());
        let world = World::new_league(pack, 17, managed, MatchEngine::V2).unwrap();
        assert_eq!(world.managed_division(), 3);
        assert_eq!(world.results().len(), opening);
        let tables: Vec<_> = (1..=3).map(|tier| world.division_table(tier).unwrap().len()).collect();
        assert_eq!(tables, sizes);
        assert_eq!([1, 2, 3, 4].map(|tier| world.groups(tier)), [1, 1, groups.len() as u8, 0]);
        let groups_now: Vec<_> =
            (0..groups.len() as u8).map(|group| world.group_table(3, group).unwrap()).collect();
        assert_eq!(groups_now.iter().map(Vec::len).collect::<Vec<_>>(), groups);
        // The manager sees his own group.
        let view = world.matchday_view().unwrap().unwrap();
        let teams = |table: &[sim_core::Standing]| table.iter().map(|row| row.team).collect::<Vec<_>>();
        assert_eq!(teams(&view.standings), teams(&groups_now[1]));
        assert!(world.group_name(3, 1).is_some() && world.group_name(1, 0).is_none());
        let fixtures = world.calendar().iter().filter(|e| matches!(e.kind, EventKind::Fixture(_)));
        let games = |n: usize| n * (n - 1);
        assert_eq!(fixtures.count(), games(sizes[0]) + games(sizes[1]) + groups.iter().map(|&n| games(n)).sum::<usize>());
        assert_eq!(world.matchday().unwrap().clubs.len(), sizes.iter().sum::<usize>() + pool);
        // Boards rank and target a club within its own group.
        let boards = world.board().unwrap();
        assert_eq!(boards.len(), sizes.iter().sum::<usize>());
        assert!(boards.iter().all(|board| board.rank <= 22 && board.target <= 22));
    }
}

#[test]
fn the_english_world_has_two_divisions_and_a_pool() {
    let clubs = league_clubs(sim_core::ENGLAND).unwrap();
    assert_eq!(clubs.len(), 44, "both divisions are selectable; the pool is not");
    let code = |c: &str| clubs.iter().find(|club| club.code == c).unwrap().id;
    let world = World::new_league(sim_core::ENGLAND, 17, code("LEE"), MatchEngine::V2).unwrap();
    assert_eq!(world.results().len(), 30 + 66);
    let fixtures = world.calendar().iter().filter(|e| matches!(e.kind, EventKind::Fixture(_)));
    assert_eq!(fixtures.count(), 380 + 552);
    assert_eq!(world.managed_division(), 1);
    let top = world.division_table(1).unwrap();
    let second = world.division_table(2).unwrap();
    assert_eq!((top.len(), second.len()), (20, 24));
    assert!(top.iter().all(|row| row.played == 3));
    assert_eq!(second.iter().map(|row| row.played).sum::<u32>(), 2 * 66);
    assert!(top.iter().all(|a| second.iter().all(|b| a.team != b.team)));
    let state = world.matchday().unwrap();
    assert_eq!(state.clubs.len(), 68);
    // Pool clubs have squads, and the world's clubs sit on one scale: the Premier League
    // is stronger than the Championship, which is stronger than the pool.
    let level = |range: std::ops::Range<u64>| {
        let players: Vec<_> = state.players.values().filter(|p| range.contains(&p.team.0)).collect();
        players.iter().map(|p| f64::from(p.ability)).sum::<f64>() / players.len() as f64
    };
    let (pl, ch, pool) = (level(101..121), level(701..725), level(801..825));
    assert!(pl > ch + 1.5 && ch > pool + 1.0, "levels {pl:.2} {ch:.2} {pool:.2}");
    // Boards rank and target each club within its own division; the pool has none.
    let boards = world.board().unwrap();
    assert_eq!(boards.len(), 44);
    let second: Vec<_> = boards.iter().filter(|b| b.team.0 >= 700).collect();
    assert_eq!(second.len(), 24);
    assert!(second.iter().all(|b| (1..=24).contains(&b.position) && (1..=24).contains(&b.rank)));
    let championship = World::new_league(sim_core::ENGLAND, 17, code("WRE"), MatchEngine::V2).unwrap();
    assert_eq!(championship.managed_division(), 2);
    assert_eq!(championship.matchday_view().unwrap().unwrap().standings.len(), 24);
    assert!(World::new_league(sim_core::ENGLAND, 17, TeamId(810), MatchEngine::V2).is_err(),
        "a pool club has no fixtures to manage");
}
