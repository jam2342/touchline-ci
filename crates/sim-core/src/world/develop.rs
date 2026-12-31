//! Weekly development in a career (spec 04 §5.4), for careers created with the
//! development rule. Nothing about it is stored beyond the rule: each Monday's step is
//! a function of the world seed, the players' starting records and the appearances and
//! injuries already saved, so loading a save replays it to the same attributes.

use std::collections::{BTreeMap, HashMap};

use chrono::{DateTime, Datelike};
use rayon::prelude::*;

use super::{World, WorldError};
use crate::{
    PersonId, Player, SimInstant,
    attributes::{SeedProvenance, SeededPlayer},
    condition::History,
    development::{self, Minutes, Noise, Quality, Week},
    hidden::{PEOPLE, Simulated, normal},
    rules::{RuleId, RulePayload, RuleRow},
    v2,
};

/// The development model careers are created with. A refit that changes careers
/// already under way gets a new model number and keeps this one's behaviour. Model 2
/// weighs each match's minutes by the opposition (spec 04 §5.4's `lf`) and moves each
/// player's ability and staff estimate with his attributes; model 1 did neither.
pub const MODEL: u8 = 3;

const DAY: i64 = 86_400;
const WEEK: i64 = 7 * DAY;
/// 1970-01-05 00:00 UTC, the first Monday after the epoch.
const FIRST_MONDAY: i64 = 4 * DAY;
/// Training quality until spec 04 §5.6's microcycle: good staff, normal workload.
pub(super) const QUALITY: f64 = 0.9;
/// A severe injury keeps a player out for more than 60 days (spec 04 §5.5).
const SEVERE: i64 = 60 * DAY;
const THREE_YEARS: i64 = 1096 * DAY;
/// Exposure looks back a year: older minutes weigh under 6%.
const LEDGER: i64 = 365 * DAY;
/// Exposure already earned before the career starts, by squad standing (the XI, the
/// rest of a matchday squad, everyone else), fading on the ledger's half-life.
const PRIOR_EXPOSURE: [f64; 3] = [0.8, 0.45, 0.15];
const AGE: u16 = 7;

/// The players' records before development, and the last Monday applied.
#[derive(Clone, Debug, Default)]
pub(crate) struct Progress {
    origins: BTreeMap<PersonId, Option<Box<SeededPlayer>>>,
    /// Ages when development started.
    ages: BTreeMap<PersonId, f64>,
    /// Role-weighted ability (`development::ability`), ability and staff estimate when
    /// development started.
    base: BTreeMap<PersonId, (f64, u8, u8)>,
    /// Each appearance's opposition factor, fixed at the first Monday after the match
    /// from the attributes both sides had then.
    levels: HashMap<(SimInstant, PersonId), f64>,
    /// Each change to a player's staff estimate, by the Monday it came: what the board
    /// knew of him at any time (`World::estimate_at`).
    estimates: BTreeMap<PersonId, Vec<(SimInstant, u8)>>,
    week: Option<i64>,
    /// Each player's game as it stood at the start of each quarter and the day he joined
    /// (`scouting::game`): what a scout who watched him then was looking at. Only with the
    /// scouting rule.
    games: BTreeMap<PersonId, Vec<(SimInstant, Box<[f32]>)>>,
}

pub(super) fn monday(k: i64) -> SimInstant {
    SimInstant::from_seconds(FIRST_MONDAY + k * WEEK)
}

/// The last Monday at or before `t`.
pub(super) fn monday_index(t: SimInstant) -> i64 {
    (t.seconds() - FIRST_MONDAY).div_euclid(WEEK)
}

/// The season a moment belongs to, by the year it starts (seasons turn on 1 July).
fn season_of(t: SimInstant) -> i32 {
    let date = DateTime::from_timestamp(t.seconds(), 0).expect("in range").date_naive();
    date.year() - i32::from(date.month() < 7)
}

fn years(from: SimInstant, to: SimInstant) -> f64 {
    (to.seconds() - from.seconds()) as f64 / (365.25 * DAY as f64)
}

