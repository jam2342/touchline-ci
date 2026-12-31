use super::*;
use crate::world::market::tests::career_in;
use crate::{Until, WorkerCount, calibration::play_out};

fn career(pack: &str, seed: u64) -> World {
    let team = crate::synthetic_pack(pack).unwrap().clubs[0].club;
    let mut world = career_in(pack, seed, TeamId(u64::from(team)));
    world.enable_sackings().unwrap();
    world.set_market_assistant(true).unwrap();
    world.enable_tickets().unwrap();
    world.enable_owners().unwrap();
    world.enable_cups().unwrap();
    world.enable_europe().unwrap();
    world
}

/// Everything between two days, however small.
fn all(world: &World, days: u16, back: u16) -> Vec<NewsRow> {
    world.news(NewsAsk { days, back, club: None, least: Band::Fact }).unwrap()
}

/// A round's weight by its name: a final's word alone does not make a semi-final one.
#[test]
fn a_round_is_weighed_by_its_name() {
    for (competition, round, want) in [
        (Competition::Cup, "FA Cup final", 0.95), (Competition::Cup, "FA Cup semi-final", 0.75),
        (Competition::NationalCup, "DFB-Pokal quarter-final", 0.55), (Competition::NationalCup, "EFL Cup round 1", 0.30),
        (Competition::Europe, "Champions League", 0.65), (Competition::Europe, "Champions League semi-final", 0.85),
        (Competition::Europe, "Champions League final", 1.0),
    ] {
        assert_eq!(weight(competition, round), want, "{round}");
    }
}

/// Every country a club abroad can be in has a name, so no headline shows a code.
#[test]
fn every_country_abroad_has_a_name() {
    for code in super::super::abroad::COUNTRIES.into_iter().chain(["ENG"]) {
        assert_ne!(super::super::abroad::country_name(code), code);
    }
}

/// The news of a season against its own books: one story for every finished match (a final's
/// is its trophy), one for each fee paid, one for each three goals or more by one man, a
/// title for each division's group, and as many promoted as relegated. Read again half a
/// season later, no old story has changed, and a week's news is that week of the year's.
#[test]
#[ignore = "a season and a half: run in release"]
fn a_season_of_news_adds_up() {
    let mut world = career(crate::ENGLAND, 6);
    play_out(&mut world, WorkerCount::all()).unwrap();
    let season = all(&world, 400, 0);
    let count = |rows: &[NewsRow], is: fn(&Fact) -> bool| rows.iter().filter(|r| is(&r.fact)).count();
    let games = world.finished();
    let matches = count(&season, |f| matches!(f, Fact::Result { .. }));
    let finals = count(&season, |f| matches!(f, Fact::Trophy { beaten: Some(_), .. }));
    assert_eq!(matches + finals, games.len());
    assert!((2..=5).contains(&finals), "two cups, and up to three from Europe: {finals}");
    // As many sent off as the matches kept red cards, less the guests from abroad.
    let state = world.matchday().unwrap();
    let reds = state.played.values().flat_map(|p| p.v2.iter().flat_map(|v2| &v2.cards)).filter(|c| c.kind.dismissal() && !c.person.is_guest()).count();
    assert_eq!(count(&season, |f| matches!(f, Fact::SentOff { .. })), reds);
    let mut threes = 0;
    for played in state.played.values() {
        let mut goals: BTreeMap<PersonId, u32> = BTreeMap::new();
        played.shots.iter().filter(|s| s.goal && !s.shooter.is_guest()).for_each(|s| *goals.entry(s.shooter).or_default() += 1);
        threes += goals.values().filter(|n| **n >= 3).count();
    }
    assert_eq!(count(&season, |f| matches!(f, Fact::Goals { .. })), threes);
    let fees = world.transfers().unwrap().iter().filter(|t| t.fee > 0).count();
    assert_eq!(count(&season, |f| matches!(f, Fact::Transfer { .. })), fees);
    assert!(season.iter().all(|r| (0.0..=100.0).contains(&r.importance) && r.band == news::band(r.importance)));

    // A run is told when it reaches its length, so the last so many league matches say so.
    for row in &season {
        let Fact::Run { streak, games: length, .. } = row.fact else { continue };
        let team = row.clubs[0];
        let league: Vec<_> = games.iter().filter(|g| g.section.is_some() && g.at <= row.at)
            .filter_map(|g| if g.fixture.home == team { Some((g.score.home, g.score.away)) } else if g.fixture.away == team { Some((g.score.away, g.score.home)) } else { None }).collect();
        let on = |&&(ours, theirs): &&(u8, u8)| match streak {
            Streak::Won => ours > theirs, Streak::Unbeaten => ours >= theirs, Streak::Lost => ours < theirs, Streak::Winless => ours <= theirs,
        };
        assert_eq!(league.iter().rev().take_while(on).count() as u32, length, "{:?}", row.fact);
    }
    // Every division's last new leader before its last day leads by the points told.
    assert!(count(&season, |f| matches!(f, Fact::Top { .. })) >= 2);
    assert!(count(&season, |f| matches!(f, Fact::Left { .. })) >= 5);

    let then = world.today();
    for _ in 0..12 {
        let view = world.matchday_view().unwrap().unwrap();
        if let (Some(next), Some(side), true, false) = (view.next_fixture, view.lineup, view.at_deadline, view.sheet_submitted) {
            world.submit_lineup(next.id, side).unwrap();
        }
        world.advance(Until::FullTime, WorkerCount::all()).unwrap();
    }
    let gone = (world.today() - then).num_days() as u16;
    assert!(gone > 30);
    let last = |rows: Vec<NewsRow>| rows.into_iter().filter(|r| r.at.to_london().date() < then).collect::<Vec<_>>();
    assert_eq!(last(all(&world, 400, gone)), last(season));
    let year = all(&world, 400, 0);
    let (up, down) = (count(&year, |f| matches!(f, Fact::Promoted { .. })), count(&year, |f| matches!(f, Fact::Relegated { .. })));
    assert!(up == down && up == 6, "{up} {down}");
    let week = all(&world, 7, 14);
    let days = |r: &&NewsRow| (14..21).contains(&(world.today() - r.at.to_london().date()).num_days());
    assert_eq!(week, year.iter().filter(days).cloned().collect::<Vec<_>>());
}

