//! What each club's supporters make of it in a career (`crate::fans`, spec 10 §5.7 and §5.8).
//!
//! Like the crowds, it is derived: it follows from the seed, the calendar, the results and
//! the books, nothing is stored and nothing in play reads it. Every reading counts only what
//! was known by its own day, so a week once past never changes.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Days, NaiveDate, Weekday};
use serde::Serialize;

use super::board::{Squads, editions, first_review};
use super::{EventKind, SimInstant, World, WorldError, kickoff, season_of};
use crate::fans::{self, Conduct, DRIVERS, Driver, Event, Honour, Protest, Segment, State, Target, Week};
use crate::finance::command::Command;
use crate::finance::takeover::Step;
use crate::{TeamId, hidden, league};

/// Stream keys: how organised a club's supporters are, a week's look at a protest, and what
/// a survey's answers are out by.
const FANS: u16 = 0x1007;
const ORGANISATION: u16 = 1;
const PROTEST: u16 = 2;
const SURVEY: u16 = 3;
/// How far a survey can be out (spec 10 §5.7).
const ASKED: f64 = 0.08;
/// What counts as a change over four weeks.
const TREND: f64 = 0.05;

/// One kind of supporter today.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoodRow {
    pub segment: Segment,
    pub mood: &'static str,
    /// Against four weeks ago: 1 better, -1 worse.
    pub trend: i8,
    /// The two things that move it most, strongest first, and whether each helps.
    pub drivers: Vec<(Driver, bool)>,
}

/// A month's survey: how many in a hundred of each kind said they were happy, give or take.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Survey {
    #[serde(with = "crate::finance::date")]
    pub date: NaiveDate,
    pub happy: [u8; 3],
}

/// A protest, from its first banner to its last.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ProtestRow {
    #[serde(with = "crate::finance::date")]
    pub from: NaiveDate,
    /// The Monday it was over, once it is.
    #[serde(with = "day_or_none")]
    pub until: Option<NaiveDate>,
    pub target: Target,
    /// The highest rung it has reached, and the one it is on.
    pub peak: u8,
    pub level: u8,
}

/// A club in its division's list.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FansRow {
    pub team: TeamId,
    pub club: String,
    pub code: String,
    /// Holders, casuals and the organised.
    pub moods: [&'static str; 3],
    pub protest: Option<ProtestRow>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FansView {
    pub division: u8,
    pub division_name: &'static str,
    /// The most contented first.
    pub clubs: Vec<FansRow>,
}

/// A club's supporters: how they feel, what they have said and what they have done.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClubFans {
    pub team: TeamId,
    pub club: String,
    pub code: String,
    pub moods: Vec<MoodRow>,
    /// The last two years' surveys, oldest first.
    pub surveys: Vec<Survey>,
    /// Since the career began, latest first.
    pub protests: Vec<ProtestRow>,
}

mod day_or_none {
    use chrono::NaiveDate;
    use serde::Serializer;

    pub fn serialize<S: Serializer>(day: &Option<NaiveDate>, s: S) -> Result<S::Ok, S::Error> {
        match day {
            Some(day) => crate::finance::date::serialize(day, s),
            None => s.serialize_none(),
        }
    }
}

/// A club followed to today.
struct Followed {
    weeks: Vec<Week>,
    today: State,
}

fn number(day: NaiveDate) -> i64 {
    i64::from(day.num_days_from_ce())
}

fn date(day: i64) -> NaiveDate {
    NaiveDate::from_num_days_from_ce_opt(day as i32).expect("a day of the career")
}

