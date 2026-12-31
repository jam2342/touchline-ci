//! Career matches on v2 (PLAN §2: the managed league plays the detailed engine).
//!
//! The career keeps one record of a match: who started, every change with its second,
//! injuries and shots. Who is on the pitch and when still comes from the M1 model (AI
//! windows, injury clocks, forced changes), so minutes, availability and injuries agree
//! with v1 by construction. v2 plays the football: the changes go in as immediate
//! commands at their whole-minute seconds, and its shots come back onto the record,
//! credited to whoever the record has in that slot at that second.

use crate::fmath::Exact as _;
use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::{
    Change, Command, CornerRoutine, EventKind, Formation, Instructions, Marking, MatchInput,
    MatchOutput,
    Outcome, Plan, PlayerInput, SetPlays, Skills, TeamInput, ValueTable,
    assessment::{Assessment, grade_match},
    ideas::Idea,
    matchup::{self, Usual},
    engine::{RULES, simulate_under},
};
use crate::{
    PersonId, Player, Position, Shot, Substitution, TeamId,
    discipline::{Card, CardKind},
    condition::Readiness,
    engine::{EXTRA_HALF, MATCH_SECONDS, MatchContext, STOPS},
    ideas::Tally,
    positions::{self, Familiarity, Pos},
    rng::WorldRng,
};

/// The v2 engine's match seed for career fixtures, derived from the world's.
const CAREER_SEED: u16 = 0x0110;
/// Spec 03 §5.9's subsystem for AI plan selection, and its draws: the manager's mix of
/// archetypes and the noise on his philosophy.
const TACTICS_AI_PLAN: u16 = 0x0301;
const PLAN_MIX: u16 = 2;
const PLAN_NOISE: u16 = 3;
const PLAN_FORMATION: u16 = 4;
/// Spec 03 §5.9's archetypes, as `phi` = (build-up patience, press height and intensity,
/// vertical tempo, width, back-three propensity, set-piece emphasis, risk): positional
/// play, vertical gegenpress, reactive low block, man-oriented press, direct and
/// dead-ball, back-three wing-backs, flexible pragmatist, possession-light counter.
pub(crate) const ARCHETYPES: [[f64; 7]; 8] = [
    [0.90, 0.75, 0.45, 0.55, 0.30, 0.45, 0.55],
    [0.55, 0.95, 0.85, 0.60, 0.25, 0.50, 0.75],
    [0.35, 0.30, 0.55, 0.45, 0.40, 0.55, 0.35],
    [0.50, 0.85, 0.80, 0.55, 0.80, 0.50, 0.85],
    [0.20, 0.50, 0.80, 0.70, 0.15, 0.95, 0.50],
    [0.45, 0.60, 0.70, 0.85, 0.95, 0.60, 0.55],
    [0.55, 0.50, 0.55, 0.55, 0.35, 0.50, 0.70],
    [0.30, 0.40, 0.75, 0.50, 0.25, 0.55, 0.30],
];
/// Each archetype's weight on the slice's shapes (4-3-3, 4-2-3-1, 4-4-2), from its
/// default shapes in spec 03 §5.9.
const SHAPES: [[f64; 3]; 8] = [
    [1.0, 0.0, 0.0],
    [0.6, 0.1, 0.3],
    [0.0, 0.5, 0.5],
    [0.3, 0.7, 0.0],
    [0.0, 0.4, 0.6],
    [0.4, 0.4, 0.2],
    [0.5, 0.5, 0.0],
    [0.4, 0.6, 0.0],
];
/// Generated managers' archetype mix, `Dirichlet(0.6)`, and the noise on `phi`.
const MIX_ALPHA: f64 = 0.6;
const PHI_NOISE: f64 = 0.06;
/// A deep side comes up against an XI this much weaker on paper (mean ability, home
/// side credited with `HOME_ON_PAPER`). *Prior*.
const OPEN_UP_EDGE: f64 = 1.0;
pub(crate) const HOME_ON_PAPER: f64 = 0.3;

fn is_zero(value: &u8) -> bool {
    *value == 0
}

/// Which engine plays a season of the managed league (PLAN §2: fixed per
/// competition-season). Seasons without an assignment, as in careers saved before v2,
/// play v1.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MatchEngine {
    #[default]
    V1,
    V2,
}

/// A plan change made at a touchline stop. The formation stays as it kicked off.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct PlanChange {
    pub team: TeamId,
    pub second: u32,
    pub plan: Plan,
}

/// What a v2 match was played with: both sides' plans at kick-off and the changes made
/// at stops. With the record's line-ups and changes this replays the match exactly.
#[derive(Clone, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct MatchPlans {
    pub plans: [Plan; 2],
    /// Rules revision 1, from saves made before `rules` was recorded.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub(crate) flank_defence: bool,
    /// The engine rules revision the match was played under (`engine::RULES`); matches
    /// saved before it replay under the original rules or flank defence.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub(crate) rules: u8,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<PlanChange>,
    /// The report's possession-value grades for this managed fixture, saved with the
    /// match's v2 record so season totals can be read without replaying every fixture.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) assessments: BTreeMap<PersonId, Assessment>,
    /// The match's cards, kept in careers with the discipline rule.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub cards: Vec<Card>,
    /// Each player's role load at kick-off, kept in careers with the training rule
    /// (`role_loads`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub loads: Vec<RoleLoad>,
    /// What each side did with each idea (`Idea::ALL`'s order), kept in careers with the ideas
    /// rule.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ideas: Option<[[Tally; 2]; 2]>,
    /// How a knockout tie was settled on the day (M4a D3a); `None` for a league match
    /// or a first leg.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub knockout: Option<Decided>,
}

