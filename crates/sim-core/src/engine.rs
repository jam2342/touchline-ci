//! The v1 match engine (spec 02 §5, M1 form): competing shot and injury hazards with game
//! state, in-match fatigue, AI substitution windows and per-shot chance quality.
//!
//! A match runs in segments that end at the points where a managed match can pause
//! (halftime, 60′, 70′ and 80′). Each segment draws fresh exponential clocks keyed by
//! (fixture, channel, segment, ordinal). Both clocks are memoryless, so this has the same
//! distribution as one clock per match, and it lets a paused match resume exactly
//! without saving any floating-point clock state: watching and skipping are identical.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

use crate::{
    EventId, PersonId, Player, Position, TeamId,
    condition::Readiness,
    matchday::{Appearance, PlayedFixture, Shot, Substitution},
    medical::{self, Injury},
    positions,
    rng::WorldRng,
    v2::career::{self, MatchPlans},
};

pub(crate) const MATCH_SECONDS: u32 = 90 * 60;
pub(crate) const HALF_SECONDS: u32 = MATCH_SECONDS / 2;
/// Where a managed match pauses for the manager: halftime, then 60′, 70′ and 80′.
pub(crate) const STOPS: [u32; 4] = [HALF_SECONDS, 60 * 60, 70 * 60, 80 * 60];
/// The end of extra time (M4a D3a): a knockout level after 90 minutes plays on to 120.
pub(crate) const EXTRA_END: u32 = 120 * 60;
/// Extra time's half-time.
pub(crate) const EXTRA_HALF: u32 = 105 * 60;
/// Segment ends: extra time's two halves follow full time, so a league match's segments
/// keep their draw keys.
const BOUNDARIES: [u32; 8] =
    [0, HALF_SECONDS, 60 * 60, 70 * 60, 80 * 60, MATCH_SECONDS, EXTRA_HALF, EXTRA_END];
const SHOT_LIMIT: u32 = 64;
const FATIGUE_EPOCH: u32 = 5 * 60;

const MATCH_V1_CLOCK: u16 = 0x0201;
const MATCH_V1_ROLL: u16 = 0x0202;
const ROLL_SHOOTER: u16 = 1;
const ROLL_OUTCOME: u16 = 2;
const ROLL_XG_NORMAL: u16 = 3;
const ROLL_XG_NORMAL_PAIR: u16 = 4;
const ROLL_ON_TARGET: u16 = 5;
const ROLL_INJURED_PLAYER: u16 = 6;
/// Injury clocks use the shot clock's subsystem with the side offset by this channel.
const INJURY_CHANNEL: u64 = 2;
const MATCH_V1_META: u16 = 0x0203;
const META_SUB_DEFAULT: u16 = 1;
/// The AI's extra-time window (M4a D3a).
const META_SUB_EXTRA: u16 = 2;

// Shot model. *Prior* values tuned with `sim-cli calibrate` against the pooled 2024/25 and
// 2025/26 Premier League (2.84 goals, 26% draws, 5.7% 0-0, home goal edge +0.20).
pub(crate) const LEAGUE_MEAN_Z: f64 = 0.85;
const SHOTS_PER_TEAM: f64 = 12.6;
const SHOT_HOME_EDGE: f64 = 0.085;
const SHOT_SKILL: f64 = 0.25;
/// Median pre-shot chance quality and its spread on the logit scale. A logit-normal with
/// these values has a mean near 0.10 and a long tail of big chances, as real xG does.
const CHANCE: f64 = 0.069;
const CHANCE_SPREAD: f64 = 1.2;
const CONVERSION_SKILL: f64 = 0.25;
const KEEPER_SKILL: f64 = 0.25;
const FINISHING_SKILL: f64 = 0.30;
/// Share of non-scoring shots that test the keeper; about a third of all shots are on
/// target in the Premier League. *Prior.*
const ON_TARGET_WHEN_MISSED: f64 = 0.25;
/// Game state (log shot rate): a leading side sits deeper and a trailing side pushes on.
const LEADING_SHOT_RATE: f64 = -0.12;
const TRAILING_SHOT_RATE: f64 = 0.15;
/// Shooter selection (spec 02 §5.6): a positional base weight times exp(η·z) on the
/// player's current level, so a fresh substitute takes more of his side's shots than the
/// tired player he replaced. Base weights keep the earlier 1 : 3 : 6 split by position.
const SHOOTER_BASE: [f64; 3] = [1.0 / 6.0, 0.5, 1.0];
const SHOOTER_SKILL: f64 = 0.35;
/// A player who cannot continue after an injury but stays on, with no change allowed,
/// plays hampered (spec 02 §5.10 `limping`).
const LIMPING: f64 = 1.0;

// In-match fatigue (spec 02 §5.10): f(m) = κ_f · max(0, (m − 55)/35)^1.2 · drain, on the
// latent scale, plus the fatigue a player carries in (spec 04 `start_fatigue`).
const FATIGUE_AT_NINETY: f64 = 0.6;