/// The protests in a club's weeks, oldest first. A new target is a new protest.
fn protests(weeks: &[Week]) -> Vec<ProtestRow> {
    let mut out: Vec<ProtestRow> = Vec::new();
    for week in weeks {
        let open = out.last_mut().filter(|p| p.until.is_none());
        match (open, week.protest.target) {
            (Some(p), Some(target)) if p.target == target => {
                p.level = week.protest.level;
                p.peak = p.peak.max(p.level);
            }
            (open, target) => {
                if let Some(p) = open {
                    (p.until, p.level) = (Some(date(week.day)), 0);
                }
                if let Some(target) = target {
                    let level = week.protest.level;
                    out.push(ProtestRow { from: date(week.day), until: None, target, peak: level, level });
                }
            }
        }
    }
    out
}

fn row(of: Segment, now: &State, before: Option<&State>) -> MoodRow {
    let mood = now.mood(of);
    let change = before.map_or(0.0, |then| mood - then.mood(of));
    let mut parts: Vec<(Driver, f64)> = DRIVERS.into_iter().zip(now.parts(of)).filter(|(_, p)| p.abs() >= 0.01).collect();
    parts.sort_by(|a, b| b.1.abs().total_cmp(&a.1.abs()));
    MoodRow {
        segment: of,
        mood: fans::word(mood),
        trend: i8::from(change > TREND) - i8::from(change < -TREND),
        drivers: parts.into_iter().take(2).map(|(d, p)| (d, p > 0.0)).collect(),
    }
}

