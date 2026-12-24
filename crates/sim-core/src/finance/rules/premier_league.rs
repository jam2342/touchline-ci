//! The Premier League squad cost rule (Handbook 2026/27, Appendix 2): Green and Red
//! thresholds, the F.4-5 points, the levy with its E.7-9 relief and the dispute dates.
//! The club's feedback adjustment to its margin is not calculated: the review gives
//! neither its staged rounding nor its cap, so the margin is an input.

use chrono::{Days, NaiveDate};

use super::{
    adjust, ceil_pence, cost, day, floor_pence, need, Adjustment, Figure, Finding, Known, Line,
    Money, Outcome, Ratio, RuleError, Standing, Threshold, Working, WHOLE,
};
use crate::finance::money::Pence;
use crate::finance::FinanceError;

/// One season's figures. A later season is another row.
#[derive(Debug)]
pub struct Rules {
    pub season: u16,
    pub source: &'static str,
    pub green_bps: Figure<u32>,
    /// The widest margin a club can hold this season, in basis points of revenue.
    pub margin_bps: Figure<u32>,
    pub base_points: Figure<u32>,
    pub band: Figure<Pence>,
    /// Added to the multiplier of 1 for each consecutive earlier breach, in tenths.
    pub repeat_tenths: Figure<u32>,
    pub levy_charged: Figure<bool>,
    pub relief_cap_bps: Figure<u32>,
    pub monitor_from: Figure<NaiveDate>,
    pub test_date: Figure<NaiveDate>,
    pub award_cutoff: Figure<NaiveDate>,
    pub input_dispute_days: Figure<u64>,
    pub decision_dispute_days: Figure<u64>,
}

const NOT_COVERED: &[&str] = &[
    "perimeter, fair value (B.12) and exceptional items: stated as adjustments",
    "C, D and A.1.39 feedback: the margin is stated",
    "F.3 exceptions, notification and the expedited route",
    "levy collection, permitted withholding and redistribution",
];

const SOURCE: &str = "Premier League Handbook 2026/27, Appendix 2 (October 2026 edition)";
const CARRIED: Option<&str> = Some("carried from 2026/27; no later season's text has been read");
const DAYS: Option<&str> = Some("counted as calendar days; the working-day convention is unread");

const fn figure<T>(value: T, clause: &'static str, unverified: Option<&'static str>) -> Figure<T> {
    Figure { value, clause, unverified }
}

const fn row(season: u16, margin: Option<&'static str>, carried: Option<&'static str>) -> Rules {
    let year = season as i32;
    Rules {
        season,
        source: SOURCE,
        green_bps: figure(8_500, "Appendix 2: Green", carried),
        margin_bps: figure(3_000, "Appendix 2: Red margin", margin),
        base_points: figure(6, "F.4", carried),
        band: figure(Pence::new(650_000_000), "F.4", carried),
        repeat_tenths: figure(3, "F.5", carried),
        levy_charged: figure(season > 2026, "A.1.35-37, E", None),
        relief_cap_bps: figure(1_000, "E.7-9", carried),
        monitor_from: figure(day(year, 10, 1), "Appendix 2: October monitoring", carried),
        test_date: figure(day(year + 1, 3, 1), "Appendix 2: 1 March test", carried),
        award_cutoff: figure(day(year + 1, 5, 1), "G.3", carried),
        input_dispute_days: figure(14, "G.1", DAYS),
        decision_dispute_days: figure(7, "G.1", DAYS),
    }
}

static ROWS: [Rules; 2] = [
    row(2026, None, None),
    row(2027, Some("the cap on positive feedback is unread; held at 30 points"), CARRIED),
];

/// The row for the season starting in `season`, if one has been reviewed.
pub fn rules(season: u16) -> Option<&'static Rules> {
    ROWS.iter().find(|r| r.season == season)
}

/// The row for any season from 2026/27 on: one nobody has reviewed carries the last
/// reviewed figures with its own dates, and says so.
pub fn carried(season: u16) -> Rules {
    row(season.max(ROWS[0].season), if season > 2026 { ROWS[1].margin_bps.unverified } else { None }, if season > 2026 { CARRIED } else { None })
}

