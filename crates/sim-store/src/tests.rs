use std::path::Path;

use sim_core::{DomainEventKind, RuleKind, STUB_COMPETITION, Shot};

use super::*;

#[test]
fn english_matchday_requires_a_legal_sheet_and_commits_the_same_round_on_four_workers() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("career.sqlite");
    let copy = dir.path().join("before-match.sqlite");
    create_matchday(&save, 1).unwrap();
    let deadline = AdvanceCommand {
        id: 1,
        until: Until::NextStop,
        seen_revision: Some(0),
    };
    let (career, report) = advance(&save, deadline, WorkerCount::ONE).unwrap();
    assert_eq!(report.fixtures_played(), 0);
    assert_eq!(report.now.to_string(), "2026-09-12T13:45:00+01:00");
    let play = AdvanceCommand {
        id: 2,
        seen_revision: Some(1),
        ..deadline
    };
    assert!(matches!(
        advance(&save, play, WorkerCount::ONE),
        Err(StoreError::World(WorldError::TeamSheetRequired))
    ));

    let view = career.world.matchday_view().unwrap().unwrap();
    let lineup = view.lineup.unwrap();
    let sheet = || LineupCommand {
        id: 3,
        fixture: view.next_fixture.as_ref().unwrap().id,
        lineup: lineup.clone(),
        seen_revision: Some(1),
    };
    let mut illegal = sheet();
    illegal.lineup.bench[0] = lineup.starters[0];
    assert!(matches!(
        submit_lineup(&save, illegal),
        Err(StoreError::World(WorldError::InvalidLineup(_)))
    ));
    assert_eq!(submit_lineup(&save, sheet()).unwrap().revision, 2);
    assert_eq!(submit_lineup(&save, sheet()).unwrap().revision, 2);
    backup(&save, &copy).unwrap();

    let play = AdvanceCommand {
        until: Until::FullTime,
        seen_revision: Some(2),
        ..play
    };
    let (played, report) = advance(&save, play, WorkerCount::ONE).unwrap();
    let (half, paused) = advance(
        &copy,
        AdvanceCommand {
            until: Until::NextStop,
            ..play
        },
        WorkerCount::ONE,
    )
    .unwrap();
    assert_eq!(paused.paused, Some(sheet().fixture));
    assert_eq!(paused.fixtures_played(), 0);
    assert_eq!(paused.now.to_string(), "2026-09-12T15:45:00+01:00");
    assert_eq!(
        load(&copy).unwrap().world.state_hash(),
        half.world.state_hash()
    );
    let (parallel, parallel_report) = advance(
        &copy,
        AdvanceCommand {
            id: 4,
            seen_revision: Some(3),
            ..play
        },
        "4".parse().unwrap(),
    )
    .unwrap();
    let (retried, retry_report) = advance(&save, play, WorkerCount::ONE).unwrap();
    assert_eq!(report.fixtures_played(), 2);
    assert_eq!(report.events, parallel_report.events);
    assert_eq!(report, retry_report);
    assert_eq!(retried.revision, played.revision);
    let hash = played.world.state_hash();
    assert_eq!(parallel.world.state_hash(), hash);
    assert_eq!(load(&save).unwrap().world.state_hash(), hash);
    check_integrity(&save).unwrap();

    let conn = Connection::open(&save).unwrap();
    let (appearances, minutes): (u32, u32) = conn
        .query_row(
            "SELECT COUNT(*), SUM(minutes) FROM match_appearance",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    let state = played.world.matchday().unwrap();
    let changes: usize = state.played.values().map(|m| m.substitutions.len()).sum();
    assert!(changes > 0, "the AI clubs use their substitutes");
    assert_eq!(appearances as usize, 44 + changes);
    assert_eq!(minutes, 4 * 990);
    let detailed: u32 = conn
        .query_row(
            "SELECT COUNT(*) FROM match_shot WHERE xg_milli IS NOT NULL AND on_target IS NOT NULL",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let shots: usize = state.played.values().map(|m| m.shots.len()).sum();
    assert_eq!(detailed as usize, shots);
    let view = played.world.matchday_view().unwrap().unwrap();
    assert!(view.standings.iter().all(|row| row.played == 1));
    let goals_for: u32 = view.standings.iter().map(|row| row.goals_for).sum();
    let goals_against: u32 = view.standings.iter().map(|row| row.goals_against).sum();
    assert_eq!(goals_for, goals_against);
}

#[test]
fn a_halftime_change_survives_backup_and_cannot_rewrite_first_half_shots() {
    use sim_core::PersonId;

    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("career.sqlite");
    let resumed = dir.path().join("resumed.sqlite");
    let career = create_matchday(&save, 1).unwrap();
    let view = career.world.matchday_view().unwrap().unwrap();
    let fixture = view.next_fixture.unwrap().id;
    let lineup = Lineup {
        starters: [101, 104, 105, 106, 107, 110, 111, 112, 116, 117, 118]
            .map(PersonId)
            .to_vec(),
        bench: [102, 108, 109, 113, 114, 115, 119, 120, 121]
            .map(PersonId)
            .to_vec(),
    };
    submit_lineup(&save, LineupCommand::new(fixture, lineup, 0).unwrap()).unwrap();
    for _ in 0..2 {
        advance(
            &save,
            AdvanceCommand::new(Until::NextStop).unwrap(),
            WorkerCount::ONE,
        )
        .unwrap();
    }
    let original = load(&save).unwrap();
    let first_half = &original
        .world
        .matchday()
        .unwrap()
        .paused
        .as_ref()
        .unwrap()
        .shots;
    let change = Substitution {
        off: PersonId(116),
        on: PersonId(120),
        second: 45 * 60,
    };
    let command = SubstituteCommand::new(fixture, change, original.revision).unwrap();
    let invalid = SubstituteCommand {
        change: Substitution {
            on: PersonId(102),
            ..change
        },
        ..command
    };
    assert!(matches!(
        substitute(&save, invalid),
        Err(StoreError::World(WorldError::InvalidSubstitution(_)))
    ));
    let changed = substitute(&save, command).unwrap();
    assert_eq!(
        substitute(&save, command).unwrap().revision,
        changed.revision
    );
    let repeat = SubstituteCommand::new(fixture, change, changed.revision).unwrap();
    assert!(matches!(
        substitute(&save, repeat),
        Err(StoreError::World(WorldError::InvalidSubstitution(_)))
    ));
    backup(&save, &resumed).unwrap();
    for (path, workers) in [(&save, WorkerCount::ONE), (&resumed, "4".parse().unwrap())] {
        let (full, _) =
            advance(path, AdvanceCommand::new(Until::FullTime).unwrap(), workers).unwrap();
        let state = full.world.matchday().unwrap();
        assert!(state.paused.is_none());
        let played = &state.played[&fixture];
        assert_eq!(&played.shots[..first_half.len()], first_half);
        // The manager's change, plus any the assistant forced after an injury.
        let forced = |c: &Substitution| {
            played
                .injuries
                .iter()
                .any(|injury| injury.person == c.off && injury.removed && injury.second < c.second)
        };
        let ours: Vec<_> = played
            .substitutions
            .iter()
            .filter(|c| state.players[&c.off].team == state.managed && !forced(c))
            .copied()
            .collect();
        assert_eq!(ours, [change]);
        for person in [change.off, change.on] {
            assert_eq!(
                played
                    .appearances
                    .iter()
                    .find(|appearance| appearance.person == person)
                    .unwrap()
                    .minutes,
                45
            );
        }
        assert_eq!(
            played
                .appearances
                .iter()
                .filter(|appearance| appearance.team == state.managed)
                .map(|appearance| u32::from(appearance.minutes))
                .sum::<u32>(),
            990
        );
        check_integrity(path).unwrap();
    }
    assert_eq!(
        load(&save).unwrap().world.state_hash(),
        load(&resumed).unwrap().world.state_hash()
    );
    assert_eq!(
        substitute(&save, command).unwrap().revision,
        changed.revision + 1
    );
}

#[test]
fn a_retried_command_reuses_its_report_and_same_time_events_use_the_new_rules() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("career.sqlite");
    let world = create(&file, 42).unwrap().world;
    let at: SimInstant = "2027-01-01T17:00:00Z".parse().unwrap();
    let before: SimInstant = "2027-01-01T16:59:59Z".parse().unwrap();
    let unannounced: SimInstant = "2026-09-30T23:00:00+01:00".parse().unwrap();
    let scope = Some(STUB_COMPETITION);
    assert_eq!(
        world
            .rules()
            .at(RuleKind::TransferRegulations, scope, before, before)
            .unwrap()
            .id,
        RuleId(2),
    );
    assert_eq!(
        world
            .rules()
            .at(RuleKind::TransferRegulations, scope, at, unannounced)
            .unwrap()
            .id,
        RuleId(2),
    );
    assert_eq!(
        world
            .rules()
            .at(RuleKind::TransferRegulations, scope, at, at)
            .unwrap()
            .id,
        RuleId(4),
    );

    let command = AdvanceCommand {
        id: u64::MAX,
        until: Until::Instant(at),
        seen_revision: Some(0),
    };
    let (first, report) = advance(&file, command, "4".parse().unwrap()).unwrap();
    let kinds: Vec<_> = report
        .events
        .iter()
        .filter(|event| event.at == at)
        .map(|event| event.kind)
        .collect();
    assert!(matches!(
        kinds.as_slice(),
        [
            DomainEventKind::RuleEffective(RuleId(3)),
            DomainEventKind::RuleEffective(RuleId(4)),
            DomainEventKind::RegistrationClosed {
                transfer_rule: RuleId(4)
            },
            DomainEventKind::FixturePlayed(FixtureResult {
                laws: RuleId(3),
                ..
            }),
            DomainEventKind::FixturePlayed(FixtureResult {
                laws: RuleId(3),
                ..
            }),
        ]
    ));

    let (retry, retry_report) = advance(&file, command, WorkerCount::ONE).unwrap();
    assert_eq!(retry.revision, 1);
    assert_eq!(retry_report, report);
    assert_eq!(retry.world.state_hash(), first.world.state_hash());
    let reused_id = AdvanceCommand {
        until: Until::NextStop,
        ..command
    };
    assert!(matches!(
        advance(&file, reused_id, WorkerCount::ONE),
        Err(StoreError::CommandConflict(u64::MAX)),
    ));
    let new_id = AdvanceCommand { id: 2, ..reused_id };
    assert!(matches!(
        advance(&file, new_id, WorkerCount::ONE),
        Err(StoreError::StaleRevision {
            expected: 0,
            actual: 1
        }),
    ));

    let conn = Connection::open(&file).unwrap();
    let mut stmt = conn
        .prepare("SELECT payload FROM world_domain_event WHERE occurred_at = ?1 ORDER BY seq")
        .unwrap();
    let persisted: Vec<_> = stmt
        .query_map([at.seconds()], |row| row.get::<_, String>(0))
        .unwrap()
        .map(|row| serde_json::from_str::<DomainEventKind>(&row.unwrap()).unwrap())
        .collect();
    assert_eq!(persisted, kinds);
}

