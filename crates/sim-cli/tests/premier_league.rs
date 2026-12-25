use std::{path::Path, process::Command};

fn run(career: &Path, action: &str, args: &[&str]) -> String {
    let mut command = Command::new(env!("CARGO_BIN_EXE_sim-cli"));
    command.arg(action);
    if action == "new" {
        command.arg("--out");
    }
    let output = command.arg(career).args(args).output().unwrap();
    assert!(
        output.status.success(),
        "{command:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).unwrap()
}

#[test]
fn premier_league_seeds_only_the_opening_results_and_plays_from_the_real_kickoff() {
    let dir = tempfile::tempdir().unwrap();
    let career = dir.path().join("arsenal.sqlite");
    run(
        &career,
        "new",
        &["--pack", "premier-league", "--club", "ARS"],
    );
    let fixtures = run(&career, "fixtures", &[]);
    assert_eq!(fixtures.lines().count(), 38);
    assert_eq!(fixtures.matches("(historical)").count(), 3);
    assert_eq!(fixtures.matches("Scheduled").count(), 35);
    assert!(
        fixtures
            .lines()
            .any(|line| line.starts_with("2026-09-06T16:30:00+01:00")
                && line.ends_with("2–1 (historical)"))
    );
    let status = run(&career, "status", &[]);
    assert!(status.contains("Sunderland v Arsenal · 2026-09-12T20:00:00+01:00"));
    assert!(run(&career, "match", &[]).contains("No simulated match yet"));
    let baseline = run(&career, "table", &[]);
    let (standings, latest_results) = baseline
        .split_once("\n\nLatest results\n")
        .expect("table includes the latest results");
    assert_eq!(standings.lines().count(), 21);
    assert!(standings.lines().any(|row| {
        row.split_whitespace()
            .skip(1)
            .eq(["Arsenal", "3", "3", "0", "0", "5", "9"])
    }));
    assert_eq!(latest_results.lines().count(), 10);
    let latest = latest_results.lines().last().unwrap();
    assert_eq!(
        latest.split_whitespace().collect::<Vec<_>>(),
        ["2026-09-06T16:30", "Arsenal", "2–1", "Chelsea"]
    );

    let first_stop = run(&career, "advance", &[]);
    assert!(first_stop.contains("Team sheet due at 2026-09-12T18:45:00+01:00"));
    run(
        &career,
        "lineup",
        &[
            "--xi",
            "10202,10204,10205,10206,10207,10210,10211,10212,10216,10217,10218",
            "--bench",
            "10201,10203,10208,10213,10214,10215,10219,10220,10221",
        ],
    );
    assert!(run(&career, "advance", &[]).contains("Halftime · Sunderland"));
    let halftime = run(&career, "match", &[]);
    assert!(halftime.contains("Halftime") && halftime.contains("On target"));
    assert!(halftime.contains("Grade"));
    assert!(run(&career, "sub", &["--off", "10216", "--on", "10219"]).contains("45′:"));
    assert!(run(&career, "squad", &[]).contains("On at 45′"));
    assert!(run(&career, "advance", &[]).contains("Paused at 60′"));
    assert!(run(&career, "sub", &["--off", "10217", "--on", "10220"]).contains("60′:"));
    assert!(run(&career, "status", &[]).contains("2 of 5 substitutions and 1 of 3 windows"));
    let result = run(&career, "advance", &["--until", "full-time", "--workers", "4"]);
    assert!(result.contains("Sunderland") && result.contains("Arsenal"));
    let report = run(&career, "match", &[]);
    assert!(report.contains("Full time") && report.contains("xG"));
    assert!(report.contains("Substitution · Arsenal") && report.contains("Grade"));
    let squad = run(&career, "squad", &[]);
    assert!(squad.contains("Cond") && squad.contains("Form"));
    run(&career, "integrity", &[]);
    assert_eq!(
        run(&career, "fixtures", &[])
            .matches("(historical)")
            .count(),
        3
    );
}

#[test]
fn the_same_elevens_replay_the_same_fixture_from_either_dugout() {
    let dir = tempfile::tempdir().unwrap();
    let play = |club| {
        let path = dir.path().join(club);
        run(&path, "new", &["--pack", "premier-league", "--club", club, "--seed", "25"]);
        run(&path, "advance", &[]);
        run(&path, "lineup", &["--auto"]);
        run(&path, "advance", &["--until", "full-time"]);
        let career = sim_store::load(&path).unwrap();
        let state = career.world.matchday().unwrap();
        let fixture = career.world.matchday_view().unwrap().unwrap().last_match.unwrap().fixture.id;
        // The replay shows when the AI side changed its posture with the score.
        let feed = career.world.match_feed(fixture).unwrap().expect("a v2 match");
        let posture = feed
            .events
            .iter()
            .find(|e| e.kind == sim_core::v2::EventKind::Posture)
            .map(|e| sim_core::v2::feed::clock(feed.second_half_at, e.t) as u32);
        (state.played[&fixture].clone(), posture)
    };
    // Only the AI side makes changes the manager has not asked for (substitutions and
    // posture), so the two careers agree on the elevens and on every shot until then.
    let ((arsenal, ars_posture), (sunderland, sun_posture)) = (play("ARS"), play("SUN"));
    let first_change = arsenal
        .substitutions
        .iter()
        .chain(&sunderland.substitutions)
        .map(|change| change.second)
        .chain(ars_posture)
        .chain(sun_posture)
        .min()
        .unwrap();
    let before = |played: &sim_core::PlayedFixture| {
        played
            .shots
            .iter()
            .filter(|shot| shot.second < first_change)
            .cloned()
            .collect::<Vec<_>>()
    };
    assert!(!before(&arsenal).is_empty());
    assert_eq!(before(&arsenal), before(&sunderland));
    let starters = |played: &sim_core::PlayedFixture| {
        let entering: Vec<_> = played.substitutions.iter().map(|c| c.on).collect();
        let mut ids: Vec<_> = played
            .appearances
            .iter()
            .map(|a| a.person)
            .filter(|id| !entering.contains(id))
            .collect();
        ids.sort_unstable();
        ids
    };
    assert_eq!(starters(&arsenal), starters(&sunderland));
}

#[test]
fn retrying_an_automatic_sheet_keeps_the_committed_revision() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("arsenal.sqlite");
    run(&path, "new", &["--pack", "premier-league", "--club", "ARS"]);
    let args = ["--auto", "--command-id", "31337"];
    let submitted = run(&path, "lineup", &args);
    assert_eq!(submitted, run(&path, "lineup", &args));
}