// AI substitution windows (spec 02 §5.11 and spec 03 §5.10): two, two and one changes at
// minutes N(59,6), N(71,5) and N(82,4). The spec's prior N(62,6), N(74,5), N(84,4) left
// substitutes about 21 of 90 minutes; Opta measures 25-26 of a 100-minute match (2023/24,
// 2024/25), about 23 of 90, and the first Premier League change comes near 58′ (Myers
// 2012). A change needs the fresh player to be within SUB_MARGIN (z) of the tired one's
// current level, widened for attackers and narrowed for defenders by `position_need`.
const AI_WINDOWS: [(f64, f64, usize); 3] = [(59.0, 6.0, 2), (71.0, 5.0, 2), (82.0, 4.0, 1)];
const SUB_MARGIN: f64 = 0.25;
const LAST_SUB_MINUTE: u32 = 88;
/// Forced changes after an injury can come up to the 89th minute.
const LAST_FORCED_MINUTE: u32 = 89;

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
pub(crate) struct ShotClock {
    pub second: u32,
    pub ordinal: u32,
}

fn halftime_second() -> u32 {
    HALF_SECONDS
}

/// The saved state of a managed match that is paused at a stop.
#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct MatchCheckpoint {
    pub fixture: EventId,
    pub(crate) starting: [Vec<PersonId>; 2],
    pub(crate) clocks: [ShotClock; 2],
    pub shots: Vec<Shot>,
    /// Both sides' changes in time order. Careers saved before in-play substitutions hold
    /// only the managed side's halftime changes, which default to 45′.
    pub substitutions: Vec<Substitution>,
    /// Match second of the pause; older careers could only pause at halftime.
    #[serde(default = "halftime_second")]
    pub second: u32,
    /// Injuries so far, in time order (schema 7).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub injuries: Vec<Injury>,
    /// Set when v2 plays the football (PLAN §2). v1 still decides who is on the pitch:
    /// AI windows, injuries and forced changes. v2 plays the shots, so the v1 clocks stay
    /// at zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v2: Option<MatchPlans>,
}

/// What the engine needs to know about one fixture.
pub(crate) struct MatchContext<'a> {
    pub id: EventId,
    pub teams: [TeamId; 2],
    pub players: &'a BTreeMap<PersonId, Player>,
    pub readiness: &'a BTreeMap<PersonId, Readiness>,
    /// Named substitutes, for the sides the AI manages.
    pub benches: [Vec<PersonId>; 2],
    pub ai: [bool; 2],
    pub limit: usize,
    pub windows: usize,
    /// Keep the match's cards on its v2 record.
    pub cards: bool,
    /// Keep each player's role load on its v2 record (the training rule).
    pub loads: bool,
    /// A tie this match must settle (M4a D3a): extra time and penalties if level.
    pub knockout: Option<crate::v2::Knockout>,
    pub rng: &'a WorldRng,
}

impl MatchCheckpoint {
    pub(crate) fn kick_off(
        fixture: EventId,
        starting: [Vec<PersonId>; 2],
        v2: Option<MatchPlans>,
    ) -> Self {
        Self {
            fixture,
            starting,
            clocks: [ShotClock::default(); 2],
            shots: Vec::new(),
            substitutions: Vec::new(),
            second: 0,
            injuries: Vec::new(),
            v2,
        }
    }

    pub(crate) fn side_of(&self, person: PersonId, players: &BTreeMap<PersonId, Player>) -> usize {
        let home = self.starting[0].first().map(|id| players[id].team);
        usize::from(home != Some(players[&person].team))
    }

    /// Players on the pitch after every change made up to and including `second`, with
    /// the second each one came on.
    pub(crate) fn on_pitch(
        &self,
        second: u32,
        players: &BTreeMap<PersonId, Player>,
    ) -> [Vec<(PersonId, u32)>; 2] {
        let mut sides = self
            .starting
            .each_ref()
            .map(|ids| ids.iter().map(|&id| (id, 0)).collect::<Vec<_>>());
        for change in self.substitutions.iter().filter(|change| change.second <= second) {
            let side = self.side_of(change.off, players);
            if let Some(slot) = sides[side].iter_mut().find(|(id, _)| *id == change.off) {
                *slot = (change.on, change.second);
            }
        }
        sides
    }

    /// Simulate from the current second to `until`, which must be a stop or full time.
    pub(crate) fn run(&mut self, ctx: &MatchContext<'_>, until: u32) {
        debug_assert!(BOUNDARIES.contains(&until));
        self.segments(ctx, until);
        let Some(mut plans) = self.v2.take() else { return };
        // v2 replays from kick-off with every change so far; it is deterministic and a
        // change only acts from its second, so earlier shots never move.
        self.shots = career::play(ctx, &self.starting, &self.substitutions, &mut plans, until);
        // A knockout level after 90 minutes plays extra time: the record runs on to 120,
        // with its injuries and changes, and v2 replays with them. Changes from 90:00 act
        // only in extra time, so the first 90 minutes, and so extra time itself, stand.
        if until == MATCH_SECONDS && plans.extra_time() {
            self.v2 = Some(plans);
            self.segments(ctx, EXTRA_END);
            plans = self.v2.take().expect("restored above");
            self.shots =
                career::play(ctx, &self.starting, &self.substitutions, &mut plans, EXTRA_END);
        }
        self.v2 = Some(plans);
    }

    fn segments(&mut self, ctx: &MatchContext<'_>, until: u32) {
        while self.second < until {
            let index = BOUNDARIES.partition_point(|&boundary| boundary <= self.second);
            let end = BOUNDARIES[index].min(until);
            self.segment(ctx, index as u16, end);
            self.second = end;
        }
    }

    /// The record's last second: 120 minutes for a knockout that went to extra time.
    pub(crate) fn end(&self) -> u32 {
        if self.v2.as_ref().is_some_and(MatchPlans::extra_time) { EXTRA_END } else { MATCH_SECONDS }
    }

