//! UEFA's competitions in a country's world (M8 E2, `planning/m8-europe-plan.md`): the
//! arithmetic of `crate::europe` joined to the calendar, the match engine and the table.
//!
//! Nothing about Europe is saved but the matches our own clubs play, which are fixtures like
//! any other. The seasons gone are worked out again from those and from our tables and cups.
//! A match goes into the calendar at the first moment both its clubs are known, which is a
//! draw in Nyon or the end of a night that settles ties (`europe::edition::moments`), and the
//! advance stops there as it does after a cup's draw.
//!
//! European nights never move. A league match too close to one goes to another day of its
//! weekend, or to a free one, and a cup tie to the days about its own.

pub(super) mod lists;
pub(super) mod money;
pub(super) mod view;

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};

use chrono::{Duration, NaiveDate, NaiveDateTime, Weekday};

use super::{EventId, EventKind, Fixture, FixtureResult, ScheduledEvent, World, WorldError, cups, kickoff, season_of};
use crate::discipline::{Card, CardKind};
use crate::europe::edition::moments;
use crate::europe::{self, Association, Competition, Continent, Domestic, Edition, MatchKey, Night, Played, Round};
use crate::rules::{RuleKind, RulePayload};
use crate::{SimInstant, TeamId, calendar, league};

/// What has been worked out and never changes.
#[derive(Debug, Default)]
pub(super) struct Seasons {
    /// The seasons so far, 2026/27 first. The ones before the last are over.
    continents: Mutex<Vec<Arc<Continent>>>,
    /// Which league phase each of our clubs was in or bound for, after each of the moments at
    /// which something was told (`money`).
    leagues: Mutex<BTreeMap<SimInstant, Arc<money::Leagues>>>,
    /// The purses asked for since the last result came in or match was published, whose
    /// numbers stand first: the next of either may change them (`money`).
    purses: Mutex<((usize, usize), BTreeMap<(i32, SimInstant), Arc<money::Purses>>)>,
    /// Each club's list A, by the day it went in (`lists`).
    lists: Mutex<BTreeMap<(TeamId, SimInstant), Arc<BTreeSet<crate::PersonId>>>>,
}

/// The other days of a weekend, or either side of it, that a league match may take, with the
/// usual kick-off there.
const DAYS_ABOUT: [i64; 4] = [1, -1, 2, -2];
/// How far from its own day a cup tie may go.
const TIE_DAYS: i64 = 9;
/// How far a league match may go when nothing nearer is left (`squeeze`).
const SQUEEZE_DAYS: i64 = 40;

