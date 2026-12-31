use super::*;
use crate::hidden::Traits;

fn neutral() -> Traits {
    Traits {
        professionalism: 0.5, determination: 0.5, ambition: 0.5, loyalty: 0.5, pressure: 0.5,
        big_match: 0.5, temperament: 0.5, consistency: 0.5, adaptability: 0.5,
        leadership: 0.5, versatility: 0.5, teamwork: 0.5, sportsmanship: 0.5,
    }
}

fn flat<const N: usize>(limit: f64) -> Growth<N> {
    Growth { peak_shift: 0.0, ceiling: limit, limits: [limit; N] }
}

/// A neutral record: no maturation offset, peak shifts or trait leans, unit volatility.
fn hidden(tech: f64, mental: f64, phys: f64) -> Simulated {
    Simulated {
        age: Some(18.0),
        maturation: 0.0,
        technical: flat(tech),
        mental: flat(mental),
        physical: flat(phys),
        keeping: None,
        traits: neutral(),
        susceptibility: 1.0,
        recovery_rate: 1.0,
        volatility: 1.0,
    }
}

fn player(tech: f64, mental: f64, phys: f64) -> Attributes {
    let world = crate::World::new_premier_league(1, crate::TeamId(101), crate::v2::career::MatchEngine::V2)
        .unwrap();
    let mut a = world.squad_attributes(Some("ARS")).unwrap()
        .into_iter().find(|p| p.primary == Pos::CM).unwrap().attributes;
    a.tech = [tech; 12];
    a.mental = [mental; 11];
    a.phys = [phys; 8];
    a
}

/// A year at spec 04's priors, which its worked examples are stated at.
fn year(h: &Simulated, a: &mut Attributes, role: Pos, week: Week) {
    for _ in 0..52 {
        develop_with(Params::PRIOR, h, a, role, &week, Noise::Off);
    }
}

#[test]
fn weekly_conversion_closes_the_annual_share_exactly() {
    for r in [0.0, 0.01, 0.1208, 0.25, 0.5999] {
        assert!((1.0 - libm::pow(1.0 - weekly(r), 52.0) - r).abs() < 1e-6);
    }
    assert!((weekly(0.1208) - 0.00247).abs() < 1e-5);
}

#[test]
fn worked_examples_reproduce_to_a_hundredth() {
    // Reserve teenager: 18.5 mid-year, Q 0.95, E 0.10. Technical H 1.2, physical H 1.0.
    let h = hidden(0.90, 0.90, 0.70);
    let reserve = Week {
        age: 18.5, quality: Quality::uniform(0.95), exposure: 0.10, season: 1.0,
        severe_injuries: 0,
    };
    let mut a = player(-0.30, -0.30, -0.30);
    year(&h, &mut a, Pos::CM, reserve);
    assert!((a.tech[0] + 0.30 - 0.145).abs() < 0.01, "{}", a.tech[0]);
    assert!((a.phys[0] + 0.30 - 0.175).abs() < 0.01, "{}", a.phys[0]);
    let reserve_gain = (a.tech[0] + 0.30, a.phys[0] + 0.30);

    // Loan regular: the same player with E 0.80.
    let mut a = player(-0.30, -0.30, -0.30);
    year(&h, &mut a, Pos::CM, Week { exposure: 0.80, ..reserve });
    assert!((a.tech[0] + 0.30 - 0.225).abs() < 0.01, "{}", a.tech[0]);
    assert!((a.phys[0] + 0.30 - 0.273).abs() < 0.01, "{}", a.phys[0]);
    for (r, l) in [(reserve_gain.0, a.tech[0] + 0.30), (reserve_gain.1, a.phys[0] + 0.30)] {
        assert!(r >= 0.55 * l && r <= 0.7 * l, "reserve {r} loan {l}");
    }

    // Ageing starter: 33.5, CM, Q 0.9. Headroom zero, so only decline acts.
    let h = hidden(0.0, 0.0, 0.0);
    let mut a = player(0.0, 0.0, 0.0);
    let starter = Week { age: 33.5, quality: Quality::uniform(0.9), exposure: 0.8, ..reserve };
    year(&h, &mut a, Pos::CM, starter);
    let drop = |z: f64| -z;
    assert!((drop(a.phys[phys::ACCEL]) - 0.196).abs() < 0.01);
    assert!((drop(a.phys[phys::STAMINA]) - 0.111).abs() < 0.01);
    assert!((drop(a.phys[phys::STRENGTH]) - 0.058).abs() < 0.01);
    assert!((drop(a.tech[0]) - 0.034).abs() < 0.01);
    assert!((drop(a.mental[mental::DECISIONS]) - 0.017).abs() < 0.01);
    assert!(drop(a.phys[phys::ACCEL]) >= 3.0 * drop(a.tech[0]));
    let all = a.tech.iter().chain(&a.mental).chain(&a.phys);
    assert!(all.clone().all(|z| -z <= 0.35));
}

