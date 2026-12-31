//! How well known a player is (spec 05 §5.15): recognition, which moves over years, and
//! attention, which is gone in weeks.
//!
//! Both read what the public can see: the level it puts him at, the matches he has played
//! and who watches them, and what he has won. Pure arithmetic: `world::profile` gathers it.
//! Every number is a *prior* from the spec unless it says where it was fitted.

use serde::Serialize;

/// Days in a year and in a month of the slow clock.
pub const YEAR: f64 = 365.25;
/// Attention halves in this many days, and an honour's weight in this many.
const ATTENTION: f64 = 35.0;
const HONOUR: f64 = 730.0;
/// Recognition goes half way to where it is heading in a year if that is up, in eight
/// months for a player under 23, and in two years if it is down.
const RISING: f64 = 1.0;
const YOUNG_RISING: f64 = 8.0 / 12.0;
const FALLING: f64 = 2.0;
/// The most one match can move attention.
const CAP: f64 = 8.0;

/// How many watch a division, against the top one.
pub fn audience(division: u8) -> f64 {
    match division {
        1 => 1.0,
        2 => 0.45,
        3 => 0.20,
        _ => 0.12,
    }
}

/// Where a player's recognition is heading, 0 to 100: `level` is where the public puts
/// him in z, `watched` his full matches of the last year weighted by their audience, and
/// `honours` the points of what he has won, faded.
///
/// The spec's first two numbers (−3.2 and 0.9) miss its own two examples: they send the
/// star to 37 and the lower-league regular to 5. These two solve for 92 and 12.
pub fn target(level: f64, watched: f64, honours: f64) -> f64 {
    let x = -2.15 + 1.87 * level + 0.8 * libm::log(1.0 + watched / 20.0) + 0.25 * honours;
    100.0 / (1.0 + libm::exp(-x))
}

/// Recognition `years` later on its way to `target`.
pub fn recognise(now: f64, target: f64, years: f64, young: bool) -> f64 {
    let half = match (target > now, young) {
        (true, true) => YOUNG_RISING,
        (true, false) => RISING,
        _ => FALLING,
    };
    now + (1.0 - libm::exp2(-years / half)) * (target - now)
}

/// What an honour won `days` ago still counts.
pub fn faded(points: f64, days: f64) -> f64 {
    points * libm::exp2(-days.max(0.0) / HONOUR)
}

/// Something that got a player talked about: one match, or one award.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Stir {
    /// How long ago, and what it was worth before the audience counted.
    pub days: f64,
    pub base: f64,
    pub audience: f64,
}

/// Attention now. Each match or award counts once however many papers ran it, louder for a
/// player nobody knew, and no match by more than `CAP`.
pub fn attention(stirs: impl IntoIterator<Item = Stir>, recognition: f64) -> f64 {
    let fresh = 1.0 + 0.6 * (1.0 - recognition / 100.0);
    stirs.into_iter()
        .map(|s| (s.base * fresh * s.audience.clamp(0.3, 2.0)).clamp(-CAP, CAP) * libm::exp2(-s.days.max(0.0) / ATTENTION))
        .sum()
}

/// What each thing is worth: a match's goals, a red card, the winner late on, being named
/// the player of the match.
pub fn match_base(goals: u32, sent_off: bool, late_winner: bool, best: bool) -> f64 {
    let goals = if goals >= 3 { 2.0 } else { 0.35 * f64::from(goals) };
    goals + if late_winner { 1.0 } else { 0.0 } + if best { 0.5 } else { 0.0 } - if sent_off { 1.5 } else { 0.0 }
}

/// Where `value` stands in `field`, 0 to 100, counting half of those level with it.
pub fn percentile(value: f64, field: &[f64]) -> f64 {
    let below = field.iter().filter(|x| **x < value).count() as f64;
    let level = field.iter().filter(|x| **x == value).count() as f64;
    100.0 * (below + 0.5 * level) / field.len().max(1) as f64
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The spec's two examples: a star with 38 matches at the top and `u = 2` heads for
    /// about 92, and an unrated regular well down the leagues for about 12.
    #[test]
    fn recognition_heads_where_the_spec_says() {
        // −2.15 + 3.74 + 0.8·ln 2.9 = 2.4418.
        assert!((target(2.0, 38.0, 0.0) - 92.0).abs() < 0.05, "{}", target(2.0, 38.0, 0.0));
        // −2.15 + 0.8·ln(1 + 4.56/20) = −1.9857.
        let regular = target(0.0, 38.0 * audience(4), 0.0);
        assert!((regular - 12.07).abs() < 0.02, "{regular}");
        // Four points of honours move the odds by e.
        let odds = |t: f64| t / (100.0 - t);
        assert!((odds(target(1.0, 30.0, 4.0)) / odds(target(1.0, 30.0, 0.0)) - std::f64::consts::E).abs() < 1e-9);
    }

    /// Halves of the way in the times named, and the same whether it is taken in one step or
    /// twelve: the clock may be read whenever anybody looks.
    #[test]
    fn recognition_keeps_its_half_lives_however_it_is_stepped() {
        assert!((recognise(20.0, 60.0, 1.0, false) - 40.0).abs() < 1e-12);
        assert!((recognise(20.0, 60.0, 8.0 / 12.0, true) - 40.0).abs() < 1e-12);
        assert!((recognise(60.0, 20.0, 2.0, false) - 40.0).abs() < 1e-12);
        let mut r = 20.0;
        for _ in 0..12 {
            r = recognise(r, 60.0, 1.0 / 12.0, false);
        }
        assert!((r - 40.0).abs() < 1e-9);
        assert_eq!(recognise(33.0, 33.0, 5.0, true), 33.0);
    }

    #[test]
    fn attention_fades_and_one_match_is_bounded() {
        let hat_trick = Stir { days: 0.0, base: match_base(3, false, false, false), audience: 1.0 };
        assert!((attention([hat_trick], 100.0) - 2.0).abs() < 1e-12);
        assert!((attention([hat_trick], 0.0) - 3.2).abs() < 1e-12, "louder for an unknown");
        assert!((attention([Stir { days: 35.0, ..hat_trick }], 100.0) - 1.0).abs() < 1e-12);
        assert_eq!(attention([Stir { base: 50.0, ..hat_trick }], 0.0), 8.0);
        assert_eq!(attention([Stir { base: -50.0, ..hat_trick }], 0.0), -8.0);
        assert_eq!(match_base(0, true, false, false), -1.5);
    }

    /// Mid-rank: the percentiles of a whole field average 50 whatever its ties.
    #[test]
    fn percentiles_average_fifty() {
        for field in [vec![1.0, 2.0, 3.0, 4.0], vec![5.0; 7], vec![1.0, 1.0, 2.0, 9.0, 9.0, 9.0]] {
            let mean = field.iter().map(|&x| percentile(x, &field)).sum::<f64>() / field.len() as f64;
            assert!((mean - 50.0).abs() < 1e-9);
        }
        assert_eq!(percentile(4.0, &[1.0, 2.0, 3.0, 4.0]), 87.5);
    }
}
