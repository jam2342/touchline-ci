//! Injuries, M1 basic form (spec 04 §5.10-§5.11, pulled forward from M4).
//!
//! Rates and durations are the spec 04 table, anchored to the UEFA Elite Club Injury Study
//! (23.8 match and 3.4 training injuries per 1,000 hours). Each injury type has a contact
//! share; only the non-contact share responds to load. M1 has two load signals:
//!
//! * in-match fatigue, `1 + 0.9·F²` (spec 04 `L_fat`), and
//! * condition at kick-off, standing in for the acute-load spike until M4's load model.
//!   Calibrated so a third match in eight days carries about 1.3× the non-contact risk of
//!   a one-match week: Bengtsson et al. 2013 found muscle injuries 1.32× as frequent with
//!   four days' rest or fewer as with six or more.
//!
//! Training injuries follow a constant hazard per player (no training loads yet). They
//! are a pure function of the seed and the saved match injuries, as condition is a pure
//! function of saved appearances, so they need no saved state.

use serde::{Deserialize, Serialize};

use crate::{
    PersonId, SimInstant,
    engine::{standard_normal, unit},
    rng::WorldRng,
};

const DAY: i64 = 86_400;
/// Training injuries are reported at the 06:00 UTC daily update (spec 04 §5.8), which is
/// before every Premier League team-sheet deadline, so a sheet is never invalidated
/// between the deadline and kick-off.
const DAILY_UPDATE: i64 = 6 * 3_600;
/// Training exposure per player-day: spec 04 puts a 25-player squad at about 5,500
/// training hours a season (220 hours each over about 44 weeks).
const TRAINING_HOURS_PER_DAY: f64 = 0.71;
/// Non-contact load response to condition below a one-match-week starter's (spec 04
/// worked numbers give 84-86). *Prior* fitted to Bengtsson et al. 2013 (see above).
const CONDITION_REFERENCE: f64 = 85.0;
const CONDITION_LOAD: f64 = 0.065;
/// Share of match injuries that stop the player at once (spec 02 §5.10 `remove_now`).
/// The others play on and miss the following days.
const REMOVED_NOW: f64 = 0.75;
/// Burden scaling from spec 04 §5.11: the table gives 463 days per 1,000 match hours
/// against ECIS 505, closed by scaling every median except ACL and concussion.
const BURDEN_SCALE: f64 = 1.09;

pub(crate) const MED: u16 = 0x0403;
const MED_TYPE: u16 = 3;
const MED_DUR_MIX: u16 = 6;
const MED_DUR_LN: u16 = 7;
const MED_DUR_GAMMA: u16 = 8;
const MED_KNOCK: u16 = 10;
const MED_SIDE: u16 = 11;
const MED_SETBACK: u16 = 12;
const MED_CLEAR: u16 = 13;
const MED_DIAGNOSIS: u16 = 14;
const MED_REVIEW: u16 = 15;
const TRAIN: u16 = 0x0402;
const TRAIN_HAZARD: u16 = 2;
/// Event keys for training injuries, above every fixture id.
const TRAINING_EVENT: u64 = 1 << 40;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum InjuryKind {
    Hamstring,
    Groin,
    Thigh,
    Calf,
    Ankle,
    Knee,
    Acl,
    Meniscus,
    Contusion,
    Fracture,
    Tendon,
    Concussion,
    Back,
    Knock,
}

impl InjuryKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Hamstring => "hamstring strain",
            Self::Groin => "groin strain",
            Self::Thigh => "thigh strain",
            Self::Calf => "calf strain",
            Self::Ankle => "ankle sprain",
            Self::Knee => "knee ligament",
            Self::Acl => "ACL rupture",
            Self::Meniscus => "meniscus tear",
            Self::Contusion => "dead leg",
            Self::Fracture => "fracture",
            Self::Tendon => "tendon injury",
            Self::Concussion => "concussion",
            Self::Back => "back injury",
            Self::Knock => "knock",
        }
    }
}

/// A player's own injury risk at a moment (spec 04 §5.10-§5.12): `S_i` (hidden
/// susceptibility), the non-contact part of `L_age·L_wear`, each type's recurrence
/// multiplier from his past injuries (`region_mult`, on the side that was hurt), and how
/// much longer an injury would keep him out (age, and recurrences of a type he came back
/// from in the last year on that side). Neutral for training models 1 and 2, which
/// leaves their draws bit-identical.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Profile {
    pub susceptibility: f64,
    pub chronic: f64,
    /// Each type's multiplier over both sides: the mean of its region's two.
    pub kinds: [f64; KINDS],
    /// Each region's recurrence multiplier on the left and the right.
    pub sides: [[f64; 2]; REGIONS],
    pub duration: f64,
    /// How much longer an injury of each type on each side would keep him out because
    /// it would be a recurrence: 1.25 (plus half the rush of his return) after a return
    /// in the last year, else 1.
    pub recurrence: [[f64; KINDS]; 2],
    /// The scale on every median but the ACL's and concussion's (`BURDEN_SCALE`).
    pub burden: f64,
    /// When it was taken (seconds): the side of an injury drawn from it is keyed by this.
    pub at: i64,
}

pub(crate) const KINDS: usize = 14;
const REGIONS: usize = 9;

impl Profile {
    pub const NEUTRAL: Self = Self {
        susceptibility: 1.0,
        chronic: 1.0,
        kinds: [1.0; KINDS],
        sides: [[1.0; 2]; REGIONS],
        duration: 1.0,
        recurrence: [[1.0; KINDS]; 2],
        burden: BURDEN_SCALE,
        at: 0,
    };
}

/// How long a past injury counts towards recurrence: the early term is gone well before
/// (`exp(−365/30)`), and `n_prior` decays to nothing over the year.
const MEMORY_DAYS: f64 = 365.0;

/// The fitted scale on spec 04 §5.12's `A` priors. The spec's check applies `A` to a
/// player's hamstring rate over both legs (0.07 in 60 days); with sides the hurt leg
/// carries half of that, so `A` must be about three times larger to give ECIS's 18%
/// recurrences, 69% of them within two months. *Fitted with `calibrate`:* 2.5 gives
/// 16% and 65%, 2.75 gives 19% and 70%, and 3.0 takes the hamstring share past 0.26.
const RECURRENCE_FIT: f64 = 2.75;

/// Model 4's scale: clearance error starts the early term sooner for a rushed return and
/// raises it by `1.5·rush`, so the same 18% / 69% need a smaller `A`. *Fitted with
/// `calibrate`:* ×2.75 gave 19.6% and 73% early over 20 seasons, ×2.3 18.5% and 67%.
const RECURRENCE_FIT_RECOVERY: f64 = 2.3;