#[test]
fn unused_teenagers_still_grow_from_training() {
    for age in [16.0, 17.0, 18.0, 19.0, 20.0, 21.0] {
        let h = hidden(0.9, 0.9, 0.9);
        let mut a = player(0.0, 0.0, 0.0);
        let before = ability(&a);
        let week = Week {
            age, quality: Quality::uniform(0.95), exposure: 0.0, season: 1.0, severe_injuries: 0,
        };
        year(&h, &mut a, Pos::CM, week);
        assert!(ability(&a) > before, "age {age}");
    }
}

#[test]
fn identical_inputs_develop_identically_and_noise_is_seeded() {
    let h = hidden(0.9, 0.9, 0.9);
    let week = Week {
        age: 19.0, quality: Quality::uniform(0.9), exposure: 0.5, season: 1.1, severe_injuries: 0,
    };
    let run = |seed| {
        let mut a = player(0.0, 0.0, 0.0);
        for w in 0..52 {
            develop(2, &h, &mut a, Pos::CM, &week, Noise::Seeded { seed, person: PersonId(7), week: w });
        }
        a
    };
    assert_eq!(run(3), run(3));
    assert_ne!(run(3), run(4));
    // Noise never makes a new ceiling.
    let a = run(3);
    assert!(a.tech.iter().all(|z| *z <= 0.9 + NOISE_ROOM));
}

#[test]
fn exposure_is_about_point_eight_for_a_regular_starter() {
    // A full match every week for six months.
    let regular = (0..26).map(|k| Minutes {
        days_ago: 7.0 * f64::from(k), minutes: 90.0, relevance: 1.0, level: 1.0,
    });
    let e = exposure(regular);
    assert!((0.78..0.88).contains(&e), "{e}");
    let farmed = (0..26).map(|k| Minutes {
        days_ago: 7.0 * f64::from(k), minutes: 90.0, relevance: 1.0,
        level: opposition_factor(-1.5, 0.5),
    });
    // Half the weight against much weaker sides; exposure saturates, so E falls by 0.24.
    assert!(exposure(farmed) < e - 0.2);
    assert_eq!(exposure(std::iter::empty()), 0.0);
}

#[test]
fn season_factors_are_seeded_and_centred() {
    let n = 4000;
    let mut log_sum = 0.0;
    for p in 0..n {
        let phi = season_factor(5, PersonId(p), 3, 25.0);
        assert_eq!(phi, season_factor(5, PersonId(p), 3, 25.0));
        log_sum += libm::log(phi);
    }
    assert!((log_sum / n as f64).abs() < 0.02);
}

/// Spec 04 §5.3-§5.4's cohort targets for a cohort of 18-year-olds who become regular
/// starters (Q 0.9, E 0.8), on the generated squads' attributes. `N` worlds (default 1,
/// about 600 players). Prints the age curve, the realised peak against age-18 ability,
/// the share of headroom closed by 27 and the share reaching 95% of potential on EA's
/// overall scale (mean 66.2, SD 6.73 over the user's 17,849 men; one attribute z is
/// 1/0.45 EA z at the generated level spread). `TL_G`, `TL_D` and `TL_A` set growth,
/// decline and the midpoint shift instead of `Params::FITTED`.
#[test]
#[ignore = "diagnostic: development cohort calibration"]
fn diag_development_cohort() {
    let params = Params::of(std::env::var("MODEL").ok().and_then(|v| v.parse().ok()).unwrap_or(3));
    let report = cohort(params, std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(1), 18.0);
    eprintln!("{report}");
    let report24 = cohort(params, 1, 24.0);
    eprintln!("from 24: {report24}");
}