/// A tie settled in a match: whether it went to extra time, the shootout if there was
/// one, and the side that won (0 home).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Decided {
    pub extra_time: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shootout: Option<[u8; 2]>,
    pub winner: u8,
}

/// How hard a player's role worked him (spec 03 §5.2 `Load` with its duty and the side's
/// tempo and tackling, the slot's `effort` multiplier), in thousandths: `lp` scales a
/// match's load points and `hs` its high-speed points (spec 04 §5.6).
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct RoleLoad {
    pub person: PersonId,
    pub lp: u16,
    pub hs: u16,
}

/// The default roles' average outfield load in the slice's shapes (4-3-3: four at
/// 0.95, 1.3, 1.0, two at 1.15, 0.9, and the holder 0.95), so a default side's
/// outfielders average 100 load points a match.
const OUTFIELD_LOAD: f64 = 1.025;

/// Each player's role load at kick-off; a substitute takes the load of the slot he
/// enters. The load-point share follows spec 04's `LP_match`: 55% from minutes, 45% from
/// accelerations and sprints, which scale with the role. High-speed points are relative
/// to the slot's default role, since spec 04 normalises them by position. Plan changes at
/// a stoppage are not followed.
pub(crate) fn role_loads(input: &MatchInput, substitutions: &[Substitution], rules: u8) -> Vec<RoleLoad> {
    let permille = |x: f64| (x * 1000.0).round().clamp(0.0, 4000.0) as u16;
    let mut loads = Vec::new();
    for side in 0..2 {
        let plan = input.teams[side].plan;
        let defs = plan.slots_under(rules);
        let bases = plan.formation.slots_under(rules);
        for k in 0..11 {
            let load = defs[k].role.load() * defs[k].tune.load * plan.instructions.load();
            let (lp, hs) = (permille(0.55 + 0.45 * load / OUTFIELD_LOAD), permille(load / bases[k].role.load()));
            let mut id = input.teams[side].players[k].id;
            loads.push(RoleLoad { person: id, lp, hs });
            for change in substitutions {
                if change.off == id {
                    id = change.on;
                    loads.push(RoleLoad { person: id, lp, hs });
                }
            }
        }
    }
    loads
}

impl MatchPlans {
    /// The match went to extra time (M4a D3a).
    pub(crate) fn extra_time(&self) -> bool {
        self.knockout.is_some_and(|decided| decided.extra_time)
    }

    /// The plans at kick-off: the managed side's own, or the baseline plan for the XI
    /// picked. From rules revision 6 a side without a plan plays its club's own shape,
    /// which its staff (or the manager's assistant) picked the XI for, so the same XI plays
    /// the same match from either dugout; before it, the shape that fits the XI's units.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn kick_off(
        players: &BTreeMap<PersonId, Player>,
        starting: &[Vec<PersonId>; 2],
        own: [Option<Plan>; 2],
        managers: [u64; 2],
        rng: &WorldRng,
        rules: u8,
        neutral: bool,
    ) -> Self {
        let paper = |side: usize| {
            let xi = &starting[side];
            xi.iter().map(|id| f64::from(players[id].ability)).sum::<f64>() / xi.len().max(1) as f64
        };
        let plans = std::array::from_fn(|side| {
            own[side].unwrap_or_else(|| {
                let xi: Vec<&Player> = starting[side].iter().map(|id| &players[id]).collect();
                let home = if neutral { 0.0 } else if side == 0 { HOME_ON_PAPER } else { -HOME_ON_PAPER };
                let edge = paper(side) - paper(1 - side) + home;
                let house = formation_of(rng, managers[side]);
                let formation = if RULES >= 6 { house } else { formation_for(&xi) };
                baseline(rng, managers[side], formation, edge)
            })
        });
        Self {
            plans, flank_defence: true, rules, changes: Vec::new(),
            assessments: BTreeMap::new(), cards: Vec::new(), loads: Vec::new(), ideas: None, knockout: None,
        }
    }

    /// The ideas rule: each side plays what its club has taken up, answers what it has
    /// rehearsed and may change a setting or two for this rival. The manager's own plan (`own`) says for itself what it uses; how well his
    /// side knows the answers is still the club's.
    pub(crate) fn take_ideas(&mut self, ready: [Readied; 2], own: [bool; 2]) {
        for side in 0..2 {
            let (plan, ready) = (&mut self.plans[side], ready[side]);
            if !own[side] {
                plan.long_throw = ready.throws > 0;
                plan.near_post_counter = ready.guards;
                plan.counter_press_s = if ready.presses > 0 { PRESS_S } else { 0.0 };
                plan.ideas.outlets = ready.outlets;
                if ready.throws > 0 {
                    plan.ideas.throws = ready.throws;
                }
                if ready.presses > 0 {
                    plan.ideas.presses = ready.presses;
                }
                *plan = matchup::answer(*plan, &ready.rival, ready.flexibility);
            }
            plan.ideas.guard = ready.guard;
            plan.ideas.outlet = ready.outlet;
        }
    }

    /// A side's plan in force at a stop: its last change made by then, or its kick-off plan.
    pub(crate) fn in_force(&self, side: usize, team: TeamId, second: u32) -> Plan {
        self.changes
            .iter()
            .rfind(|change| change.team == team && change.second <= second)
            .map_or(self.plans[side], |change| change.plan)
    }

    /// The rules revision to replay the match under.
    pub(crate) fn revision(&self) -> u8 {
        self.rules.max(u8::from(self.flank_defence))
    }

    /// Every plan in range, and changes in time order, made by either side at a stop
    /// before `until`, keeping the formation it kicked off with.
    pub(crate) fn valid(&self, teams: [TeamId; 2], until: u32) -> bool {
        self.plans.iter().all(Plan::valid)
            && self.changes.windows(2).all(|pair| pair[0].second <= pair[1].second)
            && self.changes.iter().all(|change| {
                let side = teams.iter().position(|&team| team == change.team);
                change.plan.valid()
                    && STOPS.contains(&change.second)
                    && change.second <= until
                    && side.is_some_and(|side| {
                        change.plan.formation == self.plans[side].formation
                    })
            })
    }
}

