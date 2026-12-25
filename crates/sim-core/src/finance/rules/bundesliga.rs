//! The DFL's squad cost rule for the Bundesliga and the 2. Bundesliga
//! (Monitoringordnung, version of 1 July 2026): cost over adjusted income of a calendar
//! year at most 70%, tested on the plan in October (part I) and on the booked year in
//! March (part II), and Anhang 3's scale of fines, points and registration bans. See
//! [the rule note](../../../../../planning/rules/germany.md).

use chrono::NaiveDate;

use super::{
    adjust, ceil_pence, cost, day, floor_pence, need, Adjustment, Figure, Finding, Known, Line,
    Money, Outcome, Period, Ratio, RuleError, Standing, Threshold, Working, WHOLE,
};
use crate::finance::money::Pence;

/// What a breach may cost in a season (§19 phases the penalties in).
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Phase {
    /// The breach is found and nothing follows.
    Nothing,
    /// Fines only, at half the scale.
    HalfFines,
    Full,
}

/// One season's figures.
#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// The calendar year the season starts in; the year tested is the same one.
    pub season: u16,
    pub source: &'static str,
    pub limit_bps: Figure<u32>,
    pub phase: Figure<Phase>,
    /// Whether a club may count 12, 24 or 36 months of transfer results as it likes,
    /// instead of always 36.
    pub transfer_choice: Figure<bool>,
    pub part_one: Figure<NaiveDate>,
    pub part_two: Figure<NaiveDate>,
    /// Days to appeal. An appeal does not suspend the penalty (§13(4)).
    pub appeal_days: Figure<u64>,
}

const SOURCE: &str = "DFL Monitoringordnung, version of 1 July 2026";
const DECIDED: Option<&str> =
    Some("the rule names the day the figures are due and not the day of the decision: the sim decides the same day");

const NOT_COVERED: &[&str] = &[
    "fair-value limits on income (Anhang 1 III) and extraordinary income: state an adjustment",
    "the costs of merchandise and of non-football business, which come off income",
    "late or incomplete papers (Anhang 3 VI)",
    "leniency for a club relegated from the 2. Bundesliga (Anhang 3 I.6)",
    "a UEFA fine set against the DFL's (Anhang 3 VII)",
];

const fn figure<T>(value: T, clause: &'static str, unverified: Option<&'static str>) -> Figure<T> {
    Figure { value, clause, unverified }
}

/// The row for any season from 2026/27 on. The text has no end date, so later seasons use
/// it as it stands.
pub fn rules(season: u16) -> Rules {
    let season = season.max(2026);
    let year = i32::from(season);
    let later = if season > 2027 { Some("the text of July 2026; later amendments are unknown") } else { None };
    let phase = match season {
        2026 => Phase::Nothing,
        2027 => Phase::HalfFines,
        _ => Phase::Full,
    };
    Rules {
        season,
        source: SOURCE,
        limit_bps: figure(7_000, "§7(1)", later),
        phase: figure(phase, "§19(1)", None),
        transfer_choice: figure(season < 2028, "§19(1)", None),
        part_one: figure(day(year, 10, 10), "§8(2)", DECIDED),
        part_two: figure(day(year + 1, 3, 10), "§8(2)", DECIDED),
        appeal_days: figure(5, "§13(2)", None),
    }
}

/// Which of the two looks at the year this is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Part {
    /// October: the first half as booked and the second as planned.
    One,
    /// March: the whole year as booked. It confirms, changes or cancels part I.
    Two,
}

/// Anhang 3 IV.1: who is judged by which table.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Category {
    /// In a UEFA competition, with a profit or positive equity.
    Europe,
    /// Not in one, with a profit or positive equity.
    Home,
    /// A loss its equity does not cover.
    Uncovered,
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    pub player_wages: Money,
    pub coach_pay: Money,
    /// Employer's contributions, benefits in kind and pensions.
    pub social_costs: Money,
    pub bonuses: Money,
    /// Agent costs not already capitalised into a registration.
    pub agent_costs: Money,
    pub amortisation: Money,
    pub impairment: Money,
    pub cost_adjustments: Option<Vec<Known<Adjustment>>>,
    pub operating_income: Money,
    pub income_adjustments: Option<Vec<Known<Adjustment>>>,
    /// Gains and losses on players sold, with loan fees, of the year and the two before.
    pub transfer_results: [Money; 3],
    pub in_europe: Option<Known<bool>>,
    /// The year's result.
    pub result: Money,
    /// Net equity at the year's end.
    pub equity: Money,
    /// Earlier seasons the club was found over the limit in.
    pub breaches: Option<Known<Vec<u16>>>,
}

