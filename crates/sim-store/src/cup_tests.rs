//! The domestic cups through the save (cups model 1), in careers with every system on.

use sim_core::{TeamId, Until, WorkerCount};

use super::*;

/// A copy stepped stop by stop on one worker, reloaded after every step, and one skipped on
/// four agree in September of the second season: through every draw of the first, the league
/// matches they moved, two-legged ties, the turn that draws the next cup, and the money.
fn stepped_equals_skipped(pack: &str, club: u64, ties: std::ops::RangeInclusive<usize>, europe: bool) {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("stepped.sqlite");
    create_whole_country(&save, pack, 5, TeamId(club), None, true, europe, None).unwrap();
    let skipped = dir.path().join("skipped.sqlite");
    backup(&save, &skipped).unwrap();
    let (late, end) = ("2027-09-10T00:00:00Z", "2027-09-20T12:00:00Z");
    let instant = |text: &str| text.parse::<sim_core::SimInstant>().unwrap();
    let play = |save: &Path, until: &str, stop: Until, workers: WorkerCount, reload: bool| {
        loop {
            let career = load(save).unwrap();
            if career.world.now() >= instant(until) {
                return career;
            }
            if let Some(view) = career.world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                && view.at_deadline
                && !view.sheet_submitted
            {
                submit_lineup(save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
            }
            let stop = if career.world.season_ended() { Until::NextStop } else { stop };
            let live = advance(save, AdvanceCommand::new(stop).unwrap(), workers).unwrap().0;
            if reload {
                assert_eq!(load(save).unwrap().world.state_hash(), live.world.state_hash(), "{pack}: reload at {}", live.world.now());
            }
        }
    };
    let four = "4".parse::<WorkerCount>().unwrap();
    play(&save, late, Until::NextStop, WorkerCount::ONE, true);
    let stepped = play(&save, end, Until::Instant(instant(end)), WorkerCount::ONE, true);
    let skipped = play(&skipped, end, Until::Instant(instant(end)), four, false);
    assert_eq!((stepped.world.now(), stepped.world.state_hash()), (skipped.world.now(), skipped.world.state_hash()), "{pack}");
    check_integrity(&save).unwrap();

    let views = stepped.world.cup_views(Some(2026)).unwrap();
    let cup = views.last().unwrap();
    assert!(cup.honour.is_some(), "{pack}: nobody won the {}", cup.name);
    let played: usize = cup.rounds.iter().map(|round| round.ties.len()).sum();
    assert!(ties.contains(&played), "{pack}: {played} ties");
    assert_eq!(views, skipped.world.cup_views(Some(2026)).unwrap());
    // The page is the same view.
    let page = pages::answer(&stepped, &serde_json::from_str(r#"{"page":"cups","season":2026}"#).unwrap()).unwrap();
    assert_eq!(page, serde_json::to_value(&views).unwrap());
    if europe {
        for season in [2026, 2027] {
            let view = stepped.world.europe_view(Some(season)).unwrap().unwrap();
            assert_eq!(Some(&view), skipped.world.europe_view(Some(season)).unwrap().as_ref());
            assert_eq!(view.competitions.iter().all(|c| c.winner.is_some()), season == 2026);
            let ask = serde_json::from_value(serde_json::json!({ "page": "europe", "season": season })).unwrap();
            assert_eq!(pages::answer(&stepped, &ask).unwrap(), serde_json::to_value(&view).unwrap());
        }
        // The rows a guest's appearances refer to are there, and never come back as ours.
        assert!(stepped.world.matchday().unwrap().players.keys().all(|id| !id.is_guest()));
    }
}

// The ties from the round a career opens in, two legs counting as one. England: round four's
// 16 are five clubs already through and the winners of 11 ties, then 15 to the trophy, 26.
// Germany: 32 clubs, 31 ties. Italy: two ties complete the last 16, then 15, 17. Spain: 78
// clubs come in, so 77. France: 63 from the last 64 and round eight's before it. Turkey: 27 in
// round four, 16 in round five and 15 after them, and round three's before.
macro_rules! in_country {
    ($($name:ident: $pack:expr, $club:expr, $ties:expr, $europe:expr;)*) => {$(
        #[test]
        #[ignore = "two seasons of a country with everything on: run in release"]
        fn $name() {
            stepped_equals_skipped($pack, $club, $ties, $europe);
        }
    )*};
}
in_country! {
    english_cups_reload_and_skip_exactly: sim_core::ENGLAND, 102, 26..=26, false;
    three_tier_english_cups_reload_and_skip_exactly: sim_core::ENGLAND_THREE, 102, 26..=26, false;
    german_cup_reloads_and_skips_exactly: sim_core::GERMANY, 401, 31..=31, false;
    french_cup_reloads_and_skips_exactly: sim_core::FRANCE, 501, 64..=120, false;
    spanish_cup_reloads_and_skips_exactly: sim_core::SPAIN, 201, 77..=77, false;
    italian_cup_reloads_and_skips_exactly: sim_core::ITALY, 301, 17..=17, false;
    turkish_cup_reloads_and_skips_exactly: sim_core::TURKEY, 601, 60..=140, false;
    english_clubs_in_europe_reload_and_skip_exactly: sim_core::ENGLAND, 102, 26..=26, true;
    german_clubs_in_europe_reload_and_skip_exactly: sim_core::GERMANY, 409, 31..=31, true;
    french_clubs_in_europe_reload_and_skip_exactly: sim_core::FRANCE, 513, 64..=120, true;
    spanish_clubs_in_europe_reload_and_skip_exactly: sim_core::SPAIN, 215, 77..=77, true;
    italian_clubs_in_europe_reload_and_skip_exactly: sim_core::ITALY, 309, 17..=17, true;
    turkish_clubs_in_europe_reload_and_skip_exactly: sim_core::TURKEY, 609, 60..=140, true;
}
