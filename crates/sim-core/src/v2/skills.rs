//! The engine's skill subset (spec 01 §4 `SkillVec`) and the M2 adapter that gives the
//! generated squads spec 04's attributes. M1 players carry one ability rating and a
//! position; the adapter spreads that rating over the attributes with position profiles
//! and deterministic per-player noise, keyed by the world seed (`generate`). The engine
//! reads `Skills`, which copies one catalogue attribute per skill
//! (`Skills::from_attributes`).

use serde::Serialize;

use crate::{
    Player, Position,
    attributes::{
        Attributes, Foot, HEIGHT_MEAN_CM, HEIGHT_SD_CM, Source, Sources, WEAK_FOOT_SOURCE,
        WEIGHT_SOURCE, gk, gk_at, mental, mental_at, phys, phys_at, tech, tech_at,
    },
    engine::LEAGUE_MEAN_Z,
    positions::{self, Pos},
    rng::WorldRng,
};

const SKILL_PROFILE: u16 = 0x0405;
pub(crate) const BASE_SPREAD: f64 = 0.45;

/// Truth skills as z-scores against the league reference (0 = an average Premier
/// League player at that skill).
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct Skills {
    pub pass: f64,
    pub vision: f64,
    pub first_touch: f64,
    pub dribble: f64,
    pub finish: f64,
    pub header: f64,
    pub cross: f64,
    pub long_pass: f64,
    pub long_throw: f64,
    pub tackle: f64,
    pub mark: f64,
    pub intercept: f64,
    pub aerial: f64,
    pub strength: f64,
    pub pace: f64,
    pub stamina: f64,
    pub decisions: f64,
    pub composure: f64,
    pub anticipation: f64,
    pub aggression: f64,
    pub work_rate: f64,
    pub gk_handling: f64,
    pub gk_reflex: f64,
    pub gk_command: f64,
    pub penalty: f64,
    /// Free kicks at goal: placement, curve and power over the wall (spec 03 §5.5
    /// `score_fk_direct`). Decides direct free kicks from rules revision 4.
    pub free_kick: f64,
    /// Height as a z-score (SD 6.5 cm around 181 cm).
    pub height: f64,
}

/// Throw range in metres from the long-throw skill: an average player reaches about
/// 18 m, a specialist 26-34 m, enough to find the near post from the last 20 m of the
/// touchline (spec 03 F1: a weak thrower has range < 18 m).
pub fn throw_range(z: f64) -> f64 {
    18.0 + 7.0 * z
}

/// Skill offsets by unit before rules revision 6: (pass, vision, touch, dribble, finish,
/// header, cross, long, tackle, mark, intercept, aerial, strength, pace), then height and
/// free kicks.
fn unit_offsets(unit: Position) -> ([f64; 14], f64, f64) {
    match unit {
        Position::Goalkeeper => (
            [-1.2, -1.5, -1.0, -2.5, -3.0, -2.0, -2.5, -0.6, -2.5, -2.5, -2.0, 0.5, 0.0, -1.0],
            1.0,
            -2.0,
        ),
        Position::Defender => (
            [-0.2, -0.4, -0.2, -0.5, -0.9, 0.4, -0.2, 0.0, 0.5, 0.5, 0.4, 0.5, 0.3, 0.0],
            0.5,
            -0.3,
        ),
        Position::Midfielder => (
            [0.4, 0.4, 0.3, 0.1, -0.3, -0.3, 0.1, 0.3, 0.1, 0.0, 0.2, -0.3, -0.1, 0.0],
            -0.3,
            0.2,
        ),
        Position::Forward => (
            [-0.1, 0.0, 0.2, 0.4, 0.6, 0.1, 0.0, -0.3, -0.7, -0.8, -0.5, 0.0, 0.0, 0.35],
            0.0,
            0.1,
        ),
    }
}

/// What the outfield positions' offsets give up to the unit offsets, in their order, then
/// height and free kicks. The 4-2-3-1's wingers were midfielders under the unit offsets
/// and are forwards in their positions, so its XI gained 1.9 in finishing and lost 1.75
/// in marking; the 4-4-2's two strikers gained 0.9 in finishing. Taking off the mean
/// gain of the three house XIs keeps the league's average XI where rules revision 5 was
/// calibrated, and leaves the positions' differences from one another as they are.
const CENTRE: [f64; 16] = [
    -0.042, -0.053, 0.003, 0.058, 0.077, -0.003, -0.005, -0.063, -0.06, -0.06, -0.055, 0.0,
    0.01, 0.068, -0.013, -0.007,
];