impl World {
    /// When development started and its model, for careers created with it.
    pub fn development(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Development { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// The model players develop under. Without the rule nobody does, and what is said of
    /// their future stays as model 2 had it, so old careers replay.
    pub(crate) fn development_model(&self) -> u8 {
        self.development().map_or(2, |(_, model)| model)
    }

    /// Switch weekly development on for a new career, before its first match.
    pub fn enable_development(&mut self) -> Result<(), WorldError> {
        self.enable_development_model(MODEL)
    }

    pub(crate) fn enable_development_model(&mut self, model: u8) -> Result<(), WorldError> {
        if self.development().is_some() {
            return Ok(());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if !state.played.is_empty() {
            return Err(WorldError::InvalidSeed(
                "development can only be switched on for a new career".into(),
            ));
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Development { model },
        });
        self.rules = crate::rules::RuleSet::new(rows)
            .map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        if model >= 3 {
            self.age_the_opening();
        }
        Ok(())
    }

    /// Generated squads are drawn without looking at a player's age, so that a boy of 19
    /// opens as good as a man of 27 and then goes on growing. From development model 3 each
    /// opens as far from the rest as men of his age are (`development::usual_level`), and
    /// the squads as good as they were.
    fn age_the_opening(&mut self) {
        // The mean over the ages `start_age` draws.
        let step = |k: i32| f64::from(k) / 100.0;
        let (sum, mass) = (-225..=225).map(step).map(|z| (z, libm::exp(-z * z / 2.0)))
            .fold((0.0, 0.0), |(s, m), (z, w)| (s + w * development::usual_level(26.0 + 4.0 * z), m + w));
        let state = self.matchday.as_ref().expect("a career");
        let moves: Vec<(PersonId, i32)> = state.players.values()
            .filter(|p| p.seeded.is_none() && p.joined.is_none())
            .map(|p| {
                let by = development::usual_level(self.start_age(p)) - sum / mass;
                // Whole points, up or down by chance so that they average `by`.
                let up = self.rng.stream(PEOPLE, p.id.0, 1, AGE).unit(1_000);
                (p.id, (by + up).floor() as i32)
            })
            .collect();
        let state = self.matchday.as_mut().expect("a career");
        for (id, by) in moves {
            let player = state.players.get_mut(&id).expect("listed above");
            let moved = |level: u8| (i32::from(level) + by).clamp(1, 20) as u8;
            (player.ability, player.estimate) = (moved(player.ability), moved(player.estimate));
        }
    }

    /// A player's age when development started: his own for a real player who has
    /// one, otherwise a seeded draw from a top-flight squad's spread (26 ± 4, 17-35).
    pub(crate) fn start_age(&self, player: &Player) -> f64 {
        if let (Some(joined), Some(age)) = (player.joined, self.age_on_joining(player.id)) {
            let start = self.contracts_rule().map_or(joined.at, |(start, _)| start);
            return age - years(start, joined.at);
        }
        if let Some(age) = player.seeded.as_ref()
            .and_then(|s| s.simulated.as_ref())
            .and_then(|h| h.age)
        {
            return age;
        }
        let stream = self.rng.stream(PEOPLE, player.id.0, 1, AGE);
        let z = (0..).map(|n| normal(stream, n)).find(|z| z.abs() <= 2.25).expect("a draw");
        26.0 + 4.0 * z
    }

    /// How old a player who was in no opening squad is on the day he joins one.
    pub(crate) fn age_on_joining(&self, person: PersonId) -> Option<f64> {
        let outside = crate::contract::joined_from_outside(person)?;
        if self.academy_boy(person) {
            let joined = self.matchday.as_ref()?.players.get(&person).and_then(|p| p.joined);
            return Some(self.boys_age(person, joined.map_or(self.now, |joined| joined.at)));
        }
        let unit = self.rng.stream(crate::contract::SUB_CONTRACT, person.0, 0, crate::contract::JOIN_AGE).unit(0);
        self.foreign_age(person, unit).or_else(|| Some(crate::contract::join_age(unit, outside)))
    }

    /// The age a player's hidden record and traits are drawn at: his age when the career
    /// started, or when he joined it.
    pub(crate) fn drawn_age(&self, player: &Player) -> f64 {
        if self.academy_boy(player.id) {
            return super::youth::DRAWN_AT;
        }
        let age = self.start_age(player);
        match (player.joined, self.contracts_rule()) {
            (Some(joined), Some((start, _))) => age + years(start, joined.at),
            _ => age,
        }
    }

    /// A player's age now, for careers with development.
    pub fn age(&self, person: PersonId) -> Option<f64> {
        let (start, _) = self.development()?;
        Some(self.progress.as_ref()?.ages.get(&person)? + years(start, self.now))
    }

    /// Store every player's record as development starts: real players keep theirs,
    /// generated ones get the attributes they were generated with, and each gets a
    /// hidden record drawn at his starting age.
    fn materialise(&mut self) -> Result<(), WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        // Players who join later are materialised in their first week (`join`).
        let records: Vec<(PersonId, Option<Box<SeededPlayer>>, SeededPlayer, f64)> = state
            .players
            .values()
            .filter(|p| p.joined.is_none())
            .map(|p| self.record_of(p, None))
            .collect();
        self.progress = Some(Box::default());
        self.store_records(records);
        Ok(())
    }

    /// A player's record as development takes him on: his own if seeded, otherwise
    /// the attributes he was generated with, and a hidden record drawn at his age then.
    /// An academy boy's is the one he has grown into there (`World::academies_of`).
    pub(super) fn record_of(&self, p: &Player, academies: Option<&super::youth::Academies>)
        -> (PersonId, Option<Box<SeededPlayer>>, SeededPlayer, f64)
    {
        let record = academies.and_then(|academies| academies.record(p))
            .unwrap_or_else(|| self.generated_record(p, self.drawn_age(p)));
        (p.id, p.seeded.clone(), record, self.start_age(p))
    }

    /// His own record, or the one he was generated with, its hidden part drawn at `drawn`.
    pub(super) fn generated_record(&self, p: &Player, drawn: f64) -> SeededPlayer {
        let profile = crate::positions::profile(&self.rng, p);
        let attributes = v2::skills::generate(&self.rng, p, v2::RULES);
        let mut record = p.seeded.as_deref().cloned().unwrap_or(SeededPlayer {
            attributes: attributes.clone(),
            primary: profile.primary,
            familiarity: profile.familiarity,
            seed: SeedProvenance::Generated { rules: v2::RULES },
            level: None,
            simulated: None,
            nation: None,
            trained: None,
        });
        if record.simulated.is_none() {
            record.simulated = Some(Box::new(Simulated::draw(
                self.seed, p.id, Some(drawn), profile.primary, &attributes,
            )));
        }
        let params = development::Params::of(self.development_model());
        if params.unit != 1.0 && let Some(hidden) = record.simulated.as_deref_mut() {
            hidden.in_units(&record.attributes, params.unit);
        }
        // A boy's is taken where his academy knows how good he is (`Academies::grow`).
        if params.regress != 0.0 && !self.academy_boy(p.id) && let Some(hidden) = record.simulated.as_deref_mut() {
            let above = f64::from(p.ability) - development::usual_level(drawn);
            hidden.lift(&record.attributes, -params.regress * above * v2::skills::BASE_SPREAD / 3.0);
        }
        record
    }

    fn store_records(&mut self, records: Vec<(PersonId, Option<Box<SeededPlayer>>, SeededPlayer, f64)>) {
        let state = self.matchday.as_mut().expect("materialising");
        let progress = self.progress.as_mut().expect("materialising");
        for (id, origin, record, age) in records {
            let player = &state.players[&id];
            progress.base.insert(id, (development::ability(&record.attributes), player.ability, player.estimate));
            progress.origins.insert(id, origin);
            progress.ages.insert(id, age);
            state.players.get_mut(&id).expect("listed above").seeded = Some(Box::new(record));
        }
    }

    /// Take on the players who have joined by `at` and are not yet developed.
    fn join(&mut self, at: SimInstant) {
        let (Some(state), Some(progress)) = (self.matchday.as_ref(), self.progress.as_ref()) else {
            return;
        };
        let new: Vec<&Player> = state.players.values()
            .filter(|p| p.joined.is_some_and(|joined| joined.at <= at) && !progress.ages.contains_key(&p.id))
            .collect();
        let academies = self.academies_of(new.iter().copied());
        let records: Vec<_> = new.into_par_iter()
            .map(|p| self.record_of(p, academies.as_ref()))
            .collect();
        if !records.is_empty() {
            self.store_records(records);
        }
    }

    /// Apply every Monday's development due by `at`.
    pub(crate) fn develop_until(&mut self, at: SimInstant, history: &History)
        -> Result<(), WorldError>
    {
        let Some((start, _model)) = self.development() else {
            return Ok(());
        };
        if self.progress.is_none() {
            self.materialise()?;
        }
        let first = monday_index(start) + 1;
        let last = monday_index(at);
        let mut week = self.progress.as_ref().and_then(|p| p.week).map_or(first, |w| w + 1);
        while week <= last {
            // A new manager brings his staff, so who was sacked is settled first: at least
            // a fortnight before the week it matters in.
            self.settle_managers(SimInstant::from_seconds(monday(week).seconds() - DAY), history)?;
            self.develop_week(week, start, history)?;
            self.progress.as_mut().expect("materialised").week = Some(week);
            self.note_games(week);
            week += 1;
        }
        Ok(())
    }

    /// Keep every player's game as it stands on the first Monday of a quarter, and a new
    /// one's as he joins.
    fn note_games(&mut self, week: i64) {
        if self.scouting_rule().is_none() {
            return;
        }
        let at = monday(week);
        let date = at.to_london().date();
        let quarter = date.month0() % 3 == 0 && date.day() <= 7;
        let (state, progress) = (self.matchday.as_ref().expect("developed"), self.progress.as_mut().expect("materialised"));
        for player in state.players.values() {
            let games = progress.games.entry(player.id).or_default();
            if (quarter || games.is_empty()) && let Some(record) = player.seeded.as_deref() {
                games.push((at, crate::scouting::game(player.position, player.ability, &record.attributes)));
            }
        }
    }

    /// A player's game (`scouting::game`) as it stood at `at`, to the quarter.
    pub(super) fn game_at(&self, player: &Player, at: SimInstant) -> Box<[f32]> {
        let games = self.progress.as_ref().and_then(|p| p.games.get(&player.id)).map_or(&[][..], Vec::as_slice);
        let known = games.partition_point(|(when, _)| *when <= at).max(1);
        match games.get(known - 1) {
            Some((_, game)) => game.clone(),
            None => {
                let generated;
                let attributes = match player.seeded.as_deref() {
                    Some(record) => &record.attributes,
                    None => {
                        generated = v2::skills::generate(&self.rng, player, v2::RULES);
                        &generated
                    }
                };
                crate::scouting::game(player.position, player.ability, attributes)
            }
        }
    }

    fn develop_week(&mut self, k: i64, start: SimInstant, history: &History)
        -> Result<(), WorldError>
    {
        let at = monday(k);
        let mid_week = SimInstant::from_seconds(at.seconds() + WEEK / 2);
        let season = u32::try_from(season_of(at) - season_of(start)).unwrap_or(0);
        let model = self.development_model();
        self.join(at);
        if model >= 2 {
            self.record_levels(at, history)?;
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let progress = self.progress.as_ref().expect("materialised");
        let teams = state.teams_at(at);
        let standing = squad_standing(state, &teams);
        // Pool clubs play their season off the screen: their players keep the exposure
        // their standing gives, where anyone else's prior fades with the season.
        let pool = self.pool_clubs_at(at);
        let coaching = self.coaching(at);
        let academies = self.youth_rule().is_some();
        // Each player's week reads only what was recorded before it, so they are worked
        // out side by side and applied in order.
        let players: Vec<&crate::Player> = state.players.values()
            // Not joined yet: no age.
            .filter(|player| progress.ages.contains_key(&player.id))
            .collect();
        let updates: Vec<_> = players.par_iter().with_min_len(32).map(|&player| {
            let record = player.seeded.as_deref().expect("materialised");
            let hidden = record.simulated.as_deref().expect("materialised");
            let age = progress.ages[&player.id] + years(start, mid_week);
            let spells = history.spells(player.id, at, &self.rng);
            let injured = spells.iter().any(|s| s.covers(at));
            let severe = spells.iter()
                .filter(|s| s.until.seconds() - s.from.seconds() > SEVERE
                    && at.seconds() - s.from.seconds() < THREE_YEARS)
                .count();
            let quality = coaching.as_ref().map_or(Quality::uniform(QUALITY), |c| c.quality(teams[&player.id], age));
            let prior = PRIOR_EXPOSURE[standing[&player.id]];
            let since_start = (at.seconds() - start.seconds()) as f64 / DAY as f64;
            let ledger = history.appearances(player.id).iter()
                .filter(|(kickoff, _)| *kickoff < at && at.seconds() - kickoff.seconds() < LEDGER)
                .map(|&(kickoff, minutes)| Minutes {
                    days_ago: (at.seconds() - kickoff.seconds()) as f64 / DAY as f64,
                    minutes: f64::from(minutes),
                    // Role relevance stays 1.0 until the slot each player filled is
                    // saved with the match.
                    relevance: 1.0,
                    level: progress.levels.get(&(kickoff, player.id)).copied().unwrap_or(1.0),
                });
            // The prior's weighted minutes, fading from the start like a real ledger.
            let prior_minutes = -900.0 * libm::log(1.0 - prior) * 0.8;
            // His club that week, not today: a reload replays every week after the moves.
            let days_ago = if pool.contains(&teams[&player.id]) { 0.0 } else { since_start };
            let exposure = development::exposure(ledger.chain(std::iter::once(Minutes {
                days_ago, minutes: prior_minutes, relevance: 1.0, level: 1.0,
            })));
            // An academy boy's good and lean years are counted from the one he came in.
            let season = if academies && crate::contract::joined_from_outside(player.id) == Some(false) {
                u32::try_from(season_of(at) - i32::from(crate::youth::came_in(player.id))).unwrap_or(0)
            } else {
                season
            };
            let week = Week {
                age,
                quality: if injured { quality.injured() } else { quality },
                exposure,
                season: development::season_factor(self.seed, player.id, season, age),
                severe_injuries: u8::try_from(severe).unwrap_or(u8::MAX),
            };
            let mut attributes = record.attributes.clone();
            development::develop(model, hidden, &mut attributes, record.primary, &week, Noise::Seeded {
                seed: self.seed, person: player.id, week: u64::try_from(k).unwrap_or(0),
            });
            (player.id, attributes)
        }).collect();
        let state = self.matchday.as_mut().expect("checked above");
        let progress = self.progress.as_mut().expect("materialised");
        let (base, estimates) = (&progress.base, &mut progress.estimates);
        for (id, attributes) in updates {
            let player = state.players.get_mut(&id).expect("listed above");
            if model < 2 {
                player.seeded.as_mut().expect("materialised").attributes = attributes;
                continue;
            }
            // Ability and the staff's estimate follow the attributes: generated players
            // sit 0.45 attribute z apart per latent unit, three display points each.
            let (start, ability, estimate) = base[&id];
            let shift = 3.0 * (development::ability(&attributes) - start) / v2::skills::BASE_SPREAD;
            player.ability = crate::engine::display(f64::from(ability) + shift);
            let before = player.estimate;
            player.estimate = crate::engine::display(f64::from(estimate) + shift);
            if player.estimate != before {
                estimates.entry(id).or_default().push((at, player.estimate));
            }
            player.seeded.as_mut().expect("materialised").attributes = attributes;
        }
        Ok(())
    }

    /// The staff's estimate of `player` as it stood at `at`: development moves it each
    /// Monday, and the board judges each season by what was known then.
    pub(crate) fn estimate_at(&self, player: &crate::Player, at: SimInstant) -> u8 {
        let Some(progress) = self.progress.as_ref() else {
            return player.estimate;
        };
        let Some(&(_, _, start)) = progress.base.get(&player.id) else {
            return player.estimate;
        };
        let changes = progress.estimates.get(&player.id).map_or(&[][..], Vec::as_slice);
        let known = changes.partition_point(|(when, _)| *when <= at);
        known.checked_sub(1).map_or(start, |k| changes[k].1)
    }

    /// Fix the opposition factor of every appearance before `at` that has none yet:
    /// `1 + 0.35·(S_opp − z_p)`, clamped to 0.5-1.4, where `S_opp` is the opponents'
    /// minute-weighted role-weighted ability and `z_p` the player's own.
    fn record_levels(&mut self, at: SimInstant, history: &History) -> Result<(), WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let progress = self.progress.as_mut().expect("materialised");
        let ability = |id: &PersonId| state.players.get(id)
            .and_then(|p| p.seeded.as_deref())
            .map(|s| development::ability(&s.attributes));
        let mut strength: BTreeMap<(SimInstant, crate::TeamId), Option<f64>> = BTreeMap::new();
        // Whom each man has left since the ledger's first day and when: on a reload that is
        // every later move of the career, too many to look through for each match.
        let left: std::cell::LazyCell<HashMap<PersonId, Vec<(SimInstant, crate::TeamId)>>, _> = std::cell::LazyCell::new(|| {
            let mut left: HashMap<_, Vec<_>> = HashMap::new();
            let recent = state.moves.partition_point(|change| change.at.seconds() <= at.seconds() - LEDGER);
            for change in &state.moves[recent..] {
                left.entry(change.person).or_default().push((change.at, change.from));
            }
            left
        });
        let team_at = |player: &Player, kickoff: SimInstant| {
            if player.joined.is_some_and(|joined| joined.at > kickoff) {
                return crate::TeamId::NONE;
            }
            left.get(&player.id).and_then(|left| left.iter().find(|&&(when, _)| when > kickoff)).map_or(player.team, |&(_, from)| from)
        };
        for player in state.players.values() {
            for &(kickoff, _) in history.appearances(player.id).iter().rev() {
                if at.seconds() - kickoff.seconds() >= LEDGER {
                    break;
                }
                if kickoff >= at || progress.levels.contains_key(&(kickoff, player.id)) {
                    continue;
                }
                let Some(&(opponent, _)) = history.lineup(kickoff, team_at(player, kickoff)) else {
                    continue;
                };
                let s_opp = *strength.entry((kickoff, opponent)).or_insert_with(|| {
                    let (_, lineup) = history.lineup(kickoff, opponent)?;
                    let (mut sum, mut minutes) = (0.0, 0.0);
                    for (id, m) in lineup {
                        let z = ability(id)?;
                        sum += z * f64::from(*m);
                        minutes += f64::from(*m);
                    }
                    (minutes > 0.0).then(|| sum / minutes)
                });
                let (Some(s_opp), Some(own)) = (s_opp, ability(&player.id)) else {
                    continue;
                };
                progress.levels.insert((kickoff, player.id), development::opposition_factor(s_opp, own));
            }
        }
        Ok(())
    }

    /// Rebuild development from the stored records after a load.
    pub fn replay_development(&mut self) -> Result<(), WorldError> {
        if self.development().is_none() || self.matchday.is_none() {
            return Ok(());
        }
        let history = self.history();
        self.develop_until(self.now, &history)
    }

    /// The matchday state with every player's attributes as they were at `at`, for
    /// replaying a match already played.
    pub(crate) fn state_at(&self, at: SimInstant) -> Result<Option<crate::matchday::MatchdayState>, WorldError> {
        let (Some(_), Some(progress)) = (self.development(), self.progress.as_ref()) else {
            return Ok(None);
        };
        let mut state = self.matchday.clone().ok_or(WorldError::NoMatchday)?;
        // Squads as development started, with each later move made again in its week.
        let (start, _) = self.development().expect("matched above");
        let pending: Vec<crate::matchday::Move> = state.moves.iter()
            .filter(|change| change.at > start && change.at <= at)
            .copied()
            .collect();
        state.undo_moves_after(start);
        for (id, origin) in &progress.origins {
            if let Some(player) = state.players.get_mut(id) {
                player.seeded = origin.clone();
                let (_, ability, estimate) = progress.base[id];
                (player.ability, player.estimate) = (ability, estimate);
            }
        }
        // Players who joined later are what they were when they joined, and absent before.
        state.players.retain(|_, player| player.joined.is_none_or(|joined| joined.at <= at));
        let mut past = World {
            seed: self.seed,
            rng: crate::rng::WorldRng::new(self.seed),
            now: at,
            season_end: self.season_end,
            calendar: self.calendar.clone(),
            rules: crate::rules::RuleSet::new(self.rules.rows().to_vec())
                .map_err(|e| WorldError::InvalidSeed(e.to_string()))?,
            results: self.results.clone(),
            matchday: Some(state),
            progress: None,
            ideas: None,
            // Whose staff trained them (the staff rule).
            managers: self.staff_rule().and_then(|_| self.managers.clone()),
            finance: None,
            seats: self.seats.clone(),
            facilities: self.facilities.clone(),
            history: Default::default(),
            standings: Default::default(),
            ticket_sales: Default::default(),
            europe: Default::default(),
            films: Default::default(),
            through: false,
            ahead: None,
            posted: self.posted,
        };
        let history = self.history_before(Some(at));
        for change in pending {
            past.develop_until(change.at, &history)?;
            past.matchday.as_mut().expect("set above").move_player(change.person, change.to, change.at)?;
        }
        past.develop_until(at, &history)?;
        Ok(past.matchday)
    }
}

/// Each player's standing in his squad (0 a starter, 1 rotation, 2 a reserve), by the
/// squads of that week (`teams`), so a later move never rewrites an earlier week. A player
/// without a club trains as a reserve.
fn squad_standing(state: &crate::matchday::MatchdayState, teams: &BTreeMap<PersonId, crate::TeamId>) -> BTreeMap<PersonId, usize> {
    let mut by_team: BTreeMap<_, Vec<&Player>> = BTreeMap::new();
    for p in state.players.values() {
        by_team.entry(teams[&p.id]).or_default().push(p);
    }
    let mut standing = BTreeMap::new();
    for (&team, squad) in by_team.iter_mut() {
        squad.sort_by(|a, b| b.ability.cmp(&a.ability).then(a.id.cmp(&b.id)));
        for (rank, p) in squad.iter().enumerate() {
            let free = team == crate::TeamId::NONE;
            standing.insert(p.id, if free { 2 } else if rank < 11 { 0 } else if rank < 18 { 1 } else { 2 });
        }
    }
    standing
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Under model 3 the generated squads of the opening are as good as before and as
    /// spread, and each age sits where men of that age do in the real squads. Both are
    /// means of independent draws, so they are held to three standard errors.
    #[test]
    fn the_opening_squads_have_their_ages_levels() {
        let world = |model| {
            let mut world = World::new_league(crate::ENGLAND, 5, crate::TeamId(102), crate::v2::career::MatchEngine::V2).unwrap();
            world.enable_development_model(model).unwrap();
            world
        };
        let (old, new) = (world(2), world(3));
        let players = |w: &World| w.matchday().unwrap().players.values().cloned().collect::<Vec<_>>();
        let (old, all) = (players(&old), players(&new));
        let n = all.len() as f64;
        let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
        let sd = |v: &[f64]| { let m = mean(v); mean(&v.iter().map(|x| (x - m).powi(2)).collect::<Vec<_>>()).sqrt() };
        let moved: Vec<f64> = all.iter().zip(&old).map(|(b, a)| f64::from(b.ability) - f64::from(a.ability)).collect();
        assert!(mean(&moved).abs() < 3.0 * sd(&moved) / n.sqrt(), "{}", mean(&moved));
        // Each by his age: the draw rounds up or down to average it, so the residual's
        // variance is at most a quarter.
        let centre = {
            let ages: Vec<f64> = all.iter().map(|p| development::usual_level(new.start_age(p))).collect();
            mean(&ages)
        };
        for (from, to) in [(17.0, 20.0), (20.0, 23.0), (23.0, 26.0), (26.0, 30.0), (30.0, 36.0)] {
            let of: Vec<f64> = all.iter().zip(&moved).filter(|(p, _)| (from..to).contains(&new.start_age(p)))
                .map(|(p, by)| by - (development::usual_level(new.start_age(p)) - centre)).collect();
            assert!(mean(&of).abs() < 3.0 * 0.5 / (of.len() as f64).sqrt() + 0.1, "{from}-{to}: {}", mean(&of));
        }
        // An estimate moves with the man, so what his staff get wrong is what they did.
        assert!(all.iter().zip(&old).filter(|(b, _)| (2..=19).contains(&b.ability) && (2..=19).contains(&b.estimate))
            .all(|(b, a)| b.estimate as i32 - b.ability as i32 == a.estimate as i32 - a.ability as i32));
    }

    /// A man `d` better than the usual one of his age has a ceiling `regress d` lower than
    /// his own draws would give him, one `d` worse as much higher, and never one under what
    /// he can do already.
    #[test]
    fn a_ceiling_regresses_to_the_usual_one_of_its_age() {
        let mut world = World::new_league(crate::ENGLAND, 5, crate::TeamId(102), crate::v2::career::MatchEngine::V2).unwrap();
        world.enable_development().unwrap();
        let params = development::Params::MODEL_3;
        let slope = v2::skills::BASE_SPREAD / 3.0;
        let mut exact = 0;
        for mut player in world.matchday().unwrap().players.values().take(40).cloned() {
            for level in [5, 8, 12, 15] {
                player.ability = level;
                let record = world.generated_record(&player, 19.0);
                let best = development::potential(record.simulated.as_deref().unwrap(), &record.attributes);
                let mut hidden = Simulated::draw(world.seed, player.id, Some(19.0), record.primary, &record.attributes);
                hidden.in_units(&record.attributes, params.unit);
                let own = development::potential(&hidden, &record.attributes);
                let by = params.regress * (development::usual_level(19.0) - f64::from(level)) * slope;
                let moved = best - own;
                assert!(if by > 0.0 { (0.0..=by + 1e-9).contains(&moved) } else { (by - 1e-9..=0.0).contains(&moved) }, "{moved} of {by}");
                assert!(best >= development::ability(&record.attributes) - 1e-9);
                exact += usize::from((moved - by).abs() < 1e-9);
            }
        }
        assert!(exact >= 40, "{exact} of 160 with every ceiling clear");
    }

    use crate::{EventKind, Until, v2::career::MatchEngine};

    /// The English world's tiers over one season with development: each tier's mean
    /// ability change, all players and under-23s. Pool clubs play no fixtures, so their
    /// players keep their standing's exposure instead of fading to none.
    #[test]
    #[ignore]
    fn diag_pool_development() {
        let clubs = crate::league_clubs(crate::ENGLAND).unwrap();
        let managed = clubs.iter().find(|c| c.code == "LEE").unwrap().id;
        let mut world = World::new_league(crate::ENGLAND, 3, managed, MatchEngine::V2).unwrap();
        crate::Systems { development: true, ..crate::Systems::new_career(MatchEngine::V2) }
            .enable(&mut world).unwrap();
        let start = world.now();
        let before: BTreeMap<_, _> = world.matchday().unwrap().players.values()
            .map(|p| (p.id, (p.team, f64::from(p.ability), world.age_at(p, start)))).collect();
        crate::calibration::play_out(&mut world, crate::WorkerCount::ONE).unwrap();
        let state = world.matchday().unwrap();
        for (label, range) in [("premier", 101..121), ("championship", 701..725), ("pool", 801..825)] {
            let mut all = (0.0, 0);
            let mut young = (0.0, 0);
            for (id, &(team, ability, age)) in &before {
                if !range.contains(&team.0) { continue }
                let change = f64::from(state.players[id].ability) - ability;
                all = (all.0 + change, all.1 + 1);
                if age < 23.0 { young = (young.0 + change, young.1 + 1) }
            }
            println!("{label:<13} {:>4} players {:+.3}  under-23 {:>3} {:+.3}",
                all.1, all.0 / f64::from(all.1), young.1, young.0 / f64::from(young.1.max(1)));
        }
    }

    /// Model 2 weighs minutes by the opposition and moves ability with the attributes;
    /// a model 1 career keeps the ledger at 1.0 and every ability where it started.
    #[test]
    fn model_one_careers_keep_their_ability_and_an_even_ledger() {
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let worlds: Vec<World> = [1, MODEL].into_iter().map(|model| {
            let mut world = World::new_league(crate::PREMIER_LEAGUE, 5, managed, MatchEngine::V2)
                .unwrap();
            let start: BTreeMap<_, _> = world.matchday().unwrap().players.values()
                .map(|p| (p.id, (p.ability, p.estimate))).collect();
            world.enable_development_model(model).unwrap();
            for _ in 0..12 {
                if let Some(view) = world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    world.submit_lineup(fixture.id, lineup).unwrap();
                }
                world.advance(Until::FullTime, crate::WorkerCount::ONE).unwrap();
            }
            let moved = world.matchday().unwrap().players.values()
                .filter(|p| start[&p.id] != (p.ability, p.estimate)).count();
            let levels = &world.progress.as_ref().unwrap().levels;
            if model == 1 {
                assert_eq!(moved, 0);
                assert!(levels.is_empty());
            } else {
                assert!(moved > 0, "no ability moved");
                assert!(levels.len() > 1000);
                assert!(levels.values().all(|l| (0.5..=1.4).contains(l)));
                let mean = levels.values().sum::<f64>() / levels.len() as f64;
                assert!((mean - 1.0).abs() < 0.05, "mean opposition factor {mean}");
                assert!(levels.values().any(|&l| l < 0.9) && levels.values().any(|&l| l > 1.1));
            }
            world
        }).collect();
        assert_ne!(worlds[0].state_hash(), worlds[1].state_hash());
    }

