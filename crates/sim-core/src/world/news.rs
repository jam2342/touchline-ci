//! The news of a career (`crate::news`, spec 10 §5.1, planning/m9-news-plan.md).
//!
//! Like the almanac, it is read back from what the save keeps: the results, the deals, the
//! owners' books, the managers' careers, the awards and the supporters. Nothing is stored
//! and nothing in play reads it. A story is scored on what was known the day it broke, so an
//! old one never changes. `sim_store`'s words turn a `Fact` into a headline.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Days, NaiveDate};
use serde::Serialize;

use super::board::{Squads, editions, first_review};
use super::{EventKind, SimInstant, World, WorldError, season_of};
use crate::competitions::Kind as Competition;
use crate::fans::Target;
use crate::finance::regulator::{Authority, Remedy};
use crate::managers::Cause;
use crate::news::{self, Band, Factors, Kind};
use crate::{PersonId, Score, TeamId, league, reputation};

/// What a match is worth beside the league's 0.5 (spec 10 §5.1), and how much of a league
/// match's weight hangs on one of them (a *prior*: nothing here follows a title race).
const LEAGUE: f64 = 0.5;
const LEAGUE_LEVERAGE: f64 = 0.2;
/// The last five minutes.
const LATE: u32 = 85 * 60;
/// The least days out that make news, and a season's worth.
const OUT: u16 = 21;
const LONG: f64 = 180.0;
/// The lengths a run makes news at, and how many league matches a table needs before its
/// leader does (*priors*).
const WON: [u32; 6] = [5, 8, 10, 12, 15, 20];
const UNBEATEN: [u32; 6] = [10, 15, 20, 25, 30, 35];
const LOST: [u32; 6] = [5, 7, 9, 11, 13, 15];
const WINLESS: [u32; 6] = [8, 11, 14, 17, 20, 23];
const SETTLING: u32 = 5;
/// A club's best paid: its starters, and the stars among them.
const STARTERS: usize = 11;
const STARS: usize = 3;
/// Two seasons of league matches: a manager who goes after that surprises nobody.
const SETTLED: f64 = 76.0;

/// League matches in a row that went one way.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Streak {
    Won,
    Unbeaten,
    Lost,
    Winless,
}