impl Plan {
    /// The ranges the engine and the CLI accept.
    pub fn valid(&self) -> bool {
        (-1.0..=1.0).contains(&self.line)
            && (0.0..=1.0).contains(&self.press)
            && (-2..=2).contains(&self.directness)
            && (0.0..=10.0).contains(&self.counter_press_s)
            && self.takers.valid()
            && self.set_plays.valid()
            && self.roles.valid(self.formation)
            && self.instructions == self.instructions.clamped()
            && self.ideas.valid()
    }
}

/// A club's manager: 0 for the one the career starts with, `n` for the club's `n`th
/// appointment since (the sackings rule, board model 2).
pub(crate) type Hire = u32;

/// The entity a manager's draws are keyed by: the club for its first manager, so every
/// career without sackings draws exactly as before, and a key of its own for each new
/// appointment.
pub(crate) fn manager_entity(team: TeamId, hire: Hire) -> u64 {
    if hire == 0 { team.0 } else { (1 << 40) | (team.0 << 16) | u64::from(hire) }
}

/// A club's philosophy (spec 03 §5.9): a generated manager's `Dirichlet(0.6)` mix of the
/// archetypes plus `N(0, 0.06²)` on each dimension, drawn once per club from the world
/// seed. It stands in for the manager's until managers exist (spec 09). Most clubs mix
/// several schools and land near the middle; a few lean hard on one.
pub(crate) fn philosophy(rng: &WorldRng, team: TeamId) -> [f64; 7] {
    philosophy_of(rng, team.0)
}

/// The philosophy of the manager whose draws are keyed by `entity` (`manager_entity`, or his
/// own key under board model 4): each draws his own, the same way.
pub(crate) fn philosophy_of(rng: &WorldRng, entity: u64) -> [f64; 7] {
    let mix = archetype_mix(rng, entity);
    let noise = rng.stream(TACTICS_AI_PLAN, entity, 0, PLAN_NOISE);
    std::array::from_fn(|d| {
        let mixed: f64 = mix.iter().zip(&ARCHETYPES).map(|(w, a)| w * a[d]).sum();
        let k = 2 * d as u32;
        let z = crate::engine::standard_normal(noise.draw(k), noise.draw(k + 1));
        (mixed + PHI_NOISE * z).clamp(0.0, 1.0)
    })
}

/// A manager's mix of the archetypes, summing to 1. Asked for with every plan and shape,
/// so each manager's is remembered.
fn archetype_mix(rng: &WorldRng, entity: u64) -> [f64; 8] {
    type Mixes = std::collections::HashMap<((u64, u64), u64), [f64; 8]>;
    thread_local! {
        static MIXES: std::cell::RefCell<Mixes> = Default::default();
    }
    let key = (rng.id(), entity);
    if let Some(known) = MIXES.with_borrow(|mixes| mixes.get(&key).copied()) {
        return known;
    }
    let mix = draw_mix(rng, entity);
    MIXES.with_borrow_mut(|mixes| {
        if mixes.len() >= 1 << 12 {
            mixes.clear();
        }
        mixes.insert(key, mix);
    });
    mix
}

fn draw_mix(rng: &WorldRng, entity: u64) -> [f64; 8] {
    let weights: [f64; 8] = std::array::from_fn(|k| {
        gamma(rng.stream(TACTICS_AI_PLAN, entity, k as u64, PLAN_MIX), MIX_ALPHA)
    });
    let total: f64 = weights.iter().sum::<f64>().max(1e-12);
    weights.map(|w| w / total)
}

/// The club's shape (spec 03 §5.9: starting formations drawn at the world seed from the
/// league's mix, through each archetype's default shapes). Each archetype weighs the
/// slice's three shapes by its defaults in spec 03's table, the back-three schools by
/// their nearest back-four shapes; over the archetypes that is about 40% 4-3-3, 40%
/// 4-2-3-1 and 20% 4-4-2, near the league priors (4-2-3-1 ≈ 0.28, 4-3-3 0.22 with
/// 4-1-4-1 0.04, 4-4-2 0.12 of the shapes the slice plays).
pub(crate) fn house_formation(rng: &WorldRng, team: TeamId) -> Formation {
    formation_of(rng, team.0)
}

/// The shape of the manager `entity`.
pub(crate) fn formation_of(rng: &WorldRng, entity: u64) -> Formation {
    let mix = archetype_mix(rng, entity);
    let mut weights = [0.0; 3];
    for (w, shape) in mix.iter().zip(&SHAPES) {
        for (total, s) in weights.iter_mut().zip(shape) {
            *total += w * s;
        }
    }
    let roll = rng.stream(TACTICS_AI_PLAN, entity, 0, PLAN_FORMATION).unit(0)
        * weights.iter().sum::<f64>();
    let pick = if roll < weights[0] {
        0
    } else if roll < weights[0] + weights[1] {
        1
    } else {
        2
    };
    [Formation::F433, Formation::F4231, Formation::F442][pick]
}

