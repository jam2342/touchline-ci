//! Match engine v2: possession chains with player-level assignments (spec 01, M2 slice).
//!
//! v2 runs beside the calibrated v1 engine. Careers still play v1; v2 is reached through
//! `sim-cli v2 ...` for single matches, the chain inspector, calibration runs and the
//! paired tactical experiments (spec 02 §5, PLAN §13). The slice follows spec 01 §2
//! "In (M2 slice)" with *prior* parameters; the full fit, the 2026/27 restart clocks,
//! stoppage time and the v1 parity work belong to M6.

pub mod assessment;
pub mod book;
pub mod brief;
pub mod career;
mod engine;
pub mod experiment;
pub mod feed;
pub mod geom;
pub mod ideas;
pub mod matchup;
pub mod matrix;
pub mod preview;
pub mod skills;
pub mod tactics;
pub mod value;

#[cfg(test)]
mod tests;

use std::collections::BTreeMap;

use serde::Serialize;

pub use engine::{
    Chain, Considered, Event, EventKind, Frame, IDEAS_RULES, MORALE_RULES, MatchOutput, Outcome, RULES,
    Settled, TeamStats, simulate,
};
pub(crate) use engine::EUROPE;
pub use skills::Skills;
pub use tactics::{
    CornerRoutine, Duty, Formation, FreeKickChoice, Ideas, Instructions, Marking, Plan, RoleId, Roles,
    SetPiece, SetPlays, SlotRole, Takers, Triggers,
};
pub use value::ValueTable;

use crate::{
    PersonId, Player, TeamId, WorldError, league::ImportedLeague, matchday::Club,
    positions::Familiarity, rng::WorldRng,
};

#[derive(Clone, Debug, Serialize)]
pub struct PlayerInput {
    pub id: PersonId,
    pub name: String,
    pub skills: Skills,
    pub left_footed: bool,
    /// Energy at kick-off or on coming on, 0.2-1 (1 = fully fresh): the career sets it
    /// from the player's condition.
    pub energy: f64,
    /// Familiarity with each position (spec 04 §5.5). From rules revision 6 a player
    /// pays `positions::penalty` on his positional skills in a slot he does not know.
    #[serde(skip_serializing_if = "Familiarity::is_natural")]
    pub familiarity: Familiarity,
}

#[derive(Clone, Debug, Serialize)]
pub struct TeamInput {
    pub team: TeamId,
    pub code: String,
    pub plan: Plan,
    /// The XI in formation slot order (spec 03 `Formation::slots`).
    pub players: Vec<PlayerInput>,
    pub bench: Vec<PlayerInput>,
}

#[derive(Clone, Debug)]
pub struct MatchInput {
    pub fixture: u64,
    pub seed: u64,
    pub teams: [TeamInput; 2],
    /// Write per-step positions for the 2D viewer (spec 01 §8 viewer feed).
    pub record_positions: bool,
    /// Keep the options each carrier considered, for the chain inspector.
    pub record_options: bool,
    /// Touchline changes, each applied at the first stoppage at or after its time.
    pub commands: Vec<Command>,
    /// Which sides an AI manager runs: they change posture with the score and the clock
    /// (spec 03 §5.10). A human-managed side keeps its plan until its manager changes it.
    pub adapt: [bool; 2],
    /// The division the match is played in (1 = the top): the English world's
    /// Championship has its own profile from rules revision 14.
    pub division: u8,
    /// The share of the two elevens who are real players: a lower division's profile is
    /// fitted on generated squads, and the real ones shoot differently (`engine::real`).
    pub real: f64,
    /// A cup tie that must be decided (M4a D3): extra time and a shootout if the tie is
    /// level after 90 minutes. `None` for every league match, which plays exactly as
    /// before.
    pub knockout: Option<Knockout>,
}

/// How a knockout match settles a tie (IFAB Laws 7 and 10).
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Knockout {
    /// This match must produce a winner of the tie: a single-leg tie or a second leg.
    /// A first leg plays 90 minutes like a league match.
    pub decide: bool,
    /// Goals from the earlier leg, for this match's home and away side, so the second
    /// leg goes to extra time only when the aggregate is level (no away goals).
    pub carry: [u8; 2],
    /// A neutral venue (the playoff final): no home edge.
    pub neutral: bool,
    /// What settles the tie if it is level after 90 minutes.
    #[serde(skip_serializing_if = "Level::is_default")]
    pub level: Level,
    /// The managers play to the score over both legs, not the day's: a side two up from the
    /// first leg protects its lead from kick-off, and one behind chases. The cups' second
    /// legs do (M8); England's and Germany's older playoffs keep the day's score, because
    /// matches already played must not change.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub aggregate: bool,
}

/// How a tie that is level after 90 minutes is settled.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
pub enum Level {
    /// Extra time, then a shootout.
    #[default]
    ExtraTime,
    /// Straight to a shootout (France's playoffs).
    Penalties,
    /// Extra time, then the home side goes through: the better-placed club, which hosts
    /// the deciding match (Spain's playoffs).
    HomeAfterExtraTime,
    /// The home side goes through on the final whistle, as the better-placed club
    /// (Italy's playoffs and playouts).
    Home,
}

impl Level {
    /// Whether a level tie plays extra time.
    pub fn extra_time(self) -> bool {
        matches!(self, Level::ExtraTime | Level::HomeAfterExtraTime)
    }