/// The scale on `A` for a career's training model.
pub(crate) fn recurrence_fit(model: u8) -> f64 {
    if model >= 4 {
        RECURRENCE_FIT_RECOVERY
    } else {
        RECURRENCE_FIT
    }
}

/// The hour of a training session's risk profile on its day (spec 04 §5.6's morning
/// session); a training injury's side is keyed by it.
pub(crate) const SESSION_SECOND: i64 = 10 * 3_600;

/// Body regions for recurrence (spec 04 §5.11's twelve, as far as the types reach).
/// `None` for the contact injuries (dead legs, fractures, knocks), which do not recur
/// from tissue weakness.
fn region(kind: InjuryKind) -> Option<u8> {
    use InjuryKind::*;
    Some(match kind {
        Hamstring => 0,
        Groin => 1,
        Thigh => 2,
        Calf => 3,
        Ankle => 4,
        Knee | Acl | Meniscus => 5,
        Tendon => 6,
        Concussion => 7,
        Back => 8,
        Contusion | Fracture | Knock => return None,
    })
}

/// Spec 04 §5.12's early recurrence weight `A` for an injury type: hamstring 1.6, calf
/// and adductor 1.4, knee ligament 0.9, ankle 0.8, ACL 3.0, others 0.5.
fn recurrence_weight(kind: InjuryKind) -> f64 {
    use InjuryKind::*;
    match kind {
        Hamstring => 1.6,
        Calf | Groin => 1.4,
        Knee => 0.9,
        Ankle => 0.8,
        Acl => 3.0,
        _ => 0.5,
    }
}

/// The mean non-contact `L_age·L_wear` over the league's exposure, divided out so the
/// base rates stay the ECIS rates (spec 04 §5.10's fitting rule; `calibrate` measures it).
const K_INDIVIDUAL: f64 = 1.034;

/// Model 3's scale on the medians: M1's ×1.09 closed the table's burden gap, but age
/// and recurrences now lengthen spells, and with it 20 seasons lost about 600 days a
/// team-season against the ECIS-derived 560. *Fitted with `calibrate`.*
const BURDEN_FIT: f64 = 1.0;

/// Model 4's scale on the medians. ECIS's durations already include setbacks, so with
/// `recover` adding them the drawn spells are shortened to keep the burden: 0.93 brings
/// 594 days lost a team-season back to model 3's 557. *Fitted with `calibrate`.*
pub(crate) const BURDEN_FIT_RECOVERY: f64 = 0.93;

/// Each region's recurrence multiplier on each side at `at` (seconds), and each type's
/// recurrence duration factor on each side, from spells whose sides are known (spec 04
/// §5.12): `(1 + Σ A·(1 + 1.5·rush)·exp(−t/30 d))·(1 + 0.15·n)`, `t` counting from his
/// return to play and `n` earlier injuries there less one a year.
fn regions(past: &[(Spell, usize)], at: i64, fit: f64) -> ([[f64; 2]; REGIONS], [[f64; KINDS]; 2]) {
    let mut early = [[0.0; 2]; REGIONS];
    let mut prior = [[0.0; 2]; REGIONS];
    let mut recurrence = [[1.0_f64; KINDS]; 2];
    for &(spell, side) in past {
        let days = (at - spell.until.seconds()) as f64 / DAY as f64;
        if days < 0.0 || days >= MEMORY_DAYS {
            continue;
        }
        if let Some(r) = region(spell.kind) {
            let rush = spell.rush();
            early[usize::from(r)][side] += fit * recurrence_weight(spell.kind)
                * (1.0 + 1.5 * rush) * libm::exp(-days / 30.0);
            prior[usize::from(r)][side] += 1.0 - days / MEMORY_DAYS;
            let factor = &mut recurrence[side][spell.kind as usize];
            *factor = f64::max(*factor, 1.25 + 0.5 * rush);
        }
    }
    let sides = std::array::from_fn(|r| std::array::from_fn(|s| (1.0 + early[r][s]) * (1.0 + 0.15 * prior[r][s])));
    (sides, recurrence)
}

/// The side (0 left, 1 right) of an injury of `kind` drawn from a profile taken at `at`:
/// in proportion to each side's multiplier, so a re-injury favours the leg that was hurt.
fn side_of(rng: &WorldRng, person: PersonId, at: i64, kind: InjuryKind, weights: [f64; 2]) -> usize {
    let u = unit(rng.draw(MED, person.0, at as u64, MED_SIDE, kind as u32));
    usize::from(u * (weights[0] + weights[1]) >= weights[0])
}

/// Every spell with its side, in order (spec 04 §5.11's `Side`). Saved match injuries do
/// not keep one: it is drawn again from the spells before each, keyed by the moment its
/// profile was taken, exactly as when it happened. Contact injuries have no region and
/// get side 0.
pub(crate) fn sides(rng: &WorldRng, person: PersonId, spells: &[Spell], fit: f64) -> Vec<(Spell, usize)> {
    let mut sorted = spells.to_vec();
    sorted.sort_by_key(|spell| (spell.from, spell.until));
    let mut out: Vec<(Spell, usize)> = Vec::with_capacity(sorted.len());
    for spell in sorted {
        let side = match region(spell.kind) {
            Some(r) => {
                let (weights, _) = regions(&out, spell.key.seconds(), fit);
                side_of(rng, person, spell.key.seconds(), spell.kind, weights[usize::from(r)])
            }
            None => 0,
        };
        out.push((spell, side));
    }
    out
}

/// A player's profile at `at` from his susceptibility, age, season burden `wear` and
/// every injury spell he has had (spec 04 §5.10, §5.12).
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub(crate) fn profile(
    rng: &WorldRng,
    person: PersonId,
    susceptibility: f64,
    age: f64,
    wear: f64,
    spells: &[Spell],
    at: SimInstant,
    fit: f64,
) -> Profile {
    let past: Vec<Spell> = spells.iter().filter(|spell| spell.until <= at).copied().collect();
    profile_from_sides(&sides(rng, person, &past, fit), susceptibility, age, wear, at, fit)
}