/// Skill offsets by detailed position (rules revision 6), in the unit offsets' order:
/// (pass, vision, touch, dribble, finish, header, cross, long, tackle, mark, intercept,
/// aerial, strength, pace), then height and free kicks. Centre-backs are the tall,
/// aerial markers, full-backs quicker crossers, holders the tacklers and interceptors,
/// creators the passers, wingers the dribblers and strikers the finishers. Outfielders
/// are centred on the unit offsets by `CENTRE`.
fn position_offsets(pos: Pos) -> ([f64; 14], f64, f64) {
    let (mut o, height, free_kick) = raw_position_offsets(pos);
    if pos == Pos::GK {
        return (o, height, free_kick);
    }
    for (value, centre) in o.iter_mut().zip(CENTRE) {
        *value -= centre;
    }
    (o, height - CENTRE[14], free_kick - CENTRE[15])
}

fn raw_position_offsets(pos: Pos) -> ([f64; 14], f64, f64) {
    use Pos::*;
    match pos {
        GK => (
            [-1.2, -1.5, -1.0, -2.5, -3.0, -2.0, -2.5, -0.6, -2.5, -2.5, -2.0, 0.5, 0.0, -1.0],
            1.0,
            -2.0,
        ),
        CB => (
            [-0.3, -0.5, -0.3, -0.8, -1.0, 0.7, -0.6, 0.0, 0.6, 0.7, 0.5, 0.8, 0.6, -0.25],
            0.9,
            -0.4,
        ),
        RB | LB => (
            [-0.05, -0.25, -0.05, -0.1, -0.8, 0.05, 0.3, 0.0, 0.4, 0.3, 0.3, 0.15, 0.0, 0.3],
            0.05,
            -0.2,
        ),
        RWB | LWB => (
            [0.0, -0.1, 0.1, 0.2, -0.6, -0.2, 0.55, -0.1, 0.2, 0.05, 0.15, -0.15, -0.15, 0.5],
            -0.3,
            -0.1,
        ),
        DM => (
            [0.4, 0.2, 0.2, -0.2, -0.6, 0.0, -0.3, 0.4, 0.55, 0.35, 0.55, 0.0, 0.2, -0.15],
            0.0,
            0.0,
        ),
        CM => (
            [0.45, 0.4, 0.3, 0.1, -0.25, -0.3, 0.1, 0.3, 0.1, 0.0, 0.2, -0.3, -0.1, 0.05],
            -0.3,
            0.2,
        ),
        AM => (
            [0.4, 0.7, 0.5, 0.45, 0.15, -0.5, 0.15, 0.2, -0.4, -0.5, -0.15, -0.6, -0.4, 0.1],
            -0.6,
            0.4,
        ),
        RM | LM => (
            [0.2, 0.1, 0.2, 0.3, -0.2, -0.5, 0.6, 0.1, -0.1, -0.2, 0.0, -0.5, -0.3, 0.4],
            -0.6,
            0.3,
        ),
        RW | LW => (
            [0.0, 0.1, 0.35, 0.7, 0.55, -0.25, 0.3, -0.3, -0.65, -0.8, -0.45, -0.3, -0.25, 0.6],
            -0.4,
            0.25,
        ),
        CF => (
            [0.1, 0.3, 0.4, 0.3, 0.6, 0.1, -0.3, -0.2, -0.7, -0.8, -0.5, 0.0, 0.1, 0.1],
            0.1,
            0.2,
        ),
        ST => (
            [-0.3, -0.2, 0.1, 0.2, 0.7, 0.3, -0.5, -0.4, -0.8, -0.8, -0.6, 0.25, 0.3, 0.15],
            0.3,
            -0.05,
        ),
    }
}

