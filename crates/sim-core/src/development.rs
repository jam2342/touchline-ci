//! Weekly development: growth, decline and noise (spec 04 §5.4).
//!
//! A truth process. Nothing here takes a grade, goal, award, rating, value or form:
//! training quality, match exposure and the season factor are its only external inputs
//! (spec 04 §5.4's anti-feedback rule). It changes nothing in a career yet; the weekly
//! tick, the exposure ledger and ages for generated players come with M4's integration.

use crate::{
    PersonId,
    attributes::{Attributes, gk, mental, phys},
    hidden::{Growth, PEOPLE, Simulated, normal},
    positions::Pos,
    rng::{Stream, WorldRng},
};

const SEASON: u16 = 5;
const NOISE: u16 = 6;

/// Curve width of the growth age weights (years).
const S: f64 = 1.8;
/// Weight of the match term against training at 18 (spec 04 §5.4 `β0`, prior).
const BETA0: f64 = 0.8;
/// No domain closes more than this share of its headroom in a year.
const MAX_CLOSURE: f64 = 0.6;
/// Half-life of match exposure (days) and the normalisation that takes a flat six
/// months to about one.
const EXPOSURE_HALF_LIFE: f64 = 90.0;
const EXPOSURE_NORM: f64 = 0.8;
const EXPOSURE_SCALE: f64 = 900.0;
/// Friendlies and training games count for less match exposure (spec 04 §5.4).
pub const FRIENDLY: f64 = 0.4;
pub const TRAINING_GAME: f64 = 0.25;
/// No attribute declines faster than this, in z a year (spec 04 §5.4's guard).
const MAX_DECLINE: f64 = 0.35;
/// Noise cannot take an attribute more than this above its ceiling.
const NOISE_ROOM: f64 = 0.15;
const FLOOR: f64 = -4.0;

/// Scales on spec 04 §5.4's priors: `growth` on every `r0_d`, `decline` on every
/// `D_g`, and `later` years added to every growth curve's midpoint `A_t`. The spec fits them to its age-curve targets (simulated method of moments);
/// the worked examples are stated at the priors.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Params {
    pub growth: f64,
    pub decline: f64,
    /// The scale on the physical groups' `D_g`, kept low enough that no attribute falls
    /// more than 0.35 z a year at 33.5 (the worked example's guard).
    pub decline_physical: f64,
    pub later: f64,
    /// Years taken off the technical, mental and keeping groups' peak ages `P_g`.
    pub earlier: f64,
    /// What one of spec 04 §5.4's z is worth in the attributes. It counts a player's
    /// ability in standard deviations between players, and in the squads the engine is
    /// calibrated on those are 0.45 of an attribute's (`v2::skills::BASE_SPREAD`). Models 1
    /// and 2 took the two for the same, so players grew and declined 2.2 times too much.
    pub unit: f64,
    /// How much of what a player is above or below the usual man of his age comes off his
    /// ceiling (`usual_level`). Without it every season's growth widens the gaps between
    /// players, and a world that opened with real gaps ends with none of its own
    /// (`a_ceiling_regresses_to_the_usual_one_of_its_age`).
    pub regress: f64,
}

impl Params {
    pub const PRIOR: Self = Self { growth: 1.0, decline: 1.0, decline_physical: 1.0, later: 0.0, earlier: 0.0, unit: 1.0, regress: 0.0 };
    /// Fitted on `diag_development_cohort` (1,260 generated players from 18 to 35 as
    /// regular starters, with `hidden::HEADROOM_FIT`) to every §5.4 age band, 0.80 of the
    /// headroom closed by 27 and about half reaching 95% of potential, under the 0.35 z
    /// yearly decline guard. Physical decline stays near its prior (explosive 0.34 z a
    /// year at 33.5); technique and mental peak two years earlier and decline faster.
    pub const FITTED: Self = Self {
        growth: 1.1, decline: 6.0, decline_physical: 1.75, later: 2.5, earlier: 2.0, unit: 1.0, regress: 0.0,
    };
    /// Development model 3, in the engine's own units: three points of ability are
    /// `v2::skills::BASE_SPREAD` (0.45) of an attribute z, where models 1 and 2 take them for
    /// a whole one and so grow and age players 2.2 times too fast. Decline is three quarters
    /// of `FITTED`'s, and `regress` holds the spread between players (**fitted** together:
    /// every §5.4 age band of `diag_development_cohort`, and levels and gaps that stay as
    /// they opened over thirty seasons, `sim-cli health`).
    pub const MODEL_3: Self = Self { decline: 4.5, decline_physical: 1.3125, unit: 0.45, regress: 0.9, ..Self::FITTED };
}