impl World {
    /// What each club's supporters saw, by club, in order of days.
    fn seen_by_fans(&self) -> BTreeMap<TeamId, Vec<(i64, Event)>> {
        let mut out: BTreeMap<TeamId, Vec<(i64, Event)>> = BTreeMap::new();
        let Some(state) = self.matchday.as_ref() else { return out };
        let day = |at: SimInstant| number(at.to_london().date());
        let mut saw = |team: TeamId, day: i64, event: Event| out.entry(team).or_default().push((day, event));

        // The league and its playoffs, against what each side was thought to be in August.
        let derbies = self.derbies();
        let squads = Squads::new(state);
        let mut managers = self.managers.as_deref().cloned().unwrap_or_default();
        let mut ends: BTreeMap<u16, i64> = BTreeMap::new();
        for edition in editions(&self.calendar) {
            let Some(start) = first_review(edition) else { continue };
            let ranking = self.ranking(&squads, start, self.now, &mut managers);
            for event in edition {
                let EventKind::Fixture(f) = event.kind else { continue };
                let (at, end) = (day(kickoff(event.at)), ends.entry(season_of(event.at)).or_default());
                *end = (*end).max(at);
                let Some(result) = self.results.get(&event.id).filter(|_| !league::is_cup(event.id)) else { continue };
                let quality = |team: TeamId| ranking.quality_of(team);
                let (Some(h), Some(a)) = (quality(f.home), quality(f.away)) else { continue };
                let (home, away) = (result.score.home, result.score.away);
                let derby = derbies.contains(&(f.home, f.away));
                for (team, points, expected) in [
                    (f.home, crate::standings::points(home, away), crate::morale::expected_points(h, a, true)),
                    (f.away, crate::standings::points(away, home), crate::morale::expected_points(a, h, false)),
                ] {
                    saw(team, at, Event::Match { points: f64::from(points), expected, derby });
                }
            }
        }

        // What each season won, the day after its last match. Who went up or down is known
        // once the next is published.
        let (games, seasons) = (self.finished(), self.sections());
        for (&season, sections) in &seasons {
            let after = ends.get(&season).map_or(0, |end| end + 1);
            if self.season_over(season) {
                for (&section, clubs) in sections.iter().filter(|((division, _), _)| *division == 1) {
                    if let Some(first) = self.table_of(&games, season, section, clubs).ok().and_then(|t| t.first().map(|s| s.team)) {
                        saw(first, after, Event::Honour(Honour::Title));
                    }
                }
            }
            for (winner, at, _) in self.cups_won(&games, season) {
                saw(winner, day(at), Event::Honour(Honour::Cup));
            }
        }
        let divisions = self.divisions_by_season();
        let pool = divisions.values().flat_map(|d| d.values()).max().map_or(1, |lowest| lowest + 1);
        for (season, before) in &divisions {
            let Some(now) = divisions.get(&(season + 1)) else { continue };
            let summer = number(NaiveDate::from_ymd_opt(i32::from(*season) + 1, 7, 1).expect("a date"));
            for &team in state.clubs.keys() {
                let tier = |of: &BTreeMap<TeamId, u8>| of.get(&team).copied().unwrap_or(pool);
                match tier(now).cmp(&tier(before)) {
                    std::cmp::Ordering::Less => saw(team, summer, Event::Honour(Honour::Promoted)),
                    std::cmp::Ordering::Greater => saw(team, summer, Event::Honour(Honour::Relegated)),
                    std::cmp::Ordering::Equal => {}
                }
            }
        }

        // The money: fees, prices and owners.
        if let Some(books) = self.books() {
            let club = |id: u32| TeamId(u64::from(id));
            let income = |id: u32, on: NaiveDate| books.schedule_at(id, on).map_or(0, |s| s.revenue()).max(1) as f64;
            let mut prices: BTreeMap<u32, (u16, [f64; 2])> = BTreeMap::new();
            for command in books.log() {
                match command {
                    Command::Deal { deal } => {
                        let Some(fee) = deal.fee().ok().map(|fee| fee.pence() as f64).filter(|&fee| fee > 0.0) else { continue };
                        let on = deal.registered;
                        for (id, buys) in [(deal.buyer, true), (deal.seller, false)] {
                            if state.clubs.contains_key(&club(id)) {
                                let share = fee / income(id, on);
                                saw(club(id), number(on), if buys { Event::Bought(share) } else { Event::Sold(share) });
                            }
                        }
                    }
                    Command::Prices { policy } if season_of(self.now) >= policy.season => {
                        let first = number(NaiveDate::from_ymd_opt(i32::from(policy.season), 7, 1).expect("a date"));
                        let now = [policy.prices.season_ticket, policy.prices.walk_up].map(|p| f64::from(p) / f64::from(crate::finance::tickets::PAR));
                        let before = prices.get(&policy.club).map_or([1.0; 2], |p| p.1);
                        // Set twice for one season, only the last counts.
                        prices.insert(policy.club, (policy.season, now));
                        saw(club(policy.club), first, Event::Prices { season: now[0] / before[0], gate: now[1] / before[1] });
                    }
                    Command::Ownership { club: id, date, step: Step::Sold } => saw(club(*id), number(*date), Event::Owner(Conduct::Bought)),
                    Command::Ownership { club: id, date, step: Step::Failed } => saw(club(*id), number(*date), Event::Owner(Conduct::Failed)),
                    _ => {}
                }
            }
            for process in books.administrations() {
                saw(club(process.club), number(process.entered), Event::Owner(Conduct::Broke));
            }
        }
        for ((team, monday), said) in self.said_to_fans() {
            if monday <= self.now {
                saw(team, day(monday), Event::Said(said));
            }
        }
        for seen in out.values_mut() {
            seen.sort_by_key(|&(day, _)| day);
        }
        out
    }

    /// Every club of `teams` followed from the first match of the career's first season to
    /// today.
    fn follow_fans(&self, teams: &BTreeSet<TeamId>) -> BTreeMap<TeamId, Followed> {
        let seen = self.seen_by_fans();
        let today = number(self.today());
        let matches = self.calendar.iter().filter(|e| matches!(e.kind, EventKind::Fixture(_)));
        let from = matches.map(|e| number(e.at.to_london().date())).min().unwrap_or(today).min(today);
        let first = date(from) + Days::new(u64::from((7 - date(from).weekday().num_days_from_monday()) % 7));
        debug_assert_eq!(first.weekday(), Weekday::Mon);
        let mondays: Vec<i64> = (number(first)..=today).step_by(7).collect();
        teams.iter().map(|&team| {
            let organisation = fans::organisation(self.rng.stream(FANS, team.0, 0, ORGANISATION).unit(0));
            let draw = |day: i64| self.rng.stream(FANS, team.0, day as u64, PROTEST).unit(0);
            let (weeks, now) = fans::follow(organisation, (from, today), seen.get(&team).map_or(&[], Vec::as_slice), &mondays, draw);
            (team, Followed { weeks, today: now })
        }).collect()
    }