/// `Gamma(shape, 1)` from a stream (Marsaglia and Tsang, boosted for shape < 1).
fn gamma(stream: crate::rng::Stream, shape: f64) -> f64 {
    let boost = shape < 1.0;
    let d = if boost { shape + 1.0 } else { shape } - 1.0 / 3.0;
    let c = 1.0 / (9.0 * d).sqrt();
    let mut n = 0;
    let x = loop {
        let z = crate::engine::standard_normal(stream.draw(n), stream.draw(n + 1));
        let u = stream.unit(n + 2);
        n += 3;
        let v = (1.0 + c * z).powi(3);
        if v > 0.0 && u.max(1e-300).exact_ln() < 0.5 * z * z + d - d * v + d * v.exact_ln() {
            break d * v;
        }
        if n > 300 {
            break d;
        }
    };
    if boost { x * stream.unit(n).max(1e-300).exact_powf(1.0 / shape) } else { x }
}

/// How long an AI side's counter-press lasts (spec 03 §5.12 F2).
pub(super) const PRESS_S: f64 = 5.0;

/// Whether a manager of this philosophy believes in an idea whatever the evidence, and has
/// always used it (spec 03 §5.9's signature ideas): the dead-ball schools throw long, the
/// hard-pressing ones press at once. About one manager in four believes in either.
pub(crate) fn believes(idea: Idea, phi: [f64; 7]) -> bool {
    leans(idea, phi) >= 0.0
}

/// How far a philosophy is past the point where its manager believes in an idea.
pub(crate) fn leans(idea: Idea, phi: [f64; 7]) -> f64 {
    match idea {
        Idea::LongThrow => phi[5] - 0.62,
        Idea::CounterPress => phi[1] - 0.68,
    }
}

/// How readily a manager changes his plan for a rival, from 0 to 1: §5.9's last dimension over
/// the archetypes' own reach.
pub(crate) fn flexibility(phi: [f64; 7]) -> f64 {
    ((phi[6] - 0.30) / 0.55).clamp(0.0, 1.0)
}

/// How a club's elevens go into a match under the ideas rule (`world::ideas`): the ideas it
/// uses and how often, in percent, whether it plays the answers to them, and how often each
/// answer will be in place.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct Readied {
    pub throws: u8,
    pub presses: u8,
    pub guards: bool,
    pub guard: u8,
    pub outlets: bool,
    pub outlet: u8,
    /// How the rival usually sets up, and how readily this side's manager bends his own
    /// plan to it (`matchup::answer`).
    pub rival: Usual,
    pub flexibility: f64,
}

/// What each side did with each idea in a match, and how its eleven suited it.
fn tallies(input: &MatchInput, out: &MatchOutput) -> [[Tally; 2]; 2] {
    let mut tallies = [[Tally::default(); 2]; 2];
    let mut sums = [[[0.0; 2]; 2]; 2];
    for (s, net) in super::ideas::values(out) {
        let (side, idea) = (usize::from(s.side), s.idea as usize);
        let tally = &mut tallies[side][idea];
        if s.used {
            tally.used += 1;
            tally.met += u16::from(s.countered);
        } else {
            tally.not += 1;
        }
        sums[side][idea][usize::from(!s.used)] += net;
    }
    for side in 0..2 {
        for idea in Idea::ALL {
            let tally = &mut tallies[side][idea as usize];
            let [gain, usual] = sums[side][idea as usize];
            tally.gain = (gain * 1000.0).round() as i32;
            tally.usual = (usual * 1000.0).round() as i32;
            tally.fit = (super::ideas::suits(idea, &input.teams[side]) * 100.0).round() as i8;
        }
    }
    tallies
}

/// The plan a philosophy plays (spec 03 §5.9's signature, M2 form): press height sets
/// the line, the press and the counter-press; patience and tempo set the directness; a
/// wide school overlaps and a dead-ball school throws long; the team instructions come
/// from `house_instructions`.
pub(crate) fn house_plan(phi: [f64; 7], formation: Formation) -> Plan {
    let [build, press, tempo, width, _, set_pieces, risk] = phi;
    let high = press - 0.6;
    let direct = -2.5 * (build - 0.5) + 1.5 * (tempo - 0.65);
    let line = (2.0 * high).clamp(-0.8, 0.4);
    Plan {
        formation,
        line,
        instructions: house_instructions(phi, line),
        press: (0.5 + 1.3 * high).clamp(0.1, 0.95),
        directness: direct.round().clamp(-1.0, 1.0) as i8,
        counter_press_s: if press >= 0.72 { PRESS_S } else { 0.0 },
        overlap_left: width >= 0.75,
        long_throw: set_pieces >= 0.75,
        set_plays: SetPlays {
            corner: if set_pieces >= 0.75 {
                CornerRoutine::NearPost
            } else if build >= 0.68 {
                CornerRoutine::Short
            } else if width >= 0.70 {
                CornerRoutine::FarPost
            } else {
                CornerRoutine::Mixed
            },
            quick_corners: build >= 0.60 && tempo >= 0.64,
            marking: if press >= 0.73 && risk >= 0.65 {
                Marking::Man
            } else if set_pieces >= 0.63 {
                Marking::Hybrid
            } else {
                Marking::Zonal
            },
            left_up: if risk <= 0.38 { 0 } else { 1 },
            ..SetPlays::default()
        },
        ..Plan::default()
    }
}

/// The team instructions a philosophy gives (spec 03 §5.3 by §5.9's dimensions). Most
/// managers sit near the middle of every dimension (a `Dirichlet(0.6)` mix), so each
/// instruction comes only with a lean: its thresholds are about the top or bottom 10-20% of
/// drawn philosophies, and a typical club sets one or two.
pub(crate) fn house_instructions(phi: [f64; 7], line: f64) -> Instructions {
    let [build, press, tempo, width, _, _, risk] = phi;
    // The reactive school sits deep and breaks; the patient one keeps the ball.
    let reactive = build <= 0.38 && press <= 0.6;
    let patient = build >= 0.6;
    // Gasperini's and Bielsa's man-oriented press (spec 03 A4).
    let man_press = press >= 0.73 && risk >= 0.65;
    let notch = |up: bool, down: bool| i8::from(up) - i8::from(down);
    Instructions {
        tempo: notch(tempo >= 0.76, patient && tempo <= 0.65),
        width: notch(width >= 0.67, width <= 0.51),
        shooting: notch(build <= 0.38 && tempo >= 0.74, patient),
        crossing: notch(width >= 0.65 && build <= 0.42, false),
        risk: notch(risk >= 0.66, risk <= 0.48),
        counter: notch(reactive, patient),
        compact: notch(press <= 0.5, false),
        marking: notch(man_press, reactive && press <= 0.5),
        tackling: notch(man_press, false),
        trap: i8::from(line >= 0.2 && risk >= 0.6),
        ..Instructions::default()
    }
}