/// What a refit adds to a constant: nothing outside tests.
pub(crate) fn refit(_name: &str) -> f64 {
    #[cfg(test)]
    if let Some(by) = std::env::var(_name).ok().and_then(|v| v.parse().ok()) {
        return by;
    }
    0.0
}

/// The mean level at an age in the real squads of England's first two divisions, 2026/27
/// (1,265 players): flat from 25 to 30, and with the same spread, 2.2 to 2.6 points, at
/// every age.
const USUAL_LEVELS: [(f64, f64); 10] = [
    (17.0, 8.6), (19.0, 8.9), (21.0, 9.2), (23.0, 10.4), (25.0, 11.3),
    (27.0, 11.7), (29.0, 11.8), (31.0, 11.1), (33.0, 11.0), (36.0, 10.8),
];

/// The usual level of a professional at `age` (`USUAL_LEVELS`).
pub(crate) fn usual_level(age: f64) -> f64 {
    let k = USUAL_LEVELS.partition_point(|(a, _)| *a <= age).clamp(1, USUAL_LEVELS.len() - 1);
    let ((a, x), (b, y)) = (USUAL_LEVELS[k - 1], USUAL_LEVELS[k]);
    x + ((age - a) / (b - a)).clamp(0.0, 1.0) * (y - x)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Domain {
    Technical,
    Mental,
    Physical,
    Keeping,
}

impl Domain {
    /// Annual headroom closure at 18 (`r0_d`) and the training curve's midpoint (`A_t`).
    fn curve(self) -> (f64, f64) {
        match self {
            Domain::Physical => (0.18, 20.5),
            Domain::Technical => (0.12, 22.5),
            Domain::Mental => (0.10, 24.5),
            Domain::Keeping => (0.11, 24.5),
        }
    }

    /// How much of the maturation offset reaches this domain's effective age (§5.3).
    fn maturity(self) -> f64 {
        match self {
            Domain::Physical => 1.0,
            Domain::Technical | Domain::Keeping => 0.4,
            Domain::Mental => 0.2,
        }
    }

    fn ordinal(self) -> u32 {
        self as u32
    }
}

/// Training quality by domain (spec 04 §5.6), about 0.5-1.1; 0.95 is good staff on a
/// normal workload.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quality {
    pub technical: f64,
    pub mental: f64,
    pub physical: f64,
    pub keeping: f64,
}

impl Quality {
    pub fn uniform(q: f64) -> Self {
        Self { technical: q, mental: q, physical: q, keeping: q }
    }

    /// While injured (spec 04 §5.5): rehab keeps some stimulus, least of it physical.
    pub fn injured(self) -> Self {
        Self {
            technical: 0.7 * self.technical,
            mental: 0.9 * self.mental,
            physical: 0.3 * self.physical,
            keeping: 0.7 * self.keeping,
        }
    }

    fn of(self, domain: Domain) -> f64 {
        match domain {
            Domain::Technical => self.technical,
            Domain::Mental => self.mental,
            Domain::Physical => self.physical,
            Domain::Keeping => self.keeping,
        }
    }
}

/// One week's inputs for one player.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Week {
    /// Age in years during the week.
    pub age: f64,
    pub quality: Quality,
    /// Match exposure `E` in 0..1 (`exposure`).
    pub exposure: f64,
    /// The season factor `φ` (`season_factor`).
    pub season: f64,
    /// Severe injuries in the last three years (decline's `injmult`).
    pub severe_injuries: u8,
}

/// Whether the week's correlated noise is drawn, and from which stream.
#[derive(Clone, Copy, Debug)]
pub enum Noise {
    Off,
    /// The player's noise for week `week` since the world began.
    Seeded { seed: u64, person: PersonId, week: u64 },
}

fn sigmoid(x: f64) -> f64 {
    1.0 / (1.0 + libm::exp(-x))
}