    fn residual(&self, ctx: &MatchContext<'_>, side: usize, segment: u16) -> f64 {
        let ordinal = self.clocks[side].ordinal;
        if ordinal >= SHOT_LIMIT {
            return f64::INFINITY;
        }
        let draw = ctx.rng.draw(MATCH_V1_CLOCK, ctx.id.0, side as u64, segment, ordinal);
        -libm::log(1.0 - unit(draw))
    }

    fn injury_residual(&self, ctx: &MatchContext<'_>, side: usize, segment: u16) -> f64 {
        let ordinal = self.injury_count(ctx, side);
        let channel = INJURY_CHANNEL + side as u64;
        let draw = ctx.rng.draw(MATCH_V1_CLOCK, ctx.id.0, channel, segment, ordinal);
        -libm::log(1.0 - unit(draw))
    }

    fn injury_count(&self, ctx: &MatchContext<'_>, side: usize) -> u32 {
        let team = ctx.teams[side];
        self.injuries
            .iter()
            .filter(|injury| ctx.players[&injury.person].team == team)
            .count() as u32
    }

    /// Players who cannot continue and are still on the pitch.
    fn limping(&self, lineups: &[Vec<(PersonId, u32)>; 2]) -> BTreeSet<PersonId> {
        self.injuries
            .iter()
            .filter(|injury| injury.removed)
            .map(|injury| injury.person)
            .filter(|person| lineups.iter().flatten().any(|(id, _)| id == person))
            .collect()
    }

    fn segment(&mut self, ctx: &MatchContext<'_>, key: u16, end: u32) {
        let start = self.second;
        let mut lineups = self.on_pitch(start, ctx.players);
        let mut score = [0_i32; 2];
        for shot in self.shots.iter().filter(|shot| shot.goal) {
            score[usize::from(shot.team != ctx.teams[0])] += 1;
        }
        // Breakpoints: the AI's windows in this segment, and a forced change for anyone
        // injured earlier who is still on the pitch (this also resumes a paused match).
        let mut pending: Vec<(u32, usize, Change)> = (0..2)
            .filter(|&side| ctx.ai[side])
            .flat_map(|side| {
                ai_windows(ctx, side)
                    .into_iter()
                    .chain(ai_extra_windows(ctx, side))
                    .filter(move |&(second, _)| second >= start && second < end)
                    .map(move |(second, count)| (second, side, Change::Window(count)))
            })
            .collect();
        for person in self.limping(&lineups) {
            pending.push((start, self.side_of(person, ctx.players), Change::Forced(person)));
        }
        pending.sort_unstable();
        let mut residual = [self.residual(ctx, 0, key), self.residual(ctx, 1, key)];
        let mut hurt = [self.injury_residual(ctx, 0, key), self.injury_residual(ctx, 1, key)];
        let mut now = f64::from(start);
        loop {
            while let Some(&(second, side, change)) = pending.first() {
                if f64::from(second) > now {
                    break;
                }
                pending.remove(0);
                match change {
                    Change::Forced(person) => {
                        self.forced_substitute(ctx, side, second, person, &mut lineups);
                    }
                    Change::Window(count) => {
                        self.ai_substitute(ctx, side, second, count, &mut lineups);
                    }
                }
            }
            let at_second = now as u32;
            let epoch = at_second / FATIGUE_EPOCH * FATIGUE_EPOCH;
            let next_break = (epoch + FATIGUE_EPOCH)
                .min(pending.first().map_or(end, |&(second, _, _)| second))
                .min(end);
            let limping = self.limping(&lineups);
            let models = side_models(ctx, &lineups, epoch, &limping);
            let rates = [0, 1].map(|side| {
                if self.v2.is_some() {
                    return 0.0;
                }
                let state = match score[side].cmp(&score[1 - side]) {
                    std::cmp::Ordering::Greater => LEADING_SHOT_RATE,
                    std::cmp::Ordering::Equal => 0.0,
                    std::cmp::Ordering::Less => TRAILING_SHOT_RATE,
                };
                models[side].volume * libm::exp(state) / f64::from(MATCH_SECONDS)
            });
            let exposed = [0, 1].map(|side| injury_exposure(ctx, &lineups[side], epoch, &self.injuries));
            let hazards = exposed.each_ref().map(|players| {
                players.iter().map(|&(_, hazard, _)| hazard).sum::<f64>()
            });
            let waits = [
                residual[0] / rates[0],
                residual[1] / rates[1],
                hurt[0] / hazards[0],
                hurt[1] / hazards[1],
            ];
            let (event, wait) = waits
                .iter()
                .copied()
                .enumerate()
                .fold((0, f64::INFINITY), |best, (index, wait)| {
                    if wait < best.1 { (index, wait) } else { best }
                });
            let limit = f64::from(next_break);
            if now + wait >= limit {
                for side in 0..2 {
                    residual[side] -= (limit - now) * rates[side];
                    hurt[side] -= (limit - now) * hazards[side];
                }
                now = limit;
                if next_break >= end {
                    break;
                }
                continue;
            }
            for side in 0..2 {
                if event != side {
                    residual[side] -= wait * rates[side];
                }
                if event != INJURY_CHANNEL as usize + side {
                    hurt[side] -= wait * hazards[side];
                }
            }
            now += wait;
            if event >= INJURY_CHANNEL as usize {
                let side = event - INJURY_CHANNEL as usize;
                let second = (now as u32).max(1);
                let ordinal = self.injury_count(ctx, side);
                let roll = ctx.rng.draw(MATCH_V1_ROLL, ctx.id.0, side as u64, ROLL_INJURED_PLAYER, ordinal);
                let mut ticket = unit(roll) * hazards[side];
                let &(person, _, load) = exposed[side]
                    .iter()
                    .find(|(_, hazard, _)| {
                        if ticket < *hazard {
                            true
                        } else {
                            ticket -= hazard;
                            false
                        }
                    })
                    .unwrap_or_else(|| exposed[side].last().expect("an injury needs a player"));
                let profile = ctx.readiness[&person].profile;
                let injury = medical::match_injury(ctx.rng, person, ctx.id.0, second, load, &profile);
                self.injuries.push(injury);
                // The change comes at the next whole minute, as play stops for treatment.
                let change = (second / 60 + 1) * 60;
                if injury.removed && change < end {
                    let entry = (change, side, Change::Forced(person));
                    let at = pending.partition_point(|queued| *queued <= entry);
                    pending.insert(at, entry);
                }
                hurt[side] = self.injury_residual(ctx, side, key);
                continue;
            }
            let side = event;
            let second = (now as u32).max(self.clocks[side].second + 1).max(1);
            if second >= next_break {
                // Two shots in one second just before a change of state: drop the later one.
                residual[side] = self.residual(ctx, side, key);
                continue;
            }
            let ordinal = self.clocks[side].ordinal;
            let shot = models[side].shoot(ctx, side, ordinal, second);
            if shot.goal {
                score[side] += 1;
            }
            self.shots.push(shot);
            self.clocks[side] = ShotClock {
                second,
                ordinal: ordinal + 1,
            };
            residual[side] = self.residual(ctx, side, key);
        }
        self.shots.sort_by_key(|shot| (shot.second, shot.team));
    }