/// The plan a club's staff play while its manager has none saved: its philosophy's plan in
/// its house shape (before `baseline`'s matchup term).
pub(crate) fn staff_plan(rng: &WorldRng, team: TeamId) -> Plan {
    house_plan(philosophy(rng, team), house_formation(rng, team))
}

/// The AI's plan at kick-off: its philosophy's plan in the XI's formation, except that a
/// deep side comes up to a middle line against a clearly weaker XI (the matchup term,
/// kept to one rule until spec 03's surrogate is fitted). The score posture adapts it in
/// play.
pub(crate) fn baseline(rng: &WorldRng, manager: u64, formation: Formation, edge: f64) -> Plan {
    let plan = house_plan(philosophy_of(rng, manager), formation);
    if edge >= OPEN_UP_EDGE && plan.line < 0.0 {
        Plan { line: 0.0, press: plan.press.max(0.5), ..plan }
    } else {
        plan
    }
}

/// The formation that fits an XI's outfield counts best, for sides without a plan.
pub fn formation_for(players: &[&Player]) -> Formation {
    let count = |position| players.iter().filter(|p| p.position == position).count();
    let have = [count(Position::Defender), count(Position::Midfielder), count(Position::Forward)];
    [Formation::F433, Formation::F442, Formation::F4231]
        .into_iter()
        .min_by_key(|f| {
            let units = f.units();
            (0..3).map(|k| units[k].abs_diff(have[k])).sum::<usize>()
        })
        .expect("formations")
}

pub(crate) fn player_input(rng: &WorldRng, player: &Player, energy: f64) -> PlayerInput {
    player_input_under(rng, player, energy, RULES)
}

/// The engine's view of a player under a rules revision: his skills and foot from spec
/// 04's attributes (`skills::generate`). From revision 6 they come from his detailed
/// position, his footedness leans to his flank and he carries his position familiarity
/// into the match.
pub(crate) fn player_input_under(
    rng: &WorldRng,
    player: &Player,
    energy: f64,
    rules: u8,
) -> PlayerInput {
    let attributes = super::skills::generate(rng, player, rules);
    PlayerInput {
        id: player.id,
        name: player.name.clone(),
        skills: Skills::from_attributes(&attributes),
        left_footed: attributes.foot == crate::attributes::Foot::Left,
        energy,
        familiarity: if rules >= 6 {
            positions::profile(rng, player).familiarity
        } else {
            Familiarity::default()
        },
    }
}

/// Energy at kick-off from the true condition (spec 04 `start_fatigue`).
fn energy(readiness: Option<&Readiness>) -> f64 {
    readiness.map_or(1.0, |ready| 1.0 - Readiness::start_fatigue(ready.condition))
}

/// What the staff pay, in latent ability, for each unit of missing familiarity when they
/// put a player in a slot: spec 06 §5.17's `β_F` prior. A centre-back at right-back
/// (0.55) costs 0.18, about half a point of displayed ability, so a tired full-back
/// makes way for a fresh centre-back only when the gap in readiness is real.
pub(crate) const SLOT_COST: f64 = 0.4;

/// The rules revision a new match between `teams` kicks off under its laws. English and
/// test careers without discipline still play revision 13, including their saved hashes.
/// Discipline selects 16, morale adds 17, the English environment rule adds 18 and the ideas
/// rule 19.
pub(crate) fn kick_off_rules(teams: [TeamId; 2], laws: crate::matchday::Laws) -> u8 {
    match crate::league::domestic_pack(teams) {
        _ if laws.cards && laws.confidence && laws.ideas.is_some() => super::engine::IDEAS_RULES,
        _ if laws.cards && laws.confidence && laws.environment => super::engine::ENVIRONMENT_RULES,
        _ if laws.cards && laws.confidence => super::engine::MORALE_RULES,
        _ if laws.cards => super::engine::DISCIPLINE_RULES,
        None | Some(crate::PREMIER_LEAGUE) if RULES == 14 => 13,
        _ => RULES,
    }
}

/// The rules revision from which the staff also judge a player in a slot by his skills
/// there (spec 06 §5.17's `ê_{p,r}`): before it they saw only his overall estimate and
/// his familiarity, and played strikers at centre-back.
pub(crate) const SLOT_FIT_RULES: u8 = 16;

/// Latent ability the staff deduct per unit of skill shortfall in a slot
/// (`skills::slot_fit`, in skill z). Fitted on `diag_slot_value`: with ARS's XI, a
/// natural 14/20 centre-back earns about 0.1 points a match more than a 15/20 winger or
/// striker there (fit −1.0 to −1.2), about 3-5 display points of ability (1-1.7
/// latent) against the 0.3 familiarity alone charged. Only a shortfall counts: a
/// centre-back reads above a full-back's template, but plays there no better.
pub(crate) const FIT_COST: f64 = 1.0;