/// Spec 04's attributes for a generated player under an engine rules revision. The
/// attributes the engine reads come from the M2 adapter's draws, in the order they have
/// always been made, so every generated player keeps the skills he had: from revision 6
/// the offsets come from his detailed position (spec 04 §5.5), before it from his unit,
/// and the draws are the same either way. The rest are drawn afterwards on their own
/// stream from positional priors (`SIMULATED`) and flagged *simulated*. A seeded player
/// (a real one) has his attributes stored, and they are read as they are.
pub(crate) fn generate(rng: &WorldRng, player: &Player, rules: u8) -> Attributes {
    if let Some(seeded) = &player.seeded {
        return seeded.attributes.clone();
    }
    // Everything `adapt` reads of a generated player.
    let key = (
        rng.id(),
        (player.id.0, player.origin().0),
        (player.position as u8, player.ability, rules >= 6),
    );
    if let Some(known) = ADAPTED.with_borrow(|memo| memo.get(&key).cloned()) {
        return known;
    }
    let attributes = adapt(rng, player, rules);
    ADAPTED.with_borrow_mut(|memo| {
        // Calibration runs many worlds: start again before the memo grows large.
        if memo.len() >= 1 << 13 {
            memo.clear();
        }
        memo.insert(key, attributes.clone());
    });
    attributes
}

type AdaptedKey = ((u64, u64), (u64, u64), (u8, u8, bool));

thread_local! {
    /// Generated players' attributes, which never change: the staff ask for them for every
    /// player they weigh and every match draws up its two squads from them.
    static ADAPTED: std::cell::RefCell<std::collections::HashMap<AdaptedKey, Attributes>> =
        Default::default();
}