/// What happened, with the names and figures a headline may use and no others.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "what")]
pub enum Fact {
    /// `penalties` names the side that won a shoot-out.
    Result { competition: String, home: String, away: String, score: Score, penalties: Option<String>, upset: bool, late: bool, derby: bool },
    Goals { player: String, club: String, goals: u8, against: String },
    /// A cup's final says whom they beat and how.
    Trophy { club: String, trophy: String, beaten: Option<(String, Score, bool)> },
    Promoted { club: String, to: String },
    Relegated { club: String, from: String },
    Left { manager: String, club: String, cause: Cause, games: u32, points: f64, parting: Option<i64> },
    Appointed { manager: String, club: String },
    /// A fee in pounds. A club abroad is "a club in Spain".
    Transfer { player: String, age: u8, from: String, to: String, fee: i64 },
    Points { club: String, points: u32, by: Authority },
    Sold { club: String, to: &'static str, price: Option<i64> },
    Administration { club: String },
    Protest { club: String, level: u8, target: Target },
    Award { player: String, club: String, award: &'static str, division: &'static str },
    Injury { player: String, club: String, label: &'static str, weeks: u32 },
    SentOff { player: String, club: String, against: String, straight: bool },
    Run { club: String, streak: Streak, games: u32, division: &'static str },
    Top { club: String, division: String, points: i32, games: u32 },
    Renewed { player: String, club: String, until: i32 },
    Milestone { player: String, club: String, count: u32, goals: bool },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NewsRow {
    pub at: SimInstant,
    pub kind: Kind,
    pub band: Band,
    /// From 0 to 100.
    pub importance: f64,
    /// The clubs of this world in it, and the player or manager it is about.
    pub clubs: Vec<TeamId>,
    pub person: Option<PersonId>,
    pub fact: Fact,
}

/// Which stories to read.
#[derive(Clone, Copy, Debug)]
pub struct NewsAsk<'a> {
    /// How many days, and how many days ago the last of them was.
    pub days: u16,
    pub back: u16,
    /// Only one club's, by its code.
    pub club: Option<&'a str>,
    pub least: Band,
}

/// What each club was thought to be in the August of a season, and how well known it is:
/// its division's audience, more of it the higher it stands.
pub(super) struct August {
    pub(super) quality: BTreeMap<TeamId, f64>,
    fame: BTreeMap<TeamId, f64>,
}

struct Desk<'w> {
    world: &'w World,
    from: NaiveDate,
    until: NaiveDate,
    augusts: BTreeMap<u16, August>,
    /// The finals told as a trophy.
    told: BTreeSet<crate::EventId>,
    out: Vec<NewsRow>,
}

fn noon(date: NaiveDate) -> SimInstant {
    super::london_time(date.year(), date.month(), date.day(), 12)
}

fn july(year: u16) -> NaiveDate {
    NaiveDate::from_ymd_opt(i32::from(year), 7, 1).expect("a date")
}

/// How much hangs on a round, by its name (spec 10 §5.1's `competition_weight`; a tie sends
/// somebody home, so all of it does). The rounds before the last sixteen are a *prior*.
fn weight(competition: Competition, round: &str) -> f64 {
    let round = round.to_lowercase();
    let (late, europe) = (round.ends_with("final"), competition == Competition::Europe);
    match (late, round.ends_with("semi-final"), round.ends_with("quarter-final")) {
        (true, false, false) => if europe { 1.0 } else { 0.95 },
        (_, true, _) => if europe { 0.85 } else { 0.75 },
        (_, _, true) => if europe { 0.85 } else { 0.55 },
        _ => if europe { 0.65 } else { 0.30 },
    }
}

impl Desk<'_> {
    fn covers(&self, at: SimInstant) -> bool {
        let day = at.to_london().date();
        self.from <= day && day <= self.until
    }

    fn fame(&self, team: TeamId, at: SimInstant) -> f64 {
        self.augusts.range(..=season_of(at)).next_back().and_then(|(_, a)| a.fame.get(&team)).copied().unwrap_or(0.05)
    }

    /// Print a story, if it is of the days asked for.
    fn print(&mut self, at: SimInstant, kind: Kind, factors: Factors, clubs: &[TeamId], person: Option<PersonId>, fact: Fact) {
        if !self.covers(at) || at > self.world.now {
            return;
        }
        let known = &self.world.matchday.as_ref().expect("a career with clubs").clubs;
        let clubs: Vec<TeamId> = clubs.iter().copied().filter(|team| known.contains_key(team)).collect();
        let fame = clubs.iter().map(|&team| self.fame(team, at)).fold(factors.fame, f64::max);
        let importance = news::importance(kind, Factors { fame, ..factors });
        self.out.push(NewsRow { at, kind, band: news::band(importance), importance, clubs, person, fact });
    }

    fn name(&self, team: TeamId) -> String {
        let state = self.world.matchday.as_ref().expect("a career with clubs");
        state.side(team).map_or_else(String::new, |club| club.name.clone())
    }

    fn player(&self, person: PersonId) -> String {
        let state = self.world.matchday.as_ref().expect("a career with players");
        state.person(person).map_or_else(String::new, |p| p.name.clone())
    }

    /// The matches, who scored three in one and who was hurt in one.
    fn matches(&mut self) {
        let world = self.world;
        let state = world.matchday.as_ref().expect("a career with clubs");
        let derbies = world.derbies();
        for game in world.finished() {
            if !self.covers(game.at) {
                continue;
            }
            let (home, away, score) = (game.fixture.home, game.fixture.away, game.score);
            let teams = [home, away];
            let played = state.played.get(&game.id);
            let round = world.round_of(game.id);
            let title = round.unwrap_or("");
            let shootout = played.and_then(|p| p.knockout()).filter(|d| d.shootout.is_some()).map(|d| teams[usize::from(d.winner)]);
            if !self.told.contains(&game.id) {
                let august = self.augusts.get(&game.season);
                let quality = |team: TeamId| august.and_then(|a| a.quality.get(&team)).copied();
                let points = match (quality(home), quality(away)) {
                    (Some(h), Some(a)) => [crate::morale::expected_points(h, a, true), crate::morale::expected_points(a, h, false)],
                    // Nobody here knows a club from abroad, so it is taken for an even match.
                    _ => [1.37; 2],
                };
                let chances = news::chances(points[0], points[1]);
                let chance = match score.home.cmp(&score.away) {
                    std::cmp::Ordering::Greater => chances[0],
                    std::cmp::Ordering::Equal => chances[1],
                    std::cmp::Ordering::Less => chances[2],
                };
                let last = played.and_then(|p| p.shots.iter().filter(|s| s.goal).max_by_key(|s| s.second));
                let decided = match score.home.abs_diff(score.away) {
                    0 => true,
                    1 => last.is_some_and(|s| (s.team == home) == (score.home > score.away)),
                    _ => false,
                };
                let late = decided && last.is_some_and(|s| s.second >= LATE);
                let derby = derbies.contains(&(home, away));
                let stakes = if game.section.is_some() { LEAGUE * LEAGUE_LEVERAGE } else { weight(game.kind, title) };
                let factors = Factors {
                    surprise: news::surprise(chance), stakes, rivalry: if derby { 1.0 } else { 0.0 }, drama: late,
                    negativity: if score.home.abs_diff(score.away) >= 4 { 1.0 } else { 0.0 }, ..Factors::default()
                };
                let competition = round.map(str::to_owned)
                    .or_else(|| league::division_of(game.id).map(|d| world.division_name(d).to_owned())).unwrap_or_default();
                let fact = Fact::Result {
                    competition, home: self.name(home), away: self.name(away), score, penalties: shootout.map(|team| self.name(team)),
                    // Beaten when the public gave the winner a chance in five or less.
                    upset: score.home != score.away && chance <= 0.2, late, derby,
                };
                self.print(game.at, Kind::Result, factors, &teams, None, fact);
            }
            let Some(played) = played else { continue };
            let mut goals: BTreeMap<PersonId, (TeamId, u8)> = BTreeMap::new();
            for shot in played.shots.iter().filter(|s| s.goal) {
                goals.entry(shot.shooter).or_insert((shot.team, 0)).1 += 1;
            }
            for (person, (team, count)) in goals.into_iter().filter(|(p, (_, n))| *n >= 3 && !p.is_guest()) {
                let against = if team == home { away } else { home };
                let factors = Factors { surprise: f64::from(count - 3) / 3.0, ..Factors::default() };
                let fact = Fact::Goals { player: self.player(person), club: self.name(team), goals: count, against: self.name(against) };
                self.print(game.at, Kind::Goals, factors, &[team], Some(person), fact);
            }
            for card in played.v2.iter().flat_map(|v2| &v2.cards).filter(|c| c.kind.dismissal() && !c.person.is_guest()) {
                let team = state.team_at(card.person, game.at);
                let straight = card.kind != crate::discipline::CardKind::SecondYellow;
                let factors = Factors { rivalry: if derbies.contains(&(home, away)) { 1.0 } else { 0.0 }, ..Factors::default() };
                let against = if team == home { away } else { home };
                let fact = Fact::SentOff { player: self.player(card.person), club: self.name(team), against: self.name(against), straight };
                self.print(game.at, Kind::Card, factors, &[team], Some(card.person), fact);
            }
            let injuries = world.diagnosed_in(game.id);
            for (person, days, label) in injuries.into_iter().filter(|&(p, days, _)| days >= OUT && !p.is_guest()) {
                let team = state.team_at(person, game.at);
                let factors = Factors { stakes: (f64::from(days) / LONG).min(1.0), ..Factors::default() };
                let fact = Fact::Injury { player: self.player(person), club: self.name(team), label, weeks: (u32::from(days) + 3) / 7 };
                self.print(game.at, Kind::Injury, factors, &[team], Some(person), fact);
            }
        }
    }

    /// Titles, cups, and who went up and down.
    fn seasons(&mut self) -> Result<(), WorldError> {
        let world = self.world;
        let games = world.finished();
        for (&season, sections) in &world.sections() {
            if july(season) > self.until || july(season + 1) < self.from {
                continue;
            }
            for (&(division, group), clubs) in sections {
                self.leaders(&games, season, (division, group), clubs)?;
            }
            let last = |section: (u8, u8)| games.iter().rfind(|g| g.season == season && g.section == Some(section)).map(|g| g.at);
            if world.season_over(season) {
                for (&(division, group), clubs) in sections {
                    let (Some(at), Ok(table)) = (last((division, group)), world.table_of(&games, season, (division, group), clubs)) else { continue };
                    let Some(first) = table.first().map(|row| row.team) else { continue };
                    let group = world.group_name(division, group).map_or_else(String::new, |g| format!(" {g}"));
                    let trophy = format!("{}{group}", world.division_name(division));
                    let factors = Factors { stakes: reputation::audience(division), ..Factors::default() };
                    self.print(at, Kind::Trophy, factors, &[first], None, Fact::Trophy { club: self.name(first), trophy, beaten: None });
                }
            }
            for (winner, at, cup) in world.cups_won(&games, season) {
                let day = |at: SimInstant| at.to_london().date();
                let last = games.iter().rfind(|g| g.section.is_none() && day(g.at) == day(at) && [g.fixture.home, g.fixture.away].contains(&winner));
                let beaten = last.map(|g| {
                    let loser = if g.fixture.home == winner { g.fixture.away } else { g.fixture.home };
                    let decided = world.matchday.as_ref().and_then(|s| s.played.get(&g.id)?.knockout());
                    (loser, g.score, decided.is_some_and(|d| d.shootout.is_some()))
                });
                self.told.extend(last.map(|g| g.id));
                let teams: Vec<TeamId> = [winner].into_iter().chain(beaten.map(|(loser, ..)| loser)).collect();
                let factors = Factors { stakes: 0.95, ..Factors::default() };
                let fact = Fact::Trophy {
                    club: self.name(winner), trophy: cup.to_owned(), beaten: beaten.map(|(loser, score, shootout)| (self.name(loser), score, shootout)),
                };
                self.print(at, Kind::Trophy, factors, &teams, None, fact);
            }
        }
        let divisions = world.divisions_by_season();
        let pool = divisions.values().flat_map(|d| d.values()).max().map_or(1, |lowest| lowest + 1);
        for (&season, before) in &divisions {
            let Some(now) = divisions.get(&(season + 1)) else { continue };
            for &team in world.matchday.as_ref().expect("a career with clubs").clubs.keys() {
                let tier = |of: &BTreeMap<TeamId, u8>| of.get(&team).copied().unwrap_or(pool);
                let (was, is) = (tier(before), tier(now));
                if was == is {
                    continue;
                }
                let up = is < was;
                let factors = Factors { stakes: reputation::audience(was.min(is)), negativity: if up { 0.0 } else { 1.0 }, ..Factors::default() };
                let fact = if up {
                    Fact::Promoted { club: self.name(team), to: world.division_name(is).to_owned() }
                } else {
                    Fact::Relegated { club: self.name(team), from: world.division_name(was).to_owned() }
                };
                self.print(noon(july(season + 1)), Kind::Moved, factors, &[team], None, fact);
            }
        }
        Ok(())
    }

    /// Each day a table got a new leader, until its last match says who won it.
    fn leaders(&mut self, games: &[super::almanac::Game], season: u16, section: (u8, u8), clubs: &BTreeSet<TeamId>) -> Result<(), WorldError> {
        let world = self.world;
        let mine: Vec<_> = games.iter().filter(|g| g.season == season && g.section == Some(section)).collect();
        let all = world.calendar.iter().filter(|e| matches!(e.kind, EventKind::Fixture(_)) && league::section_of(e.id) == Some(section) && season_of(e.at) == season).count();
        let days: Vec<NaiveDate> = mine.iter().map(|g| g.at.to_london().date()).collect::<BTreeSet<_>>().into_iter().collect();
        let first = |day: NaiveDate| -> Result<Option<crate::Standing>, WorldError> {
            let so_far = mine.iter().filter(|g| g.at.to_london().date() <= day).map(|g| (g.fixture, g.score)).collect();
            Ok(world.settle_table(clubs.iter().copied(), so_far, season, noon(day + Days::new(1)))?.into_iter().next())
        };
        let (from, until) = (self.from, self.until);
        for pair in days.windows(2).filter(|pair| from <= pair[1] && pair[1] <= until) {
            let played = mine.iter().filter(|g| g.at.to_london().date() <= pair[1]).count();
            let (Some(was), Some(is)) = (first(pair[0])?, first(pair[1])?) else { continue };
            if was.team == is.team || is.played < SETTLING || played == all {
                continue;
            }
            let group = world.group_name(section.0, section.1).map_or_else(String::new, |g| format!(" {g}"));
            let factors = Factors { stakes: reputation::audience(section.0) * played as f64 / all as f64, ..Factors::default() };
            let fact = Fact::Top {
                club: self.name(is.team), division: format!("{}{group}", world.division_name(section.0)), points: is.points, games: is.played,
            };
            let at = mine.iter().rfind(|g| g.at.to_london().date() == pair[1]).map_or_else(|| noon(pair[1]), |g| g.at);
            self.print(at, Kind::Top, factors, &[is.team], None, fact);
        }
        Ok(())
    }

    /// Runs of league matches in a season, told as they reach a length worth telling.
    fn runs(&mut self) {
        let world = self.world;
        // Wins, matches unbeaten, defeats and matches without a win, by club and season.
        let mut runs: BTreeMap<(u16, TeamId), [u32; 4]> = BTreeMap::new();
        for game in world.finished() {
            let Some((division, _)) = game.section else { continue };
            for (team, ours, theirs) in [(game.fixture.home, game.score.home, game.score.away), (game.fixture.away, game.score.away, game.score.home)] {
                let run = runs.entry((game.season, team)).or_default();
                for (length, goes_on) in run.iter_mut().zip([ours > theirs, ours >= theirs, ours < theirs, ours <= theirs]) {
                    *length = if goes_on { *length + 1 } else { 0 };
                }
                let [won, unbeaten, lost, winless] = *run;
                // Ten wins in a row are not told again as ten unbeaten.
                let told = [
                    (Streak::Won, won, WON, false), (Streak::Lost, lost, LOST, false),
                    (Streak::Unbeaten, unbeaten, UNBEATEN, won >= WON[0]), (Streak::Winless, winless, WINLESS, lost >= LOST[0]),
                ].into_iter().filter(|&(.., hidden)| !hidden).find_map(|(streak, games, marks, _)| Some((streak, games, marks.iter().position(|&m| m == games)?)));
                if let Some((streak, games, step)) = told {
                    let bad = matches!(streak, Streak::Lost | Streak::Winless);
                    let factors = Factors { surprise: (step as f64 + 1.0) / WON.len() as f64, negativity: if bad { 1.0 } else { 0.0 }, ..Factors::default() };
                    let fact = Fact::Run { club: self.name(team), streak, games, division: world.division_name(division) };
                    self.print(game.at, Kind::Run, factors, &[team], None, fact);
                }
            }
        }
    }

    /// The hundredth match and the fiftieth goal, counted since the career began.
    fn milestones(&mut self) {
        let state = self.world.matchday.as_ref().expect("a career with clubs");
        let mut totals: BTreeMap<PersonId, (u32, u32)> = BTreeMap::new();
        for game in self.world.finished() {
            let Some(played) = state.played.get(&game.id) else { continue };
            for his in played.appearances.iter().filter(|a| !a.person.is_guest()) {
                let scored = played.shots.iter().filter(|s| s.goal && s.shooter == his.person).count() as u32;
                let total = totals.entry(his.person).or_default();
                let before = total.1;
                *total = (total.0 + 1, before + scored);
                let matches = super::almanac::MATCHES.into_iter().enumerate().filter(|&(_, n)| n == total.0).map(|(k, n)| (k, n, false));
                let goals = super::almanac::GOALS.into_iter().enumerate().filter(|&(_, n)| before < n && n <= total.1).map(|(k, n)| (k, n, true));
                for (k, count, goals) in matches.chain(goals).collect::<Vec<_>>() {
                    let fact = Fact::Milestone { player: self.player(his.person), club: self.name(his.team), count, goals };
                    self.print(game.at, Kind::Milestone, Factors { size: news::rare(k, goals), ..Factors::default() }, &[his.team], Some(his.person), fact);
                }
            }
        }
    }

    /// New contracts for a club's eleven best paid.
    fn contracts(&mut self) {
        let state = self.world.matchday.as_ref().expect("a career with clubs");
        // A renewal is a later end with the same club: a loan's return and a wage changed by a
        // promotion write the same end again.
        let mut ends: BTreeMap<(PersonId, TeamId), SimInstant> = BTreeMap::new();
        for contract in &state.contracts {
            let before = ends.insert((contract.person, contract.team), contract.expires);
            if !self.covers(contract.signed) || before.is_none_or(|end| end >= contract.expires || end < contract.signed) {
                continue;
            }
            let better = state.contracts.iter().filter(|c| {
                c.team == contract.team && c.person != contract.person && c.signed <= contract.signed && c.expires > contract.signed && c.weekly > contract.weekly
            }).map(|c| c.person).collect::<BTreeSet<_>>().len();
            if better >= STARTERS {
                continue;
            }
            let factors = Factors { size: if better < STARS { news::STAR } else { 0.0 }, ..Factors::default() };
            let fact = Fact::Renewed { player: self.player(contract.person), club: self.name(contract.team), until: contract.expires.to_london().year() };
            self.print(contract.signed, Kind::Contract, factors, &[contract.team], Some(contract.person), fact);
        }
    }

    /// Managers who went and came.
    fn managers(&mut self) {
        let Ok(view) = self.world.managers() else { return };
        let people = view.clubs.iter().filter(|c| !c.yours).filter_map(|c| c.manager.as_ref()).chain(&view.free);
        let mut told = BTreeSet::new();
        for person in people.filter(|p| told.insert(p.person)) {
            for spell in person.career.iter().filter(|s| !s.caretaker) {
                if let (Some(at), Some(cause)) = (spell.to, spell.ended) {
                    let surprise = (1.0 - f64::from(spell.games) / SETTLED).clamp(0.0, 1.0);
                    let factors = Factors { surprise, negativity: if cause == Cause::Sacked { 1.0 } else { 0.0 }, ..Factors::default() };
                    let fact = Fact::Left {
                        manager: person.name.clone(), club: self.name(spell.club), cause, games: spell.games, points: spell.points_per_game,
                        parting: spell.parting,
                    };
                    self.print(at, Kind::Manager, factors, &[spell.club], None, fact);
                }
                if let Some(at) = spell.from {
                    let fact = Fact::Appointed { manager: person.name.clone(), club: self.name(spell.club) };
                    self.print(at, Kind::Manager, Factors::default(), &[spell.club], None, fact);
                }
            }
        }
    }

    /// Fees, orders, owners and administrations.
    fn money(&mut self) -> Result<(), WorldError> {
        let world = self.world;
        let Some(books) = world.books() else { return Ok(()) };
        let state = world.matchday.as_ref().expect("a career with clubs");
        let by_code: BTreeMap<&str, TeamId> = state.clubs.values().map(|c| (c.code.as_str(), c.id)).collect();
        for row in world.transfers()?.into_iter().filter(|row| row.fee > 0) {
            let at = noon(row.date.parse().expect("a date of the career"));
            let clubs: Vec<TeamId> = [&row.from, &row.to].into_iter().filter_map(|c| by_code.get(c.as_str()).copied()).collect();
            let named = |code: &str| by_code.get(code).map_or_else(|| format!("a club in {}", super::abroad::country_name(code)), |&team| self.name(team));
            let fact = Fact::Transfer { player: row.name.clone(), age: row.age as u8, from: named(&row.from), to: named(&row.to), fee: row.fee / 100 };
            self.print(at, Kind::Transfer, Factors { size: news::size(row.fee), ..Factors::default() }, &clubs, Some(row.person), fact);
        }
        let club = |id: u32| TeamId(u64::from(id));
        for case in books.cases() {
            if let Remedy::Points { points } = case.order.remedy {
                let team = club(case.order.club);
                let fact = Fact::Points { club: self.name(team), points, by: case.order.authority };
                self.print(noon(case.order.notified), Kind::Order, Factors { negativity: 1.0, ..Factors::default() }, &[team], None, fact);
            }
        }
        for change in books.owner_changes() {
            let team = club(change.club);
            let fact = Fact::Sold { club: self.name(team), to: change.to.kind.label(), price: change.price.map(|p| p.pence() / 100) };
            self.print(noon(change.date), Kind::Owner, Factors::default(), &[team], None, fact);
        }
        for process in books.administrations() {
            let team = club(process.club);
            let factors = Factors { negativity: 1.0, surprise: 1.0, ..Factors::default() };
            self.print(noon(process.entered), Kind::Owner, factors, &[team], None, Fact::Administration { club: self.name(team) });
        }
        Ok(())
    }

    /// Marches and worse, each time a protest goes a rung higher.
    fn protests(&mut self) {
        for (team, day, protest) in self.world.marches() {
            let Some(target) = protest.target else { continue };
            let factors = Factors { stakes: f64::from(protest.level - 2) / 2.0, negativity: 1.0, ..Factors::default() };
            let fact = Fact::Protest { club: self.name(team), level: protest.level, target };
            self.print(noon(day), Kind::Protest, factors, &[team], None, fact);
        }
    }

    /// The players of the month and the season, by division.
    fn awards(&mut self) {
        let world = self.world;
        for (&season, clubs) in &world.divisions_by_season() {
            // A season's awards come out from August to the June after it.
            if july(season) > self.until || july(season + 1) < self.from {
                continue;
            }
            for division in clubs.values().copied().collect::<BTreeSet<u8>>() {
                let (months, over) = world.awards_on(season, division, &|at| self.covers(at));
                let months = months.iter().flat_map(|m| m.player.first().map(|n| (m.published, "Player of the Month", 0.0, n)));
                let over = over.iter().flat_map(|o| {
                    [("Players' Player of the Year", o.player.first()), ("Writers' Footballer of the Year", o.writers.first()),
                        ("Young Player of the Year", o.young.first())].into_iter().filter_map(|(award, n)| Some((o.published, award, 1.0, n?)))
                });
                for (at, award, stakes, named) in months.chain(over) {
                    let factors = Factors { stakes: stakes * reputation::audience(division), ..Factors::default() };
                    let fact = Fact::Award { player: named.name.clone(), club: named.club.clone(), award, division: world.division_name(division) };
                    self.print(at, Kind::Award, factors, &[named.team], Some(named.person), fact);
                }
            }
        }
    }
}

impl World {
    pub(super) fn augusts(&self) -> BTreeMap<u16, August> {
        let Some(state) = self.matchday.as_ref() else { return BTreeMap::new() };
        let squads = Squads::new(state);
        let mut managers = self.managers.as_deref().cloned().unwrap_or_default();
        let divisions = self.divisions_by_season();
        let mut out = BTreeMap::new();
        for edition in editions(&self.calendar) {
            let Some(start) = first_review(edition) else { continue };
            let Some(season) = edition.iter().find(|e| matches!(e.kind, EventKind::Fixture(_))).map(|e| season_of(e.at)) else { continue };
            let ranking = self.ranking(&squads, start, self.now, &mut managers);
            let quality: BTreeMap<TeamId, f64> = state.clubs.keys().filter_map(|&team| Some((team, ranking.quality_of(team)?))).collect();
            let mut fame = BTreeMap::new();
            if let Some(tiers) = divisions.get(&season) {
                for (&team, &division) in tiers {
                    let others = || tiers.iter().filter(|&(&other, &d)| d == division && other != team);
                    let below = others().filter(|(other, _)| quality.get(other) < quality.get(&team)).count();
                    let place = below as f64 / others().count().max(1) as f64;
                    fame.insert(team, reputation::audience(division) * (0.4 + 0.6 * place));
                }
            }
            out.insert(season, August { quality, fame });
        }
        out
    }