/// What the staff deduct, in latent ability, for playing `player` at `pos` under a rules
/// revision: `SLOT_COST` per unit of missing familiarity and, from `SLOT_FIT_RULES`,
/// `FIT_COST` per unit of skill shortfall.
pub(crate) fn slot_cost(rng: &WorldRng, player: &Player, pos: Pos, rules: u8) -> f64 {
    SlotReport::new(rng, player, rules).cost(pos)
}

/// The staff's reading of one player, to cost him in several slots.
pub(crate) struct SlotReport {
    profile: positions::Profile,
    /// From `SLOT_FIT_RULES`.
    skills: Option<Skills>,
}

impl SlotReport {
    pub(crate) fn new(rng: &WorldRng, player: &Player, rules: u8) -> Self {
        Self {
            profile: positions::profile(rng, player),
            skills: (rules >= SLOT_FIT_RULES).then(|| Skills::derive_under(rng, player, rules)),
        }
    }

    /// `slot_cost` at `pos`.
    pub(crate) fn cost(&self, pos: Pos) -> f64 {
        let mut cost = SLOT_COST * (1.0 - self.profile.familiarity.at(pos));
        if let Some(skills) = &self.skills {
            cost -= FIT_COST * super::skills::slot_fit(skills, pos, self.profile.primary).min(0.0);
        }
        cost
    }
}

/// Place an XI in the formation's slots under a rules revision. From revision 6 the
/// keeper goes in goal and the outfielders where their familiarity is highest in total,
/// a left-footer preferred on the left flank and a right-footer on the right; before
/// it, by units (`arrange_by_units`).
pub(crate) fn arrange_under(
    rng: &WorldRng,
    players: &[&Player],
    formation: Formation,
    rules: u8,
) -> Vec<PersonId> {
    if rules < 6 || players.len() != 11 {
        return arrange_by_units(rng, players, formation);
    }
    placement(rng, players, formation)
}

/// An XI of eleven placed by familiarity.
/// Ties (two natural centre-backs) go by player id, not the order of the sheet, so the
/// same XI is placed the same way from either dugout.
fn placement(rng: &WorldRng, players: &[&Player], formation: Formation) -> Vec<PersonId> {
    let mut players = players.to_vec();
    players.sort_by_key(|p| p.id);
    let slots = formation.positions();
    let profiles: Vec<_> = players.iter().map(|p| positions::profile(rng, p)).collect();
    let keeper = (0..players.len())
        .max_by(|&a, &b| {
            let fam = |k: usize| profiles[k].familiarity.at(Pos::GK);
            fam(a).total_cmp(&fam(b)).then(players[b].id.cmp(&players[a].id))
        })
        .expect("eleven players");
    let outfield: Vec<usize> = (0..players.len()).filter(|&k| k != keeper).collect();
    let left: Vec<bool> = players.iter().map(|p| positions::left_footed(rng, p, 6)).collect();
    let score: Vec<Vec<f64>> = slots[1..]
        .iter()
        .map(|&slot| {
            outfield
                .iter()
                .map(|&k| {
                    let foot = (slot.left_side() && left[k]) || (slot.right_side() && !left[k]);
                    profiles[k].familiarity.at(slot) + if foot { 0.03 } else { 0.0 }
                })
                .collect()
        })
        .collect();
    let picked = positions::assign(&score);
    let mut order = vec![players[keeper].id];
    order.extend(picked.iter().map(|&j| players[outfield[j]].id));
    order
}

/// The staff's best XI for a formation's positions from the candidates (rules revision
/// 6): the keeper with the highest `utility`, then the ten outfielders whose utility,
/// less the cost of playing them in their slot (`slot_cost` under `rules`), is highest
/// in total. Short of ten outfielders, all of them play.
pub(crate) fn best_xi(
    rng: &WorldRng,
    candidates: &[&Player],
    formation: Formation,
    rules: u8,
    utility: impl Fn(&Player) -> f64,
) -> Vec<PersonId> {
    let mut xi = Vec::new();
    let keeper = candidates
        .iter()
        .filter(|p| p.position == Position::Goalkeeper)
        .max_by(|a, b| utility(a).total_cmp(&utility(b)).then(b.id.cmp(&a.id)));
    if let Some(keeper) = keeper {
        xi.push(keeper.id);
    }
    let outfield: Vec<&Player> =
        candidates.iter().copied().filter(|p| p.position != Position::Goalkeeper).collect();
    let slots = &formation.positions()[1..];
    if outfield.len() <= slots.len() {
        xi.extend(outfield.iter().map(|p| p.id));
        return xi;
    }
    let values: Vec<f64> = outfield.iter().map(|p| utility(p)).collect();
    let reports: Vec<_> = outfield.iter().map(|p| SlotReport::new(rng, p, rules)).collect();
    let score: Vec<Vec<f64>> = slots
        .iter()
        .map(|&slot| {
            (0..outfield.len())
                .map(|k| values[k] - reports[k].cost(slot))
                .collect()
        })
        .collect();
    xi.extend(positions::assign(&score).into_iter().map(|k| outfield[k].id));
    xi
}