#[test]
fn a_v1_save_migrates_without_overwriting_it_and_can_continue() {
    let dir = tempfile::tempdir().unwrap();
    let original = dir.path().join("original.sqlite");
    let upgraded = dir.path().join("upgraded.sqlite");
    make_v1_save(&original);
    assert!(matches!(
        load(&original),
        Err(StoreError::MigrationRequired)
    ));
    migrate(&original, &upgraded).unwrap();
    assert_eq!(load(&upgraded).unwrap().world.completed_fixtures(), 1);
    assert!(matches!(
        load(&original),
        Err(StoreError::MigrationRequired)
    ));
    let command = AdvanceCommand::new(Until::SeasonEnd).unwrap();
    let (completed, report) = advance(&upgraded, command, WorkerCount::ONE).unwrap();
    assert_eq!(report.fixtures_played(), 1);
    assert_eq!(completed.world.completed_fixtures(), 2);
    check_integrity(&upgraded).unwrap();
}

#[test]
fn verified_backups_resume_and_rotation_keeps_the_latest_three() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("career.sqlite");
    create(&file, 42).unwrap();
    let command = AdvanceCommand::new(Until::NextStop).unwrap();
    let (first, _) = advance(&file, command, WorkerCount::ONE).unwrap();
    let copies: Vec<_> = (0..4).map(|_| rotate_backups(&file).unwrap()).collect();
    assert!(!copies[0].exists());
    for copy in &copies[1..] {
        assert_eq!(
            load(copy).unwrap().world.state_hash(),
            first.world.state_hash()
        );
    }
    let backup = &copies[3];
    assert!(backup.exists());
    assert!(super::backup(&file, backup).is_err());
    let finish = AdvanceCommand::new(Until::SeasonEnd).unwrap();
    let (original, _) = advance(&file, finish, WorkerCount::ONE).unwrap();
    let (restored, _) = advance(backup, finish, WorkerCount::ONE).unwrap();
    assert_eq!(original.world.state_hash(), restored.world.state_hash());
}

fn make_v1_save(file: &Path) {
    let conn = Connection::open(file).unwrap();
    conn.pragma_update(None, "application_id", APPLICATION_ID)
        .unwrap();
    conn.pragma_update(None, "user_version", 1).unwrap();
    conn.execute_batch(include_str!("schema.sql")).unwrap();
    conn.execute_batch(
        "INSERT INTO world_meta VALUES (1, x'2a00000000000000', 1);
         INSERT INTO world_clock VALUES (1, 844000000);
         INSERT INTO world_event_queue VALUES
             (1, 844000000, 'fixture', 1, 2),
             (2, 844000010, 'fixture', 2, 1),
             (3, 844000100, 'season_end', NULL, NULL);
         INSERT INTO fixture_result VALUES (1, 1, 0);",
    )
    .unwrap();
}

#[test]
fn rollover_publishes_one_new_edition_and_keeps_the_old_results() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("league.sqlite");
    let mut career = create_premier_league(&save, 25, TeamId(102), MatchEngine::V1, None).unwrap();
    while !career.world.season_ended() {
        let view = career.world.matchday_view().unwrap().unwrap();
        if view.at_deadline && !view.sheet_submitted {
            let sheet = LineupCommand::new(
                view.next_fixture.unwrap().id, view.lineup.unwrap(), career.revision,
            ).unwrap();
            submit_lineup(&save, sheet).unwrap();
        }
        career = advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE)
            .unwrap().0;
    }
    let results = career.world.results().clone();
    assert_eq!(results.len(), 380);
    let command = AdvanceCommand::new(Until::NextStop).unwrap();
    let (new, report) = advance(&save, command, WorkerCount::ONE).unwrap();
    assert!(matches!(report.events.as_slice(), [event] if matches!(
        event.kind, DomainEventKind::SeasonScheduled { edition: 2027, report }
            if report.hard_violations == 0
    )));
    let (retry, repeated) = advance(&save, command, WorkerCount::ONE).unwrap();
    assert_eq!(repeated, report);
    assert_eq!(retry.revision, new.revision);
    let reopened = load(&save).unwrap();
    assert_eq!(new.world.state_hash(), reopened.world.state_hash());
    assert_eq!(reopened.world.results(), &results);
    let view = reopened.world.matchday_view().unwrap().unwrap();
    assert_eq!(view.season, "2027/28");
    assert_eq!(view.fixtures.len(), 38);
    assert!(view.fixtures.iter().all(|f| f.score.is_none() && !f.historical));
    assert!(view.standings.iter().all(|s| s.played == 0));
    assert!(view.players.iter().all(|p| p.season.minutes == 0));
    assert!(view.last_match.is_none());
}