#[test]
fn fitted_development_follows_the_age_bands() {
    for model in [2, 3] {
        let c = cohort(Params::of(model), 1, 18.0);
        for (lo, hi, mean, min, max) in c.bands() {
            assert!((min..=max).contains(&mean), "model {model}, ages {lo}-{hi}: {mean:+.2} display");
        }
        assert!((0.72..=0.88).contains(&c.closed_by_27), "{}", c.closed_by_27);
        if model == 2 {
            assert!((0.39..=0.59).contains(&c.reach_95), "{}", c.reach_95);
        }
    }
}

/// The unit is only a unit: without noise, a player with 0.6 of the headroom grows and
/// falls by exactly 0.6 of what he would have on the same curves.
#[test]
fn the_unit_scales_growth_and_decline_alike() {
    for (age, role) in [(18.0, Pos::CM), (23.0, Pos::ST), (29.0, Pos::CB), (34.0, Pos::GK)] {
        let mut a = player(0.3, -0.2, 0.1);
        if role == Pos::GK {
            a.gk = Some([0.2; 9]);
        }
        let (mut b, before) = (a.clone(), a.clone());
        let whole = Simulated::draw(5, PersonId(9), Some(age), role, &a);
        let mut part = whole.clone();
        let unit = Params::MODEL_3.unit;
        part.in_units(&a, unit);
        for w in 0..104 {
            let week = Week { age: age + f64::from(w) / 52.0, quality: Quality::uniform(0.9), exposure: 0.6, season: 1.1, severe_injuries: 1 };
            develop_with(Params::FITTED, &whole, &mut a, role, &week, Noise::Off);
            develop_with(Params { unit, ..Params::FITTED }, &part, &mut b, role, &week, Noise::Off);
        }
        for k in 0..40 {
            let (Some(x), Some(y), Some(z)) = (a.get(k), b.get(k), before.get(k)) else { continue };
            assert!((unit * (x - z) - (y - z)).abs() < 1e-9, "{role:?} {k}: {x} {y} from {z}");
        }
    }
}

#[derive(Default)]
struct Cohort {
    /// Mean change in ability by age, from each birthday to the next.
    changes: BTreeMapF,
    peak_gain: f64,
    closed_by_27: f64,
    reach_95: f64,
    players: usize,
    /// The attribute z that three points of ability are: by models 1 and 2's account 1, and
    /// in the engine and model 3 0.45.
    unit: f64,
}

type BTreeMapF = std::collections::BTreeMap<u32, (f64, usize)>;

/// Spec 04 §5.4's targets: mean yearly change in ability for regular starters, display
/// points, by age band (the change from each birthday in the band to the next).
const BANDS: [(u32, u32, f64, f64); 6] = [
    (18, 20, 0.7, 1.2),
    (21, 23, 0.3, 0.6),
    (24, 27, -0.1, 0.2),
    (28, 30, -0.4, -0.2),
    (31, 33, -0.7, -0.4),
    (34, 34, -1.0, -0.6),
];

impl Cohort {
    /// Each band's mean change in display points, with its target range.
    fn bands(&self) -> Vec<(u32, u32, f64, f64, f64)> {
        BANDS.iter().filter_map(|&(lo, hi, min, max)| {
            let (sum, n) = self.changes.range(lo..=hi)
                .fold((0.0, 0), |(s, n), (_, (sum, k))| (s + sum, n + k));
            (n > 0).then(|| (lo, hi, 3.0 * sum / n as f64 / self.unit, min, max))
        }).collect()
    }
}