/// A Red-breach notice from an earlier season.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Notice {
    pub season: u16,
    pub overturned: bool,
}

/// The filing basis: the estimate actually used, not the manager's moving forecast.
#[derive(Clone, Debug)]
pub struct Inputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    pub player_wages: Money,
    pub manager_pay: Money,
    pub benefits: Money,
    pub bonuses: Money,
    /// Agent costs not already capitalised into a registration.
    pub agent_costs: Money,
    pub amortisation: Money,
    pub impairment: Money,
    pub cost_adjustments: Option<Vec<Known<Adjustment>>>,
    /// The club's own prior items of football revenue.
    pub club_revenue: Money,
    pub league_estimates: Money,
    /// The eligible player disposal result: the gain or loss, never the fee.
    pub disposal_result: Money,
    pub revenue_adjustments: Option<Vec<Known<Adjustment>>>,
    pub margin_bps: Option<Known<u32>>,
    pub notices: Option<Known<Vec<Notice>>>,
}

/// Breaches in the seasons running straight up to `season`: a gap or an overturned
/// determination ends the run.
fn consecutive(notices: &[Notice], season: u16) -> u32 {
    (0..season)
        .rev()
        .take_while(|&s| notices.iter().any(|n| n.season == s && !n.overturned))
        .count() as u32
}

/// F.4-5 points for an excess in ten-thousandths of a penny: six plus the bands begun,
/// times 1, 1.3, 1.6 and so on, rounded up.
fn points(rules: &Rules, excess: i128, prior: u32) -> Result<u64, RuleError> {
    if excess <= 0 {
        return Ok(0);
    }
    let band = i128::from(rules.band.value.pence()) * i128::from(WHOLE);
    let base = i128::from(rules.base_points.value) + (excess + band - 1) / band;
    let tenths = 10 + i128::from(rules.repeat_tenths.value) * i128::from(prior);
    let product = base.checked_mul(tenths).ok_or(FinanceError::Overflow)?;
    u64::try_from((product + 9) / 10).map_err(|_| FinanceError::Overflow.into())
}