    /// What a replacement for `off` costs in ability for not knowing his position: from
    /// v2 rules revision 6, `SLOT_COST` for each unit of missing familiarity with the
    /// position `off` plays (spec 04 §5.5), so a tired right-back makes way for a
    /// full-back rather than any defender. Nothing before it, or on v1.
    fn position_fit<'c>(
        &self,
        ctx: &'c MatchContext<'_>,
        off: PersonId,
    ) -> impl Fn(PersonId) -> f64 + 'c {
        let rules = self.v2.as_ref().map_or(0, MatchPlans::revision);
        let need = (rules >= 6).then(|| positions::profile(ctx.rng, &ctx.players[&off]).primary);
        move |id: PersonId| match need {
            Some(pos) => career::slot_cost(ctx.rng, &ctx.players[&id], pos, rules),
            None => 0.0,
        }
    }

    /// The assistant replaces a player who cannot continue, when the laws allow: like for
    /// like if possible, otherwise the freshest named outfielder.
    fn forced_substitute(
        &mut self,
        ctx: &MatchContext<'_>,
        side: usize,
        second: u32,
        person: PersonId,
        lineups: &mut [Vec<(PersonId, u32)>; 2],
    ) {
        if second > last_forced(second) || !lineups[side].iter().any(|(id, _)| *id == person) {
            return;
        }
        let team = ctx.teams[side];
        let earlier: Vec<_> = self
            .substitutions
            .iter()
            .filter(|change| ctx.players[&change.off].team == team)
            .collect();
        let windows: BTreeSet<_> = earlier
            .iter()
            .map(|change| change.second)
            .filter(|&at| !is_break(at))
            .collect();
        let new_window = !is_break(second) && !windows.contains(&second);
        let (limit, most) = limits(ctx, second);
        if earlier.len() >= limit || (new_window && windows.len() >= most) {
            return;
        }
        let used: BTreeSet<PersonId> = self.starting[side]
            .iter()
            .copied()
            .chain(earlier.iter().map(|c| c.on))
            .collect();
        let position = ctx.players[&person].position;
        let keeper = position == Position::Goalkeeper;
        let fit = self.position_fit(ctx, person);
        let fresh = |id: &PersonId| {
            let player = &ctx.players[id];
            let like = if player.position == position { 1.0 } else { 0.0 };
            like * 10.0 + latent(player.estimate)
                - Readiness::start_fatigue(ctx.readiness[id].reported)
                - fit(*id)
        };
        let on = ctx.benches[side]
            .iter()
            .filter(|id| {
                !used.contains(id)
                    && (ctx.players[*id].position == Position::Goalkeeper) == keeper
            })
            .max_by(|a, b| fresh(a).total_cmp(&fresh(b)).then(b.cmp(a)))
            .copied();
        let Some(on) = on else { return };
        let slot = lineups[side]
            .iter_mut()
            .find(|(id, _)| *id == person)
            .expect("checked above");
        *slot = (on, second);
        self.substitutions.push(Substitution { off: person, on, second });
    }

    fn ai_substitute(
        &mut self,
        ctx: &MatchContext<'_>,
        side: usize,
        second: u32,
        count: usize,
        lineups: &mut [Vec<(PersonId, u32)>; 2],
    ) {
        let team = ctx.teams[side];
        let earlier = || {
            self.substitutions
                .iter()
                .filter(|change| ctx.players[&change.off].team == team)
        };
        let made = earlier().count();
        let windows: BTreeSet<_> = earlier()
            .map(|change| change.second)
            .filter(|&at| !is_break(at))
            .collect();
        let (limit, most) = limits(ctx, second);
        if made >= limit || (!is_break(second) && windows.len() >= most) {
            return;
        }
        // On an older checkpoint the current AI selection can differ from its original XI.
        let mut used: BTreeSet<PersonId> = self.starting[side]
            .iter()
            .copied()
            .chain(earlier().map(|c| c.on))
            .collect();
        let estimate = |id: PersonId| latent(ctx.players[&id].estimate);
        let limping = self.limping(lineups);
        let tiredness = |id: PersonId, entered: u32| {
            let ready = ctx.readiness[&id];
            let hampered = if limping.contains(&id) { LIMPING } else { 0.0 };
            fatigue_penalty(ready.reported, ready.sharpness, minutes_between(entered, second))
                + hampered
        };
        // Planned changes replace starters, or anyone hampered by an injury.
        let mut tired: Vec<(f64, f64, PersonId)> = lineups[side]
            .iter()
            .filter(|(id, entered)| {
                ctx.players[id].position != Position::Goalkeeper
                    && (*entered == 0 || limping.contains(id))
            })
            .map(|&(id, entered)| {
                let penalty = tiredness(id, entered);
                (penalty + position_need(ctx.players[&id].position), penalty, id)
            })
            .collect();
        tired.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.2.cmp(&b.2)));
        let mut changes = 0;
        for (_, penalty, off) in tired {
            if changes == count || made + changes >= limit {
                break;
            }
            let position = ctx.players[&off].position;
            let fit = self.position_fit(ctx, off);
            let fresh = |id: PersonId| {
                estimate(id) - Readiness::start_fatigue(ctx.readiness[&id].reported)
            };
            // Managers accept a bigger drop for fresh legs in attack than in defence.
            let worth = |id: PersonId| {
                fresh(id) >= estimate(off) - penalty - SUB_MARGIN - position_need(position)
            };
            // Of the substitutes worth the change (fresh legs against the tired player,
            // the same call as before positions), the one who knows the position best.
            // Before rules revision 6 `fit` is nothing, so the freshest, as it was.
            let suits = |id: PersonId| fresh(id) - fit(id);
            let on = ctx.benches[side]
                .iter()
                .copied()
                .filter(|&id| {
                    ctx.players[&id].position == position && !used.contains(&id) && worth(id)
                })
                .max_by(|a, b| suits(*a).total_cmp(&suits(*b)).then(b.cmp(a)));
            let Some(on) = on else { continue };
            let slot = lineups[side]
                .iter_mut()
                .find(|(id, _)| *id == off)
                .expect("the tired player is on the pitch");
            *slot = (on, second);
            used.extend([off, on]);
            self.substitutions.push(Substitution { off, on, second });
            changes += 1;
        }
    }

    /// The finished match: every appearance with its minutes, in team order.
    pub(crate) fn finish(mut self, players: &BTreeMap<PersonId, Player>) -> PlayedFixture {
        let injuries = std::mem::take(&mut self.injuries);
        self.substitutions.sort_by_key(|change| change.second);
        let end = self.end();
        let mut appearances = Vec::new();
        for side in 0..2 {
            let mut spells: Vec<(PersonId, u32, u32)> =
                self.starting[side].iter().map(|&id| (id, 0, end)).collect();
            for change in &self.substitutions {
                if let Some(spell) = spells.iter_mut().find(|spell| spell.0 == change.off) {
                    spell.2 = change.second;
                    spells.push((change.on, change.second, end));
                }
            }
            appearances.extend(spells.into_iter().map(|(person, on, off)| Appearance {
                person,
                team: players[&person].team,
                minutes: (minute(off) - minute(on)) as u8,
            }));
        }
        PlayedFixture {
            appearances,
            shots: self.shots,
            substitutions: self.substitutions,
            injuries,
            v2: self.v2,
        }
    }
}

