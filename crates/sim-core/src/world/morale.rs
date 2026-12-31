//! Morale in a career (spec 04 §5.13-§5.14; `crate::morale`). Replayed from the club's
//! saved matches whenever it is asked for, so nothing new is stored.

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};

use serde::{Deserialize, Serialize};

use super::{EventKind, Score, World, WorldError, kickoff};
use crate::{
    PersonId, Player, Position, SimInstant, TeamId,
    condition::History,
    matchday::MatchdayState,
    morale::{self, Match, Role, State, Traits},
    positions::{self, Pos},
    report,
    rules::{RuleId, RulePayload, RuleRow},
};

/// The morale rule's model for new careers. 1: confidence's bounded execution effect at
/// kick-off (rules revision 17). 2: model 2's playing-time slope and requests (spec 04
/// §5.14); model 1 careers keep spec 04's slope, so their matches replay unchanged. 3:
/// conversations and promises (spec 04 §5.15-§5.16), the AI managers' answers to their
/// players' requests, and a 400-day replay window.
pub const MODEL: u8 = 3;

/// The players-subsystem stream for morale draws (requests).
const MORALE: u16 = 0x0407;

/// A player's morale as the CLI shows it (staff view; the states are truth for testing,
/// as `attributes` is).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MoraleView {
    pub person: PersonId,
    pub name: String,
    pub position: Position,
    pub role: Role,
    #[serde(flatten)]
    pub state: State,
    /// The execution shift his confidence would carry into a match kicking off now (skill
    /// z, `morale::exec_shift`), with the morale rule; `None` without it.
    pub execution: Option<f64>,
    /// The requests he has made (morale model 2), oldest first.
    pub requests: Vec<morale::Request>,
    /// Conversations as they landed, and the promises made to him (model 3).
    pub heard: Vec<morale::Heard>,
    pub promises: Vec<morale::Promised>,
}

/// What a conversation started with (`World::talk`).
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TalkReceipt {
    pub person: PersonId,
    pub name: String,
    pub topic: crate::talk::Topic,
    /// What he says back: his reason, not the numbers (spec 04 §5.16).
    pub reply: String,
    /// The staff's view of a promise's chance, 0-1 (below 0.6 they warn you).
    pub feasibility: Option<f64>,
    /// When it lands: his next weekly review.
    pub review: SimInstant,
    /// Past the weekly budget of effective talks: it counts for less.
    #[serde(default)]
    pub over_budget: bool,
}

/// Whether the manager's `k`th conversation lands past his weekly budget: more than
/// `morale::TALK_BUDGET` of his conversations land at the same review before it.
fn over_budget(talks: &[crate::talk::Spoken], k: usize) -> bool {
    let review = morale::next_monday(talks[k].at);
    talks[..k].iter().filter(|t| morale::next_monday(t.at) == review).count() >= morale::TALK_BUDGET
}

/// His reason, in his words (spec 04 §5.16's reason-based reactions).
fn reply(topic: crate::talk::Topic, state: &State) -> String {
    use crate::talk::Topic;
    match topic {
        Topic::PlayingTime => match state.share {
            Some(share) => format!(
                "Minutes: I've played {:.0}% of the minutes I was fit for lately, and I expected about {:.0}%.",
                100.0 * share,
                100.0 * state.expected
            ),
            None => "Minutes: I want to know where I stand when I'm fit.".to_string(),
        },
        Topic::Transfer => "I asked to leave. I want to know what happens now.".to_string(),
        Topic::Confidence => "I haven't been at my best lately.".to_string(),
        Topic::General if state.happiness > 0.2 => "All good, boss.".to_string(),
        Topic::General => "Things could be better, but I'm getting on with it.".to_string(),
    }
}

