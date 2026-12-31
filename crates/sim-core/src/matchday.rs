use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

/// A moment before any career: when a manager's first spell began.
pub(crate) const BEFORE: SimInstant = SimInstant::from_seconds(i64::MIN / 2);

use crate::{
    EventId, Fixture, LeagueSource, Score, SimInstant, TeamId, WorldError,
    condition::Readiness,
    engine::{
        self, HALF_SECONDS, LEAGUE_MEAN_Z, MATCH_SECONDS, MatchCheckpoint, MatchContext, STOPS,
        display, expected_match_penalty, latent,
    },
    medical::{Injury, InjuryKind},
    names::NameGenerator,
    report::{PlayerMatch, TeamStats},
    rng::WorldRng,
    v2::{
        MatchInput, MatchOutput, Plan, Takers,
        career::{self, MatchEngine, MatchPlans},
        feed::MatchFeed,
    },
};

/// 3 goalkeepers, 6 defenders, 6 midfielders, 6 forwards.
const SQUAD_SIZE: usize = 21;
const PACK_FILL: u16 = 0x0806;
const PACK_FILL_ABILITY: u16 = 2;
const PACK_FILL_ESTIMATE: u16 = 3;

// Generated squads (spec 04 M1) on the world latent scale: display = 10.5 + 3z.
// *Prior* values; QUALITY_PER_GOAL_DIFFERENCE is tuned with `sim-cli calibrate` so a
// club's simulated goal difference per game tracks its pre-season prior one-for-one.
/// Club quality shift (z) per goal of expected goal difference per game.
const QUALITY_PER_GOAL_DIFFERENCE: f64 = 0.70;
/// Spread of players around their club and depth slot (z).
const PLAYER_SPREAD_Z: f64 = 0.35;
/// Depth offsets (z) by slot within each position group: first choices are stronger.
const KEEPER_DEPTH: [f64; 3] = [0.30, -0.15, -0.55];
const OUTFIELD_DEPTH: [f64; 6] = [0.30, 0.18, 0.06, -0.06, -0.18, -0.30];
/// SD (display points) of the club's own estimate around a player's true ability.
pub(crate) const OWN_ESTIMATE_NOISE: f64 = 0.6;
/// Selection stickiness (spec 06 §5.17 `ω_cont`, z): a player who started the club's last
/// match keeps his place unless someone is clearly better or fresher.
const CONTINUITY: f64 = 0.05;
/// The staff's shape before clubs had their own (defenders, midfielders, forwards): v1
/// seasons, the managed club without a plan, and v2 matches before rules revision 3.
pub(crate) const M1_SHAPE: [usize; 3] = [4, 3, 3];

