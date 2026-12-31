//! The domestic cups (M8, `planning/m8-cups-plan.md`): each country's table of rounds
//! (`crate::cups`) played out in its world. The FA Cup has its own code (`world/cup.rs`).
//!
//! Nothing about a cup is saved but its ties in the calendar. Who is in a round is worked
//! out from last season's tables and the results so far, so a draw is a pure function of
//! the seed and the results, and the advance stops after each one like the FA Cup's.
//!
//! A round is drawn at least five days before it is played: a day's training looks four
//! days ahead at most (`training::plan`), so a late draw changes no day already gone.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{Datelike, Duration, NaiveDate, NaiveDateTime, Weekday};
use serde::Serialize;

mod money;

use super::{EventId, EventKind, Fixture, SEASON_EVENT_SPACING, ScheduledEvent, Score, World, WorldError, kickoff};
use crate::cups::{self, Cup, Drawn, Home, Pairing, Place, Round, Take};
use crate::rules::RulePayload;
use crate::{SimInstant, TeamId, calendar, league};

/// The cups' random stream, and its draws: who fills a round, the balls, and the coin for
/// the home side.
const SUB_CUPS: u16 = 0x0821;
const FILL: u16 = 0;
const BALLS: u16 = 1;
const COIN: u16 = 2;
/// The least notice of a tie, and of a league match that moves for one, in days.
pub(super) const NOTICE: i64 = 5;
/// How many days past its usual ones a tie may be put back in a crowded month.
const LATE: i64 = 12;

/// A season's fixtures.
#[derive(Clone, Copy)]
pub(super) struct Edition<'a> {
    year: i32,
    pub(super) events: &'a [ScheduledEvent],
}

impl Edition<'_> {
    /// The first id of the season's block.
    pub(super) fn block(&self) -> u64 {
        if self.year == cups::OPENING { 0 } else { self.year as u64 * SEASON_EVENT_SPACING }
    }

    /// The ties of a round drawn so far.
    pub(super) fn ties(&self, round: u8) -> impl Iterator<Item = (Place, &ScheduledEvent, Fixture)> {
        self.events.iter().filter_map(move |event| {
            let place = Place::of(event.id).filter(|place| place.round == round)?;
            let EventKind::Fixture(fixture) = event.kind else { return None };
            Some((place, event, fixture))
        })
    }
}

/// A club in the season's order: its division (the pool below the last) and its rank there.
type Rank = (u8, usize);

/// Who is in a round, and each one's number in a bracket (0 in a cup without one).
type Field = BTreeMap<TeamId, u8>;

/// A club still in, or out.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CupClub {
    pub team: TeamId,
    pub club: String,
    /// The division it plays in this season; one more than the last for the pool.
    pub division: u8,
}

/// A tie of one leg or two, from its first leg's home side.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CupTieView {
    pub home: CupClub,
    pub away: CupClub,
    /// Each leg's fixture, kick-off and score as home and away on the night.
    pub legs: Vec<(EventId, SimInstant, Option<Score>)>,
    pub neutral: bool,
    pub winner: Option<TeamId>,
    pub extra_time: bool,
    /// The kicks scored by the winner and by the loser.
    pub shootout: Option<[u8; 2]>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CupRoundView {
    pub name: String,
    /// The day it starts, by the rules until it is drawn.
    #[serde(with = "crate::finance::date")]
    pub from: NaiveDate,
    pub drawn: bool,
    pub ties: Vec<CupTieView>,
    /// Clubs that go through to the next round without a tie here.
    pub through: Vec<CupClub>,
}

/// One cup's season (`sim-cli cup`).
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CupView {
    pub key: &'static str,
    pub name: &'static str,
    pub season: u16,
    pub rounds: Vec<CupRoundView>,
    pub honour: Option<CupHonour>,
}

/// Who won a cup and whom they beat in the final.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CupHonour {
    pub key: &'static str,
    pub name: &'static str,
    pub winner: TeamId,
    pub finalist: TeamId,
}

impl World {
    /// The rule: when it took effect, and its model.
    pub fn cups_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Cups { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// The cup this world plays under the rule.
    pub(crate) fn national_cup(&self) -> Option<&'static Cup> {
        self.cups_rule()?;
        cups::of(league::league_of(&self.matchday.as_ref()?.clubs).ok()?)
    }

