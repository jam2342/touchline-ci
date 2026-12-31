//! Challenges through the save (spec 10 §5.12, planning/m9-challenges-plan.md).

use sim_core::challenge::{Kind, Outcome, Why};
use sim_core::{ENGLAND, SimInstant, TeamId, WorkerCount};

use super::*;

/// A club of the Premier League and one of the Championship.
const TOP: TeamId = TeamId(101);

fn new(save: &Path, club: TeamId, challenge: Option<Kind>, books: bool) -> Result<Career, StoreError> {
    let systems = sim_core::Systems {
        contracts: true, sackings: false, cups: true, challenge, ..sim_core::Systems::new_career(MatchEngine::V2)
    };
    let controls = Controls { budgets: true, transfers: true, ..Default::default() };
    let opening = books.then(|| Opening::Controlled(Box::new(sim_core::england_synthetic_pack()), controls));
    create_league_with_finance(save, ENGLAND, 6, club, MatchEngine::V2, None, systems, Vec::new(), opening)
}

fn second() -> TeamId {
    sim_core::league_clubs(ENGLAND).unwrap().into_iter().map(|club| club.id)
        .find(|&club| {
            let dir = tempfile::tempdir().unwrap();
            let career = new(&dir.path().join("c.sqlite"), club, Some(Kind::Climb), false);
            career.is_ok()
        }).expect("the Championship's clubs can climb")
}

/// Each asks for the club and the country it needs, and says what it is before a ball is
/// kicked. The points are off the table the day after, and the ban covers three seasons.
#[test]
fn a_challenge_is_set_only_where_it_can_be() {
    let dir = tempfile::tempdir().unwrap();
    let second = second();
    for kind in Kind::ALL {
        for (club, below) in [(TOP, false), (second, true)] {
            for books in [false, true] {
                let save = dir.path().join(format!("{}-{}-{books}.sqlite", kind.name(), club.0));
                let made = new(&save, club, Some(kind), books);
                let fits = match kind {
                    Kind::Climb | Kind::Cup => below,
                    Kind::Thrift => books,
                    _ => true,
                };
                assert_eq!(made.is_ok(), fits, "{kind:?} {club:?} {books}");
                assert_eq!(save.exists(), fits);
                let Ok(career) = made else { continue };
                let view = career.world.challenge().unwrap().unwrap();
                assert_eq!((view.kind, view.team, view.season, view.outcome), (kind, club, 1, Outcome::Open));
                assert_eq!(view.until, format!("{}-06-30", 2026 + kind.seasons()));
                assert_eq!(view.opened, if below { 2 } else { 1 });
                assert_eq!(career.world.challenge().unwrap(), load(&save).unwrap().world.challenge().unwrap());
                let page = pages::answer(&career, &pages::Ask::Challenge).unwrap();
                assert_eq!((&page["kind"], &page["title"]), (&serde_json::json!(kind.name()), &serde_json::json!(pages::words::challenge_about(kind).0)));
                assert!(pages::systems(&career.world).challenge);
            }
        }
    }
    // One league alone has nowhere to go down to.
    let save = dir.path().join("alone.sqlite");
    let systems = sim_core::Systems { challenge: Some(Kind::Adrift), ..sim_core::Systems::new_career(MatchEngine::V2) };
    assert!(create_league_with(&save, sim_core::PREMIER_LEAGUE, 1, TOP, MatchEngine::V2, None, systems).is_err());

    let start = load(&dir.path().join("adrift-101-false.sqlite")).unwrap().world.now();
    let days = |n: i64| SimInstant::from_seconds(start.seconds() + n * 86_400);
    let later = |name: &str| {
        let save = dir.path().join(name);
        advance(&save, AdvanceCommand::new(Until::Instant(days(2))).unwrap(), WorkerCount::ONE).unwrap().0
    };
    let adrift = later("adrift-101-false.sqlite");
    let table = adrift.world.division_table(1).unwrap();
    assert!(table.iter().all(|row| row.adjustment == if row.team == TOP { -12 } else { 0 }));
    assert!(adrift.world.appealable().is_empty(), "he could have it lifted");
    let homegrown = later("homegrown-101-false.sqlite");
    let ban = homegrown.world.cases().last().unwrap().registration_ban.unwrap();
    assert!(!ban.1 && ban.0 > "2029-07-01T00:00:00Z".parse().unwrap());
    assert!(homegrown.world.appealable().is_empty());
}

