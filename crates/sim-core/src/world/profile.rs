//! What anybody can know of a player: the level the public puts him at, how well known he
//! is, where his season stands among players of his kind, and what he has won
//! (`crate::reputation`, spec 05 §5.15 and §5.17).
//!
//! Nothing is stored. The slow clock is run again from the career's start each time, a
//! month at a step, on what was known at each of them, so looking changes nothing.

use std::collections::BTreeMap;

use serde::Serialize;

use super::awards::Show;
use super::{SimInstant, World, WorldError, kickoff, season_of};
use crate::awards::Slot;
use crate::reputation::{self, Stir};
use crate::{PersonId, Position, TeamId, league};

const DAY: f64 = 86_400.0;
/// The slow clock starts at most this many years back: after four of its half-lives
/// nothing is left of where it started.
const BACK: f64 = 8.0;
const MONTHS: f64 = 12.0;
/// What a player is taken to have played in the year before the career: a regular, and
/// one of the rest.
const REGULAR: (f64, f64) = (30.0, 10.0);
/// How many of a squad are regulars.
const FIRST_CHOICE: usize = 14;
/// An evening in a cup, watched like half a match of the club's own division.
const CUP: f64 = 0.5;
/// How long a match or an award is worth talking about: six half-lives.
const TALKED: f64 = 210.0;
/// The minutes that make a season comparable, and the share of his club's while the season
/// is young.
const COMPARABLE: f64 = 900.0;
const SHARE: f64 = 1.0 / 3.0;

/// One of a player's figures against others in his division who play where he does.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Percentile {
    pub stat: &'static str,
    pub value: f64,
    /// 0 to 100, high for the better end.
    pub percentile: f64,
}

/// His season in one division.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonStanding {
    pub season: u16,
    pub division: u8,
    pub slot: Slot,
    pub minutes: u32,
    /// How many he is compared with, himself among them; none while he has played too
    /// little to be.
    pub field: usize,
    pub percentiles: Vec<Percentile>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProfileView {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    pub position: Position,
    pub age: f64,
    /// Where the public puts him on the 1-20 scale.
    pub level: f64,
    /// How well known he is, 0 to 100, at each month's start for the last year and now.
    pub recognition: Vec<(SimInstant, f64)>,
    /// How much he is talked about: a hat-trick is worth two or three.
    pub attention: f64,
    pub season: Option<SeasonStanding>,
    pub honours: Vec<super::awards::Honour>,
}

/// What an honour is worth to a name.
fn points(award: &str) -> f64 {
    match award {
        "Players' Player of the Year" | "Writers' Footballer of the Year" => 4.0,
        "League title" | "Golden Boot" => 3.0,
        "Team of the Year" | "Young Player of the Year" | "Golden Glove" => 2.0,
        "Player of the Month" => 1.0,
        "Young Player of the Month" => 0.5,
        _ => 0.15,
    }
}

/// And to the talk of the week.
fn talk(award: &str) -> f64 {
    match award {
        "Player of the Month" | "Young Player of the Month" => 2.0,
        "Team of the Week" => 0.0,
        _ => 4.0,
    }
}

/// The matches of the year before `at`, each weighted by who watches, with a guess at
/// what he played before the career opened.
fn watched(at: SimInstant, opened: SimInstant, before: f64, games: &[(SimInstant, f64)]) -> f64 {
    let year = reputation::YEAR * DAY;
    let played: f64 = games.iter()
        .filter(|(kickoff, _)| *kickoff < at && (at.seconds() - kickoff.seconds()) as f64 <= year)
        .map(|(_, weight)| weight).sum();
    let unseen = (1.0 - (at.seconds() - opened.seconds()) as f64 / year).clamp(0.0, 1.0);
    played + before * unseen
}

impl World {
    /// Where the public puts a player at `at`, on the 1-20 scale: its view of him under
    /// the scouting rule, otherwise the staffs' estimate everybody can read.
    fn public_level(&self, person: PersonId, at: SimInstant) -> f64 {
        let state = self.matchday.as_ref().expect("a career with players");
        let player = &state.players[&person];
        let known = self.estimate_at(player, at);
        let Some(lens) = self.lens(at) else { return f64::from(known) };
        // As he was then: what the staffs made of him stands for the level itself.
        let mut then = player.clone();
        then.ability = known;
        then.team = state.team_at(person, at);
        self.public_view(&lens, &self.history(), &then).mean
    }