impl World {
    /// The rule: when it took effect, and its model.
    pub fn europe_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Europe { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// The association whose clubs this world has.
    pub(crate) fn association(&self) -> Option<Association> {
        Association::of_pack(league::league_of(&self.matchday.as_ref()?.clubs).ok()?)
    }

    /// Give a new country career UEFA's competitions, before its first match. The league
    /// phases of 2026/27 are drawn already, so its clubs' fixtures come in at once.
    pub fn enable_europe(&mut self) -> Result<(), WorldError> {
        if self.europe_rule().is_some() {
            return Ok(());
        }
        let own = self.association().filter(|_| self.cups_rule().is_some());
        let own = own.ok_or_else(|| WorldError::InvalidLeague("Europe needs a country's world with its cups".into()))?;
        let clubs = &self.matchday.as_ref().ok_or(WorldError::NoMatchday)?.clubs;
        if let Some(club) = Continent::opening(self.seed, own).field.entries.iter()
            .find(|entry| entry.association == own && !clubs.contains_key(&entry.club))
        {
            return Err(WorldError::InvalidLeague(format!("club {} plays in Europe and is not in this world", club.club.0)));
        }
        self.enable_rule(RulePayload::Europe { model: europe::MODEL })?;
        self.publish_europe(self.now)?;
        Ok(())
    }

    /// The season that begins in `year` as it began. The seasons before it must be over.
    pub(crate) fn continent(&self, year: i32) -> Result<Arc<Continent>, WorldError> {
        let own = self.association().ok_or(WorldError::NoMatchday)?;
        let nth = usize::try_from(year - europe::OPENING)
            .map_err(|_| WorldError::InvalidLeague(format!("Europe has no season {year}")))?;
        let mut seasons = self.europe.continents.lock().unwrap_or_else(|e| e.into_inner());
        if seasons.is_empty() {
            seasons.push(Arc::new(Continent::opening(self.seed, own)));
        }
        while seasons.len() <= nth {
            let last = seasons.last().expect("it holds the first").clone();
            // As it stood when the next one began, whatever the clock says: in the middle of
            // an advance it still shows the last stop.
            let end = super::london_time(last.year + 1, 7, 1, 0);
            let done = last.edition(&self.played_in_europe(last.year, end), end);
            let played = self.cup_edition(last.year).is_some_and(|edition| {
                edition.events.iter().all(|e| !matches!(e.kind, EventKind::Fixture(_)) || self.results.contains_key(&e.id))
            });
            if !played || !done.is_over() {
                return Err(WorldError::InvalidLeague(format!("Europe's season {} is not over", last.year)));
            }
            seasons.push(Arc::new(last.turn(&done, self.home_season(last.year)?)));
        }
        Ok(seasons[nth].clone())
    }

    /// Our clubs that enter a season's competitions, and which; nobody without the rule.
    pub(super) fn in_europe(&self, year: i32) -> Result<BTreeMap<TeamId, Competition>, WorldError> {
        if self.europe_rule().is_none() {
            return Ok(BTreeMap::new());
        }
        let continent = self.continent(year)?;
        Ok(continent.field.entries.iter().filter(|entry| entry.association == continent.own)
            .map(|entry| (entry.club, entry.stage.competition)).collect())
    }

    /// The season that begins in `year` as it stands at a moment.
    pub(crate) fn europe_at(&self, year: i32, at: SimInstant) -> Result<Edition, WorldError> {
        Ok(self.continent(year)?.edition(&self.played_in_europe(year, at), at))
    }

    /// Our clubs' results in Europe in a season, by `at`.
    fn played_in_europe(&self, year: i32, at: SimInstant) -> BTreeMap<MatchKey, Played> {
        let Some(state) = &self.matchday else { return BTreeMap::new() };
        self.cup_edition(year).map_or(&[][..], |edition| edition.events).iter()
            .filter(|event| event.at <= at)
            .filter_map(|event| {
                let (night, EventKind::Fixture(fixture)) = (Night::of(event.id)?, event.kind) else { return None };
                let score = self.results.get(&event.id)?.score;
                let record = state.played.get(&event.id)?;
                let decided = record.knockout();
                let cards = record.v2.as_ref().map_or(&[][..], |plans| &plans.cards);
                let start = kickoff(event.at);
                let home = |card: &Card| state.team_at(card.person, start) == fixture.home;
                let [ours, theirs]: [Vec<Card>; 2] = [true, false].map(|side| cards.iter().copied().filter(|card| home(card) == side).collect());
                Some((
                    MatchKey {
                        competition: night.competition, round: night.round,
                        home: fixture.home.in_europe(), away: fixture.away.in_europe(),
                    },
                    Played {
                        goals: [score.home, score.away],
                        extra: decided.is_some_and(|d| d.extra_time),
                        shootout: decided.filter(|d| d.shootout.is_some()).map(|d| d.winner),
                        cards: [card_points(&ours), card_points(&theirs)],
                    },
                ))
            })
            .collect()
    }

    /// How our own league and cups ended, for the places in Europe they give.
    fn home_season(&self, year: i32) -> Result<Domestic, WorldError> {
        let table = self.cup_tables(year)?.remove(&(1, 0)).unwrap_or_default();
        let won = |key: &str| self.cup_honours(year as u16).into_iter().find(|h| h.key == key).map(|h| h.winner);
        let national = self.national_cup().and_then(|cup| won(cup.key));
        let (cup, league_cup) = if self.fa_cup_rule().is_some() { (won(cups::FA_CUP), national) } else { (national, None) };
        Ok(Domestic { league: table.into_iter().map(|row| row.team).collect(), cup, league_cup })
    }

    /// The next moments in `(from, to]` at which a match of ours may come to be known.
    pub(super) fn europe_moments(&self, from: SimInstant, to: SimInstant) -> Vec<SimInstant> {
        if self.europe_rule().is_none() {
            return Vec::new();
        }
        moments(self.cup_season()).iter().copied().filter(|&at| from < at && at <= to).collect()
    }

    /// Put in the calendar every match of ours that is known at `at` and not there yet.
    /// Returns whether there was one.
    pub(super) fn publish_europe(&mut self, at: SimInstant) -> Result<bool, WorldError> {
        if self.europe_rule().is_none() {
            return Ok(false);
        }
        let year = self.cup_season();
        let edition = self.europe_at(year, at)?;
        let Some(season) = self.cup_edition(year) else { return Ok(false) };
        let block = season.block();
        let held: BTreeSet<EventId> = season.events.iter().map(|event| event.id).collect();
        let mut new = Vec::new();
        for (night, fixture) in nights(&edition) {
            let id = night.id(block);
            if held.contains(&id) {
                continue;
            }
            let here = |club: TeamId| if edition.entered[&club] == edition.own { club } else { TeamId::guest(club) };
            let clubs = Fixture { home: here(fixture.key.home), away: here(fixture.key.away) };
            let event = ScheduledEvent::at_kickoff(id, fixture.at, clubs);
            if event.at <= self.now && self.matchday.as_ref().is_some_and(|state| state.played.is_empty()) {
                // The night before the career begins, with its real score.
                let played = fixture.result.ok_or(WorldError::InvalidFixture(id))?;
                let laws = self.rules.at(RuleKind::LawsOfGame, Some(super::STUB_COMPETITION), fixture.at, fixture.at)?.id;
                let score = super::Score { home: played.goals[0], away: played.goals[1] };
                self.results.insert(id, FixtureResult { laws, score });
            }
            new.push(event);
        }
        if new.is_empty() {
            return Ok(false);
        }
        self.calendar.extend(&new);
        for event in &new {
            self.clear_the_way(*event, at)?;
        }
        self.calendar.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        self.meet_guests();
        Ok(true)
    }

    /// Make up the squad of every club from abroad in the calendar that has none yet.
    pub(super) fn meet_guests(&mut self) {
        let Some(own) = self.association() else { return };
        let Some(state) = &mut self.matchday else { return };
        // Nobody who has played here leaves the save, so a career on real squads stays one.
        let real = state.players.values().any(|p| p.seeded.as_ref().is_some_and(|s| s.seed.is_real()));
        let pack = league::league_of(&state.clubs).unwrap_or_default();
        let shift = if real { crate::real_squads::guest_shift(pack) } else { 0.0 };
        for event in &self.calendar {
            let (Some(_), EventKind::Fixture(fixture)) = (Night::of(event.id), event.kind) else { continue };
            let year = i32::from(season_of(kickoff(event.at)));
            for team in [fixture.home, fixture.away] {
                if team.is_guest() && !state.guests.has(team, year) {
                    let july = super::london_time(year, 7, 1, 0);
                    Arc::make_mut(&mut state.guests).invite(&self.rng, own, team, year, july, shift);
                }
            }
        }
    }

    /// The first match of each season of every club that enters in July's or August's rounds
    /// (`condition::Loads::early`), or the leagues' first where that is sooner. Its round is
    /// known when the season turns, so the draw that names its rival changes nothing.
    pub(super) fn early_starts(&self) -> BTreeMap<TeamId, Vec<SimInstant>> {
        let mut early: BTreeMap<TeamId, Vec<SimInstant>> = BTreeMap::new();
        let openings: Vec<Option<SimInstant>> = self.calendar.split(|event| event.kind == EventKind::SeasonEnd).map(|season| {
            season.iter().find(|event| matches!(event.kind, EventKind::Fixture(_)) && Night::of(event.id).is_none()).map(|event| kickoff(event.at))
        }).collect();
        let known: Vec<SimInstant> = openings.iter().flatten().copied().collect();
        // The first season's qualifying was over before the career began.
        for (k, year) in (europe::OPENING..).enumerate().take(known.len()).skip(1) {
            let Ok(continent) = self.continent(year) else { break };
            let calendar = europe::calendar::calendar(year);
            for entry in continent.field.entries.iter().filter(|e| e.association == continent.own && e.stage.round.is_qualifying()) {
                let Some(day) = calendar.days(entry.stage.competition, entry.stage.round, 0).first() else { continue };
                let first = calendar::instant(day.and_hms_opt(19, 0, 0).expect("a time"));
                if let Some(start) = early.entry(entry.club).or_insert_with(|| known.clone()).get_mut(k) {
                    *start = first.min(*start);
                }
            }
        }
        early
    }

    /// The days a division's league matches are better kept off: its clubs' cup rounds and,
    /// for the top one, the weeks of Europe.
    pub(super) fn busy_days(&self, year: i32, tier: u8) -> Vec<NaiveDate> {
        let mut days = self.national_cup().map_or(Vec::new(), |cup| cup.days(year, tier));
        if tier == 1 && self.europe_rule().is_some() {
            days.extend(europe_weeks(year));
        }
        days
    }

    /// Move whatever is too close to a new match in Europe, with `NOTICE` days' warning. A
    /// league match goes to another day of its weekend, or if it is really too close to a free
    /// one, and a tie to the days about its own.
    fn clear_the_way(&mut self, night: ScheduledEvent, now: SimInstant) -> Result<(), WorldError> {
        let EventKind::Fixture(clubs) = night.kind else { return Ok(()) };
        let start = kickoff(night.at).to_london();
        let earliest = now.to_london().date() + Duration::days(cups::NOTICE);
        for club in [clubs.home, clubs.away].into_iter().filter(|club| !club.is_guest()) {
            let too_close = |event: &ScheduledEvent| {
                let other = kickoff(event.at).to_london();
                (other - start).num_days().abs() <= 4 && !calendar::rested(other.min(start), other.max(start))
            };
            let close: Vec<EventId> = self.calendar.iter()
                .filter(|event| event.id != night.id && event.at > now && Night::of(event.id).is_none())
                .filter(|event| matches!(event.kind, EventKind::Fixture(f) if f.home == club || f.away == club))
                .filter(|event| too_close(event)).map(|event| event.id).collect();
            for id in close {
                // One of them may have made way for another.
                let Some(event) = self.calendar.iter().copied().find(|e| e.id == id && too_close(e)) else { continue };
                let EventKind::Fixture(fixture) = event.kind else { continue };
                let old = kickoff(event.at).to_london();
                if old.date() < earliest {
                    continue;
                }
                if let Some(at) = self.other_day(event, fixture, earliest, start, now) {
                    let index = self.calendar.iter().position(|e| e.id == event.id).expect("it is there");
                    self.calendar[index] = ScheduledEvent::at_kickoff(event.id, calendar::instant(at), fixture);
                } else if (old - start).num_hours().abs() < calendar::MOVED_REST_HOURS
                    && !self.squeeze(event, now) && (old - start).num_hours().abs() < 24
                {
                    return Err(WorldError::InvalidLeague(format!(
                        "no other day for match {} beside {} on {start}", event.id.0, night.id.0,
                    )));
                }
            }
        }
        Ok(())
    }

    /// The last resort for a match on top of one in Europe: the day nearest its own on which
    /// it asks the fewest league matches to move, with the least rest a moved match may leave.
    /// Both clubs of a tie may be in Europe that month, or a match moved into the last week
    /// may meet a final. Returns whether there was one.
    fn squeeze(&mut self, event: ScheduledEvent, now: SimInstant) -> bool {
        let EventKind::Fixture(fixture) = event.kind else { return false };
        let year = i32::from(season_of(kickoff(event.at)));
        let days = |world: &Self, event: ScheduledEvent, fixture: Fixture| {
            let (old, template, last) = (kickoff(event.at).to_london(), calendar::template(year), world.last_days(year));
            let (reach, before) = match league::division_of(event.id) {
                Some(tier) => (SQUEEZE_DAYS, last.get(&tier).copied()),
                None => (TIE_DAYS, None),
            };
            let earliest = now.to_london().date() + Duration::days(cups::NOTICE);
            let mut choices: Vec<(Vec<EventId>, NaiveDateTime)> = (1..=reach).flat_map(|d| [d, -d])
                .map(|d| evening(old.date() + Duration::days(d)))
                .filter(|at| at.date() >= earliest && before.is_none_or(|last| at.date() < last) && !calendar::excluded(*at, &template))
                .filter_map(|at| Some((world.in_the_way(fixture, event.id, at, now, cups::NOTICE, &last, true)?, at)))
                .collect();
            let tie = league::cup_stage(event.id).is_none() && league::division_of(event.id).is_none();
            choices.sort_by_key(|(moves, at)| (tie && world.fa_weekend(year, at.date()), moves.len()));
            choices
        };
        for (moves, at) in days(self, event, fixture) {
            let kept = self.calendar.clone();
            self.put(event.id, at);
            let made = moves.iter().all(|&id| self.make_way(id, at.date(), now, year) || {
                let other = *self.calendar.iter().find(|e| e.id == id).expect("it is in the way");
                let EventKind::Fixture(clubs) = other.kind else { return false };
                let free = days(self, other, clubs).into_iter().find(|(moves, _)| moves.is_empty());
                free.is_some_and(|(_, at)| { self.put(id, at); true })
            });
            if made {
                return true;
            }
            self.calendar = kept;
        }
        false
    }

    /// Give a match in the calendar another kick-off.
    fn put(&mut self, id: EventId, at: NaiveDateTime) {
        let event = self.calendar.iter_mut().find(|e| e.id == id).expect("it is there");
        let EventKind::Fixture(fixture) = event.kind else { return };
        *event = ScheduledEvent::at_kickoff(id, calendar::instant(at), fixture);
    }

    /// Another kick-off for a match that is too close to one in Europe at `start`; `None` if
    /// it had better stay where it is.
    fn other_day(
        &self, event: ScheduledEvent, fixture: Fixture, earliest: NaiveDate, start: NaiveDateTime, now: SimInstant,
    ) -> Option<NaiveDateTime> {
        let old = kickoff(event.at).to_london();
        let year = i32::from(season_of(kickoff(event.at)));
        let template = calendar::template(year);
        let fits = |at: NaiveDateTime, hours: i64| {
            at.date() >= earliest && !calendar::excluded(at, &template)
                && [fixture.home, fixture.away].iter().all(|&club| self.rested_around(club, at, &|e| e.id == event.id, hours))
        };
        let hours_apart = (old - start).num_hours().abs();
        let Some(tier) = league::division_of(event.id) else {
            // A cup tie or a playoff: as near its own day as both clubs are rested, before
            // what follows from it.
            // The FA Cup's weekends are its own, drawn or not.
            let theirs = |day| league::cup_stage(event.id).is_none() && self.fa_weekend(year, day);
            let near = |hours| (1..=TIE_DAYS).flat_map(|d| [d, -d])
                .map(|d| evening(old.date() + Duration::days(d))).find(|&at| !theirs(at.date()) && fits(at, hours));
            return near(48).or_else(|| if hours_apart < calendar::MOVED_REST_HOURS { near(calendar::MOVED_REST_HOURS) } else { None });
        };
        let last = self.last_days(year).get(&tier).copied()?;
        if old.date() >= last {
            return None;
        }
        DAYS_ABOUT.into_iter().map(|d| about_the_weekend(old.date() + Duration::days(d)))
            .find(|at| at.date() < last && fits(*at, 48))
            .or_else(|| {
                if hours_apart >= calendar::MOVED_REST_HOURS {
                    return None;
                }
                let days = self.busy_days(year, tier);
                self.free_slot(event.id, fixture, start.date(), now, &|day| cups::off(&days, day))
                    .or_else(|| self.free_slot(event.id, fixture, start.date(), now, &|_| true))
            })
    }
}

/// A league match's usual kick-off on a day.
fn about_the_weekend(day: NaiveDate) -> NaiveDateTime {
    use chrono::Datelike;
    let (hour, minute) = match day.weekday() {
        Weekday::Sat => (15, 0),
        Weekday::Sun => (16, 0),
        _ => (19, 45),
    };
    day.and_hms_opt(hour, minute, 0).expect("a time")
}

fn evening(day: NaiveDate) -> NaiveDateTime {
    use chrono::Datelike;
    let (hour, minute) = if matches!(day.weekday(), Weekday::Sat | Weekday::Sun) { (17, 0) } else { (19, 45) };
    day.and_hms_opt(hour, minute, 0).expect("a time")
}

/// The Tuesday of every week with a match in the league phases or after them.
fn europe_weeks(year: i32) -> Vec<NaiveDate> {
    use chrono::Datelike;
    let mut weeks: Vec<NaiveDate> = europe::calendar::calendar(year).all_days().into_iter()
        .filter(|&(_, _, round)| round > Round::PlayOff && round != Round::Final)
        .map(|(day, ..)| day - Duration::days(i64::from(day.weekday().num_days_from_monday())) + Duration::days(1))
        .collect();
    weeks.sort_unstable();
    weeks.dedup();
    weeks
}

/// Our own matches of a season that are drawn, each with its place among the round's.
pub(crate) fn nights(edition: &Edition) -> Vec<(Night, &europe::Fixture)> {
    let mut nth: BTreeMap<(Competition, Round), u8> = BTreeMap::new();
    let mut next = |competition: Competition, round: Round| {
        let count = nth.entry((competition, round)).or_default();
        *count += 1;
        *count - 1
    };
    // Ties are only ever added at the end, whether or not their clubs are known.
    let ties: Vec<u8> = edition.ties.iter().map(|tie| next(tie.stage.competition, tie.stage.round)).collect();
    edition.fixtures.iter()
        .map(|fixture| {
            let (competition, round) = (fixture.key.competition, fixture.key.round);
            let index = match fixture.tie {
                Some(tie) => 2 * ties[tie] + fixture.number - 1,
                None => next(competition, round),
            };
            (Night { competition, round, index }, fixture)
        })
        .filter(|(_, fixture)| edition.ours(fixture))
        // The summer of 2026 is history: the careers begin after it.
        .filter(|(night, _)| edition.year != europe::OPENING || !night.round.is_qualifying())
        .collect()
}

/// A side's disciplinary points in a match: three for a red card, one for a yellow, and three
/// for a man with two of them.
fn card_points(cards: &[Card]) -> u8 {
    let mut points: BTreeMap<crate::PersonId, u8> = BTreeMap::new();
    for card in cards {
        let his = points.entry(card.person).or_default();
        *his = match card.kind {
            CardKind::Yellow => *his + 1,
            CardKind::SecondYellow => 3,
            CardKind::Denial | CardKind::Red => *his + 3,
        };
    }
    points.values().fold(0, |sum, &his| sum.saturating_add(his))
}

#[cfg(test)]
mod tests;