/// `roles`, kept until the squad, the staff's estimates of it or its shape change: the
/// same question before every match, and the staff weigh each player in each slot for it.
fn remembered_roles(
    rng: &crate::rng::WorldRng,
    squad: &[&Player],
    formation: crate::v2::Formation,
    model: u8,
    young: impl Fn(&Player) -> bool,
) -> std::sync::Arc<BTreeMap<PersonId, Role>> {
    type Memo = std::collections::HashMap<u64, std::sync::Arc<BTreeMap<PersonId, Role>>>;
    thread_local! {
        static ROLES: std::cell::RefCell<Memo> = Default::default();
    }
    let mut hasher = std::hash::DefaultHasher::new();
    let h = &mut hasher;
    // The world, then everything `roles` reads of each player.
    rng.stream(MORALE, u64::MAX, 0, 0).draw(0).hash(h);
    (formation.label(), model).hash(h);
    for player in squad {
        (player.id.0, player.position as u8, player.origin().0, player.estimate, player.ability, young(player)).hash(h);
        let Some(seeded) = &player.seeded else {
            false.hash(h);
            continue;
        };
        let attributes = &seeded.attributes;
        for value in attributes.tech.iter()
            .chain(&attributes.mental)
            .chain(&attributes.phys)
            .chain(attributes.gk.iter().flatten())
            .chain([&attributes.height_z, &attributes.weight_kg])
            .chain(&seeded.familiarity.0)
        {
            value.to_bits().hash(h);
        }
        (attributes.foot as u8, attributes.weak_foot, seeded.primary as u8).hash(h);
    }
    let key = hasher.finish();
    if let Some(known) = ROLES.with_borrow(|memo| memo.get(&key).cloned()) {
        return known;
    }
    let drawn = std::sync::Arc::new(roles(rng, squad, formation, model, young));
    ROLES.with_borrow_mut(|memo| {
        if memo.len() >= 1 << 10 {
            memo.clear();
        }
        memo.insert(key, drawn.clone());
    });
    drawn
}

/// Roles from the club's depth chart (spec 04 §5.13(a), "inferred from the club's depth
/// chart if unset"): the staff's best XI for the house shape with everyone fit
/// (`career::best_xi` on their estimates, as they pick a side) are key players if in the
/// stronger half of it by estimate and first team otherwise; the next `ROTATION`
/// outfielders by estimate are rotation, and the rest backups, or prospects under 21.
/// Keepers outside the XI are backups. From morale model 2 a player outside the first
/// `SQUAD` by the staff's depth chart is a reserve: real squads carry 28-35 players, and
/// the league registers 25 seniors, so its academy and fringe players expect no league
/// minutes (they made two-thirds of real squads' requests before).
pub(crate) fn roles(
    rng: &crate::rng::WorldRng,
    squad: &[&Player],
    formation: crate::v2::Formation,
    model: u8,
    young: impl Fn(&Player) -> bool,
) -> BTreeMap<PersonId, Role> {
    let xi = crate::v2::career::best_xi(rng, squad, formation, crate::v2::career::SLOT_FIT_RULES, |pl| {
        (f64::from(pl.estimate) - 10.5) / 3.0
    });
    let mut starters: Vec<&Player> = squad.iter().copied().filter(|pl| xi.contains(&pl.id)).collect();
    starters.sort_by(|a, b| b.estimate.cmp(&a.estimate).then(a.id.cmp(&b.id)));
    let mut rest: Vec<&Player> = squad.iter().copied().filter(|pl| !xi.contains(&pl.id)).collect();
    rest.sort_by(|a, b| b.estimate.cmp(&a.estimate).then(a.id.cmp(&b.id)));
    let mut roles = BTreeMap::new();
    for (rank, player) in starters.iter().enumerate() {
        roles.insert(player.id, if rank < starters.len().div_ceil(2) { Role::Key } else { Role::FirstTeam });
    }
    let mut outfield = 0;
    for (depth, player) in rest.into_iter().enumerate() {
        let keeper = player.position == Position::Goalkeeper;
        let role = if model >= 2 && starters.len() + depth >= SQUAD {
            Role::Reserve
        } else if young(player) {
            Role::Prospect
        } else if !keeper && outfield < ROTATION {
            Role::Rotation
        } else {
            Role::Backup
        };
        outfield += usize::from(!keeper);
        roles.insert(player.id, role);
    }
    roles
}

/// Squad players in the rotation: a bench's outfielders. Measured on generated squads,
/// the six outfielders after the XI get 0.43-0.19 of their available minutes in a
/// league-only season and the rest about 0.1 (spec 04 §5.13(a) leaves the count to the
/// depth chart).
const ROTATION: usize = 6;

