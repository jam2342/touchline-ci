//! UEFA's squad cost rule (Club Licensing and Financial Sustainability Regulations 2025,
//! articles 92-94 and Annex L): a club in a league phase may spend 70% of its football
//! revenue on its squad over the calendar year its season starts in. A club over it pays a
//! share of the excess, by how far over it is and how often it has been lately. See
//! [the rule note](../../../../../planning/rules/uefa.md).

use chrono::NaiveDate;

use super::{Figure, Finding, Known, Line, Money, Outcome, Period, Ratio, RuleError, Standing, Threshold, WHOLE, Working, ceil_pence, cost, day, floor_pence, need};
use crate::finance::money::Pence;

const SOURCE: &str = "UEFA Club Licensing and Financial Sustainability Regulations 2025";
const NOT_COVERED: &[&str] = &[
    "the football earnings rule, with its deviation and the owners' contributions (87-90)",
    "overdue payables (83-86)",
    "the other penalties of a significant breach (L.2)",
    "settlements instead of a fine, and limits on what a deal between related clubs may be worth",
];

/// The pack's fixed rate (spec 07 §5.1): a euro is 86 pence.
const fn euros(amount: i64) -> Pence {
    Pence::new(amount * 86)
}

/// The least and most of the excess a fine takes in each step of Annex L.4, in basis
/// points. A first breach of up to ten points is in the first step; every ten points more
/// and every breach before it is a step up, and there is nothing past the last.
const STEPS: [[u32; 2]; 4] = [[1_000, 2_500], [2_500, 5_000], [5_000, 7_500], [7_500, 10_000]];
/// How far over the limit takes a club a step up, in basis points of revenue.
const STEP: i128 = 1_000;

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub season: u16,
    pub limit_bps: Figure<u32>,
    /// A club whose wages were under this in both the last two years is not tested.
    pub small: Figure<Pence>,
    pub decided: Figure<NaiveDate>,
    pub appeal_days: Figure<u64>,
    /// Breaches of the seasons before that count, with this one, towards how often.
    pub looks_back: Figure<u16>,
}