    /// Whether a tie still level goes to kicks from the penalty mark.
    pub fn shootout(self) -> bool {
        matches!(self, Level::ExtraTime | Level::Penalties)
    }

    fn is_default(&self) -> bool {
        *self == Level::default()
    }
}

/// A substitution or plan change queued from the touchline (spec 11 §5.4): it reaches
/// the pitch at the first stoppage at or after `after_s` match seconds. Re-simulating
/// with the same commands reproduces the match, and everything before that stoppage is
/// the same as without them.
#[derive(Clone, Debug, Serialize)]
pub struct Command {
    /// 0 = home.
    pub side: u8,
    /// On the match clock: 0-2700 first half, 2700-5400 second half (first-half added
    /// time folds onto 45:00; second-half added time runs past 5400).
    pub after_s: f64,
    pub change: Change,
    /// Apply at the next action rather than the next stoppage: the career's changes are
    /// timed to the whole minute by its own substitution model.
    pub immediate: bool,
}

#[derive(Clone, Copy, Debug, Serialize)]
pub enum Change {
    /// Formation slot `off` (0-10) leaves; bench player `on` replaces him in that slot.
    Sub { off: u8, on: u8 },
    /// New style and instructions. The formation stays: a shape change needs a new XI
    /// order, which arrives with the managed match.
    Plan(Plan),
}

/// Generated Premier League squads with derived v2 skills, for the CLI and experiments.
pub struct Squads {
    rng: WorldRng,
    clubs: BTreeMap<TeamId, Club>,
    players: BTreeMap<PersonId, Player>,
}

impl Squads {
    pub fn premier_league(seed: u64) -> Result<Self, WorldError> {
        Self::of(ImportedLeague::load()?, seed)
    }

    pub(crate) fn of(league: ImportedLeague, seed: u64) -> Result<Self, WorldError> {
        let managed = *league.clubs.keys().next().expect("20 clubs");
        let state = crate::matchday::MatchdayState::generated(
            crate::SimInstant::from_seconds(0),
            seed,
            managed,
            league.clubs.clone(),
            Some(league.source.clone()),
            &league.strengths,
        );
        Ok(Self { rng: WorldRng::new(seed), clubs: league.clubs, players: state.players })
    }

    /// The squads of a career with others made up at the strengths given, for a diagnostic.
    #[cfg(test)]
    pub(crate) fn with_guests(state: &crate::matchday::MatchdayState, seed: u64, guests: impl Iterator<Item = (TeamId, f64)>) -> Self {
        let rng = WorldRng::new(seed);
        let (mut clubs, mut players) = (state.clubs.clone(), state.players.clone());
        let mut names = crate::names::NameGenerator::new(&rng, None);
        for (team, strength) in guests {
            let who = |index: usize| (PersonId(team.0 * 100 + index as u64 + 1), team.0 * 100 + index as u64 + 1);
            for player in crate::matchday::squad(&rng, team, strength, crate::SimInstant::from_seconds(0), who, &mut names) {
                players.insert(player.id, player);
            }
            clubs.insert(team, Club { id: team, code: "GST".into(), short_name: "Guest".into(), name: "Guest".into() });
        }
        Self { rng, clubs, players }
    }

    pub fn club(&self, code: &str) -> Option<TeamId> {
        self.clubs.values().find(|club| club.code.eq_ignore_ascii_case(code)).map(|club| club.id)
    }

    pub fn codes(&self) -> Vec<String> {
        self.clubs.values().map(|club| club.code.clone()).collect()
    }

    pub fn player(&self, id: PersonId) -> Option<&Player> {
        self.players.get(&id)
    }

    /// The strongest XI for the formation, players placed in slot order: under rules
    /// revision 6 the best eleven for the formation's positions (ability less the cost
    /// of playing a player out of position), before it the best of each unit.
    pub fn team(&self, team: TeamId, plan: Plan) -> TeamInput {
        let input =
            |player: &Player| career::player_input_under(&self.rng, player, 1.0, RULES);
        let mut squad: Vec<&Player> =
            self.players.values().filter(|player| player.team == team).collect();
        squad.sort_by(|a, b| b.ability.cmp(&a.ability).then(a.id.cmp(&b.id)));
        let xi = career::best_xi(&self.rng, &squad, plan.formation, RULES, |p| {
            crate::engine::latent(p.ability)
        });
        let chosen: Vec<&Player> =
            squad.iter().copied().filter(|p| xi.contains(&p.id)).collect();
        let slots = career::arrange_under(&self.rng, &chosen, plan.formation, RULES);
        let players = slots.iter().map(|id| input(&self.players[id])).collect();
        let bench = squad
            .iter()
            .filter(|p| !xi.contains(&p.id))
            .take(9)
            .map(|p| input(p))
            .collect();
        let code = self.clubs[&team].code.clone();
        TeamInput { team, code, plan, players, bench }
    }

    pub fn input(&self, home: TeamInput, away: TeamInput, fixture: u64, seed: u64) -> MatchInput {
        MatchInput {
            fixture,
            seed,
            teams: [home, away],
            record_positions: false,
            record_options: false,
            commands: Vec::new(),
            adapt: [true; 2],
            division: 1,
            real: 0.0,
            knockout: None,
        }
    }
}
