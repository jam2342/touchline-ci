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
    let career = crate::create_country(&save, sim_core::TURKEY, 3, club, None, true, None).unwrap();
    let has = systems(&career.world);
    assert!(has.money && has.market && has.contracts && has.scouting && has.morale && has.sponsors);
    // Its three sponsors, which make their successors' offers only in June.
    let sponsors = ask(&career, r#"{"page":"sponsors"}"#);
    let spaces: Vec<&str> = sponsors["deals"].as_array().unwrap().iter().map(|d| d["space"].as_str().unwrap()).collect();
    assert_eq!((spaces, sponsors["offers"].as_array().unwrap().len()), (vec!["kit", "shirt", "sleeve"], 0));
    let early = Session::open(&save).unwrap().act(6, career.revision, act(r#"{"do":"sponsor","space":"kit","offer":1}"#));
    assert!(early.is_err());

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
    // The almanac opens on a season with nothing won, and its records are the greatest of the
    // results from before the career.
    let almanac = ask(&career, r#"{"page":"almanac"}"#);
    assert_eq!(almanac["seasons"].as_array().unwrap().len(), 1);
    assert_eq!(almanac["seasons"][0]["divisions"].as_array().unwrap().len(), 3);
    let before: Vec<(i64, i64)> = career.world.results().values()
        .map(|r| (i64::from(r.score.home), i64::from(r.score.away))).collect();
    let widest = before.iter().map(|(h, a)| (h - a).abs()).max().unwrap_or(0);
    let records = almanac["records"].as_array().unwrap();
    let win = records.iter().find(|r| r["what"] == "Biggest win");
    assert_eq!(win.map_or(0, |r| r["value"].as_i64().unwrap()), widest);
    assert!(records.iter().all(|r| r["person"].is_null()), "nobody has played yet: {records:?}");
    let past = ask(&career, r#"{"page":"clubHistory"}"#);
    let real = career.world.calendar().iter().filter(|e| career.world.results().contains_key(&e.id))
        .filter(|e| matches!(e.kind, sim_core::EventKind::Fixture(f) if [f.home, f.away].contains(&club))).count() as u64;
    assert_eq!((past["team"].as_u64(), past["seasons"][0]["played"].as_u64()), (Some(club.0), Some(real)));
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
    // In September it is too early to sign a man for next July.
    assert_eq!(ask(career, r#"{"page":"ending"}"#), serde_json::json!({ "players": [], "signed": [] }));
    for page in ["career", "market", "contracts", "registration", "scouts", "deals", "dressing", "owners"] {
        ask(career, &format!(r#"{{"page":"{page}"}}"#));
    }
    // Nobody in a career of made-up squads is asked for a photograph, and everyone is from
    // somewhere. The man on the other side's poster is one of theirs, and nobody there who
    // could play stands higher with the public.
    let list: Vec<u64> = career.world.matchday().unwrap().players.keys().map(|p| p.0).collect();
    let faces = ask(career, &format!(r#"{{"page":"faces","people":{list:?}}}"#));
    let faces = faces.as_array().unwrap();
    assert_eq!(faces.iter().map(|f| f["person"].as_u64().unwrap()).collect::<Vec<_>>(), list);
    assert!(faces.iter().all(|f| f["real"].is_null() && f["nation"].as_str().unwrap().len() == 3));
    let state = career.world.matchday().unwrap();
    let rival = state.clubs.values().find(|c| c.id != club && clubs[0].1.iter().any(|one| one.id == c.id)).unwrap();
    let watched = ask(career, &format!(r#"{{"page":"watch","club":"{}"}}"#, rival.code));
    let level = |person: PersonId| career.world.profile(person).unwrap().level;
    let his = PersonId(watched["person"].as_u64().unwrap());
    assert_eq!(state.players[&his].team, rival.id);
    let above = state.players.values().filter(|p| p.team == rival.id && level(p.id) > level(his)).count();
    assert!(above * 2 < squad(career, rival.id).len(), "{above} stand higher");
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
    // Every club has a manager by name but the one that has you, and each one's own page
    // is the row he has here.
    let managers = ask(career, r#"{"page":"managers"}"#);
    let dugouts = managers["clubs"].as_array().unwrap();
    assert_eq!(dugouts.iter().filter(|c| c["manager"].is_null()).map(|c| c["team"].as_u64()).collect::<Vec<_>>(), [Some(club.0)]);
    assert!(seen.iter().all(|team| dugouts.iter().any(|c| c["team"] == *team)));
    let one = &dugouts.iter().find(|c| !c["manager"].is_null()).unwrap()["manager"];
    assert_eq!(&ask(career, &format!(r#"{{"page":"managers","person":{}}}"#, one["person"])), one);
    let count = seen.len();
    seen.sort_unstable();
    seen.dedup();
    assert_eq!(count, seen.len());
    assert_eq!(count, clubs.iter().map(|(_, clubs)| clubs.len()).sum::<usize>());
    assert!(career.world.now() > SimInstant::from_seconds(0));
}

/// The crowds of a country whose season is under way: a division's gates add up to its
/// total, none is more than its ground holds, and a club's page is its own.
#[test]
fn the_crowds_page_adds_up() {
    let dir = tempfile::tempdir().unwrap();
    let engine = sim_core::v2::career::MatchEngine::V2;
    let career = crate::create_league_with(
        &dir.path().join("t.sqlite"), sim_core::TURKEY, 1, TeamId(601), engine, None,
        sim_core::Systems::new_career(engine),
    ).unwrap();
    for division in 1..=3 {
        let page = ask(&career, &format!(r#"{{"page":"crowds","division":{division}}}"#));
        let clubs = page["clubs"].as_array().unwrap();
        let sum: f64 = clubs.iter().map(|c| c["average"].as_f64().unwrap() * c["matches"].as_f64().unwrap()).sum();
        assert!((sum - page["total"].as_f64().unwrap()).abs() < 1.0, "{sum}");
        assert!(clubs.iter().all(|c| c["fill"].as_f64().unwrap() <= 1.0 && c["usualEstimated"].is_boolean()));
    }
    // Results from before the career opened have their crowds too.
    let top = ask(&career, r#"{"page":"crowds"}"#);
    assert!(top["division"] == 1 && top["matches"].as_u64().unwrap() > 0);
    let ours = &top["clubs"][0];
    let code = &career.world.matchday().unwrap().clubs[&TeamId(ours["team"].as_u64().unwrap())].code;
    let club = ask(&career, &format!(r#"{{"page":"crowds","club":"{code}"}}"#));
    assert_eq!(&club["club"], ours);
    assert_eq!(club["matches"].as_array().unwrap().len() as u64, ours["matches"].as_u64().unwrap());
    let nobody = serde_json::from_str(r#"{"page":"crowds","club":"nobody"}"#).unwrap();
    assert!(answer(&career, &nobody).is_err());
}

/// The supporters' page: every club of a division once, a club's own three kinds of
/// supporter in the words its row has, surveys of 0 to 100, and all of it the same once the
/// save is read back, since nothing about them is stored.
#[test]
fn the_supporters_page_reads_the_same_after_a_reload() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("t.sqlite");
    let engine = sim_core::v2::career::MatchEngine::V2;
    let career = crate::create_league_with(
        &path, sim_core::TURKEY, 1, TeamId(601), engine, None, sim_core::Systems::new_career(engine),
    ).unwrap();
    let again = crate::load(&path).unwrap();
    for division in 1..=3 {
        let question = format!(r#"{{"page":"fans","division":{division}}}"#);
        let page = ask(&career, &question);
        assert_eq!(page, ask(&again, &question));
        let mut teams: Vec<u64> = page["clubs"].as_array().unwrap().iter().map(|c| c["team"].as_u64().unwrap()).collect();
        let crowds = ask(&career, &format!(r#"{{"page":"crowds","division":{division}}}"#));
        let mut want: Vec<u64> = crowds["clubs"].as_array().unwrap().iter().map(|c| c["team"].as_u64().unwrap()).collect();
        teams.sort_unstable();
        want.sort_unstable();
        assert_eq!(teams, want);
        let row = &page["clubs"][0];
        let club = ask(&career, &format!(r#"{{"page":"fans","club":{}}}"#, row["code"]));
        let moods: Vec<_> = club["moods"].as_array().unwrap().iter().map(|m| m["mood"].clone()).collect();
        assert_eq!(serde_json::Value::from(moods), row["moods"]);
        assert!(club["surveys"].as_array().unwrap().iter().flat_map(|s| s["happy"].as_array().unwrap()).all(|h| h.as_u64().unwrap() <= 100));
    }
    let nobody = serde_json::from_str(r#"{"page":"fans","club":"nobody"}"#).unwrap();
    assert!(answer(&career, &nobody).is_err());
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
    for page in ["money", "market", "targets", "ending", "scouts"] {
        assert!(answer(&career, &serde_json::from_str(&format!(r#"{{"page":"{page}"}}"#)).unwrap()).is_err(), "{page}");
    }
    ask(&career, r#"{"page":"table","division":1}"#);
    ask(&career, r#"{"page":"dressing"}"#);
    let person = squad(&career, TeamId(102))[0].0;
    assert!(ask(&career, &format!(r#"{{"page":"player","person":{person}}}"#))["contract"].is_null());
}

/// World's Ideas page: every club of the division once, the most frequent user first, and
/// the division's figure between its clubs' (it is their mean, weighed by uses). A career
/// without the rule has an empty page.
#[test]
fn the_ideas_page_shows_the_division_and_only_what_was_seen() {
    let dir = tempfile::tempdir().unwrap();
    let engine = sim_core::v2::career::MatchEngine::V2;
    let plain = sim_core::Systems::new_career(engine);
    let without = crate::create_league_with(
        &dir.path().join("w.sqlite"), sim_core::PREMIER_LEAGUE, 1, TeamId(102), engine, None, plain,
    ).unwrap();
    assert!(!systems(&without.world).ideas);
    let question = serde_json::from_str(r#"{"page":"ideas","division":1}"#).unwrap();
    assert_eq!(answer(&without, &question).unwrap(), serde_json::json!([]));

    let save = dir.path().join("t.sqlite");
    let with = sim_core::Systems { ideas: true, ..plain };
    crate::create_league_with(&save, sim_core::PREMIER_LEAGUE, 1, TeamId(102), engine, None, with).unwrap();
    let mut session = Session::open(&save).unwrap();
    let mut id = 1;
    // Two Mondays on, every club has had a match since the start.
    while session.career().unwrap().world.now() < "2026-09-22T00:00:00Z".parse().unwrap() {
        let view = session.career().unwrap().world.matchday_view().unwrap().unwrap();
        let seen = session.career().unwrap().revision;
        if view.at_deadline && !view.sheet_submitted {
            let (fixture, lineup) = (view.next_fixture.unwrap().id, view.lineup.unwrap());
            session.submit_lineup(crate::LineupCommand::new(fixture, lineup, seen).unwrap()).unwrap();
        }
        id += 1;
        session.advance(AdvanceCommand { id, until: Until::FullTime, seen_revision: None }, WorkerCount::all()).unwrap();
    }
    let career = session.career().unwrap();
    assert!(systems(&career.world).ideas);
    let page = ask(career, r#"{"page":"ideas","division":1}"#);
    let ideas = page.as_array().unwrap();
    assert_eq!(ideas.len(), 2);
    for idea in ideas {
        let clubs = idea["clubs"].as_array().unwrap();
        let of = |key: &str| clubs.iter().filter_map(|c| c[key].as_f64()).collect::<Vec<_>>();
        let (shares, met) = (of("share"), of("met"));
        assert_eq!((clubs.len(), shares.len(), met.len()), (20, 20, 20));
        assert!(shares.iter().chain(&met).all(|share| (0.0..=1.0).contains(share)), "{idea:#}");
        assert!(shares.is_sorted_by(|a, b| a >= b), "{idea:#}");
        let worth = of("worth");
        assert_eq!(worth.len(), shares.iter().filter(|share| **share > 0.0).count());
        if let Some(all) = idea["used"].as_f64() {
            let (low, high) = worth.iter().fold((f64::MAX, f64::MIN), |(l, h), w| (l.min(*w), h.max(*w)));
            assert!(low - 1e-12 <= all && all <= high + 1e-12, "{idea:#}");
        }
        assert!((0.0..=1.0).contains(&idea["ours"]["answer"].as_f64().unwrap()));
    }
    // Every side loses the ball in midfield in every match, and a quarter of managers press.
    assert!(ideas[1]["used"].is_f64());
    // A loaded career replays the Mondays and says the same.
    assert_eq!(ask(&crate::load(&save).unwrap(), r#"{"page":"ideas","division":1}"#), page);
}

/// A headline claims nothing its fact doesn't: every run of digits in the words, and every
/// name longer than a letter in capitals, is in the fact, bar the words a sentence starts with
/// and £ short for its fee. Checked on a made-up fact of each kind and each way it can go.
#[test]
fn a_headline_says_only_what_happened() {
    use sim_core::fans::Target;
    use sim_core::finance::regulator::Authority;
    use sim_core::managers::Cause;
    use sim_core::{Fact, Score, Streak};
    let s = |text: &str| text.to_string();
    let match_of = |home, away, penalties: Option<&str>| Fact::Result {
        competition: s("FA Cup round 4"), home: s("Wrexham"), away: s("Arsenal"), score: Score { home, away },
        penalties: penalties.map(s), upset: true, late: true, derby: true,
    };
    let headline = |fact: &Fact| words::story(fact).0;
    assert_eq!(headline(&match_of(2, 1, None)), "Wrexham beat Arsenal 2–1");
    assert_eq!(headline(&match_of(0, 3, None)), "Arsenal win 3–0 at Wrexham");
    assert_eq!(headline(&match_of(1, 1, None)), "Wrexham and Arsenal draw 1–1");
    assert_eq!(headline(&match_of(1, 1, Some("Arsenal"))), "Arsenal beat Wrexham on penalties after 1–1");
    let fee = |fee| headline(&Fact::Transfer { player: s("Ada Bell"), age: 23, from: s("a club in Spain"), to: s("Arsenal"), fee });
    for (pounds, said) in [(850_000, "£850k"), (999_499, "£999k"), (999_500, "£1m"), (14_000_000, "£14m"), (21_500_000, "£21.5m")] {
        assert_eq!(fee(pounds), format!("Arsenal sign Ada Bell from a club in Spain for {said}"));
    }
    let mut facts = vec![match_of(2, 1, None), match_of(0, 3, None), match_of(1, 1, None), match_of(1, 1, Some("Arsenal"))];
    facts.extend([
        Fact::Goals { player: s("Ada Bell"), club: s("Arsenal"), goals: 4, against: s("Wrexham") },
        Fact::Trophy { club: s("Lyon"), trophy: s("Ligue 1"), beaten: None },
        Fact::Trophy { club: s("Lyon"), trophy: s("Coupe de France"), beaten: Some((s("Metz"), Score { home: 0, away: 3 }, false)) },
        Fact::Trophy { club: s("Lyon"), trophy: s("Coupe de France"), beaten: Some((s("Metz"), Score { home: 1, away: 1 }, true)) },
        Fact::Top { club: s("Lyon"), division: s("Ligue 1"), points: 31, games: 14 },
        Fact::Renewed { player: s("Ada Bell"), club: s("Arsenal"), until: 2031 },
        Fact::Milestone { player: s("Ada Bell"), club: s("Arsenal"), count: 100, goals: true },
        Fact::Milestone { player: s("Ada Bell"), club: s("Arsenal"), count: 200, goals: false },
        Fact::Promoted { club: s("Wrexham"), to: s("Premier League") },
        Fact::Relegated { club: s("Wrexham"), from: s("Championship") },
        Fact::Appointed { manager: s("Cole Dunn"), club: s("Arsenal") },
        Fact::Transfer { player: s("Ada Bell"), age: 23, from: s("Wrexham"), to: s("Arsenal"), fee: 12_500_000 },
        Fact::Transfer { player: s("Ada Bell"), age: 31, from: s("Wrexham"), to: s("a club in Spain"), fee: 850_000 },
        Fact::Sold { club: s("Wrexham"), to: "billionaire", price: Some(250_000_000) },
        Fact::Sold { club: s("Wrexham"), to: "billionaire", price: None },
        Fact::Administration { club: s("Wrexham") },
        Fact::Award { player: s("Ada Bell"), club: s("Arsenal"), award: "Player of the Month", division: "Premier League" },
        Fact::Injury { player: s("Ada Bell"), club: s("Arsenal"), label: "hamstring strain", weeks: 6 },
    ]);
    facts.extend([1, 6].map(|points| Fact::Points { club: s("Wrexham"), points, by: Authority::Efl }));
    facts.extend([Cause::Sacked, Cause::Poached, Cause::Retired, Cause::Resigned, Cause::Dropped].map(|cause| Fact::Left {
        manager: s("Cole Dunn"), club: s("Arsenal"), cause, games: 31, points: 1.25, parting: Some(2_400_000),
    }));
    facts.extend([true, false].map(|straight| Fact::SentOff { player: s("Ada Bell"), club: s("Arsenal"), against: s("Wrexham"), straight }));
    for games in [8, 15] {
        facts.extend([Streak::Won, Streak::Unbeaten, Streak::Lost, Streak::Winless]
            .map(|streak| Fact::Run { club: s("Arsenal"), streak, games, division: "Premier League" }));
    }
    for level in 2..=4 {
        facts.extend([Target::Board, Target::Owner, Target::Manager].map(|target| Fact::Protest { club: s("Arsenal"), level, target }));
    }
    let numbers = |text: &str| -> Vec<String> {
        text.split(|c: char| !c.is_ascii_digit()).filter(|run| !run.is_empty()).map(str::to_owned).collect()
    };
    for fact in &facts {
        let (headline, line) = words::story(fact);
        let kept = serde_json::to_string(fact).unwrap() + " 12 5 250 850 2 4 Efl EFL";
        for run in numbers(&format!("{headline} {line}")) {
            assert!(numbers(&kept).contains(&run), "{run} in {headline}. {line}");
        }
        // A length told in words is the fact's own.
        if let Fact::Run { games: 8, .. } = fact {
            assert!(headline.contains("eight"), "{headline}");
        }
        let names = headline.split(' ').filter(|w| w.len() > 1 && w.starts_with(char::is_uppercase));
        for name in names {
            assert!(kept.contains(name), "{name} in {headline}");
        }
        assert!(!headline.ends_with('.') && (line.is_empty() || line.ends_with('.')), "{headline}: {line}");
        assert!(!format!("{headline} {line}").contains("  "));
    }
}

/// The press ask about what happened and nothing else: every figure and every name in a
/// question comes out of its subject, whichever way it is put. Every tone on offer has its
/// own words for every subject, and no two of a question's answers say the same.
#[test]
fn a_question_says_only_what_happened() {
    use sim_core::fans::Target;
    use sim_core::finance::regulator::Authority;
    use sim_core::press::Topic;
    use sim_core::{Fact, PressQuestion, PressSubject, Score, Streak};
    let s = |text: &str| text.to_string();
    let news = |fact| PressSubject::News { fact };
    let game = |home: &str, away: &str, h, a, penalties: Option<&str>, derby| news(Fact::Result {
        competition: s("Premier League"), home: s(home), away: s(away), score: Score { home: h, away: a }, penalties: penalties.map(s),
        upset: false, late: derby, derby,
    });
    let (player, club) = (|| s("Ada Bell"), || s("Arsenal"));
    let mut subjects = vec![
        (Topic::Result, true, game("Arsenal", "Wrexham", 2, 1, None, false)),
        (Topic::Result, true, game("Wrexham", "Arsenal", 0, 0, None, true)),
        (Topic::Result, false, game("Wrexham", "Arsenal", 3, 0, None, true)),
        (Topic::Result, false, game("Wrexham", "Arsenal", 1, 1, Some("Wrexham"), false)),
        (Topic::Result, true, game("Wrexham", "Arsenal", 1, 1, Some("Arsenal"), false)),
        (Topic::Result, false, news(Fact::Trophy { club: s("Wrexham"), trophy: s("FA Cup"), beaten: None })),
        (Topic::Season, true, news(Fact::Trophy { club: club(), trophy: s("FA Cup"), beaten: None })),
        (Topic::Season, true, news(Fact::Promoted { club: club(), to: s("Premier League") })),
        (Topic::Season, false, news(Fact::Relegated { club: club(), from: s("Premier League") })),
        (Topic::Player, true, news(Fact::Goals { player: player(), club: club(), goals: 3, against: s("Wrexham") })),
        (Topic::Player, true, news(Fact::Award { player: player(), club: club(), award: "Player of the Month", division: "Premier League" })),
        (Topic::Player, true, news(Fact::Milestone { player: player(), club: club(), count: 50, goals: true })),
        (Topic::Form, true, news(Fact::Top { club: club(), division: s("Premier League"), points: 31, games: 14 })),
        (Topic::Contract, true, news(Fact::Renewed { player: player(), club: club(), until: 2031 })),
        (Topic::Contract, false, PressSubject::Ending { player: player(), until: 2027 }),
        (Topic::Injury, false, news(Fact::Injury { player: player(), club: club(), label: "hamstring strain", weeks: 6 })),
        (Topic::Signing, true, news(Fact::Transfer { player: player(), age: 23, from: s("Wrexham"), to: club(), fee: 12_500_000 })),
        (Topic::Sale, false, news(Fact::Transfer { player: player(), age: 23, from: club(), to: s("a club in Spain"), fee: 850_000 })),
        (Topic::Club, false, news(Fact::Points { club: club(), points: 6, by: Authority::Efl })),
        (Topic::Club, false, news(Fact::Administration { club: club() })),
        (Topic::Club, true, news(Fact::Sold { club: club(), to: "billionaire", price: None })),
        (Topic::Job, true, PressSubject::Job { band: sim_core::board::Band::Delighted, lost: 0 }),
    ];
    subjects.extend([0, 1, 5].map(|lost| (Topic::Job, false, PressSubject::Job { band: sim_core::board::Band::Crisis, lost })));
    subjects.extend([Target::Board, Target::Owner, Target::Manager].map(|target| (Topic::Fans, false, news(Fact::Protest { club: club(), level: 2, target }))));
    subjects.extend([true, false].map(|straight| (Topic::Discipline, false, news(Fact::SentOff { player: player(), club: club(), against: s("Wrexham"), straight }))));
    subjects.extend([(Streak::Won, true), (Streak::Unbeaten, true), (Streak::Lost, false), (Streak::Winless, false)]
        .map(|(streak, good)| (Topic::Form, good, news(Fact::Run { club: club(), streak, games: 15, division: "Premier League" }))));
    for (home, derby) in [(true, false), (false, false), (true, true)] {
        for (us, them) in [(2, 0), (1, 1), (0, 4)] {
            subjects.push((Topic::Next, true, PressSubject::Next { opponent: s("Wrexham"), home, derby, last: Some((s("Everton"), us, them)) }));
        }
    }
    for (topic, good, subject) in subjects {
        let kept = serde_json::to_string(&subject).unwrap() + " 12.5 850 EFL June";
        for variant in 0..12 {
            let q = PressQuestion { topic, good, person: None, subject: subject.clone(), variant, answered: None, answers: Vec::new() };
            let asked = super::press::question("Arsenal", &q);
            for figure in asked.split(|c: char| !c.is_ascii_digit()).filter(|run| !run.is_empty()) {
                assert!(kept.split(|c: char| !c.is_ascii_digit()).any(|run| run == figure), "{figure} in {asked}");
            }
            // A name is a capital that no sentence starts with.
            let words: Vec<&str> = asked.split(' ').collect();
            for pair in words.windows(2).filter(|pair| !pair[0].ends_with(['.', '?']) && pair[1].len() > 1 && pair[1].starts_with(char::is_uppercase)) {
                let name = pair[1].trim_end_matches(['.', ',', '?']).trim_end_matches("'s");
                assert!(kept.contains(name), "{name} in {asked}");
            }
            assert!((asked.ends_with('?')) && asked.starts_with(|c: char| c.is_uppercase() || c.is_ascii_digit()) && !asked.contains("  "), "{asked}");
            let answers: Vec<String> = sim_core::press::tones(topic, good).map(|tone| super::press::reply(&q, tone)).collect();
            for (k, said) in answers.iter().enumerate() {
                assert!(said.ends_with(['.', '?']) && !answers[..k].contains(said), "{said}");
            }
        }
    }
}

/// A challenge's line says what settled it and claims nothing else: every kind, every way it
/// can end, and the three stages of one still open.
#[test]
fn a_challenges_line_says_what_settled_it() {
    use sim_core::ChallengeView;
    use sim_core::challenge::{Kind, Outcome, Why};
    let view = |kind: Kind, season: u16, outcome: Outcome, why: Option<Why>| ChallengeView {
        kind, team: Some(TeamId(1)), club: "Lincoln City".into(), code: "LIN".into(), opened: 3, opened_name: "League One",
        seasons: kind.seasons(), season, until: "2031-06-30".into(), outcome,
        at: why.as_ref().map(|_| "2028-03-01".into()), why, place: Some((3, 24)), division_name: Some("Championship"),
    };
    let line = |v| words::challenge(v).line;
    for kind in Kind::ALL {
        for season in 1..=kind.seasons() {
            let said = line(view(kind, season, Outcome::Open, None));
            assert!(said.ends_with("Lincoln City are 3rd of 24 in the Championship."), "{said}");
            let last = season == kind.seasons();
            assert_eq!(said.starts_with(&format!("Season {season} of {}.", kind.seasons())), !last, "{said}");
        }
        for (why, has) in [
            (Why::Fee { player: "Sam Roe".into(), pounds: 1_250_000 }, vec!["£1.25m", "Sam Roe"]),
            (Why::Left, vec!["no longer manage Lincoln City"]),
            (Why::Down, vec!["Lincoln City went down"]),
            (Why::Late, vec!["seasons are up"]),
        ] {
            let said = line(view(kind, 1, Outcome::Lost, Some(why)));
            assert!(said.starts_with("It's over. ") && has.iter().all(|part| said.contains(part)), "{said}");
        }
    }
    let won = |kind, why| line(view(kind, 1, Outcome::Won, Some(why)));
    assert_eq!(won(Kind::Adrift, Why::Stayed), "Done. Lincoln City stayed up.");
    assert_eq!(won(Kind::Homegrown, Why::Stayed), "Done. Three seasons without a signing, and Lincoln City are no lower than you found them.");
    assert_eq!(won(Kind::Climb, Why::Reached), "Done. Lincoln City are in the top division.");
    assert_eq!(won(Kind::Cup, Why::Cup { name: "FA Cup".into() }), "Done. Lincoln City played in the last four of the FA Cup.");
    assert_eq!(won(Kind::Thrift, Why::Title), "Done. Lincoln City finished first and you never paid a fee.");
    assert_eq!(won(Kind::Jobless, Why::Job { club: "Everton".into() }), "Done. You had Everton in the top division.");
    let nobody = ChallengeView { team: None, club: String::new(), code: String::new(), place: None, division_name: None, ..view(Kind::Jobless, 1, Outcome::Open, None) };
    assert_eq!(line(nobody), "Season 1 of 5. You have no club.");
    let ordinals: Vec<String> = [1, 2, 3, 4, 11, 12, 13, 21, 22, 23, 24].into_iter().map(words::ordinal).collect();
    assert_eq!(ordinals.join(" "), "1st 2nd 3rd 4th 11th 12th 13th 21st 22nd 23rd 24th");
}
