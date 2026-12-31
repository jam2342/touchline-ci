//! Training grounds, academies and stands through the save (facilities model 2).

use sim_core::finance::works::Site;
use sim_core::{ENGLAND, SimInstant, TeamId, Until, WorkerCount};

use super::*;

fn new(save: &Path, seed: u64) -> Career {
    let brighton = sim_core::league_clubs(ENGLAND).unwrap().into_iter().find(|c| c.code == "BHA").unwrap().id;
    let systems = sim_core::Systems {
        contracts: true, development: true, youth: true, sackings: false, ..sim_core::Systems::new_career(MatchEngine::V2)
    };
    let controls = Controls { budgets: true, transfers: true, staff: true, tickets: true, facilities: true, ..Default::default() };
    let opening = Opening::Controlled(Box::new(sim_core::england_synthetic_pack()), controls);
    create_league_with_finance(save, ENGLAND, seed, brighton, MatchEngine::V2, None, systems, Vec::new(), Some(opening)).unwrap()
}

fn page(career: &Career) -> serde_json::Value {
    pages::answer(career, &serde_json::from_str(r#"{"page":"facilities"}"#).unwrap()).unwrap()
}

/// The page and the two orders: a project takes its own amount off what the board offers
/// and is in the list, a share is what was said, a retried command does it once, a refusal
/// leaves the save as it was, and a reload gives the same.
#[test]
fn the_facilities_page_and_its_orders() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("f.sqlite");
    let career = new(&save, 3);
    assert!(pages::systems(&career.world).facilities);
    let most = page(&career)["most"].as_i64().unwrap();
    assert!(most > 1_000_000, "{most}");
    let mut session = Session::open(&save).unwrap();
    let act = |text: String| serde_json::from_str::<pages::Act>(&text).unwrap();
    let too_much = act(format!(r#"{{"do":"facilities","action":{{"build":{{"site":"academy","pounds":{}}}}}}}"#, most + 1));
    assert!(session.act(70, career.revision, too_much).is_err());
    assert_eq!(load(&save).unwrap().world.state_hash(), career.world.state_hash());

    let build = FacilityCommand { id: 71, action: FacilityAction::Build { site: Site::Academy, pounds: 1_000_000 }, seen_revision: career.revision };
    let works = session.facilities(build).unwrap().unwrap();
    let hash = load(&save).unwrap().world.state_hash();
    assert_eq!((session.facilities(build).unwrap(), load(&save).unwrap().world.state_hash()), (Some(works), hash));
    let revision = load(&save).unwrap().revision;
    session.act(72, revision, act(r#"{"do":"facilities","action":{"lean":{"academy":650}}}"#.into())).unwrap();

    let after = load(&save).unwrap();
    let view = page(&after);
    assert_eq!((view["leaning"].as_u64(), view["said"].as_bool()), (Some(650), Some(true)));
    let built = view["built"].as_array().unwrap();
    assert_eq!(built.len(), 1);
    assert_eq!((built[0]["academy"].as_i64(), built[0]["training"].as_i64()), (Some(1_000_000), Some(0)));
    assert!(view["most"].as_i64().unwrap() <= most - 1_000_000);
    assert_eq!(page(session.career().unwrap()), view);
    check_integrity(&save).unwrap();
}

/// Money put by for the ground is in the page to the pound and buys no stand it does not
/// cover: the order is refused and leaves the save as it was. A receipt from before there
/// were stands reads as the works it was, and a stand's as a stand.
#[test]
fn money_is_put_by_for_a_stand() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("g.sqlite");
    let career = new(&save, 3);
    let ground = page(&career)["ground"].clone();
    let offers = ground["offers"].as_array().unwrap();
    assert_eq!((offers.len(), ground["saved"].as_i64()), (4, Some(0)));
    let seats: Vec<u64> = offers.iter().map(|o| o["seats"].as_u64().unwrap()).collect();
    assert!(seats.is_sorted() && seats[3] * 4 <= ground["seats"].as_u64().unwrap());
    let mut session = Session::open(&save).unwrap();
    let act = |text: String| serde_json::from_str::<pages::Act>(&text).unwrap();
    session.act(80, career.revision, act(r#"{"do":"facilities","action":{"build":{"site":"ground","pounds":1000000}}}"#.into())).unwrap();
    let after = load(&save).unwrap();
    assert_eq!(page(&after)["ground"]["saved"].as_i64(), Some(1_000_000));
    let order = act(format!(r#"{{"do":"facilities","action":{{"stand":{{"seats":{}}}}}}}"#, seats[0]));
    let refused = session.act(81, after.revision, order).unwrap_err().to_string();
    assert!(refused.contains("put") && refused.contains("by"), "{refused}");
    assert_eq!(load(&save).unwrap().world.state_hash(), after.world.state_hash());
    check_integrity(&save).unwrap();

    let old = r#"{"club":7,"date":"2026-07-20","training":500,"academy":0,"asked":true}"#;
    let FacilityReceipt::Works(works) = serde_json::from_str(old).unwrap() else { panic!("not works") };
    assert_eq!((works.club, works.total()), (7, 500));
    assert_eq!(serde_json::to_string(&FacilityReceipt::Works(works)).unwrap(), old);
    let stand = r#"{"club":7,"date":"2026-07-20","seats":900,"cost":500}"#;
    assert!(matches!(serde_json::from_str(stand).unwrap(), FacilityReceipt::Stand(s) if s.seats == 900));
}

/// A career with facilities is the same played in one go or a few weeks at a time with a
/// reload between, over two Septembers of building and the July the first opens.
#[test]
#[ignore = "two seasons twice: run in release"]
fn facilities_reload_exactly_and_skipping_gives_the_same() {
    const WEEK: i64 = 7 * 86_400;
    let dir = tempfile::tempdir().unwrap();
    let play = |name: &str, step: i64| {
        let save = dir.path().join(name);
        let career = new(&save, 8);
        let start = career.world.now().seconds();
        let end = start + 112 * WEEK;
        let mut open = Session::open(&save).unwrap();
        let command = MarketCommand::new(MarketAction::Assistant(true), open.career().unwrap().revision).unwrap();
        open.market(command).unwrap();
        let revision = open.career().unwrap().revision;
        // What his board has for a project of his, if anything, and his word on the rest.
        let most = page(open.career().unwrap())["most"].as_i64().unwrap();
        let action = if most >= 10_000 {
            FacilityAction::Build { site: Site::Training, pounds: most / 2 }
        } else {
            FacilityAction::Lean { academy: 700 }
        };
        open.facilities(FacilityCommand::new(action, revision).unwrap()).unwrap();
        let (mut reload_at, mut stopped) = (start + step, i64::MIN);
        loop {
            let career = open.career().unwrap();
            let now = career.world.now().seconds();
            if now >= end {
                break;
            }
            if now >= reload_at {
                let said = |c: &Career| (c.world.state_hash(), page(c), c.world.youth(None).map(|v| serde_json::to_string(&v).unwrap()).ok());
                let before = said(career);
                open = Session::open(&save).unwrap();
                assert!(said(open.career().unwrap()) == before, "a reload changed something");
                reload_at += step;
                continue;
            }
            if let Some(view) = career.world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                && view.at_deadline
                && !view.sheet_submitted
            {
                let command = LineupCommand::new(fixture.id, lineup, career.revision).unwrap();
                open.submit_lineup(command).unwrap();
            }
            // Only the next stop opens a new season: a date stops at its door.
            let next = Until::Instant(SimInstant::from_seconds(reload_at.min(end)));
            let until = if now == stopped { Until::NextStop } else { next };
            stopped = now;
            open.advance(AdvanceCommand::new(until).unwrap(), WorkerCount::all()).unwrap();
        }
        let career = load(&save).unwrap();
        check_integrity(&save).unwrap();
        let clubs: Vec<TeamId> = career.world.matchday().unwrap().clubs.keys().copied().collect();
        let built = clubs.iter().map(|t| career.world.books().unwrap().works(t.0 as u32).len()).sum::<usize>();
        assert!(built > 1, "no board built anything");
        (career.world.now(), career.world.state_hash(), page(&career))
    };
    assert!(play("long.sqlite", 112 * WEEK) == play("short.sqlite", 5 * WEEK));
}