/// What a breach costs the club.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Penalty {
    pub fine: Pence,
    pub points: u32,
    /// Transfer periods, from 1 July after the season, in which it can register nobody new.
    pub ban: u32,
}

impl Penalty {
    pub fn is_nothing(&self) -> bool {
        *self == Self::default()
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tested {
    pub working: Working,
    pub penalty: Penalty,
}

/// A cell of the scale: the fine's range in percent of the excess, points, periods banned.
type Cell = (u32, u32, u32, u32);

const NONE: Cell = (0, 0, 0, 0);

/// Anhang 3 V, by category, then the breach in a row (first, second, third or later),
/// then the ratio: over 70%, 80%, 90% and 100%.
const SCALE: [[[Cell; 4]; 3]; 3] = [
    [
        [(10, 25, 0, 0), (25, 50, 0, 0), (50, 75, 1, 0), (75, 100, 2, 1)],
        [(25, 50, 0, 0), (50, 75, 1, 0), (75, 100, 2, 1), (75, 100, 3, 2)],
        [(50, 75, 1, 0), (75, 100, 2, 0), (75, 100, 3, 1), (75, 100, 4, 2)],
    ],
    [
        [NONE, (10, 25, 0, 0), (25, 50, 1, 0), (50, 75, 2, 1)],
        [(10, 25, 0, 0), (25, 50, 0, 0), (50, 75, 2, 1), (75, 100, 3, 2)],
        [(25, 50, 0, 0), (50, 75, 2, 0), (75, 100, 3, 1), (75, 100, 4, 2)],
    ],
    [
        [(10, 25, 0, 0), (25, 50, 1, 0), (50, 75, 2, 1), (75, 100, 3, 2)],
        [(25, 50, 1, 0), (50, 75, 2, 1), (75, 100, 3, 2), (75, 100, 4, 2)],
        [(50, 75, 2, 0), (75, 100, 3, 1), (75, 100, 4, 2), (75, 100, 4, 2)],
    ],
];

/// The ratio's row in the scale; `None` at or under the limit. Each row begins past ten
/// points more than the one before.
fn band(ratio: &Ratio, limit_bps: u32) -> Option<usize> {
    (0..4u32).rev().find(|k| ratio.compare(limit_bps + k * 1_000).is_gt()).map(|k| k as usize)
}

/// Breaches in the seasons running straight up to `season`. A season inside the limit, or
/// one with no finding, starts the count again (IV.2).
fn in_a_row(breaches: &[u16], season: u16) -> usize {
    (0..season).rev().take_while(|s| breaches.contains(s)).count()
}

/// The penalty for an excess in ten-thousandths of a penny. The DFL sets the fine inside
/// the cell's range as it sees fit (II.3); the sim takes the middle.
fn penalty(phase: Phase, cell: Cell, excess: i128) -> Result<Penalty, RuleError> {
    let (low, high, points, ban) = cell;
    let halves = match phase {
        Phase::Nothing => return Ok(Penalty::default()),
        Phase::HalfFines => 1,
        Phase::Full => 2,
    };
    let fine = floor_pence(excess * i128::from((low + high) * halves) / 400)?;
    let full = phase == Phase::Full;
    Ok(Penalty { fine, points: if full { points } else { 0 }, ban: if full { ban } else { 0 } })
}

/// The transfer result that counts for a year: the three years' average, or the best of
/// one, two and three years' while clubs may choose.
fn transfer_result(rules: &Rules, years: [Pence; 3]) -> Result<Pence, RuleError> {
    let average = |n: i64| -> Result<Pence, RuleError> {
        Ok(Pence::new(Pence::sum(years[..n as usize].iter().copied())?.pence().div_euclid(n)))
    };
    if !rules.transfer_choice.value {
        return average(3);
    }
    Ok(average(1)?.max(average(2)?).max(average(3)?))
}

/// The test of one calendar year, and what follows from it.
pub fn test(rules: &Rules, part: Part, inputs: &Inputs) -> Result<Tested, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let mut spent = Vec::new();
    for (name, input, clause) in [
        ("player wages", &inputs.player_wages, "Anhang 1 I.1"),
        ("coach pay", &inputs.coach_pay, "Anhang 1 I.1"),
        ("social costs", &inputs.social_costs, "Anhang 1 I.1"),
        ("bonuses", &inputs.bonuses, "Anhang 1 I.1"),
        ("amortisation", &inputs.amortisation, "Anhang 1 I.2"),
        ("impairment", &inputs.impairment, "Anhang 1 I.2"),
        ("agent costs", &inputs.agent_costs, "Anhang 1 I.3"),
    ] {
        spent.push(cost(&mut lines, name, input, at, clause)?);
    }
    spent.push(adjust(&mut lines, "cost adjustments", &inputs.cost_adjustments, at)?);
    let squad_cost = Pence::sum(spent)?;
    if squad_cost.is_negative() {
        return Err(RuleError::Negative("squad cost after adjustments"));
    }
    lines.push(Line::new("squad cost", squad_cost, "§6(1) a-c"));

    let income = *need("operating income", &inputs.operating_income, at)?;
    lines.push(Line::new("operating income", income, "Anhang 1 II.1"));
    let adjusted = adjust(&mut lines, "income adjustments", &inputs.income_adjustments, at)?;
    let mut years = [Pence::ZERO; 3];
    let names = ["transfer result", "transfer result, the year before", "transfer result, two years before"];
    for (k, input) in inputs.transfer_results.iter().enumerate() {
        years[k] = *need("transfer results", input, at)?;
        let mut line = Line::new(names[k], years[k], "§6(4) b");
        line.counted = false;
        lines.push(line);
    }
    let traded = transfer_result(rules, years)?;
    lines.push(Line::new("transfer result counted", traded, "§6(4) b, §19(1)"));
    let revenue = Pence::sum([income, adjusted, traded])?;
    lines.push(Line::new("football revenue", revenue, "§6(1) d-e"));

    let europe = *need("a place in Europe", &inputs.in_europe, at)?;
    let result = *need("the year's result", &inputs.result, at)?;
    let equity = *need("net equity", &inputs.equity, at)?;
    for (name, amount) in [("the year's result", result), ("net equity", equity)] {
        let mut line = Line::new(name, amount, "Anhang 3 V.1");
        line.counted = false;
        lines.push(line);
    }
    let category = match (result.is_positive() || equity.is_positive(), europe) {
        (false, _) => Category::Uncovered,
        (true, true) => Category::Europe,
        (true, false) => Category::Home,
    };
    let before = in_a_row(need("earlier breaches", &inputs.breaches, at)?, rules.season);

    let year = i32::from(rules.season);
    let limit = &rules.limit_bps;
    let mut working = Working {
        source: rules.source,
        season: rules.season,
        assessed: at,
        periods: vec![
            Period { name: "cost and income", from: day(year, 1, 1), to: day(year, 12, 31) },
            Period { name: "transfer results", from: day(year - 2, 1, 1), to: day(year, 12, 31) },
        ],
        lines,
        ratio: Ratio::new(squad_cost, revenue),
        thresholds: Vec::new(),
        outcome: Outcome::new(inputs.standing, Finding::Within),
        reason: match part {
            Part::One => "part I, the year as planned: ".into(),
            Part::Two => "part II, the year as booked: ".into(),
        },
        not_covered: NOT_COVERED,
    };
    let Some(ratio) = working.ratio else {
        let reason = "football revenue is not positive";
        working.outcome = Outcome::new(inputs.standing, Finding::Adjudicate { reason });
        working.reason.push_str(reason);
        return Ok(Tested { working, penalty: Penalty::default() });
    };
    let allowed = i128::from(revenue.pence()) * i128::from(limit.value);
    working.thresholds.push(Threshold {
        name: "limit",
        bps: limit.value,
        limit: floor_pence(allowed)?,
        clause: limit.clause,
        unverified: limit.unverified,
    });
    let Some(band) = band(&ratio, limit.value) else {
        working.reason.push_str("within the limit");
        return Ok(Tested { working, penalty: Penalty::default() });
    };
    let excess = i128::from(squad_cost.pence()) * i128::from(WHOLE) - allowed;
    let over = ceil_pence(excess)?;
    let cell = SCALE[category as usize][before.min(2)][band];
    let penalty = penalty(rules.phase.value, cell, excess)?;
    let mut fine = Line::new("fine", penalty.fine, "Anhang 3 II, V")
        .flagged(Some("the DFL sets the fine within a range: the sim takes the middle"));
    fine.counted = false;
    working.lines.push(fine);
    working.reason.push_str(&format!(
        "over by {over}, breach {} in a row, {}: {}",
        before + 1,
        match category {
            Category::Europe => "in Europe and covered",
            Category::Home => "not in Europe and covered",
            Category::Uncovered => "a loss its equity does not cover",
        },
        match (rules.phase.value, penalty.is_nothing()) {
            (Phase::Nothing, _) => "no penalty in the first season (§19)".to_string(),
            (_, true) => "no penalty on the scale".into(),
            (phase, false) => format!(
                "a fine of {}{}{}{}",
                penalty.fine,
                if penalty.points > 0 { format!(", {} points", penalty.points) } else { String::new() },
                if penalty.ban > 0 { format!(", {} transfer period(s) without signings", penalty.ban) } else { String::new() },
                if phase == Phase::HalfFines { " (half, §19)" } else { "" },
            ),
        }
    ));
    let finding = match penalty.points {
        0 => Finding::Over { by: over },
        points => Finding::Points { over, points: u64::from(points) },
    };
    working.outcome = Outcome::new(inputs.standing, finding);
    Ok(Tested { working, penalty })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: NaiveDate = day(2028, 10, 10);

    fn known(pounds: i64) -> Money {
        Some(Known { value: Pence::new(pounds * 100), known_on: ON })
    }

    /// A club not in Europe with positive equity: cost and income in pounds.
    fn inputs(cost: i64, income: i64) -> Inputs {
        Inputs {
            assessed: ON,
            standing: Standing::Estimate,
            player_wages: known(cost),
            coach_pay: known(0),
            social_costs: known(0),
            bonuses: known(0),
            agent_costs: known(0),
            amortisation: known(0),
            impairment: known(0),
            cost_adjustments: Some(Vec::new()),
            operating_income: known(income),
            income_adjustments: Some(Vec::new()),
            transfer_results: [known(0), known(0), known(0)],
            in_europe: Some(Known { value: false, known_on: ON }),
            result: known(1),
            equity: known(1),
            breaches: Some(Known { value: Vec::new(), known_on: ON }),
        }
    }

    fn run(season: u16, inputs: &Inputs) -> Tested {
        test(&rules(season), Part::One, inputs).unwrap()
    }

    #[test]
    fn seventy_percent_is_inside_and_a_penny_more_is_not() {
        let mut at = inputs(70_000_000, 100_000_000);
        assert_eq!(run(2028, &at).working.outcome.finding(), Finding::Within);
        at.player_wages = Some(Known { value: Pence::new(7_000_000_001), known_on: ON });
        let over = run(2028, &at);
        assert_eq!(over.working.outcome.finding(), Finding::Over { by: Pence::new(1) });
        // The first breach under 80% costs a covered club outside Europe nothing.
        assert!(over.penalty.is_nothing());
    }

    /// By hand: £85m on £100m is £15m over. First breach, not in Europe, 80-90%: 10-25%,
    /// so 17.5% of £15m is £2.625m. In 2027/28 half of it; in 2026/27 nothing.
    #[test]
    fn a_fine_is_the_middle_of_its_range_and_phases_in() {
        let at = inputs(85_000_000, 100_000_000);
        let fine = |season| run(season, &at).penalty;
        assert_eq!(fine(2028), Penalty { fine: Pence::new(262_500_000), points: 0, ban: 0 });
        assert_eq!(fine(2027), Penalty { fine: Pence::new(131_250_000), points: 0, ban: 0 });
        assert!(fine(2026).is_nothing());
        assert!(matches!(run(2026, &at).working.outcome.finding(), Finding::Over { .. }));
    }

    /// By hand: £105m on £100m is £35m over. An uncovered loss, first breach: 75-100% of
    /// it is £30.625m, three points and two periods.
    #[test]
    fn a_loss_equity_does_not_cover_is_judged_by_the_hardest_table() {
        let mut at = inputs(105_000_000, 100_000_000);
        (at.result, at.equity) = (known(-1), known(-1));
        let full = Penalty { fine: Pence::new(3_062_500_000), points: 3, ban: 2 };
        assert_eq!(run(2028, &at).penalty, full);
        // Points and bans wait for the third season.
        assert_eq!(run(2027, &at).penalty, Penalty { fine: Pence::new(1_531_250_000), points: 0, ban: 0 });
        // Either a profit or positive equity takes it out of that table.
        for (result, equity) in [(1, -1), (-1, 1)] {
            (at.result, at.equity) = (known(result), known(equity));
            assert_eq!(run(2028, &at).penalty.points, 2);
        }
    }

    #[test]
    fn breaches_count_in_a_row_and_a_season_inside_starts_again() {
        let mut at = inputs(95_000_000, 100_000_000);
        let points = |breaches: &[u16], at: &mut Inputs| {
            at.breaches = Some(Known { value: breaches.to_vec(), known_on: ON });
            run(2030, at).penalty.points
        };
        assert_eq!(points(&[], &mut at), 1);
        assert_eq!(points(&[2028], &mut at), 1);
        assert_eq!(points(&[2029], &mut at), 2);
        assert_eq!(points(&[2028, 2029], &mut at), 3);
        assert_eq!(points(&[2026, 2027, 2028, 2029], &mut at), 3);
    }

    /// Three years of +60, 0 and −30: the average of three is 10, of two 30, of one 60.
    #[test]
    fn a_club_picks_its_transfer_years_only_while_the_rule_phases_in() {
        let mut at = inputs(0, 100);
        at.transfer_results = [known(60), known(0), known(-30)];
        let counted = |season| run(season, &at).working.line("transfer result counted").unwrap();
        assert_eq!(counted(2026), Pence::new(6_000));
        assert_eq!(counted(2027), Pence::new(6_000));
        assert_eq!(counted(2028), Pence::new(1_000));
        at.transfer_results = [known(-60), known(0), known(30)];
        assert_eq!(run(2027, &at).working.line("transfer result counted").unwrap(), Pence::new(-1_000));
    }

    /// The scale only ever gets harder: with the ratio, with each breach in a row, and from
    /// being covered outside Europe to in it to not being covered.
    #[test]
    fn the_scale_never_eases() {
        let at_least = |a: Cell, b: Cell| a.0 >= b.0 && a.1 >= b.1 && a.2 >= b.2 && a.3 >= b.3;
        for category in 0..3 {
            for row in 0..3 {
                for band in 0..4 {
                    let cell = SCALE[category][row][band];
                    assert!((1..=4).contains(&cell.2) || cell.2 == 0 && cell.3 == 0);
                    assert!(cell == NONE || (10..=75).contains(&cell.0) && cell.1 <= 100);
                    if band > 0 {
                        assert!(at_least(cell, SCALE[category][row][band - 1]));
                    }
                    if row > 0 {
                        assert!(at_least(cell, SCALE[category][row - 1][band]));
                    }
                    for easier in [Category::Home, Category::Europe] {
                        assert!(at_least(SCALE[Category::Uncovered as usize][row][band], SCALE[easier as usize][row][band]));
                    }
                }
            }
        }
    }

    #[test]
    fn more_cost_never_lowers_a_penalty_and_more_income_never_raises_it() {
        let mut seed: u64 = 0xdf1;
        let mut next = |span: i64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((seed >> 17) % span as u64) as i64
        };
        let harder = |a: Penalty, b: Penalty| a.fine >= b.fine && a.points >= b.points && a.ban >= b.ban;
        for _ in 0..3_000 {
            let (cost, income, more) = (next(200_000_000), 1 + next(200_000_000), 1 + next(20_000_000));
            let at = run(2028, &inputs(cost, income)).penalty;
            assert!(harder(run(2028, &inputs(cost + more, income)).penalty, at), "{cost} {income} {more}");
            assert!(harder(at, run(2028, &inputs(cost, income + more)).penalty), "{cost} {income} {more}");
        }
    }

    #[test]
    fn nothing_missing_passes_and_no_income_is_not_a_percentage() {
        let mut at = inputs(1, 0);
        let tested = run(2028, &at);
        assert!(matches!(tested.working.outcome.finding(), Finding::Adjudicate { .. }));
        assert!(tested.penalty.is_nothing());
        at.equity = None;
        assert_eq!(test(&rules(2028), Part::Two, &at), Err(RuleError::Missing("net equity")));
    }
}