/// The squad cost test on one filing basis.
pub fn test(rules: &Rules, inputs: &Inputs) -> Result<Working, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let costs = [
        ("player wages", &inputs.player_wages),
        ("manager pay", &inputs.manager_pay),
        ("benefits", &inputs.benefits),
        ("bonuses", &inputs.bonuses),
        ("agent costs", &inputs.agent_costs),
        ("amortisation", &inputs.amortisation),
        ("impairment", &inputs.impairment),
    ];
    let mut spent = Vec::new();
    for (name, input) in costs {
        spent.push(cost(&mut lines, name, input, at, "A-B: squad cost")?);
    }
    spent.push(adjust(&mut lines, "cost adjustments", &inputs.cost_adjustments, at)?);
    let squad_cost = Pence::sum(spent)?;
    if squad_cost.is_negative() {
        return Err(RuleError::Negative("squad cost after adjustments"));
    }
    lines.push(Line::new("squad cost", squad_cost, "A-B"));

    let mut earned = Vec::new();
    for (name, input) in [
        ("club revenue", &inputs.club_revenue),
        ("league estimates", &inputs.league_estimates),
        ("disposal result", &inputs.disposal_result),
    ] {
        let amount = *need(name, input, at)?;
        lines.push(Line::new(name, amount, "A-B: football revenue"));
        earned.push(amount);
    }
    earned.push(adjust(&mut lines, "revenue adjustments", &inputs.revenue_adjustments, at)?);
    let revenue = Pence::sum(earned)?;
    lines.push(Line::new("football revenue", revenue, "A-B"));

    let margin = *need("margin", &inputs.margin_bps, at)?;
    if margin > rules.margin_bps.value {
        return Err(RuleError::OutOfRange("margin"));
    }
    let notices = need("earlier notices", &inputs.notices, at)?;
    let prior = consecutive(notices, rules.season);

    let mut working = Working {
        source: rules.source,
        season: rules.season,
        assessed: at,
        periods: Vec::new(),
        lines,
        ratio: Ratio::new(squad_cost, revenue),
        thresholds: Vec::new(),
        outcome: Outcome::new(inputs.standing, Finding::Within),
        reason: String::new(),
        not_covered: NOT_COVERED,
    };
    for (name, date) in [("monitoring from", &rules.monitor_from), ("test date", &rules.test_date)] {
        working.reason.push_str(&format!("{name} {}; ", date.value));
    }
    if working.ratio.is_none() {
        let reason = "football revenue is not positive";
        working.outcome = Outcome::new(inputs.standing, Finding::Adjudicate { reason });
        working.reason.push_str(reason);
        return Ok(working);
    }

    // Exact amounts, in ten-thousandths of a penny.
    let scaled = i128::from(squad_cost.pence()) * i128::from(WHOLE);
    let green = i128::from(revenue.pence()) * i128::from(rules.green_bps.value);
    let red_bps = rules.green_bps.value + margin;
    let red = i128::from(revenue.pence()) * i128::from(red_bps);
    for (name, bps, limit, figure) in [
        ("Green", rules.green_bps.value, green, &rules.green_bps),
        ("Red", red_bps, red, &rules.margin_bps),
    ] {
        working.thresholds.push(Threshold {
            name,
            bps,
            limit: floor_pence(limit)?,
            clause: figure.clause,
            unverified: figure.unverified.or(rules.green_bps.unverified),
        });
    }

    let (finding, reason) = if scaled > red {
        let over = ceil_pence(scaled - red)?;
        let points = points(rules, scaled - red, prior)?;
        let line = Line::new("excess over Red", over, rules.band.clause);
        working.lines.push(line.flagged(rules.band.unverified));
        let reason = format!(
            "over Red by {over} after {prior} consecutive earlier breach(es): {points} points, \
             held during the dispute window (F.3)"
        );
        (Finding::Points { over, points }, reason)
    } else if scaled > green {
        let by = ceil_pence(scaled - green)?;
        let levy = if rules.levy_charged.value { "a levy applies" } else { "no levy this season" };
        (Finding::Over { by }, format!("over Green by {by}, within Red: {levy}"))
    } else {
        (Finding::Within, "within Green".to_string())
    };
    working.outcome = Outcome::new(inputs.standing, finding);
    working.reason.push_str(&reason);
    Ok(working)
}

/// One of the two seasons before, for E.7-9 relief.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum PriorSeason {
    /// The season's ratio as confirmed, where the club may count it.
    Eligible { ratio_bps: u32 },
    Ineligible,
}

#[derive(Clone, Debug)]
pub struct LevyInputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    pub green_overspend: Money,
    pub confirmation_overspend: Money,
    /// The adjusted accounts ratio as filed: the review does not give its rounding.
    pub accounts_ratio_bps: Option<Known<u32>>,
    pub priors: [Option<Known<PriorSeason>>; 2],
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Levy {
    pub working: Working,
    pub rate_bps: u32,
    pub amount: Pence,
}

/// The levy: the lower overspend at the accounts excess percentage, less prior headroom.
/// The relief lowers the percentage; it never discounts the bill.
pub fn levy(rules: &Rules, inputs: &LevyInputs) -> Result<Levy, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let green =
        cost(&mut lines, "Green overspend", &inputs.green_overspend, at, "A.1.35-37")?;
    let confirmed = cost(
        &mut lines,
        "confirmation overspend",
        &inputs.confirmation_overspend,
        at,
        "A.1.35-37",
    )?;
    let ratio = *need("accounts ratio", &inputs.accounts_ratio_bps, at)?;
    let green_bps = rules.green_bps.value;
    let mut headroom: u32 = 0;
    for (name, input) in ["season before last", "last season"].into_iter().zip(&inputs.priors) {
        if let PriorSeason::Eligible { ratio_bps } = *need(name, input, at)? {
            headroom = headroom.saturating_add(green_bps.saturating_sub(ratio_bps));
        }
    }
    let relief = headroom.min(rules.relief_cap_bps.value);
    let excess = ratio.saturating_sub(green_bps);
    let charged = rules.levy_charged.value;
    let rate_bps = if charged { excess.saturating_sub(relief) } else { 0 };
    let leviable = green.min(confirmed);
    // Part of a penny is dropped; the review gives no rounding for the bill.
    let amount = floor_pence(i128::from(leviable.pence()) * i128::from(rate_bps))?;
    lines.push(Line::new("leviable amount", leviable, "A.1.35-37"));
    lines.push(Line::new("levy", amount, "E").flagged(rules.relief_cap_bps.unverified));
    let finding =
        if amount.is_positive() { Finding::Over { by: leviable } } else { Finding::Within };
    let reason = if charged {
        format!("excess of {excess} bp less {relief} bp relief gives a rate of {rate_bps} bp")
    } else {
        "no levy is charged this season".to_string()
    };
    let working = Working {
        source: rules.source,
        season: rules.season,
        assessed: at,
        periods: Vec::new(),
        lines,
        ratio: None,
        thresholds: Vec::new(),
        outcome: Outcome::new(inputs.standing, finding),
        reason,
        not_covered: NOT_COVERED,
    };
    Ok(Levy { working, rate_bps, amount })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Received {
    RevenueInputs,
    FinalDecision,
}

