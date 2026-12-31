//! The press marks and awards of a career's leagues (`crate::awards`, spec 05 §5.19).
//!
//! All of it follows from the saved matches and the world's seed, so nothing is stored and
//! an old award is always the one that was given: each reads only the matches, sheets and
//! staff estimates of its own time. One grade serves everybody, the coarse one, as only the
//! managed club's matches carry the detailed one.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Days, NaiveDate, Weekday};
use serde::Serialize;

use super::{EventKind, SimInstant, World, WorldError, kickoff, season_of};
use crate::awards::{self, Candidate, Electorate, Measure, Showing, Slot, Voter};
use crate::positions::Pos;
use crate::{EventId, Fixture, PersonId, Position, TeamId, league, morale, report, v2};

/// What a player needs to be up for an award: minutes graded in the month or three starts,
/// and minutes over the season.
const MONTH_MINUTES: u32 = 270;
const MONTH_STARTS: u32 = 3;
const SEASON_MINUTES: u32 = 1_500;
/// The team of the week takes players who were on for an hour.
const HOUR: u32 = 60;
/// Young players are 21 or under when the season starts.
const YOUNG: f64 = 22.0;
/// Matches for a champion's medal.
const CHAMPION: u32 = 10;
/// A manager needs three matches in the month.
const MONTH_MATCHES: usize = 3;
/// How many clubs' standing make a full step of `halo`.
const HALO_SPREAD: f64 = 1.5;

const MONTH_PLAYER: u8 = 1;
const MONTH_YOUNG: u8 = 2;
const MONTH_MANAGER: u8 = 3;
const PLAYER: u8 = 4;
const YOUNG_PLAYER: u8 = 5;
const WRITERS: u8 = 6;
const MANAGER: u8 = 7;
const TEAM: u8 = 8;

/// One player's match as the papers had it.
pub(super) struct Show {
    pub(super) person: PersonId,
    team: TeamId,
    pub(super) slot: Slot,
    pub(super) minutes: u32,
    started: bool,
    pub(super) goals: u32,
    pub(super) shots: u32,
    pub(super) xg: f64,
    /// What his side let in, and the chances it gave up, while he was on.
    pub(super) conceded: u32,
    pub(super) faced: f64,
    pub(super) sent_off: bool,
    pub(super) late_winner: bool,
    shut_out: bool,
    pub(super) grade: f64,
    marks: [f64; 4],
}

impl Show {
    pub(super) fn mark(&self) -> f64 {
        self.marks.iter().sum::<f64>() / self.marks.len() as f64
    }
}

/// A match of the division, with every player who earned a grade.
pub(super) struct Game {
    event: EventId,
    /// The kick-off.
    pub(super) at: SimInstant,
    fixture: Fixture,
    date: NaiveDate,
    /// Each side's points, and what its team sheet was expected to take.
    points: [f64; 2],
    expected: [f64; 2],
    pub(super) shows: Vec<Show>,
}

/// A division's season so far.
pub(super) struct SeasonGames {
    pub(super) games: Vec<Game>,
    /// Each club's standing (`World::halos`), so every club of the division.
    pub(super) halos: BTreeMap<TeamId, f64>,
    /// League matches still to come.
    left: usize,
}

/// A player's line over the matches an award looks at.
#[derive(Clone, Copy, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AwardFigures {
    pub matches: u32,
    pub starts: u32,
    pub minutes: u32,
    pub goals: u32,
    pub clean_sheets: u32,
    /// The average press mark, and the average grade by minutes.
    pub mark: f64,
    pub grade: f64,
}

/// Somebody a vote or a count named.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Named {
    pub person: PersonId,
    pub name: String,
    pub team: TeamId,
    pub club: String,
    pub slot: Slot,
    /// His share of the vote, or the count he led.
    pub share: f64,
    pub figures: AwardFigures,
}

/// A manager a panel voted for, by his club.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NamedManager {
    pub team: TeamId,
    pub club: String,
    /// Who had the side at the end of the time judged (board model 4; `None` for you).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<crate::managers::Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub share: f64,
    /// Whether the club was yours.
    pub yours: bool,
    pub matches: u32,
    pub points: f64,
    /// What his team sheets were expected to take.
    pub expected: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthAwards {
    pub year: i32,
    pub month: u32,
    pub published: SimInstant,
    /// Winner first, down to fifth in the vote.
    pub player: Vec<Named>,
    pub young: Vec<Named>,
    pub manager: Vec<NamedManager>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct WeekTeam {
    /// Noon on the Tuesday the team came out, after the Monday match.
    pub published: SimInstant,
    pub team: Vec<Named>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonAwards {
    pub published: SimInstant,
    /// The players' own vote, their young player, and the writers'.
    pub player: Vec<Named>,
    pub young: Vec<Named>,
    pub writers: Vec<Named>,
    pub manager: Vec<NamedManager>,
    pub team: Vec<Named>,
}

/// A division's awards for a season, as far as they have been given.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AwardsView {
    pub season: u16,
    pub division: u8,
    pub months: Vec<MonthAwards>,
    pub weeks: Vec<WeekTeam>,
    /// The leading scorers and the goalkeepers with most clean sheets, so far or in all.
    pub scorers: Vec<Named>,
    pub keepers: Vec<Named>,
    pub over: Option<SeasonAwards>,
}

/// What the outlets made of a player in one match.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PressRow {
    pub person: PersonId,
    pub team: TeamId,
    /// In `awards::OUTLETS`' order.
    pub marks: [f64; 4],
    pub player_of_the_match: bool,
}