    /// What anybody can know of `person` now.
    pub fn profile(&self, person: PersonId) -> Result<ProfileView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let player = state.players.get(&person).ok_or_else(|| WorldError::Finance(format!("no player {}", person.0)))?;
        let honours = self.honours(person)?;
        // Each of his matches, weighted by its division's audience.
        let mut games: Vec<(SimInstant, f64)> = self.calendar.iter().filter_map(|event| {
            let his = state.played.get(&event.id)?.appearances.iter().find(|a| a.person == person)?;
            let division = league::tier_of(event.id);
            let audience = reputation::audience(division) * if league::cup_stage(event.id).is_some() { CUP } else { 1.0 };
            Some((kickoff(event.at), f64::from(his.minutes) / 90.0 * audience))
        }).collect();
        games.sort_by_key(|(at, _)| *at);
        let opened = self.career_start();
        let (start, before) = match player.joined {
            Some(joined) => (joined.at, 0.0),
            None => (opened, self.year_before(person, opened)),
        };
        let now = self.now;
        let from = start.seconds().max(now.seconds() - (BACK * reputation::YEAR * DAY) as i64);
        let step = reputation::YEAR * DAY / MONTHS;
        let heading = |at: SimInstant| {
            let won: f64 = honours.iter().filter(|h| h.published <= at)
                .map(|h| reputation::faded(points(&h.award), (at.seconds() - h.published.seconds()) as f64 / DAY)).sum();
            reputation::target((self.public_level(person, at) - 10.5) / 3.0, watched(at, start, before, &games), won)
        };
        let mut at = SimInstant::from_seconds(from.min(now.seconds()));
        let mut known = heading(at);
        let mut recognition = vec![(at, known)];
        while at < now {
            let next = SimInstant::from_seconds((at.seconds() + step as i64).min(now.seconds()));
            let years = (next.seconds() - at.seconds()) as f64 / (reputation::YEAR * DAY);
            known = reputation::recognise(known, heading(next), years, self.age_at(player, next) < 23.0);
            recognition.push((next, known));
            at = next;
        }
        let keep = recognition.len().saturating_sub(MONTHS as usize + 1);
        recognition.drain(..keep);
        let talked = honours.iter().filter(|h| talk(&h.award) > 0.0).map(|h| Stir {
            days: (now.seconds() - h.published.seconds()) as f64 / DAY,
            base: talk(&h.award),
            audience: reputation::audience(h.division),
        });
        let attention = reputation::attention(self.stirs(person).into_iter().chain(talked), known);
        Ok(ProfileView {
            person,
            name: player.name.clone(),
            club: state.clubs.get(&player.team).map_or_else(|| "No club here".into(), |club| club.name.clone()),
            position: player.position,
            age: self.age_at(player, now),
            level: self.public_level(person, now),
            recognition,
            attention,
            season: self.standing(person),
            honours,
        })
    }

    /// The audience he played before in the year before the career, by his place in his
    /// squad when it opened.
    fn year_before(&self, person: PersonId, opened: SimInstant) -> f64 {
        let state = self.matchday.as_ref().expect("a career with players");
        let club = state.team_at(person, opened);
        if club == TeamId::NONE {
            return 0.0;
        }
        let mine = self.estimate_at(&state.players[&person], opened);
        let better = state.players.values()
            .filter(|p| p.id != person && state.team_at(p.id, opened) == club && self.estimate_at(p, opened) > mine).count();
        let division = self.divisions_by_season().values().next().and_then(|d| d.get(&club)).copied().unwrap_or(4);
        reputation::audience(division) * if better < FIRST_CHOICE { REGULAR.0 } else { REGULAR.1 }
    }

    /// The matches still talked about, of the last months.
    fn stirs(&self, person: PersonId) -> Vec<Stir> {
        let season = season_of(self.now);
        let mut stirs = Vec::new();
        for (season, division) in self.leagues_of(person).into_iter().filter(|(s, _)| *s + 1 >= season) {
            for game in &self.season_games(season, division).games {
                let days = (self.now.seconds() - game.at.seconds()) as f64 / DAY;
                let Some(show) = game.shows.iter().find(|s| s.person == person).filter(|_| days <= TALKED) else { continue };
                let base = reputation::match_base(show.goals, show.sent_off, show.late_winner, self.best_of(game) == Some(person));
                stirs.push(Stir { days, base, audience: reputation::audience(division) });
            }
        }
        stirs
    }

    /// His latest season's figures against the others who play where he does.
    fn standing(&self, person: PersonId) -> Option<SeasonStanding> {
        let (season, division) = self.leagues_of(person).into_iter().next_back()?;
        let season_games = self.season_games(season, division);
        let mut lines: BTreeMap<PersonId, Vec<&Show>> = BTreeMap::new();
        for show in season_games.games.iter().flat_map(|g| &g.shows) {
            lines.entry(show.person).or_default().push(show);
        }
        let mine = Totals::of(lines.get(&person)?)?;
        // A third of what a club has played, until that is ten full matches.
        let rounds = 2.0 * season_games.games.len() as f64 / season_games.halos.len().max(1) as f64;
        let least = COMPARABLE.min(SHARE * 90.0 * rounds);
        let field: Vec<Totals> = lines.values().filter_map(|shows| Totals::of(shows))
            .filter(|t| t.slot == mine.slot && f64::from(t.minutes) >= least).collect();
        if f64::from(mine.minutes) < least {
            return Some(SeasonStanding { season, division, slot: mine.slot, minutes: mine.minutes, field: 0, percentiles: Vec::new() });
        }
        let percentiles = mine.stats().into_iter().enumerate().map(|(k, (stat, value, sign))| {
            let others: Vec<f64> = field.iter().map(|t| sign * t.stats()[k].1).collect();
            Percentile { stat, value, percentile: reputation::percentile(sign * value, &others) }
        }).collect();
        Some(SeasonStanding { season, division, slot: mine.slot, minutes: mine.minutes, field: field.len(), percentiles })
    }
}

