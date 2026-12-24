//! The 3. Liga's capital condition (DFB-Statut 3. Liga, 19 December 2025, economic
//! licensing guidelines, part I section III C.I): a club's net equity at the end of the
//! calendar year against the year before. See
//! [the rule note](../../../../../planning/rules/germany.md).

use chrono::NaiveDate;

use super::{cost, day, need, Figure, Finding, Known, Line, Money, Outcome, Period, RuleError, Standing, Working};
use crate::finance::money::Pence;

const SOURCE: &str = "DFB-Statut 3. Liga, version of 19 December 2025";
const NOT_COVERED: &[&str] = &[
    "the liquidity forecast and its extra reserve (section A)",
    "plan quality, the corrected season result and late papers (C.II, D)",
    "transfers that need the DFB's approval",
];

/// The pack's fixed rate (spec 07 §5.1): a euro is 86 pence.
const fn euros(amount: i64) -> Pence {
    Pence::new(amount * 86)
}

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub season: u16,
    pub source: &'static str,
    /// What negative equity must improve by, in percent.
    pub improve: Figure<u32>,
    /// The share of all costs above which a miss is put down to playing wages, in percent.
    pub wage_share: Figure<u32>,
    pub decided: Figure<NaiveDate>,
    pub appeal_days: Figure<u64>,
}

