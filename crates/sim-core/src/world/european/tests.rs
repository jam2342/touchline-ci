use super::*;
use crate::europe::edition::Side;
use crate::v2::career::MatchEngine;
use crate::{Systems, WorkerCount};

const PACKS: [(&str, u64); 7] = [
    (league::ENGLAND, 101), (league::ENGLAND_THREE, 101), (crate::GERMANY, 409), (crate::FRANCE, 501),
    (crate::SPAIN, 215), (crate::ITALY, 309), (crate::TURKEY, 609),
];

fn new_world(pack: &str, club: u64, seed: u64) -> World {
    let mut world = World::new_league(pack, seed, TeamId(club), MatchEngine::V2).unwrap();
    Systems { cups: true, europe: true, sackings: false, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
    world
}

/// Our matches in Europe in a season's block of the calendar.
fn in_calendar(world: &World, year: i32) -> Vec<(ScheduledEvent, Night, Fixture)> {
    world.cup_edition(year).unwrap().events.iter()
        .filter_map(|e| match (Night::of(e.id), e.kind) {
            (Some(night), EventKind::Fixture(f)) => Some((*e, night, f)),
            _ => None,
        })
        .collect()
}

/// No club of the world plays twice within the 40 hours a moved match may leave, and nobody
/// but a club in Europe or its rivals within the calendar's own rest.
fn check_rest(world: &World) {
    let mut by_club: BTreeMap<TeamId, Vec<(i64, EventId)>> = BTreeMap::new();
    for event in &world.calendar {
        if let EventKind::Fixture(f) = event.kind {
            for club in [f.home, f.away].into_iter().filter(|club| !club.is_guest()) {
                by_club.entry(club).or_default().push((kickoff(event.at).seconds(), event.id));
            }
        }
    }
    for (club, mut games) in by_club {
        games.sort_unstable();
        for two in games.windows(2) {
            let hours = (two[1].0 - two[0].0) as f64 / 3_600.0;
            let day = |at: i64| SimInstant::from_seconds(at).to_london();
            assert!(hours >= calendar::MOVED_REST_HOURS as f64, "club {}: {hours} h between {} on {} and {} on {}",
                club.0, two[0].1.0, day(two[0].0), two[1].1.0, day(two[1].0));
        }
    }
}

/// Every country opens on its clubs' real league phases: eight matches each, six in the
/// Conference League, none between two of them. By hand for England, five clubs in the
/// Champions League, three in the Europa League and one in the Conference League: 8 × 8 + 6.
#[test]
fn careers_open_on_the_real_league_phases() {
    for (pack, club) in PACKS {
        let world = new_world(pack, club, 3);
        let state = world.matchday().unwrap();
        let games = in_calendar(&world, 2026);
        let edition = world.europe_at(2026, world.now()).unwrap();
        let want: usize = Competition::ALL.iter().map(|&c| {
            let clubs = &edition.leagues[c as usize].as_ref().unwrap().clubs;
            c.matchdays() * clubs.iter().filter(|club| edition.entered[club] == edition.own).count()
        }).sum();
        assert_eq!(games.len(), want, "{pack}");
        if pack.starts_with("england") {
            assert_eq!(want, 70);
        }
        for (event, night, f) in &games {
            assert!(!night.decides() && night.round == Round::League);
            assert_eq!(night.id(event.id.0 - event.id.0 % super::super::SEASON_EVENT_SPACING), event.id);
            let guests: Vec<TeamId> = [f.home, f.away].into_iter().filter(|team| team.is_guest()).collect();
            assert_eq!(guests.len(), 1, "one of ours and one guest");
            assert!(!state.clubs.contains_key(&guests[0]) && state.side(guests[0]).is_some());
            assert!(state.guests.has(guests[0], 2026));
        }
        // A guest is in no table and no squad of ours.
        assert!(state.players.keys().all(|id| !id.is_guest()));
        assert!(world.division_table(1).unwrap().iter().all(|row| !row.team.is_guest()));
        world.check().unwrap();
        check_rest(&world);
        assert_eq!(new_world(pack, club, 3).calendar, world.calendar);
    }
}

/// Europe needs a country with its cups, and is there or not from the start.
#[test]
fn europe_needs_the_cups() {
    let mut world = World::new_league(crate::GERMANY, 1, TeamId(409), MatchEngine::V2).unwrap();
    assert!(world.enable_europe().is_err());
    assert!(world.europe_view(None).unwrap().is_none());
}

/// A match in Europe with a real side of ours: it replays to its saved shots, its report names
/// everybody, the guests come rested, and a tie level after both legs is played on.
fn check_matches(world: &World, year: i32) {
    let state = world.matchday().unwrap();
    let edition = world.europe_at(year, world.now()).unwrap();
    assert!(edition.is_over());
    let ours = nights(&edition);
    let games = in_calendar(world, year);
    // The calendar holds exactly the matches the finished season says there were, with the
    // same clubs, times and scores: nothing told on the way was taken back.
    let block = world.cup_edition(year).unwrap().block();
    let said: BTreeMap<EventId, (SimInstant, TeamId, TeamId, [u8; 2])> = ours.iter().map(|(night, f)| {
        (night.id(block), (f.at, f.key.home, f.key.away, f.result.unwrap().goals))
    }).collect();
    let held: BTreeMap<EventId, (SimInstant, TeamId, TeamId, [u8; 2])> = games.iter().map(|(event, _, f)| {
        let score = world.results[&event.id].score;
        (event.id, (kickoff(event.at), f.home.in_europe(), f.away.in_europe(), [score.home, score.away]))
    }).collect();
    assert_eq!(said, held, "{year}");
    for tie in edition.ties.iter().filter(|tie| tie.stage.round == Round::Final) {
        assert!(tie.sides.iter().all(|side| !matches!(side, Side::Loser(_))) && tie.won_by().is_some());
    }
    // Two legs level on goals, and only those, went to extra time.
    let score = |id: EventId| world.results[&id].score;
    let mut decided = 0;
    for (event, night, f) in games.iter().filter(|(_, night, _)| night.decides()) {
        let how = state.played[&event.id].knockout().expect("it settled the tie");
        decided += 1;
        let second = score(event.id);
        let first = if night.round == Round::Final { [0, 0] } else {
            let one = score(EventId(event.id.0 - 1));
            [i32::from(one.away), i32::from(one.home)]
        };
        let (home, away) = (first[0] + i32::from(second.home), first[1] + i32::from(second.away));
        assert_eq!(how.shootout.is_some(), home == away, "{:?}", event.id);
        assert!(how.shootout.is_none() || how.extra_time);
        if how.shootout.is_none() {
            assert_eq!(how.winner == 0, home > away, "{:?} {f:?}", event.id);
        }
    }
    for (event, ..) in games.iter().step_by(9) {
        assert!(year == 2026 && kickoff(event.at) < world.calendar[0].at || world.match_feed(event.id).unwrap().is_some() || !state.played.contains_key(&event.id));
    }
    println!("  {year}: {} matches in Europe, {decided} ties", games.len());
}

/// Nobody played while his competition had him banned, and a ban is served where it was given.
fn check_bans(world: &World, year: i32) {
    let history = world.history();
    let state = world.matchday().unwrap();
    let mut banned = 0;
    for (event, _, f) in in_calendar(world, year) {
        let Some(played) = state.played.get(&event.id) else { continue };
        for club in [f.home, f.away].into_iter().filter(|club| !club.is_guest()) {
            let out = history.suspended(club, kickoff(event.at));
            banned += out.len();
            let played = played.appearances.iter().filter(|a| a.team == club && out.contains_key(&a.person)).count();
            // A squad without enough men gets its suspended ones back last (`World::injured`).
            assert!(played <= 2, "{played} banned men for {} in {:?}", club.0, event.id);
        }
    }
    println!("  {year}: {banned} men out of a European match by a ban");
}

/// The next season's entrants follow from our table and cups: the champion is in the Champions
/// League, the cup's place is somebody's, and no club enters twice.
fn check_entrants(world: &World, year: i32) {
    let table = world.cup_tables(year - 1).unwrap().remove(&(1, 0)).unwrap();
    let clubs = world.in_europe(year).unwrap();
    assert_eq!(clubs[&table[0].team], Competition::Champions, "the champion");
    let own = world.association().unwrap();
    let field = &world.continent(year).unwrap().field;
    let entered: Vec<TeamId> = field.entries.iter().filter(|e| e.association == own).map(|e| e.club).collect();
    assert_eq!(entered.len(), entered.iter().collect::<BTreeSet<_>>().len());
    assert_eq!(entered.len(), clubs.len());
    // Four or more of the best leagues' clubs, and none from below the first half but by a cup.
    let lowest = table.iter().rposition(|row| clubs.contains_key(&row.team)).unwrap();
    println!("  {year}: {} clubs in Europe, the lowest was {}th", clubs.len(), lowest + 1);
    assert!((4..=10).contains(&clubs.len()), "{}", clubs.len());
    // Where the cup lets them in later, the first of them are in no round before it.
    let cup = world.national_cup().unwrap();
    if cup.europe_first {
        let ties = world.cup_edition(year).unwrap();
        let (last, places) = if cup.key == "efl-cup" { (2, 8) } else { (2, 5) };
        let early: BTreeSet<TeamId> = (0..last).flat_map(|round| ties.ties(round).flat_map(|(_, _, f)| [f.home, f.away]).collect::<Vec<_>>()).collect();
        let first: Vec<TeamId> = clubs.keys().copied().filter(|club| early.contains(club)).collect();
        assert!(first.len() <= clubs.len().saturating_sub(places), "{first:?} came in too early");
    }
}

/// A club that starts early starts with its first match, on that day or the round's first one,
/// and never after the leagues do.
fn check_starts(world: &World, year: i32, starts: &BTreeMap<TeamId, Vec<SimInstant>>) {
    let k = usize::try_from(year - europe::OPENING).unwrap();
    let mut first: BTreeMap<TeamId, SimInstant> = BTreeMap::new();
    for (event, _, f) in in_calendar(world, year).into_iter().filter(|(_, night, _)| night.round.is_qualifying()) {
        for club in [f.home, f.away].into_iter().filter(|club| !club.is_guest()) {
            first.entry(club).or_insert(kickoff(event.at));
        }
    }
    let league = world.cup_edition(year).unwrap().events.iter()
        .find(|e| matches!(e.kind, EventKind::Fixture(_)) && Night::of(e.id).is_none()).map(|e| kickoff(e.at)).unwrap();
    for (club, first) in first {
        let days = (first.min(league).seconds() - starts[&club][k].seconds()) as f64 / 86_400.0;
        assert!((-0.2..3.0).contains(&days), "club {} in {year}: {days} days after its start", club.0);
    }
}

/// Three seasons of a country with its clubs in Europe: the second is the first whose summer
/// qualifying is played, and the third has new entrants from played qualifying.
fn three_seasons(pack: &str) {
    let club = PACKS.iter().find(|(p, _)| *p == pack).unwrap().1;
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).to_string().parse::<WorkerCount>().unwrap();
    let mut world = new_world(pack, club, 5);
    for year in 2026..2029 {
        let mut starts = BTreeMap::new();
        if year > 2026 {
            world.advance(crate::Until::NextStop, workers).unwrap();
            check_entrants(&world, year);
            starts = world.early_starts();
        }
        crate::calibration::play_out(&mut world, workers).unwrap();
        // Who starts in July is known when the season turns: a draw that names a rival later
        // must not change the training of the days before it.
        if year > 2026 {
            assert_eq!(world.early_starts(), starts, "{year}");
            check_starts(&world, year, &starts);
        }
        world.check().unwrap();
        world.validate_editions().unwrap();
        check_matches(&world, year);
        check_bans(&world, year);
    }
    check_rest(&world);

}