/// Whole minutes for a match second, rounding half up. Stops and AI windows fall on whole
/// minutes, so a team's minutes always sum to 990.
pub(crate) fn minute(second: u32) -> u32 {
    (second + 30) / 60
}

fn minutes_between(from: u32, to: u32) -> f64 {
    f64::from(to.saturating_sub(from)) / 60.0
}

/// In-match fatigue for a player `minutes` into his spell, about 1 at 90 minutes for an
/// average starter (spec 01's `F`).
fn in_match_fatigue(condition: f64, sharpness: f64, minutes: f64) -> f64 {
    let late = ((minutes - 55.0) / 35.0).max(0.0);
    libm::pow(late, 1.2) * Readiness::drain(condition, sharpness)
}

/// Fatigue on the latent scale for a player `minutes` into his spell.
pub(crate) fn fatigue_penalty(condition: f64, sharpness: f64, minutes: f64) -> f64 {
    Readiness::start_fatigue(condition)
        + FATIGUE_AT_NINETY * in_match_fatigue(condition, sharpness, minutes)
}

/// Who is likelier to be taken off for fresh legs (z added to a player's need). Centre
/// backs are rarely changed, wide players and forwards more often (Harper et al.; Hills
/// et al. 2018 review). *Prior.*
fn position_need(position: Position) -> f64 {
    match position {
        Position::Goalkeeper => 0.0,
        Position::Defender => -0.30,
        Position::Midfielder => 0.0,
        Position::Forward => 0.15,
    }
}