/// `profile` given the sides of the spells that have ended by `at` (`sides`).
pub(crate) fn profile_from_sides(
    past: &[(Spell, usize)],
    susceptibility: f64,
    age: f64,
    wear: f64,
    at: SimInstant,
    fit: f64,
) -> Profile {
    let (sides, recurrence) = regions(past, at.seconds(), fit);
    let kinds = std::array::from_fn(|k| match region(MODELS[k].kind) {
        Some(r) => 0.5 * (sides[usize::from(r)][0] + sides[usize::from(r)][1]),
        None => 1.0,
    });
    Profile {
        susceptibility,
        chronic: libm::exp(0.02 * (age - 26.0).max(0.0)) * (1.0 + 0.20 * wear) / K_INDIVIDUAL,
        kinds,
        sides,
        duration: 1.0 + 0.012 * (age - 30.0).max(0.0),
        recurrence,
        burden: BURDEN_FIT,
        at: at.seconds(),
    }
}

enum Duration {
    /// Log-normal with this median (days) and log-scale SD.
    LogNormal(f64, f64),
    /// A mixture of log-normals: (weight, median, SD).
    Mixture(&'static [(f64, f64, f64)]),
    /// 6 + Gamma(2, 2.5) days with a hard floor of 6 (FA graduated return).
    Concussion,
}

struct Model {
    kind: InjuryKind,
    /// Injuries per 1,000 hours in matches and in training.
    match_rate: f64,
    training_rate: f64,
    contact: f64,
    duration: Duration,
    /// Whether the median is scaled by `BURDEN_SCALE`.
    scaled: bool,
    /// Minimum days out.
    floor: f64,
}

const fn model(
    kind: InjuryKind,
    match_rate: f64,
    training_rate: f64,
    contact: f64,
    duration: Duration,
) -> Model {
    Model {
        kind,
        match_rate,
        training_rate,
        contact,
        duration,
        scaled: true,
        floor: 1.0,
    }
}

/// Spec 04 §5.11. Totals: 23.8 match and 3.4 training injuries per 1,000 hours.
const MODELS: [Model; 14] = [
    model(
        InjuryKind::Hamstring,
        5.50,
        0.75,
        0.03,
        Duration::Mixture(&[(0.55, 9.0, 0.55), (0.35, 21.0, 0.45), (0.10, 48.0, 0.45)]),
    ),
    model(InjuryKind::Groin, 2.30, 0.35, 0.05, Duration::LogNormal(12.0, 0.80)),
    model(InjuryKind::Thigh, 1.20, 0.15, 0.10, Duration::LogNormal(9.0, 0.75)),
    model(InjuryKind::Calf, 1.60, 0.30, 0.03, Duration::LogNormal(10.0, 0.75)),
    model(InjuryKind::Ankle, 3.00, 0.30, 0.45, Duration::LogNormal(11.0, 0.85)),
    model(InjuryKind::Knee, 1.00, 0.10, 0.60, Duration::LogNormal(24.0, 0.60)),
    Model {
        scaled: false,
        floor: 150.0,
        ..model(InjuryKind::Acl, 0.34, 0.017, 0.25, Duration::LogNormal(205.0, 0.45))
    },
    model(InjuryKind::Meniscus, 0.60, 0.08, 0.40, Duration::LogNormal(40.0, 0.70)),
    model(InjuryKind::Contusion, 3.80, 0.25, 1.00, Duration::LogNormal(4.0, 0.80)),
    model(InjuryKind::Fracture, 0.40, 0.02, 0.95, Duration::LogNormal(55.0, 0.50)),
    model(
        InjuryKind::Tendon,
        0.50,
        0.20,
        0.05,
        Duration::Mixture(&[(0.94, 20.0, 0.90), (0.06, 240.0, 0.30)]),
    ),
    Model {
        scaled: false,
        floor: 6.0,
        ..model(InjuryKind::Concussion, 0.40, 0.01, 0.90, Duration::Concussion)
    },
    model(InjuryKind::Back, 1.46, 0.463, 0.30, Duration::LogNormal(10.0, 0.90)),
    model(InjuryKind::Knock, 1.70, 0.41, 0.60, Duration::LogNormal(3.0, 0.60)),
];

/// An injury suffered in a match, saved with the match.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Injury {
    pub person: PersonId,
    /// Match second of the injury.
    pub second: u32,
    pub kind: InjuryKind,
    /// Days out, counted from the moment of injury.
    pub days: u16,
    /// Whether the player could not continue. A forced change follows when the laws
    /// allow one; otherwise he plays on, hampered.
    pub removed: bool,
}

/// A period out injured.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Spell {
    pub from: SimInstant,
    pub until: SimInstant,
    pub kind: InjuryKind,
    pub in_match: bool,
    /// When the risk profile it was drawn from was taken: the kick-off for a match
    /// injury, the session for a training one. Keys its side (`sides`).
    pub key: SimInstant,
    /// When he is truly healed. `until` is when the staff clear him to play (training
    /// model 4, `recover`), which can be earlier (a hidden rush) or later.
    pub healed: SimInstant,
    /// The days out as drawn, before setbacks and the clearance: what the diagnosis sees.
    pub planned: u16,
}

impl Spell {
    pub fn covers(&self, at: SimInstant) -> bool {
        self.from <= at && at < self.until
    }

    /// Spec 04 §5.12's `rush_frac`: the share of the time out still owed when he was
    /// cleared.
    pub fn rush(&self) -> f64 {
        let length = (self.healed.seconds() - self.from.seconds()).max(1) as f64;
        ((self.healed.seconds() - self.until.seconds()) as f64 / length).max(0.0)
    }

    pub(crate) fn from_match(kickoff: SimInstant, injury: &Injury) -> Self {
        let from = SimInstant::from_seconds(kickoff.seconds() + i64::from(injury.second));
        let until = SimInstant::from_seconds(from.seconds() + i64::from(injury.days) * DAY);
        Self {
            from,
            until,
            kind: injury.kind,
            in_match: true,
            key: kickoff,
            healed: until,
            planned: injury.days,
        }
    }
}

/// Non-contact load multiplier for a player in a match: condition at kick-off (truth) and
/// in-match fatigue `F` on a 0-1 scale.
#[cfg(test)]
pub(crate) fn match_load(condition: f64, fatigue: f64) -> f64 {
    in_match_load(kickoff_load(condition, None), fatigue)
}

/// The non-contact load in a match: the kick-off load times `L_fat = 1 + 0.9·F²`.
pub(crate) fn in_match_load(kickoff: f64, fatigue: f64) -> f64 {
    let fatigue = fatigue.clamp(0.0, 1.0);
    kickoff * (1.0 + 0.9 * fatigue * fatigue)
}