    /// League-wide ageing over `SEASONS` seasons (default 4) of `N` Premier League worlds
    /// (default 6), with development on and off: goals, draws and home wins a match by
    /// season, and the league's mean ability (`development::ability`) and age at each
    /// season's end. There are no transfers or youth intake yet, so squads age as one.
    #[test]
    #[ignore = "diagnostic: development across seasons"]
    fn diag_development_seasons() {
        use rayon::prelude::*;
        let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let (worlds, seasons) = (env("N", 6), env("SEASONS", 4) as usize);
        let arms: &[bool] = if std::env::var("DEV_ONLY").is_ok() { &[true] } else { &[false, true] };
        for &development in arms {
            let rows: Vec<Vec<[f64; 6]>> = (1..=worlds).into_par_iter().map(|seed| {
                let managed = crate::premier_league_clubs().unwrap()[0].id;
                let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, managed, MatchEngine::V2)
                    .unwrap();
                if development {
                    world.enable_development().unwrap();
                }
                let mut out = Vec::new();
                for season in 0..seasons {
                    crate::calibration::play_out(&mut world, crate::WorkerCount::ONE).unwrap();
                    let edition = world.calendar().split(|e| e.kind == EventKind::SeasonEnd)
                        .nth(season).unwrap().to_vec();
                    let (mut n, mut goals, mut draws, mut home) = (0.0, 0.0, 0.0, 0.0);
                    for event in &edition {
                        let (EventKind::Fixture(_), Some(r)) =
                            (event.kind, world.results().get(&event.id)) else { continue };
                        if season == 0 && world.matchday().unwrap().league_source.as_ref()
                            .is_some_and(|s| s.start_instant().is_ok_and(|t| event.at <= t))
                        {
                            continue;
                        }
                        n += 1.0;
                        goals += f64::from(r.score.home + r.score.away);
                        draws += f64::from(u8::from(r.score.home == r.score.away));
                        home += f64::from(u8::from(r.score.home > r.score.away));
                    }
                    let state = world.matchday().unwrap();
                    let players: Vec<_> = state.players.values().collect();
                    let ability = players.iter().map(|p| {
                        development::ability(&v2::skills::generate(&world.rng, p, v2::RULES))
                    }).sum::<f64>() / players.len() as f64;
                    let age = players.iter().filter_map(|p| world.age(p.id)).sum::<f64>()
                        / players.len() as f64;
                    out.push([n, goals / n, draws / n, home / n, ability, age]);
                    if season + 1 < seasons {
                        world.advance(Until::NextStop, crate::WorkerCount::ONE).unwrap();
                    }
                }
                out
            }).collect();
            eprintln!("development {development}:");
            for season in 0..seasons {
                let mean = |k: usize| rows.iter().map(|r| r[season][k]).sum::<f64>() / rows.len() as f64;
                eprintln!("  season {}: {:.0} matches, goals {:.3}, draws {:.3}, home wins {:.3}, \
                    ability {:+.3}, age {:.1}", season + 1, mean(0), mean(1), mean(2), mean(3),
                    mean(4), mean(5));
            }
        }
    }
}