    /// Give a new v2 country career its domestic cup, before its first match.
    pub fn enable_cups(&mut self) -> Result<(), WorldError> {
        if self.cups_rule().is_some() {
            return Ok(());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let pack = league::league_of(&state.clubs)?;
        let v2 = state.engines.get(&super::season_of(self.now)).copied().unwrap_or_default()
            == crate::v2::career::MatchEngine::V2;
        if cups::of(pack).is_none() || !v2 {
            return Err(WorldError::InvalidLeague("the cups need a country's world on the v2 engine".into()));
        }
        self.enable_rule(RulePayload::Cups { model: cups::MODEL })?;
        self.publish_cups(self.now, 0)?;
        Ok(())
    }

    /// Where a fixture sits in this world's cup, and its round there.
    pub(crate) fn cup_round(&self, id: EventId) -> Option<(Place, &'static Round)> {
        let place = Place::of(id)?;
        Some((place, self.national_cup()?.round(place)?))
    }

    /// What each club's fixtures are, for the cards (`discipline::apart`).
    pub(super) fn competitions(&self, cup: &Cup) -> crate::condition::apart::Competitions {
        use crate::discipline::apart::Scope;
        let mut games: BTreeMap<TeamId, BTreeMap<SimInstant, (Scope, u8)>> = BTreeMap::new();
        for event in &self.calendar {
            let EventKind::Fixture(f) = event.kind else { continue };
            let what = if let Some((round, _)) = league::cup_stage(event.id) {
                (Scope::FaCup, round)
            } else if let Some(place) = Place::of(event.id) {
                (Scope::National, place.round)
            } else if let Some(night) = crate::europe::Night::of(event.id) {
                (Scope::Europe, night.round as u8)
            } else {
                (Scope::League, 0)
            };
            for club in [f.home, f.away] {
                games.entry(club).or_default().insert(kickoff(event.at), what);
            }
        }
        crate::condition::apart::Competitions { national: cup.cards, games }
    }

    pub(super) fn cup_edition(&self, year: i32) -> Option<Edition<'_>> {
        let nth = usize::try_from(year - cups::OPENING).ok()?;
        let events = self.calendar.split(|event| event.kind == EventKind::SeasonEnd).nth(nth)?;
        (!events.is_empty()).then_some(Edition { year, events })
    }

    /// The season being played: the last one published.
    pub(super) fn cup_season(&self) -> i32 {
        let seasons = self.calendar.iter().filter(|event| event.kind == EventKind::SeasonEnd).count() as i32;
        cups::OPENING + seasons - 1
    }

    /// Draw and publish every round that is due at `at`, the kick-off group just played or
    /// the day the season turns, with `notice` days before its ties. Returns whether any was.
    pub(crate) fn publish_cups(&mut self, at: SimInstant, notice: i64) -> Result<bool, WorldError> {
        let Some(cup) = self.national_cup() else { return Ok(false) };
        let year = self.cup_season();
        let first = if year == cups::OPENING { cup.opening.round } else { 0 };
        let Some(edition) = self.cup_edition(year) else { return Ok(false) };
        let Some(round) = (first..=cup.last()).find(|&round| edition.ties(round).next().is_none()) else {
            return Ok(false);
        };
        let rule = &cup.rounds[usize::from(round)];
        let due = if round > first {
            edition.ties(round - 1).all(|(place, event, _)| {
                self.results.contains_key(&event.id) || usize::from(place.leg) + 1 < cup.rounds[usize::from(round) - 1].legs.len()
            })
        } else if year == cups::OPENING && !cup.opening.ties.is_empty() {
            true
        } else {
            match rule.drawn {
                Drawn::Turn | Drawn::Settled => true,
                Drawn::From(month, day) => {
                    at.to_london().date() >= NaiveDate::from_ymd_opt(year + i32::from(month < 7), month, day).expect("a date")
                }
            }
        };
        if !due {
            return Ok(false);
        }
        let ties = self.draw_round(cup, year, round)?;
        let block = edition.block();
        for (tie, fixture, fixed) in ties {
            for leg in 0..rule.legs.len() as u8 {
                let place = Place { round, tie, leg };
                let fixture = if leg == 0 { fixture } else { Fixture { home: fixture.away, away: fixture.home } };
                self.place_tie(cup, place, place.id(block), fixture, year, fixed, at, notice)?;
            }
        }
        self.calendar.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        Ok(true)
    }