/// A player's season, a full match at a time.
struct Totals {
    slot: Slot,
    minutes: u32,
    grade: f64,
    mark: f64,
    goals: f64,
    shots: f64,
    xg: f64,
    conceded: f64,
    faced: f64,
}

impl Totals {
    fn of(lines: &[&Show]) -> Option<Totals> {
        let minutes: u32 = lines.iter().map(|l| l.minutes).sum();
        if minutes == 0 {
            return None;
        }
        let mut by_slot: BTreeMap<Slot, u32> = BTreeMap::new();
        for line in lines {
            *by_slot.entry(line.slot).or_default() += line.minutes;
        }
        let slot = by_slot.iter().max_by_key(|(slot, m)| (**m, std::cmp::Reverse(**slot))).map(|(slot, _)| *slot)?;
        let per_match = |f: &dyn Fn(&Show) -> f64| lines.iter().map(|show| f(show)).sum::<f64>() * 90.0 / f64::from(minutes);
        Some(Totals {
            slot,
            minutes,
            grade: lines.iter().map(|l| l.grade * f64::from(l.minutes)).sum::<f64>() / f64::from(minutes),
            mark: lines.iter().map(|l| l.mark()).sum::<f64>() / lines.len() as f64,
            goals: per_match(&|l| f64::from(l.goals)),
            shots: per_match(&|l| f64::from(l.shots)),
            xg: per_match(&|l| l.xg),
            conceded: per_match(&|l| f64::from(l.conceded)),
            faced: per_match(&|l| l.faced),
        })
    }

    /// Each figure with its name, and which way is better.
    fn stats(&self) -> Vec<(&'static str, f64, f64)> {
        let mut stats = vec![("Match grade", self.grade, 1.0), ("Press mark", self.mark, 1.0)];
        if self.slot == Slot::Goalkeeper {
            stats.push(("Conceded per 90", self.conceded, -1.0));
            stats.push(("Saved beyond xG per 90", self.faced - self.conceded, 1.0));
        } else {
            stats.push(("Goals per 90", self.goals, 1.0));
            stats.push(("xG per 90", self.xg, 1.0));
            stats.push(("Shots per 90", self.shots, 1.0));
            stats.push(("xG against on the pitch per 90", self.faced, -1.0));
        }
        stats
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Systems, Until, WorkerCount, World, v2::career::MatchEngine};

    /// What was known in September is still what was known in September when it is read in
    /// November, and nobody's fame leaves 0 to 100.
    #[test]
    fn a_name_is_made_month_by_month() {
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
        play_to(&mut world, 50);
        let people: Vec<PersonId> = world.matchday.as_ref().unwrap().players.keys().copied().step_by(37).collect();
        let first: Vec<ProfileView> = people.iter().map(|&p| world.profile(p).unwrap()).collect();
        play_to(&mut world, 40);
        for (then, &person) in first.iter().zip(&people) {
            let now = world.profile(person).unwrap();
            // The last of the first reading's steps ended at its own today.
            for ((a, x), (b, y)) in then.recognition.iter().zip(&now.recognition).take(then.recognition.len() - 1) {
                assert_eq!((a, x.to_bits()), (b, y.to_bits()));
            }
            assert!(now.recognition.iter().all(|(_, r)| (0.0..=100.0).contains(r)));
            assert!(now.recognition.len() > then.recognition.len());
            if let Some(season) = &now.season && season.field > 0 {
                let half = 50.0 / season.field as f64;
                assert!(season.percentiles.iter().all(|p| (half..=100.0 - half + 1e-9).contains(&p.percentile)),
                    "he is in his own field: {season:?}");
            }
        }
    }
}