    /// The news between two days, the newest day first and the biggest story of a day first.
    pub fn news(&self, ask: NewsAsk) -> Result<Vec<NewsRow>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let club = match ask.club {
            Some(code) => Some(state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))
                .ok_or_else(|| WorldError::UnknownClub(code.to_string()))?.id),
            None => None,
        };
        let until = self.today() - Days::new(u64::from(ask.back));
        let from = until - Days::new(u64::from(ask.days.saturating_sub(1)));
        let mut desk = Desk { world: self, from, until, augusts: self.augusts(), told: BTreeSet::new(), out: Vec::new() };
        desk.seasons()?;
        desk.matches();
        desk.runs();
        desk.milestones();
        desk.contracts();
        desk.managers();
        desk.money()?;
        desk.protests();
        desk.awards();
        let mut out = desk.out;
        out.retain(|row| row.band >= ask.least && club.is_none_or(|team| row.clubs.contains(&team)));
        out.sort_by(|a, b| {
            let day = |row: &NewsRow| row.at.to_london().date();
            day(b).cmp(&day(a)).then(b.importance.total_cmp(&a.importance)).then(a.at.cmp(&b.at)).then(a.clubs.cmp(&b.clubs))
        });
        Ok(out)
    }
}

#[cfg(test)]
mod tests;