/// `g(a) = σ((A − a)/s) / σ((A − 18)/s)`: 1 at 18, fading through the twenties.
fn age_weight(midpoint: f64, age: f64) -> f64 {
    sigmoid((midpoint - age) / S) / sigmoid((midpoint - 18.0) / S)
}

/// The share of a domain's headroom closed over a year at constant inputs (`r_d`).
pub fn closure(domain: Domain, age_eff: f64, quality: f64, exposure: f64, season: f64, gtrait: f64)
    -> f64
{
    closure_with(Params::PRIOR, domain, age_eff, quality, exposure, season, gtrait)
}

fn closure_with(
    params: Params, domain: Domain, age_eff: f64, quality: f64, exposure: f64, season: f64,
    gtrait: f64,
) -> f64 {
    let (r0, midpoint) = domain.curve();
    let (r0, midpoint) = (params.growth * r0, midpoint + params.later);
    let training = age_weight(midpoint, age_eff) * quality;
    let matches = BETA0 * age_weight(midpoint + 2.0, age_eff) * exposure;
    r0 * season * gtrait * (training + matches)
}

/// The weekly share that closes `r` of the headroom over 52 constant weeks.
pub fn weekly(r: f64) -> f64 {
    1.0 - libm::pow(1.0 - r.clamp(0.0, MAX_CLOSURE), 1.0 / 52.0)
}

/// One match for the exposure ledger.
#[derive(Clone, Copy, Debug)]
pub struct Minutes {
    pub days_ago: f64,
    pub minutes: f64,
    /// 1.0 in his main role family, 0.8 adjacent, 0.6 out of position; times
    /// `FRIENDLY` or `TRAINING_GAME` for those games.
    pub relevance: f64,
    /// `opposition_factor` for the match.
    pub level: f64,
}

/// Minutes against weaker opposition count for less (no minute farming).
pub fn opposition_factor(opposition: f64, own: f64) -> f64 {
    (1.0 + 0.35 * (opposition - own)).clamp(0.5, 1.4)
}

/// Match exposure `E = 1 − exp(−W/900)` over a 90-day half-life ledger.
pub fn exposure(ledger: impl IntoIterator<Item = Minutes>) -> f64 {
    let weighted: f64 = ledger
        .into_iter()
        .filter(|m| m.days_ago >= 0.0)
        .map(|m| {
            m.minutes * m.relevance * m.level
                * libm::exp2(-m.days_ago / EXPOSURE_HALF_LIFE) / EXPOSURE_NORM
        })
        .sum();
    1.0 - libm::exp(-weighted / EXPOSURE_SCALE)
}

/// The season factor `φ` for the player's `season`th season since the world began,
/// an AR(1) on the log scale (`ζ_t = 0.3 ζ_{t−1} + √0.91 ε`), with a breakthrough
/// year (×1.5) two times in a hundred for players 21 and under.
pub fn season_factor(seed: u64, person: PersonId, season: u32, age: f64) -> f64 {
    let rng = WorldRng::new(seed);
    let mut zeta = 0.0;
    let mut last = None;
    for t in 0..=season {
        let stream = rng.stream(PEOPLE, person.0, u64::from(t), SEASON);
        let e = normal(stream, 0);
        zeta = if t == 0 { e } else { 0.3 * zeta + libm::sqrt(0.91) * e };
        last = Some(stream);
    }
    let breakthrough = age <= 21.0 && last.is_some_and(|s| s.unit(2) < 0.02);
    libm::exp(0.25 * zeta) * if breakthrough { 1.5 } else { 1.0 }
}

/// Growth's trait multiplier.
fn gtrait(hidden: &Simulated) -> f64 {
    let t = &hidden.traits;
    let lean = |x: f64| 2.0 * (x - 0.5);
    (1.0 + 0.12 * lean(t.professionalism) + 0.06 * lean(t.determination)
        + 0.04 * lean(t.ambition))
        .clamp(0.8, 1.2)
}

/// Decline's trait multiplier (resilience is read as determination).
fn dtrait(hidden: &Simulated) -> f64 {
    let t = &hidden.traits;
    let lean = |x: f64| 2.0 * (x - 0.5);
    (1.0 - 0.15 * lean(t.professionalism) - 0.10 * lean(t.determination)).clamp(0.8, 1.2)
}

