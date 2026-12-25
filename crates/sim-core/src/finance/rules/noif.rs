//! Italy's economic and financial indicators (NOIF articles 85 and 90, thresholds in
//! C.U. 292/A) and Lega Pro's salary cap. The federation decides what a club may register
//! in the next window from three ratios; Lega Pro limits player pay in Serie C and fines a
//! breach by a formula nobody has published. See
//! [the rule note](../../../../../planning/rules/italy.md).

use std::cmp::Ordering;

use chrono::NaiveDate;

use super::{ceil_pence, cost, floor_pence, need, Figure, Finding, Known, Line, Money, Outcome, Ratio, RuleError, Standing,
    Threshold, Working, WHOLE};
use crate::finance::money::Pence;

const SOURCE: &str = "NOIF arts. 85 and 90; C.U. 292/A";
const CAP_SOURCE: &str = "Lega Pro's salary cap, as reported on 1 July 2026";
const NOT_COVERED: &[&str] = &[
    "break-even (art. 85 B II): its formula and sanctions were not found",
    "fines for late or missing filings, and the licence's own guarantees",
];
const CAP_NOT_COVERED: &[&str] = &["the limits on one player's pay"];
const CAP_RANGE: &[&str] = &["a money penalty in proportion to the excess, paid into a youth fund"];

/// What a liquidity shortfall grows by if another indicator fails too (licence manual).
const ALSO_OVER_PERCENT: i128 = 115;

/// The indicators a filing is judged on.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// The season the filing falls in.
    pub season: u16,
    /// The most labour may cost, as a share of revenue.
    pub labour: Figure<u32>,
    /// Current assets over current liabilities at least, and debt over revenue at most:
    /// Serie B and C only.
    pub liquidity: Option<Figure<u32>>,
    pub debt: Option<Figure<u32>>,
    /// Italy-eligible players under this age do not count.
    pub young: Figure<u8>,
}

/// The rules a club of `division` files under in `season`, for a window of `governs`: a
/// spring filing decides the next season's summer.
pub fn rules(season: u16, division: u8, governs: u16) -> Rules {
    let figure = |value, clause| Figure { value, clause, unverified: None };
    let later = (governs > 2029).then_some("the order's figures end with 2029/30 and are carried on");
    let ratio = |value, clause| Figure { value, clause, unverified: later };
    let (liquidity, debt, young) = if division == 1 {
        (None, None, figure(23, "art. 85 B, as amended on 24 November 2025"))
    } else {
        let least = match governs {
            ..=2027 => 8_000,
            2028 => 9_000,
            _ => 10_000,
        };
        // The ages are by calendar year: under 23 in 2026, 22 in 2027, 21 from 2028.
        let age = match governs {
            ..=2026 => 23,
            2027 => 22,
            _ => 21,
        };
        (Some(ratio(least, "C.U. 292/A")), Some(ratio(12_000, "C.U. 292/A")), figure(age, "decided on 19 December 2025"))
    };
    Rules { season, labour: ratio(7_000, "C.U. 292/A"), liquidity, debt, young }
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    pub player_wages: Money,
    pub coach_pay: Money,
    pub amortisation: Money,
    pub write_downs: Money,
    pub agent_costs: Money,
    /// The part of all that for Italy-eligible players under the age.
    pub young: Money,
    /// Without transfers.
    pub revenue: Money,
    /// Net player gains and other transfer income, a year on average over three.
    pub transfer_income: Money,
    pub current_assets: Money,
    pub current_liabilities: Money,
    pub debts: Money,
    /// Labour cost and revenue at the last filing, if it was over the threshold.
    pub over_before: Option<Known<Option<(Pence, Pence)>>>,
}

/// What a club may register in the next window.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Measure {
    /// Only what departures in the same window pay for ("saldo zero"), and no raises.
    SelfFunded,
    /// Nobody.
    Barred,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tested {
    pub working: Working,
    pub measure: Option<Measure>,
    /// The new money that lifts the measure; nothing where there is none.
    pub cover: Pence,
}

fn bound(name: &'static str, figure: &Figure<u32>, base: Pence) -> Result<Threshold, RuleError> {
    Ok(Threshold {
        name,
        bps: figure.value,
        limit: floor_pence(i128::from(base.pence()) * i128::from(figure.value))?,
        clause: figure.clause,
        unverified: figure.unverified,
    })
}

/// How far `amount` is over `bps` of `base`, in pence rounded up.
fn past(amount: Pence, bps: u32, base: Pence) -> Result<Pence, RuleError> {
    let over = i128::from(amount.pence()) * i128::from(WHOLE) - i128::from(base.pence()) * i128::from(bps);
    ceil_pence(over.max(0))
}