/// What the staff pick an XI for: the units of a shape, or (from engine rules revision 6)
/// a formation's positions.
#[derive(Clone, Copy, Debug)]
pub(crate) enum StaffShape {
    Units([usize; 3]),
    /// A formation, and the rules revision the staff pick under (`career::slot_cost`).
    Slots(crate::v2::Formation, u8),
}
/// Named substitutes kept for each outfield unit before the best of the rest: benches
/// lean to attackers, the players most often changed.
const BENCH_COVER: [(Position, usize); 3] = [
    (Position::Defender, 2),
    (Position::Midfielder, 2),
    (Position::Forward, 3),
];

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct PersonId(pub u64);

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Club {
    pub id: TeamId,
    pub name: String,
    pub short_name: String,
    pub code: String,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Position {
    #[serde(rename = "GK")]
    Goalkeeper,
    #[serde(rename = "DEF")]
    Defender,
    #[serde(rename = "MID")]
    Midfielder,
    #[serde(rename = "FWD")]
    Forward,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct Player {
    pub id: PersonId,
    pub team: TeamId,
    pub name: String,
    pub position: Position,
    pub estimate: u8,
    pub estimated_at: SimInstant,
    pub ability: u8,
    /// Stored attributes and positions for a player seeded from a source (spec 04 §5.3);
    /// `None` for a generated player, whose attributes come from the world seed.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seeded: Option<Box<crate::attributes::SeededPlayer>>,
    /// The club he was generated for, once he has moved (`Move`), even back to it:
    /// generated positions and attributes are drawn by it. `None` until his first move.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<TeamId>,
    /// For a player created after the career started (a youth intake or a signing from
    /// outside the league): when, and his ability and estimate then. `None` for the
    /// opening squads. Before it he is in no squad (`team_at`, `as_of`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub joined: Option<Joined>,
}

/// When a player created during a career joined it, and what he was then. His first club
/// is `Player::origin`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Deserialize, Serialize)]
pub struct Joined {
    pub at: SimInstant,
    pub ability: u8,
    pub estimate: u8,
}

impl Player {
    /// The club he was generated for.
    pub fn origin(&self) -> TeamId {
        self.origin.unwrap_or(self.team)
    }
}

/// A player leaving one club's squad for another's, or for none (`TeamId::NONE`, a free
/// agent), from `at`. A move is a stored fact: every squad before it is as it was.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Move {
    pub person: PersonId,
    pub at: SimInstant,
    pub from: TeamId,
    pub to: TeamId,
}

/// A real player for a new career: his name, seeded record and `latent`, his level on the
/// scale generated players' abilities are drawn on (`ea::LevelScale::generated`).
#[derive(Clone, Debug)]
pub struct RealPlayer {
    pub name: String,
    pub latent: f64,
    pub seeded: crate::attributes::SeededPlayer,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Lineup {
    pub starters: Vec<PersonId>,
    pub bench: Vec<PersonId>,
}

impl Lineup {
    pub fn sort_by_player_id(&mut self) {
        self.starters.sort_unstable();
        self.bench.sort_unstable();
    }
}

#[derive(Clone, Debug, Deserialize, Serialize)]
pub struct SubmittedLineup {
    pub at: SimInstant,
    pub lineup: Lineup,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Appearance {
    pub person: PersonId,
    pub team: TeamId,
    pub minutes: u8,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Shot {
    pub second: u32,
    pub team: TeamId,
    pub shooter: PersonId,
    pub goal: bool,
    /// Pre-shot chance quality in thousandths (spec 02: before finisher and keeper).
    /// `None` for shots saved before the engine recorded chance quality.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub xg_milli: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub on_target: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PlayedFixture {
    pub appearances: Vec<Appearance>,
    pub shots: Vec<Shot>,
    /// Both sides' changes in time order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub substitutions: Vec<Substitution>,
    /// Injuries in time order (schema 7). Earlier matches have none.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub injuries: Vec<Injury>,
    /// The plans a v2 match was played with (schema 8); `None` for v1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub v2: Option<MatchPlans>,
}

impl PlayedFixture {
    pub fn score(&self, fixture: Fixture) -> Score {
        Score::from_shots(fixture, &self.shots)
    }

    /// The record's last second: 120 minutes after extra time, otherwise 90.
    pub fn end(&self) -> u32 {
        if self.v2.as_ref().is_some_and(MatchPlans::extra_time) {
            crate::engine::EXTRA_END
        } else {
            MATCH_SECONDS
        }
    }

    /// The side that won a knockout tie in this match (M4a D3a), with extra time and the
    /// shootout; `None` for a league match or a first leg.
    pub fn knockout(&self) -> Option<career::Decided> {
        self.v2.as_ref().and_then(|plans| plans.knockout)
    }

    /// Starting elevens: every appearance that did not come off the bench, in saved order.
    pub(crate) fn starting(&self, teams: [TeamId; 2]) -> [Vec<PersonId>; 2] {
        let entering: BTreeSet<_> = self.substitutions.iter().map(|change| change.on).collect();
        teams.map(|team| {
            self.appearances
                .iter()
                .filter(|appearance| {
                    appearance.team == team && !entering.contains(&appearance.person)
                })
                .map(|appearance| appearance.person)
                .collect()
        })
    }
}

impl Score {
    pub(crate) fn from_shots(fixture: Fixture, shots: &[Shot]) -> Self {
        Self {
            home: shots
                .iter()
                .filter(|shot| shot.goal && shot.team == fixture.home)
                .count() as u8,
            away: shots
                .iter()
                .filter(|shot| shot.goal && shot.team == fixture.away)
                .count() as u8,
        }
    }
}

/// Substitution laws for one match (spec 02 §5.11, rule snapshot).
#[derive(Clone, Copy, Debug)]
pub(crate) struct Laws {
    pub named: usize,
    pub substitutions: usize,
    pub windows: usize,
    /// Cards are kept on the record (the discipline rule).
    pub cards: bool,
    /// Each player's role load is kept on the record (the training rule).
    pub loads: bool,
    /// Confidence touches execution (the morale rule, rules revision 17).
    pub confidence: bool,
    /// Use the revised domestic profiles (rules revision 18).
    pub environment: bool,
    /// What each side has made of the idea families (the ideas rule, rules revision 19).
    pub ideas: Option<[career::Readied; 2]>,
    /// What each side's manager at kick-off draws his philosophy by (`World::manager_key`):
    /// the club for its first, a key of his own for a later appointment under the sackings
    /// rule. It sets an AI side's shape and plan.
    pub managers: [u64; 2],
    /// A cup or playoff tie this match must settle (M4a D3a); `None` for a league match.
    pub knockout: Option<crate::v2::Knockout>,
    /// The club the manager had at kick-off (`MatchdayState::managed_at`), whether or not
    /// it plays here; `None` while he was out of work.
    pub managed: Option<TeamId>,
}

/// A v2 match replayed with positions recorded (spec 11).
pub(crate) struct Replay {
    pub id: EventId,
    pub input: MatchInput,
    pub output: MatchOutput,
    /// The record's shots before `until`, as the career saved them.
    pub shots: Vec<Shot>,
    pub until: u32,
}

impl Replay {
    pub fn feed(&self, state: &MatchdayState) -> MatchFeed {
        MatchFeed::new(self.id, &self.input, &self.output, self.until, &state.players, &state.clubs)
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct MatchdayState {
    pub managed: TeamId,
    pub clubs: BTreeMap<TeamId, Club>,
    pub players: BTreeMap<PersonId, Player>,
    /// The clubs from abroad that have come to play in Europe and their squads (`guests`),
    /// made up from the seed for the fixtures in the calendar. Never stored.
    #[serde(skip)]
    pub guests: std::sync::Arc<crate::guests::Guests>,
    pub lineups: BTreeMap<EventId, SubmittedLineup>,
    pub played: BTreeMap<EventId, PlayedFixture>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub league_source: Option<LeagueSource>,
    /// The managed match while it is paused at halftime or a later stop.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub paused: Option<MatchCheckpoint>,
    /// The engine each season (by its starting year) plays; unlisted seasons play v1.
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub engines: BTreeMap<u16, MatchEngine>,
    /// The managed club's plan for v2 matches; `None` picks one to fit the XI. Its
    /// takers are always empty: the set-piece book is kept apart, in `takers`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub plan: Option<Plan>,
    /// The managed club's ranked set-piece takers (spec 03 §5.5), joined to its plan at
    /// kick-off whether the plan is its own or picked to fit the XI.
    #[serde(default, skip_serializing_if = "Takers::is_empty")]
    pub takers: Takers,
    /// The managed club's training workload from each date (spec 04 §5.6), for careers
    /// with the training rule; Normal until the first entry. AI clubs train at Normal.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub workloads: Vec<(SimInstant, crate::training::Workload)>,
    /// The manager's conversations with his players (morale model 3), in order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub talks: Vec<crate::talk::Spoken>,
    /// His answers to the press, in order (`crate::press`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub press: Vec<crate::press::Answer>,
    /// The manager's contract offers and who handles the club's contracts (contracts
    /// model 2).
    #[serde(default, skip_serializing_if = "crate::contract::Negotiations::is_empty")]
    pub negotiations: crate::contract::Negotiations,
    /// The manager's bids, listings and answers at the market (market model 1).
    #[serde(default, skip_serializing_if = "crate::market::Dealings::is_empty")]
    pub market: crate::market::Dealings,
    /// Every player who has changed clubs, in time order. `players` holds each one's
    /// club now; `as_of` gives the squads at an earlier moment.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub moves: Vec<Move>,
    /// Every contract signed in the career, opening ones first (`crate::contract`), with
    /// the contracts rule. A renewal adds a contract; none is ever changed.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contracts: Vec<crate::contract::Contract>,
    /// The manager's job applications and the offers he accepted (board model 3), dated
    /// facts like his talks.
    #[serde(default, skip_serializing_if = "crate::jobs::Jobs::is_empty")]
    pub jobs: crate::jobs::Jobs,
    /// The manager's orders to his scouts and his shortlist (the scouting rule).
    #[serde(default, skip_serializing_if = "crate::scouting::Desk::is_empty")]
    pub scouting: crate::scouting::Desk,
    /// The staff the manager took on at his clubs (the staff rule), dated facts too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub staff: Vec<crate::staff::Hire>,
    /// His word on the boys of his academy (the youth rule), dated facts too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub youth: Vec<crate::youth::Order>,
    /// The sponsors' offers he took (finance model 5), dated facts too.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub sponsors: Vec<crate::finance::sponsors::Choice>,
    /// The players who have told their clubs they stop at the season's end (contracts
    /// model 6), in time order.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub farewells: Vec<crate::contract::Farewell>,
    /// The manager's appeals against orders on his clubs, dated facts like his talks.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub appeals: Vec<crate::appeal::Appeal>,
    /// The clubs he has managed, from each start (`None` while out of work), derived from
    /// the board's replay and `jobs` (board model 3). Empty: `managed` all career. Never
    /// stored: a loaded career rebuilds it.
    #[serde(skip)]
    pub spells: Vec<(SimInstant, Option<TeamId>)>,
}

fn halftime_second() -> u32 {
    HALF_SECONDS
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Substitution {
    pub off: PersonId,
    pub on: PersonId,
    /// Match second of the change. The managed club's changes take the second of the stop
    /// at which they were made; careers saved before in-play changes default to 45′.
    #[serde(default = "halftime_second")]
    pub second: u32,
}

/// A generated squad: `strength` in goals a game against the average side of the world's top
/// division. `who` gives each place's id and whom its ability and name are drawn for.
pub(crate) fn squad(
    rng: &WorldRng,
    team: TeamId,
    strength: f64,
    estimated_at: SimInstant,
    who: impl Fn(usize) -> (PersonId, u64),
    names: &mut NameGenerator,
) -> Vec<Player> {
    let normal = |entity: u64, kind: u16| {
        engine::standard_normal(
            rng.draw(PACK_FILL, entity, 0, kind, 0),
            rng.draw(PACK_FILL, entity, 0, kind, 1),
        )
    };
    let quality = LEAGUE_MEAN_Z + QUALITY_PER_GOAL_DIFFERENCE * strength;
    (0..SQUAD_SIZE).map(|index| {
        let (id, entity) = who(index);
        let (position, depth) = match index {
            0..3 => (Position::Goalkeeper, KEEPER_DEPTH[index]),
            3..9 => (Position::Defender, OUTFIELD_DEPTH[index - 3]),
            9..15 => (Position::Midfielder, OUTFIELD_DEPTH[index - 9]),
            _ => (Position::Forward, OUTFIELD_DEPTH[index - 15]),
        };
        let z = quality + depth + PLAYER_SPREAD_Z * normal(entity, PACK_FILL_ABILITY);
        let ability = display(10.5 + 3.0 * z);
        let estimate = display(f64::from(ability) + OWN_ESTIMATE_NOISE * normal(entity, PACK_FILL_ESTIMATE));
        Player {
            id, team, name: names.name(entity), position, estimate, estimated_at, ability,
            seeded: None, origin: None, joined: None,
        }
    }).collect()
}

impl MatchdayState {
    /// The club the manager had at `at`: `managed` (the club he started at) unless he has
    /// lost a job since (board model 3); `None` while he was out of work. Later moments
    /// get his club now, or the one he has agreed to join.
    pub fn managed_at(&self, at: SimInstant) -> Option<TeamId> {
        match self.spells.partition_point(|&(from, _)| from <= at) {
            0 => Some(self.managed),
            k => self.spells[k - 1].1,
        }
    }

    /// When the spell that holds `at` began (long before the career for his first club).
    pub(crate) fn spell_start(&self, at: SimInstant) -> SimInstant {
        match self.spells.partition_point(|&(from, _)| from <= at) {
            0 => BEFORE,
            k => self.spells[k - 1].0,
        }
    }

    /// Every spell of his career, the club he started with first. One who started without a
    /// club (`Kind::Jobless`) has that as his first spell.
    pub(crate) fn career_spells(&self) -> Vec<(SimInstant, Option<TeamId>)> {
        let first = self.managed_at(BEFORE);
        let later = self.spells.iter().copied().filter(|&(from, _)| from > BEFORE);
        std::iter::once((BEFORE, first)).chain(later).collect()
    }

    /// The workloads the manager set at each of his clubs, from each date, with Normal
    /// again from the day he left.
    pub(crate) fn workloads_by_club(&self) -> BTreeMap<TeamId, Vec<(SimInstant, crate::training::Workload)>> {
        let mut clubs = BTreeMap::new();
        if self.workloads.is_empty() {
            return clubs;
        }
        let spells = self.career_spells();
        for (k, &(from, club)) in spells.iter().enumerate() {
            let Some(club) = club else { continue };
            let to = spells.get(k + 1).map(|&(at, _)| at);
            let set: Vec<_> = self.workloads.iter()
                .filter(|(at, _)| *at >= from && to.is_none_or(|to| *at < to))
                .copied()
                .collect();
            if set.is_empty() {
                continue;
            }
            let list: &mut Vec<_> = clubs.entry(club).or_default();
            list.extend(set);
            if let Some(to) = to {
                list.push((to, crate::training::Workload::Normal));
            }
        }
        clubs
    }

    /// While a v2 match is paused, change the managed side's plan from this stop: `change`
    /// gets the plan in force and returns the new one.
    pub(crate) fn change_at_stop(&mut self, managed: TeamId, change: impl FnOnce(Plan) -> Plan) {
        let Some(paused) = self.paused.as_ref() else {
            return;
        };
        let ours = |id: &PersonId| self.person(*id).is_some_and(|player| player.team == managed);
        let side = paused.starting.iter().position(|side| side.iter().any(ours))
            .expect("the paused match has the managed side");
        let paused = self.paused.as_mut().expect("it is paused");
        let second = paused.second;
        if let Some(plans) = paused.v2.as_mut() {
            let mut plan = change(plans.in_force(side, managed, second));
            // A change of plan does not teach the side what it has not rehearsed.
            if plans.revision() >= crate::v2::IDEAS_RULES {
                plan.ideas.guard = plans.plans[side].ideas.guard;
                plan.ideas.outlet = plans.plans[side].ideas.outlet;
            }
            plans.changes.retain(|change| !(change.team == managed && change.second == second));
            plans.changes.push(career::PlanChange { team: managed, second, plan });
        }
    }

    pub fn new(estimated_at: SimInstant, seed: u64) -> Self {
        let clubs: BTreeMap<_, _> = [
            (1, "Northbank Athletic", "Northbank", "NTH"),
            (2, "Westridge City", "Westridge", "WES"),
            (3, "Eastport Albion", "Eastport", "EAS"),
            (4, "Calder Rovers", "Calder", "CLR"),
        ]
        .into_iter()
        .map(|(id, name, short_name, code)| {
            let id = TeamId(id);
            (
                id,
                Club {
                    id,
                    name: name.into(),
                    short_name: short_name.into(),
                    code: code.into(),
                },
            )
        })
        .collect();
        Self::generated(estimated_at, seed, TeamId(1), clubs, None, &BTreeMap::new())
    }

    pub(crate) fn generated(
        estimated_at: SimInstant,
        seed: u64,
        managed: TeamId,
        clubs: BTreeMap<TeamId, Club>,
        league_source: Option<LeagueSource>,
        strengths: &BTreeMap<TeamId, f64>,
    ) -> Self {
        let rng = WorldRng::new(seed);
        let mut names = NameGenerator::new(&rng, crate::league::home(&clubs));
        let mut players = BTreeMap::new();
        for club in clubs.values() {
            let strength = strengths.get(&club.id).copied().unwrap_or(0.0);
            let who = |index: usize| {
                let id = club.id.0 * 100 + index as u64 + 1;
                (PersonId(id), id)
            };
            players.extend(squad(&rng, club.id, strength, estimated_at, who, &mut names).into_iter().map(|p| (p.id, p)));
        }
        Self { clubs, players, league_source, ..Self::empty(managed) }
    }

    /// A state with nobody in it.
    pub(crate) fn empty(managed: TeamId) -> Self {
        Self {
            managed,
            clubs: BTreeMap::new(),
            players: BTreeMap::new(),
            guests: Default::default(),
            lineups: BTreeMap::new(),
            played: BTreeMap::new(),
            league_source: None,
            paused: None,
            engines: BTreeMap::new(),
            plan: None,
            takers: Takers::default(),
            workloads: Vec::new(),
            talks: Vec::new(),
            press: Vec::new(),
            negotiations: Default::default(),
            market: Default::default(),
            moves: Vec::new(),
            contracts: Vec::new(),
            jobs: Default::default(),
            appeals: Vec::new(),
            scouting: Default::default(),
            staff: Vec::new(),
            youth: Vec::new(),
            sponsors: Vec::new(),
            farewells: Vec::new(),
            spells: Vec::new(),
        }
    }

    /// The squads as they were at `at`: `None` when nobody has moved since, so the state
    /// itself is the answer; otherwise a copy with every later move undone.
    pub(crate) fn as_of(&self, at: SimInstant) -> Option<MatchdayState> {
        if self.moves.last().is_none_or(|last| last.at <= at)
            && self.players.values().all(|p| p.joined.is_none_or(|joined| joined.at <= at))
        {
            return None;
        }
        let mut past = self.clone();
        past.undo_moves_after(at);
        past.players.retain(|_, p| p.joined.is_none_or(|joined| joined.at <= at));
        Some(past)
    }

    /// The players, clubs and team sheets as `as_of(at)` has them, without the matches
    /// (which are most of a state's size): what a match of that date is checked against.
    pub(crate) fn squads_at(&self, at: SimInstant) -> MatchdayState {
        let mut past = MatchdayState {
            clubs: self.clubs.clone(),
            players: self.players.clone(),
            guests: self.guests.clone(),
            lineups: self.lineups.clone(),
            plan: self.plan,
            takers: self.takers,
            moves: self.moves.clone(),
            spells: self.spells.clone(),
            ..MatchdayState::empty(self.managed)
        };
        past.undo_moves_after(at);
        past.players.retain(|_, p| p.joined.is_none_or(|joined| joined.at <= at));
        past
    }

    /// Undo every move after `at` in this copy.
    pub(crate) fn undo_moves_after(&mut self, at: SimInstant) {
        let kept = self.moves.partition_point(|change| change.at <= at);
        let before: BTreeSet<PersonId> = self.moves[..kept].iter().map(|change| change.person).collect();
        for undone in self.moves.split_off(kept).into_iter().rev() {
            let moved_before = before.contains(&undone.person);
            if let Some(player) = self.players.get_mut(&undone.person) {
                player.team = undone.from;
                if !moved_before {
                    player.origin = None;
                }
            }
        }
    }

    /// The club `person` belonged to at `at` (`TeamId::NONE` if none).
    pub fn team_at(&self, person: PersonId, at: SimInstant) -> TeamId {
        if let Some(guest) = person.guest_of() {
            return guest;
        }
        let Some(player) = self.players.get(&person) else {
            return TeamId::NONE;
        };
        if player.joined.is_some_and(|joined| joined.at > at) {
            return TeamId::NONE;
        }
        // Moves are kept in time order: only those after `at` matter.
        self.moves.iter().rev()
            .take_while(|change| change.at > at)
            .filter(|change| change.person == person)
            .last()
            .map_or(player.team, |first_after| first_after.from)
    }

    /// When each player who has left his club for none did so, oldest first: his contract
    /// ran out, he retired or he was sold abroad.
    pub(crate) fn releases(&self) -> BTreeMap<PersonId, Vec<SimInstant>> {
        let mut releases: BTreeMap<PersonId, Vec<SimInstant>> = BTreeMap::new();
        for change in self.moves.iter().filter(|change| change.to == TeamId::NONE) {
            releases.entry(change.person).or_default().push(change.at);
        }
        releases
    }

    /// Every player's club at `at`, as `team_at` gives it, from one pass over the moves.
    pub(crate) fn teams_at(&self, at: SimInstant) -> BTreeMap<PersonId, TeamId> {
        let mut teams: BTreeMap<PersonId, TeamId> = self.players.values().map(|p| (p.id, p.team)).collect();
        for change in self.moves.iter().rev().take_while(|change| change.at > at) {
            teams.insert(change.person, change.from);
        }
        for player in self.players.values().filter(|p| p.joined.is_some_and(|joined| joined.at > at)) {
            teams.insert(player.id, TeamId::NONE);
        }
        teams
    }

    /// Move a player to another club (or none) from `at`, after every earlier move.
    pub fn move_player(&mut self, person: PersonId, to: TeamId, at: SimInstant) -> Result<(), WorldError> {
        if self.moves.last().is_some_and(|last| last.at > at) {
            return Err(WorldError::InvalidSeed("moves are kept in time order".into()));
        }
        let player = self.players.get_mut(&person).ok_or(WorldError::InvalidSeed(format!("no player {}", person.0)))?;
        if player.team == to || (to != TeamId::NONE && !self.clubs.contains_key(&to)) {
            return Err(WorldError::InvalidSeed(format!("cannot move player {} to {:?}", person.0, to)));
        }
        let from = player.team;
        if player.origin.is_none() {
            player.origin = Some(from);
        }
        player.team = to;
        self.moves.push(Move { person, at, from, to });
        Ok(())
    }

    /// Draw the generated squads of the clubs in `strengths` again, `shift` z from where
    /// their strengths put them: the same players, better or worse.
    pub(crate) fn weaken(&mut self, seed: u64, start: SimInstant, strengths: BTreeMap<TeamId, f64>, shift: f64) {
        let moved = strengths.iter().map(|(&team, s)| (team, s + shift / QUALITY_PER_GOAL_DIFFERENCE)).collect();
        let again = Self::generated(start, seed, self.managed, self.clubs.clone(), None, &moved);
        for (id, player) in again.players.into_iter().filter(|(_, p)| strengths.contains_key(&p.team)) {
            self.players.insert(id, player);
        }
    }

    /// Replace a club's generated squad with real players (design §B amendment), before
    /// any match. Ids run `club·100 + 1..`; each player's ability is the 1-20 display of
    /// his `latent` level, and the club's estimate of it carries the generated players'
    /// noise.
    pub(crate) fn replace_squad(
        &mut self,
        seed: u64,
        team: TeamId,
        players: Vec<RealPlayer>,
    ) -> Result<(), WorldError> {
        if !self.clubs.contains_key(&team) {
            return Err(WorldError::InvalidSeed(format!("no club {}", team.0)));
        }
        if players.len() > 99 {
            return Err(WorldError::InvalidSeed(format!("club {} has over 99 players", team.0)));
        }
        let estimated_at = self
            .players
            .values()
            .find(|p| p.team == team)
            .map(|p| p.estimated_at)
            .ok_or_else(|| WorldError::InvalidSeed(format!("club {} has no squad", team.0)))?;
        self.players.retain(|_, p| p.team != team);
        let rng = WorldRng::new(seed);
        for (index, real) in players.into_iter().enumerate() {
            let id = crate::PersonId(team.0 * 100 + index as u64 + 1);
            if (real.seeded.primary == crate::positions::Pos::GK) != real.seeded.attributes.is_keeper()
            {
                return Err(WorldError::InvalidSeed(format!(
                    "{}: keeping attributes must match a keeper's position",
                    real.name
                )));
            }
            let ability = display(10.5 + 3.0 * real.latent);
            let noise = engine::standard_normal(
                rng.draw(PACK_FILL, id.0, 0, PACK_FILL_ESTIMATE, 0),
                rng.draw(PACK_FILL, id.0, 0, PACK_FILL_ESTIMATE, 1),
            );
            let estimate = display(f64::from(ability) + OWN_ESTIMATE_NOISE * noise);
            self.players.insert(
                id,
                Player {
                    id,
                    team,
                    name: real.name,
                    position: real.seeded.primary.unit(),
                    estimate,
                    estimated_at,
                    ability,
                    seeded: Some(Box::new(real.seeded)),
                    origin: None,
                    joined: None,
                },
            );
        }
        Ok(())
    }

    /// The XI and bench the club's staff would pick from what they know: the club's
    /// estimates, reported condition and sharpness, who is injured, and who started the
    /// last match (spec 06 §5.17, without promises). For a formation (rules revision 6)
    /// they pick for its positions and cover each line of it from the bench; otherwise
    /// for the units of a shape.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn suggested_lineup(
        &self,
        team: TeamId,
        named: usize,
        readiness: &BTreeMap<PersonId, Readiness>,
        last_starters: &BTreeSet<PersonId>,
        injured: &BTreeSet<PersonId>,
        shape: StaffShape,
        rng: &WorldRng,
    ) -> Result<Lineup, WorldError> {
        let utility = |player: &Player| {
            let mut value = latent(player.estimate);
            if player.position != Position::Goalkeeper
                && let Some(ready) = readiness.get(&player.id)
            {
                value -= expected_match_penalty(ready.reported, ready.sharpness);
            }
            if last_starters.contains(&player.id) {
                value += CONTINUITY;
            }
            value
        };
        let mut candidates: Vec<(f64, &Player)> = self
            .players
            .values()
            .filter(|player| player.team == team && !injured.contains(&player.id))
            .map(|player| (utility(player), player))
            .collect();
        candidates.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
        let best = |position: Position, count: usize, taken: &[PersonId]| -> Vec<PersonId> {
            candidates
                .iter()
                .filter(|(_, player)| player.position == position && !taken.contains(&player.id))
                .take(count)
                .map(|(_, player)| player.id)
                .collect()
        };
        let shape = match shape {
            StaffShape::Units(units) => units,
            StaffShape::Slots(formation, rules) => {
                let players: Vec<&Player> = candidates.iter().map(|(_, p)| *p).collect();
                let starters = career::best_xi(rng, &players, formation, rules, utility);
                return self.with_bench(team, named, starters, &candidates, rules, rng);
            }
        };
        let mut starters = Vec::new();
        let [defenders, midfielders, forwards] = shape;
        for (position, count) in [
            (Position::Goalkeeper, 1),
            (Position::Defender, defenders),
            (Position::Midfielder, midfielders),
            (Position::Forward, forwards),
        ] {
            let picked = best(position, count, &starters);
            starters.extend(picked);
        }
        // Short of fit players in a position: the best fit outfielders fill the gaps.
        let fill: Vec<_> = candidates
            .iter()
            .filter(|(_, player)| {
                player.position != Position::Goalkeeper && !starters.contains(&player.id)
            })
            .map(|(_, player)| player.id)
            .take(11_usize.saturating_sub(starters.len()))
            .collect();
        starters.extend(fill);
        // Bench (spec 06 §5.17 step 4): a goalkeeper, cover in every outfield unit, then
        // the best of the rest.
        let mut bench = best(Position::Goalkeeper, 1, &starters);
        for (position, count) in BENCH_COVER {
            let taken: Vec<_> = starters.iter().chain(&bench).copied().collect();
            bench.extend(best(position, count, &taken));
        }
        bench.truncate(named);
        let rest: Vec<_> = candidates
            .iter()
            .map(|(_, player)| player.id)
            .filter(|id| !starters.contains(id) && !bench.contains(id))
            .collect();
        bench.extend(rest.into_iter().take(named.saturating_sub(bench.len())));
        let mut lineup = Lineup { starters, bench };
        lineup.sort_by_player_id();
        self.validate_lineup(team, named, &lineup)?;
        Ok(lineup)
    }

    /// The bench for a formation's XI (rules revision 6): the best goalkeeper left, cover
    /// for each line (a centre-back, a full-back, a central midfielder, a wide or
    /// attacking player and a striker, each the best for that line less the cost of his
    /// familiarity there), then the best of the rest. Short of fit players, outfielders
    /// fill the XI first.
    fn with_bench(
        &self,
        team: TeamId,
        named: usize,
        mut starters: Vec<PersonId>,
        candidates: &[(f64, &Player)],
        rules: u8,
        rng: &WorldRng,
    ) -> Result<Lineup, WorldError> {
        use crate::positions::Pos::*;
        const COVER: [&[crate::positions::Pos]; 5] =
            [&[CB], &[LB, RB, LWB, RWB], &[DM, CM], &[AM, LM, RM, LW, RW], &[ST, CF]];
        let fill: Vec<_> = candidates
            .iter()
            .filter(|(_, p)| p.position != Position::Goalkeeper && !starters.contains(&p.id))
            .map(|(_, p)| p.id)
            .take(11_usize.saturating_sub(starters.len()))
            .collect();
        starters.extend(fill);
        let mut bench: Vec<PersonId> = candidates
            .iter()
            .find(|(_, p)| p.position == Position::Goalkeeper && !starters.contains(&p.id))
            .map(|(_, p)| p.id)
            .into_iter()
            .collect();
        let reports: Vec<_> = candidates.iter()
            .map(|(_, p)| career::SlotReport::new(rng, p, rules))
            .collect();
        for line in COVER {
            let cover = candidates
                .iter()
                .zip(&reports)
                .filter(|((_, p), _)| {
                    p.position != Position::Goalkeeper
                        && !starters.contains(&p.id)
                        && !bench.contains(&p.id)
                })
                .map(|(&(value, p), report)| {
                    let cost = line.iter()
                        .map(|&pos| report.cost(pos))
                        .fold(f64::INFINITY, f64::min);
                    (value - cost, p.id)
                })
                .max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)));
            bench.extend(cover.map(|(_, id)| id));
        }
        bench.truncate(named);
        let rest: Vec<_> = candidates
            .iter()
            .map(|(_, player)| player.id)
            .filter(|id| !starters.contains(id) && !bench.contains(id))
            .collect();
        bench.extend(rest.into_iter().take(named.saturating_sub(bench.len())));
        let mut lineup = Lineup { starters, bench };
        lineup.sort_by_player_id();
        self.validate_lineup(team, named, &lineup)?;
        Ok(lineup)
    }

    pub(crate) fn validate_lineup(
        &self,
        team: TeamId,
        named: usize,
        lineup: &Lineup,
    ) -> Result<(), WorldError> {
        if lineup.starters.len() != 11 || lineup.bench.len() > named {
            return Err(WorldError::InvalidLineup(format!(
                "select 11 starters and up to {named} substitutes"
            )));
        }
        let mut once = BTreeSet::new();
        for id in lineup.starters.iter().chain(&lineup.bench) {
            if self
                .players
                .get(id)
                .is_none_or(|player| player.team != team)
            {
                return Err(WorldError::InvalidLineup(
                    "all selected players must belong to the club".into(),
                ));
            }
            if !once.insert(id) {
                return Err(WorldError::InvalidLineup(
                    "select each player only once".into(),
                ));
            }
        }
        if lineup
            .starters
            .iter()
            .filter(|id| self.players[id].position == Position::Goalkeeper)
            .count()
            != 1
        {
            return Err(WorldError::InvalidLineup(
                "the XI needs one starting goalkeeper".into(),
            ));
        }
        Ok(())
    }

    /// The outfield units each side's staff pick for: an AI club's own shape (spec 03
    /// §5.9, `career::house_formation`) in v2 matches from rules revision 3, the M1 4-3-3
    /// otherwise. The managed club's sheet is its own.
    fn staff_shapes(
        &self,
        teams: [TeamId; 2],
        laws: Laws,
        engine: MatchEngine,
        rules: u8,
        rng: &WorldRng,
    ) -> [StaffShape; 2] {
        let managers = laws.managers;
        std::array::from_fn(|side| {
            let team = teams[side];
            if engine != MatchEngine::V2 || rules < 3 || Some(team) == laws.managed {
                StaffShape::Units(M1_SHAPE)
            } else if rules >= 6 {
                StaffShape::Slots(career::formation_of(rng, managers[side]), rules)
            } else {
                StaffShape::Units(career::formation_of(rng, managers[side]).units())
            }
        })
    }

    /// Lineups for a fixture: the submitted sheet for the managed club, the staff's pick
    /// for everyone else.
    #[allow(clippy::too_many_arguments)]
    fn lineups_for(
        &self,
        id: EventId,
        fixture: Fixture,
        laws: Laws,
        readiness: &BTreeMap<PersonId, Readiness>,
        last_starters: &[BTreeSet<PersonId>; 2],
        injured: &BTreeSet<PersonId>,
        shapes: [StaffShape; 2],
        rng: &WorldRng,
    ) -> Result<[Lineup; 2], WorldError> {
        let pick = |team, side: usize| {
            if Some(team) == laws.managed {
                self.lineups
                    .get(&id)
                    .map(|sheet| sheet.lineup.clone())
                    .ok_or(WorldError::TeamSheetRequired)
            } else {
                let last = &last_starters[side];
                let shape = shapes[side];
                self.suggested_lineup(team, laws.named, readiness, last, injured, shape, rng)
            }
        };
        Ok([pick(fixture.home, 0)?, pick(fixture.away, 1)?])
    }

    /// Simulate the fixture to `until` (a stop or full time), continuing the paused match
    /// if this is it.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn simulate(
        &self,
        id: EventId,
        fixture: Fixture,
        laws: Laws,
        readiness: &BTreeMap<PersonId, Readiness>,
        last_starters: &[BTreeSet<PersonId>; 2],
        injured: &BTreeSet<PersonId>,
        rng: &WorldRng,
        engine: MatchEngine,
        until: u32,
    ) -> Result<MatchCheckpoint, WorldError> {
        let teams = [fixture.home, fixture.away];
        let paused = self.paused.as_ref().filter(|paused| paused.fixture == id);
        let rules = paused
            .and_then(|paused| paused.v2.as_ref())
            .map_or(career::kick_off_rules(teams, laws), MatchPlans::revision);
        let shapes = self.staff_shapes(teams, laws, engine, rules, rng);
        let lineups =
            self.lineups_for(id, fixture, laws, readiness, last_starters, injured, shapes, rng)?;
        let mut live = match self.paused.as_ref().filter(|paused| paused.fixture == id) {
            Some(paused) => paused.clone(),
            None => {
                let starting = lineups.clone().map(|lineup| lineup.starters);
                let plans = (engine == MatchEngine::V2).then(|| {
                    let own = teams.map(|team| self.plan.filter(|_| Some(team) == laws.managed));
                    // At Wembley neither side is at home on paper either (cup ties
                    // only: the playoff final keeps the plans it was first played with).
                    let neutral = crate::league::is_cup(id)
                        && laws.knockout.is_some_and(|knockout| knockout.neutral);
                    let mut plans = MatchPlans::kick_off(
                        &self.players, &starting, own, laws.managers, rng, rules, neutral,
                    );
                    if let Some(ready) = laws.ideas {
                        plans.take_ideas(ready, own.map(|plan| plan.is_some()));
                    }
                    for (plan, team) in plans.plans.iter_mut().zip(teams) {
                        if Some(team) == laws.managed {
                            plan.takers = self.takers;
                        }
                    }
                    plans
                });
                MatchCheckpoint::kick_off(id, starting, plans)
            }
        };
        let context = MatchContext {
            id,
            teams,
            players: &self.players,
            readiness,
            benches: lineups.map(|lineup| lineup.bench),
            ai: teams.map(|team| Some(team) != laws.managed),
            limit: laws.substitutions,
            windows: laws.windows,
            cards: laws.cards,
            loads: laws.loads,
            knockout: laws.knockout,
            rng,
        };
        live.run(&context, until);
        Ok(live)
    }

    /// The v2 football of a played fixture, or of the paused match up to its stop, with
    /// positions recorded for the viewer (spec 11). `None` for a v1 match or one that has
    /// not kicked off. The inputs must be those the fixture was simulated with.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn replay(
        &self,
        id: EventId,
        fixture: Fixture,
        laws: Laws,
        readiness: &BTreeMap<PersonId, Readiness>,
        last_starters: &[BTreeSet<PersonId>; 2],
        injured: &BTreeSet<PersonId>,
        rng: &WorldRng,
    ) -> Result<Option<Replay>, WorldError> {
        let teams = [fixture.home, fixture.away];
        let paused = self.paused.as_ref().filter(|paused| paused.fixture == id);
        let (starting, substitutions, plans, until) = match (self.played.get(&id), paused) {
            (Some(played), _) => (
                played.starting(teams),
                played.substitutions.clone(),
                played.v2.clone(),
                played.end(),
            ),
            (None, Some(paused)) => (
                paused.starting.clone(),
                paused.substitutions.clone(),
                paused.v2.clone(),
                paused.second,
            ),
            (None, None) => return Ok(None),
        };
        let Some(plans) = plans else {
            return Ok(None);
        };
        let shapes = self.staff_shapes(teams, laws, MatchEngine::V2, plans.revision(), rng);
        let lineups =
            self.lineups_for(id, fixture, laws, readiness, last_starters, injured, shapes, rng)?;
        let context = MatchContext {
            id,
            teams,
            players: &self.players,
            readiness,
            benches: lineups.map(|lineup| lineup.bench),
            ai: teams.map(|team| Some(team) != laws.managed),
            limit: laws.substitutions,
            windows: laws.windows,
            cards: laws.cards,
            loads: laws.loads,
            knockout: laws.knockout,
            rng,
        };
        let (input, output) = career::watch(&context, &starting, &substitutions, &plans);
        let shots =
            career::shots(&context, &input, &output, &substitutions, until, plans.revision());
        Ok(Some(Replay { id, input, output, shots, until }))
    }

    /// Apply a change the manager makes while the match is paused.
    pub(crate) fn validate_substitution(
        &self,
        paused: &MatchCheckpoint,
        fixture: Fixture,
        laws: Laws,
        change: Substitution,
    ) -> Result<(), WorldError> {
        let lineup = &self
            .lineups
            .get(&paused.fixture)
            .ok_or(WorldError::TeamSheetRequired)?
            .lineup;
        let managed = laws.managed.ok_or(WorldError::NotPaused)?;
        let side = usize::from(fixture.away == managed);
        let ours: Vec<_> = paused
            .substitutions
            .iter()
            .filter(|earlier| self.person(earlier.off).is_some_and(|player| player.team == managed))
            .collect();
        if ours.len() >= laws.substitutions {
            return Err(WorldError::InvalidSubstitution(format!(
                "the match allows {} substitutions",
                laws.substitutions
            )));
        }
        let mut windows: BTreeSet<_> = ours
            .iter()
            .map(|earlier| earlier.second)
            .filter(|&second| second != HALF_SECONDS)
            .collect();
        if change.second != HALF_SECONDS {
            windows.insert(change.second);
        }
        if windows.len() > laws.windows {
            return Err(WorldError::InvalidSubstitution(format!(
                "the match allows {} substitution windows after halftime",
                laws.windows
            )));
        }
        let named = paused.starting.iter().flatten().copied().chain(paused.substitutions.iter().map(|s| s.on));
        let on_pitch = &paused.on_pitch(change.second, &self.people(named))[side];
        let used = ours.iter().any(|earlier| earlier.on == change.on);
        if !on_pitch
            .iter()
            .any(|(id, entered)| *id == change.off && *entered < change.second)
            || !lineup.bench.contains(&change.on)
            || used
        {
            return Err(WorldError::InvalidSubstitution(
                "choose an unused substitute and a player who was on the pitch before this stop".into(),
            ));
        }
        if (self.players[&change.off].position == Position::Goalkeeper)
            != (self.players[&change.on].position == Position::Goalkeeper)
        {
            return Err(WorldError::InvalidSubstitution(
                "a goalkeeper can only be replaced by a named goalkeeper".into(),
            ));
        }
        Ok(())
    }

    fn check_managed_side(
        &self,
        id: EventId,
        fixture: Fixture,
        managed: Option<TeamId>,
        starting: &[Vec<PersonId>; 2],
        substitutions: &[Substitution],
    ) -> Result<(), WorldError> {
        let invalid = || WorldError::InvalidFixture(id);
        let teams = [fixture.home, fixture.away];
        let Some(managed) = managed else {
            return Ok(());
        };
        let Some(side) = teams.iter().position(|&team| team == managed) else {
            return Ok(());
        };
        let lineup = &self.lineups.get(&id).ok_or_else(invalid)?.lineup;
        let mut starters = starting[side].clone();
        starters.sort_unstable();
        if starters != lineup.starters
            || substitutions.iter().any(|change| {
                self.person(change.off).is_some_and(|player| player.team == managed) && !lineup.bench.contains(&change.on)
            })
        {
            return Err(invalid());
        }
        Ok(())
    }

    pub(crate) fn validate_checkpoint(
        &self,
        paused: &MatchCheckpoint,
        fixture: Fixture,
        laws: Laws,
    ) -> Result<(), WorldError> {
        let invalid = || WorldError::InvalidFixture(paused.fixture);
        let teams = [fixture.home, fixture.away];
        if !STOPS.contains(&paused.second)
            || !engine::check_match(
                &self.players,
                teams,
                &paused.starting,
                &paused.substitutions,
                &paused.shots,
                &paused.injuries,
                paused.second,
                (laws.substitutions, laws.windows),
            )
        {
            return Err(invalid());
        }
        self.check_managed_side(paused.fixture, fixture, laws.managed, &paused.starting, &paused.substitutions)?;
        if paused.v2.as_ref().is_some_and(|plans| !plans.valid(teams, paused.second)) {
            return Err(invalid());
        }
        for (side, clock) in paused.clocks.iter().enumerate() {
            if paused.v2.is_some() {
                if *clock != Default::default() {
                    return Err(invalid());
                }
                continue;
            }
            let own: Vec<_> = paused.shots.iter().filter(|shot| shot.team == teams[side]).collect();
            if clock.ordinal as usize != own.len()
                || clock.second != own.last().map_or(0, |shot| shot.second)
            {
                return Err(invalid());
            }
        }
        Ok(())
    }

    pub(crate) fn validate_completed(
        &self,
        id: EventId,
        fixture: Fixture,
        played: &PlayedFixture,
        laws: Laws,
    ) -> Result<(), WorldError> {
        let invalid = || WorldError::InvalidFixture(id);
        let teams = [fixture.home, fixture.away];
        if played
            .appearances
            .iter()
            .any(|appearance| {
                self.players
                    .get(&appearance.person)
                    .is_none_or(|player| player.team != appearance.team)
            })
        {
            return Err(invalid());
        }
        let starting = played.starting(teams);
        if !engine::check_match(
            &self.players,
            teams,
            &starting,
            &played.substitutions,
            &played.shots,
            &played.injuries,
            played.end(),
            (laws.substitutions, laws.windows),
        ) {
            return Err(invalid());
        }
        self.check_managed_side(id, fixture, laws.managed, &starting, &played.substitutions)?;
        if played.v2.as_ref().is_some_and(|plans| !plans.valid(teams, played.end())) {
            return Err(invalid());
        }
        let mut replay = MatchCheckpoint::kick_off(id, starting, played.v2.clone());
        replay.substitutions = played.substitutions.clone();
        let mut expected = replay.finish(&self.players).appearances;
        let mut actual = played.appearances.clone();
        expected.sort_by_key(|appearance| appearance.person);
        actual.sort_by_key(|appearance| appearance.person);
        if expected != actual {
            return Err(invalid());
        }
        Ok(())
    }
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SeasonLine {
    pub appearances: u32,
    pub starts: u32,
    pub minutes: u32,
    pub goals: u32,
    /// Cautions and dismissals this season, in careers that keep cards.
    #[serde(default)]
    pub yellows: u32,
    #[serde(default)]
    pub reds: u32,
    /// Minutes-weighted mean of graded appearances (spec 05 season grade).
    pub average_grade: Option<f64>,
    /// The latest graded appearances, oldest first (at most five).
    pub form: Vec<f64>,
}

/// A player's spec 04 attributes (`World::squad_attributes`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerAttributes {
    pub id: PersonId,
    pub name: String,
    pub primary: crate::positions::Pos,
    pub familiarity: crate::positions::Familiarity,
    pub attributes: crate::attributes::Attributes,
    /// Where a seeded player's record came from; `None` for a generated player.
    pub seed: Option<crate::attributes::SeedProvenance>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerView {
    pub id: PersonId,
    pub name: String,
    pub position: Position,
    /// His detailed position (spec 04 §5.5) and the others he plays well (familiarity
    /// 0.85 or more), best first.
    pub primary: crate::positions::Pos,
    pub alternates: Vec<crate::positions::Pos>,
    /// Familiarity with every position, in `positions::ALL` order, and his stronger foot:
    /// what the engine places the XI by (`career::arrange_under`).
    pub familiarity: crate::positions::Familiarity,
    pub left_footed: bool,
    pub estimate: u8,
    pub estimated_at: String,
    /// The medical staff's report for the next kick-off, 0-100.
    pub condition: u8,
    /// Match sharpness, 0-100.
    pub sharpness: u8,
    /// The injury he is out with now, if any.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub injury: Option<InjuryView>,
    /// League matches he is still suspended for at the next fixture.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suspension: Option<u8>,
    /// Left out of the squad list in force at the next fixture.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub unlisted: bool,
    pub season: SeasonLine,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InjuryView {
    pub kind: InjuryKind,
    pub label: &'static str,
    /// When the medical staff expect him back (their estimate, not the truth), and the
    /// early and late ends of their range.
    pub back: String,
    pub earliest: String,
    pub latest: String,
    /// Days until `back`.
    pub days_left: u32,
    pub in_match: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchInjuryView {
    pub minute: u32,
    pub team: TeamId,
    pub person: PersonId,
    pub name: String,
    pub kind: InjuryKind,
    pub label: &'static str,
    /// The staff's first estimate of the days out, with its early and late ends.
    pub days: u16,
    pub range: [u16; 2],
    /// He could not continue.
    pub removed: bool,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FixtureView {
    pub id: EventId,
    pub home: TeamId,
    pub away: TeamId,
    pub kickoff: String,
    pub sheet_deadline: String,
    pub score: Option<Score>,
    pub historical: bool,
    /// The competition, when it is not the league: a playoff or FA Cup round.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub competition: Option<&'static str>,
    /// A knockout tie that went to extra time, and its shootout (home first), if any.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub extra_time: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub shootout: Option<[u8; 2]>,
}

#[derive(Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Standing {
    pub team: TeamId,
    pub played: u32,
    pub won: u32,
    pub drawn: u32,
    pub lost: u32,
    pub goals_for: u32,
    pub goals_against: u32,
    /// Net points, including any operative case orders.
    pub points: i32,
    pub adjustment: i32,
}

impl Standing {
    pub(crate) fn record(&mut self, scored: u8, conceded: u8) {
        self.played += 1;
        self.goals_for += u32::from(scored);
        self.goals_against += u32::from(conceded);
        self.points += crate::standings::points(scored, conceded) as i32;
        match scored.cmp(&conceded) {
            std::cmp::Ordering::Greater => self.won += 1,
            std::cmp::Ordering::Equal => self.drawn += 1,
            std::cmp::Ordering::Less => self.lost += 1,
        }
    }
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ShotView {
    pub minute: u32,
    pub team: TeamId,
    pub player: String,
    pub goal: bool,
    pub on_target: Option<bool>,
    pub xg: Option<f64>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SubstitutionView {
    pub minute: u32,
    pub team: TeamId,
    pub off: PersonId,
    pub off_name: String,
    pub on: PersonId,
    pub on_name: String,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerMatchView {
    #[serde(flatten)]
    pub line: PlayerMatch,
    pub name: String,
    pub position: Position,
    /// On v2, the formation position he played (a substitute's is the slot he came on
    /// in).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<crate::positions::Pos>,
    /// The staff's live condition estimate for the managed club's players on the pitch.
    pub condition: Option<u8>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchReport {
    pub stats: [TeamStats; 2],
    pub players: Vec<PlayerMatchView>,
    pub injuries: Vec<MatchInjuryView>,
    /// Cards, in careers that keep them (the discipline rule).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<MatchCardView>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchCardView {
    pub minute: u32,
    pub team: TeamId,
    pub person: PersonId,
    pub name: String,
    pub kind: crate::discipline::CardKind,
    pub label: &'static str,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResultView {
    pub fixture: FixtureView,
    pub shots: Vec<ShotView>,
    pub substitutions: Vec<SubstitutionView>,
    pub appearances: Vec<Appearance>,
    pub report: MatchReport,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PausedView {
    pub fixture: FixtureView,
    /// The minute the match is paused at: 45 (halftime), 60, 70 or 80.
    pub minute: u32,
    pub halftime: bool,
    pub shots: Vec<ShotView>,
    pub substitutions: Vec<SubstitutionView>,
    /// Substitutions the managed club has made and may make.
    pub used: usize,
    pub limit: usize,
    /// Windows after halftime the managed club has used and may use.
    pub windows_used: usize,
    pub windows: usize,
    pub report: MatchReport,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MatchdayView {
    pub season: String,
    /// The managed club's division, and its group there, by name.
    pub competition: String,
    pub club: TeamId,
    pub clubs: Vec<Club>,
    pub players: Vec<PlayerView>,
    pub next_fixture: Option<FixtureView>,
    pub fixtures: Vec<FixtureView>,
    pub lineup: Option<Lineup>,
    /// On v2, the shape the sheet's XI plays (the manager's, or the one it fits) and each
    /// starter's slot position in it, as the engine places them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub formation: Option<crate::v2::Formation>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub slots: Vec<(PersonId, crate::positions::Pos)>,
    pub sheet_submitted: bool,
    /// A submitted sheet names a player who has since been injured.
    pub sheet_stale: bool,
    pub at_deadline: bool,
    pub named_substitutes: Option<usize>,
    pub paused: Option<PausedView>,
    pub last_match: Option<ResultView>,
    pub standings: Vec<Standing>,
    /// The engine that plays the next (or paused) match.
    pub engine: MatchEngine,
    /// The managed club's v2 plan; `None` picks one to fit the XI.
    pub plan: Option<Plan>,
    /// The plan the club's staff play while `plan` is `None`: the club's house plan. Against
    /// a clearly weaker XI, a deep side comes up to a middle line at kick-off.
    pub house_plan: Plan,
    /// Ground, city and kit colours of the clubs the bundled data knows.
    pub identities: Vec<crate::ClubIdentity>,
    /// The league's ten most recent results (a round's worth), in kick-off order.
    pub recent_results: Vec<FixtureView>,
}
