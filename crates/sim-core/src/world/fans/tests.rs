use super::*;
use crate::fans::Protest;
use crate::world::market::tests::career_in;
use crate::{Until, WorkerCount, calibration::play_out};

/// A career with everything the supporters read: prices, owners, the market and the cups.
fn career(pack: &str, seed: u64) -> World {
    let team = crate::synthetic_pack(pack).unwrap().clubs[0].club;
    let mut world = career_in(pack, seed, TeamId(u64::from(team)));
    world.set_market_assistant(true).unwrap();
    world.enable_tickets().unwrap();
    world.enable_owners().unwrap();
    world.enable_cups().unwrap();
    world
}

fn everybody(world: &World) -> BTreeSet<TeamId> {
    world.matchday().unwrap().clubs.keys().copied().collect()
}

/// Go on by `stops`, with the assistant's side at each match.
fn some_matches(world: &mut World, stops: u8) {
    for _ in 0..stops {
        let view = world.matchday_view().unwrap().unwrap();
        if let (Some(next), Some(side), true, false) = (view.next_fixture, view.lineup, view.at_deadline, view.sheet_submitted) {
            world.submit_lineup(next.id, side).unwrap();
        }
        world.advance(Until::FullTime, WorkerCount::all()).unwrap();
    }
}

/// A week once past never changes: what every club's supporters felt and did up to each stop
/// of a season and a summer is the same read from the end. And every league match is seen
/// once by each side, with points that are 3 between them, or 2 when it was drawn.
#[test]
#[ignore = "a season and a half: run in release"]
fn a_week_once_past_never_changes() {
    let mut world = career(crate::ENGLAND, 5);
    let teams = everybody(&world);
    let mut seen = vec![world.follow_fans(&teams)];
    some_matches(&mut world, 12);
    seen.push(world.follow_fans(&teams));
    play_out(&mut world, WorkerCount::all()).unwrap();
    seen.push(world.follow_fans(&teams));
    some_matches(&mut world, 12);
    let last = world.follow_fans(&teams);
    for then in &seen {
        for (team, followed) in then {
            assert_eq!(followed.weeks, last[team].weeks[..followed.weeks.len()], "{team:?}");
        }
    }
    assert!(seen[0].values().next().unwrap().weeks.len() < seen[1].values().next().unwrap().weeks.len());

    let events = world.seen_by_fans();
    let points: f64 = events.values().flatten().filter_map(|&(_, e)| match e {
        Event::Match { points, .. } => Some(points),
        _ => None,
    }).sum();
    let played = world.results.iter().filter(|(id, _)| {
        !league::is_cup(**id) && world.calendar.iter().any(|e| e.id == **id && matches!(e.kind, EventKind::Fixture(_)))
    });
    let want: f64 = played.map(|(_, r)| if r.score.home == r.score.away { 2.0 } else { 3.0 }).sum();
    assert_eq!(points, want);
}

/// What one protest is: from the Monday it began to the Monday it was over, a change of
/// target a protest of its own. By hand over eight Mondays.
#[test]
fn a_protest_runs_from_its_first_banner_to_its_last() {
    let monday = number(NaiveDate::from_ymd_opt(2026, 9, 7).unwrap());
    let rungs = [(0, None), (1, Some(Target::Board)), (2, Some(Target::Board)), (1, Some(Target::Board)), (1, Some(Target::Owner)),
        (0, None), (0, None), (1, Some(Target::Manager))];
    let weeks: Vec<Week> = rungs.iter().enumerate().map(|(k, &(level, target))| {
        let day = monday + 7 * k as i64;
        Week { day, state: State::new(day), protest: Protest { level, target, since: day } }
    }).collect();
    let on = |k: i64| date(monday + 7 * k);
    let row = |from, until: Option<i64>, target, peak, level| ProtestRow { from: on(from), until: until.map(on), target, peak, level };
    assert_eq!(protests(&weeks), [
        row(1, Some(4), Target::Board, 2, 0), row(4, Some(5), Target::Owner, 1, 0), row(7, None, Target::Manager, 1, 1),
    ]);
}

/// How often supporters protest, against spec 10 §5.8's target of two to four clubs a season
/// marching in England's top two divisions, at most one going further, and one in five
/// seasons a blockade; and how far a mid-table club's mood swings (target 0.3). `PACK`,
/// `SEED`, `SEASONS`.
#[test]
#[ignore = "diagnostic: run in release"]
fn diag_fans() {
    let env = |name: &str, or: u64| std::env::var(name).ok().and_then(|v| v.parse().ok()).unwrap_or(or);
    let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
    let mut world = career(&pack, env("SEED", 1));
    for season in 0..env("SEASONS", 3) {
        if season > 0 {
            world.advance(Until::FullTime, WorkerCount::all()).unwrap();
        }
        play_out(&mut world, WorkerCount::all()).unwrap();
    }
    let seen = world.seen_by_fans();
    let divisions = world.divisions_by_season();
    let followed = world.follow_fans(&everybody(&world));
    for (&season, clubs) in &divisions {
        let (from, to) = [0, 1].map(|k| number(NaiveDate::from_ymd_opt(i32::from(season) + k, 7, 1).unwrap())).into();
        for division in 1..=3 {
            let teams: Vec<TeamId> = clubs.iter().filter(|&(_, &d)| d == division).map(|(&t, _)| t).collect();
            if teams.is_empty() { continue }
            let mut peaks: BTreeMap<String, [u32; 5]> = BTreeMap::new();
            let (mut moods, mut names, mut greatest) = (Vec::new(), Vec::new(), [0.0_f64; 2]);
            for team in &teams {
                let weeks: Vec<&Week> = followed[team].weeks.iter().filter(|w| (from..to).contains(&w.day)).collect();
                for target in [Target::Board, Target::Owner, Target::Manager] {
                    let peak = weeks.iter().filter(|w| w.protest.target == Some(target)).map(|w| w.protest.level).max().unwrap_or(0);
                    peaks.entry(format!("{target:?}")).or_default()[usize::from(peak)] += 1;
                    if peak >= 2 { names.push(format!("{} {target:?} {peak}", world.matchday().unwrap().clubs[team].code)) }
                }
                moods.extend(weeks.iter().map(|w| w.state.mood(Segment::Holders)));
                for &(day, e) in &seen[team] {
                    if let Event::Prices { season, gate } = e && (from..to).contains(&day) {
                        greatest = [greatest[0].max(season), greatest[1].max(gate)];
                    }
                }
            }
            let mean = moods.iter().sum::<f64>() / moods.len().max(1) as f64;
            let sd = (moods.iter().map(|m| (m - mean).powi(2)).sum::<f64>() / moods.len().max(1) as f64).sqrt();
            println!("{season} division {division}: clubs by highest rung {peaks:?}; mood {mean:+.2} sd {sd:.2}; dearest {greatest:.3?}; {}", names.join(", "));
        }
    }
}