/// Something a player has won.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Honour {
    pub season: u16,
    pub division: u8,
    pub published: SimInstant,
    pub award: String,
    pub club: String,
}

/// The players a set of matches has seen, with their figures.
struct Field {
    figures: BTreeMap<PersonId, (TeamId, BTreeMap<Slot, u32>, AwardFigures)>,
}

impl Field {
    fn of<'a>(games: impl Iterator<Item = &'a Game>) -> Field {
        let mut figures: BTreeMap<PersonId, (TeamId, BTreeMap<Slot, u32>, AwardFigures)> = BTreeMap::new();
        for show in games.flat_map(|game| &game.shows) {
            let (team, slots, f) = figures.entry(show.person).or_insert_with(|| (show.team, BTreeMap::new(), AwardFigures::default()));
            *team = show.team;
            *slots.entry(show.slot).or_default() += show.minutes;
            f.matches += 1;
            f.starts += u32::from(show.started);
            f.minutes += show.minutes;
            f.goals += show.goals;
            f.clean_sheets += u32::from(show.shut_out);
            f.mark += show.mark();
            f.grade += show.grade * f64::from(show.minutes);
        }
        for (_, _, f) in figures.values_mut() {
            f.mark /= f64::from(f.matches);
            f.grade /= f64::from(f.minutes.max(1));
        }
        Field { figures }
    }

    /// Where he played most.
    fn slot(&self, person: PersonId) -> Slot {
        self.figures[&person].1.iter().max_by_key(|(slot, minutes)| (**minutes, std::cmp::Reverse(**slot))).map(|(slot, _)| *slot).expect("he played")
    }
}

/// A club's matches over some games: how many, its points and what was expected.
#[derive(Clone, Copy, Default)]
struct Run {
    matches: u32,
    points: f64,
    expected: f64,
    /// The last kick-off.
    last: Option<SimInstant>,
}

fn runs<'a>(games: impl Iterator<Item = &'a Game>) -> BTreeMap<TeamId, Run> {
    let mut runs: BTreeMap<TeamId, Run> = BTreeMap::new();
    for game in games {
        for (side, team) in [game.fixture.home, game.fixture.away].into_iter().enumerate() {
            let run = runs.entry(team).or_default();
            run.matches += 1;
            run.points += game.points[side];
            run.expected += game.expected[side];
            run.last = run.last.max(Some(game.at));
        }
    }
    runs
}

/// The first weekday from `date`.
fn business_day(mut date: NaiveDate) -> NaiveDate {
    while matches!(date.weekday(), Weekday::Sat | Weekday::Sun) {
        date = date + Days::new(1);
    }
    date
}

/// When awards are given out on a day.
fn noon(date: NaiveDate) -> SimInstant {
    super::london_time(date.year(), date.month(), date.day(), 12)
}

fn month_after(year: i32, month: u32) -> NaiveDate {
    let (year, month) = if month == 12 { (year + 1, 1) } else { (year, month + 1) };
    NaiveDate::from_ymd_opt(year, month, 1).expect("a first of the month")
}

/// The Tuesday after a match: a match week runs to the Monday night.
fn week_of(date: NaiveDate) -> NaiveDate {
    let from_tuesday = (date.weekday().num_days_from_monday() + 6) % 7;
    date + Days::new(u64::from(7 - from_tuesday))
}