    /// Every march and worse so far: the club, the Monday, and the protest as it went up to
    /// that rung.
    pub(super) fn marches(&self) -> Vec<(TeamId, NaiveDate, Protest)> {
        let Some(state) = self.matchday.as_ref() else { return Vec::new() };
        self.follow_fans(&state.clubs.keys().copied().collect()).into_iter().flat_map(|(team, followed)| {
            let mut before = Protest::default();
            followed.weeks.into_iter().filter_map(move |week| {
                let was = std::mem::replace(&mut before, week.protest);
                let up = week.protest.level > was.level || week.protest.target != was.target;
                (up && week.protest.level >= 2).then_some((team, date(week.day), week.protest))
            }).collect::<Vec<_>>()
        }).collect()
    }

    /// How a division's supporters feel, the most contented club first.
    pub fn fans(&self, division: u8) -> Result<FansView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let playing = self.divisions_by_season().into_values().next_back().unwrap_or_default();
        let teams: BTreeSet<TeamId> = playing.into_iter().filter(|&(_, d)| d == division).map(|(team, _)| team).collect();
        let mut clubs: Vec<(f64, FansRow)> = self.follow_fans(&teams).into_iter().map(|(team, followed)| {
            let moods = Segment::ALL.map(|of| followed.today.mood(of));
            let last = protests(&followed.weeks).pop().filter(|p| p.until.is_none());
            let club = &state.clubs[&team];
            // Holders are most of a crowd; the casual a quarter of it.
            let order = 0.70 * moods[0] + 0.25 * moods[1] + 0.05 * moods[2];
            (order, FansRow { team, club: club.name.clone(), code: club.code.clone(), moods: moods.map(fans::word), protest: last })
        }).collect();
        clubs.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.team.cmp(&b.1.team)));
        Ok(FansView { division, division_name: self.division_name(division), clubs: clubs.into_iter().map(|(_, row)| row).collect() })
    }

    /// One club's supporters, by its code; the managed club's without one.
    pub fn club_fans(&self, club: Option<&str>) -> Result<ClubFans, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let team = match club {
            None => state.managed_at(self.now).unwrap_or(state.managed),
            Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))
                .ok_or_else(|| WorldError::UnknownClub(code.to_string()))?.id,
        };
        let followed = self.follow_fans(&BTreeSet::from([team])).remove(&team).expect("asked for");
        let before = followed.weeks.iter().rev().find(|w| w.day <= number(self.today()) - 28).map(|w| &w.state);
        let mut surveys: Vec<Survey> = followed.weeks.iter().filter(|w| date(w.day).day() <= 7).map(|week| Survey {
            date: date(week.day),
            happy: Segment::ALL.map(|of| {
                let out = ASKED * hidden::normal(self.rng.stream(FANS, team.0, week.day as u64, SURVEY), of as u32);
                (50.0 + 50.0 * (week.state.mood(of) + out)).round().clamp(0.0, 100.0) as u8
            }),
        }).collect();
        surveys.drain(..surveys.len().saturating_sub(24));
        let mut protests = protests(&followed.weeks);
        protests.reverse();
        let club = &state.clubs[&team];
        Ok(ClubFans {
            team,
            club: club.name.clone(),
            code: club.code.clone(),
            moods: Segment::ALL.map(|of| row(of, &followed.today, before)).to_vec(),
            surveys,
            protests,
        })
    }
}

#[cfg(test)]
mod tests;