/// Whether the first ratio is above the second, compared exactly.
fn worse(now: (Pence, Pence), then: (Pence, Pence)) -> bool {
    let cross = |a: Pence, b: Pence| i128::from(a.pence()) * i128::from(b.pence());
    cross(now.0, then.1) > cross(then.0, now.1)
}

pub fn test(rules: &Rules, inputs: &Inputs) -> Result<Tested, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let mut labour = Vec::new();
    for (name, input) in [
        ("player wages", &inputs.player_wages),
        ("coach pay", &inputs.coach_pay),
        ("amortisation", &inputs.amortisation),
        ("write-downs", &inputs.write_downs),
        ("agent costs", &inputs.agent_costs),
    ] {
        labour.push(cost(&mut lines, name, input, at, "art. 85 B")?);
    }
    let young = *need("young Italians", &inputs.young, at)?;
    let all = Pence::sum(labour)?;
    if young.is_negative() || young > all {
        return Err(RuleError::OutOfRange("young Italians"));
    }
    lines.push(Line::new("young Italians, left out", Pence::new(-young.pence()), rules.young.clause));
    let labour = all.checked_sub(young)?;
    let total = |name: &str, amount: Pence| {
        let mut line = Line::new(name, amount, "art. 85 B");
        line.counted = false;
        line
    };
    lines.push(total("labour cost", labour));
    let own = cost(&mut lines, "revenue without transfers", &inputs.revenue, at, "art. 85 B")?;
    let transfers = *need("transfer income", &inputs.transfer_income, at)?;
    lines.push(Line::new("transfer income, averaged", transfers, "art. 85 B"));
    let revenue = Pence::sum([own, transfers])?;
    lines.push(total("revenue", revenue));
    let before = *need("the last filing", &inputs.over_before, at)?;

    let ratio = Ratio::new(labour, revenue);
    let mut thresholds = vec![bound("labour", &rules.labour, revenue)?];
    let labour_over = ratio.is_none_or(|r| r.compare(rules.labour.value) == Ordering::Greater);
    let short = past(labour, rules.labour.value, revenue)?;

    let (finding, measure, cover, reason) = if let (Some(least), Some(most)) = (&rules.liquidity, &rules.debt) {
        let assets = cost(&mut lines, "current assets", &inputs.current_assets, at, "art. 85 B")?;
        let owed = cost(&mut lines, "current liabilities", &inputs.current_liabilities, at, "art. 85 B")?;
        let debts = cost(&mut lines, "debts", &inputs.debts, at, "art. 85 B")?;
        thresholds.push(bound("liquidity", least, owed)?);
        thresholds.push(bound("debt", most, revenue)?);
        // What current assets lack of the least they may be.
        let asked = i128::from(owed.pence()) * i128::from(least.value);
        let lack = ceil_pence((asked - i128::from(assets.pence()) * i128::from(WHOLE)).max(0))?;
        let debt_over = Ratio::new(debts, revenue).map_or(debts.is_positive(), |r| r.compare(most.value) == Ordering::Greater);
        let mut failed: Vec<&str> = Vec::new();
        for (name, fails) in [("liquidity", lack.is_positive()), ("debt", debt_over), ("labour cost", labour_over)] {
            failed.extend(fails.then_some(name));
        }
        if failed.is_empty() {
            (Finding::Within, None, Pence::ZERO, "inside all three indicators".to_string())
        } else if !lack.is_positive() {
            // Article 90 starts from liquidity: the others only make it worse.
            let by = short.max(past(debts, most.value, revenue)?);
            (Finding::Over { by }, None, Pence::ZERO, format!("fails on {}, with its liquidity in order: no measure", failed.join(" and ")))
        } else {
            let also = if failed.len() > 1 { ALSO_OVER_PERCENT } else { 100 };
            let cover = ceil_pence(i128::from(lack.pence()) * also * i128::from(WHOLE) / 100)?;
            let (measure, what) = if failed.len() == 3 {
                (Measure::Barred, "no registrations in the next window (art. 90.8)")
            } else {
                (Measure::SelfFunded, "the next window must pay for itself (art. 90.7)")
            };
            (Finding::Over { by: cover }, Some(measure), cover, format!("fails on {}: {what}", failed.join(" and ")))
        }
    } else if !labour_over {
        (Finding::Within, None, Pence::ZERO, "labour is inside its share of revenue".to_string())
    } else if before.is_some_and(|then| worse((labour, revenue), then)) {
        let reason = format!("over by {short}, and worse than at the last filing: no registrations in the next window (art. 90.4)");
        (Finding::Over { by: short }, Some(Measure::Barred), short, reason)
    } else {
        let reason = format!("over by {short}: the next window must pay for itself (art. 90.4)");
        (Finding::Over { by: short }, Some(Measure::SelfFunded), short, reason)
    };
    let working = Working {
        source: SOURCE,
        season: rules.season,
        assessed: at,
        periods: Vec::new(),
        lines,
        ratio,
        thresholds,
        outcome: Outcome::new(inputs.standing, finding),
        reason,
        not_covered: NOT_COVERED,
    };
    Ok(Tested { working, measure, cover })
}