impl World {
    /// A finished v1 or v2 match as the papers had it. `halo` is each club's standing.
    fn game(&self, event: EventId, at: SimInstant, fixture: Fixture, halo: &dyn Fn(TeamId) -> f64) -> Option<Game> {
        let state = self.matchday.as_ref()?;
        let played = state.played.get(&event)?;
        let teams = [fixture.home, fixture.away];
        let starting = played.starting(teams);
        let people = state.people(played.appearances.iter().map(|a| a.person));
        let summary = report::summarise(&people, teams, &starting, &played.substitutions, &played.shots, played.end());
        let slots = played.v2.as_ref()
            .map(|plans| v2::career::slot_positions(&self.rng, &people, &starting, &played.substitutions, plans))
            .unwrap_or_default();
        let goals = [0, 1].map(|side| summary.stats[side].goals);
        let result = |side: usize| goals[side].cmp(&goals[1 - side]) as i8;
        // The goal that settled it: the winners' first beyond all the losers scored.
        let settled = {
            let side = usize::from(goals[1] > goals[0]);
            let scored: Vec<_> = played.shots.iter().filter(|s| s.goal && s.team == teams[side]).collect();
            (goals[0] != goals[1]).then(|| scored[goals[1 - side] as usize]).map(|s| (s.shooter, s.second))
        };
        let quality = |xi: &[PersonId]| {
            let sum: f64 = xi.iter().filter_map(|id| people.get(id)).map(|p| (f64::from(self.estimate_at(p, at)) - 10.5) / 3.0).sum();
            sum / xi.len().max(1) as f64
        };
        let strength = [quality(&starting[0]), quality(&starting[1])];
        let shows = summary.players.iter().filter_map(|line| {
            let grade = line.grade?;
            let side = usize::from(line.team != teams[0]);
            let pos = slots.get(&line.person).copied().unwrap_or(match people[&line.person].position {
                Position::Goalkeeper => Pos::GK,
                Position::Defender => Pos::CB,
                Position::Midfielder => Pos::CM,
                Position::Forward => Pos::ST,
            });
            let seen = Showing {
                pos,
                grade,
                goals: line.goals,
                result: result(side),
                sent_off: played.v2.iter().flat_map(|p| &p.cards).any(|c| c.person == line.person && c.kind.dismissal()),
                late_winner: settled.is_some_and(|(shooter, second)| shooter == line.person && second >= 85 * 60),
                halo: halo(line.team),
            };
            let entered = played.substitutions.iter().find(|c| c.on == line.person).map_or(0, |c| c.second);
            let left = played.substitutions.iter().find(|c| c.off == line.person).map_or(u32::MAX, |c| c.second);
            let against: Vec<_> = played.shots.iter().filter(|s| s.team != line.team && (entered..left).contains(&s.second)).collect();
            Some(Show {
                person: line.person,
                team: line.team,
                slot: Slot::of(pos),
                minutes: line.minutes,
                started: line.started,
                goals: line.goals,
                shots: line.shots,
                xg: line.xg,
                conceded: against.iter().filter(|s| s.goal).count() as u32,
                faced: against.iter().map(|s| report::shot_xg(s)).sum(),
                sent_off: seen.sent_off,
                late_winner: seen.late_winner,
                shut_out: pos == Pos::GK && line.minutes >= 90 && goals[1 - side] == 0,
                grade,
                marks: awards::marks(&self.rng, event.0, line.person, &seen),
            })
        }).collect();
        Some(Game {
            event,
            at,
            fixture,
            date: at.to_london().date(),
            points: [0, 1].map(|side| match result(side) { 1 => 3.0, 0 => 1.0, _ => 0.0 }),
            expected: [0, 1].map(|side| morale::expected_points(strength[side], strength[1 - side], side == 0)),
            shows,
        })
    }