/// A queued change inside a segment. Forced changes go before planned ones.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Change {
    Forced(PersonId),
    Window(usize),
}

/// Players who can still be injured, with their hazard per second and load.
fn injury_exposure(
    ctx: &MatchContext<'_>,
    lineup: &[(PersonId, u32)],
    epoch: u32,
    injuries: &[Injury],
) -> Vec<(PersonId, f64, f64)> {
    lineup
        .iter()
        .filter(|(id, _)| !injuries.iter().any(|injury| injury.person == *id))
        .map(|&(id, entered)| {
            let ready = ctx.readiness[&id];
            let fatigue = if ctx.players[&id].position == Position::Goalkeeper {
                0.0
            } else {
                in_match_fatigue(ready.condition, ready.sharpness, minutes_between(entered, epoch))
            };
            let load = medical::in_match_load(ready.risk, fatigue);
            (id, medical::match_hazard(load, &ready.profile), load)
        })
        .collect()
}

/// The staff's live condition estimate (0-100) for a player `minutes` into his spell: the
/// reported kick-off condition less in-match fatigue, about 30 points over a full match.
pub(crate) fn live_condition(ready: &Readiness, minutes: f64) -> u8 {
    let late = ((minutes - 55.0) / 35.0).max(0.0);
    let drop = 25.0 * libm::pow(late, 1.2) * Readiness::drain(ready.reported, ready.sharpness);
    libm::round(ready.reported - drop).clamp(0.0, 100.0) as u8
}

/// Expected fatigue over a full match, used to pick a team: the carried fatigue plus the
/// average in-match fatigue of a 90-minute spell (∫ ((m−55)/35)^1.2 dm / 90 = 35/(2.2·90)).
pub(crate) fn expected_match_penalty(condition: f64, sharpness: f64) -> f64 {
    Readiness::start_fatigue(condition)
        + FATIGUE_AT_NINETY * 35.0 / (2.2 * 90.0) * Readiness::drain(condition, sharpness)
}

/// The breaks that use no substitution window: half-time, and the breaks before and
/// during extra time (IFAB Law 3).
fn is_break(second: u32) -> bool {
    matches!(second, HALF_SECONDS | MATCH_SECONDS | EXTRA_HALF)
}

/// Substitutions and windows allowed by `second`: extra time adds one of each.
fn limits(ctx: &MatchContext<'_>, second: u32) -> (usize, usize) {
    let extra = usize::from(second >= MATCH_SECONDS);
    (ctx.limit + extra, ctx.windows + extra)
}

/// The last second a forced change can come: the 89th minute, or the 119th in extra time.
fn last_forced(second: u32) -> u32 {
    if second >= MATCH_SECONDS { EXTRA_END - 60 } else { LAST_FORCED_MINUTE * 60 }
}

/// An AI side's changes in extra time: one at the break before it, and one more in a
/// window drawn around 105 minutes, each if the side has one left.
fn ai_extra_windows(ctx: &MatchContext<'_>, side: usize) -> Vec<(u32, usize)> {
    if ctx.knockout.is_none() {
        return Vec::new();
    }
    let z = standard_normal(
        ctx.rng.draw(MATCH_V1_META, ctx.id.0, side as u64, META_SUB_EXTRA, 0),
        ctx.rng.draw(MATCH_V1_META, ctx.id.0, side as u64, META_SUB_EXTRA, 1),
    );
    let minute = libm::round(106.0 + 5.0 * z).clamp(96.0, 117.0) as u32;
    vec![(MATCH_SECONDS, 1), (minute * 60, 1)]
}

fn ai_windows(ctx: &MatchContext<'_>, side: usize) -> Vec<(u32, usize)> {
    let mut windows: Vec<(u32, usize)> = AI_WINDOWS
        .iter()
        .enumerate()
        .map(|(index, &(mean, sd, count))| {
            let ordinal = 2 * index as u32;
            let z = standard_normal(
                ctx.rng.draw(MATCH_V1_META, ctx.id.0, side as u64, META_SUB_DEFAULT, ordinal),
                ctx.rng.draw(MATCH_V1_META, ctx.id.0, side as u64, META_SUB_DEFAULT, ordinal + 1),
            );
            let minute = libm::round(mean + sd * z).clamp(46.0, f64::from(LAST_SUB_MINUTE));
            (minute as u32, count)
        })
        .collect();
    windows.sort_unstable();
    let mut merged: Vec<(u32, usize)> = Vec::new();
    for (minute, count) in windows {
        match merged.last().copied() {
            Some((previous, _)) if minute <= previous && previous < LAST_SUB_MINUTE => {
                merged.push((previous + 1, count));
            }
            Some((previous, _)) if minute <= previous => {
                merged.last_mut().expect("checked above").1 += count;
            }
            _ => merged.push((minute, count)),
        }
    }
    merged.into_iter().map(|(minute, count)| (minute * 60, count)).collect()
}

struct SideModel {
    team: TeamId,
    volume: f64,
    attack: f64,
    chance_logit: f64,
    keeper_term: f64,
    shooters: Vec<(PersonId, f64, f64)>,
    total: f64,
}

/// Team composites on the latent scale (z): attack, defence and goalkeeper.
struct TeamStrength {
    attack: f64,
    defence: f64,
    keeper: f64,
}