/// An attribute's decline group: peak age, z a year at five years past it, and the
/// shift its role adds to the peak (spec 04 §5.4's table).
fn decline_group(domain: Domain, index: usize, role: Pos) -> (f64, f64, f64) {
    let keeper = role == Pos::GK;
    let centre_back = role == Pos::CB;
    match domain {
        Domain::Physical => match index {
            phys::STAMINA | phys::REPEAT_SPRINT => {
                (26.0, 0.08, if keeper { 3.0 } else if centre_back { 1.0 } else { 0.0 })
            }
            phys::BALANCE | phys::STRENGTH => {
                (27.0, 0.05, if keeper || centre_back { 2.0 } else { 0.0 })
            }
            // Acceleration, top speed, agility and jumping: explosive.
            _ => (25.0, 0.12, if keeper { 3.0 } else { 0.0 }),
        },
        Domain::Technical => (28.0, 0.03, 0.0),
        Domain::Mental => match index {
            mental::DEF_POS | mental::CONCENTRATION => {
                (30.0, 0.02, if centre_back { 2.0 } else { 0.0 })
            }
            mental::AGGRESSION | mental::BRAVERY | mental::WORK_RATE => (27.0, 0.05, 0.0),
            mental::REACTIONS => (26.0, 0.06, 0.0),
            // Vision, decisions, anticipation, off the ball and composure.
            _ => (29.0, 0.02, 0.0),
        },
        Domain::Keeping => match index {
            gk::DIVE_REACH | gk::REFLEXES => (28.0, 0.08, 0.0),
            _ => (31.0, 0.04, 0.0),
        },
    }
}

/// Decline in z for one year at constant age (spec 04 §5.4 `δ_a`).
pub fn decline(
    domain: Domain, index: usize, role: Pos, age: f64, peak_shift: f64, quality_phys: f64,
    trait_mult: f64, severe_injuries: u8,
) -> f64 {
    let (peak, rate, shift) = decline_group(domain, index, role);
    let past = (age - (peak + peak_shift + shift)).max(0.0);
    if past == 0.0 {
        return 0.0;
    }
    let conditioning = if domain == Domain::Physical {
        1.0 - 0.2 * quality_phys.min(1.0)
    } else {
        1.0
    };
    let injuries = (1.0 + 0.15 * f64::from(severe_injuries)).min(1.45);
    rate * libm::pow(past / 5.0, 1.3) * conditioning * trait_mult * injuries
}

/// Yearly noise SD: 0.10 z to 21, falling to 0.05 at 27 and 0.04 from 30.
fn noise_sd(age: f64) -> f64 {
    if age <= 21.0 {
        0.10
    } else if age <= 27.0 {
        0.10 - 0.05 * (age - 21.0) / 6.0
    } else {
        (0.05 - 0.01 * (age - 27.0) / 3.0).max(0.04)
    }
}

struct Context<'a> {
    params: Params,
    hidden: &'a Simulated,
    role: Pos,
    week: &'a Week,
    noise: Option<Stream>,
    gtrait: f64,
    dtrait: f64,
}

impl Context<'_> {
    fn domain<const N: usize>(&self, domain: Domain, values: &mut [f64; N], growth: &Growth<N>) {
        let week = self.week;
        let age_eff = week.age + domain.maturity() * self.hidden.maturation;
        let r = closure_with(
            self.params, domain, age_eff, week.quality.of(domain), week.exposure, week.season, self.gtrait,
        );
        let w = weekly(r);
        let sd = self.params.unit * noise_sd(week.age) / libm::sqrt(52.0) * self.hidden.volatility;
        // One shared normal per domain and one per attribute (ordinals 0-3, then 4 +
        // 16 per domain).
        let shared = self.noise.map_or(0.0, |s| normal(s, domain.ordinal()));
        for (i, z) in values.iter_mut().enumerate() {
            let limit = growth.limits[i];
            let grow = w * (limit - *z).max(0.0);
            let (scale, earlier) = if domain == Domain::Physical {
                (self.params.decline_physical, 0.0)
            } else {
                (self.params.decline, self.params.earlier)
            };
            let fall = (scale * decline(
                domain, i, self.role, week.age, growth.peak_shift - earlier, week.quality.physical,
                self.dtrait, week.severe_injuries,
            )).min(MAX_DECLINE) * self.params.unit / 52.0;
            let own = self.noise.map_or(0.0, |s| normal(s, 4 + 16 * domain.ordinal() + i as u32));
            let eta = sd * std::f64::consts::FRAC_1_SQRT_2 * (shared + own);
            let next = *z + grow - fall + eta;
            // Noise cannot make a new ceiling.
            *z = next.min(limit + NOISE_ROOM * self.params.unit).max(FLOOR.min(*z));
        }
    }
}

