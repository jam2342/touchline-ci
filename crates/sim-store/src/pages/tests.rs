use sim_core::{PersonId, SimInstant, TeamId, Until, WorkerCount};

use super::*;
use crate::AdvanceCommand;

/// One of the things the manager can do, from the JSON the app sends.
fn act(text: &str) -> Act {
    serde_json::from_str(text).unwrap()
}

fn ask(career: &Career, text: &str) -> Value {
    answer(career, &serde_json::from_str(text).unwrap()).unwrap()
}

fn squad(career: &Career, club: TeamId) -> Vec<PersonId> {
    career.world.matchday().unwrap().players.values().filter(|p| p.team == club).map(|p| p.id).collect()
}

/// Every account of income or cost is on exactly one line, so the lines' difference is the
/// surplus and nothing is counted twice or left out.
#[test]
fn every_account_is_on_one_line_of_the_season() {
    for account in sim_core::finance::chart::CHART.iter().filter(|a| a.code >= 4000) {
        let on = |lines: &[money::Line]| lines.iter().filter(|(_, range)| range.contains(&account.code)).count();
        let (income, costs) = (on(&money::INCOME), on(&money::COSTS));
        assert_eq!(income + costs, 1, "{} {}", account.code, account.name);
        assert_eq!(income == 1, account.code < 5000, "{} {}", account.code, account.name);
    }
}

#[test]
fn a_name_is_found_without_its_accents() {
    for (typed, name) in [("odegaard", "Martin Ødegaard"), ("ozil", "Mesut Özil"), ("ince", "İnce"), ("sesko", "Benjamin Šeško")] {
        assert!(fold(name).contains(&fold(typed)), "{typed} in {name}: {}", fold(name));
    }
    assert!(!fold("Bukayo Saka").contains("sako"));
}