pub fn rules(season: u16) -> Rules {
    let season = season.max(2026);
    let figure = |value, clause| Figure { value, clause, unverified: None };
    Rules {
        season,
        source: SOURCE,
        improve: figure(5, "C.I.1"),
        wage_share: figure(40, "C.I.4"),
        decided: Figure {
            value: day(i32::from(season) + 1, 3, 10),
            clause: "C.I",
            unverified: Some("the day of the DFB's decision is not in the note: the sim decides with the DFL's part II"),
        },
        appeal_days: Figure { value: 7, clause: "C.I", unverified: Some("the time to appeal is not in the note") },
    }
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    /// Net equity on 31 December of the year before, and of the season's first year.
    pub before: Money,
    pub now: Money,
    pub playing_wages: Money,
    pub all_costs: Money,
    /// Down from the 2. Bundesliga last summer.
    pub relegated: Option<Known<bool>>,
    /// A breach since it came into the division, with no two seasons inside it since.
    pub repeat: Option<Known<bool>>,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Penalty {
    pub fine: Pence,
    pub points: u32,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tested {
    pub working: Working,
    pub penalty: Penalty,
}

/// What the condition asks for and what a miss costs (C.I.4), before the question of
/// whether playing wages caused it. `None` if the club meets it.
fn miss(rules: &Rules, before: Pence, now: Pence, relegated: bool, repeat: bool) -> Option<(Pence, Penalty, &'static str)> {
    let fine = |amount: i64, percent: i64| Penalty { fine: Pence::new(amount * percent / 100), points: 0 };
    let points = |points: u32| Penalty { fine: Pence::ZERO, points };
    let (before, now) = (before.pence(), now.pence());
    if before >= 0 {
        let short = -now;
        if short <= 0 {
            return None;
        }
        let penalty = match (repeat, relegated) {
            (true, _) => points(1),
            (false, true) if short <= euros(1_000_000).pence() => {
                Penalty { fine: fine(short, 10).fine.min(euros(100_000)), points: 0 }
            }
            (false, _) => fine(short, 20),
        };
        return Some((Pence::new(short), penalty, if repeat { "C.I.4.5" } else { "C.I.4.2-3" }));
    }
    let change = now - before;
    let worse = Pence::new((-change).max(0));
    let step = |limits: [i64; 2]| 1 + limits.iter().filter(|&&l| worse > euros(l)).count() as u32;
    if relegated && !repeat {
        // It need only hold its equity.
        if change >= 0 {
            return None;
        }
        let penalty = if worse <= euros(500_000) { fine(worse.pence(), 20) } else { points(step([750_000, 1_000_000])) };
        return Some((worse, penalty, "C.I.4.1, relegated"));
    }
    let asked = -before * i64::from(rules.improve.value) / 100;
    if change >= asked {
        return None;
    }
    let missed = asked - change;
    let penalty = if change >= 0 {
        fine(missed, if repeat { 20 } else { 10 })
    } else {
        points(step([500_000, 1_000_000]) + u32::from(repeat))
    };
    Some((Pence::new(missed), penalty, if repeat { "C.I.4.4" } else { "C.I.4.1" }))
}

pub fn test(rules: &Rules, inputs: &Inputs) -> Result<Tested, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let before = *need("net equity a year before", &inputs.before, at)?;
    let now = *need("net equity", &inputs.now, at)?;
    lines.push(Line::new("net equity a year before", before, "C.I"));
    lines.push(Line::new("net equity", now, "C.I"));
    let wages = cost(&mut lines, "playing wages", &inputs.playing_wages, at, "C.I.4")?;
    let costs = cost(&mut lines, "all costs", &inputs.all_costs, at, "C.I.4")?;
    let relegated = *need("last season's division", &inputs.relegated, at)?;
    let repeat = *need("earlier breaches", &inputs.repeat, at)?;
    let tied = i128::from(wages.pence()) * 100 > i128::from(costs.pence()) * i128::from(rules.wage_share.value);

    let (finding, penalty, reason) = match miss(rules, before, now, relegated, repeat) {
        None => (Finding::Within, Penalty::default(), "meets the capital condition".to_string()),
        Some((over, _, clause)) if !tied => (
            Finding::Over { by: over },
            Penalty::default(),
            format!("misses it by {over} ({clause}), but not through playing wages: no penalty"),
        ),
        Some((over, penalty, clause)) => {
            let reason = if penalty.points > 0 {
                format!("misses it by {over} ({clause}): {} point(s)", penalty.points)
            } else {
                format!("misses it by {over} ({clause}): a fine of {}", penalty.fine)
            };
            let mut line = Line::new("fine", penalty.fine, "C.I.4");
            line.counted = false;
            lines.push(line);
            let finding = match penalty.points {
                0 => Finding::Over { by: over },
                points => Finding::Points { over, points: u64::from(points) },
            };
            (finding, penalty, reason)
        }
    };
    let year = i32::from(rules.season);
    let working = Working {
        source: rules.source,
        season: rules.season,
        assessed: at,
        periods: vec![Period { name: "equity", from: day(year - 1, 12, 31), to: day(year, 12, 31) }],
        lines,
        ratio: None,
        thresholds: Vec::new(),
        outcome: Outcome::new(inputs.standing, finding),
        reason,
        not_covered: NOT_COVERED,
    };
    Ok(Tested { working, penalty })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: NaiveDate = day(2027, 3, 10);

    /// Equity before and after in thousands of euros.
    fn run(before: i64, now: i64, relegated: bool, repeat: bool) -> Penalty {
        let known = |k: i64| Some(Known { value: euros(k * 1_000), known_on: ON });
        let flag = |value| Some(Known { value, known_on: ON });
        let inputs = Inputs {
            assessed: ON,
            standing: Standing::Estimate,
            before: known(before),
            now: known(now),
            playing_wages: known(41),
            all_costs: known(100),
            relegated: flag(relegated),
            repeat: flag(repeat),
        };
        let tested = test(&rules(2026), &inputs).unwrap();
        // The same miss without the wages behind it costs nothing.
        let calm = test(&rules(2026), &Inputs { playing_wages: known(40), ..inputs }).unwrap();
        assert_eq!(calm.penalty, Penalty::default());
        tested.penalty
    }

    fn fine(thousands: i64) -> Penalty {
        Penalty { fine: euros(thousands * 1_000), points: 0 }
    }

    fn points(points: u32) -> Penalty {
        Penalty { fine: Pence::ZERO, points }
    }

    /// The statute's table by hand. Equity of −€10m must improve by €0.5m.
    #[test]
    fn a_staying_club_must_improve_negative_equity_by_a_twentieth() {
        assert_eq!(run(-10_000, -9_500, false, false), Penalty::default());
        // €0.3m short of it: 10% the first time, 20% after.
        assert_eq!(run(-10_000, -9_800, false, false), fine(30));
        assert_eq!(run(-10_000, -9_800, false, true), fine(60));
        for (now, first, again) in [(-10_500, 1, 2), (-10_501, 2, 3), (-11_000, 2, 3), (-11_001, 3, 4)] {
            assert_eq!(run(-10_000, now, false, false), points(first), "{now}");
            assert_eq!(run(-10_000, now, false, true), points(again), "{now}");
        }
    }

    #[test]
    fn a_relegated_club_must_only_hold_its_equity() {
        assert_eq!(run(-10_000, -10_000, true, false), Penalty::default());
        assert_eq!(run(-10_000, -10_500, true, false), fine(100));
        for (now, off) in [(-10_501, 1), (-10_750, 1), (-10_751, 2), (-11_000, 2), (-11_001, 3)] {
            assert_eq!(run(-10_000, now, true, false), points(off), "{now}");
        }
    }

    #[test]
    fn positive_equity_must_stay_positive() {
        assert_eq!(run(1_000, 0, false, false), Penalty::default());
        assert_eq!(run(1_000, -2_000, false, false), fine(400));
        // Relegated: 10% of up to €1m, then 20%.
        assert_eq!(run(1_000, -1_000, true, false), fine(100));
        assert_eq!(run(1_000, -2_000, true, false), fine(400));
        assert_eq!(run(1_000, -2_000, false, true), points(1));
    }

    /// Whatever it starts from, ending the year with less equity never costs a club less.
    #[test]
    fn less_equity_never_costs_less() {
        for before in [-20_000, -3_000, -1, 0, 5_000] {
            for (relegated, repeat) in [(false, false), (true, false), (false, true)] {
                let mut last = Penalty::default();
                for now in (-26_000..=6_000).rev().step_by(50) {
                    let at = run(before, now, relegated, repeat);
                    assert!((at.points, at.fine) >= (last.points, last.fine), "{before} {now}");
                    last = at;
                }
            }
        }
    }
}