pub fn rules(season: u16) -> Rules {
    let figure = |value, clause| Figure { value, clause, unverified: None };
    Rules {
        season,
        limit_bps: figure(7_000, "94.01"),
        small: Figure { value: euros(30_000_000), clause: "80.05", unverified: None },
        decided: Figure {
            value: day(i32::from(season) + 1, 6, 30),
            clause: "Annex L",
            unverified: Some("the day UEFA decides is not published: the sim takes the season's last"),
        },
        appeal_days: Figure { value: 10, clause: "Annex L", unverified: Some("the time to appeal is not in the note") },
        looks_back: Figure { value: 3, clause: "L.4", unverified: None },
    }
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    pub player_wages: Money,
    pub coach_pay: Money,
    /// Employer's contributions.
    pub social_costs: Money,
    pub agent_costs: Money,
    /// With write-downs.
    pub amortisation: Money,
    /// Wages with contributions in the year before.
    pub wages_before: Money,
    pub operating_income: Money,
    /// Results on players' registrations, of the year and the two before.
    pub transfer_results: [Money; 3],
    /// Breaches in the three seasons before.
    pub breaches: Option<Known<u32>>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tested {
    pub working: Working,
    pub fine: Pence,
    /// L.2: other penalties go with it.
    pub significant: bool,
}

/// What a breach costs (L.4): the share of the excess, in basis points of it. Within a step
/// it grows evenly with the excess, which is the sim's reading of a range.
fn share(over_bps: i128, before: u32) -> u32 {
    let steps = over_bps / STEP;
    let into = if steps < 3 { over_bps % STEP } else { (over_bps - 3 * STEP).min(STEP) };
    let [least, most] = STEPS[(steps.min(3) as usize + before as usize).min(3)];
    least + (i128::from(most - least) * into / STEP) as u32
}

pub fn test(rules: &Rules, inputs: &Inputs) -> Result<Tested, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let wages = cost(&mut lines, "player wages", &inputs.player_wages, at, "93.02")?;
    let coach = cost(&mut lines, "head coach's pay", &inputs.coach_pay, at, "93.02")?;
    let social = cost(&mut lines, "social costs", &inputs.social_costs, at, "93.02")?;
    let agents = cost(&mut lines, "agent costs", &inputs.agent_costs, at, "93.02")?;
    let amortisation = cost(&mut lines, "amortisation", &inputs.amortisation, at, "93.02")?;
    let squad = Pence::sum([wages, coach, social, agents, amortisation])?;
    lines.push(Line::new("squad cost", squad, "93.02"));

    let income = *need("operating income", &inputs.operating_income, at)?;
    lines.push(Line::new("operating income", income, "93.03"));
    let mut traded = [Pence::ZERO; 3];
    for ((slot, input), name) in traded.iter_mut().zip(&inputs.transfer_results)
        .zip(["transfer result, this year", "transfer result, a year before", "transfer result, two years before"]) {
        *slot = *need("transfer results", input, at)?;
        let mut line = Line::new(name, *slot, "93.03");
        line.counted = false;
        lines.push(line);
    }
    let traded = Pence::new(Pence::sum(traded)?.pence().div_euclid(3));
    lines.push(Line::new("transfer result counted", traded, "93.03"));
    let revenue = Pence::sum([income, traded])?;
    lines.push(Line::new("football revenue", revenue, "93.03"));

    let bill = Pence::sum([wages, coach, social])?;
    let before = *need("the year before's wages", &inputs.wages_before, at)?;
    let breaches = *need("earlier breaches", &inputs.breaches, at)?;
    let limit = floor_pence(i128::from(revenue.pence().max(0)) * i128::from(rules.limit_bps.value))?;
    let ratio = Ratio::new(squad, revenue);
    let over = squad.checked_sub(limit)?;
    let small = bill < rules.small.value && before < rules.small.value;
    let mut tested = (Pence::ZERO, false);
    let (finding, reason) = if small {
        (Finding::Within, "its wages were under €30m in both years, so it is not tested".to_string())
    } else if !over.is_positive() {
        (Finding::Within, format!("squad cost is inside 70% of {revenue}"))
    } else {
        // What it is over by as a share of revenue; without any revenue, past every step.
        let over_bps = ratio.map_or(i128::MAX / 2, |r| (r.basis_points() - i128::from(rules.limit_bps.value)).max(0));
        let taken = share(over_bps, breaches);
        let fine = ceil_pence(i128::from(over.pence()) * i128::from(taken))?;
        let significant = over_bps > 2 * STEP || over_bps > STEP && breaches >= 1 || breaches >= 2;
        tested = (fine, significant);
        lines.push(Line::new("fine", fine, "L.4"));
        let often = match breaches { 0 => "a first breach".into(), n => format!("breach number {} in four seasons", n + 1) };
        let worse = if significant { ", and a significant one" } else { "" };
        (Finding::Over { by: over }, format!("{over} over 70% of {revenue}, {often}{worse}: {}% of it", taken / 100))
    };
    let year = i32::from(rules.season);
    let working = Working {
        source: SOURCE,
        season: rules.season,
        assessed: at,
        periods: vec![
            Period { name: "cost and income", from: day(year, 1, 1), to: day(year, 12, 31) },
            Period { name: "transfer results", from: day(year - 2, 1, 1), to: day(year, 12, 31) },
        ],
        lines,
        ratio,
        thresholds: vec![Threshold {
            name: "squad cost", bps: rules.limit_bps.value, limit, clause: rules.limit_bps.clause, unverified: rules.decided.unverified,
        }],
        outcome: Outcome::new(inputs.standing, finding),
        reason,
        not_covered: NOT_COVERED,
    };
    debug_assert_eq!(WHOLE, 10_000);
    Ok(Tested { working, fine: tested.0, significant: tested.1 })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: NaiveDate = day(2028, 6, 30);

    fn million(amount: i64) -> Money {
        Some(Known { value: Pence::new(amount * 100_000_000), known_on: ON })
    }

    /// Revenue 100 with a transfer result that counts for nothing; wages make up the cost.
    fn club(cost: i64, breaches: u32) -> Inputs {
        Inputs {
            assessed: ON, standing: Standing::Filed,
            player_wages: million(cost - 20), coach_pay: million(0), social_costs: million(5), agent_costs: million(3),
            amortisation: million(12), wages_before: million(cost), operating_income: million(100),
            transfer_results: [million(0), million(0), million(0)],
            breaches: Some(Known { value: breaches, known_on: ON }),
        }
    }

    fn fine(cost: i64, breaches: u32) -> f64 {
        test(&rules(2027), &club(cost, breaches)).unwrap().fine.pence() as f64 / 1e8
    }

    /// By hand from Annex L.4, on a revenue of 100: 5 over is half way through 10-25%, so
    /// 17.5% of 5; 15 over is half way through 25-50%, 37.5% of 15; 25 over takes 62.5% of
    /// 25; 35 over 87.5% of 35, and from 40 over all of it. Each breach before it is a step.
    #[test]
    fn the_fines_are_annex_ls_table() {
        assert_eq!(fine(70, 0), 0.0);
        for (cost, breaches, want) in [
            (75, 0, 0.175 * 5.0), (85, 0, 0.375 * 15.0), (95, 0, 0.625 * 25.0), (105, 0, 0.875 * 35.0), (110, 0, 40.0), (150, 0, 80.0),
            (75, 1, 0.375 * 5.0), (75, 2, 0.625 * 5.0), (75, 3, 0.875 * 5.0), (75, 9, 0.875 * 5.0),
            (85, 1, 0.625 * 15.0), (85, 2, 0.875 * 15.0), (95, 1, 0.875 * 25.0), (105, 3, 0.875 * 35.0),
        ] {
            assert!((fine(cost, breaches) - want).abs() < 1e-6, "{cost} after {breaches}: {} for {want}", fine(cost, breaches));
        }
    }

    /// Up the whole scale the share taken never falls, steps join where they meet, and it
    /// stays between a tenth and everything.
    #[test]
    fn a_worse_breach_never_costs_a_smaller_share() {
        for before in 0..4 {
            let shares: Vec<u32> = (0..=6_000).map(|bps| share(bps, before)).collect();
            assert!(shares.windows(2).all(|w| w[0] <= w[1] || before > 0 && w[1] >= STEPS[3][0]), "after {before}");
            assert!(shares.iter().all(|s| (1_000..=10_000).contains(s)));
        }
        for (step, next) in [(1_000, 2_500), (2_000, 5_000), (3_000, 7_500)] {
            assert_eq!(share(step, 0), next);
            assert!(next - share(step - 1, 0) <= 3);
        }
        for bps in (0..5_000).step_by(7) {
            assert!((0..3).all(|n| share(bps, n) <= share(bps, n + 1)), "{bps}");
        }
    }

    /// L.2 by its own three cases, and a third of three years' sales as revenue.
    #[test]
    fn a_breach_is_significant_by_its_size_or_its_past() {
        let significant = |cost, breaches| test(&rules(2027), &club(cost, breaches)).unwrap().significant;
        assert!(!significant(85, 0) && !significant(90, 0) && significant(91, 0));
        assert!(!significant(80, 1) && significant(81, 1) && significant(71, 2) && !significant(70, 3));
        let mut sold = club(75, 0);
        sold.transfer_results = [million(30), million(-3), million(3)];
        // 100 + 30/3 = 110, whose 70% is 77.
        let tested = test(&rules(2027), &sold).unwrap();
        assert_eq!(tested.working.line("football revenue"), Some(Pence::new(110 * 100_000_000)));
        assert_eq!(tested.working.outcome.finding(), Finding::Within);
    }

    /// €30m is £25.8m at the pack's rate. A club under it in both years is left alone, and
    /// in one of them it is not.
    #[test]
    fn small_clubs_are_not_tested() {
        let mut small = club(100, 0);
        small.operating_income = million(20);
        (small.player_wages, small.social_costs, small.wages_before) = (million(22), million(3), million(25));
        assert_eq!(test(&rules(2027), &small).unwrap().working.outcome.finding(), Finding::Within);
        small.wages_before = million(26);
        assert!(matches!(test(&rules(2027), &small).unwrap().working.outcome.finding(), Finding::Over { .. }));
    }
}