/// The senior squad a club registers (Premier League: 25), for morale model 2's reserves.
const SQUAD: usize = 25;

/// What morale is replayed from for one player: his traits, standing and the club's
/// matches as he saw them.
pub(crate) struct Inputs<'a> {
    pub player: &'a Player,
    /// The career's morale model (`MODEL` for careers without the rule: display only).
    pub model: u8,
    pub traits: Traits,
    pub young: bool,
    pub keeper: bool,
    pub role: Role,
    pub matches: Vec<Match>,
    /// The manager's conversations with him, in order (managed club, model 3).
    pub talks: Vec<morale::Talk>,
    /// What his manager told the press while he had the club.
    pub press: Vec<morale::Quote>,
    /// From each moment, whether the assistant answers his requests (while his club is
    /// an AI club's), in order.
    pub assistant: Vec<(SimInstant, bool)>,
    /// When he arrived at this club, if after the career started: his morale is replayed
    /// from then.
    pub arrived: Option<SimInstant>,
}

impl Inputs<'_> {
    pub fn run(&self, rng: &crate::rng::WorldRng, start: SimInstant, at: SimInstant) -> State {
        self.replay(rng, start, at).state
    }

    /// His morale and the requests he made from `start` to `at`.
    pub fn replay(&self, rng: &crate::rng::WorldRng, start: SimInstant, at: SimInstant) -> morale::Replay {
        let id = self.player.id.0;
        let draw = |kind: u16, day: i64| rng.stream(MORALE, id, day as u64, kind).unit(0);
        let start = self.arrived.map_or(start, |arrived| start.max(arrived)).min(at);
        morale::replay(
            self.traits,
            self.young,
            self.keeper,
            self.role,
            &self.matches,
            start,
            at,
            self.model,
            &self.talks,
            &self.press,
            &|monday| {
                let k = self.assistant.partition_point(|&(from, _)| from <= monday);
                self.assistant[k.saturating_sub(1)].1
            },
            &draw,
        )
    }
}