/// `generate` for a player who is not seeded.
fn adapt(rng: &WorldRng, player: &Player, rules: u8) -> Attributes {
    // M1 abilities spread wider than the engine's per-skill effects were sized for
    // (spec 01 §3 effect-size rule): compress the club-to-club gap so a top-four side
    // out-creates a top-six side, not by 3-to-1.
    let base = BASE_SPREAD * (crate::engine::latent(player.ability) - LEAGUE_MEAN_Z);
    let stream = rng.stream(SKILL_PROFILE, player.id.0, 0, 1);
    let mut ordinal = 0_u32;
    let mut noise = |sd: f64| {
        let n = crate::engine::standard_normal(stream.draw(ordinal), stream.draw(ordinal + 1));
        ordinal += 2;
        sd * n
    };
    let gk = player.position == Position::Goalkeeper;
    let primary = (rules >= 6).then(|| positions::profile(rng, player).primary);
    let (o, height, free_kick) = match primary {
        Some(pos) => position_offsets(pos),
        None => unit_offsets(player.position),
    };
    let spread = 0.55;
    let mut skill = |offset: f64| base + offset + noise(spread);
    let pass = skill(o[0]);
    let vision = skill(o[1]);
    let first_touch = skill(o[2]);
    let dribble = skill(o[3]);
    let finish = skill(o[4]);
    let header = skill(o[5]);
    let cross = skill(o[6]);
    let long_pass = skill(o[7]);
    let tackle = skill(o[8]);
    let mark = skill(o[9]);
    let intercept = skill(o[10]);
    let aerial = skill(o[11]);
    let strength = skill(o[12]);
    let pace = skill(o[13]);
    let stamina = skill(0.0);
    let decisions = skill(0.0);
    let composure = skill(0.0);
    let anticipation = skill(0.0);
    let aggression = skill(0.0);
    let work_rate = skill(0.0);
    // Long throw is a rare specialist skill, mostly independent of ability.
    let lt = noise(1.0);
    let long_throw = if lt > 1.4 { 1.0 + 0.8 * (lt - 1.4) } else { -0.6 + 0.4 * lt };
    let height_z = noise(1.0) + height;
    let (handling, reflexes, command) = (noise(0.4), noise(0.4), noise(0.5));
    let penalty = base + noise(0.6);
    // Drawn last, so every other skill keeps its draw from before revision 4.
    let dead_ball = base + noise(0.7) + free_kick;

    // The simulated attributes: a positional prior, correlated with the engine-read
    // attribute nearest it through that attribute's own draw (its residual).
    let sim = rng.stream(SKILL_PROFILE, player.id.0, 0, SIMULATED_KIND);
    let mut k = 0_u32;
    let mut draw = || {
        let n = crate::engine::standard_normal(sim.draw(k), sim.draw(k + 1));
        k += 2;
        n
    };
    let prior = SIMULATED[primary.unwrap_or(match player.position {
        Position::Goalkeeper => Pos::GK,
        Position::Defender => Pos::CB,
        Position::Midfielder => Pos::CM,
        Position::Forward => Pos::ST,
    }) as usize];
    let mut prior_draw = |offset: f64, residual: f64, rho: f64| {
        base + offset + rho * residual + (1.0 - rho * rho).sqrt() * spread * draw()
    };
    let long_shot = prior_draw(prior[0], finish - base - o[4], 0.6);
    let off_ball = prior_draw(prior[1], finish - base - o[4], 0.5);
    let bravery = prior_draw(prior[2], aggression - base, 0.5);
    let concentration = prior_draw(prior[3], composure - base, 0.4);
    let accel = prior_draw(o[13] + prior[4], pace - base - o[13], 0.8);
    let agility = prior_draw(prior[5], dribble - base - o[3], 0.5);
    let balance = prior_draw(prior[6], dribble - base - o[3], 0.4);
    let repeat_sprint = prior_draw(prior[7], stamina - base, 0.6);
    let keeping = if gk {
        let mut keeper = |residual: f64, rho: f64| {
            base + rho * residual + (1.0 - rho * rho).sqrt() * 0.45 * draw()
        };
        let dive_reach = keeper(reflexes, 0.6);
        let gk_pos = keeper(handling, 0.4);
        let kicking = keeper(long_pass - base - o[7], 0.5);
        let throwing = keeper(pass - base - o[0], 0.4);
        let sweeping = keeper(command, 0.4);
        let comms = keeper(command, 0.4);
        // The engine-read keeping attributes are exactly the adapter's.
        Some([
            dive_reach,
            base + 0.0 + handling,
            base + 0.0 + reflexes,
            gk_pos,
            kicking,
            throwing,
            base + 0.0 + command,
            sweeping,
            comms,
        ])
    } else {
        None
    };
    let height_m = (HEIGHT_MEAN_CM + HEIGHT_SD_CM * height_z) / 100.0;
    let weight_kg = 23.4 * height_m * height_m + 2.5 * (strength - base - o[12]) / spread
        + 2.5 * draw();
    let u = sim.unit(WEAK_FOOT_ORDINAL);
    let weak_foot = match u {
        u if u < 0.01 => 1,
        u if u < 0.15 => 2,
        u if u < 0.75 => 3,
        u if u < 0.96 => 4,
        _ => 5,
    };
    let foot = if positions::left_footed(rng, player, rules) { Foot::Left } else { Foot::Right };
    let mut sources = [Source::Generated; 44];
    for i in [
        tech_at(tech::LONG_SHOT),
        mental_at(mental::OFF_BALL),
        mental_at(mental::BRAVERY),
        mental_at(mental::CONCENTRATION),
        phys_at(phys::ACCEL),
        phys_at(phys::AGILITY),
        phys_at(phys::BALANCE),
        phys_at(phys::REPEAT_SPRINT),
        gk_at(gk::DIVE_REACH),
        gk_at(gk::GK_POS),
        gk_at(gk::KICKING),
        gk_at(gk::THROWING),
        gk_at(gk::SWEEPING),
        gk_at(gk::COMMS),
        WEIGHT_SOURCE,
        WEAK_FOOT_SOURCE,
    ] {
        sources[i] = Source::Simulated;
    }
    Attributes {
        tech: [
            pass,
            long_pass,
            cross,
            dead_ball,
            first_touch,
            dribble,
            finish,
            long_shot,
            header,
            tackle,
            penalty,
            long_throw,
        ],
        mental: [
            vision,
            decisions,
            composure,
            intercept,
            off_ball,
            mark,
            aggression,
            bravery,
            work_rate,
            concentration,
            anticipation,
        ],
        phys: [accel, pace, agility, balance, strength, aerial, stamina, repeat_sprint],
        gk: keeping,
        height_z,
        weight_kg,
        foot,
        weak_foot,
        sources: Sources(sources),
    }
}