/// The most Serie C players may be paid, as a share of the value of production.
pub fn cap(season: u16) -> Figure<u32> {
    Figure {
        value: if season <= 2026 { 5_000 } else { 4_500 },
        clause: "Lega Pro, salary cap",
        unverified: Some("the league's own text was not read: the cap is as the press reports it"),
    }
}

#[derive(Clone, Debug)]
pub struct CapInputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    /// Fixed pay, individual bonuses and image rights.
    pub player_pay: Money,
    pub production: Money,
}

/// A breach costs money by a formula that was not found, so it is referred.
pub fn capped(season: u16, inputs: &CapInputs) -> Result<Working, RuleError> {
    let (at, cap) = (inputs.assessed, cap(season));
    let mut lines = Vec::new();
    let pay = cost(&mut lines, "player pay", &inputs.player_pay, at, cap.clause)?;
    let production = cost(&mut lines, "value of production", &inputs.production, at, cap.clause)?;
    let over = past(pay, cap.value, production)?;
    let (finding, reason) = if over.is_positive() {
        (Finding::Referred { over, range: CAP_RANGE }, format!("over the cap by {over}: the league sets a money penalty"))
    } else {
        (Finding::Within, "inside the salary cap".to_string())
    };
    Ok(Working {
        source: CAP_SOURCE,
        season,
        assessed: at,
        periods: Vec::new(),
        lines,
        ratio: Ratio::new(pay, production),
        thresholds: vec![bound("salary cap", &cap, production)?],
        outcome: Outcome::new(inputs.standing, finding),
        reason,
        not_covered: CAP_NOT_COVERED,
    })
}

#[cfg(test)]
mod tests {
    use super::super::day;
    use super::*;

    const ON: NaiveDate = day(2026, 11, 30);

    fn known(millions: i64) -> Money {
        Some(Known { value: Pence::new(millions * 100_000_000), known_on: ON })
    }

    fn m(millions: i64) -> Pence {
        Pence::new(millions * 100_000_000)
    }

    /// Labour in millions, of which `young` is for young Italians, against revenue.
    fn inputs(labour: i64, young: i64, revenue: i64) -> Inputs {
        Inputs {
            assessed: ON,
            standing: Standing::Filed,
            player_wages: known(labour),
            coach_pay: known(0),
            amortisation: known(0),
            write_downs: known(0),
            agent_costs: known(0),
            young: known(young),
            revenue: known(revenue),
            transfer_income: known(0),
            current_assets: known(100),
            current_liabilities: known(100),
            debts: known(0),
            over_before: Some(Known { value: None, known_on: ON }),
        }
    }

    /// The rule review's club: 150 of labour, 8 of it for young Italians, on 200 is 71%,
    /// 2 over; with them it would be 75%. At 70% exactly it passes, and a penny more fails.
    #[test]
    fn the_reviews_club_is_two_million_over() {
        let rules = rules(2026, 1, 2026);
        let over = test(&rules, &inputs(150, 8, 200)).unwrap();
        assert_eq!(over.working.ratio.unwrap().basis_points(), 7_100);
        assert_eq!((over.measure, over.cover), (Some(Measure::SelfFunded), m(2)));
        assert_eq!(test(&rules, &inputs(150, 0, 200)).unwrap().working.ratio.unwrap().basis_points(), 7_500);
        let edge = test(&rules, &inputs(140, 0, 200)).unwrap();
        assert_eq!((edge.working.outcome.finding(), edge.measure), (Finding::Within, None));
        let mut penny = inputs(140, 0, 200);
        penny.agent_costs = Some(Known { value: Pence::new(1), known_on: ON });
        let tested = test(&rules, &penny).unwrap();
        assert_eq!((tested.measure, tested.cover), (Some(Measure::SelfFunded), Pence::new(1)));
        // Player gains are revenue, and a loss on transfers takes from it.
        let mut sold = inputs(150, 8, 200);
        sold.transfer_income = known(3);
        assert_eq!(test(&rules, &sold).unwrap().measure, None);
        // No revenue is over, whatever the labour.
        assert_eq!(test(&rules, &inputs(1, 0, 0)).unwrap().cover, m(1));
    }