/// Place an XI in the formation's slot order by units (before rules revision 6):
/// keeper, back line (the two quickest, least aerial defenders at full-back, a
/// left-footer on the left), midfield, attack. When the XI does not fit the formation,
/// players fill the slots in that order anyway.
pub(crate) fn arrange_by_units(
    rng: &WorldRng,
    players: &[&Player],
    formation: Formation,
) -> Vec<PersonId> {
    let rank = |p: &Player| match p.position {
        Position::Goalkeeper => 0,
        Position::Defender => 1,
        Position::Midfielder => 2,
        Position::Forward => 3,
    };
    let mut order: Vec<&Player> = players.to_vec();
    order.sort_by(|a, b| {
        rank(a).cmp(&rank(b)).then(b.ability.cmp(&a.ability)).then(a.id.cmp(&b.id))
    });
    let keeper = order.remove(0);
    let [d, m, _] = formation.units();
    let mut back: Vec<&Player> = order.drain(..d.min(order.len())).collect();
    // The unit-based skills of revisions before 6, which this arrangement belongs to.
    let fit = |p: &Player| Skills::derive_under(rng, p, 5).full_back_fit();
    back.sort_by(|a, b| fit(b).total_cmp(&fit(a)).then(a.id.cmp(&b.id)));
    let mut slots = vec![keeper.id];
    if back.len() >= 2 {
        let left = |p: &Player| rng.draw(0x0405, p.id.0, 1, 2, 0) >> 62 == 0;
        let (mut first, mut second) = (back[0], back[1]);
        if !left(first) && left(second) {
            std::mem::swap(&mut first, &mut second);
        }
        slots.push(first.id);
        slots.extend(back[2..].iter().map(|p| p.id));
        slots.push(second.id);
    } else {
        slots.extend(back.iter().map(|p| p.id));
    }
    let mids: Vec<&Player> = order.drain(..m.min(order.len())).collect();
    slots.extend(mids.iter().map(|p| p.id));
    slots.extend(order.iter().map(|p| p.id));
    slots
}

/// The formation position each player of a v2 match played: the starters' slots as the
/// match placed them, and a substitute's the slot of the player he replaced.
pub(crate) fn slot_positions(
    rng: &WorldRng,
    players: &BTreeMap<PersonId, Player>,
    starting: &[Vec<PersonId>; 2],
    substitutions: &[Substitution],
    plans: &MatchPlans,
) -> BTreeMap<PersonId, Pos> {
    let mut slots = BTreeMap::new();
    for side in 0..2 {
        let xi: Vec<&Player> = starting[side].iter().map(|id| &players[id]).collect();
        let formation = plans.plans[side].formation;
        let order = arrange_under(rng, &xi, formation, plans.revision());
        slots.extend(order.into_iter().zip(formation.positions()));
    }
    let mut changes: Vec<&Substitution> = substitutions.iter().collect();
    changes.sort_by_key(|change| change.second);
    for change in changes {
        if let Some(&pos) = slots.get(&change.off) {
            slots.insert(change.on, pos);
        }
    }
    slots
}

/// The v2 match for a career fixture with the record's changes so far.
pub(crate) fn match_input(
    ctx: &MatchContext<'_>,
    starting: &[Vec<PersonId>; 2],
    substitutions: &[Substitution],
    plans: &MatchPlans,
) -> MatchInput {
    let teams: [TeamInput; 2] = std::array::from_fn(|side| {
        let xi: Vec<&Player> = starting[side].iter().map(|id| &ctx.players[id]).collect();
        let rules = plans.revision();
        let slots = arrange_under(ctx.rng, &xi, plans.plans[side].formation, rules);
        let input = |id: &PersonId| {
            let ready = ctx.readiness.get(id);
            let mut input = player_input_under(ctx.rng, &ctx.players[id], energy(ready), rules);
            if rules >= super::engine::MORALE_RULES {
                input.skills.shift_execution(ready.map_or(0.0, |ready| ready.confidence));
            }
            input
        };
        let club = ctx.teams[side];
        TeamInput {
            team: club,
            code: String::new(),
            plan: plans.plans[side],
            players: slots.iter().map(input).collect(),
            bench: ctx.benches[side].iter().map(input).collect(),
        }
    });
    let mut on: [Vec<PersonId>; 2] =
        std::array::from_fn(|side| teams[side].players.iter().map(|p| p.id).collect());
    let mut commands = Vec::new();
    for change in substitutions {
        let Some(side) = (0..2).find(|&side| on[side].contains(&change.off)) else {
            continue;
        };
        let slot = on[side].iter().position(|&id| id == change.off).expect("found above");
        let Some(bench) = teams[side].bench.iter().position(|p| p.id == change.on) else {
            continue;
        };
        on[side][slot] = change.on;
        commands.push(Command {
            side: side as u8,
            after_s: f64::from(change.second),
            change: Change::Sub { off: slot as u8, on: bench as u8 },
            immediate: true,
        });
    }
    for change in &plans.changes {
        let side = usize::from(change.team == ctx.teams[1]);
        commands.push(Command {
            side: side as u8,
            after_s: f64::from(change.second),
            change: Change::Plan(change.plan),
            immediate: true,
        });
    }
    let starters = || starting.iter().flatten().map(|id| &ctx.players[id]);
    let real = starters().filter(|p| p.seeded.as_ref().is_some_and(|s| s.seed.is_real())).count();
    MatchInput {
        fixture: ctx.id.0,
        seed: ctx.rng.draw(CAREER_SEED, 0, 0, 0, 0),
        teams,
        record_positions: false,
        record_options: false,
        commands,
        adapt: ctx.ai,
        division: match crate::europe::Night::of(ctx.id) {
            Some(_) => super::EUROPE,
            None => crate::league::tier_of(ctx.id),
        },
        real: real as f64 / starters().count().max(1) as f64,
        knockout: ctx.knockout,
    }
}

/// Who the record has in each slot at `second`.
fn occupant(
    input: &MatchInput,
    substitutions: &[Substitution],
    side: usize,
    slot: usize,
    second: u32,
) -> PersonId {
    let mut id = input.teams[side].players[slot].id;
    for change in substitutions.iter().filter(|change| change.second <= second) {
        if change.off == id {
            id = change.on;
        }
    }
    id
}