/// The stream kind of the simulated attributes (subsystem `SKILL_PROFILE`; kind 1 is the
/// adapter's draws, kind 2 footedness).
const SIMULATED_KIND: u16 = 3;
/// The weak foot's uniform, past every normal the simulated stream draws.
const WEAK_FOOT_ORDINAL: u32 = 64;

/// Positional priors of the attributes the engine doesn't read yet, by detailed position
/// (`Pos` order): long shots, off the ball, bravery, concentration, acceleration (over
/// top speed's offset), agility, balance, repeat sprints. Nothing reads them, so they
/// aren't centred like `CENTRE`; spec 04 §5.1 and design §B say where they come from
/// once a source exists.
const SIMULATED: [[f64; 8]; 15] = [
    [-2.5, -2.5, 0.3, 0.3, -0.2, -0.5, -0.5, -1.0],    // GK
    [-0.4, -0.3, 0.1, 0.1, 0.0, 0.0, 0.0, 0.3],        // RB
    [-0.8, -0.9, 0.5, 0.3, -0.15, -0.6, -0.1, -0.3],   // CB
    [-0.4, -0.3, 0.1, 0.1, 0.0, 0.0, 0.0, 0.3],        // LB
    [-0.3, 0.1, 0.0, 0.0, 0.05, 0.2, 0.1, 0.45],       // RWB
    [-0.3, 0.1, 0.0, 0.0, 0.05, 0.2, 0.1, 0.45],       // LWB
    [0.0, -0.4, 0.3, 0.2, -0.1, -0.1, 0.1, 0.1],       // DM
    [0.2, 0.0, 0.0, 0.1, 0.0, 0.1, 0.1, 0.2],          // CM
    [0.1, 0.3, -0.2, 0.0, 0.05, 0.3, 0.2, 0.3],        // RM
    [0.1, 0.3, -0.2, 0.0, 0.05, 0.3, 0.2, 0.3],        // LM
    [0.45, 0.5, -0.3, 0.0, 0.05, 0.45, 0.3, 0.0],      // AM
    [0.3, 0.6, -0.3, -0.2, 0.1, 0.55, 0.35, 0.1],      // RW
    [0.3, 0.6, -0.3, -0.2, 0.1, 0.55, 0.35, 0.1],      // LW
    [0.35, 0.6, 0.0, 0.0, 0.0, 0.3, 0.3, -0.1],        // CF
    [0.2, 0.7, 0.3, 0.0, 0.0, 0.0, 0.2, -0.1],         // ST
];

/// The positional prior of an attribute EA doesn't rate, for seeding real players
/// (`ea::Reference`): `SIMULATED`'s offset where it has one, else 0.
pub(crate) fn simulated_prior(pos: Pos, index: usize) -> f64 {
    let column = match index {
        i if i == tech_at(tech::LONG_SHOT) => 0,
        i if i == mental_at(mental::OFF_BALL) => 1,
        i if i == mental_at(mental::BRAVERY) => 2,
        i if i == mental_at(mental::CONCENTRATION) => 3,
        i if i == phys_at(phys::AGILITY) => 5,
        i if i == phys_at(phys::BALANCE) => 6,
        i if i == phys_at(phys::REPEAT_SPRINT) => 7,
        _ => return 0.0,
    };
    SIMULATED[pos as usize][column]
}

/// A generated player's attribute means at a detailed position with ability at the
/// league mean (`generate` with `base = 0`, before its draws): the baseline the engine is
/// calibrated on. Real players are seeded as this baseline plus their own shape and level
/// (`ea::Reference::seed_at_level`), so the engine's positional calibration holds.
pub(crate) fn generated_means(pos: Pos) -> [f64; 40] {
    let (o, _, free_kick) = position_offsets(pos);
    let p = SIMULATED[pos as usize];
    let mut out = [0.0; 40];
    let tech = [o[0], o[7], o[6], free_kick, o[2], o[3], o[4], p[0], o[5], o[8], 0.0, -0.6];
    let mental = [o[1], 0.0, 0.0, o[10], p[1], o[9], 0.0, p[2], 0.0, p[3], 0.0];
    let phys = [o[13] + p[4], o[13], p[5], p[6], o[12], o[11], 0.0, p[7]];
    out[..12].copy_from_slice(&tech);
    out[12..23].copy_from_slice(&mental);
    out[23..31].copy_from_slice(&phys);
    out
}