impl std::fmt::Display for Cohort {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        writeln!(f, "{} players", self.players)?;
        for (age, (sum, n)) in &self.changes {
            writeln!(f, "  {age:>2}->{:<2} {:+.3} z ({:+.2} display)", age + 1,
                sum / *n as f64, 3.0 * sum / *n as f64 / self.unit)?;
        }
        for (lo, hi, mean, min, max) in self.bands() {
            let ok = if (min..=max).contains(&mean) { "ok" } else { "MISS" };
            writeln!(f, "  ages {lo}-{hi}: {mean:+.2} display (target {min:+.1} to {max:+.1}) {ok}")?;
        }
        write!(f, "  realised peak minus start {:+.3} z | median headroom closed by 27 {:.2} | \
            reach 95% of potential {:.3}", self.peak_gain, self.closed_by_27, self.reach_95)
    }
}

fn cohort(params: Params, worlds: u64, start: f64) -> Cohort {
    use rayon::prelude::*;
    // Generated players sit at a level spread of 0.45 attribute z per EA z (spec 04 §5.1).
    let overall = |z: f64| 66.2 + 6.73 * z / 0.45;
    let quality = Quality::uniform(0.9);
    let rows: Vec<(Vec<f64>, f64, f64)> = (1..=worlds)
        .flat_map(|seed| {
            let world = crate::World::new_premier_league(
                seed, crate::TeamId(101), crate::v2::career::MatchEngine::V2,
            ).unwrap();
            crate::premier_league_clubs().unwrap().into_iter()
                .flat_map(|club| world.squad_attributes(Some(&club.code)).unwrap())
                .map(|p| (seed, p))
                .collect::<Vec<_>>()
        })
        .collect::<Vec<_>>()
        .into_par_iter()
        .map(|(seed, p)| {
            let mut h = Simulated::draw(seed, p.id, Some(start), p.primary, &p.attributes);
            h.in_units(&p.attributes, params.unit);
            let mut a = p.attributes.clone();
            let mut by_birthday = vec![ability(&a)];
            let potential = potential(&h, &a);
            let mut age = start;
            for season in 0..(35.0 - start) as u32 {
                let phi = season_factor(seed, p.id, season, age);
                for w in 0..52 {
                    let week = Week {
                        age: age + (f64::from(w) + 0.5) / 52.0, quality, exposure: 0.8,
                        season: phi, severe_injuries: 0,
                    };
                    let index = u64::from(season) * 52 + w as u64;
                    develop_with(params, &h, &mut a, p.primary, &week,
                        Noise::Seeded { seed, person: p.id, week: index });
                }
                age += 1.0;
                by_birthday.push(ability(&a));
            }
            (by_birthday, potential, overall(potential))
        })
        .collect();
    let mut c = Cohort { players: rows.len(), unit: if params.unit == 1.0 { 1.0 } else { crate::v2::skills::BASE_SPREAD }, ..Cohort::default() };
    let mut closed = Vec::new();
    for (curve, potential, potential_overall) in &rows {
        for (k, pair) in curve.windows(2).enumerate() {
            let e = c.changes.entry(start as u32 + k as u32).or_default();
            e.0 += pair[1] - pair[0];
            e.1 += 1;
        }
        let mut sorted = curve.clone();
        sorted.sort_by(|a, b| b.total_cmp(a));
        let peak = sorted[..3].iter().sum::<f64>() / 3.0;
        c.peak_gain += peak - curve[0];
        if overall(peak) >= 0.95 * potential_overall {
            c.reach_95 += 1.0;
        }
        if start < 27.0 && potential - curve[0] > 0.05 {
            let at27 = curve[(27.0 - start) as usize];
            closed.push((at27 - curve[0]) / (potential - curve[0]));
        }
    }
    let n = rows.len() as f64;
    c.peak_gain /= n;
    c.reach_95 /= n;
    closed.sort_by(f64::total_cmp);
    c.closed_by_27 = closed.get(closed.len() / 2).copied().unwrap_or(f64::NAN);
    c
}