/// The kick-off part of the non-contact load. M1 has only condition, standing in for the
/// acute-load spike. With the load model (`spike`, spec 04 §5.10's `L_spike`) the spike
/// is the real one, and condition below a regular's carries what congestion costs: the
/// staff taper before every match, so a congested week's acute:chronic ratio is no
/// higher than a normal week's, and its injuries come from too little recovery time
/// (`RECOVERY_LOAD`; spec 04 §5.9 lists the fatigue debt among congestion's costs).
pub(crate) fn kickoff_load(condition: f64, spike: Option<f64>) -> f64 {
    match spike {
        None => libm::exp(CONDITION_LOAD * (CONDITION_REFERENCE - condition).max(0.0)),
        Some(spike) => {
            spike * libm::exp(RECOVERY_LOAD * (RECOVERY_REFERENCE - condition).max(0.0))
        }
    }
}

/// With the load model: the response to condition below a one-match week's kick-off
/// (87), fitted so a third match in eight days carries about 1.3× the non-contact risk
/// of a one-match week (Bengtsson et al. 2013). *Prior.*
const RECOVERY_REFERENCE: f64 = 87.0;
const RECOVERY_LOAD: f64 = 0.055;

fn rate(k: usize, training: bool, load: f64, profile: &Profile) -> f64 {
    let model = &MODELS[k];
    let base = if training {
        model.training_rate
    } else {
        model.match_rate
    };
    base * profile.susceptibility * profile.kinds[k]
        * ((1.0 - model.contact) * load * profile.chronic + model.contact)
}

/// Injury hazard per second on the pitch at this load.
pub(crate) fn match_hazard(load: f64, profile: &Profile) -> f64 {
    (0..KINDS).map(|k| rate(k, false, load, profile)).sum::<f64>() / 1_000.0 / 3_600.0
}

/// Training exposure per load point of a session's volume at Normal intensity, fitted so
/// a player trains about 220 hours a season (spec 04 §5.10's exposure: 5,500 hours for a
/// 25-player squad; `calibrate` measures 220). *Prior.*
const HOURS_PER_LOAD_POINT: f64 = 0.0225;

/// The expected number of training injuries from one session (spec 04 §5.10): its hours
/// times the ECIS training rates, with the non-contact share scaled by `L_int` (the
/// workload's intensity to the power 1.5), training `L_fat` (condition below 70) and
/// the load spike. Returns the hazard, that non-contact load and the hours.
pub(crate) fn training_hazard(session: &crate::training::DayLoad, profile: &Profile) -> (f64, f64, f64) {
    if session.volume <= 0.0 {
        return (0.0, 1.0, 0.0);
    }
    let fatigue = 1.0 + 1.2 * ((70.0 - session.condition) / 70.0).max(0.0);
    let load = libm::pow(session.intensity, 1.5) * fatigue * session.spike;
    let hours = HOURS_PER_LOAD_POINT * session.volume;
    let rate: f64 = (0..KINDS).map(|k| rate(k, true, load, profile)).sum();
    (rate / 1_000.0 * hours, load, hours)
}

/// The exponential budget for a player's `count`th training injury: one injury when the
/// summed hazard passes it (the time-change form of a varying-rate Poisson process).
pub(crate) fn training_budget(rng: &WorldRng, person: PersonId, count: u64) -> f64 {
    -libm::log(1.0 - unit(rng.draw(TRAIN, person.0, count, TRAIN_HAZARD, 0)))
}

/// A training injury in a session on day `day` (days since the epoch, UTC), reported at
/// the next 06:00 update.
pub(crate) fn training_spell(
    rng: &WorldRng, person: PersonId, count: u64, day: i64, load: f64, profile: &Profile,
) -> Spell {
    let (kind, days) = draw(rng, person, TRAINING_EVENT + count, true, load, profile);
    let from = SimInstant::from_seconds((day + 1) * DAY + DAILY_UPDATE);
    let until = SimInstant::from_seconds(from.seconds() + i64::from(days) * DAY);
    Spell {
        from,
        until,
        kind,
        in_match: false,
        key: SimInstant::from_seconds(day * DAY + SESSION_SECOND),
        healed: until,
        planned: days,
    }
}

/// Draw the type and length of an injury. `event` keys the draws: the fixture for a match
/// injury, `TRAINING_EVENT + n` for a training one.
fn draw(
    rng: &WorldRng, person: PersonId, event: u64, training: bool, load: f64, profile: &Profile,
) -> (InjuryKind, u16) {
    let roll = |kind: u16, ordinal: u32| rng.draw(MED, person.0, event, kind, ordinal);
    let total: f64 = (0..KINDS).map(|k| rate(k, training, load, profile)).sum();
    let mut ticket = unit(roll(MED_TYPE, 0)) * total;
    let k = (0..KINDS)
        .find(|&k| {
            let weight = rate(k, training, load, profile);
            if ticket < weight {
                true
            } else {
                ticket -= weight;
                false
            }
        })
        .unwrap_or(KINDS - 1);
    let model = &MODELS[k];
    let normal = standard_normal(roll(MED_DUR_LN, 0), roll(MED_DUR_LN, 1));
    let scale = if model.scaled { profile.burden } else { 1.0 };
    let days = match model.duration {
        Duration::LogNormal(median, sd) => scale * median * libm::exp(sd * normal),
        Duration::Mixture(parts) => {
            let mut ticket = unit(roll(MED_DUR_MIX, 0));
            let &(_, median, sd) = parts
                .iter()
                .find(|(weight, _, _)| {
                    if ticket < *weight {
                        true
                    } else {
                        ticket -= weight;
                        false
                    }
                })
                .unwrap_or(&parts[parts.len() - 1]);
            scale * median * libm::exp(sd * normal)
        }
        Duration::Concussion => {
            // Gamma(2, 2.5) is the sum of two exponentials with mean 2.5.
            let exponential = |ordinal| -2.5 * libm::log(1.0 - unit(roll(MED_DUR_GAMMA, ordinal)));
            6.0 + exponential(0) + exponential(1)
        }
    };
    // Spec 04 §5.12: older players heal more slowly, and a recurrence (the same type on
    // the same side within a year) keeps a player out 1.25 times as long, more after a
    // rushed return.
    let recurrence = match region(model.kind) {
        Some(r) => {
            let side = side_of(rng, person, profile.at, model.kind, profile.sides[usize::from(r)]);
            profile.recurrence[side][model.kind as usize]
        }
        None => 1.0,
    };
    let days = days * profile.duration * recurrence;
    let days = libm::round(days.max(model.floor)).clamp(1.0, 600.0) as u16;
    (model.kind, days)
}