/// The height prior of a position, as a z (the adapter's offsets: centre-backs and
/// keepers tall, wide men short).
pub(crate) fn height_prior(pos: Pos) -> f64 {
    raw_position_offsets(pos).1
}

/// What a slot asks for beyond the average outfielder: each skill's weight is how far
/// the position's offset sits above the mean of all outfield positions', normalised to
/// sum to 1 (`raw_position_offsets`, in its skill order).
fn slot_weights(pos: Pos) -> [f64; 14] {
    let outfield: Vec<[f64; 14]> = crate::positions::ALL.iter()
        .filter(|&&p| p != Pos::GK)
        .map(|&p| raw_position_offsets(p).0)
        .collect();
    let own = raw_position_offsets(pos).0;
    let mut weights = [0.0; 14];
    for i in 0..14 {
        let mean = outfield.iter().map(|o| o[i]).sum::<f64>() / outfield.len() as f64;
        weights[i] = (own[i] - mean).max(0.0);
    }
    let total: f64 = weights.iter().sum();
    weights.map(|w| w / total.max(1e-9))
}

/// How the player's skills suit `slot` against how they suit his natural position
/// `primary`, in skill z: the slot's weighted skills less the slot's template, minus
/// the same at his own position. A player at his natural position reads 0; a striker
/// at centre-back reads well below it, unless he tackles and marks like a defender.
pub(crate) fn slot_fit(skills: &Skills, slot: Pos, primary: Pos) -> f64 {
    if slot == primary || slot == Pos::GK || primary == Pos::GK {
        return 0.0;
    }
    let s = [
        skills.pass, skills.vision, skills.first_touch, skills.dribble, skills.finish,
        skills.header, skills.cross, skills.long_pass, skills.tackle, skills.mark,
        skills.intercept, skills.aerial, skills.strength, skills.pace,
    ];
    let read = |pos: Pos| {
        let (weights, offsets) = (slot_weights(pos), raw_position_offsets(pos).0);
        (0..14).map(|i| weights[i] * (s[i] - offsets[i])).sum::<f64>()
    };
    read(slot) - read(primary)
}

impl Skills {
    /// The player's skills under an engine rules revision: spec 04's attributes for a
    /// generated player (`generate`), read by the engine.
    pub(crate) fn derive_under(rng: &WorldRng, player: &Player, rules: u8) -> Self {
        Self::from_attributes(&generate(rng, player, rules))
    }

    /// What the engine reads of spec 04's catalogue. Each engine skill reads one
    /// attribute, so generated players play exactly as they did under the M2 adapter:
    /// `pace` reads top speed (P1), `aerial` jumping (P5, with the engine adding reach
    /// from height), `intercept` anticipation (M3), `mark` positioning (M5),
    /// `anticipation` reactions (M10: loose balls, arrivals at set plays and rebounds)
    /// and `gk_command` claiming (G6). Spec 04's implementation note lists the
    /// attributes each skill will blend when a rules revision reads them apart.
    pub fn from_attributes(a: &Attributes) -> Self {
        let keeper = |k: usize| a.gk.map_or(-3.0, |g| g[k]);
        Self {
            pass: a.tech[tech::PASS_SHORT],
            vision: a.mental[mental::VISION],
            first_touch: a.tech[tech::FIRST_TOUCH],
            dribble: a.tech[tech::CARRY],
            finish: a.tech[tech::FINISH],
            header: a.tech[tech::HEADING],
            cross: a.tech[tech::CROSS],
            long_pass: a.tech[tech::PASS_LONG],
            long_throw: a.tech[tech::LONG_THROW],
            tackle: a.tech[tech::TACKLE],
            mark: a.mental[mental::DEF_POS],
            intercept: a.mental[mental::ANTICIPATION],
            aerial: a.phys[phys::JUMP],
            strength: a.phys[phys::STRENGTH],
            pace: a.phys[phys::TOP_SPEED],
            stamina: a.phys[phys::STAMINA],
            decisions: a.mental[mental::DECISIONS],
            composure: a.mental[mental::COMPOSURE],
            anticipation: a.mental[mental::REACTIONS],
            aggression: a.mental[mental::AGGRESSION],
            work_rate: a.mental[mental::WORK_RATE],
            gk_handling: keeper(gk::HANDLING),
            gk_reflex: keeper(gk::REFLEXES),
            gk_command: keeper(gk::CLAIMING),
            penalty: a.tech[tech::PENALTY],
            free_kick: a.tech[tech::DEAD_BALL],
            height: a.height_z,
        }
    }