    /// Each club's standing in its division for the season, -1 to 1: its first team sheet
    /// of it against the others'.
    fn halos(&self, fixtures: &[(EventId, SimInstant, Fixture)]) -> BTreeMap<TeamId, f64> {
        let Some(state) = self.matchday.as_ref() else { return BTreeMap::new() };
        let mut first: BTreeMap<TeamId, f64> = BTreeMap::new();
        for &(event, at, fixture) in fixtures {
            let teams = [fixture.home, fixture.away];
            if teams.iter().all(|team| first.contains_key(team)) {
                continue;
            }
            let Some(played) = state.played.get(&event) else { continue };
            for (team, xi) in teams.into_iter().zip(played.starting(teams)) {
                first.entry(team).or_insert_with(|| {
                    xi.iter().filter_map(|id| state.players.get(id)).map(|p| f64::from(self.estimate_at(p, at))).sum::<f64>() / 11.0
                });
            }
        }
        let n = first.len().max(1) as f64;
        let mean = first.values().sum::<f64>() / n;
        let sd = (first.values().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt().max(1e-9);
        first.into_iter().map(|(team, x)| (team, ((x - mean) / (HALO_SPREAD * sd)).clamp(-1.0, 1.0))).collect()
    }

    /// The division's league fixtures of `season` played here, in order, and how many are
    /// still to come. Results from before the career opened have no match behind them.
    fn league_fixtures(&self, season: u16, division: u8) -> (Vec<(EventId, SimInstant, Fixture)>, usize) {
        let state = self.matchday.as_ref();
        let mut left = 0;
        let mut fixtures: Vec<_> = self.calendar.iter().filter_map(|event| {
            let EventKind::Fixture(fixture) = event.kind else { return None };
            if league::division_of(event.id) != Some(division) || season_of(event.at) != season {
                return None;
            }
            if !state.is_some_and(|s| s.played.contains_key(&event.id)) {
                left += usize::from(event.at >= self.now);
                return None;
            }
            Some((event.id, kickoff(event.at), fixture))
        }).collect();
        fixtures.sort_by_key(|&(id, at, _)| (at, id));
        (fixtures, left)
    }

    /// The division's season so far, match by match.
    pub(super) fn season_games(&self, season: u16, division: u8) -> SeasonGames {
        let (fixtures, left) = self.league_fixtures(season, division);
        let halos = self.halos(&fixtures);
        let halo = |team| halos.get(&team).copied().unwrap_or(0.0);
        let games = fixtures.iter().filter_map(|&(id, at, f)| self.game(id, at, f, &halo)).collect();
        SeasonGames { games, halos, left }
    }

    /// The broadcaster's player of a match.
    pub(super) fn best_of(&self, game: &Game) -> Option<PersonId> {
        let marked: Vec<_> = game.shows.iter().map(|s| (s.person, s.marks)).collect();
        awards::player_of_the_match(&self.rng, game.event.0, &marked)
    }

    /// The seasons and divisions `person` has played league football in here, in order.
    pub(super) fn leagues_of(&self, person: PersonId) -> BTreeSet<(u16, u8)> {
        let Some(state) = self.matchday.as_ref() else { return BTreeSet::new() };
        self.calendar.iter()
            .filter(|e| state.played.get(&e.id).is_some_and(|p| p.appearances.iter().any(|a| a.person == person)))
            .filter_map(|e| league::division_of(e.id).map(|division| (season_of(e.at), division))).collect()
    }

    /// What the outlets made of everyone in a finished league match, and whom the
    /// broadcaster named. Empty for a cup tie or a match not played here.
    pub fn press(&self, event: EventId) -> Vec<PressRow> {
        let Some(division) = league::division_of(event) else { return Vec::new() };
        let Some(season) = self.calendar.iter().find(|e| e.id == event).map(|e| season_of(e.at)) else { return Vec::new() };
        let (fixtures, _) = self.league_fixtures(season, division);
        let halos = self.halos(&fixtures);
        let halo = |team| halos.get(&team).copied().unwrap_or(0.0);
        let Some(game) = fixtures.iter().find(|(id, _, _)| *id == event).and_then(|&(id, at, f)| self.game(id, at, f, &halo)) else { return Vec::new() };
        let best = self.best_of(&game);
        game.shows.iter().map(|s| PressRow { person: s.person, team: s.team, marks: s.marks, player_of_the_match: best == Some(s.person) }).collect()
    }

    /// The awards of a division for `season`, the last it has played in if none is named,
    /// that have been given by now.
    pub fn awards(&self, season: Option<u16>, division: u8) -> Result<AwardsView, WorldError> {
        let played = &self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.played;
        let season = season.unwrap_or_else(|| {
            let last = self.calendar.iter().rev().find(|e| league::division_of(e.id) == Some(division) && played.contains_key(&e.id));
            season_of(last.map_or(self.now, |e| e.at))
        });
        let SeasonGames { games, halos, left } = self.season_games(season, division);
        let field = Field::of(games.iter());
        let last = games.last().map(|g| g.date);
        let over = last.filter(|_| left == 0).map(|last| noon(business_day(last + Days::new(7)))).filter(|at| *at <= self.now)
            .map(|published| self.season_awards(season, division, published, &games, &field, &halos));
        let count = |of: &dyn Fn(&AwardFigures) -> u32| {
            let tally = field.figures.iter().map(|(&person, (_, _, f))| (person, of(f))).collect();
            awards::leaders(&tally, 5).into_iter().take(8).map(|(person, n)| self.named(&field, person, f64::from(n))).collect::<Vec<_>>()
        };
        Ok(AwardsView {
            season,
            division,
            months: self.months(season, division, &games, &halos, &|_| true),
            weeks: self.weeks(&games, halos.len()),
            scorers: count(&|f| f.goals),
            keepers: count(&|f| f.clean_sheets),
            over,
        })
    }

    /// The months' awards and the season's that came out on days `on` says yes to. What each
    /// says is what `awards` says; only the work for the others is saved.
    pub(super) fn awards_on(&self, season: u16, division: u8, on: &dyn Fn(SimInstant) -> bool) -> (Vec<MonthAwards>, Option<SeasonAwards>) {
        let SeasonGames { games, halos, left } = self.season_games(season, division);
        let last = games.last().filter(|_| left == 0).map(|g| noon(business_day(g.date + Days::new(7))));
        let over = last.filter(|&at| at <= self.now && on(at))
            .map(|published| self.season_awards(season, division, published, &games, &Field::of(games.iter()), &halos));
        (self.months(season, division, &games, &halos, on), over)
    }

    fn months(&self, season: u16, division: u8, games: &[Game], halos: &BTreeMap<TeamId, f64>, on: &dyn Fn(SimInstant) -> bool) -> Vec<MonthAwards> {
        let named: BTreeSet<(i32, u32)> = games.iter().map(|g| (g.date.year(), g.date.month())).collect();
        named.into_iter().filter_map(|(year, month)| {
            let published = noon(business_day(month_after(year, month)));
            if published > self.now || !on(published) {
                return None;
            }
            let of_month = || games.iter().filter(move |g| (g.date.year(), g.date.month()) == (year, month));
            let field = Field::of(of_month());
            let runs = runs(of_month());
            let up = self.candidates(season, &field, &runs, halos, false, |f| f.minutes >= MONTH_MINUTES || f.starts >= MONTH_STARTS);
            let young = self.candidates(season, &field, &runs, halos, true, |f| f.minutes >= MONTH_MINUTES || f.starts >= MONTH_STARTS);
            let round = |award| awards::round(season, division, award, month as u8);
            let panel: Vec<Voter> = (0..awards::PANELLISTS).map(|number| Voter { number, club: None }).collect();
            let captains: Vec<Voter> = halos.keys().map(|&team| Voter { number: team.0, club: Some(team) }).collect();
            let vote = |candidates: &[Candidate], award: u8, all: bool| {
                let z = awards::standardised(candidates);
                let chosen = awards::shortlist(&z);
                let list: Vec<Candidate> = chosen.iter().map(|&k| candidates[k].clone()).collect();
                let z: Vec<_> = chosen.iter().map(|&k| z[k]).collect();
                let mut shares = awards::PANEL.vote(&self.rng, round(award), &panel, &list, &z);
                if all {
                    let theirs = awards::CAPTAINS.vote(&self.rng, round(award), &captains, &list, &z);
                    let public = awards::public_vote(&z);
                    let [p, c, f] = awards::MONTHLY;
                    shares = (0..list.len()).map(|k| p * shares[k] + c * theirs[k] + f * public[k]).collect();
                }
                self.poll(&field, &list, &shares)
            };
            let player = if up.is_empty() { Vec::new() } else { vote(&up, MONTH_PLAYER, true) };
            let young = if young.is_empty() { Vec::new() } else { vote(&young, MONTH_YOUNG, false) };
            let manager = self.named_managers(round(MONTH_MANAGER), &runs, halos, MONTH_MATCHES, published);
            (!player.is_empty() || !manager.is_empty()).then_some(MonthAwards { year, month, published, player, young, manager })
        }).collect()
    }

    /// The best eleven of each match week in which half the division played.
    fn weeks(&self, games: &[Game], clubs: usize) -> Vec<WeekTeam> {
        let mut weeks: BTreeMap<NaiveDate, Vec<&Game>> = BTreeMap::new();
        for game in games {
            weeks.entry(week_of(game.date)).or_default().push(game);
        }
        let out = weeks.into_iter().map(|(week, games)| (noon(week), games))
            .filter(|(published, games)| *published <= self.now && 4 * games.len() >= clubs);
        out.map(|(published, games)| {
            let field = Field::of(games.iter().copied());
            let mut above: BTreeMap<PersonId, f64> = BTreeMap::new();
            for show in games.iter().flat_map(|g| &g.shows) {
                *above.entry(show.person).or_default() += show.mark() - awards::PAR_MARK;
            }
            let candidates: Vec<Candidate> = field.figures.iter().filter(|(_, (_, _, f))| f.minutes >= HOUR)
                .map(|(&person, &(team, _, _))| Candidate { person, team, slot: field.slot(person), measures: [0.0; 6] }).collect();
            // Level marks go to the man who played more.
            let score: Vec<f64> = candidates.iter().map(|c| above[&c.person] + 1e-6 * f64::from(field.figures[&c.person].2.minutes)).collect();
            let team = awards::eleven(&candidates, &score).into_iter()
                .map(|k| self.named(&field, candidates[k].person, awards::PAR_MARK + above[&candidates[k].person])).collect();
            WeekTeam { published, team }
        }).collect()
    }

    fn season_awards(&self, season: u16, division: u8, published: SimInstant, games: &[Game], field: &Field, halos: &BTreeMap<TeamId, f64>) -> SeasonAwards {
        let runs = runs(games.iter());
        let round = |award| awards::round(season, division, award, 0);
        let regulars = self.candidates(season, field, &runs, halos, false, |f| f.minutes >= SEASON_MINUTES);
        let young = self.candidates(season, field, &runs, halos, true, |f| f.minutes >= SEASON_MINUTES);
        let peers: Vec<Voter> = halos.keys()
            .flat_map(|&team| (0..awards::PEERS_PER_CLUB).map(move |n| Voter { number: 100 * team.0 + n, club: Some(team) })).collect();
        let writers: Vec<Voter> = (0..awards::WRITERS_VOTING).map(|number| Voter { number, club: None }).collect();
        let vote = |electorate: &Electorate, voters: &[Voter], up: &[Candidate], award: u8| {
            let z = awards::standardised(up);
            self.poll(field, up, &electorate.vote(&self.rng, round(award), voters, up, &z))
        };
        let z = awards::standardised(&regulars);
        let team = awards::PEERS.side(&self.rng, round(TEAM), &peers, &regulars, &z).into_iter()
            .map(|(k, share)| self.named(field, regulars[k].person, share)).collect();
        SeasonAwards {
            published,
            player: vote(&awards::PEERS, &peers, &regulars, PLAYER),
            young: vote(&awards::PEERS, &peers, &young, YOUNG_PLAYER),
            writers: vote(&awards::WRITERS, &writers, &regulars, WRITERS),
            manager: self.named_managers(round(MANAGER), &runs, halos, MONTH_MATCHES, published),
            team,
        }
    }

    /// Everyone the figures let in, with what a voter knows of him.
    fn candidates(&self, season: u16, field: &Field, runs: &BTreeMap<TeamId, Run>, halos: &BTreeMap<TeamId, f64>, young: bool, eligible: impl Fn(&AwardFigures) -> bool) -> Vec<Candidate> {
        let state = self.matchday.as_ref().expect("matches were played");
        let start = super::london_time(i32::from(season), 7, 1, 0);
        field.figures.iter().filter(|(_, (_, _, f))| eligible(f)).filter_map(|(&person, &(team, _, f))| {
            let player = state.players.get(&person)?;
            if young && self.age_at(player, start) >= YOUNG {
                return None;
            }
            let mut measures = [0.0; 6];
            measures[Measure::Mark as usize] = f.mark;
            measures[Measure::Grade as usize] = f.grade;
            measures[Measure::Goals as usize] = f64::from(f.goals);
            // The staffs' estimate when the season started: what other players know him as.
            measures[Measure::Level as usize] = f64::from(self.estimate_at(player, start));
            measures[Measure::Success as usize] = runs.get(&team).map_or(0.0, |r| r.points / f64::from(r.matches));
            measures[Measure::Halo as usize] = halos.get(&team).copied().unwrap_or(0.0);
            Some(Candidate { person, team, slot: field.slot(person), measures })
        }).collect()
    }

    /// The five who shared most of a vote.
    fn poll(&self, field: &Field, candidates: &[Candidate], shares: &[f64]) -> Vec<Named> {
        awards::placed(shares).into_iter().take(5).map(|(k, share)| self.named(field, candidates[k].person, share)).collect()
    }

    /// The panel's vote for the managers, on points taken above what their sides promised.
    fn named_managers(&self, round: u64, runs: &BTreeMap<TeamId, Run>, halos: &BTreeMap<TeamId, f64>, least: usize, published: SimInstant) -> Vec<NamedManager> {
        let field: Vec<Candidate> = runs.iter().filter(|(_, run)| run.matches as usize >= least).map(|(&team, run)| {
            let games = f64::from(run.matches);
            let mut measures = [0.0; 6];
            // The panel reads the two weights it has for marks and grades off these.
            measures[Measure::Mark as usize] = (run.points - run.expected) / games;
            measures[Measure::Grade as usize] = run.points / games;
            measures[Measure::Success as usize] = run.points / games;
            measures[Measure::Halo as usize] = halos.get(&team).copied().unwrap_or(0.0);
            Candidate { person: PersonId(team.0), team, slot: Slot::Midfield, measures }
        }).collect();
        if field.is_empty() {
            return Vec::new();
        }
        let z = awards::standardised(&field);
        let panel: Vec<Voter> = (0..awards::PANELLISTS).map(|number| Voter { number, club: None }).collect();
        let shares = awards::PANEL.vote(&self.rng, round, &panel, &field, &z);
        let state = self.matchday.as_ref().expect("matches were played");
        let yours = state.managed_at(published);
        awards::placed(&shares).into_iter().take(5).map(|(k, share)| {
            let team = field[k].team;
            let run = runs[&team];
            let last = run.last.expect("matches were played");
            let (person, name) = self.manager_name(team, last).unzip();
            // With managers who have names, it goes to whoever had the last of the matches.
            let yours = if self.board_model() >= 4 { state.managed_at(last) } else { yours };
            NamedManager { team, club: self.club_called(team), person, name, share, yours: yours == Some(team), matches: run.matches, points: run.points, expected: run.expected }
        }).collect()
    }

    fn club_called(&self, team: TeamId) -> String {
        self.matchday.as_ref().and_then(|s| s.clubs.get(&team)).map_or_else(String::new, |club| club.name.clone())
    }

    fn named(&self, field: &Field, person: PersonId, share: f64) -> Named {
        let (team, _, figures) = field.figures[&person];
        let name = self.matchday.as_ref().and_then(|s| s.players.get(&person)).map_or_else(String::new, |p| p.name.clone());
        Named { person, name, team, club: self.club_called(team), slot: field.slot(person), share, figures }
    }

    /// `person` as one of the division's champions: a player who took part in ten of their
    /// matches and saw the season out with them.
    fn champion(&self, person: PersonId, season: u16, division: u8) -> Result<Option<Named>, WorldError> {
        let SeasonGames { games, .. } = self.season_games(season, division);
        let field = Field::of(games.iter());
        let Some((team, _, figures)) = field.figures.get(&person) else { return Ok(None) };
        let first = self.final_table(division, season, self.now)?.first().copied();
        Ok((first == Some(*team) && figures.matches >= CHAMPION).then(|| self.named(&field, person, 1.0)))
    }

    /// Everything a player has won, oldest first.
    pub fn honours(&self, person: PersonId) -> Result<Vec<Honour>, WorldError> {
        self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let mut won = Vec::new();
        for (season, division) in self.leagues_of(person) {
            let view = self.awards(Some(season), division)?;
            let mut add = |published, award: &str, named: Option<&Named>| {
                if let Some(named) = named.filter(|n| n.person == person) {
                    won.push(Honour { season, division, published, award: award.into(), club: named.club.clone() });
                }
            };
            for week in &view.weeks {
                add(week.published, "Team of the Week", week.team.iter().find(|n| n.person == person));
            }
            for month in &view.months {
                add(month.published, "Player of the Month", month.player.first());
                add(month.published, "Young Player of the Month", month.young.first());
            }
            if let Some(over) = &view.over {
                if let Some(named) = self.champion(person, season, division)? {
                    add(over.published, if division == 1 { "League title" } else { "Division title" }, Some(&named));
                }
                add(over.published, "Players' Player of the Year", over.player.first());
                add(over.published, "Young Player of the Year", over.young.first());
                add(over.published, "Writers' Footballer of the Year", over.writers.first());
                add(over.published, "Team of the Year", over.team.iter().find(|n| n.person == person));
                let top = |list: &[Named]| list.first().map_or(0.0, |n| n.share);
                add(over.published, "Golden Boot", view.scorers.iter().find(|n| n.person == person && n.share == top(&view.scorers)));
                add(over.published, "Golden Glove", view.keepers.iter().find(|n| n.person == person && n.share == top(&view.keepers)));
            }
        }
        won.sort_by_key(|h| h.published);
        Ok(won)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Systems, Until, WorkerCount, calibration::play_out, v2::career::MatchEngine};

    /// Two months of a season: every award is whole, and those given by the first date read
    /// the same at the second.
    #[test]
    fn awards_are_whole_and_stay_given() {
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 4, TeamId(102), MatchEngine::V2).unwrap();
        Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
        let play_to = |world: &mut World, days: i64| {
            let end = SimInstant::from_seconds(world.now.seconds() + days * 86_400);
            while world.now < end {
                if let Some(view) = world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    world.submit_lineup(fixture.id, lineup).unwrap();
                }
                world.advance(Until::FullTime, WorkerCount::all()).unwrap();
            }
        };
        play_to(&mut world, 55);
        let first = world.awards(None, 1).unwrap();
        assert!(first.months.len() == 1 && first.weeks.len() >= 5, "{} months, {} weeks", first.months.len(), first.weeks.len());
        assert!(first.over.is_none());
        for month in &first.months {
            assert!(month.published <= world.now);
            for poll in [&month.player, &month.young] {
                assert!(!poll.is_empty() && poll.iter().map(|n| n.share).sum::<f64>() <= 1.0 + 1e-9);
                assert!(poll.windows(2).all(|w| w[0].share >= w[1].share));
                assert!(poll.iter().all(|n| n.figures.minutes >= MONTH_MINUTES || n.figures.starts >= MONTH_STARTS));
            }
        }
        for week in &first.weeks {
            let mut people: Vec<_> = week.team.iter().map(|n| n.person).collect();
            people.sort_unstable();
            people.dedup();
            assert_eq!(people.len(), 11, "{:?}", week.published);
        }
        play_to(&mut world, 28);
        let later = world.awards(None, 1).unwrap();
        assert!(later.weeks.len() > first.weeks.len() && later.months.len() == 2);
        for (then, now) in first.months.iter().zip(&later.months) {
            assert_eq!(serde_json::to_string(then).unwrap(), serde_json::to_string(now).unwrap());
        }
        for (then, now) in first.weeks.iter().zip(&later.weeks) {
            assert_eq!(serde_json::to_string(then).unwrap(), serde_json::to_string(now).unwrap());
        }
        // Goals add up: the scorers' figures are the saved shots'.
        let state = world.matchday.as_ref().unwrap();
        let best = &later.scorers[0];
        let goals = state.played.values().flat_map(|p| &p.shots).filter(|s| s.goal && s.shooter == best.person).count();
        assert_eq!(best.figures.goals as usize, goals);
        // Each match has one player of the match, and marks for those with a grade.
        let (&event, _) = state.played.iter().next().unwrap();
        let press = world.press(event);
        assert_eq!(press.iter().filter(|p| p.player_of_the_match).count(), 1);
        assert!(press.len() >= 22);
        // What a player has won is what the lists say.
        let team_mate = later.weeks[0].team[0].person;
        let named = later.weeks.iter().filter(|w| w.team.iter().any(|n| n.person == team_mate)).count();
        let honours = world.honours(team_mate).unwrap();
        assert_eq!(honours.iter().filter(|h| h.award == "Team of the Week").count(), named);
    }

    /// Measures the press and the votes against spec 10 §5.4's and spec 05 §5.19's targets
    /// (ignored diagnostic). `N` seeds, `SEASONS` each.
    #[test]
    #[ignore]
    fn diag_awards() {
        use rayon::prelude::*;
        let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let (worlds, seasons) = (env("N", 8), env("SEASONS", 3));
        struct Seen {
            rows: Vec<(f64, f64, [f64; 4], bool, Slot)>,
            best_grade: Vec<bool>,
            big: Vec<bool>,
            winners: Vec<Vec<PersonId>>,
            season: Vec<Slot>,
            boots: Vec<f64>,
            managers: Vec<bool>,
        }
        let seen: Vec<Seen> = (1..=worlds).into_par_iter().map(|seed| {
            let managed = crate::premier_league_clubs().unwrap()[0].id;
            let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, managed, MatchEngine::V2).unwrap();
            Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
            let mut seen = Seen { rows: vec![], best_grade: vec![], big: vec![], winners: vec![], season: vec![], boots: vec![], managers: vec![] };
            for _ in 0..seasons {
                let edition = season_of(world.now);
                play_out(&mut world, WorkerCount::ONE).unwrap();
                let table = world.division_table(1).unwrap();
                let top: Vec<TeamId> = table.iter().take(5).map(|row| row.team).collect();
                // The season's awards come out a week after its last match.
                world.advance(Until::NextStop, WorkerCount::ONE).unwrap();
                let games = world.season_games(edition, 1).games;
                for game in &games {
                    for show in &game.shows {
                        let side = usize::from(show.team != game.fixture.home);
                        let result = match game.points[side] { 3.0 => 1.0, 0.0 => -1.0, _ => 0.0 };
                        seen.rows.push((show.grade, result, show.marks, show.started, show.slot));
                    }
                }
                let view = world.awards(Some(edition), 1).unwrap();
                for month in &view.months {
                    let field = Field::of(games.iter().filter(|g| (g.date.year(), g.date.month()) == (month.year, month.month)));
                    let Some(winner) = month.player.first() else { continue };
                    let best = field.figures.iter().filter(|(_, (_, _, f))| f.minutes >= MONTH_MINUTES || f.starts >= MONTH_STARTS)
                        .max_by(|a, b| a.1.2.grade.total_cmp(&b.1.2.grade)).unwrap().0;
                    seen.best_grade.push(*best == winner.person);
                    seen.big.push(top.contains(&winner.team));
                }
                seen.winners.push(view.months.iter().filter_map(|m| m.player.first()).map(|n| n.person).collect());
                seen.managers.extend(view.months.iter().filter_map(|m| m.manager.first()).map(|n| top.contains(&n.team)));
                let over = view.over.expect("the season is over");
                assert_eq!(over.team.len(), 11);
                seen.season.extend([&over.player, &over.writers].map(|poll| poll[0].slot));
                seen.boots.push(view.scorers[0].share);
                eprintln!("seed {seed} season {edition}: player {} ({:?}, {:.0}%), writers {} ({:?}), young {}, boot {} {}, manager {}",
                    over.player[0].name, over.player[0].slot, 100.0 * over.player[0].share, over.writers[0].name, over.writers[0].slot,
                    over.young.first().map_or("-", |n| &n.name), view.scorers[0].name, view.scorers[0].share, over.manager[0].club);
            }
            seen
        }).collect();
        let rows: Vec<_> = seen.iter().flat_map(|s| &s.rows).filter(|r| r.3).collect();
        let n = rows.len() as f64;
        let mean = |f: &dyn Fn(&(f64, f64, [f64; 4], bool, Slot)) -> f64| rows.iter().map(|r| f(r)).sum::<f64>() / n;
        let cov = |f: &dyn Fn(&(f64, f64, [f64; 4], bool, Slot)) -> f64, g: &dyn Fn(&(f64, f64, [f64; 4], bool, Slot)) -> f64| {
            let (a, b) = (mean(f), mean(g));
            rows.iter().map(|r| (f(r) - a) * (g(r) - b)).sum::<f64>() / n
        };
        for (k, outlet) in awards::OUTLETS.iter().enumerate() {
            let mark = |r: &(f64, f64, [f64; 4], bool, Slot)| r.2[k];
            let (gg, rr, gr) = (cov(&|r| r.0, &|r| r.0), cov(&|r| r.1, &|r| r.1), cov(&|r| r.0, &|r| r.1));
            let (gm, rm) = (cov(&|r| r.0, &mark), cov(&|r| r.1, &mark));
            let result = (rm * gg - gm * gr) / (gg * rr - gr * gr);
            let sd = cov(&mark, &mark).sqrt();
            eprintln!("{:<12} mean {:.2} sd {:.2}; a win against a defeat at one grade {:+.2}; correlation with the grade {:.2}; tens {:.2}%",
                outlet.name, mean(&mark), sd, 2.0 * result, gm / (gg.sqrt() * sd), 100.0 * mean(&|r| f64::from(u8::from(r.2[k] == 10.0))));
        }
        for (slot, _) in awards::ELEVEN {
            let of: Vec<_> = rows.iter().filter(|r| r.4 == slot).collect();
            let m = of.len() as f64;
            eprintln!("{slot:?}: grade {:.2}, mark {:.2}", of.iter().map(|r| r.0).sum::<f64>() / m, of.iter().map(|r| r.2.iter().sum::<f64>() / 4.0).sum::<f64>() / m);
        }
        let share = |all: Vec<bool>| 100.0 * all.iter().filter(|x| **x).count() as f64 / all.len().max(1) as f64;
        eprintln!("player of the month has the best grade {:.0}% of the time, plays for a top-five side {:.0}%",
            share(seen.iter().flat_map(|s| s.best_grade.clone()).collect()), share(seen.iter().flat_map(|s| s.big.clone()).collect()));
        eprintln!("manager of the month from a top-five side {:.0}%", share(seen.iter().flat_map(|s| s.managers.clone()).collect()));
        let long = seen.iter().flat_map(|s| &s.winners).map(|w| w.windows(4).any(|w| w.iter().all(|p| *p == w[0]))).collect();
        eprintln!("seasons with a run of four months {:.1}%", share(long));
        let back = |s: &Slot| matches!(s, Slot::Goalkeeper | Slot::CentreBack | Slot::FullBack);
        eprintln!("season awards to defenders and keepers {:.0}%", share(seen.iter().flat_map(|s| &s.season).map(back).collect()));
        let boots: Vec<f64> = seen.iter().flat_map(|s| s.boots.clone()).collect();
        eprintln!("golden boot {:.1} goals", boots.iter().sum::<f64>() / boots.len() as f64);
    }
}