    /// Over again is a bar only if the ratio is worse: 142 of 200 against itself, against
    /// 71 of 100 (the same) and against 141 of 199 (70.85%).
    #[test]
    fn a_worse_filing_bars_and_the_same_one_does_not() {
        let rules = rules(2026, 1, 2027);
        let after = |labour, revenue| {
            let before = Some(Known { value: Some((m(labour), m(revenue))), known_on: ON });
            test(&rules, &Inputs { over_before: before, ..inputs(142, 0, 200) }).unwrap().measure
        };
        assert_eq!(after(142, 200), Some(Measure::SelfFunded));
        assert_eq!(after(71, 100), Some(Measure::SelfFunded));
        assert_eq!(after(143, 200), Some(Measure::SelfFunded));
        assert_eq!(after(141, 199), Some(Measure::Barred));
        // Back inside, whatever it was before.
        let before = Some(Known { value: Some((m(141), m(199))), known_on: ON });
        assert_eq!(test(&rules, &Inputs { over_before: before, ..inputs(140, 0, 200) }).unwrap().measure, None);
    }

    /// Serie B and C: 0.8 of 100 owed is 80. Short of it a window must pay for itself, and
    /// with both other indicators over nobody is registered; without it nothing follows.
    #[test]
    fn liquidity_decides_below_serie_a() {
        let rules = rules(2026, 2, 2026);
        let run = |assets, labour, debts| {
            let given = Inputs { current_assets: known(assets), debts: known(debts), ..inputs(labour, 0, 100) };
            let tested = test(&rules, &given).unwrap();
            (tested.measure, tested.cover)
        };
        assert_eq!(run(80, 70, 120), (None, Pence::ZERO));
        assert_eq!(run(79, 70, 120), (Some(Measure::SelfFunded), m(1)));
        // One more indicator over puts 15% on the shortfall: 20 becomes 23.
        assert_eq!(run(60, 71, 120), (Some(Measure::SelfFunded), m(23)));
        assert_eq!(run(60, 70, 121), (Some(Measure::SelfFunded), m(23)));
        assert_eq!(run(60, 71, 121), (Some(Measure::Barred), m(23)));
        assert_eq!(run(80, 90, 200), (None, Pence::ZERO));
        // The least rises to 0.9 for 2028/29 and 1.0 a year later.
        for (governs, least) in [(2026, 8_000), (2027, 8_000), (2028, 9_000), (2029, 10_000), (2031, 10_000)] {
            assert_eq!(super::rules(governs, 3, governs).liquidity.unwrap().value, least);
        }
        assert_eq!([2026, 2027, 2028].map(|y| super::rules(y, 2, y).young.value), [23, 22, 21]);
    }

    /// More labour never helps and more revenue never hurts.
    #[test]
    fn the_indicators_move_one_way() {
        let rank = |measure: Option<Measure>| match measure { None => 0, Some(Measure::SelfFunded) => 1, Some(Measure::Barred) => 2 };
        for division in [1, 2] {
            let rules = rules(2027, division, 2027);
            for base in [40, 69, 70, 71, 95] {
                let run = |labour, revenue| {
                    let before = Some(Known { value: Some((m(75), m(100))), known_on: ON });
                    let given = Inputs { current_assets: known(50), debts: known(125), over_before: before, ..inputs(labour, 0, revenue) };
                    rank(test(&rules, &given).unwrap().measure)
                };
                assert!(run(base + 1, 100) >= run(base, 100) && run(base, 101) <= run(base, 100), "{division}: {base}");
            }
        }
    }

    /// Serie C's cap: 1.8 of 3.6 is half. A penny over is the league's to price, and the
    /// share falls to 45% in 2027/28, when the same pay is 0.18 over.
    #[test]
    fn the_salary_cap_refers_what_is_over() {
        let run = |season, pay| {
            let input = |value| Some(Known { value: Pence::new(value), known_on: ON });
            let given = CapInputs { assessed: ON, standing: Standing::Filed, player_pay: input(pay), production: input(360_000_000) };
            capped(season, &given).unwrap().outcome.finding()
        };
        assert_eq!(run(2026, 180_000_000), Finding::Within);
        assert!(matches!(run(2026, 180_000_001), Finding::Referred { over, .. } if over == Pence::new(1)));
        assert!(matches!(run(2027, 180_000_000), Finding::Referred { over, .. } if over == Pence::new(18_000_000)));
    }
}