/// A country's career has every page. The forecast's months chain: each closes at the last
/// one's close with its own income in and its spending out, from the cash in hand.
#[test]
fn a_new_country_career_fills_every_page() {
    let dir = tempfile::tempdir().unwrap();
    let save = dir.path().join("t.sqlite");
    let clubs = sim_core::league_divisions(sim_core::TURKEY).unwrap();
    assert_eq!(clubs.iter().map(|(name, _)| *name).collect::<Vec<_>>(), ["Süper Lig", "1. Lig", "2. Lig"]);
    let club = clubs[0].1[0].id;
    let career = crate::create_country(&save, sim_core::TURKEY, 3, club, None, true).unwrap();
    let has = systems(&career.world);
    assert!(has.money && has.market && has.contracts && has.scouting && has.morale);

    let page = ask(&career, r#"{"page":"money"}"#);
    let mut last = page["cash"].as_i64().unwrap();
    let ahead = page["ahead"].as_array().unwrap();
    assert!(ahead.len() >= 36);
    for month in ahead {
        let at = |key: &str| month[key].as_i64().unwrap();
        // Each figure drops its own pence, so three of them can be £3 out.
        assert!((last + at("income") - at("spending") - at("close")).abs() <= 3, "{month}");
        assert!(at("low") <= at("close"), "{month}");
        last = at("close");
    }
    assert_eq!(page["rule"]["enforced"], true);
    // The almanac opens on a season with every club at its start and nothing won.
    let almanac = ask(&career, r#"{"page":"almanac"}"#);
    assert_eq!(almanac["seasons"].as_array().unwrap().len(), 1);
    assert_eq!(almanac["seasons"][0]["divisions"].as_array().unwrap().len(), 3);
    assert_eq!(almanac["records"], serde_json::json!([]));
    let past = ask(&career, r#"{"page":"clubHistory"}"#);
    assert_eq!((past["team"].as_u64(), past["seasons"][0]["played"].as_u64()), (Some(club.0), Some(0)));
    let first = squad(&career, club)[0].0;
    let his = ask(&career, &format!(r#"{{"page":"playerHistory","person":{first}}}"#));
    assert!(his["now"] == "atAClub" && his["seasons"] == serde_json::json!([]));

    let mut session = Session::open(&save).unwrap();
    let ours: Vec<PersonId> = squad(&career, club);
    let targets = ask(&career, r#"{"page":"targets","position":"FWD","under":5000000}"#);
    let rows = targets.as_array().unwrap();
    assert!(!rows.is_empty() && rows.len() <= MOST);
    for row in rows {
        assert!(row["position"] == "FWD" && row["usual"].as_u64().unwrap() <= 5_000_000, "{row}");
        assert!(!ours.iter().any(|p| row["person"] == p.0), "{row}");
    }
    let person = &rows[0]["person"];
    let on = act(&format!(r#"{{"do":"shortlist","person":{person},"on":true}}"#));
    let seen = session.career().unwrap().revision;
    session.act(7, seen, on.clone()).unwrap();
    let after = session.career().unwrap().revision;
    // The same click sent twice is done once.
    session.act(7, seen, on).unwrap();
    assert_eq!(session.career().unwrap().revision, after);
    session.act(8, after, act(&format!(r#"{{"do":"list","person":{},"fee":2000000}}"#, ours[0].0))).unwrap();
    session.advance(
        AdvanceCommand { id: 9, until: Until::NextStop, seen_revision: None }, WorkerCount::all(),
    ).unwrap();

    let career = session.career().unwrap();
    let scouts = ask(career, r#"{"page":"scouts"}"#);
    assert_eq!(scouts["shortlist"].as_array().unwrap().len(), 1);
    assert_eq!(&scouts["shortlist"][0]["person"], person);
    let theirs = ask(career, &format!(r#"{{"page":"player","person":{person}}}"#));
    assert!(theirs["shortlisted"] == true && theirs["ours"] == false && theirs["target"]["person"] == *person);
    let mine = ask(career, &format!(r#"{{"page":"player","person":{}}}"#, ours[0].0));
    assert!(mine["ours"] == true && mine["contract"]["person"] == ours[0].0 && mine["target"].is_null());
    for page in ["career", "market", "contracts", "registration", "scouts", "deals", "dressing"] {
        ask(career, &format!(r#"{{"page":"{page}"}}"#));
    }
    // Every club of the country is in one group of one division, or in the pool below.
    let mut seen: Vec<u64> = Vec::new();
    for division in 1..=3 {
        let table = ask(career, &format!(r#"{{"page":"table","division":{division}}}"#));
        for group in table["groups"].as_array().unwrap() {
            seen.extend(group["rows"].as_array().unwrap().iter().map(|r| r["team"].as_u64().unwrap()));
        }
        ask(career, &format!(r#"{{"page":"awards","division":{division}}}"#));
        ask(career, &format!(r#"{{"page":"ratings","division":{division}}}"#));
    }
    let count = seen.len();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(count, seen.len());
    assert_eq!(count, clubs.iter().map(|(_, clubs)| clubs.len()).sum::<usize>());
    assert!(career.world.now() > SimInstant::from_seconds(0));
}

/// A career without a system says so, and its page says why it has nothing to show.
#[test]
fn a_single_league_has_no_money_or_market() {
    let dir = tempfile::tempdir().unwrap();
    let engine = sim_core::v2::career::MatchEngine::V2;
    let career = crate::create_league_with(
        &dir.path().join("t.sqlite"), sim_core::PREMIER_LEAGUE, 1, TeamId(102), engine, None,
        sim_core::Systems::new_career(engine),
    ).unwrap();
    let has = systems(&career.world);
    assert!(!has.money && !has.market && !has.contracts && !has.scouting && has.morale);
    for page in ["money", "market", "targets", "scouts"] {
        assert!(answer(&career, &serde_json::from_str(&format!(r#"{{"page":"{page}"}}"#)).unwrap()).is_err(), "{page}");
    }
    ask(&career, r#"{"page":"table","division":1}"#);
    ask(&career, r#"{"page":"dressing"}"#);
    let person = squad(&career, TeamId(102))[0].0;
    assert!(ask(&career, &format!(r#"{{"page":"player","person":{person}}}"#))["contract"].is_null());
}