    /// The ties of a round: each one's number, its first leg's clubs, and its kick-off where
    /// the real one is known.
    fn draw_round(&self, cup: &Cup, year: i32, round: u8) -> Result<Vec<(u8, Fixture, Option<NaiveDateTime>)>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let rule = &cup.rounds[usize::from(round)];
        let ranks = self.cup_ranks(cup, year)?;
        if year == cups::OPENING && round == cup.opening.round && !cup.opening.ties.is_empty() {
            // Clubs this world does not have are stood in for by others from the pool.
            let named = |team: &TeamId| cup.opening.ties.iter().any(|t| [t.1, t.2].contains(&team.0))
                || cup.opening.through.iter().any(|t| t.1 == team.0);
            let mut spare: Vec<TeamId> = ranks.keys().copied().filter(|team| !named(team)).collect();
            spare.sort_unstable_by_key(|team| (std::cmp::Reverse(ranks[team].0), *team));
            let lowest = spare.first().map_or(0, |team| ranks[team].0);
            spare.retain(|team| ranks[team].0 == lowest);
            let stream = self.rng.stream(SUB_CUPS, year as u64, u64::from(round), FILL);
            shuffle(&mut spare, |k, n| stream.below(k, n));
            let mut spare = spare.into_iter();
            let mut club = |id: u64| {
                let team = TeamId(id);
                if state.clubs.contains_key(&team) { Some(team) } else { spare.next() }
            };
            return cup.opening.ties.iter().map(|&(tie, home, away, at)| {
                let (Some(home), Some(away)) = (club(home), club(away)) else {
                    return Err(WorldError::InvalidLeague(format!("{} has a club this world lacks", cup.name)));
                };
                let at = at.map(|(month, day, hour, minute)| {
                    NaiveDate::from_ymd_opt(year, month, day).and_then(|d| d.and_hms_opt(hour, minute, 0)).expect("a time")
                });
                Ok((tie, Fixture { home, away }, at))
            }).collect();
        }
        let field = self.cup_field(cup, year, round, &ranks)?;
        let balls = self.rng.stream(SUB_CUPS, year as u64, u64::from(round) + 1, BALLS);
        let coin = self.rng.stream(SUB_CUPS, year as u64, u64::from(round) + 1, COIN);
        let pairs = pair(rule, &field, &ranks, |k, n| balls.below(k, n), |k| coin.unit(k) < 0.5)
            .map_err(|error| WorldError::InvalidLeague(format!("{} {year}: {error}", rule.title)))?;
        Ok((0_u8..).zip(pairs).map(|(tie, (home, away))| (tie, Fixture { home, away }, None)).collect())
    }

    /// The clubs' divisions in the season that starts in `year`, and their order there by the
    /// season before (`Take`).
    fn cup_ranks(&self, cup: &Cup, year: i32) -> Result<BTreeMap<TeamId, Rank>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let tiers = self.cup_tiers(year);
        let pool = tiers.values().max().copied().unwrap_or(1) + 1;
        let second = league::first_teams(&state.clubs);
        // The key a club is sorted by in its division: last season's division, place and
        // record, and its id.
        type Key = (u8, usize, i32, i32, TeamId);
        let mut before: BTreeMap<TeamId, Key> = BTreeMap::new();
        let mut holder = None;
        if year == cups::OPENING {
            for (place, &id) in cup.opening.order.iter().enumerate() {
                before.insert(TeamId(id), (0, place, 0, 0, TeamId(id)));
            }
        } else {
            for ((tier, _), table) in self.cup_tables(year - 1)? {
                for (place, row) in table.iter().enumerate() {
                    let goals = i32::from(row.goals_for as i16) - i32::from(row.goals_against as i16);
                    before.insert(row.team, (tier, place, -i32::from(row.points), -goals, row.team));
                }
            }
            holder = self.cup_final_of(cup, year - 1).map(|(winner, _)| winner).filter(|_| cup.holder_first);
        }
        let abroad = if cup.europe_first && year > cups::OPENING { self.in_europe(year)? } else { BTreeMap::new() };
        let mut clubs: Vec<(u8, Key)> = state.clubs.keys()
            .filter(|team| !second.contains_key(team))
            .map(|&team| {
                let tier = tiers.get(&team).copied().unwrap_or(pool);
                let key = before.get(&team).copied().unwrap_or((u8::MAX, 0, 0, 0, team));
                (tier, match abroad.get(&team) {
                    _ if holder == Some(team) && tier == 1 => (0, 0, 0, 0, team),
                    // By competition, then as they finished.
                    Some(&competition) if tier == 1 => (0, 1 + competition as usize, i32::from(key.0), key.1 as i32, team),
                    _ => key,
                })
            })
            .collect();
        clubs.sort_unstable();
        let mut ranks = BTreeMap::new();
        let mut next: BTreeMap<u8, usize> = BTreeMap::new();
        for (tier, key) in clubs {
            let place = next.entry(tier).or_default();
            ranks.insert(key.4, (tier, *place));
            *place += 1;
        }
        Ok(ranks)
    }

    /// The division each club plays in in a season; the pool's clubs are not there.
    pub(super) fn cup_tiers(&self, year: i32) -> BTreeMap<TeamId, u8> {
        let mut tiers = BTreeMap::new();
        for event in self.cup_edition(year).map_or(&[][..], |edition| edition.events) {
            if let (EventKind::Fixture(f), Some(tier)) = (event.kind, league::division_of(event.id)) {
                tiers.insert(f.home, tier);
                tiers.insert(f.away, tier);
            }
        }
        tiers
    }

    /// The final tables of a season gone, by division and group.
    pub(super) fn cup_tables(&self, year: i32) -> Result<BTreeMap<(u8, u8), Vec<crate::Standing>>, WorldError> {
        let mut games: BTreeMap<(u8, u8), (BTreeSet<TeamId>, Vec<(Fixture, Score)>)> = BTreeMap::new();
        for event in self.cup_edition(year).map_or(&[][..], |edition| edition.events) {
            if let (EventKind::Fixture(f), Some(section)) = (event.kind, league::section_of(event.id)) {
                let (clubs, played) = games.entry(section).or_default();
                clubs.extend([f.home, f.away]);
                played.extend(self.results.get(&event.id).map(|result| (f, result.score)));
            }
        }
        games.into_iter()
            .map(|(section, (clubs, played))| Ok((section, self.settle_table(clubs, played, year as u16, self.now)?)))
            .collect()
    }

    /// The clubs that come in at each round of a season.
    fn cup_entries(&self, cup: &Cup, year: i32, ranks: &BTreeMap<TeamId, Rank>) -> Result<Vec<Vec<TeamId>>, WorldError> {
        let opening = year == cups::OPENING;
        let listed = |round: usize| cup.opening.enter.iter()
            .find(|(r, _)| opening && usize::from(*r) == round).map(|(_, clubs)| *clubs);
        let mut order: Vec<TeamId> = ranks.keys().copied().collect();
        order.sort_unstable_by_key(|team| ranks[team]);
        // Spain's four: the champion, the runner-up and the finalists, or the next in the
        // table for a club that is two of them.
        let four = || -> Result<Vec<TeamId>, WorldError> {
            let table = self.cup_tables(year - 1)?.remove(&(1, 0)).unwrap_or_default();
            let finalists = self.cup_final_of(cup, year - 1).map_or(Vec::new(), |(a, b)| vec![a, b]);
            let mut four: Vec<TeamId> = Vec::new();
            for team in table.iter().take(2).map(|row| row.team).chain(finalists).chain(table.iter().skip(2).map(|row| row.team)) {
                if !four.contains(&team) && four.len() < 4 {
                    four.push(team);
                }
            }
            Ok(four)
        };
        let mut entries = vec![Vec::new(); cup.rounds.len()];
        let mut taken: BTreeSet<TeamId> = BTreeSet::new();
        for (round, rule) in cup.rounds.iter().enumerate() {
            if let Some(clubs) = listed(round) {
                entries[round] = clubs.iter().map(|&id| TeamId(id)).collect();
            } else if rule.enter.iter().any(|take| matches!(take, Take::Supercopa)) {
                entries[round] = four()?;
            }
            taken.extend(&entries[round]);
        }
        for (round, rule) in cup.rounds.iter().enumerate() {
            if listed(round).is_some() {
                continue;
            }
            for take in rule.enter {
                let (tier, places): (u8, &[std::ops::Range<usize>]) = match take {
                    Take::Places(tier, places) => (*tier, places),
                    Take::NotSupercopa => (1, &[0..usize::MAX]),
                    _ => continue,
                };
                let new: Vec<TeamId> = order.iter().copied()
                    .filter(|team| ranks[team].0 == tier && places.iter().any(|p| p.contains(&ranks[team].1)))
                    .filter(|team| !taken.contains(team)).collect();
                taken.extend(&new);
                entries[round].extend(new);
            }
        }
        for (round, rule) in cup.rounds.iter().enumerate() {
            if listed(round).is_some() {
                continue;
            }
            for take in rule.enter {
                let mut new: Vec<TeamId> = match take {
                    Take::From(tier) | Take::Fill(tier, _) | Take::Next(tier, _) => {
                        order.iter().copied().filter(|team| ranks[team].0 >= *tier && !taken.contains(team)).collect()
                    }
                    _ => continue,
                };
                if let Take::Fill(_, all) = take {
                    let stream = self.rng.stream(SUB_CUPS, year as u64, round as u64, FILL);
                    new.sort_unstable();
                    shuffle(&mut new, |k, n| stream.below(k, n));
                    new.truncate(all.saturating_sub(entries[round].len()));
                }
                if let Take::Next(_, all) = take {
                    new.truncate(all.saturating_sub(entries[round].len()));
                }
                taken.extend(&new);
                entries[round].extend(new);
            }
        }
        Ok(entries)
    }

    /// Who is in a round's draw: those left from the round before and those who come in.
    fn cup_field(&self, cup: &Cup, year: i32, round: u8, ranks: &BTreeMap<TeamId, Rank>) -> Result<Field, WorldError> {
        let entries = self.cup_entries(cup, year, ranks)?;
        let edition = self.cup_edition(year).ok_or(WorldError::MissingSeasonEnd)?;
        let first = if year == cups::OPENING { cup.opening.round } else { 0 };
        let mut field = Field::new();
        for at in first..=round {
            if at > first {
                field = self.left_after(cup, edition, at - 1, &field);
                if at - 1 == first && year == cups::OPENING {
                    field.extend(cup.opening.through.iter().map(|&(number, id)| (TeamId(id), number)));
                }
            }
            let numbers = matches!(cup.rounds[usize::from(at)].pairing, Pairing::Bracket(..));
            // The real opening ties already hold those who came in there.
            if year == cups::OPENING && at == first && !cup.opening.ties.is_empty() {
                continue;
            }
            for &team in &entries[usize::from(at)] {
                let number = if numbers { field.len() as u8 + 1 } else { 0 };
                field.insert(team, number);
            }
        }
        Ok(field)
    }

    /// Those of a round's `field` who are left after it: the winners, with the bracket's
    /// number of their tie, and the clubs that had no tie.
    fn left_after(&self, cup: &Cup, edition: Edition, round: u8, field: &Field) -> Field {
        let rule = &cup.rounds[usize::from(round)];
        let mut left = field.clone();
        for (place, event, fixture) in edition.ties(round) {
            if usize::from(place.leg) + 1 < rule.legs.len() {
                continue;
            }
            left.remove(&fixture.home);
            left.remove(&fixture.away);
            if let Some(winner) = self.tie_winner(&(event.id, fixture)) {
                left.insert(winner, match rule.pairing {
                    Pairing::Bracket(from, _) => from + place.tie,
                    _ => 0,
                });
            }
        }
        left
    }

    /// Put a tie in the calendar at the kick-off that disturbs least: the first of its
    /// round's days on which both clubs are rested, then those for which the fewest league
    /// matches must move, then the days after. A league match too close to it moves as for
    /// the FA Cup.
    #[expect(clippy::too_many_arguments, reason = "one tie's whole description")]
    fn place_tie(
        &mut self, cup: &Cup, place: Place, id: EventId, fixture: Fixture, year: i32, fixed: Option<NaiveDateTime>,
        now: SimInstant, notice: i64,
    ) -> Result<(), WorldError> {
        let rule = &cup.rounds[usize::from(place.round)];
        let template = calendar::template(year);
        let earliest = now.to_london().date() + Duration::days(notice);
        let usual = match fixed {
            Some(at) => vec![at],
            None => cups::kick_offs(rule, usize::from(place.leg), usize::from(place.tie), year),
        };
        let after = usual.iter().map(|at| at.date()).max().expect("a round has kick-offs").max(earliest);
        let late = (1..=LATE).map(|days| after + Duration::days(days)).map(|day| {
            let (hour, minute) = if matches!(day.weekday(), Weekday::Sat | Weekday::Sun) { (17, 0) } else { (19, 45) };
            day.and_hms_opt(hour, minute, 0).expect("a time")
        });
        let open = |at: &NaiveDateTime| at.date() >= earliest && !calendar::excluded(*at, &template);
        let last = self.last_days(year);
        let weigh = |at: NaiveDateTime, tight| Some((self.in_the_way(fixture, id, at, now, notice, &last, tight)?, at));
        let by_moves = |mut days: Vec<(Vec<EventId>, NaiveDateTime)>| {
            days.sort_by_key(|(moves, _)| moves.len());
            days
        };
        let usual: Vec<_> = usual.into_iter().filter(|at| fixed.is_some() || open(at)).collect();
        let late: Vec<_> = late.filter(open).collect();
        let mut choices = by_moves(usual.iter().filter_map(|&at| weigh(at, false)).collect());
        // The FA Cup's weekends are known before its draws: a tie that finds no evening of its
        // own takes one of them last.
        let (fa, late): (Vec<_>, Vec<_>) =
            late.into_iter().partition(|at| self.europe_rule().is_some() && self.fa_weekend(year, at.date()));
        choices.extend(by_moves(late.iter().filter_map(|&at| weigh(at, false)).collect()));
        if self.europe_rule().is_some() {
            // In a week with Europe in it a cup's evening may leave less than two days.
            choices.extend(by_moves(usual.iter().chain(&late).filter_map(|&at| weigh(at, true)).collect()));
            choices.extend(by_moves(fa.iter().filter_map(|&at| weigh(at, true)).collect()));
        }
        for (moves, at) in choices {
            let kept = self.calendar.clone();
            self.calendar.push(ScheduledEvent::at_kickoff(id, calendar::instant(at), fixture));
            if moves.iter().all(|&event| self.make_way(event, at.date(), now, year)) {
                return Ok(());
            }
            self.calendar = kept;
        }
        Err(WorldError::InvalidLeague(format!("no free date for {} between {} and {}", rule.title, fixture.home.0, fixture.away.0)))
    }

    /// Each division's last day in a season.
    pub(super) fn last_days(&self, year: i32) -> BTreeMap<u8, NaiveDate> {
        let mut last = BTreeMap::new();
        for event in self.cup_edition(year).map_or(&[][..], |edition| edition.events) {
            if let (EventKind::Fixture(_), Some(tier)) = (event.kind, league::division_of(event.id)) {
                let day = kickoff(event.at).to_london().date();
                last.entry(tier).and_modify(|held: &mut NaiveDate| *held = day.max(*held)).or_insert(day);
            }
        }
        last
    }

    /// The league matches that would have to move for these clubs to play a tie `at` this
    /// time; `None` if something that cannot move is too close, which `tight` puts at
    /// `MOVED_REST_HOURS`.
    #[expect(clippy::too_many_arguments, reason = "one tie's whole description")]
    pub(super) fn in_the_way(
        &self, clubs: Fixture, tie: EventId, at: NaiveDateTime, now: SimInstant, notice: i64, last: &BTreeMap<u8, NaiveDate>,
        tight: bool,
    ) -> Option<Vec<EventId>> {
        let mut moves = Vec::new();
        for event in &self.calendar {
            let EventKind::Fixture(f) = event.kind else { continue };
            if event.id == tie || ![f.home, f.away].iter().any(|club| [clubs.home, clubs.away].contains(club)) {
                continue;
            }
            let other = kickoff(event.at).to_london();
            if (other - at).num_days().abs() > 4 || calendar::rested(other.min(at), other.max(at))
                || (tight && (other - at).num_hours().abs() >= calendar::MOVED_REST_HOURS)
            {
                continue;
            }
            let day = other.date();
            let movable = event.at > now
                && day >= now.to_london().date() + Duration::days(notice.max(1))
                && league::division_of(event.id).is_some_and(|tier| last.get(&tier).is_some_and(|&last| day < last));
            if !movable {
                return None;
            }
            moves.push(event.id);
        }
        Some(moves)
    }

    /// Move a league match out of the way of a tie on `day`: first to a day off the cup's
    /// own, then to any that suits. Returns whether there was one.
    pub(super) fn make_way(&mut self, id: EventId, day: NaiveDate, now: SimInstant, year: i32) -> bool {
        let Some(index) = self.calendar.iter().position(|event| event.id == id) else { return false };
        let EventKind::Fixture(fixture) = self.calendar[index].kind else { return false };
        let tier = league::division_of(id).unwrap_or(1);
        let days = self.busy_days(year, tier);
        let slot = self.free_slot(id, fixture, day, now, &|d| off(&days, d))
            .or_else(|| self.free_slot(id, fixture, day, now, &|_| true));
        let Some(slot) = slot else { return false };
        self.calendar[index] = ScheduledEvent::at_kickoff(id, calendar::instant(slot), fixture);
        true
    }

    /// A kick-off for an end-of-season tie that leaves both clubs rested either side of a
    /// cup final: the first day from its own on. Careers without the cups keep the day.
    pub(super) fn clear_of_cups(&self, start: SimInstant, fixture: Fixture) -> SimInstant {
        if self.cups_rule().is_none() {
            return start;
        }
        let at = start.to_london();
        (0..7).map(|days| at + Duration::days(days))
            .find(|&at| [fixture.home, fixture.away].iter().all(|&club| self.rested_around(club, at, &|_| false, 48)))
            .map_or(start, calendar::instant)
    }

    /// The winner and the beaten finalist of the national cup in a season.
    fn cup_final_of(&self, cup: &Cup, year: i32) -> Option<(TeamId, TeamId)> {
        let edition = self.cup_edition(year)?;
        let (_, event, fixture) = edition.ties(cup.last()).next()?;
        self.beaten(event.id, fixture)
    }

    fn beaten(&self, id: EventId, fixture: Fixture) -> Option<(TeamId, TeamId)> {
        let winner = self.tie_winner(&(id, fixture))?;
        Some((winner, if winner == fixture.home { fixture.away } else { fixture.home }))
    }

    /// Who won each cup of the season that started in `season` and whom they beat, the FA
    /// Cup first in England; a cup still being played is left out. European places are
    /// given by this.
    pub fn cup_honours(&self, season: u16) -> Vec<CupHonour> {
        let year = i32::from(season);
        let fa = self.cup_edition(year).and_then(|edition| edition.events.iter().find_map(|event| match event.kind {
            EventKind::Fixture(f) if league::cup_stage(event.id).is_some_and(|(round, _)| round == 5) => self.beaten(event.id, f),
            _ => None,
        }));
        let national = self.national_cup().and_then(|cup| Some((cup, self.cup_final_of(cup, year)?)));
        fa.map(|(winner, finalist)| CupHonour { key: FA_CUP, name: "FA Cup", winner, finalist }).into_iter()
            .chain(national.map(|(cup, (winner, finalist))| CupHonour { key: cup.key, name: cup.name, winner, finalist }))
            .collect()
    }

    /// Every cup of a season as far as it has been drawn (`sim-cli cup`): the national cup,
    /// and the FA Cup in England. `None` is the season being played.
    pub fn cup_views(&self, season: Option<u16>) -> Result<Vec<CupView>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let year = season.map_or(self.cup_season(), i32::from);
        let edition = self.cup_edition(year).ok_or_else(|| WorldError::InvalidLeague(format!("no season {year}")))?;
        let tiers = self.cup_tiers(year);
        let pool = tiers.values().max().copied().unwrap_or(1) + 1;
        let club = |team: TeamId| CupClub {
            team,
            club: state.clubs.get(&team).map_or_else(String::new, |club| club.name.clone()),
            division: tiers.get(&team).copied().unwrap_or(pool),
        };
        let leg = |event: &ScheduledEvent| (event.id, kickoff(event.at), self.results.get(&event.id).map(|r| r.score));
        let tie = |legs: &[(&ScheduledEvent, Fixture)], neutral: bool| {
            let (last, fixture) = legs[legs.len() - 1];
            let decided = state.played.get(&last.id).and_then(|played| played.knockout());
            CupTieView {
                home: club(legs[0].1.home),
                away: club(legs[0].1.away),
                legs: legs.iter().map(|(event, _)| leg(event)).collect(),
                neutral,
                winner: self.tie_winner(&(last.id, fixture)),
                extra_time: decided.is_some_and(|d| d.extra_time),
                shootout: decided.and_then(|d| d.shootout).map(|kicks| [kicks[0].max(kicks[1]), kicks[0].min(kicks[1])]),
            }
        };
        let mut views = Vec::new();
        let honours = self.cup_honours(year as u16);
        let honour = |key: &str| honours.iter().find(|h| h.key == key).cloned();
        if self.fa_cup_rule().is_some() {
            let dates = super::cup::cup_dates(year);
            let rounds = (0..6_u8).map(|round| {
                let ties: Vec<_> = edition.events.iter().filter_map(|event| match event.kind {
                    EventKind::Fixture(f) if league::cup_stage(event.id).is_some_and(|(r, _)| r == round) => Some(tie(&[(event, f)], round >= 4)),
                    _ => None,
                }).collect();
                CupRoundView {
                    name: ["Round three", "Round four", "Round five", "Quarter-finals", "Semi-finals", "Final"][usize::from(round)].into(),
                    from: dates[usize::from(round)], drawn: !ties.is_empty(), ties, through: Vec::new(),
                }
            }).collect();
            views.push(CupView { key: FA_CUP, name: "FA Cup", season: year as u16, rounds, honour: honour(FA_CUP) });
        }
        if let Some(cup) = self.national_cup() {
            let ranks = self.cup_ranks(cup, year)?;
            let first = if year == cups::OPENING { cup.opening.round } else { 0 };
            let mut rounds = Vec::new();
            for (round, rule) in (0_u8..).zip(cup.rounds).skip(usize::from(first)) {
                let mut legs: BTreeMap<u8, Vec<(&ScheduledEvent, Fixture)>> = BTreeMap::new();
                for (place, event, fixture) in edition.ties(round) {
                    legs.entry(place.tie).or_default().push((event, fixture));
                }
                for tie in legs.values_mut() {
                    tie.sort_by_key(|(event, _)| event.id);
                }
                let drawn = !legs.is_empty();
                let in_ties: BTreeSet<TeamId> = legs.values().flatten().flat_map(|(_, f)| [f.home, f.away]).collect();
                let mut through: Vec<TeamId> = if !drawn {
                    Vec::new()
                } else if year == cups::OPENING && round == first && !cup.opening.ties.is_empty() {
                    cup.opening.through.iter().map(|&(_, id)| TeamId(id)).collect()
                } else {
                    self.cup_field(cup, year, round, &ranks)?.into_keys().filter(|team| !in_ties.contains(team)).collect()
                };
                through.sort_by_key(|team| ranks.get(team).copied());
                rounds.push(CupRoundView {
                    name: rule.name.into(),
                    from: rule.legs[0].date(year),
                    drawn,
                    ties: legs.values().map(|legs| tie(legs, rule.neutral)).collect(),
                    through: through.into_iter().map(club).collect(),
                });
            }
            views.push(CupView { key: cup.key, name: cup.name, season: year as u16, rounds, honour: honour(cup.key) });
        }
        Ok(views)
    }
}