/// The record's shots before `until` from a v2 match: on the match clock, at most one
/// a second per team, credited to the record's player in the shooting slot. The record
/// has no added time, so shots in second-half added time fold onto its last seconds.
/// From rules revision 6 a crowded shot moves on only up to the next stop, so a stop's
/// shots are the same whether the match pauses there or plays through (before it, two
/// shots in the last second of first-half added time could land either side of 45′).
pub(crate) fn shots(
    ctx: &MatchContext<'_>,
    input: &MatchInput,
    out: &MatchOutput,
    substitutions: &[Substitution],
    until: u32,
    rules: u8,
) -> Vec<Shot> {
    let mut taken: BTreeMap<(u32, usize), ()> = BTreeMap::new();
    let mut shots = Vec::new();
    let resolved = |e: &&super::Event| e.kind == EventKind::Shot && e.outcome != Outcome::None;
    for e in out.events.iter().filter(resolved) {
        let clock = out.clock(e.t);
        if until < MATCH_SECONDS && clock >= f64::from(until) {
            break;
        }
        let side = usize::from(e.team);
        let goal = e.outcome == Outcome::Goal;
        let mut second = (clock as u32).clamp(1, until - 1);
        let limit = if rules >= 6 {
            let stops = STOPS.into_iter().chain((until > MATCH_SECONDS).then_some([MATCH_SECONDS, EXTRA_HALF]).into_iter().flatten());
            stops.into_iter().find(|&stop| stop > second).unwrap_or(until.max(MATCH_SECONDS)).min(until)
        } else {
            until
        };
        while taken.contains_key(&(second, side)) && second + 1 < limit {
            second += 1;
        }
        if taken.contains_key(&(second, side)) {
            if !goal {
                continue;
            }
            // A goal in the last second's crowd: the nearest free second before it.
            while second > 1 && taken.contains_key(&(second, side)) {
                second -= 1;
            }
        }
        taken.insert((second, side), ());
        let slot = usize::from(e.actor) % 11;
        shots.push(Shot {
            second,
            team: ctx.teams[side],
            shooter: occupant(input, substitutions, side, slot, second),
            goal,
            xg_milli: Some((f64::from(e.xg) * 1000.0).round().clamp(1.0, 999.0) as u16),
            on_target: Some(matches!(e.outcome, Outcome::Goal | Outcome::Saved)),
        });
    }
    shots.sort_by_key(|shot| (shot.second, shot.team));
    shots
}

/// The career fixture on v2 with positions recorded for the viewer (spec 11): the same
/// football as `play`, since recording draws nothing from the match streams.
pub(crate) fn watch(
    ctx: &MatchContext<'_>,
    starting: &[Vec<PersonId>; 2],
    substitutions: &[Substitution],
    plans: &MatchPlans,
) -> (MatchInput, MatchOutput) {
    let mut input = match_input(ctx, starting, substitutions, plans);
    input.record_positions = true;
    let out = simulate_under(&input, ValueTable::cached(), plans.revision());
    (input, out)
}

/// Play the career fixture on v2 and record its shots and assessed appearances.
pub(crate) fn play(
    ctx: &MatchContext<'_>,
    starting: &[Vec<PersonId>; 2],
    substitutions: &[Substitution],
    plans: &mut MatchPlans,
    until: u32,
) -> Vec<Shot> {
    let input = match_input(ctx, starting, substitutions, plans);
    let values = ValueTable::cached();
    let out = simulate_under(&input, values, plans.revision());
    if until >= MATCH_SECONDS {
        plans.knockout = out.knockout.and_then(|settled| {
            Some(Decided {
                extra_time: settled.extra_at.is_some(),
                shootout: settled.shootout,
                winner: settled.winner?,
            })
        });
    }
    if plans.revision() >= 5 && ctx.ai.contains(&false) {
        plans.assessments = grade_match(&input, &out, until, values);
    }
    if ctx.cards {
        plans.cards = cards(&input, &out, substitutions, until);
    }
    if ctx.loads {
        plans.loads = role_loads(&input, substitutions, plans.revision());
    }
    if plans.revision() >= super::engine::IDEAS_RULES {
        plans.ideas = Some(tallies(&input, &out));
    }
    shots(ctx, &input, &out, substitutions, until, plans.revision())
}

/// The record's cards before `until`, credited like shots to the record's player in the
/// slot. A straight red is for denying a goal when the foul was in the fouled side's
/// last 35 m and central, the zone where the engine's denial reds come from.
pub(crate) fn cards(
    input: &MatchInput,
    out: &MatchOutput,
    substitutions: &[Substitution],
    until: u32,
) -> Vec<Card> {
    let mut yellows = [0_u8; 22];
    let mut cards = Vec::new();
    for e in &out.events {
        // A substitute takes the slot with a clean record.
        if e.kind == EventKind::Sub {
            yellows[usize::from(e.actor)] = 0;
        }
        if !matches!(e.kind, EventKind::Yellow | EventKind::Red) {
            continue;
        }
        let clock = out.clock(e.t);
        if until < MATCH_SECONDS && clock >= f64::from(until) {
            break;
        }
        let actor = usize::from(e.actor);
        let kind = match e.kind {
            EventKind::Yellow => {
                yellows[actor] += 1;
                if yellows[actor] >= 2 { CardKind::SecondYellow } else { CardKind::Yellow }
            }
            _ if yellows[actor] >= 2 => continue,
            _ => {
                let fouled = 1 - usize::from(e.team);
                let (x, y) = (f64::from(e.at.0), f64::from(e.at.1));
                let x = if fouled == 0 { x } else { super::geom::LENGTH - x };
                if x > 70.0 && (y - super::geom::WIDTH / 2.0).abs() < 20.0 {
                    CardKind::Denial
                } else {
                    CardKind::Red
                }
            }
        };
        let second = (clock as u32).clamp(1, until - 1);
        let side = usize::from(e.team);
        let person = occupant(input, substitutions, side, actor % 11, second);
        cards.push(Card { second, person, kind });
    }
    cards
}