impl World {
    /// When the morale rule took effect and its model, for careers created with it.
    pub fn morale_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Morale { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// The morale model this career replays under: its rule's, or the newest for careers
    /// without the rule (display only, so nothing played depends on it).
    pub(crate) fn morale_model(&self) -> u8 {
        self.morale_rule().map_or(MODEL, |(_, model)| model)
    }

    /// Let confidence touch execution in a new career, before its first match.
    pub fn enable_morale(&mut self) -> Result<(), WorldError> {
        if self.morale_rule().is_some() {
            return Ok(());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if !state.played.is_empty() {
            return Err(WorldError::InvalidSeed(
                "the morale rule can only be switched on for a new career".into(),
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
            payload: RulePayload::Morale { model: MODEL },
        });
        self.rules = crate::rules::RuleSet::new(rows)
            .map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// Each player's confidence shift at kick-off `at` for `teams` (spec 04 §5.13's
    /// bounded execution effect), from the matches `state` holds before it and `history`,
    /// the appearances before it: what the match is simulated and replayed with.
    pub(crate) fn confidence_shifts(
        &self,
        state: &MatchdayState,
        teams: &[TeamId],
        at: SimInstant,
        history: &History,
    ) -> BTreeMap<PersonId, f64> {
        let mut shifts = BTreeMap::new();
        for &team in teams {
            let (start, inputs) = self.morale_inputs_at(state, team, at, history);
            for input in &inputs {
                let confidence = input.run(&self.rng, start, at).confidence;
                let shift = morale::exec_shift(confidence, input.traits.pressure);
                shifts.insert(input.player.id, shift);
            }
        }
        shifts
    }

    /// Talk to one of the managed club's players now (morale model 3; spec 04 §5.15-§5.16).
    /// The topic is set by his situation, and the effect lands at his next weekly review,
    /// so the receipt carries only what he says back.
    pub fn talk(
        &mut self,
        person: PersonId,
        intent: crate::talk::Intent,
        tone: crate::talk::Tone,
        promise: Option<crate::talk::Promise>,
    ) -> Result<TalkReceipt, WorldError> {
        let invalid = |message: &str| Err(WorldError::InvalidTalk(message.to_string()));
        if self.morale_model() < 3 {
            return invalid("conversations need morale model 3: start a new career");
        }
        let managed = self.managed_now()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(player) = state.players.get(&person).filter(|p| p.team == managed) else {
            return invalid("talk to a player at your own club");
        };
        match (intent, promise) {
            (crate::talk::Intent::Promise, None) => return invalid("say what you promise (--promise STARTS/MATCHES)"),
            (crate::talk::Intent::Promise, Some(crate::talk::Promise::Starts { starts, matches }))
                if starts == 0 || starts > matches || matches > 10 =>
            {
                return invalid("promise between 1 and 10 starts, no more than the matches");
            }
            (crate::talk::Intent::Promise, _) => {}
            (_, Some(_)) => return invalid("only a promise carries a promise"),
            _ => {}
        }
        let today = self.now.seconds().div_euclid(86_400);
        if state.talks.iter().any(|t| t.person == person && t.at.seconds().div_euclid(86_400) == today) {
            return invalid("you have already spoken to him today");
        }
        let (start, inputs) = self.morale_inputs(managed)?;
        let input = inputs.iter().find(|input| input.player.id == person).expect("a squad player");
        let replay = input.replay(&self.rng, start, self.now);
        let open = replay.promises.iter().filter(|p| p.standing == morale::Standing::Open).count();
        if promise.is_some() && open >= 2 {
            return invalid("he already holds two open promises");
        }
        let feasibility = promise.map(|p| morale::feasibility(p, replay.state.expected));
        let topic = morale::topic(&replay.state, &replay.requests);
        let reply = reply(topic, &replay.state);
        let name = player.name.clone();
        let review = morale::next_monday(self.now);
        let state = self.matchday.as_mut().ok_or(WorldError::NoMatchday)?;
        state.talks.push(crate::talk::Spoken { at: self.now, person, intent, tone, promise, topic: Some(topic) });
        let over_budget = over_budget(&state.talks, state.talks.len() - 1);
        Ok(TalkReceipt { person, name, topic, reply, feasibility, review, over_budget })
    }

    /// Each of the club's players' morale now (morale model 1: display only).
    /// `club` is a club code; the managed club by default.
    pub fn morale(&self, club: Option<&str>) -> Result<Vec<MoraleView>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let team = match club {
            None => state.managed_at(self.now).unwrap_or(state.managed),
            Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))
                .ok_or_else(|| WorldError::UnknownClub(code.to_string()))?
                .id,
        };
        let (start, inputs) = self.morale_inputs(team)?;
        let rule = self.morale_rule().is_some();
        Ok(inputs.iter().map(|input| {
            let morale::Replay { state, requests, heard, promises } =
                input.replay(&self.rng, start, self.now);
            MoraleView {
                requests,
                heard,
                promises,
                person: input.player.id,
                name: input.player.name.clone(),
                position: input.player.position,
                role: input.role,
                execution: rule
                    .then(|| morale::exec_shift(state.confidence, input.traits.pressure)),
                state,
            }
        }).collect())
    }

    /// The morale inputs of every player at `team` now, and the moment the replay starts.
    pub(crate) fn morale_inputs(
        &self,
        team: TeamId,
    ) -> Result<(SimInstant, Vec<Inputs<'_>>), WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        Ok(self.morale_inputs_at(state, team, self.now, &self.history()))
    }

    /// The morale inputs of every player at `team` in `state` at `at`, from the club's
    /// matches that kicked off before it, and the moment the replay starts.
    pub(crate) fn morale_inputs_at<'s>(
        &self,
        state: &'s MatchdayState,
        team: TeamId,
        at: SimInstant,
        history: &History,
    ) -> (SimInstant, Vec<Inputs<'s>>) {
        let now = at;
        let model = self.morale_model();
        let squad: Vec<&Player> = state.players.values().filter(|player| player.team == team).collect();
        // A week before the club's first fixture: the calendar can open with events at
        // the epoch.
        let start = self.calendar.iter()
            .find(|event| matches!(event.kind, EventKind::Fixture(f) if f.home == team || f.away == team))
            .map_or(now, |event| SimInstant::from_seconds(event.at.seconds() - 7 * 86_400))
            .min(now);
        let age = |player: &Player| self.start_age(player)
            + (now.seconds() - start.seconds()) as f64 / (365.25 * 86_400.0);
        let formation = crate::v2::career::house_formation(&self.rng, team);
        let roles = remembered_roles(&self.rng, &squad, formation, model, |player| age(player) < 21.0);
        let quality = |players: &[PersonId]| -> f64 {
            let total: f64 = players.iter()
                .filter_map(|&id| state.person(id))
                .map(|player| (f64::from(player.estimate) - 10.5) / 3.0)
                .sum();
            total / players.len().max(1) as f64
        };
        // The club's matches so far, with every player's part in each.
        // The squad's moves, once: `MatchdayState::team_at` walks them all for each answer.
        let mut moves: BTreeMap<PersonId, Vec<&crate::matchday::Move>> = squad.iter().map(|p| (p.id, Vec::new())).collect();
        for change in &state.moves {
            if let Some(his) = moves.get_mut(&change.person) {
                his.push(change);
            }
        }
        let here = |player: &Player, at: SimInstant| {
            let his = &moves[&player.id];
            let club = his.get(his.partition_point(|change| change.at <= at)).map_or(player.team, |next| next.from);
            club == team && player.joined.is_none_or(|joined| joined.at <= at)
        };
        let mut games: BTreeMap<PersonId, Vec<Match>> = BTreeMap::new();
        for event in &self.calendar {
            let EventKind::Fixture(fixture) = event.kind else { continue };
            if ![fixture.home, fixture.away].contains(&team) {
                continue;
            }
            let Some(played) = state.played.get(&event.id) else { continue };
            let at = kickoff(event.at);
            if at >= now {
                continue;
            }
            // A player who joined later has no part in the club's earlier matches.
            let squad: Vec<&Player> = squad.iter().copied().filter(|player| here(player, at)).collect();
            if squad.is_empty() {
                continue;
            }
            let teams = [fixture.home, fixture.away];
            let starting = played.starting(teams);
            let home = fixture.home == team;
            let (ours, theirs) = if home { (0, 1) } else { (1, 0) };
            let score = Score::from_shots(fixture, &played.shots);
            let (scored, conceded) = if home { (score.home, score.away) } else { (score.away, score.home) };
            let points = match scored.cmp(&conceded) {
                std::cmp::Ordering::Greater => 3.0,
                std::cmp::Ordering::Equal => 1.0,
                std::cmp::Ordering::Less => 0.0,
            };
            let expected = morale::expected_points(quality(&starting[ours]), quality(&starting[theirs]), home);
            let people = state.people(played.appearances.iter().map(|a| a.person));
            let summary = report::summarise(&people, teams, &starting, &played.substitutions, &played.shots, played.end());
            let lines: BTreeMap<PersonId, &report::PlayerMatch> = summary.players.iter().map(|line| (line.person, line)).collect();
            for player in &squad {
                let line = lines.get(&player.id);
                let minutes = line.map_or(0, |line| line.minutes.min(120) as u16);
                let injured_here = played.injuries.iter().any(|injury| injury.person == player.id);
                let hooked = played.substitutions.iter()
                    .any(|change| change.off == player.id && change.second < 3_600 && !injured_here);
                let available = minutes > 0
                    || (history.injury(player.id, at, &self.rng).is_none() && !history.is_suspended(player.id, team, at));
                games.entry(player.id).or_default().push(Match {
                    kickoff: at,
                    available,
                    minutes,
                    started: starting[ours].contains(&player.id),
                    hooked,
                    scored: line.is_some_and(|line| line.goals > 0),
                    grade: line.and_then(|line| line.grade),
                    points,
                    expected,
                    cup: crate::league::is_cup(event.id),
                });
            }
        }
        // The club was the manager's while he had it: his talks count, and the assistant
        // answers requests only while it wasn't.
        let mut spells = vec![(SimInstant::from_seconds(i64::MIN / 2), Some(state.managed))];
        spells.extend(state.spells.iter().copied());
        let assistant: Vec<(SimInstant, bool)> = spells.iter().map(|&(from, club)| (from, club != Some(team))).collect();
        let managed = assistant.iter().any(|&(_, ai)| !ai);
        let press = if managed { World::said_to_players(state, team) } else { Vec::new() };
        (start, squad.iter().map(|player| {
            let traits = self.personality(player);
            let talks = if managed {
                state.talks.iter()
                    .enumerate()
                    .filter(|(_, spoken)| {
                        spoken.person == player.id && spoken.at <= now && state.managed_at(spoken.at) == Some(team)
                    })
                    .map(|(k, spoken)| morale::Talk {
                        at: spoken.at,
                        intent: spoken.intent,
                        tone: spoken.tone,
                        promise: spoken.promise,
                        topic: spoken.topic,
                        over_budget: over_budget(&state.talks, k),
                    })
                    .collect()
            } else {
                Vec::new()
            };
            // A signing or a graduate arrived at the club during the career.
            let arrived = state.moves.iter().rev()
                .find(|change| change.person == player.id && change.to == team && change.at <= now)
                .map(|change| change.at)
                .or(player.joined.map(|joined| joined.at));
            Inputs {
                player,
                model,
                talks,
                press: press.iter().map(|(monday, week)| morale::Quote {
                    monday: *monday, squad: week.squad, his: week.people.get(&player.id).copied().unwrap_or(0.0),
                }).collect(),
                assistant: assistant.clone(),
                arrived,
                traits: Traits {
                    ambition: traits.ambition,
                    loyalty: traits.loyalty,
                    pressure: traits.pressure,
                    professionalism: traits.professionalism,
                    temperament: traits.temperament,
                },
                young: age(player) < 20.0,
                keeper: player.position == Position::Goalkeeper,
                role: roles[&player.id],
                matches: games.remove(&player.id).unwrap_or_default(),
            }
        }).collect())
    }