/// The FA Cup's name on the command line.
pub(crate) const FA_CUP: &str = "fa-cup";

/// Whether a day is off the rounds that start on `days`: a round takes three days, and
/// neither the day before nor the day after is any use for another match.
pub(super) fn off(days: &[NaiveDate], day: NaiveDate) -> bool {
    days.iter().all(|&first| !(-1..=3).contains(&(day - first).num_days()))
}

/// The ties of a round: the home side first, in the first leg.
fn pair(
    rule: &Round,
    field: &Field,
    ranks: &BTreeMap<TeamId, Rank>,
    below: impl Fn(u32, usize) -> usize,
    heads: impl Fn(u32) -> bool,
) -> Result<Vec<(TeamId, TeamId)>, String> {
    let ties = field.len().checked_sub(rule.left).filter(|&ties| ties > 0 && 2 * ties <= field.len())
        .ok_or_else(|| format!("{} clubs cannot leave {}", field.len(), rule.left))?;
    let tier = |team: TeamId| ranks.get(&team).map_or(u8::MAX, |rank| rank.0);
    let mut balls: Vec<TeamId> = field.keys().copied().collect();
    let everyone = |what: &str| if 2 * ties == field.len() { Ok(()) } else { Err(format!("{what} need an even field, not {}", field.len())) };
    let mut pairs: Vec<(TeamId, TeamId)> = match rule.pairing {
        Pairing::Open => {
            shuffle(&mut balls, below);
            balls.chunks_exact(2).take(ties).map(|two| (two[0], two[1])).collect()
        }
        Pairing::Halves => {
            everyone("halves")?;
            balls.sort_unstable_by_key(|team| ranks.get(team).copied());
            let mut lesser = balls.split_off(ties);
            shuffle(&mut lesser, below);
            balls.into_iter().zip(lesser).collect()
        }
        Pairing::Amateurs => {
            everyone("pots")?;
            shuffle(&mut balls, below);
            let (amateurs, others): (Vec<_>, Vec<_>) = balls.into_iter().partition(|&team| tier(team) >= 3);
            let meet = amateurs.len().min(others.len());
            let left = if amateurs.len() > meet { &amateurs[meet..] } else { &others[meet..] };
            amateurs.iter().copied().zip(others.iter().copied())
                .chain(left.chunks_exact(2).map(|two| (two[0], two[1])))
                .collect()
        }
        Pairing::Extremes => {
            shuffle(&mut balls, below);
            balls.sort_by_key(|&team| tier(team));
            (0..ties).map(|k| (balls[k], balls[balls.len() - 1 - k])).collect()
        }
        Pairing::Bracket(from, to) => {
            let at = |number: u8| field.iter().find(|(_, held)| **held == number).map(|(&team, _)| team)
                .ok_or_else(|| format!("nobody has place {number}"));
            (from..=to).map(|k| Ok((at(k)?, at(2 * to + 1 - k)?))).collect::<Result<_, String>>()?
        }
    };
    if pairs.len() != ties {
        return Err(format!("{} ties, not {ties}", pairs.len()));
    }
    // An open draw's first ball is already a coin.
    let tossed = !matches!(rule.pairing, Pairing::Open);
    for (k, pair) in pairs.iter_mut().enumerate() {
        let (a, b) = *pair;
        let toss = if tossed && heads(k as u32) { (b, a) } else { (a, b) };
        let (first, second) = toss;
        *pair = match rule.home {
            Home::First => toss,
            Home::Lower(gap) if tier(second) >= tier(first).saturating_add(gap) => (second, first),
            Home::Lower(_) => toss,
            Home::LowerHalf => (b, a),
            Home::Amateur if tier(second) >= 3 && tier(first) < 3 => (second, first),
            Home::Amateur => toss,
            Home::Number if rule.legs.len() == 2 => (b, a),
            Home::Number => (a, b),
        };
    }
    Ok(pairs)
}

/// Fisher-Yates from the back, with `below(k, n)` drawing the `k`th uniform index below `n`.
fn shuffle<T>(items: &mut [T], below: impl Fn(u32, usize) -> usize) {
    for (k, i) in (1..items.len()).rev().enumerate() {
        let j = below(k as u32, i + 1);
        items.swap(i, j);
    }
}

#[cfg(test)]
mod money_tests;
#[cfg(test)]
pub(super) mod tests;