/// G.1: the last day to dispute what was received on `received`.
pub fn dispute_by(
    rules: &Rules,
    what: Received,
    received: NaiveDate,
) -> Result<Figure<NaiveDate>, RuleError> {
    let days = match what {
        Received::RevenueInputs => &rules.input_dispute_days,
        Received::FinalDecision => &rules.decision_dispute_days,
    };
    let by = received.checked_add_days(Days::new(days.value)).ok_or(FinanceError::Overflow)?;
    Ok(figure(by, days.clause, days.unverified))
}

/// G.3: where an award takes effect. A late one reopens no earlier Red outcome.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AwardEffect {
    ThisPeriod,
    NextPeriod,
}

pub fn award_effect(rules: &Rules, awarded: NaiveDate) -> AwardEffect {
    if awarded <= rules.award_cutoff.value {
        AwardEffect::ThisPeriod
    } else {
        AwardEffect::NextPeriod
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pounds(pounds: i64) -> Pence {
        Pence::pounds(pounds).unwrap()
    }

    fn known<T>(value: T) -> Option<Known<T>> {
        Some(Known { value, known_on: day(2026, 9, 1) })
    }

    /// Player wages of `cost` against club revenue of `revenue`, everything else nothing.
    fn inputs(cost: Pence, revenue: Pence) -> Inputs {
        Inputs {
            assessed: day(2026, 10, 1),
            standing: Standing::Estimate,
            player_wages: known(cost),
            manager_pay: known(Pence::ZERO),
            benefits: known(Pence::ZERO),
            bonuses: known(Pence::ZERO),
            agent_costs: known(Pence::ZERO),
            amortisation: known(Pence::ZERO),
            impairment: known(Pence::ZERO),
            cost_adjustments: Some(Vec::new()),
            club_revenue: known(revenue),
            league_estimates: known(Pence::ZERO),
            disposal_result: known(Pence::ZERO),
            revenue_adjustments: Some(Vec::new()),
            margin_bps: known(3_000),
            notices: known(Vec::new()),
        }
    }

    fn rules26() -> &'static Rules {
        rules(2026).unwrap()
    }

    fn finding(inputs: &Inputs) -> Finding {
        test(rules26(), inputs).unwrap().outcome.finding()
    }

    #[test]
    fn a_disposal_gain_adds_85_percent_of_itself_to_green() {
        let before = test(rules26(), &inputs(Pence::ZERO, pounds(100_000_000))).unwrap();
        let mut sold = inputs(Pence::ZERO, pounds(100_000_000));
        sold.disposal_result = known(pounds(4_000_000));
        let after = test(rules26(), &sold).unwrap();
        let capacity = after.thresholds[0].limit.checked_sub(before.thresholds[0].limit).unwrap();
        assert_eq!(capacity, pounds(3_400_000));
    }

    #[test]
    fn a_penny_either_side_of_green_and_red() {
        // £100m of revenue: Green £85m, Red £115m.
        let at = |pence: i64| finding(&inputs(Pence::new(pence), pounds(100_000_000)));
        assert_eq!(at(8_499_999_999), Finding::Within);
        assert_eq!(at(8_500_000_000), Finding::Within);
        assert_eq!(at(8_500_000_001), Finding::Over { by: Pence::new(1) });
        let short = pounds(30_000_000).checked_sub(Pence::new(1)).unwrap();
        assert_eq!(at(11_499_999_999), Finding::Over { by: short });
        assert_eq!(at(11_500_000_000), Finding::Over { by: pounds(30_000_000) });
        assert_eq!(at(11_500_000_001), Finding::Points { over: Pence::new(1), points: 7 });
    }

    #[test]
    fn part_of_a_penny_over_is_still_over() {
        // 85% of £100,000,000.01 is £85,000,000.0085.
        let revenue = Pence::new(10_000_000_001);
        assert_eq!(finding(&inputs(Pence::new(8_500_000_000), revenue)), Finding::Within);
        let over = finding(&inputs(Pence::new(8_500_000_001), revenue));
        assert_eq!(over, Finding::Over { by: Pence::new(1) });
        let working = test(rules26(), &inputs(Pence::new(8_500_000_001), revenue)).unwrap();
        assert_eq!(working.thresholds[0].limit, Pence::new(8_500_000_000));
    }

    #[test]
    fn the_points_table() {
        let table: [(i64, [u64; 3]); 6] = [
            (0, [0, 0, 0]),
            (1, [7, 10, 12]),
            (649_999_999, [7, 10, 12]),
            (650_000_000, [7, 10, 12]),
            (650_000_001, [8, 11, 13]),
            (1_950_000_000, [9, 12, 15]),
        ];
        for (excess, expected) in table {
            for (prior, points) in expected.into_iter().enumerate() {
                let mut filed = inputs(Pence::new(11_500_000_000 + excess), pounds(100_000_000));
                let notices = (0..prior as u16)
                    .map(|back| Notice { season: 2025 - back, overturned: false })
                    .collect();
                filed.notices = known(notices);
                let got = match finding(&filed) {
                    Finding::Points { points, .. } => points,
                    _ => 0,
                };
                assert_eq!(got, points, "excess {excess} after {prior}");
            }
        }
    }

    #[test]
    fn the_multiplier_keeps_climbing_past_a_byte() {
        // Six plus one band, times 1 + 0.3 x 200: 7 x 61.
        let notices: Vec<Notice> =
            (1826..2026).map(|season| Notice { season, overturned: false }).collect();
        let mut filed = inputs(Pence::new(11_500_000_001), pounds(100_000_000));
        filed.notices = known(notices);
        assert_eq!(finding(&filed), Finding::Points { over: Pence::new(1), points: 427 });
    }

    #[test]
    fn a_gap_or_an_overturned_notice_ends_the_run() {
        let notice = |season, overturned| Notice { season, overturned };
        assert_eq!(consecutive(&[notice(2025, false), notice(2024, false)], 2026), 2);
        assert_eq!(consecutive(&[notice(2024, false)], 2026), 0);
        assert_eq!(consecutive(&[notice(2025, true), notice(2024, false)], 2026), 0);
        assert_eq!(consecutive(&[notice(2025, false), notice(2023, false)], 2026), 1);
    }

    #[test]
    fn no_revenue_is_never_a_pass() {
        for revenue in [Pence::ZERO, Pence::new(-1), pounds(-5_000_000)] {
            let working = test(rules26(), &inputs(Pence::ZERO, revenue)).unwrap();
            assert!(matches!(working.outcome.finding(), Finding::Adjudicate { .. }));
            assert_eq!(working.ratio, None);
            assert!(working.thresholds.is_empty());
        }
    }

    #[test]
    fn a_missing_input_is_named_and_an_unseen_one_refused() {
        let base = inputs(Pence::ZERO, pounds(1));
        let refused = |edit: &dyn Fn(&mut Inputs)| {
            let mut changed = base.clone();
            edit(&mut changed);
            test(rules26(), &changed).unwrap_err()
        };
        assert_eq!(refused(&|i| i.player_wages = None), RuleError::Missing("player wages"));
        assert_eq!(refused(&|i| i.manager_pay = None), RuleError::Missing("manager pay"));
        assert_eq!(refused(&|i| i.benefits = None), RuleError::Missing("benefits"));
        assert_eq!(refused(&|i| i.bonuses = None), RuleError::Missing("bonuses"));
        assert_eq!(refused(&|i| i.agent_costs = None), RuleError::Missing("agent costs"));
        assert_eq!(refused(&|i| i.amortisation = None), RuleError::Missing("amortisation"));
        assert_eq!(refused(&|i| i.impairment = None), RuleError::Missing("impairment"));
        assert_eq!(refused(&|i| i.cost_adjustments = None), RuleError::Missing("cost adjustments"));
        assert_eq!(refused(&|i| i.club_revenue = None), RuleError::Missing("club revenue"));
        assert_eq!(refused(&|i| i.league_estimates = None), RuleError::Missing("league estimates"));
        assert_eq!(refused(&|i| i.disposal_result = None), RuleError::Missing("disposal result"));
        assert_eq!(
            refused(&|i| i.revenue_adjustments = None),
            RuleError::Missing("revenue adjustments")
        );
        assert_eq!(refused(&|i| i.margin_bps = None), RuleError::Missing("margin"));
        assert_eq!(refused(&|i| i.notices = None), RuleError::Missing("earlier notices"));

        let later = day(2026, 10, 2);
        let unseen = refused(&|i| i.club_revenue = Some(Known { value: pounds(9), known_on: later }));
        assert_eq!(
            unseen,
            RuleError::Unseen {
                name: "club revenue".into(),
                known_on: later,
                assessed: day(2026, 10, 1)
            }
        );
        assert_eq!(refused(&|i| i.margin_bps = known(3_001)), RuleError::OutOfRange("margin"));
        assert_eq!(
            refused(&|i| i.bonuses = known(Pence::new(-1))),
            RuleError::Negative("bonuses")
        );
    }

    #[test]
    fn a_change_applies_once() {
        let change = Known {
            value: Adjustment { key: "award-1".into(), clause: "G.3".into(), amount: pounds(1) },
            known_on: day(2026, 9, 1),
        };
        let mut twice = inputs(Pence::ZERO, pounds(10));
        twice.revenue_adjustments = Some(vec![change.clone(), change]);
        assert_eq!(test(rules26(), &twice), Err(RuleError::Duplicate("award-1".into())));
    }

    #[test]
    fn overflow_is_an_error() {
        let mut huge = inputs(Pence::new(i64::MAX), pounds(1));
        huge.bonuses = known(Pence::new(1));
        assert_eq!(test(rules26(), &huge), Err(FinanceError::Overflow.into()));
        // Red at 115% of the largest amount does not fit.
        let wide = inputs(Pence::ZERO, Pence::new(i64::MAX));
        assert_eq!(test(rules26(), &wide), Err(FinanceError::Overflow.into()));
    }

    #[test]
    fn the_working_keeps_standing_dates_and_unread_figures() {
        let mut filed = inputs(Pence::ZERO, pounds(10));
        assert!(matches!(test(rules26(), &filed).unwrap().outcome, Outcome::Estimate(_)));
        filed.standing = Standing::Filed;
        let working = test(rules26(), &filed).unwrap();
        assert_eq!(working.outcome, Outcome::Filed(Finding::Within));
        assert!(working.reason.contains("2026-10-01") && working.reason.contains("2027-03-01"));
        assert!(working.unverified().is_empty());
        let next = test(rules(2027).unwrap(), &filed).unwrap();
        assert!(!next.unverified().is_empty());
        assert!(rules(2028).is_none());
    }

    fn levy_inputs(overspend: Pence, ratio: u32, priors: [PriorSeason; 2]) -> LevyInputs {
        LevyInputs {
            assessed: day(2027, 10, 1),
            standing: Standing::Estimate,
            green_overspend: known(overspend),
            confirmation_overspend: known(overspend),
            accounts_ratio_bps: known(ratio),
            priors: priors.map(known),
        }
    }

    fn eligible(ratio_bps: u32) -> PriorSeason {
        PriorSeason::Eligible { ratio_bps }
    }

    #[test]
    fn relief_lowers_the_rate_from_ten_percent_to_two() {
        let next = rules(2027).unwrap();
        let none = [PriorSeason::Ineligible; 2];
        let plain = levy(next, &levy_inputs(pounds(1_000_000), 9_500, none)).unwrap();
        assert_eq!((plain.rate_bps, plain.amount), (1_000, pounds(100_000)));
        let priors = [eligible(8_200), eligible(8_000)];
        let relieved = levy(next, &levy_inputs(pounds(1_000_000), 9_500, priors)).unwrap();
        assert_eq!((relieved.rate_bps, relieved.amount), (200, pounds(20_000)));
    }

    #[test]
    fn the_unrelieved_levy_and_the_lower_overspend() {
        let next = rules(2027).unwrap();
        let mut filed = levy_inputs(pounds(250_000), 8_900, [eligible(8_500), eligible(9_000)]);
        assert_eq!(levy(next, &filed).unwrap().amount, pounds(10_000));
        filed.confirmation_overspend = known(pounds(400_000));
        assert_eq!(levy(next, &filed).unwrap().amount, pounds(10_000));
        filed.green_overspend = known(pounds(500_000));
        assert_eq!(levy(next, &filed).unwrap().amount, pounds(16_000));
    }

    #[test]
    fn relief_stops_at_ten_points_and_there_is_no_levy_in_2026() {
        let next = rules(2027).unwrap();
        let priors = [eligible(7_000), eligible(7_000)];
        let relieved = levy(next, &levy_inputs(pounds(100), 9_600, priors)).unwrap();
        assert_eq!(relieved.rate_bps, 100);
        let first = levy(rules26(), &levy_inputs(pounds(100), 9_600, priors)).unwrap();
        assert_eq!((first.rate_bps, first.amount), (0, Pence::ZERO));
        assert_eq!(first.working.reason, "no levy is charged this season");
        let mut missing = levy_inputs(pounds(100), 9_600, priors);
        missing.priors[0] = None;
        assert_eq!(levy(next, &missing), Err(RuleError::Missing("season before last")));
    }

    #[test]
    fn awards_and_dispute_dates() {
        let rules = rules26();
        assert_eq!(award_effect(rules, day(2027, 4, 30)), AwardEffect::ThisPeriod);
        assert_eq!(award_effect(rules, day(2027, 5, 1)), AwardEffect::ThisPeriod);
        assert_eq!(award_effect(rules, day(2027, 5, 2)), AwardEffect::NextPeriod);
        let received = day(2027, 3, 10);
        let inputs = dispute_by(rules, Received::RevenueInputs, received).unwrap();
        assert_eq!(inputs.value, day(2027, 3, 24));
        let decision = dispute_by(rules, Received::FinalDecision, received).unwrap();
        assert_eq!(decision.value, day(2027, 3, 17));
        assert!(decision.unverified.is_some());
    }

    /// How bad a finding is: nothing to adjudicate is ever better than it.
    fn rank(finding: Finding) -> (u8, u64, Pence) {
        match finding {
            Finding::Within => (0, 0, Pence::ZERO),
            Finding::Over { by } => (1, 0, by),
            Finding::Points { over, points } => (2, points, over),
            Finding::Referred { over, .. } => (3, 0, over),
            Finding::Adjudicate { .. } => (4, 0, Pence::ZERO),
        }
    }

    #[test]
    fn more_cost_never_helps_and_more_revenue_never_hurts() {
        let mut seed: u64 = 0x5eed;
        let mut next = |span: i64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((seed >> 17) % span as u64) as i64
        };
        for _ in 0..4_000 {
            let cost = next(30_000_000_000);
            let revenue = next(20_000_000_000) - 1_000_000_000;
            let more = 1 + next(3_000_000_000);
            let at = |c: i64, r: i64| rank(finding(&inputs(Pence::new(c), Pence::new(r))));
            assert!(at(cost + more, revenue) >= at(cost, revenue), "{cost} {revenue} {more}");
            assert!(at(cost, revenue + more) <= at(cost, revenue), "{cost} {revenue} {more}");
        }
    }
}
