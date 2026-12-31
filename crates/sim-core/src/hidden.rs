//! Simulated development and personality (spec 04 §§5.2–5.3). Private save data.
//! No part of this record is a staff observation or a claim about a real person.

use serde::{Deserialize, Serialize};

use crate::{
    PersonId, attributes::{Attributes, phys}, engine::standard_normal, positions::Pos,
    rng::{Stream, WorldRng},
};

pub(crate) const PEOPLE: u16 = 0x0406;
const CEILING: u16 = 2;
const MATURATION: u16 = 3;
const TRAITS: u16 = 4;

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub struct Simulated {
    /// Years at the fresh start. Missing ages use the age-25 prior only for this draw.
    pub(crate) age: Option<f64>,
    pub(crate) maturation: f64,
    pub(crate) technical: Growth<12>,
    pub(crate) mental: Growth<11>,
    pub(crate) physical: Growth<8>,
    pub(crate) keeping: Option<Growth<9>>,
    pub(crate) traits: Traits,
    pub(crate) susceptibility: f64,
    pub(crate) recovery_rate: f64,
    pub(crate) volatility: f64,
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
#[serde(bound(serialize = "[f64; N]: Serialize", deserialize = "[f64; N]: Deserialize<'de>"))]
pub(crate) struct Growth<const N: usize> {
    pub(crate) peak_shift: f64,
    pub(crate) ceiling: f64,
    pub(crate) limits: [f64; N],
}

#[derive(Clone, Debug, Deserialize, PartialEq, Serialize)]
pub(crate) struct Traits {
    pub(crate) professionalism: f64,
    pub(crate) determination: f64,
    pub(crate) ambition: f64,
    pub(crate) loyalty: f64,
    pub(crate) pressure: f64,
    pub(crate) big_match: f64,
    pub(crate) temperament: f64,
    pub(crate) consistency: f64,
    pub(crate) adaptability: f64,
    pub(crate) leadership: f64,
    pub(crate) versatility: f64,
    pub(crate) teamwork: f64,
    pub(crate) sportsmanship: f64,
}

// Only permitted priors. The RNG key is an opaque person ID, independent of labels.
struct TraitPriorInput {
    age: f64,
    role: Pos,
}

pub(crate) fn normal(stream: Stream, index: u32) -> f64 {
    standard_normal(stream.draw(2 * index), stream.draw(2 * index + 1))
}

/// A leadership in z among players: `personality` draws it as a logit whose variance is
/// 0.3² + 0.4² + 0.6² + 0.3² + 0.45 = 1.15.
pub(crate) fn leadership_z(leadership: f64) -> f64 {
    let p = leadership.clamp(1e-6, 1.0 - 1e-6);
    libm::log(p / (1.0 - p)) / libm::sqrt(1.15)
}

fn personality(input: TraitPriorInput, stream: Stream) -> Traits {
    let TraitPriorInput { age, role } = input;
    let [d, s, o, a] = std::array::from_fn(|i| normal(stream, i as u32));
    let draw = |i: u32, beta: f64, [ld, ls, lo, la]: [f64; 4], variance| {
        let x = beta + ld * d + ls * s + lo * o + la * a
            + libm::sqrt(variance) * normal(stream, 4 + i);
        1.0 / (1.0 + libm::exp(-x))
    };
    let striker = matches!(role, Pos::ST | Pos::CF);
    let ambition = if striker { 0.15 } else { 0.0 } - 0.04 * (age - 28.0).max(0.0);
    let pressure = if role == Pos::GK { 0.25 } else { 0.0 };
    let leadership = if role == Pos::CB { 0.15 } else { 0.0 };
    Traits {
        professionalism: draw(0, (0.04 * (age - 25.0)).min(0.35), [0.9, 0.2, 0.1, 0.0], 0.35),
        determination: draw(1, 0.0, [0.8, 0.2, 0.0, 0.3], 0.4),
        ambition: draw(2, ambition, [0.1, 0.0, -0.1, 0.9], 0.3),
        loyalty: draw(3, 0.0, [0.2, 0.1, 0.5, -0.6], 0.4),
        pressure: draw(4, pressure, [0.0, 0.9, 0.1, 0.2], 0.35),
        big_match: draw(5, 0.0, [0.1, 0.5, 0.0, 0.5], 0.55),
        temperament: draw(6, 0.03 * (age.min(30.0) - 25.0), [0.3, 0.8, 0.1, -0.1], 0.35),
        consistency: draw(7, 0.0, [0.5, 0.5, 0.0, 0.0], 0.6),
        adaptability: draw(8, 0.0, [0.2, 0.2, 0.8, 0.0], 0.35),
        leadership: draw(9, leadership, [0.3, 0.4, 0.6, 0.3], 0.45),
        versatility: draw(10, 0.0, [0.1, 0.0, 0.3, 0.0], 0.8),
        teamwork: draw(11, 0.0, [0.4, 0.2, 0.7, -0.2], 0.45),
        sportsmanship: draw(12, 0.0, [0.3, 0.5, 0.2, -0.2], 0.5),
    }
}

/// Spec 04 §5.3's expected headroom is a prior to be fitted with development. With
/// `development::Params::FITTED`, 1.25 times the knots lets an 18-year-old cohort of
/// regular starters follow §5.4's age bands, close 0.80 of its headroom by 27 and reach
/// 95% of potential about half the time (`diag_development_cohort`).
pub(crate) const HEADROOM_FIT: f64 = 1.25;

fn headroom(age: f64) -> f64 {
    let knots = [1.0, 0.80, 0.55, 0.30, 0.12, 0.04, 0.0];
    let t = ((age - 17.0) / 2.0).clamp(0.0, 6.0);
    let i = (t as usize).min(5);
    knots[i] + (t - i as f64) * (knots[i + 1] - knots[i])
}

fn growth<const N: usize>(
    current: &[f64; N], domain: u32, age: f64, stream: Stream,
) -> Growth<N> {
    // One shared normal supplies correlation 0.5. No potential column in the
    // current import, so the residual SD is 0.70 and the signal is zero.
    let base = 1 + domain * 16;
    let noise = (normal(stream, 0) + normal(stream, base)) * std::f64::consts::FRAC_1_SQRT_2;
    let mean = |v: &[f64; N]| v.iter().sum::<f64>() / N as f64;
    let ceiling = mean(current)
        + libm::log1p(libm::exp(HEADROOM_FIT * headroom(age) + 0.70 * noise));
    let offsets = std::array::from_fn(|i| 0.15 * normal(stream, base + 2 + i as u32));
    let centre = mean(&offsets);
    let limits = std::array::from_fn(|i| current[i].max(ceiling + offsets[i] - centre));
    Growth { peak_shift: 1.5 * normal(stream, base + 1), ceiling, limits }
}

/// A player's hidden injury susceptibility (spec 04 §5.10), the draw `Simulated::draw`
/// makes: `exp(0.35·ξ − 0.0613)`, mean 1, top decile about 1.5×.
pub(crate) fn susceptibility(seed: u64, person: PersonId) -> f64 {
    let rng = WorldRng::new(seed);
    libm::exp(0.35 * normal(rng.stream(PEOPLE, person.0, 1, TRAITS), 17) - 0.0613)
}

/// A player's hidden personality (spec 04 §5.2), the draw `Simulated::draw` makes, for
/// players without stored traits.
pub(crate) fn traits(seed: u64, person: PersonId, age: f64, role: Pos) -> Traits {
    let rng = WorldRng::new(seed);
    personality(TraitPriorInput { age, role }, rng.stream(PEOPLE, person.0, 1, TRAITS))
}

impl Simulated {
    /// The headroom drawn above `attrs` in the attributes' own units
    /// (`development::Params::unit`).
    pub(crate) fn in_units(&mut self, attrs: &Attributes, unit: f64) {
        fn scale<const N: usize>(growth: &mut Growth<N>, values: &[f64; N], unit: f64) {
            let mean = values.iter().sum::<f64>() / N as f64;
            growth.ceiling = mean + unit * (growth.ceiling - mean);
            for (limit, value) in growth.limits.iter_mut().zip(values) {
                *limit = value + unit * (*limit - value);
            }
        }
        scale(&mut self.technical, &attrs.tech, unit);
        scale(&mut self.mental, &attrs.mental, unit);
        scale(&mut self.physical, &attrs.phys, unit);
        if let (Some(growth), Some(gk)) = (&mut self.keeping, &attrs.gk) {
            scale(growth, gk, unit);
        }
    }

    /// Every ceiling `by` attribute z higher, but none under what he can do already.
    pub(crate) fn lift(&mut self, attrs: &Attributes, by: f64) {
        fn shift<const N: usize>(growth: &mut Growth<N>, values: &[f64; N], by: f64) {
            growth.ceiling += by;
            for (limit, value) in growth.limits.iter_mut().zip(values) {
                *limit = (*limit + by).max(*value);
            }
        }
        shift(&mut self.technical, &attrs.tech, by);
        shift(&mut self.mental, &attrs.mental, by);
        shift(&mut self.physical, &attrs.phys, by);
        if let (Some(growth), Some(gk)) = (&mut self.keeping, &attrs.gk) {
            shift(growth, gk, by);
        }
    }

    pub fn draw(
        seed: u64, person: PersonId, age: Option<f64>, role: Pos, attrs: &Attributes,
    ) -> Self {
        let rng = WorldRng::new(seed);
        // A separate event from positional familiarity and EA attribute draws.
        let stream = |kind| rng.stream(PEOPLE, person.0, 1, kind);
        let ceilings = stream(CEILING);
        let maturation = (0..).map(|n| normal(stream(MATURATION), n))
            .find(|m| m.abs() <= 2.5).unwrap();
        let years = age.unwrap_or(25.0);
        let input = TraitPriorInput { age: years, role };
        let traits = stream(TRAITS);
        let stamina = attrs.phys[phys::STAMINA];
        Self {
            age,
            maturation,
            technical: growth(&attrs.tech, 0, years, ceilings),
            mental: growth(&attrs.mental, 1, years, ceilings),
            physical: growth(&attrs.phys, 2, years, ceilings),
            keeping: attrs.gk.as_ref().map(|gk| growth(gk, 3, years - 2.0, ceilings)),
            traits: personality(input, traits),
            susceptibility: libm::exp(0.35 * normal(traits, 17) - 0.0613),
            recovery_rate: libm::exp(0.18 * normal(traits, 18) + 0.12 * stamina - 0.016),
            volatility: libm::exp(0.2 * normal(traits, 19)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TeamId, World, v2::career::MatchEngine};

    #[test]
    fn headroom_has_the_age_knots_and_keeper_delay() {
        assert_eq!(headroom(15.0), 1.0);
        assert_eq!(headroom(21.0), 0.55);
        assert!((headroom(24.0) - 0.21).abs() < 1e-12);
        assert!(headroom(29.0).abs() < 1e-12);
        assert_eq!(headroom(35.0), 0.0);
        let stream = WorldRng::new(14).stream(PEOPLE, 10, 1, CEILING);
        assert!(growth(&[0.0; 9], 3, 21.0, stream).ceiling
            > growth(&[0.0; 9], 3, 23.0, stream).ceiling);
    }

    #[test]
    fn labels_and_appearance_cannot_influence_personality() {
        let world = World::new_premier_league(7, TeamId(101), MatchEngine::V2).unwrap();
        let mut players = world.squad_attributes(None).unwrap();
        let draw = |p: &crate::PlayerAttributes| {
            Simulated::draw(7, p.id, Some(19.0), p.primary, &p.attributes)
        };
        let mut before = std::collections::BTreeMap::new();
        for p in &players {
            let hidden = draw(p);
            assert!(hidden.maturation.abs() <= 2.5);
            assert_eq!(hidden.keeping.is_some(), p.primary == Pos::GK);
            for (a, limit) in p.attributes.tech.iter().zip(hidden.technical.limits) {
                assert!(limit >= *a);
            }
            before.insert(p.id, hidden);
        }
        let names: Vec<_> = players.iter().map(|p| p.name.clone()).collect();
        players.reverse();
        for (p, name) in players.iter_mut().zip(names) {
            p.name = name;
            p.attributes.height_z += 1.0;
            p.attributes.weight_kg -= 10.0;
            assert_eq!(draw(p), before[&p.id]);
            assert_ne!(draw(p), Simulated::draw(8, p.id, Some(19.0), p.primary, &p.attributes));
        }
    }

    #[test]
    fn shared_factors_correlate_effort_and_determination_but_not_every_trait() {
        let rng = WorldRng::new(18);
        let mut effort = 0.0;
        let mut independence = 0.0;
        for id in 0..10_000 {
            let t = personality(
                TraitPriorInput { age: 25.0, role: Pos::CM }, rng.stream(PEOPLE, id, 1, TRAITS),
            );
            effort += (t.determination - 0.5) * (t.professionalism - 0.5);
            independence += (t.ambition - 0.5) * (t.loyalty - 0.5);
        }
        assert!(effort > 0.0 && independence < 0.0);
    }
}
