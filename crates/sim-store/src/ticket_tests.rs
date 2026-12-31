//! Ticket prices through the save (tickets model 1).

use sim_core::finance::tickets::{Prices, Setter};
use sim_core::{ENGLAND, SimInstant, TeamId, Until, WorkerCount};

use super::*;

const CLUB: TeamId = TeamId(102);

fn opening(tickets: bool) -> Option<Opening> {
    Some(Opening::Controlled(
        Box::new(sim_core::england_synthetic_pack()),
        Controls { budgets: true, tickets, ..Default::default() },
    ))
}

fn new(save: &Path, seed: u64, tickets: bool) -> Career {
    let systems = sim_core::Systems { contracts: true, sackings: false, ..sim_core::Systems::new_career(MatchEngine::V2) };
    create_league_with_finance(save, ENGLAND, seed, CLUB, MatchEngine::V2, None, systems, Vec::new(), opening(tickets)).unwrap()
}

fn ask(career: &Career, text: &str) -> serde_json::Value {
    pages::answer(career, &serde_json::from_str(text).unwrap()).unwrap()
}

/// The page's rows add up, the first is the season as it stands, and in August nobody sets
/// a price: the refusal leaves the save as it was.
#[test]
fn the_tickets_page_adds_up() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("t.sqlite");
    let career = new(&save, 3, true);
    assert!(pages::systems(&career.world).tickets);
    let page = ask(&career, r#"{"page":"tickets"}"#);
    let at = |row: &serde_json::Value, key: &str| row[key].as_i64().unwrap();
    let rows = page["outlook"].as_array().unwrap();
    // No change, then four steps of both prices, of one and of the other.
    assert_eq!(rows.len(), 13);
    let changes: std::collections::BTreeSet<(i64, i64)> = rows.iter().map(|r| (at(r, "seasonChange"), at(r, "walkUpChange"))).collect();
    assert_eq!(changes.len(), 13);
    for row in rows {
        assert_eq!(at(row, "total"), at(row, "seasonTickets") + at(row, "gate") + at(row, "hospitality"));
        assert_eq!(at(row, "more"), at(row, "total") - at(&rows[0], "total"));
        assert!(row["crowd"].as_f64().unwrap() <= f64::from(page["seats"].as_u64().unwrap() as u32));
    }
    // In the opening season nothing has wandered: next year is this one.
    for key in ["seasonTickets", "gate", "hospitality"] {
        assert_eq!(at(&rows[0], key), at(&page, key), "{key}");
    }
    assert_eq!(page["open"], false);
    let mut session = Session::open(&save).unwrap();
    let act = serde_json::from_str(r#"{"do":"tickets","season":30}"#).unwrap();
    assert!(session.act(77, career.revision, act).is_err());
    let after = load(&save).unwrap();
    assert_eq!((after.revision, after.world.state_hash()), (career.revision, career.world.state_hash()));
    // A career without the rule has no page of it.
    let plain = new(&dir.path().join("p.sqlite"), 3, false);
    assert!(!pages::systems(&plain.world).tickets);
    assert!(pages::answer(&plain, &pages::Ask::Tickets { club: None }).is_err());
}

/// Prices, gates and crowds are the same however a career is played: in one go, or four
/// weeks at a time with a reload between, over a summer in which the manager sets his
/// prices and every board its own. A retried command sets them once.
#[test]
#[ignore = "a season and a half twice: run in release"]
fn tickets_reload_exactly_and_skipping_gives_the_same() {
    const WEEK: i64 = 7 * 86_400;
    let dir = tempfile::tempdir().unwrap();
    let play = |name: &str, step: i64| {
        let save = dir.path().join(name);
        let career = new(&save, 8, true);
        let start = career.world.now().seconds();
        // 40 weeks on from August is May.
        let (may, end) = (start + 40 * WEEK, start + 74 * WEEK);
        let mut open = Session::open(&save).unwrap();
        let (mut reload_at, mut stopped, mut set) = (start + step, i64::MIN, false);
        loop {
            let career = open.career().unwrap();
            let now = career.world.now().seconds();
            if now >= may && !set {
                assert_eq!(now, may);
                let command = TicketCommand::new(Some(35), Some(-20), career.revision).unwrap();
                let policy = open.tickets(command).unwrap();
                assert_eq!((policy.prices, policy.by), (Prices { season_ticket: 1_035, walk_up: 980 }, Setter::Manager));
                let (revision, hash) = { let c = open.career().unwrap(); (c.revision, c.world.state_hash()) };
                let again = open.tickets(command).unwrap();
                let c = open.career().unwrap();
                assert_eq!((again, c.revision, c.world.state_hash()), (policy, revision, hash));
                set = true;
                continue;
            }
            if now >= end {
                break;
            }
            if now >= reload_at {
                let said = |c: &Career| (c.world.state_hash(), ask(c, r#"{"page":"tickets"}"#), ask(c, r#"{"page":"crowds"}"#));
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
            let mark = if set { end } else { may };
            let next = Until::Instant(SimInstant::from_seconds(reload_at.min(mark)));
            let until = if now == stopped { Until::NextStop } else { next };
            stopped = now;
            open.advance(AdvanceCommand::new(until).unwrap(), WorkerCount::all()).unwrap();
        }
        let career = load(&save).unwrap();
        check_integrity(&save).unwrap();
        // The next season is played at the prices he set.
        let view = career.world.tickets(None).unwrap();
        assert_eq!((view.season, view.prices), (2027, Prices { season_ticket: 1_035, walk_up: 980 }));
        assert!(career.world.books().unwrap().priced(2027));
        (career.world.now(), career.world.state_hash(), ask(&career, r#"{"page":"tickets"}"#), ask(&career, r#"{"page":"crowds"}"#))
    };
    assert!(play("long.sqlite", 74 * WEEK) == play("short.sqlite", 4 * WEEK));
}