macro_rules! in_country {
    ($($name:ident: $pack:expr;)*) => {$(
        #[test]
        #[ignore = "three seasons of a country in Europe: run in release"]
        fn $name() {
            three_seasons($pack);
        }
    )*};
}
in_country! {
    three_english_seasons_in_europe: league::ENGLAND;
    three_three_tier_english_seasons_in_europe: league::ENGLAND_THREE;
    three_german_seasons_in_europe: crate::GERMANY;
    three_french_seasons_in_europe: crate::FRANCE;
    three_spanish_seasons_in_europe: crate::SPAIN;
    three_italian_seasons_in_europe: crate::ITALY;
    three_turkish_seasons_in_europe: crate::TURKEY;
}

/// Many careers in one country, each through several draws: every match finds a day, and the
/// clubs their rest. `PACK`, `N` careers from `SEED`, `SEASONS` each; prints what fails.
#[test]
#[ignore = "diagnostic: N careers of SEASONS seasons"]
fn diag_every_night_finds_a_day() {
    use rayon::prelude::*;
    let env = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let pack = std::env::var("PACK").unwrap_or_else(|_| league::ENGLAND.into());
    let club = PACKS.iter().find(|p| p.0 == pack).expect("a pack in Europe").1;
    let (first, careers, seasons) = (env("SEED", 1), env("N", 8), env("SEASONS", 4));
    let failed: Vec<(u64, String)> = (first..first + careers).into_par_iter().filter_map(|seed| {
        // With the boards at work, as in a real career.
        let mut world = World::new_league(&pack, seed, TeamId(club), MatchEngine::V2).unwrap();
        Systems { cups: true, europe: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        for season in 0..seasons {
            if season > 0 && let Err(error) = world.advance(crate::Until::FullTime, WorkerCount::ONE) {
                return Some((seed, error.to_string()));
            }
            if let Err(error) = crate::calibration::play_out(&mut world, WorkerCount::ONE) {
                return Some((seed, error.to_string()));
            }
            check_rest(&world);
        }
        None
    }).collect();
    for (seed, error) in &failed {
        println!("{pack}, seed {seed}: {error}");
    }
    println!("{pack}: {} of {careers} careers of {seasons} seasons stopped", failed.len());
    assert!(failed.is_empty());
}