fn side_models(
    ctx: &MatchContext<'_>,
    lineups: &[Vec<(PersonId, u32)>; 2],
    epoch: u32,
    limping: &BTreeSet<PersonId>,
) -> [SideModel; 2] {
    let effective = |id: PersonId, entered: u32| {
        let player = &ctx.players[&id];
        let z = latent(player.ability) - if limping.contains(&id) { LIMPING } else { 0.0 };
        if player.position == Position::Goalkeeper {
            return z;
        }
        let ready = ctx.readiness[&id];
        z - fatigue_penalty(ready.condition, ready.sharpness, minutes_between(entered, epoch))
    };
    let rated = lineups.each_ref().map(|side| {
        side.iter()
            .map(|&(id, entered)| (&ctx.players[&id], effective(id, entered)))
            .collect::<Vec<_>>()
    });
    let strengths = rated.each_ref().map(|players| strength(players));
    [0, 1].map(|side| {
        let own = &strengths[side];
        let opponent = &strengths[1 - side];
        let edge = own.attack - opponent.defence;
        let home = if side == 0 { 1.0 } else { -1.0 };
        let volume = (SHOTS_PER_TEAM * libm::exp(SHOT_SKILL * edge + SHOT_HOME_EDGE * home))
            .clamp(4.0, 30.0);
        let shooters: Vec<_> = rated[side]
            .iter()
            .map(|&(player, z)| {
                let base = match player.position {
                    Position::Goalkeeper => 0.0,
                    Position::Defender => SHOOTER_BASE[0],
                    Position::Midfielder => SHOOTER_BASE[1],
                    Position::Forward => SHOOTER_BASE[2],
                };
                (player.id, base * libm::exp(SHOOTER_SKILL * z), z)
            })
            .collect();
        SideModel {
            team: ctx.teams[side],
            volume,
            attack: own.attack,
            chance_logit: logit(CHANCE) + CONVERSION_SKILL * edge,
            keeper_term: -KEEPER_SKILL * (opponent.keeper - LEAGUE_MEAN_Z),
            total: shooters.iter().map(|(_, weight, _)| weight).sum(),
            shooters,
        }
    })
}

impl SideModel {
    fn shoot(&self, ctx: &MatchContext<'_>, side: usize, ordinal: u32, second: u32) -> Shot {
        let roll = |kind| ctx.rng.draw(MATCH_V1_ROLL, ctx.id.0, side as u64, kind, ordinal);
        let mut ticket = unit(roll(ROLL_SHOOTER)) * self.total;
        let &(shooter, _, finishing) = self
            .shooters
            .iter()
            .find(|(_, weight, _)| {
                if ticket < *weight {
                    true
                } else {
                    ticket -= weight;
                    false
                }
            })
            .or_else(|| self.shooters.iter().rev().find(|(_, weight, _)| *weight > 0.0))
            .expect("valid lineups have outfield players");
        let quality = self.chance_logit
            + CHANCE_SPREAD * standard_normal(roll(ROLL_XG_NORMAL), roll(ROLL_XG_NORMAL_PAIR));
        let chance = sigmoid(
            quality + FINISHING_SKILL * (finishing - self.attack) + self.keeper_term,
        )
        .clamp(0.01, 0.95);
        let goal = unit(roll(ROLL_OUTCOME)) < chance;
        Shot {
            second,
            team: self.team,
            shooter,
            goal,
            xg_milli: Some(libm::round(1000.0 * sigmoid(quality)).clamp(1.0, 999.0) as u16),
            on_target: Some(goal || unit(roll(ROLL_ON_TARGET)) < ON_TARGET_WHEN_MISSED),
        }
    }
}

fn strength(players: &[(&Player, f64)]) -> TeamStrength {
    let mean = |group: Position| {
        let (sum, count) = players
            .iter()
            .filter(|(player, _)| player.position == group)
            .fold((0.0, 0_u32), |(sum, count), (_, z)| (sum + z, count + 1));
        if count == 0 { -0.8 } else { sum / f64::from(count) }
    };
    let midfield = mean(Position::Midfielder);
    TeamStrength {
        attack: 0.65 * mean(Position::Forward) + 0.35 * midfield,
        defence: 0.75 * mean(Position::Defender) + 0.25 * midfield,
        keeper: mean(Position::Goalkeeper),
    }
}