    /// Confidence's bounded execution shift (spec 04 §5.13, `morale::exec_shift`, in
    /// skill z) on composure, decisions, finishing, first touch and penalties.
    pub(crate) fn shift_execution(&mut self, z: f64) {
        for skill in [
            &mut self.composure,
            &mut self.decisions,
            &mut self.finish,
            &mut self.first_touch,
            &mut self.penalty,
        ] {
            *skill += z;
        }
    }

    /// How well a defender suits full-back over centre-back: pace, less the aerial game
    /// a centre-back needs (centre-backs are the tall, aerial defenders).
    pub(crate) fn full_back_fit(&self) -> f64 {
        self.pace - 0.5 * (self.aerial + 0.5 * self.height)
    }

    /// The league reference player (`z = 0` everywhere, spec 01 §5.0).
    pub fn reference(gk: bool) -> Self {
        let mut s = Self::default();
        if !gk {
            s.gk_handling = -3.0;
            s.gk_reflex = -3.0;
            s.gk_command = -3.0;
        }
        s
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::Formation;

    /// The M2 adapter as it stood before spec 04's attributes (c0080f6), kept to prove
    /// that the attributes leave every generated player's skills bit-identical.
    fn legacy(rng: &WorldRng, player: &Player, rules: u8) -> Skills {
        let base = BASE_SPREAD * (crate::engine::latent(player.ability) - LEAGUE_MEAN_Z);
        let stream = rng.stream(SKILL_PROFILE, player.id.0, 0, 1);
        let mut ordinal = 0_u32;
        let mut noise = |sd: f64| {
            let n =
                crate::engine::standard_normal(stream.draw(ordinal), stream.draw(ordinal + 1));
            ordinal += 2;
            sd * n
        };
        let gk = player.position == Position::Goalkeeper;
        let (o, height, free_kick) = if rules >= 6 {
            position_offsets(positions::profile(rng, player).primary)
        } else {
            unit_offsets(player.position)
        };
        let spread = 0.55;
        let mut skill = |offset: f64| base + offset + noise(spread);
        let mut s = Skills {
            pass: skill(o[0]),
            vision: skill(o[1]),
            first_touch: skill(o[2]),
            dribble: skill(o[3]),
            finish: skill(o[4]),
            header: skill(o[5]),
            cross: skill(o[6]),
            long_pass: skill(o[7]),
            tackle: skill(o[8]),
            mark: skill(o[9]),
            intercept: skill(o[10]),
            aerial: skill(o[11]),
            strength: skill(o[12]),
            pace: skill(o[13]),
            stamina: skill(0.0),
            decisions: skill(0.0),
            composure: skill(0.0),
            anticipation: skill(0.0),
            aggression: skill(0.0),
            work_rate: skill(0.0),
            ..Skills::default()
        };
        let lt = noise(1.0);
        s.long_throw = if lt > 1.4 { 1.0 + 0.8 * (lt - 1.4) } else { -0.6 + 0.4 * lt };
        s.height = noise(1.0) + height;
        let keeper = |offset: f64, extra: f64| {
            if gk { base + offset + extra } else { -3.0 }
        };
        s.gk_handling = keeper(0.0, noise(0.4));
        s.gk_reflex = keeper(0.0, noise(0.4));
        s.gk_command = keeper(0.0, noise(0.5));
        s.penalty = base + noise(0.6);
        s.free_kick = base + noise(0.7) + free_kick;
        s
    }

    fn bits(s: &Skills) -> [u64; 27] {
        [
            s.pass, s.vision, s.first_touch, s.dribble, s.finish, s.header, s.cross,
            s.long_pass, s.long_throw, s.tackle, s.mark, s.intercept, s.aerial, s.strength,
            s.pace, s.stamina, s.decisions, s.composure, s.anticipation, s.aggression,
            s.work_rate, s.gk_handling, s.gk_reflex, s.gk_command, s.penalty, s.free_kick,
            s.height,
        ]
        .map(f64::to_bits)
    }

    /// Every generated player's skills, read through spec 04's attributes, are the M2
    /// adapter's to the bit, under the unit offsets and the positions, and his foot is
    /// the one the engine was given.
    #[test]
    fn attributes_leave_every_generated_player_bit_identical() {
        for seed in [1, 7] {
            let squads = super::super::Squads::premier_league(seed).expect("pack");
            for player in squads.players.values() {
                for rules in [5, crate::v2::RULES] {
                    let a = generate(&squads.rng, player, rules);
                    let skills = Skills::from_attributes(&a);
                    assert_eq!(bits(&skills), bits(&legacy(&squads.rng, player, rules)));
                    let left = positions::left_footed(&squads.rng, player, rules);
                    assert_eq!(a.foot == Foot::Left, left);
                    assert_eq!(a.is_keeper(), player.position == Position::Goalkeeper);
                }
            }
        }
    }

    /// The simulated attributes are flagged, keepers alone keep goal, and the priors
    /// lean the way spec 04's positions say: wingers turn quicker than centre-backs and
    /// strikers get in behind more than holders.
    #[test]
    fn simulated_attributes_follow_their_positional_priors() {
        let squads = super::super::Squads::premier_league(1).expect("pack");
        let mut by_pos: std::collections::BTreeMap<Pos, Vec<Attributes>> = Default::default();
        for player in squads.players.values() {
            let a = generate(&squads.rng, player, crate::v2::RULES);
            assert!(a.is_simulated(phys_at(phys::ACCEL)));
            assert!(!a.is_simulated(phys_at(phys::TOP_SPEED)));
            assert!(a.get(gk_at(gk::HANDLING)).is_some() == a.is_keeper());
            assert!((1..=5).contains(&a.weak_foot));
            assert!((55.0..110.0).contains(&a.weight_kg), "{}", a.weight_kg);
            let primary = positions::profile(&squads.rng, player).primary;
            by_pos.entry(primary).or_default().push(a);
        }
        let mean = |pos: &[Pos], f: &dyn Fn(&Attributes) -> f64| {
            let v: Vec<f64> =
                pos.iter().flat_map(|p| by_pos.get(p).into_iter().flatten()).map(f).collect();
            v.iter().sum::<f64>() / v.len() as f64
        };
        let agility = |a: &Attributes| a.phys[phys::AGILITY];
        let off_ball = |a: &Attributes| a.mental[mental::OFF_BALL];
        assert!(mean(&[Pos::LW, Pos::RW], &agility) > mean(&[Pos::CB], &agility) + 0.6);
        assert!(mean(&[Pos::ST], &off_ball) > mean(&[Pos::DM], &off_ball) + 0.6);
    }

    /// The three house XIs average the unit offsets' totals, skill by skill (`CENTRE`).
    #[test]
    fn positions_keep_the_average_xi_of_the_unit_offsets() {
        let shapes = [Formation::F433, Formation::F4231, Formation::F442];
        let mut gain = [0.0_f64; 16];
        for formation in shapes {
            for pos in formation.positions() {
                let (o, height, free_kick) = position_offsets(pos);
                let (u, unit_height, unit_free_kick) = match pos.unit() {
                    Position::Goalkeeper => unit_offsets(Position::Goalkeeper),
                    _ => unit_offsets(match formation.units() {
                        // The house units count wingers in a 4-2-3-1 as midfielders.
                        [_, 5, 1] if matches!(pos, Pos::LW | Pos::RW) => Position::Midfielder,
                        _ => pos.unit(),
                    }),
                };
                for k in 0..14 {
                    gain[k] += (o[k] - u[k]) / 3.0;
                }
                gain[14] += (height - unit_height) / 3.0;
                gain[15] += (free_kick - unit_free_kick) / 3.0;
            }
        }
        for (k, g) in gain.iter().enumerate() {
            assert!(g.abs() < 0.01, "skill {k}: the average XI gains {g:.3}");
        }
    }
}