/// A club's medical department (spec 04 §5.12; spec 09 will supply each role's quality,
/// 0-1). Until it does every club has average staff, which leaves durations as drawn.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Staff {
    /// Head physio and rehab (`q_rehab`): setbacks.
    pub rehab: f64,
    /// Club doctor (`q_med`): how close the clearance comes to the true healing date.
    pub doctor: f64,
}

impl Staff {
    pub const AVERAGE: Self = Self { rehab: 0.5, doctor: 0.5 };
}

/// No staff clear a player with more than this share of his time out to go.
const EARLIEST_CLEARANCE: f64 = -0.35;

/// Spec 04 §5.12's rehab setbacks and the staff's return-to-play decision, applied to an
/// injury as drawn (training model 4). Each week of the spell risks a setback, `0.03·(1 −
/// 0.5·q_rehab)`, adding 5-20 days. The staff clear him on `planned·(1 + ε)`,
/// `ε ~ N(0, 0.20 − 0.14·q_med)`: a negative `ε` is a hidden rush (`Spell::rush`), and a
/// concussion is never cleared early. Keyed by the spell, so a saved match injury
/// recovers the same way on every load.
pub(crate) fn recover(rng: &WorldRng, person: PersonId, spell: Spell, staff: Staff) -> Spell {
    let draw = |kind: u16, ordinal: u32| rng.draw(MED, person.0, spell.key.seconds() as u64, kind, ordinal);
    let planned = (spell.until.seconds() - spell.from.seconds()) as f64 / DAY as f64;
    let setback = 0.03 * (1.0 - 0.5 * staff.rehab);
    let mut total = planned;
    let mut week = 1_u32;
    while f64::from(7 * week) < total && week <= 104 {
        if unit(draw(MED_SETBACK, 2 * week)) < setback {
            total += 5.0 + 15.0 * unit(draw(MED_SETBACK, 2 * week + 1));
        }
        week += 1;
    }
    let total = libm::round(total);
    let sd = 0.20 - 0.14 * staff.doctor;
    let mut error = (sd * standard_normal(draw(MED_CLEAR, 0), draw(MED_CLEAR, 1))).clamp(EARLIEST_CLEARANCE, 0.5);
    if spell.kind == InjuryKind::Concussion {
        error = error.max(0.0);
    }
    let cleared = libm::round(total * (1.0 + error)).max(1.0);
    let day = |days: f64| SimInstant::from_seconds(spell.from.seconds() + days as i64 * DAY);
    Spell { until: day(cleared), healed: day(total), ..spell }
}

/// The scale on the medians for a career's training model (`BURDEN_SCALE` before model
/// 3), which the staff's diagnosis assumes.
pub(crate) fn burden(model: u8) -> f64 {
    match model {
        4.. => BURDEN_FIT_RECOVERY,
        3 => BURDEN_FIT,
        _ => BURDEN_SCALE,
    }
}

pub(crate) fn normal_cdf(z: f64) -> f64 {
    0.5 * (1.0 + libm::erf(z / std::f64::consts::SQRT_2))
}

/// The share of injuries of a type that keep a player out up to `days`, before the
/// floor and the player's own modifiers.
fn duration_cdf(model: &Model, burden: f64, days: f64) -> f64 {
    let scale = if model.scaled { burden } else { 1.0 };
    let lognormal = |median: f64, sd: f64| normal_cdf((libm::log(days.max(1e-9)) - libm::log(scale * median)) / sd);
    match model.duration {
        Duration::LogNormal(median, sd) => lognormal(median, sd),
        Duration::Mixture(parts) => parts.iter().map(|&(weight, median, sd)| weight * lognormal(median, sd)).sum(),
        Duration::Concussion => {
            let y = ((days - 6.0) / 2.5).max(0.0);
            1.0 - libm::exp(-y) * (1.0 + y)
        }
    }
}

fn duration_quantile(model: &Model, burden: f64, share: f64) -> f64 {
    let (mut low, mut high) = (0.0_f64, 2_000.0_f64);
    for _ in 0..60 {
        let mid = 0.5 * (low + high);
        if duration_cdf(model, burden, mid) < share { low = mid } else { high = mid }
    }
    (0.5 * (low + high)).max(model.floor)
}

/// Spec 04 §5.11's diagnosis: the injury's grade (the tercile of its type's durations
/// that the drawn length falls in), reported correctly with probability `1 − 0.25·(1 −
/// q_med)` and otherwise as an adjacent grade, and the staff's first estimate of the days
/// out: the 10th, 50th and 90th percentiles of that type's durations within the reported
/// grade. So identical reports give identical estimates.
pub(crate) fn diagnosis(
    rng: &WorldRng, person: PersonId, kind: InjuryKind, planned: u16, key: SimInstant, staff: Staff, burden: f64,
) -> [f64; 3] {
    let model = MODELS.iter().find(|model| model.kind == kind).expect("every kind has a model");
    let draw = |ordinal: u32| unit(rng.draw(MED, person.0, key.seconds() as u64, MED_DIAGNOSIS, ordinal));
    let grade = (3.0 * duration_cdf(model, burden, f64::from(planned) - 0.5)).floor().clamp(0.0, 2.0) as u8;
    let reported = if draw(0) < 0.25 * (1.0 - staff.doctor) {
        match grade {
            0 => 1,
            2 => 1,
            _ => if draw(1) < 0.5 { 0 } else { 2 },
        }
    } else {
        grade
    };
    [0.1, 0.5, 0.9].map(|q| libm::round(duration_quantile(model, burden, (f64::from(reported) + q) / 3.0)).max(1.0))
}

/// The staff's estimate at `at` of when a player out with `spell` will be cleared: early,
/// likely and late dates (10th, 50th and 90th percentiles). The diagnosis stands for the
/// first week; reviews on days 7 and 14 and then every 14 days centre on the time still to
/// go, `remaining·(1 + N(0, σ))` with `σ = 0.35·(1 − 0.6·q_med)·√(remaining/total)`, so
/// the estimate closes in as he nears his return (spec 04 §5.11). A player the estimate
/// says is already due is expected any day.
pub(crate) fn estimate(rng: &WorldRng, person: PersonId, spell: &Spell, at: SimInstant, staff: Staff, burden: f64) -> [SimInstant; 3] {
    let elapsed = (at.seconds() - spell.from.seconds()).max(0) / DAY;
    let review = match elapsed {
        ..7 => 0,
        7..14 => 7,
        _ => elapsed / 14 * 14,
    };
    let (start, days) = if review == 0 {
        (spell.from, diagnosis(rng, person, spell.kind, spell.planned, spell.key, staff, burden))
    } else {
        let start = SimInstant::from_seconds(spell.from.seconds() + review * DAY);
        let total = ((spell.until.seconds() - spell.from.seconds()) as f64 / DAY as f64).max(1.0);
        let remaining = ((spell.until.seconds() - start.seconds()) as f64 / DAY as f64).max(0.0);
        let sigma = 0.35 * (1.0 - 0.6 * staff.doctor) * (remaining / total).sqrt();
        let draw = |ordinal: u32| rng.draw(MED, person.0, spell.key.seconds() as u64, MED_REVIEW, ordinal);
        let z = standard_normal(draw(2 * review as u32), draw(2 * review as u32 + 1));
        let mid = remaining * (1.0 + sigma * z).max(0.2);
        let spread = libm::exp(1.2816 * sigma);
        (start, [mid / spread, mid, mid * spread])
    };
    let soonest = SimInstant::from_seconds(at.seconds() + DAY);
    days.map(|d| SimInstant::from_seconds(start.seconds() + libm::round(d) as i64 * DAY).max(soonest))
}