/// Apply one week of development under a career's `model` to a player's attributes in place.
pub fn develop(model: u8, hidden: &Simulated, attributes: &mut Attributes, role: Pos, week: &Week, noise: Noise) {
    develop_with(Params::of(model), hidden, attributes, role, week, noise);
}

impl Params {
    /// A model's, or in tests the `TL_G`, `TL_D`, `TL_DP`, `TL_A`, `TL_E` and `TL_U`
    /// overrides used to refit it (`diag_development_cohort`, `diag_development_seasons`,
    /// `diag_veterans`).
    pub(crate) fn of(model: u8) -> Self {
        let fitted = if model >= 3 { Self::MODEL_3 } else { Self::FITTED };
        #[cfg(test)]
        {
            let env = |k: &str| std::env::var(k).ok().and_then(|v| v.parse::<f64>().ok());
            let f = fitted;
            if ["TL_G", "TL_D", "TL_DP", "TL_A", "TL_E", "TL_U", "TL_K"].iter().any(|k| env(k).is_some()) {
                return Self {
                    growth: env("TL_G").unwrap_or(f.growth),
                    decline: env("TL_D").unwrap_or(f.decline),
                    decline_physical: env("TL_DP").unwrap_or(f.decline_physical),
                    later: env("TL_A").unwrap_or(f.later),
                    earlier: env("TL_E").unwrap_or(f.earlier),
                    unit: env("TL_U").unwrap_or(f.unit),
                    regress: env("TL_K").unwrap_or(f.regress),
                };
            }
        }
        fitted
    }
}

pub fn develop_with(
    params: Params, hidden: &Simulated, attributes: &mut Attributes, role: Pos, week: &Week,
    noise: Noise,
) {
    let noise = match noise {
        Noise::Off => None,
        Noise::Seeded { seed, person, week } => {
            Some(WorldRng::new(seed).stream(PEOPLE, person.0, week, NOISE))
        }
    };
    let cx = Context { params, hidden, role, week, noise, gtrait: gtrait(hidden), dtrait: dtrait(hidden) };
    cx.domain(Domain::Technical, &mut attributes.tech, &hidden.technical);
    cx.domain(Domain::Mental, &mut attributes.mental, &hidden.mental);
    cx.domain(Domain::Physical, &mut attributes.phys, &hidden.physical);
    if let (Some(values), Some(growth)) = (attributes.gk.as_mut(), hidden.keeping.as_ref()) {
        cx.domain(Domain::Keeping, values, growth);
    }
}

/// A role-weighted ability for development checks: the domain means weighted for
/// outfielders (technique 0.4, mental 0.35, physical 0.25) or keepers (keeping 0.6,
/// mental 0.25, physical 0.15). Not an engine or scouting reading.
pub fn ability(attributes: &Attributes) -> f64 {
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let (t, m, p) = (mean(&attributes.tech), mean(&attributes.mental), mean(&attributes.phys));
    match &attributes.gk {
        Some(g) => 0.6 * mean(g) + 0.25 * m + 0.15 * p,
        None => 0.4 * t + 0.35 * m + 0.25 * p,
    }
}

/// The same reading at the player's attribute ceilings.
pub fn potential(hidden: &Simulated, attributes: &Attributes) -> f64 {
    let mut ceiling = attributes.clone();
    ceiling.tech = hidden.technical.limits;
    ceiling.mental = hidden.mental.limits;
    ceiling.phys = hidden.physical.limits;
    if let (Some(g), Some(k)) = (ceiling.gk.as_mut(), hidden.keeping.as_ref()) {
        *g = k.limits;
    }
    ability(&ceiling)
}

#[cfg(test)]
mod tests;