/// Nothing in play knows of a challenge that opens with no order: every result is a plain
/// career's.
#[test]
fn a_challenge_changes_no_match() {
    let dir = tempfile::tempdir().unwrap();
    let second = second();
    let play = |kind: Option<Kind>| {
        let save = dir.path().join(format!("{}.sqlite", kind.map_or("plain", Kind::name)));
        new(&save, second, kind, false).unwrap();
        let mut open = Session::open(&save).unwrap();
        while open.career().unwrap().world.results().len() < 60 {
            sheet_and_on(&mut open, 1);
        }
        let world = &open.career().unwrap().world;
        (world.now(), world.results().clone())
    };
    let plain = play(None);
    assert!(play(Some(Kind::Climb)) == plain);
    assert!(play(Some(Kind::Cup)) == plain);
}

fn sheet_and_on(open: &mut Session, workers: usize) {
    let career = open.career().unwrap();
    if let Some(view) = career.world.matchday_view().unwrap()
        && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
        && view.at_deadline
        && !view.sheet_submitted
    {
        let command = LineupCommand::new(fixture.id, lineup, career.revision).unwrap();
        open.submit_lineup(command).unwrap();
    }
    open.advance(AdvanceCommand::new(Until::FullTime).unwrap(), workers.to_string().parse().unwrap()).unwrap();
}

/// Twelve points down for a season and into the next: a career reloaded at every stop and one
/// played straight through on four workers agree on the verdict, which is what next season's
/// fixtures say, and it is out on the season's last day, before they are.
#[test]
#[ignore = "a season twice: run in release"]
fn a_season_twelve_down_reloads_and_skips_exactly() {
    let dir = tempfile::tempdir().unwrap();
    let play = |name: &str, reload: bool, workers: usize| {
        let save = dir.path().join(name);
        new(&save, TeamId(104), Some(Kind::Adrift), false).unwrap();
        let mut open = Session::open(&save).unwrap();
        let mut verdict = None;
        for _ in 0..2_000 {
            sheet_and_on(&mut open, workers);
            let view = open.career().unwrap().world.challenge().unwrap();
            if reload {
                let before = open.career().unwrap().world.state_hash();
                open = Session::open(&save).unwrap();
                let again = open.career().unwrap();
                assert!(again.world.state_hash() == before && again.world.challenge().unwrap() == view);
            }
            let world = &open.career().unwrap().world;
            if world.season_ended() {
                verdict = view;
            } else if verdict.is_some() {
                break;
            } else {
                assert_eq!(view.unwrap().outcome, Outcome::Open);
            }
        }
        let career = open.into_career();
        (career.world.state_hash(), career.world.challenge().unwrap().unwrap(), verdict.unwrap(), career)
    };
    let (hash, view, verdict, career) = play("stepped.sqlite", true, 1);
    let skipped = play("skipped.sqlite", false, 4);
    assert_eq!((hash, &view), (skipped.0, &skipped.1));
    // 2027/28's table says where it plays now.
    let top = career.world.division_table(1).unwrap().iter().any(|row| row.team == TeamId(104));
    let expected = if top { (Outcome::Won, Some(Why::Stayed)) } else { (Outcome::Lost, Some(Why::Down)) };
    for v in [&view, &verdict] {
        assert_eq!((v.outcome, v.why.clone(), v.at.as_deref()), (expected.0, expected.1.clone(), Some("2027-06-30")));
    }
}