/// An injury in a match at `second` with this load.
pub(crate) fn match_injury(
    rng: &WorldRng,
    person: PersonId,
    fixture: u64,
    second: u32,
    load: f64,
    profile: &Profile,
) -> Injury {
    let (kind, days) = draw(rng, person, fixture, false, load, profile);
    let always_off = matches!(
        kind,
        InjuryKind::Acl | InjuryKind::Fracture | InjuryKind::Concussion | InjuryKind::Knee
    );
    let removed = always_off || unit(rng.draw(MED, person.0, fixture, MED_KNOCK, 0)) < REMOVED_NOW;
    Injury {
        person,
        second,
        kind,
        days,
        removed,
    }
}

/// Every spell that starts before `at`: the saved match injuries (in time order) merged
/// with training injuries. Training injuries arrive at a constant hazard while the player
/// is fit; the clock restarts with a fresh draw after each return.
pub(crate) fn spells(
    rng: &WorldRng,
    person: PersonId,
    season_start: Option<SimInstant>,
    matches: &[Spell],
    at: SimInstant,
) -> Vec<Spell> {
    let daily = MODELS.iter().map(|model| model.training_rate).sum::<f64>() / 1_000.0
        * TRAINING_HOURS_PER_DAY;
    let mut out = Vec::new();
    let Some(mut start) = season_start.or_else(|| matches.first().map(|spell| spell.from)) else {
        return out;
    };
    let mut next_match = matches.iter().peekable();
    let mut count = 0_u64;
    loop {
        while next_match.next_if(|spell| spell.from < start).is_some() {}
        let wait = -libm::log(1.0 - unit(rng.draw(TRAIN, person.0, count, TRAIN_HAZARD, 0))) / daily;
        let raw = start.seconds() + (wait * DAY as f64).min(1e12) as i64;
        let day = raw.div_euclid(DAY) * DAY + DAILY_UPDATE;
        let training = SimInstant::from_seconds(if day >= raw { day } else { day + DAY });
        if let Some(&&spell) = next_match.peek()
            && spell.from <= training
        {
            if spell.from >= at {
                break;
            }
            out.push(spell);
            next_match.next();
            start = spell.until;
            count += 1;
            continue;
        }
        if training >= at {
            break;
        }
        let (kind, days) = draw(rng, person, TRAINING_EVENT + count, true, 1.0, &Profile::NEUTRAL);
        let until = SimInstant::from_seconds(training.seconds() + i64::from(days) * DAY);
        out.push(Spell {
            from: training,
            until,
            kind,
            in_match: false,
            key: training,
            healed: until,
            planned: days,
        });
        start = until;
        count += 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rates_match_the_ecis_totals() {
        let matches: f64 = MODELS.iter().map(|model| model.match_rate).sum();
        let training: f64 = MODELS.iter().map(|model| model.training_rate).sum();
        assert!((matches - 23.8).abs() < 0.01, "{matches}");
        assert!((training - 3.4).abs() < 0.01, "{training}");
        assert!((match_hazard(1.0, &Profile::NEUTRAL) * 3_600.0 * 1_000.0 - 23.8).abs() < 0.01);
    }

    #[test]
    fn condition_load_matches_the_congestion_evidence() {
        assert_eq!(match_load(85.0, 0.0), 1.0);
        let congested = match_load(80.5, 0.0);
        assert!((1.25..1.40).contains(&congested), "{congested}");
        assert!((match_load(85.0, 1.0) - 1.9).abs() < 1e-9);
    }

    #[test]
    fn burden_and_severity_follow_the_spec_targets() {
        let rng = WorldRng::new(7);
        let mut days = Vec::new();
        for person in 0..20_000 {
            days.push(f64::from(draw(&rng, PersonId(person), 1, false, 1.0, &Profile::NEUTRAL).1));
        }
        let mean = days.iter().sum::<f64>() / days.len() as f64;
        // ECIS: 505 days per 1,000 match hours over 23.8 injuries, about 21 days each.
        assert!((19.0..23.5).contains(&mean), "mean {mean}");
        let share = |low: f64, high: f64| {
            days.iter().filter(|&&d| d > low && d <= high).count() as f64 / days.len() as f64
        };
        let (mild, moderate, severe) = (share(0.0, 7.0), share(7.0, 28.0), share(28.0, 1e9));
        assert!((0.33..0.50).contains(&mild), "mild {mild}");
        assert!((0.36..0.52).contains(&moderate), "moderate {moderate}");
        assert!((0.10..0.20).contains(&severe), "severe {severe}");
    }

    #[test]
    fn training_injuries_are_rare_and_deterministic() {
        let rng = WorldRng::new(3);
        let start = SimInstant::from_seconds(0);
        let end = SimInstant::from_seconds(300 * DAY);
        let total: usize = (0..2_000)
            .map(|person| spells(&rng, PersonId(person), Some(start), &[], end).len())
            .sum();
        // 3.4 per 1,000 h at 0.71 h a day is about 0.72 a player over 300 days, a little
        // less after time out injured.
        let per_player = total as f64 / 2_000.0;
        assert!((0.55..0.80).contains(&per_player), "{per_player}");
        let again = spells(&rng, PersonId(5), Some(start), &[], end);
        assert_eq!(again, spells(&rng, PersonId(5), Some(start), &[], end));
        assert!(again.iter().all(|spell| spell.from.seconds().rem_euclid(DAY) == DAILY_UPDATE));
    }

    #[test]
    fn match_injuries_restart_the_training_clock() {
        let rng = WorldRng::new(3);
        let start = SimInstant::from_seconds(0);
        let end = SimInstant::from_seconds(300 * DAY);
        let injury = Spell {
            from: SimInstant::from_seconds(DAY),
            until: SimInstant::from_seconds(200 * DAY),
            kind: InjuryKind::Acl,
            in_match: true,
            key: SimInstant::from_seconds(DAY),
            healed: SimInstant::from_seconds(200 * DAY),
            planned: 199,
        };
        let spells = spells(&rng, PersonId(9), Some(start), &[injury], end);
        assert_eq!(spells.first(), Some(&injury));
        assert!(spells.windows(2).all(|pair| pair[0].until <= pair[1].from));
    }

    #[test]
    fn training_risk_follows_the_workload_and_fatigue() {
        use crate::training::{DayLoad, Session};
        let session = |intensity: f64, condition: f64, spike: f64| DayLoad {
            session: Session::Strength,
            lp: 60.0,
            hs: 20.0,
            tactical: 0.0,
            volume: 60.0,
            intensity,
            condition,
            spike,
        };
        let hazard = |day: DayLoad| training_hazard(&day, &Profile::NEUTRAL).0;
        let normal = hazard(session(1.0, 85.0, 1.0));
        // About 1.35 h of exposure at the ECIS 3.4 per 1,000 h.
        assert!((normal * 1_000.0 / 1.35 - 3.4).abs() < 0.05, "{normal}");
        assert!(hazard(session(0.8, 85.0, 1.0)) < normal);
        assert!(hazard(session(1.2, 85.0, 1.0)) > 1.15 * normal);
        assert!(hazard(session(1.0, 50.0, 1.0)) > 1.15 * normal);
        assert!(hazard(session(1.0, 85.0, 1.8)) > 1.4 * normal);
        let rest = DayLoad { volume: 0.0, ..session(1.0, 85.0, 1.0) };
        assert_eq!(hazard(rest), 0.0);
    }

    #[test]
    fn a_return_raises_the_region_on_his_side_and_fades() {
        let rng = WorldRng::new(9);
        let person = PersonId(4);
        let returned = SimInstant::from_seconds(100 * DAY);
        let spell = Spell {
            from: SimInstant::from_seconds(80 * DAY),
            until: returned,
            kind: InjuryKind::Hamstring,
            in_match: false,
            key: SimInstant::from_seconds(79 * DAY + SESSION_SECOND),
            healed: returned,
            planned: 20,
        };
        let side = sides(&rng, person, &[spell], RECURRENCE_FIT)[0].1;
        let at = |days: i64| {
            profile(&rng, person, 1.0, 26.0, 0.0, &[spell], SimInstant::from_seconds(returned.seconds() + days * DAY), RECURRENCE_FIT)
        };
        let hamstring = InjuryKind::Hamstring as usize;
        let thigh_back = usize::from(region(InjuryKind::Hamstring).unwrap());
        // Straight back: 1 + 2.75·1.6 for the early term, times 1.15 for one prior injury,
        // on the side he hurt; the other leg is untouched, and the type's rate is the mean.
        let hurt_leg = (1.0 + RECURRENCE_FIT * 1.6) * 1.15;
        assert!((at(0).sides[thigh_back][side] - hurt_leg).abs() < 1e-9);
        assert_eq!(at(0).sides[thigh_back][1 - side], 1.0);
        assert!((at(0).kinds[hamstring] - 0.5 * (hurt_leg + 1.0)).abs() < 1e-9);
        assert!(at(30).kinds[hamstring] < at(0).kinds[hamstring]);
        assert_eq!(at(400).kinds[hamstring], 1.0);
        // Other regions and contact injuries are untouched.
        assert_eq!(at(0).kinds[InjuryKind::Ankle as usize], 1.0);
        assert_eq!(at(0).kinds[InjuryKind::Contusion as usize], 1.0);
        assert_eq!(at(0).recurrence[side][hamstring], 1.25);
        assert_eq!(at(0).recurrence[1 - side][hamstring], 1.0);
        assert_eq!(at(400).recurrence, [[1.0; KINDS]; 2]);
        // A rushed return raises the early term and the next spell's length.
        let rushed = Spell { until: SimInstant::from_seconds(95 * DAY), ..spell };
        let after = |days: i64| {
            profile(&rng, person, 1.0, 26.0, 0.0, &[rushed], SimInstant::from_seconds(95 * DAY + days * DAY), RECURRENCE_FIT)
        };
        let side_rushed = sides(&rng, person, &[rushed], RECURRENCE_FIT)[0].1;
        assert!((rushed.rush() - 0.25).abs() < 1e-9);
        let rushed_leg = (1.0 + RECURRENCE_FIT * 1.6 * (1.0 + 1.5 * 0.25)) * 1.15;
        assert!((after(0).sides[thigh_back][side_rushed] - rushed_leg).abs() < 1e-9);
        assert!((after(0).recurrence[side_rushed][hamstring] - 1.375).abs() < 1e-9);
        // A re-injury of the region lands on the hurt side in proportion: 6.21 to 1.
        let hurt = (0..4_000)
            .filter(|&n| side_of(&rng, PersonId(n), at(0).at, InjuryKind::Hamstring, at(0).sides[thigh_back]) == side)
            .count();
        assert!((hurt as f64 / 4_000.0 - hurt_leg / (hurt_leg + 1.0)).abs() < 0.02, "{hurt}");
        // A recurrence keeps him out longer.
        let mean = |p: &Profile| (0..400)
            .map(|n| f64::from(draw(&rng, PersonId(n), 1, false, 1.0, p).1))
            .sum::<f64>();
        let mut only = *p_neutral_fit();
        only.kinds = [0.0; KINDS];
        only.kinds[hamstring] = 1.0;
        let again = Profile { recurrence: [[1.25; KINDS]; 2], ..only };
        assert!(mean(&again) > 1.2 * mean(&only));
        // Age: older players carry more non-contact risk and heal more slowly.
        let old = profile(&rng, person, 1.0, 34.0, 0.0, &[], returned, RECURRENCE_FIT);
        let young = profile(&rng, person, 1.0, 22.0, 0.0, &[], returned, RECURRENCE_FIT);
        assert!(old.chronic > young.chronic && old.duration > young.duration);
        assert_eq!(young.duration, 1.0);
    }

    #[test]
    fn sides_are_drawn_again_exactly_from_the_history() {
        // A side drawn when the injury happened is the side `sides` gives on reload.
        let rng = WorldRng::new(5);
        let person = PersonId(12);
        let first = Spell {
            from: SimInstant::from_seconds(10 * DAY),
            until: SimInstant::from_seconds(30 * DAY),
            kind: InjuryKind::Calf,
            in_match: true,
            key: SimInstant::from_seconds(10 * DAY - 3_600),
            healed: SimInstant::from_seconds(30 * DAY),
            planned: 20,
        };
        for day in 31..60 {
            let at = SimInstant::from_seconds(day * DAY + SESSION_SECOND);
            let now = profile(&rng, person, 1.0, 26.0, 0.0, &[first], at, RECURRENCE_FIT);
            let r = usize::from(region(InjuryKind::Calf).unwrap());
            let drawn = side_of(&rng, person, now.at, InjuryKind::Calf, now.sides[r]);
            let again = Spell {
                from: SimInstant::from_seconds((day + 1) * DAY + DAILY_UPDATE),
                until: SimInstant::from_seconds((day + 9) * DAY),
                kind: InjuryKind::Calf,
                in_match: false,
                key: at,
                healed: SimInstant::from_seconds((day + 9) * DAY),
                planned: 8,
            };
            assert_eq!(sides(&rng, person, &[again, first], RECURRENCE_FIT)[1].1, drawn);
        }
    }

    #[test]
    fn staff_clear_players_near_the_healing_date_with_setbacks() {
        let rng = WorldRng::new(21);
        let spell = |n: u64, kind: InjuryKind, days: i64| {
            let from = SimInstant::from_seconds(1_000 * DAY + n as i64 * 3_600);
            let until = SimInstant::from_seconds(from.seconds() + days * DAY);
            Spell { from, until, kind, in_match: true, key: from, healed: until, planned: days as u16 }
        };
        let (mut errors, mut early, mut setbacks) = (Vec::new(), 0, 0);
        for n in 0..4_000 {
            let drawn = spell(n, InjuryKind::Hamstring, 28);
            let out = recover(&rng, PersonId(n), drawn, Staff::AVERAGE);
            assert_eq!(out, recover(&rng, PersonId(n), drawn, Staff::AVERAGE));
            let healed = (out.healed.seconds() - out.from.seconds()) / DAY;
            let cleared = (out.until.seconds() - out.from.seconds()) / DAY;
            assert!(healed >= 28 && cleared >= 1);
            setbacks += usize::from(healed > 28);
            early += usize::from(cleared < healed);
            errors.push(cleared as f64 / healed as f64 - 1.0);
        }
        // Average staff: about 13% error either way, about half cleared early.
        let mean = errors.iter().sum::<f64>() / errors.len() as f64;
        let sd = (errors.iter().map(|e| (e - mean).powi(2)).sum::<f64>() / errors.len() as f64).sqrt();
        assert!(mean.abs() < 0.01 && (sd - 0.13).abs() < 0.01, "{mean} {sd}");
        assert!((early as f64 / 4_000.0 - 0.47).abs() < 0.04, "{early}");
        // Three weekly checks at 2.25%: about 6.6% of four-week injuries have a setback.
        assert!((setbacks as f64 / 4_000.0 - 0.066).abs() < 0.015, "{setbacks}");
        // A knock has no weekly review, and a concussion is never cleared early.
        for n in 0..400 {
            let knock = recover(&rng, PersonId(n), spell(n, InjuryKind::Knock, 3), Staff::AVERAGE);
            assert_eq!(knock.healed.seconds() - knock.from.seconds(), 3 * DAY);
            let head = recover(&rng, PersonId(n), spell(n, InjuryKind::Concussion, 11), Staff::AVERAGE);
            assert!(head.until >= head.healed && head.rush() == 0.0);
        }
        // Better doctors clear closer to the healing date.
        let spread = |doctor: f64| (0..2_000)
            .map(|n| {
                let out = recover(&rng, PersonId(n), spell(n, InjuryKind::Calf, 30), Staff { rehab: 0.5, doctor });
                ((out.until.seconds() - out.healed.seconds()) as f64 / DAY as f64).abs()
            })
            .sum::<f64>();
        assert!(spread(1.0) < 0.5 * spread(0.0));
    }

    #[test]
    fn the_staff_estimate_covers_the_return_and_closes_in() {
        let rng = WorldRng::new(31);
        let burden = burden(4);
        let (mut covered, mut late_covered, mut width_first, mut width_late, mut n) = (0, 0, 0.0, 0.0, 0);
        for person in 0..3_000_u64 {
            let key = SimInstant::from_seconds(500 * DAY + person as i64 * 7_200);
            let profile = Profile { burden, ..Profile::NEUTRAL };
            let (kind, days) = draw(&rng, PersonId(person), 1, false, 1.0, &Profile { at: key.seconds(), ..profile });
            let until = SimInstant::from_seconds(key.seconds() + i64::from(days) * DAY);
            let drawn = Spell { from: key, until, kind, in_match: true, key, healed: until, planned: days };
            let spell = recover(&rng, PersonId(person), drawn, Staff::AVERAGE);
            let first = estimate(&rng, PersonId(person), &spell, key, Staff::AVERAGE, burden);
            assert!(first[0] <= first[1] && first[1] <= first[2]);
            assert_eq!(first, estimate(&rng, PersonId(person), &spell, key, Staff::AVERAGE, burden));
            covered += usize::from(first[0].seconds() - DAY <= spell.until.seconds() && spell.until.seconds() <= first[2].seconds() + DAY);
            let total = (spell.until.seconds() - spell.from.seconds()) / DAY;
            if total >= 42 {
                // Two weeks before the return the range is tighter and still holds it.
                let at = SimInstant::from_seconds(spell.until.seconds() - 14 * DAY);
                let late = estimate(&rng, PersonId(person), &spell, at, Staff::AVERAGE, burden);
                late_covered += usize::from(late[0].seconds() - 2 * DAY <= spell.until.seconds() && spell.until.seconds() <= late[2].seconds() + 2 * DAY);
                width_first += (first[2].seconds() - first[0].seconds()) as f64 / DAY as f64;
                width_late += (late[2].seconds() - late[0].seconds()) as f64 / DAY as f64;
                n += 1;
            }
        }
        // The diagnosis holds the clearance date about four times in five (0.81 measured).
        let share = covered as f64 / 3_000.0;
        assert!((0.6..0.9).contains(&share), "{share}");
        assert!(n > 100 && late_covered as f64 / n as f64 > 0.7, "{late_covered} of {n}");
        assert!(width_late < 0.5 * width_first, "{width_late} {width_first}");
    }

    fn p_neutral_fit() -> &'static Profile {
        static FIT: Profile = Profile { burden: BURDEN_FIT, ..Profile::NEUTRAL };
        &FIT
    }
}