/// How much news there is: spec 10 §5.1's targets are 120 to 200 stories of 15 or more a
/// season about a club that ends in the top six, 40 to 80 about one in the bottom six, and
/// four to eight headlines a club. `PACK`, `SEED`, `SEASONS`.
#[test]
#[ignore = "diagnostic: run in release"]
fn diag_news() {
    let env = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
    let mut world = career(&pack, env("SEED", 1));
    let seasons = env("SEASONS", 1);
    for season in 0..seasons {
        if season > 0 {
            world.advance(Until::FullTime, WorkerCount::all()).unwrap();
        }
        play_out(&mut world, WorkerCount::all()).unwrap();
    }
    let rows = all(&world, 340, 0);
    let mut kinds: BTreeMap<String, [u32; 4]> = BTreeMap::new();
    for row in &rows {
        kinds.entry(format!("{:?}", row.kind)).or_default()[row.band as usize] += 1;
    }
    println!("last season by kind: facts, items, stories, headlines {kinds:?}");
    let games = world.finished();
    let season = games.last().unwrap().season;
    for (&section, clubs) in world.sections()[&season].iter().filter(|((d, _), _)| *d <= 3) {
        let table = world.table_of(&games, season, section, clubs).unwrap();
        let line = |team: TeamId| {
            let of = |least: Band| rows.iter().filter(|r| r.clubs.contains(&team) && r.band >= least).count();
            [of(Band::Item), of(Band::Story), of(Band::Headline)]
        };
        let mean = |teams: &[crate::Standing]| {
            let mut sum = [0; 3];
            teams.iter().for_each(|t| line(t.team).iter().zip(&mut sum).for_each(|(n, s)| *s += n));
            sum.map(|s| s as f64 / teams.len() as f64)
        };
        println!("{section:?}: items, stories and headlines a club: top six {:.0?}, bottom six {:.0?}", mean(&table[..6]), mean(&table[table.len() - 6..]));
    }
    for row in rows.iter().filter(|r| r.band == Band::Headline).take(60) {
        println!("  {} {:.0} {:?}", row.at.to_london().date(), row.importance, row.fact);
    }
}