#[test]
fn restore_skips_a_damaged_backup_and_preserves_the_broken_save() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("test.sqlite");
    let original = create_matchday(&path, 42).unwrap();
    advance(&path, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
    let newest = rotate_backups(&path).unwrap();
    std::fs::write(&newest, b"incomplete snapshot").unwrap();
    std::fs::write(&path, b"broken save").unwrap();
    let (point, career) = recovery_point(&path).unwrap().unwrap();
    let recovered = dir.path().join("recovered.sqlite");
    backup(&point, &recovered).unwrap();
    assert_eq!(career.world.state_hash(), original.world.state_hash());
    assert_eq!(load(&recovered).unwrap().world.state_hash(), original.world.state_hash());
    advance(&recovered, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
    assert_eq!(std::fs::read(path).unwrap(), b"broken save");
}

/// Play the managed club up to its next team-sheet deadline and submit the staff's sheet.
fn to_first_sheet(save: &Path) -> Career {
    let (mut career, _) =
        advance(save, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
    let view = career.world.matchday_view().unwrap().unwrap();
    let sheet =
        LineupCommand::new(view.next_fixture.unwrap().id, view.lineup.unwrap(), career.revision)
            .unwrap();
    career = submit_lineup(save, sheet).unwrap();
    career
}

/// What rides in the plan's row must have names the plan itself doesn't use, or a career
/// with a plan of its own can't be read again. The names are read from the code that writes
/// them, so a new one is held to it too.
#[test]
fn nothing_beside_a_plan_takes_one_of_its_names() {
    let plan = serde_json::to_value(Plan::default()).unwrap();
    let names: Vec<&str> = include_str!("matchday.rs").split("value[\"").skip(1)
        .filter_map(|rest| rest.split_once("\"] = ").filter(|(name, _)| !name.contains('"')).map(|(name, _)| name)).collect();
    assert!(names.len() >= 12, "{names:?}");
    assert!(plan.get("press").is_some());
    for name in names {
        assert!(plan.get(name).is_none(), "a plan has a {name} of its own");
    }
}

#[test]
fn a_v2_match_saves_its_plans_and_watching_matches_skipping() {
    let dir = tempfile::tempdir().unwrap();
    let watched = dir.path().join("watched.sqlite");
    let skipped = dir.path().join("skipped.sqlite");
    create_premier_league(&watched, 3, TeamId(102), MatchEngine::V2, None).unwrap();
    create_premier_league(&skipped, 3, TeamId(102), MatchEngine::V2, None).unwrap();
    for save in [&watched, &skipped] {
        let career = to_first_sheet(save);
        let plan = Plan { line: 0.4, overlap_left: true, ..Plan::default() };
        set_plan(save, PlanCommand::new(plan, career.revision).unwrap()).unwrap();
    }
    // Watch every stop on four workers; skip to full time on one.
    let mut stops = 0;
    loop {
        let (career, report) =
            advance(&watched, AdvanceCommand::new(Until::NextStop).unwrap(), "4".parse().unwrap())
                .unwrap();
        if report.paused.is_none() {
            assert!(report.fixtures_played() > 0);
            assert!(career.world.matchday().unwrap().paused.is_none());
            break;
        }
        stops += 1;
        let paused = load(&watched).unwrap();
        assert!(paused.world.matchday().unwrap().paused.as_ref().unwrap().v2.is_some());
    }
    assert_eq!(stops, 4);
    advance(&skipped, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    let (watched, skipped) = (load(&watched).unwrap(), load(&skipped).unwrap());
    assert_eq!(watched.world.state_hash(), skipped.world.state_hash());
    watched.world.check().unwrap();
    let state = watched.world.matchday().unwrap();
    let ours = state.lineups.keys().next().unwrap();
    let played = &state.played[ours];
    assert!(state.played.values().all(|p| p.v2.is_some()), "the whole season plays v2");
    let plans = played.v2.as_ref().unwrap();
    assert!(plans.plans.iter().any(|plan| plan.overlap_left && plan.line == 0.4));
    assert!(played.shots.iter().all(|shot| shot.xg_milli.is_some()));
}

#[test]
fn a_change_of_plan_at_a_stop_alters_only_the_rest_of_the_match() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a.sqlite");
    create_premier_league(&a, 8, TeamId(102), MatchEngine::V2, None).unwrap();
    to_first_sheet(&a);
    let (career, report) =
        advance(&a, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
    assert!(report.paused.is_some());
    let b = dir.path().join("b.sqlite");
    backup(&a, &b).unwrap();
    let half_time = career.world.matchday().unwrap().paused.clone().unwrap();
    let plan = Plan { press: 1.0, line: 1.0, directness: 2, ..Plan::default() };
    set_plan(&a, PlanCommand::new(plan, career.revision).unwrap()).unwrap();
    let paused = load(&a).unwrap().world.matchday().unwrap().paused.clone().unwrap();
    assert_eq!(paused.v2.as_ref().unwrap().changes.len(), 1);
    assert_eq!(paused.v2.as_ref().unwrap().changes[0].second, half_time.second);
    for save in [&a, &b] {
        advance(save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    }
    let shots = |save: &Path| {
        let career = load(save).unwrap();
        let state = career.world.matchday().unwrap();
        let fixture = half_time.fixture;
        state.played[&fixture].shots.clone()
    };
    let (changed, kept) = (shots(&a), shots(&b));
    let first_half = |list: &[Shot]| {
        list.iter().filter(|s| s.second < half_time.second).cloned().collect::<Vec<_>>()
    };
    assert_eq!(first_half(&changed), first_half(&kept));
    assert_eq!(first_half(&changed), half_time.shots);
    assert_ne!(changed, kept, "a new plan from half-time changes the second half");
}

#[test]
fn set_piece_takers_persist_and_take_over_from_a_stop() {
    use sim_core::v2::{CornerRoutine, Marking, SetPiece};
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("takers.sqlite");
    create_premier_league(&save, 8, TeamId(102), MatchEngine::V2, None).unwrap();
    // Takers with no plan of the manager's own: saved alone and read back.
    let career = load(&save).unwrap();
    let book = career.world.suggested_takers().unwrap();
    assert!(!book.is_empty());
    let career = set_takers(&save, TakersCommand::new(book, career.revision).unwrap()).unwrap();
    let reloaded = load(&save).unwrap();
    assert_eq!(reloaded.world.matchday().unwrap().takers, book);
    assert!(reloaded.world.matchday().unwrap().plan.is_none());
    assert_eq!(reloaded.world.state_hash(), career.world.state_hash());
    // A plan set later keeps them apart from itself.
    let mut plan = Plan::default();
    plan.set_plays.corner = CornerRoutine::Flick;
    set_plan(&save, PlanCommand::new(plan, career.revision).unwrap()).unwrap();
    let reloaded = load(&save).unwrap();
    let state = reloaded.world.matchday().unwrap();
    assert_eq!(state.takers, book);
    assert_eq!(state.plan, Some(plan));
    // The match kicks off with the book; a new penalty order at half-time takes over there.
    to_first_sheet(&save);
    let (career, report) =
        advance(&save, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
    assert!(report.paused.is_some());
    let paused = career.world.matchday().unwrap().paused.clone().unwrap();
    let kick_off = Plan { takers: book, ..plan };
    assert!(paused.v2.as_ref().unwrap().plans.contains(&kick_off));
    let changed = book.with(SetPiece::Penalty, &[]).unwrap();
    let career =
        set_takers(&save, TakersCommand::new(changed, career.revision).unwrap()).unwrap();
    plan.set_plays.marking = Marking::Hybrid;
    let command = PlanCommand::new(plan, career.revision).unwrap();
    let career = set_plan(&save, command).unwrap();
    let reloaded = load(&save).unwrap();
    assert_eq!(reloaded.world.state_hash(), career.world.state_hash());
    let state = reloaded.world.matchday().unwrap();
    assert_eq!(state.plan, Some(plan));
    assert_eq!(state.takers, changed);
    let paused = state.paused.as_ref().unwrap();
    let change = &paused.v2.as_ref().unwrap().changes[0];
    assert_eq!(change.second, paused.second);
    assert_eq!(change.plan, Plan { takers: changed, ..plan });
    advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    let career = load(&save).unwrap();
    career.world.check().unwrap();
    assert!(career.world.match_feed(paused.fixture).unwrap().is_some(), "the match replays");
    let view = career.world.matchday_view().unwrap().unwrap();
    let report = view.last_match.unwrap().report;
    assert!(report.players.iter().any(|p| p.line.assessment.as_ref()
        .is_some_and(|a| a.grade() == p.line.grade && !a.actions.is_empty())));
}

#[test]
fn a_schema_7_career_is_migrated_before_it_plays_and_keeps_v1() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("v7.sqlite");
    create_premier_league(&old, 5, TeamId(102), MatchEngine::V1, None).unwrap();
    {
        let conn = Connection::open(&old).unwrap();
        conn.execute_batch(
            "DROP TABLE finance_close; DROP TABLE finance_movement; DROP TABLE finance_obligation; DROP TABLE finance_line; DROP TABLE finance_journal; DROP TABLE finance_command; DROP TABLE season_engine; DROP TABLE managed_plan; DROP TABLE match_plans;
             DROP TABLE player_attr; DROP TABLE player_move; DROP TABLE contract; ALTER TABLE player DROP COLUMN joined_at;",
        )
        .unwrap();
        conn.pragma_update(None, "user_version", 7).unwrap();
    }
    let before = load(&old).unwrap().world.state_hash();
    assert!(matches!(
        advance(&old, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE),
        Err(StoreError::MatchMigrationRequired)
    ));
    let new = dir.path().join("v8.sqlite");
    migrate(&old, &new).unwrap();
    let migrated = load(&new).unwrap();
    assert_eq!(migrated.world.state_hash(), before);
    let view = migrated.world.matchday_view().unwrap().unwrap();
    assert_eq!(view.engine, MatchEngine::V1);
    to_first_sheet(&new);
    advance(&new, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    assert!(load(&new).unwrap().world.matchday().unwrap().played.values().all(|p| p.v2.is_none()));
}

/// A world whose players carry stored copies of their generated attributes and positions
/// (schema 9's `player_attr`) saves and reloads them exactly, and plays the same matches
/// as one that derives them from the seed.
#[test]
fn seeded_attributes_persist_and_play_exactly_as_derived() {
    use sim_core::attributes::{SeedProvenance, SeededPlayer};
    let dir = tempfile::tempdir().unwrap();
    let plain = dir.path().join("plain.sqlite");
    let seeded = dir.path().join("seeded.sqlite");
    create_premier_league(&plain, 4, TeamId(102), MatchEngine::V2, None).unwrap();
    let mut world = World::new_premier_league(4, TeamId(102), MatchEngine::V2).unwrap();
    let codes: Vec<String> =
        world.matchday().unwrap().clubs.values().map(|c| c.code.clone()).collect();
    let mut records = Vec::new();
    for code in &codes {
        for p in world.squad_attributes(Some(code)).unwrap() {
            let simulated = sim_core::hidden::Simulated::draw(
                4, p.id, Some(21.0), p.primary, &p.attributes,
            );
            let record = SeededPlayer {
                attributes: p.attributes,
                primary: p.primary,
                familiarity: p.familiarity,
                seed: SeedProvenance::Prior { generator: 0 },
                level: None,
                simulated: Some(Box::new(simulated)),
                nation: None,
                trained: None,
            };
            records.push((p.id, record));
        }
    }
    let count = records.len();
    world.seed_players(records).unwrap();
    let created = create_world(&seeded, world).unwrap();
    let loaded = load(&seeded).unwrap();
    assert_eq!(loaded.world.state_hash(), created.world.state_hash());
    let state = loaded.world.matchday().unwrap();
    assert_eq!(state.players.values().filter(|p| p.seeded.is_some()).count(), count);
    for p in state.players.values() {
        let stored = p.seeded.as_ref().unwrap().simulated.as_ref().unwrap();
        let original = &created.world.matchday().unwrap().players[&p.id];
        assert_eq!(Some(stored), original.seeded.as_ref().unwrap().simulated.as_ref());
    }
    let public = serde_json::to_string(&loaded.world.matchday_view().unwrap()).unwrap();
    for key in ["professionalism", "ceiling", "maturation", "susceptibility"] {
        assert!(!public.contains(key));
    }
    assert_ne!(loaded.world.state_hash(), load(&plain).unwrap().world.state_hash());
    for save in [&plain, &seeded] {
        to_first_sheet(save);
        advance(save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    }
    let played = |save: &Path| {
        let career = load(save).unwrap();
        let state = career.world.matchday().unwrap();
        assert!(!state.played.is_empty());
        serde_json::to_string(&state.played).unwrap()
    };
    assert_eq!(played(&plain), played(&seeded));
    // Seeding is once, before any match.
    let mut world = load(&seeded).unwrap().world;
    let id = *world.matchday().unwrap().players.keys().next().unwrap();
    let record = world.matchday().unwrap().players[&id].seeded.as_deref().unwrap().clone();
    assert!(matches!(
        world.seed_players([(id, record)]),
        Err(WorldError::InvalidSeed(_))
    ));
}

/// Schema 9 only adds stored attributes, so a schema 8 career plays on as it is, and a
/// migrated copy reaches the current schema with the same state.
#[test]
fn a_schema_8_career_plays_on_and_migrates_to_9() {
    let dir = tempfile::tempdir().unwrap();
    let old = dir.path().join("v8.sqlite");
    create_premier_league(&old, 6, TeamId(102), MatchEngine::V2, None).unwrap();
    {
        let conn = Connection::open(&old).unwrap();
        conn.execute_batch("DROP TABLE finance_close; DROP TABLE finance_movement; DROP TABLE finance_obligation; DROP TABLE finance_line; DROP TABLE finance_journal; DROP TABLE finance_command; DROP TABLE player_attr; DROP TABLE player_move; DROP TABLE contract; ALTER TABLE player DROP COLUMN joined_at;").unwrap();
        conn.pragma_update(None, "user_version", 8).unwrap();
    }
    to_first_sheet(&old);
    advance(&old, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    let before = load(&old).unwrap().world.state_hash();
    let new = dir.path().join("v9.sqlite");
    migrate(&old, &new).unwrap();
    let conn = Connection::open(&new).unwrap();
    let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(load(&new).unwrap().world.state_hash(), before);
    advance(&new, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
}

/// Weekly development (spec 04 §5.4) applied as matches are played must equal the same
/// weeks replayed when the save loads, a match already played must still replay for the
/// viewer, and players' attributes must move.
#[test]
fn development_replays_on_load_and_keeps_old_matches_watchable() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("develop.sqlite");
    let created = create_league_with(
        &save, sim_core::PREMIER_LEAGUE, 5, TeamId(101), MatchEngine::V2, None,
        sim_core::Systems { development: true, ..Default::default() },
    ).unwrap();
    assert!(created.world.development().is_some());
    let before = created.world.squad_attributes(None).unwrap();
    let mut first = None;
    for _ in 0..6 {
        let career = to_first_sheet(&save);
        let fixture = career.world.matchday_view().unwrap().unwrap().next_fixture.unwrap().id;
        first.get_or_insert(fixture);
        let (career, _) =
            advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), "4".parse().unwrap()).unwrap();
        let loaded = load(&save).unwrap();
        assert_eq!(career.world.state_hash(), loaded.world.state_hash());
    }
    let career = load(&save).unwrap();
    let after = career.world.squad_attributes(None).unwrap();
    let moved = before.iter().zip(&after)
        .filter(|(b, a)| b.attributes.tech != a.attributes.tech).count();
    assert!(moved > before.len() / 2, "{moved} of {} moved", before.len());
    assert!(career.world.match_feed(first.unwrap()).unwrap().is_some());
    let age = career.world.age(before[0].id).unwrap();
    assert!((16.0..40.0).contains(&age));
}

/// Cards kept on the record survive a reload, the viewer still replays a carded match,
/// and nobody plays a match he is suspended for.
#[test]
fn discipline_keeps_cards_and_bars_suspended_players() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("discipline.sqlite");
    let created = create_league_with(
        &save, sim_core::PREMIER_LEAGUE, 3, TeamId(101), MatchEngine::V2, None,
        sim_core::Systems { discipline: true, ..Default::default() },
    ).unwrap();
    assert!(created.world.discipline().is_some());
    let mut first = None;
    for _ in 0..4 {
        let career = to_first_sheet(&save);
        let fixture = career.world.matchday_view().unwrap().unwrap().next_fixture.unwrap().id;
        first.get_or_insert(fixture);
        let (career, _) =
            advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), "4".parse().unwrap()).unwrap();
        let loaded = load(&save).unwrap();
        assert_eq!(career.world.state_hash(), loaded.world.state_hash());
    }
    let career = load(&save).unwrap();
    let state = career.world.matchday().unwrap();
    let cards: usize = state.played.values().filter_map(|p| p.v2.as_ref()).map(|p| p.cards.len()).sum();
    assert!(cards > 20, "{cards} cards in {} matches", state.played.len());
    assert!(career.world.match_feed(first.unwrap()).unwrap().is_some());
    let report = career.world.matchday_view().unwrap().unwrap().last_match.unwrap().report;
    assert!(report.cards.iter().all(|card| card.minute >= 1 && card.minute <= 90));
}

/// A training career keeps the manager's workload across a reload, replays to the same
/// state and plays the same matches whatever the worker count.
#[test]
fn training_keeps_the_workload_and_replays() {
    let dir = tempfile::tempdir().unwrap();
    let mut hashes = Vec::new();
    for workers in ["1", "4"] {
        let save = dir.path().join(format!("training-{workers}.sqlite"));
        let created = create_league_with(
            &save, sim_core::PREMIER_LEAGUE, 5, TeamId(101), MatchEngine::V2, None,
            sim_core::Systems { training: true, discipline: true, ..Default::default() },
        ).unwrap();
        assert!(created.world.training().is_some());
        let heavy = WorkloadCommand::new(sim_core::training::Workload::Heavy, created.revision).unwrap();
        let career = set_workload(&save, heavy).unwrap();
        assert_eq!(load(&save).unwrap().world.matchday().unwrap().workloads, career.world.matchday().unwrap().workloads);
        for _ in 0..3 {
            to_first_sheet(&save);
            let (career, _) = advance(
                &save, AdvanceCommand::new(Until::FullTime).unwrap(), workers.parse().unwrap(),
            ).unwrap();
            let loaded = load(&save).unwrap();
            assert_eq!(career.world.state_hash(), loaded.world.state_hash());
        }
        let career = load(&save).unwrap();
        let report = career.world.training_report(None).unwrap();
        assert_eq!(report.workload, sim_core::training::Workload::Heavy);
        assert!(report.players.iter().any(|p| p.chronic > 30.0));
        hashes.push(career.world.state_hash());
    }
    assert_eq!(hashes[0], hashes[1]);
}

/// A conversation (morale model 3) is saved with the managed club's settings, a retried
/// command returns the same answer without saying it twice, and it lands at the player's
/// next review on a reloaded save as it does on the original.
#[test]
fn a_conversation_is_saved_retried_and_heard() {
    use sim_core::talk::{Intent, Tone};
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("talk.sqlite");
    create_league_with(
        &save, sim_core::PREMIER_LEAGUE, 5, TeamId(101), MatchEngine::V2, None,
        sim_core::Systems::new_career(MatchEngine::V2),
    ).unwrap();
    for _ in 0..3 {
        to_first_sheet(&save);
        advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    }
    let career = load(&save).unwrap();
    let views = career.world.morale(None).unwrap();
    let unhappy = views.iter().min_by(|a, b| a.state.playing_time.total_cmp(&b.state.playing_time)).unwrap();
    let command = TalkCommand::new(unhappy.person, Intent::Listen, Tone::Gentle, None, career.revision).unwrap();
    let retry = TalkCommand {
        id: command.id, person: command.person, intent: command.intent, tone: command.tone,
        promise: command.promise, seen_revision: command.seen_revision,
    };
    let (spoken, receipt) = talk(&save, command).unwrap();
    assert_eq!(spoken.revision, career.revision + 1);
    let (again, repeated) = talk(&save, retry).unwrap();
    assert_eq!(again.revision, spoken.revision);
    assert_eq!(serde_json::to_string(&repeated).unwrap(), serde_json::to_string(&receipt).unwrap());
    let reloaded = load(&save).unwrap();
    assert_eq!(reloaded.world.matchday().unwrap().talks.len(), 1);
    assert_eq!(reloaded.world.state_hash(), spoken.world.state_hash());
    // Once a day per player.
    let twice = TalkCommand::new(unhappy.person, Intent::Praise, Tone::Direct, None, reloaded.revision).unwrap();
    assert!(talk(&save, twice).is_err());
    // It lands at his review, after the save is reloaded and played on.
    let copy = dir.path().join("copy.sqlite");
    std::fs::copy(&save, &copy).unwrap();
    for path in [&save, &copy] {
        while load(path).unwrap().world.now() < receipt.review {
            to_first_sheet(path);
            advance(path, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
        }
    }
    let (played, copied) = (load(&save).unwrap(), load(&copy).unwrap());
    assert_eq!(played.world.state_hash(), copied.world.state_hash());
    let view = played.world.morale(None).unwrap().into_iter().find(|v| v.person == unhappy.person).unwrap();
    assert_eq!(view.heard.len(), 1, "{:?}", view.heard);
    assert_eq!(view.heard[0].landed, receipt.review);
}

/// The press (spec 10 §5.6): answers are saved with the managed club's settings, a retried
/// command doesn't say them twice, and a career reloaded after every step is the one played
/// straight through, past the Monday they land on.
#[test]
fn answers_to_the_press_reload_exactly_and_land() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("press.sqlite");
    create_league_with(
        &save, sim_core::PREMIER_LEAGUE, 5, TeamId(101), MatchEngine::V2, None, sim_core::Systems::new_career(MatchEngine::V2),
    ).unwrap();
    // To the manager's own first match.
    while load(&save).unwrap().world.conference().unwrap().questions.is_empty() {
        to_first_sheet(&save);
        advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    }
    // A plan of his own is saved beside what he says.
    let plan = Plan { press: 0.9, ..Plan::default() };
    set_plan(&save, PlanCommand::new(plan, load(&save).unwrap().revision).unwrap()).unwrap();
    let quiet = dir.path().join("quiet.sqlite");
    std::fs::copy(&save, &quiet).unwrap();
    let career = load(&save).unwrap();
    let asked = career.world.conference().unwrap().questions;
    let command = PressCommand::new(asked[0].topic, asked[0].person, asked[0].answers[0].tone, career.revision).unwrap();
    let (once, receipt) = press(&save, command).unwrap();
    let (again, repeated) = press(&save, command).unwrap();
    assert_eq!((once.revision, receipt.clone()), (again.revision, repeated));
    let mut revision = once.revision;
    for question in &asked[1..] {
        let tone = question.answers.last().unwrap().tone;
        revision = press(&save, PressCommand::new(question.topic, question.person, tone, revision).unwrap()).unwrap().0.revision;
    }
    let said = load(&save).unwrap();
    assert_eq!(said.world.matchday().unwrap().press.len(), asked.len());
    assert_eq!(said.world.matchday().unwrap().plan, Some(plan));
    assert!(said.world.conference().unwrap().questions.iter().all(|q| q.answered.is_some()));
    // On one worker and on all of them.
    let copy = dir.path().join("copy.sqlite");
    std::fs::copy(&save, &copy).unwrap();
    for path in [&save, &quiet] {
        while load(path).unwrap().world.now() <= receipt.lands {
            to_first_sheet(path);
            advance(path, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
        }
    }
    while load(&copy).unwrap().world.now() <= receipt.lands {
        to_first_sheet(&copy);
        advance(&copy, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::all()).unwrap();
    }
    let hash = |path| load(path).unwrap().world.state_hash();
    assert_eq!(hash(&save), hash(&copy));
    assert_ne!(hash(&save), hash(&quiet));
}

/// Schema 10's moves: a player who changes club keeps the club he started at on his row,
/// reloads at his new one with the same state, and plays for it; a schema 9 career, which
/// has no moves, plays on as it is and migrates to 10 unchanged.
#[test]
fn moves_persist_and_a_schema_9_career_plays_on() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("moves.sqlite");
    let mut world = World::new_premier_league(5, TeamId(102), MatchEngine::V2).unwrap();
    let state = world.matchday().unwrap();
    let mover = state.players.values().find(|p| p.team == TeamId(103)).unwrap().id;
    let leaver = state.players.values().filter(|p| p.team == TeamId(104)).last().unwrap().id;
    world.move_player(mover, TeamId(105)).unwrap();
    world.move_player(leaver, TeamId::NONE).unwrap();
    let created = create_world(&save, world).unwrap();
    let loaded = load(&save).unwrap();
    assert_eq!(loaded.world.state_hash(), created.world.state_hash());
    let state = loaded.world.matchday().unwrap();
    assert_eq!(state.players[&mover].team, TeamId(105));
    assert_eq!(state.players[&mover].origin(), TeamId(103));
    assert_eq!(state.players[&leaver].team, TeamId::NONE);
    assert_eq!(state.moves.len(), 2);
    {
        let conn = Connection::open(&save).unwrap();
        let team: u64 = conn.query_row("SELECT team_id FROM player WHERE id = ?1", [mover.0], |r| r.get(0)).unwrap();
        assert_eq!(team, 103);
        let to: Option<u64> = conn.query_row("SELECT to_team FROM player_move WHERE player_id = ?1", [leaver.0], |r| r.get(0)).unwrap();
        assert_eq!(to, None);
    }
    for _ in 0..3 {
        to_first_sheet(&save);
        advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    }
    check_integrity(&save).unwrap();
    let career = load(&save).unwrap();
    career.world.check().unwrap();
    let state = career.world.matchday().unwrap();
    let appearances: Vec<_> = state.played.values().flat_map(|p| p.appearances.iter()).collect();
    assert!(appearances.iter().all(|a| a.person != leaver));
    assert!(appearances.iter().filter(|a| a.person == mover).all(|a| a.team == TeamId(105)));
    assert_eq!(career.world.matchday().unwrap().moves.len(), 2);

    let old = dir.path().join("v9.sqlite");
    create_premier_league(&old, 6, TeamId(102), MatchEngine::V2, None).unwrap();
    {
        let conn = Connection::open(&old).unwrap();
        conn.execute_batch("DROP TABLE finance_close; DROP TABLE finance_movement; DROP TABLE finance_obligation; DROP TABLE finance_line; DROP TABLE finance_journal; DROP TABLE finance_command; DROP TABLE player_move; DROP TABLE contract; ALTER TABLE player DROP COLUMN joined_at;").unwrap();
        conn.pragma_update(None, "user_version", 9).unwrap();
    }
    to_first_sheet(&old);
    advance(&old, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    let before = load(&old).unwrap().world.state_hash();
    let new = dir.path().join("v10.sqlite");
    migrate(&old, &new).unwrap();
    assert_eq!(load(&new).unwrap().world.state_hash(), before);
    advance(&new, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
}

/// Schema 11's contracts: a career with the contracts rule saves every opening contract,
/// reloads with the same state and keeps them through a matchday; a schema 10 career,
/// which has none, plays on and migrates to 11 unchanged.
#[test]
fn contracts_persist_and_a_schema_10_career_plays_on() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("contracts.sqlite");
    let systems = sim_core::Systems { contracts: true, ..sim_core::Systems::new_career(MatchEngine::V2) };
    let created = create_league_with(&save, sim_core::PREMIER_LEAGUE, 7, TeamId(102), MatchEngine::V2, None, systems).unwrap();
    let loaded = load(&save).unwrap();
    assert_eq!(loaded.world.state_hash(), created.world.state_hash());
    let state = loaded.world.matchday().unwrap();
    assert_eq!(state.contracts.len(), state.players.len());
    assert_eq!(state.contracts, created.world.matchday().unwrap().contracts);
    for _ in 0..3 {
        to_first_sheet(&save);
        advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    }
    // Renewals add contracts after the opening ones; a reload reads them all.
    let career = load(&save).unwrap();
    let (opening, now) = (&created.world.matchday().unwrap().contracts, &career.world.matchday().unwrap().contracts);
    assert_eq!(&now[..opening.len()], &opening[..]);
    assert!(now.len() > opening.len(), "the first reviews renew some contracts");
    assert_eq!(load(&save).unwrap().world.state_hash(), career.world.state_hash());
    let rows: i64 = Connection::open(&save).unwrap().query_row("SELECT COUNT(*) FROM contract", [], |r| r.get(0)).unwrap();
    assert_eq!(rows as usize, now.len());
    assert!(career.world.contracts(Some("ARS")).unwrap().bill > 1e7);

    let old = dir.path().join("v10.sqlite");
    create_premier_league(&old, 6, TeamId(102), MatchEngine::V2, None).unwrap();
    {
        let conn = Connection::open(&old).unwrap();
        conn.execute_batch("DROP TABLE finance_close; DROP TABLE finance_movement; DROP TABLE finance_obligation; DROP TABLE finance_line; DROP TABLE finance_journal; DROP TABLE finance_command; DROP TABLE contract; ALTER TABLE player DROP COLUMN joined_at;").unwrap();
        conn.pragma_update(None, "user_version", 10).unwrap();
    }
    to_first_sheet(&old);
    advance(&old, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
    let before = load(&old).unwrap().world.state_hash();
    let new = dir.path().join("v11.sqlite");
    migrate(&old, &new).unwrap();
    let conn = Connection::open(&new).unwrap();
    let version: i32 = conn.pragma_query_value(None, "user_version", |r| r.get(0)).unwrap();
    assert_eq!(version, SCHEMA_VERSION);
    assert_eq!(load(&new).unwrap().world.state_hash(), before);
    advance(&new, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
}

/// Contracts model 2 over a season turn: the academies' graduates are stored as they
/// joined and developed by replay, so every reload after the turn equals live play,
/// week after week of their development. Slow (a season and a half); run in release.
#[test]
#[ignore]
fn joiners_reload_exactly_into_a_second_season() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("joiners.sqlite");
    // Without the sackings rule: a sacked manager has no matches to step through.
    let systems = sim_core::Systems {
        contracts: true, development: true, sackings: false, ..sim_core::Systems::new_career(MatchEngine::V2)
    };
    create_league_with(&save, sim_core::PREMIER_LEAGUE, 2, TeamId(101), MatchEngine::V2, None, systems).unwrap();
    let mut checked = 0;
    while checked < 8 {
        let (career, _) = advance(&save, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
        let view = career.world.matchday_view().unwrap().unwrap();
        let (Some(fixture), Some(lineup)) = (view.next_fixture, view.lineup) else { continue };
        if !view.at_deadline || view.sheet_submitted {
            continue;
        }
        submit_lineup(&save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
        let (live, _) = advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap();
        let state = live.world.matchday().unwrap();
        // The academies' graduates, from the turn (contracts model 4 can sign a keeper
        // from outside before it, when one is injured).
        let graduates = state.players.values()
            .filter(|p| p.joined.is_some() && sim_core::contract::joined_from_outside(p.id) == Some(false))
            .count();
        if graduates == 0 {
            continue;
        }
        // Graduates develop from their first Monday: by now they have.
        assert!(state.players.values().any(|p| p.joined.is_some_and(|j| p.ability != j.ability || p.seeded.is_some())));
        assert_eq!(load(&save).unwrap().world.state_hash(), live.world.state_hash(), "after {checked} matches");
        checked += 1;
    }
    let rows: i64 = Connection::open(&save).unwrap()
        .query_row("SELECT COUNT(*) FROM player WHERE joined_at IS NOT NULL", [], |r| r.get(0)).unwrap();
    assert!(rows >= 40, "{rows} joiners stored");
}

/// The manager's offers and the assistant switch ride in the managed plan row: a
/// reload reads them back, and a retried offer returns the same receipt.
#[test]
fn offers_and_the_contract_assistant_persist() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("offers.sqlite");
    let systems = sim_core::Systems { contracts: true, ..sim_core::Systems::new_career(MatchEngine::V2) };
    let created = create_league_with(&save, sim_core::PREMIER_LEAGUE, 3, TeamId(101), MatchEngine::V2, None, systems).unwrap();
    let state = created.world.matchday().unwrap();
    let player = state.players.values().find(|p| p.team == state.managed).unwrap().id;
    let current = created.world.contract_at(player, created.world.now()).unwrap().weekly;
    let command = OfferCommand::new(player, sim_core::contract::OfferKind::Renew, current + 1_000, 5, created.revision).unwrap();
    let (career, receipt) = offer(&save, command.clone()).unwrap();
    let (_, again) = offer(&save, command).unwrap();
    assert_eq!(serde_json::to_string(&again).unwrap(), serde_json::to_string(&receipt).unwrap());
    let career = set_contract_assistant(&save, ContractAssistantCommand::new(false, career.revision).unwrap()).unwrap();
    let loaded = load(&save).unwrap();
    assert_eq!(loaded.world.state_hash(), career.world.state_hash());
    assert!(!loaded.world.contract_assistant());
    assert_eq!(loaded.world.matchday().unwrap().negotiations.offers.len(), 1);
}

/// The English world's playoffs (M4a D4): from the first published playoff stage, a
/// copy stepped stop by stop and reloaded after every step ends the season equal to a
/// copy skipped to full time on four workers. Slow (a season of both divisions); run in
/// release.
#[test]
#[ignore]
fn english_playoffs_reload_and_skip_exactly() {
    let playoff = |id: sim_core::EventId| (29_000..29_007).contains(&(id.0 % 1_000_000));
    let stepped = stepped_equals_skipped(&|career| career.world.calendar().iter().any(|event| playoff(event.id)));
    let stages = stepped.world.calendar().iter().filter(|event| playoff(event.id)).count();
    assert_eq!(stages, 7, "all seven playoff ties");
    assert!(stepped.world.calendar().iter().filter(|e| playoff(e.id)).all(|e| stepped.world.results().contains_key(&e.id)));
}

/// Germany's relegation playoffs (M4c P2): a season stepped and reloaded from the first
/// published barrage ends as one skipped, with both ties played and settled. Slow; run
/// in release.
#[test]
#[ignore]
fn german_barrages_reload_and_skip_exactly() {
    let barrage = |id: sim_core::EventId| [50_000, 50_010].iter().any(|s| (*s..s + 2).contains(&(id.0 % 1_000_000)));
    let stepped = stepped_equals_skipped_in(sim_core::GERMANY, TeamId(401),
        &|career| career.world.calendar().iter().any(|event| barrage(event.id)));
    let legs: Vec<_> = stepped.world.calendar().iter().filter(|event| barrage(event.id)).collect();
    assert_eq!(legs.len(), 4, "two legs of each tie");
    assert!(legs.iter().all(|e| stepped.world.results().contains_key(&e.id)));
}

/// France's playoffs and barrages (M4c P3): each playoff's winner goes on to a barrage,
/// and a season stepped and reloaded through them ends as one skipped. Slow; run in
/// release.
#[test]
#[ignore]
fn french_playoffs_reload_and_skip_exactly() {
    let local = |id: sim_core::EventId| id.0 % 1_000_000;
    let tie = move |id| matches!(local(id), 70_200..70_202 | 70_300..70_303 | 50_000..50_002 | 50_010..50_012);
    let stepped = stepped_equals_skipped_in(sim_core::FRANCE, TeamId(501),
        &|career| career.world.calendar().iter().any(|event| tie(event.id)));
    let ties: Vec<_> = stepped.world.calendar().iter().filter(|event| tie(event.id)).collect();
    assert_eq!(ties.len(), 2 + 3 + 4);
    assert!(ties.iter().all(|e| stepped.world.results().contains_key(&e.id)));
}

/// Spain's and Turkey's playoffs (M4c P4, P5), the third division's over two groups: a
/// season stepped and reloaded through them ends as one skipped. Slow; run in release.
#[test]
#[ignore]
fn grouped_playoffs_reload_and_skip_exactly() {
    let tie = |id: sim_core::EventId| matches!(id.0 % 1_000_000, 70_200..70_400);
    for (pack, managed, ties) in [(sim_core::SPAIN, TeamId(201), 6 + 12), (sim_core::TURKEY, TeamId(601), 5 + 10)] {
        let stepped = stepped_equals_skipped_in(pack, managed,
            &|career| career.world.calendar().iter().any(|event| tie(event.id)));
        let played: Vec<_> = stepped.world.calendar().iter().filter(|event| tie(event.id)).collect();
        assert_eq!(played.len(), ties, "{pack}");
        assert!(played.iter().all(|e| stepped.world.results().contains_key(&e.id)));
    }
}

/// Italy's playoffs and playouts (M4c P6): 28 clubs in Serie C's, whose rounds are drawn, and
/// ties a wide enough gap cancels. A season stepped and reloaded through them ends as one
/// skipped. Slow; run in release.
#[test]
#[ignore]
fn italian_playoffs_reload_and_skip_exactly() {
    let local = |id: sim_core::EventId| id.0 % 1_000_000;
    let stepped = stepped_equals_skipped_in(sim_core::ITALY, TeamId(301),
        &|career| career.world.calendar().iter().any(|event| (70_200..71_400).contains(&local(event.id))));
    let count = |ids: std::ops::Range<u64>| {
        let ties: Vec<_> = stepped.world.calendar().iter().filter(|e| ids.contains(&local(e.id))).collect();
        assert!(ties.iter().all(|e| stepped.world.results().contains_key(&e.id)));
        ties.len()
    };
    assert_eq!(count(70_300..70_400), 39);
    let (serie_b, playout, playouts) = (count(70_200..70_300), count(71_200..71_300), count(71_300..71_400));
    assert!([0, 8].contains(&serie_b), "{serie_b} matches");
    assert!([0, 2].contains(&playout) && playouts <= 12 && playouts % 2 == 0, "{playout}, {playouts}");
}

/// The FA Cup (M4a D5): from 1 December, before round three's draw, a copy stepped stop
/// by stop and reloaded after every step ends the season equal to a copy skipped on four
/// workers, through every draw and every league match a draw moved. Slow; run in release.
#[test]
#[ignore]
fn english_cup_reload_and_skip_exactly() {
    let december: sim_core::SimInstant = "2026-12-01T00:00:00Z".parse().unwrap();
    let cup = |id: sim_core::EventId| (30_000..30_063).contains(&(id.0 % 1_000_000));
    let stepped = stepped_equals_skipped(&|career| career.world.now() >= december);
    let ties: Vec<_> = stepped.world.calendar().iter().filter(|e| cup(e.id)).collect();
    assert_eq!(ties.len(), 63, "every FA Cup tie");
    assert!(ties.iter().all(|e| stepped.world.results().contains_key(&e.id)));
}

/// Cases over a season's turn: an order made after the last matchday, which the manager
/// appeals in June, one ordered and varied in the second season, and a ban from January to
/// January. A copy reloaded after every stop and one skipped on four workers agree in
/// December, where both tables show what the cases took by hand. Slow; run in release.
#[test]
#[ignore]
fn cases_reload_and_skip_exactly_into_a_second_season() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("cases.sqlite");
    let systems = sim_core::Systems {
        contracts: true, sackings: false, ..sim_core::Systems::new_career(MatchEngine::V2)
    };
    let cases = serde_json::from_str(r#"[
        {"id": 1, "club": "ARS", "events": [
            {"at": "2027-06-07T09:00:00Z", "decision": "upheld"}, {"at": "2027-06-08T09:00:00Z", "decision": {"deduct": 9}}]},
        {"id": 2, "club": "CHE", "events": [
            {"at": "2027-05-01T09:00:00Z", "decision": "upheld"}, {"at": "2027-09-10T09:00:00Z", "decision": {"deduct": 7}},
            {"at": "2027-09-11T09:00:00Z", "decision": "appeal"}, {"at": "2027-10-20T09:00:00Z", "decision": {"vary": 4}}]},
        {"id": 3, "club": "LIV", "events": [
            {"at": "2027-01-01T09:00:00Z", "decision": "upheld"},
            {"at": "2027-01-02T09:00:00Z", "decision": {"registration_ban": {"days": 380, "renewals": true}}}]}
    ]"#).unwrap();
    create_league_with_cases(&save, sim_core::PREMIER_LEAGUE, 4, TeamId(102), MatchEngine::V2, None, systems, cases).unwrap();
    let four = "4".parse::<WorkerCount>().unwrap();
    let play = |save: &Path, end: &str, until: Option<Until>, workers: WorkerCount| {
        let end: sim_core::SimInstant = end.parse().unwrap();
        loop {
            let career = load(save).unwrap();
            if career.world.now() >= end {
                return career;
            }
            if let Some(view) = career.world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                && view.at_deadline
                && !view.sheet_submitted
            {
                submit_lineup(save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
            }
            let until = until.filter(|_| !career.world.season_ended());
            let next = AdvanceCommand::new(until.unwrap_or(Until::NextStop)).unwrap();
            let live = advance(save, next, workers).unwrap().0;
            assert_eq!(load(save).unwrap().world.state_hash(), live.world.state_hash(), "reload at {}", live.world.now());
        }
    };
    let june = "2027-06-10T09:00:00Z";
    let career = play(&save, june, Some(Until::Instant(june.parse().unwrap())), four);
    assert_eq!(career.world.appealable().len(), 1);
    // Nothing comes off the finished table.
    assert!(career.world.division_table(1).unwrap().iter().all(|row| row.adjustment == 0));
    let (career, receipt) = appeal(&save, AppealCommand::new(1, true, false, career.revision).unwrap()).unwrap();
    assert!(receipt.last > "2027-10-07T00:00:00Z".parse().unwrap());
    assert_eq!(load(&save).unwrap().world.state_hash(), career.world.state_hash());
    let skipped = dir.path().join("skipped.sqlite");
    backup(&save, &skipped).unwrap();
    let end = "2027-12-01T12:00:00Z";
    let at = Some(Until::Instant(end.parse().unwrap()));
    play(&save, "2027-11-08T12:00:00Z", None, WorkerCount::ONE);
    let stepped = play(&save, end, at, WorkerCount::ONE);
    let skipped = play(&skipped, end, at, four);
    assert_eq!((stepped.world.now(), stepped.world.state_hash()), (skipped.world.now(), skipped.world.state_hash()));
    let table = stepped.world.division_table(1).unwrap();
    for row in &table {
        let off = match row.team.0 {
            // What the tribunal left of the nine: the last decision in the case says.
            102 => stepped.world.cases().iter().rfind(|e| e.id == 1).map_or(0, |e| i32::from(e.deduction)),
            _ if stepped.world.matchday().unwrap().clubs[&row.team].code == "CHE" => 4,
            _ => 0,
        };
        assert_eq!(row.adjustment, -off, "{:?}", row.team);
        assert_eq!(row.points, (3 * row.won + row.drawn) as i32 - off);
    }
    // The ban kept no graduate out. Who else may come is `check_ban`'s business in
    // `world/cases/seasons.rs`, which can see who was fit.
    let state = stepped.world.matchday().unwrap();
    let from: sim_core::SimInstant = "2027-01-02T09:00:00Z".parse().unwrap();
    let liverpool = state.clubs.values().find(|club| club.code == "LIV").unwrap().id;
    let graduates = state.contracts.iter().filter(|c| c.team == liverpool && c.signed >= from)
        .filter(|c| sim_core::contract::joined_from_outside(c.person) == Some(false)).count();
    assert_eq!(graduates, sim_core::contract::YOUTH_INTAKE);
}

/// Play a new career to the first moment `start` holds, then step one copy stop
/// by stop to the season's end, checking a reload after every step, and skip another to
/// full time on four workers: both must end with the same hash. Returns the stepped one.
fn stepped_equals_skipped(start: &dyn Fn(&Career) -> bool) -> Career {
    stepped_equals_skipped_in(sim_core::ENGLAND, TeamId(101), start)
}

fn stepped_equals_skipped_in(pack: &str, managed: TeamId, start: &dyn Fn(&Career) -> bool) -> Career {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("world.sqlite");
    let systems = sim_core::Systems::new_career(MatchEngine::V2);
    create_league_with(&save, pack, 1, managed, MatchEngine::V2, None, systems).unwrap();
    let step = |save: &Path, until: Until, workers: WorkerCount| -> Career {
        let career = load(save).unwrap();
        if let Some(view) = career.world.matchday_view().unwrap()
            && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
            && view.at_deadline
            && !view.sheet_submitted
        {
            submit_lineup(save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
        }
        advance(save, AdvanceCommand::new(until).unwrap(), workers).unwrap().0
    };
    let four = "4".parse::<WorkerCount>().unwrap();
    loop {
        let career = step(&save, Until::FullTime, four);
        if start(&career) {
            break;
        }
        assert!(!career.world.season_ended(), "the season ended first");
    }
    let skipped = dir.path().join("skipped.sqlite");
    backup(&save, &skipped).unwrap();
    let mut steps = 0;
    let stepped = loop {
        let live = step(&save, Until::NextStop, WorkerCount::ONE);
        assert_eq!(load(&save).unwrap().world.state_hash(), live.world.state_hash(), "reload after step {steps}");
        steps += 1;
        if live.world.season_ended() {
            break live;
        }
    };
    let skipped = loop {
        let live = step(&skipped, Until::FullTime, four);
        if live.world.season_ended() {
            break live;
        }
    };
    assert_eq!(stepped.world.state_hash(), skipped.world.state_hash(), "stepped over {steps} stops");
    // Nothing is stored of the crowds: each copy works out the same ones, as a reload does.
    let crowds = |world: &World| -> Vec<_> {
        world.calendar().iter().filter_map(|event| world.crowd_of(event.id)).collect()
    };
    let reloaded = load(&save).unwrap().world;
    let seen = crowds(&stepped.world);
    assert!(seen.len() >= stepped.world.results().len() && seen.iter().all(|c| c.crowd <= c.capacity));
    assert!(seen == crowds(&skipped.world) && seen == crowds(&reloaded));
    stepped
}

/// What clubs believe of each idea, who uses it and who has rehearsed the answer are never
/// stored: over a season of sackings and into the next, played at a stretch or a fortnight at a time with a
/// reload at each stop, the matches alone give them back.
#[test]
#[ignore = "a season twice: run in release"]
fn ideas_reload_exactly_and_skipping_gives_the_same() {
    const WEEK: i64 = 7 * 86_400;
    let dir = tempfile::tempdir().unwrap();
    let play = |name: &str, weeks: i64| {
        let save = dir.path().join(name);
        let systems = sim_core::Systems { ideas: true, ..sim_core::Systems::new_career(MatchEngine::V2) };
        let mut career = create_league_with(&save, sim_core::PREMIER_LEAGUE, 1, TeamId(101), MatchEngine::V2, None, systems).unwrap();
        let end = career.world.now().seconds() + 56 * WEEK;
        let mut stopped = None;
        while career.world.now().seconds() < end {
            if let Some(view) = career.world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                && view.at_deadline
                && !view.sheet_submitted
            {
                submit_lineup(&save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
            }
            let next = sim_core::SimInstant::from_seconds((career.world.now().seconds() + weeks * WEEK).min(end));
            // An advance to a date stops at the season's door; only the next stop is past it.
            let until = if stopped == Some(career.world.now()) { Until::NextStop } else { Until::Instant(next) };
            stopped = Some(career.world.now());
            let live = advance(&save, AdvanceCommand::new(until).unwrap(), "4".parse().unwrap()).unwrap().0;
            career = load(&save).unwrap();
            let seen = |career: &Career| serde_json::to_string(&career.world.ideas_view().unwrap()).unwrap();
            assert_eq!((career.world.state_hash(), seen(&career)), (live.world.state_hash(), seen(&live)));
        }
        check_integrity(&save).unwrap();
        let view = career.world.ideas_view().unwrap();
        assert!(!view.changes.is_empty());
        (career.world.now(), career.world.state_hash(), serde_json::to_string(&view).unwrap())
    };
    assert_eq!(play("long.sqlite", 56), play("short.sqlite", 2));
}

/// He hands in his notice in the autumn, or once the season is over: he goes on the Monday
/// that was named, or the first of the next season, whether the career steps with a reload at
/// every stop or skips on four workers.
#[test]
#[ignore = "two seasons: run in release"]
fn a_notice_reloads_and_skips_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let club = sim_core::premier_league_clubs().unwrap()[0].id;
    // The staff's side at each deadline.
    let step = |save: &Path, until: Until, workers: WorkerCount| {
        let mut session = Session::open(save).unwrap();
        let career = session.career().unwrap();
        let revision = career.revision;
        let sheet = career.world.matchday_view().ok().flatten().filter(|view| view.at_deadline && !view.sheet_submitted)
            .and_then(|view| Some((view.next_fixture?.id, view.lineup?)));
        if let Some((fixture, lineup)) = sheet {
            session.submit_lineup(LineupCommand::new(fixture, lineup, revision).unwrap()).unwrap();
        }
        session.advance(AdvanceCommand::new(until).unwrap(), workers).unwrap();
        session.into_career()
    };
    let four: WorkerCount = "4".parse().unwrap();
    // The first career whose board keeps him until June.
    let (save, june) = (1..20).find_map(|seed| {
        let (save, june) = (dir.path().join(format!("autumn{seed}.sqlite")), dir.path().join(format!("june{seed}.sqlite")));
        create_league_with(&save, "premier-league", seed, club, MatchEngine::V2, None, sim_core::Systems::new_career(MatchEngine::V2)).unwrap();
        for _ in 0..16 {
            step(&save, Until::FullTime, four);
        }
        backup(&save, &june).unwrap();
        while !step(&june, Until::FullTime, four).world.season_ended() {}
        load(&june).unwrap().world.managed_club().map(|_| (save, june))
    }).expect("one of twenty is kept");
    for (save, spring) in [(save, false), (june, true)] {
        let mut session = Session::open(&save).unwrap();
        let revision = session.career().unwrap().revision;
        let notice = session.resign(7, true, revision).unwrap();
        assert_eq!(session.resign(7, true, revision).unwrap(), notice, "a retry");
        drop(session);
        let skipped = dir.path().join("skipped.sqlite");
        let _ = std::fs::remove_file(&skipped);
        backup(&save, &skipped).unwrap();
        let out = |career: &Career| career.world.managed_club().is_none();
        let stepped = loop {
            let live = step(&save, Until::NextStop, WorkerCount::ONE);
            let again = load(&save).unwrap();
            assert_eq!((again.world.state_hash(), again.world.managed_club()), (live.world.state_hash(), live.world.managed_club()));
            if out(&live) {
                break live;
            }
        };
        let skipped = loop {
            let live = step(&skipped, Until::FullTime, four);
            if out(&live) {
                break live;
            }
        };
        assert_eq!((stepped.world.now(), stepped.world.state_hash()), (skipped.world.now(), skipped.world.state_hash()));
        assert!(notice.leaves.is_some_and(|at| at == stepped.world.now()) || spring && notice.leaves.is_none());
        assert_eq!(stepped.world.why_out(), Some(sim_core::managers::Cause::Resigned));
    }
}

/// A manager in work applies for every job he could have, says yes to the first club that
/// offers him one, has his side until the next morning at six, and takes charge of the new
/// one at its appointment: the same whether the career steps and reloads or skips on four
/// workers. Slow; run in release.
#[test]
#[ignore]
fn a_move_to_another_club_reloads_and_skips_exactly() {
    use sim_core::{Verdict, managers::Cause};
    let dir = tempfile::tempdir().unwrap();
    let four: WorkerCount = "4".parse().unwrap();
    let club = sim_core::premier_league_clubs().unwrap().iter().find(|club| club.code == "HUL").unwrap().id;
    // The staff's side at each deadline.
    let step = |save: &Path, until: Until, workers: WorkerCount| {
        let mut session = Session::open(save).unwrap();
        let career = session.career().unwrap();
        let revision = career.revision;
        let sheet = career.world.matchday_view().ok().flatten().filter(|view| view.at_deadline && !view.sheet_submitted)
            .and_then(|view| Some((view.next_fixture?.id, view.lineup?)));
        if let Some((fixture, lineup)) = sheet {
            session.submit_lineup(LineupCommand::new(fixture, lineup, revision).unwrap()).unwrap();
        }
        session.advance(AdvanceCommand::new(until).unwrap(), workers).unwrap();
        session.into_career()
    };
    let offered = |save: &Path| load(save).unwrap().world.jobs().unwrap().vacancies.into_iter()
        .find(|v| v.verdict == Some(Verdict::Offered));
    // The first career in which somebody wants him within two seasons, before he is sacked.
    let (save, offer) = (1..20).find_map(|seed| {
        let save = dir.path().join(format!("{seed}.sqlite"));
        create_league_with(&save, sim_core::ENGLAND, seed, club, MatchEngine::V2, None, sim_core::Systems::new_career(MatchEngine::V2)).unwrap();
        let mut seasons = 0;
        while seasons < 2 {
            let live = step(&save, Until::FullTime, four);
            live.world.managed_club()?;
            seasons += usize::from(live.world.season_ended());
            if let Some(offer) = offered(&save) {
                return Some((save, offer));
            }
            for v in live.world.jobs().unwrap().vacancies.iter().filter(|v| v.verdict.is_none() && v.eligible && !v.applied) {
                let revision = load(&save).unwrap().revision;
                job(&save, JobCommand::new(v.code.clone(), false, revision).unwrap()).unwrap();
            }
        }
        None
    }).expect("somebody wants him");
    let revision = load(&save).unwrap().revision;
    let (live, vacancy) = job(&save, JobCommand::new(offer.code.clone(), true, revision).unwrap()).unwrap();
    let goes = live.world.goes_on().unwrap();
    assert!(goes > live.world.now() && goes < vacancy.appointed && goes.seconds() - live.world.now().seconds() <= 86_400);
    assert_eq!(live.world.managed_club(), Some(club), "his until the morning");
    assert!(job(&save, JobCommand::new(offer.code.clone(), true, live.revision).unwrap()).is_err());
    assert!(Session::open(&save).unwrap().resign(7, true, live.revision).is_err(), "he is going already");
    let skipped = dir.path().join("skipped.sqlite");
    backup(&save, &skipped).unwrap();
    let state = |career: &Career| {
        let jobs = career.world.jobs().unwrap();
        (career.world.state_hash(), career.world.managed_club(), serde_json::to_string(&(jobs, career.world.managers().unwrap())).unwrap())
    };
    let run = |save: &Path, until: Until, workers: WorkerCount| {
        let mut path = Vec::new();
        loop {
            let live = step(save, until, workers);
            assert_eq!(state(&load(save).unwrap()), state(&live), "a reload at {}", live.world.now());
            let (now, has) = (live.world.now(), live.world.managed_club());
            assert_eq!(has, if now < goes { Some(club) } else if now < vacancy.appointed { None } else { Some(vacancy.club) });
            if now == goes {
                assert_eq!(live.world.why_out(), Some(Cause::Poached));
            }
            if now == goes || now == vacancy.appointed {
                path.push((now, state(&live)));
            }
            // A few matches with his new side.
            if now > vacancy.appointed && live.world.jobs().unwrap().career.last().unwrap().games == 3 {
                path.push((now, state(&live)));
                return path;
            }
        }
    };
    let stepped = run(&save, Until::NextStop, WorkerCount::ONE);
    assert_eq!(stepped.iter().map(|(at, _)| *at).take(2).collect::<Vec<_>>(), [goes, vacancy.appointed], "a stop at each");
    // Skipping stops at full time where stepping stops first at the third match's end.
    assert!(stepped == run(&skipped, Until::FullTime, four), "skipping gives the same");
    // His old club has someone else, and would have him back.
    let managers = load(&save).unwrap().world.managers().unwrap();
    assert!(managers.clubs.iter().all(|row| row.yours == (row.team == vacancy.club)));
}

/// Board model 3: a manager fielding his worst side at the English world's weakest
/// Premier League club is sacked at the same Monday review whether the career steps stop
/// by stop, reloading each time, or skips on four workers. Out of work, a reload rebuilds his spells, the
/// career skips to the season's end exactly as it steps week by week, and his
/// applications and acceptance survive a reload until he takes charge of his new club.
/// Slow; run in release.
#[test]
#[ignore]
fn a_sacked_manager_reloads_and_skips_exactly() {
    use sim_core::{Position, Verdict};
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("sacked.sqlite");
    let weakest = sim_core::premier_league_clubs().unwrap().iter()
        .find(|club| club.code == "HUL").unwrap().id;
    let systems = sim_core::Systems::new_career(MatchEngine::V2);
    // The English world has about 27 vacancies a season. How many end in an offer goes by
    // his record: over six years one in six did for this seed, and none for seed 1, the
    // worst record of sixteen (the plan has the figures).
    create_league_with(&save, sim_core::ENGLAND, 5, weakest, MatchEngine::V2, None, systems).unwrap();
    // The worst fit keeper and ten worst fit outfielders, at each deadline.
    let step = |save: &Path, until: Until, workers: WorkerCount| -> (Career, AdvanceReport) {
        let career = load(save).unwrap();
        if let Some(view) = career.world.matchday_view().unwrap()
            && let Some(fixture) = view.next_fixture.as_ref()
            && view.at_deadline
            && !view.sheet_submitted
        {
            let mut fit: Vec<_> = view.players.iter().filter(|p| p.injury.is_none() && p.suspension.is_none()).collect();
            fit.sort_by_key(|p| (p.estimate, p.id));
            let mut starters: Vec<_> = fit.iter().filter(|p| p.position != Position::Goalkeeper).take(10).map(|p| p.id).collect();
            starters.push(fit.iter().find(|p| p.position == Position::Goalkeeper).unwrap().id);
            let lineup = Lineup { starters, bench: Vec::new() };
            submit_lineup(save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
        }
        advance(save, AdvanceCommand::new(until).unwrap(), workers).unwrap()
    };
    let sacked = |report: &AdvanceReport| report.events.iter().any(|e| matches!(e.kind, DomainEventKind::ManagerSacked { .. }));
    let four = "4".parse::<WorkerCount>().unwrap();
    let skipped = dir.path().join("skipped.sqlite");
    backup(&save, &skipped).unwrap();
    let mut steps = 0;
    let stepped = loop {
        let (live, report) = step(&save, Until::NextStop, WorkerCount::ONE);
        assert_eq!(load(&save).unwrap().world.state_hash(), live.world.state_hash(), "reload after step {steps}");
        steps += 1;
        if sacked(&report) {
            break live;
        }
        assert!(!live.world.season_ended(), "the board kept him all season");
    };
    let skipped_live = loop {
        let (live, report) = step(&skipped, Until::FullTime, four);
        if sacked(&report) {
            break live;
        }
        assert!(!live.world.season_ended());
    };
    assert_eq!(stepped.world.now(), skipped_live.world.now(), "sacked at the same review");
    assert_eq!(stepped.world.state_hash(), skipped_live.world.state_hash(), "stepped over {steps} stops");
    assert_eq!(stepped.world.managed_club(), None);
    // Out of work and idle, week-by-week steps (reloading each time) equal one skip to
    // the season's end.
    let season = dir.path().join("season.sqlite");
    backup(&save, &season).unwrap();
    let weekly = dir.path().join("weekly.sqlite");
    backup(&save, &weekly).unwrap();
    let idle = loop {
        let (live, _) = step(&weekly, Until::FullTime, WorkerCount::ONE);
        assert_eq!(load(&weekly).unwrap().world.state_hash(), live.world.state_hash(), "reload out of work");
        if live.world.season_ended() {
            break live;
        }
    };
    // Skips to the season's end stop only at each draw and playoff stage.
    let one = loop {
        let live = advance(&season, AdvanceCommand::new(Until::SeasonEnd).unwrap(), four).unwrap().0;
        if live.world.season_ended() {
            break live;
        }
    };
    assert_eq!(idle.world.state_hash(), one.world.state_hash(), "out of work, weekly against season skips");
    let managers = |world: &World| serde_json::to_string(&world.managers().unwrap()).unwrap();
    assert_eq!(managers(&idle.world), managers(&one.world), "the same managers at the same clubs");
    assert_eq!(managers(&load(&season).unwrap().world), managers(&one.world), "and after a reload");
    // Looking for work: apply for every vacancy in range and accept the first offer.
    let mut applied = 0;
    let mut accepted = None;
    for _ in 0..400 {
        let career = load(&save).unwrap();
        let jobs = career.world.jobs().unwrap();
        if let Some(offer) = jobs.vacancies.iter().find(|v| v.verdict == Some(Verdict::Offered)) {
            let command = JobCommand::new(offer.code.clone(), true, career.revision).unwrap();
            let (live, vacancy) = job(&save, command).unwrap();
            assert_eq!(load(&save).unwrap().world.state_hash(), live.world.state_hash(), "reload after accepting");
            accepted = Some(vacancy);
            break;
        }
        for v in jobs.vacancies.iter().filter(|v| v.verdict.is_none() && v.eligible && !v.applied) {
            let revision = load(&save).unwrap().revision;
            let (live, _) = job(&save, JobCommand::new(v.code.clone(), false, revision).unwrap()).unwrap();
            assert_eq!(load(&save).unwrap().world.state_hash(), live.world.state_hash(), "reload after applying");
            applied += 1;
        }
        step(&save, Until::FullTime, WorkerCount::ONE);
    }
    let vacancy = accepted.expect("an offer within 400 steps");
    // Other stops (a playoff stage) may come first; none passes the appointment.
    let live = loop {
        let (live, _) = step(&save, Until::FullTime, WorkerCount::ONE);
        assert_eq!(live.world.managed_club().is_some(), live.world.now() >= vacancy.appointed);
        if live.world.now() >= vacancy.appointed {
            break live;
        }
    };
    assert_eq!(live.world.now(), vacancy.appointed, "he takes charge at the appointment");
    assert_eq!(live.world.managed_club(), Some(vacancy.club));
    assert_eq!(load(&save).unwrap().world.state_hash(), live.world.state_hash(), "reload at the appointment");
    let live = step(&save, Until::FullTime, WorkerCount::ONE).0;
    assert_eq!(load(&save).unwrap().world.state_hash(), live.world.state_hash(), "reload at the new club");
    println!("applied {applied}, joined {:?} on {}", vacancy.club, vacancy.appointed);
}