    /// A player's hidden personality: stored with real squads, drawn from the seed for
    /// generated players.
    pub(crate) fn personality(&self, player: &Player) -> crate::hidden::Traits {
        if let Some(hidden) = player.seeded.as_ref().and_then(|s| s.simulated.as_ref()) {
            return hidden.traits.clone();
        }
        let primary: Pos = positions::profile(&self.rng, player).primary;
        crate::hidden::traits(self.seed, player.id, self.drawn_age(player), primary)
    }
}

#[cfg(test)]
mod tests {
    use crate::{EventKind, Systems, Until, WorkerCount, v2::career::MatchEngine, world::World};

    /// New v2 careers let confidence touch execution under rules revision 17; every match
    /// replays to its saved shots, with development changing the players between them,
    /// and the shifts stay within spec 04 §5.13's ±0.10.
    #[test]
    fn confidence_plays_under_rules_17_and_replays() {
        assert!(Systems::new_career(MatchEngine::V2).morale);
        assert!(!Systems::new_career(MatchEngine::V1).morale);
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world =
            World::new_league(crate::PREMIER_LEAGUE, 4, managed, MatchEngine::V2).unwrap();
        let systems = Systems { development: true, ..Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        assert!(world.morale_rule().is_some());
        for _ in 0..8 {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
        }
        let state = world.matchday().unwrap();
        let played: Vec<_> = world.calendar().iter()
            .filter(|event| matches!(event.kind, EventKind::Fixture(_)))
            .filter(|event| state.played.contains_key(&event.id))
            .collect();
        assert!(played.len() > 30, "{} matches", played.len());
        for event in played.iter().rev().take(12) {
            let plans = state.played[&event.id].v2.as_ref().expect("a v2 match");
            assert_eq!(plans.revision(), crate::v2::MORALE_RULES);
            assert!(world.match_feed(event.id).unwrap().is_some(), "{:?} replays", event.id);
        }
        let last = played.last().expect("a match");
        let EventKind::Fixture(fixture) = last.kind else { unreachable!() };
        let at = super::super::kickoff(last.at);
        let history = world.history_before(Some(last.at));
        let shifts = world.confidence_shifts(state, &[fixture.home, fixture.away], at, &history);
        assert!(shifts.values().all(|z| z.abs() <= 0.10));
        assert!(shifts.values().filter(|z| z.abs() > 0.01).count() > 5, "{shifts:?}");
    }
}