/// Check a match's lineups, changes, shots and injuries up to `until` against the laws:
/// who can be on the pitch, who may come on, who can shoot and who can be hurt.
#[allow(clippy::too_many_arguments)]
pub(crate) fn check_match(
    players: &BTreeMap<PersonId, Player>,
    teams: [TeamId; 2],
    starting: &[Vec<PersonId>; 2],
    substitutions: &[Substitution],
    shots: &[Shot],
    injuries: &[Injury],
    until: u32,
    (limit, windows): (usize, usize),
) -> bool {
    for (side, eleven) in starting.iter().enumerate() {
        let distinct: BTreeSet<_> = eleven.iter().collect();
        if eleven.len() != 11
            || distinct.len() != 11
            || eleven.iter().any(|id| players.get(id).is_none_or(|p| p.team != teams[side]))
            || eleven
                .iter()
                .filter(|id| players[id].position == Position::Goalkeeper)
                .count()
                != 1
        {
            return false;
        }
    }
    // Spells: (person, side, on, off).
    let mut spells: Vec<(PersonId, usize, u32, u32)> = starting
        .iter()
        .enumerate()
        .flat_map(|(side, ids)| ids.iter().map(move |&id| (id, side, 0, u32::MAX)))
        .collect();
    let mut made = [0_usize; 2];
    let mut stops: [BTreeSet<u32>; 2] = Default::default();
    let mut last = 0;
    for change in substitutions {
        let Some(spell) = spells
            .iter_mut()
            .find(|spell| spell.0 == change.off && spell.3 == u32::MAX)
        else {
            return false;
        };
        let side = spell.1;
        // Every spell lasts at least a minute.
        if change.second <= spell.2 {
            return false;
        }
        spell.3 = change.second;
        let (Some(off), Some(on)) = (players.get(&change.off), players.get(&change.on)) else {
            return false;
        };
        if change.second < last
            || change.second < 60
            || change.second > until.min(last_forced(change.second))
            || change.second % 60 != 0
            || on.team != teams[side]
            || (off.position == Position::Goalkeeper) != (on.position == Position::Goalkeeper)
            || spells.iter().any(|spell| spell.0 == change.on)
        {
            return false;
        }
        last = change.second;
        made[side] += 1;
        if !is_break(change.second) {
            stops[side].insert(change.second);
        }
        spells.push((change.on, side, change.second, u32::MAX));
    }
    // Extra time adds a substitution and a window.
    let extra = usize::from(until > MATCH_SECONDS);
    let (limit, windows) = (limit + extra, windows + extra);
    if made.iter().any(|&count| count > limit) || stops.iter().any(|set| set.len() > windows) {
        return false;
    }
    let on_pitch = |person: PersonId, team: TeamId, second: u32| {
        spells.iter().any(|&(id, side, on, off)| {
            id == person && teams[side] == team && on <= second && second < off
        })
    };
    let hurt: BTreeSet<_> = injuries.iter().map(|injury| injury.person).collect();
    let injuries_valid = hurt.len() == injuries.len()
        && injuries.windows(2).all(|pair| pair[0].second <= pair[1].second)
        && injuries.iter().all(|injury| {
            injury.second > 0
                && injury.second < until
                && injury.days > 0
                && players
                    .get(&injury.person)
                    .is_some_and(|player| on_pitch(injury.person, player.team, injury.second))
        });
    injuries_valid
        && shots.windows(2).all(|pair| (pair[0].second, pair[0].team) < (pair[1].second, pair[1].team))
        && shots.iter().all(|shot| {
            shot.second > 0
                && shot.second < until
                && shot.xg_milli.is_none_or(|xg| (1..=999).contains(&xg))
                && (!shot.goal || shot.on_target != Some(false))
                && on_pitch(shot.shooter, shot.team, shot.second)
        })
}

pub(crate) fn unit(random: u64) -> f64 {
    (random >> 11) as f64 * (1.0 / ((1_u64 << 53) as f64))
}

/// A standard normal (Box-Muller) from two raw draws.
pub(crate) fn standard_normal(first: u64, second: u64) -> f64 {
    libm::sqrt(-2.0 * libm::log(1.0 - unit(first)))
        * libm::cos(std::f64::consts::TAU * unit(second))
}

/// Display rating (1-20) to the latent scale.
pub(crate) fn latent(display: u8) -> f64 {
    (f64::from(display) - 10.5) / 3.0
}

pub(crate) fn display(value: f64) -> u8 {
    libm::round(value).clamp(1.0, 20.0) as u8
}

fn logit(probability: f64) -> f64 {
    libm::log(probability / (1.0 - probability))
}

pub(crate) fn sigmoid(value: f64) -> f64 {
    1.0 / (1.0 + libm::exp(-value))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rebuilt_bench_cannot_send_on_a_checkpoint_starter() {
        let [off, starter, substitute] = [PersonId(1), PersonId(2), PersonId(3)];
        let team = TeamId(1);
        let players = [(off, 12), (starter, 18), (substitute, 13)]
            .into_iter()
            .map(|(id, estimate)| {
                (id, Player {
                    id,
                    team,
                    name: id.0.to_string(),
                    position: Position::Forward,
                    estimate,
                    estimated_at: crate::SimInstant::from_seconds(0),
                    ability: estimate,
                    seeded: None,
                    origin: None,
                joined: None,
                })
            })
            .collect();
        let fit = Readiness {
            condition: 100.0, sharpness: 100.0, reported: 100.0, risk: 1.0,
            profile: medical::Profile::NEUTRAL, confidence: 0.0,
        };
        let readiness = [(off, Readiness { reported: 60.0, ..fit }), (starter, fit), (substitute, fit)].into();
        let ctx = MatchContext {
            id: EventId(1),
            teams: [team, TeamId(2)],
            players: &players,
            readiness: &readiness,
            benches: [vec![starter, substitute], vec![]],
            ai: [true, false],
            limit: 5,
            windows: 3,
            cards: false,
            loads: false,
            knockout: None,
            rng: &WorldRng::new(1),
        };
        for forced in [false, true] {
            let mut paused = MatchCheckpoint::kick_off(ctx.id, [vec![off, starter], vec![]], None);
            let second = STOPS[1];
            let mut lineups = paused.on_pitch(second, &players);
            if forced {
                paused.forced_substitute(&ctx, 0, second, off, &mut lineups);
            } else {
                paused.ai_substitute(&ctx, 0, second, 1, &mut lineups);
            }
            assert_eq!(paused.substitutions, [Substitution { off, on: substitute, second }]);
        }
    }
}