#[test]
fn simulated_appeal_is_public_by_date_and_survives_reload() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("case.json");
    let example = include_str!("../../../data/examples/simulated-points-case.json");
    // Complete the appeal before the first managed fixture for a short replay test.
    std::fs::write(&input, example.replace("2026-10-12T09", "2026-09-12T10")).unwrap();
    let stepped = dir.path().join("stepped.sqlite");
    let skipped = dir.path().join("skipped.sqlite");
    for save in [&stepped, &skipped] {
        run(save, "new", &["--pack", "premier-league", "--club", "ARS", "--case-file", input.to_str().unwrap()]);
    }
    std::fs::remove_file(input).unwrap();
    assert_eq!(run(&stepped, "cases", &[]).trim(), "No public case decisions.");
    let until = |date: &str| {
        run(&stepped, "advance", &["--until", date]);
        run(&stepped, "table", &[])
    };
    let table = until("2026-09-10T09:00:00+01:00");
    assert!(table.contains("Arsenal earned 9 points, simulated adjustment -10, net -1"));
    assert!(!run(&stepped, "cases", &[]).contains("Appeal"));
    assert!(until("2026-09-11T09:00:00+01:00").contains("net -1"));
    assert!(run(&stepped, "cases", &[]).contains("Appeal filed"));
    assert!(!until("2026-09-12T09:00:00+01:00").contains("simulated adjustment"));
    let end = "2026-09-12T10:00:00+01:00";
    assert!(until(end).contains("simulated adjustment -6, net 3"));
    run(&skipped, "advance", &["--until", end, "--workers", "4"]);
    assert_eq!(run(&stepped, "hash", &[]), run(&skipped, "hash", &[]));
    assert_eq!(run(&stepped, "cases", &[]), run(&skipped, "cases", &[]));
    run(&skipped, "integrity", &[]);
}

/// The manager appeals an order the scenario leaves standing. The outcome is drawn once:
/// a career that stops at every step and one that skips to the end agree on it.
#[test]
fn an_appeal_by_the_manager_survives_reload_and_skipping() {
    let dir = tempfile::tempdir().unwrap();
    let input = dir.path().join("case.json");
    std::fs::write(&input, r#"[{"id":1,"club":"ARS","events":[
        {"at":"2026-09-10T09:00:00+01:00","decision":"upheld"},
        {"at":"2026-09-11T09:00:00+01:00","decision":{"deduct":10}}]}]"#).unwrap();
    let stepped = dir.path().join("stepped.sqlite");
    let skipped = dir.path().join("skipped.sqlite");
    let end = "2027-01-20T09:00:00+00:00";
    for save in [&stepped, &skipped] {
        run(save, "new", &["--pack", "premier-league", "--club", "ARS", "--no-sackings", "--case-file", input.to_str().unwrap()]);
        run(save, "advance", &["--until", "2026-09-11T10:00:00+01:00"]);
        assert!(run(save, "cases", &[]).contains("You can appeal case 1"));
        assert!(run(save, "appeal", &["--case", "1", "--stay"]).contains("Appeal filed in case 1"));
        run(save, "integrity", &[]);
    }
    // The longest hearing is 120 days, so by January it has been decided.
    let play = |save: &std::path::Path, stops: &[&str]| {
        for (at, stop) in stops.iter().enumerate() {
            for step in 0..80 {
                // The sheet handed in before a stop still stands after it.
                if at == 0 || step > 0 {
                    run(save, "lineup", &["--auto"]);
                }
                run(save, "advance", &["--until", stop]);
                if run(save, "status", &[]).contains(&stop[..10]) {
                    break;
                }
            }
        }
    };
    play(&stepped, &["2026-10-03T09:00:00+01:00", "2026-11-21T09:00:00+00:00", end]);
    play(&skipped, &[end]);
    let cases = run(&stepped, "cases", &[]);
    assert!(["affirmed", "varied", "set aside", "new hearing"].iter().any(|what| cases.contains(what)), "{cases}");
    assert_eq!(cases, run(&skipped, "cases", &[]));
    assert_eq!(run(&stepped, "table", &[]), run(&skipped, "table", &[]));
    assert_eq!(run(&stepped, "hash", &[]), run(&skipped, "hash", &[]));
}
