//! The Championship squad cost rule (EFL Regulations 2026/27, Appendix 5 Part 1): an
//! allowance in pounds from turnover, contracted trading and capped equity, and the
//! refusal a proposed registration would meet. The youth relief is not calculated: the
//! review does not say which side of its age, starts and salary limits qualifies, so a
//! granted relief enters as a cost adjustment.

use std::collections::BTreeSet;

use chrono::NaiveDate;

use super::{
    adjust, ceil_pence, cost, day, floor_pence, need, seen, Adjustment, Figure, Finding, Known,
    Line, Money, Outcome, Period, Ratio, RuleError, Standing, Threshold, Working, WHOLE,
};
use crate::finance::money::Pence;

/// One season's figures. A later season is another row.
#[derive(Clone, Debug)]
pub struct Rules {
    pub season: u16,
    pub source: &'static str,
    pub allowance_bps: Figure<u32>,
    /// Shares of year-one parachute less solidarity.
    pub baseline_bps: Figure<u32>,
    pub season_cap_bps: Figure<u32>,
    /// Baselines that the equity of this season and the ones before may total.
    pub rolling_baselines: Figure<u32>,
    pub cost_period: Figure<Period>,
    pub trading_period: Figure<Period>,
    /// From this day a proposed registration is tested as it is made.
    pub real_time_from: Figure<NaiveDate>,
    /// Agreements before this day fall under the club's permanent election.
    pub election_before: Figure<NaiveDate>,
}

/// What a deficit may lead to. None of it follows by formula.
pub const MEASURES: &[&str] = &[
    "registration refusal",
    "manager-cost consequences",
    "rectification",
    "embargo",
    "referral",
];

const NOT_COVERED: &[&str] = &[
    "youth relief: state a granted relief as a cost adjustment",
    "equity carry, consecutive tenure and transitional elections",
    "the effect of the election for pre-15 May 2026 agreements",
    "reporting deadlines, preventive review and the Rule 10 routes",
];

const fn figure<T>(value: T, clause: &'static str, unverified: Option<&'static str>) -> Figure<T> {
    Figure { value, clause, unverified }
}

static ROWS: [Rules; 1] = [Rules {
    season: 2026,
    source: "EFL Regulations 2026/27, Appendix 5 Part 1",
    allowance_bps: figure(8_500, "rule 4", None),
    baseline_bps: figure(2_500, "Annex C", None),
    season_cap_bps: figure(3_500, "Annex C", None),
    rolling_baselines: figure(
        3,
        "Annex C",
        Some("the rolling limit is read as covering this season and the two before"),
    ),
    cost_period: figure(
        Period { name: "cost", from: day(2026, 7, 1), to: day(2027, 6, 30) },
        "Appendix 5",
        None,
    ),
    trading_period: figure(
        Period { name: "trading", from: day(2026, 5, 1), to: day(2027, 4, 30) },
        "Annex B",
        Some("read as the 1 May to 30 April that opens before this season's cost period"),
    ),
    real_time_from: figure(
        day(2027, 1, 1),
        "rule 15",
        Some("the review says the January 2027 window, not which day"),
    ),
    election_before: figure(
        day(2026, 5, 15),
        "Annex B",
        Some("the effect of the election on an earlier agreement is unread"),
    ),
}];

/// The row for the season starting in `season`, if one has been reviewed.
pub fn rules(season: u16) -> Option<&'static Rules> {
    ROWS.iter().find(|r| r.season == season)
}

const CARRIED: Option<&str> = Some("carried from 2026/27; no later season's text has been read");

/// The row for any season from 2026/27 on: one nobody has reviewed carries the last
/// reviewed figures with its own dates, and says so. Registrations are tested as they are
/// made from its first day, the phase-in being over.
pub fn carried(season: u16) -> Rules {
    let row = &ROWS[0];
    if season <= row.season {
        return row.clone();
    }
    let year = i32::from(season);
    let period = |name, from, to| Period { name, from, to };
    fn carry<T: Copy>(value: T, from: &Figure<T>) -> Figure<T> {
        Figure { value, clause: from.clause, unverified: from.unverified.or(CARRIED) }
    }
    Rules {
        season,
        source: row.source,
        allowance_bps: carry(row.allowance_bps.value, &row.allowance_bps),
        baseline_bps: carry(row.baseline_bps.value, &row.baseline_bps),
        season_cap_bps: carry(row.season_cap_bps.value, &row.season_cap_bps),
        rolling_baselines: carry(row.rolling_baselines.value, &row.rolling_baselines),
        cost_period: carry(period("cost", day(year, 7, 1), day(year + 1, 6, 30)), &row.cost_period),
        trading_period: carry(period("trading", day(year, 5, 1), day(year + 1, 4, 30)), &row.trading_period),
        real_time_from: Figure { unverified: CARRIED, ..carry(day(year, 7, 1), &row.real_time_from) },
        election_before: row.election_before,
    }
}

/// A contracted trading flow: positive received, negative paid. A contingency is given
/// once satisfied. Paying late does not move the contracted day.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Instalment {
    pub key: String,
    pub agreed: NaiveDate,
    pub due: NaiveDate,
    pub amount: Pence,
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    pub turnover: Money,
    pub trading: Option<Vec<Known<Instalment>>>,
    pub player_costs: Money,
    pub manager_costs: Money,
    /// Agent fees not already inside the player or manager costs.
    pub agent_fees: Money,
    pub cost_adjustments: Option<Vec<Known<Adjustment>>>,
    pub parachute_year_one: Money,
    pub solidarity: Money,
    /// Equity put in this season with evidence that it qualifies.
    pub equity_funds: Money,
    /// Equity already counted in the two seasons before.
    pub equity_used_before: Money,
}

/// Adds the trading flows to the working and returns those inside the trading period.
fn trading(
    rules: &Rules,
    inputs: &Inputs,
    lines: &mut Vec<Line>,
) -> Result<Pence, RuleError> {
    let list = inputs.trading.as_ref().ok_or(RuleError::Missing("trading"))?;
    let (period, election) = (&rules.trading_period, &rules.election_before);
    let mut keys = BTreeSet::new();
    let mut counted = Vec::new();
    for known in list {
        let item = seen(&known.value.key, known, inputs.assessed)?;
        if !keys.insert(item.key.as_str()) {
            return Err(RuleError::Duplicate(item.key.clone()));
        }
        let mut line = Line::new(format!("trading: {}", item.key), item.amount, period.clause);
        line.counted = period.value.holds(item.due);
        if line.counted {
            counted.push(item.amount);
            if item.agreed < election.value {
                line.unverified = election.unverified;
            }
        }
        lines.push(line);
    }
    Ok(Pence::sum(counted)?)
}

/// The qualifying equity that counts: the funds shown, within the season's cap and what
/// is left of the rolling limit. A cap is not funding.
fn equity(rules: &Rules, inputs: &Inputs, lines: &mut Vec<Line>) -> Result<Pence, RuleError> {
    let at = inputs.assessed;
    let parachute =
        cost(lines, "year-one parachute", &inputs.parachute_year_one, at, "Annex C")?;
    let solidarity = cost(lines, "solidarity", &inputs.solidarity, at, "Annex C")?;
    let funds = cost(lines, "equity funds", &inputs.equity_funds, at, "Annex C")?;
    let used = cost(lines, "equity used before", &inputs.equity_used_before, at, "Annex C")?;
    let difference = parachute.checked_sub(solidarity)?;
    if difference.is_negative() {
        return Err(RuleError::OutOfRange("solidarity"));
    }
    let share = |bps: u32| floor_pence(i128::from(difference.pence()) * i128::from(bps));
    let baseline = share(rules.baseline_bps.value)?;
    let season_cap = share(rules.season_cap_bps.value)?;
    let rolling = floor_pence(
        i128::from(difference.pence())
            * i128::from(rules.baseline_bps.value)
            * i128::from(rules.rolling_baselines.value),
    )?;
    let left = rolling.checked_sub(used)?.max(Pence::ZERO);
    let allowed = funds.min(season_cap).min(left);
    let clause = rules.season_cap_bps.clause;
    lines.push(Line::new("equity baseline", baseline, clause));
    lines.push(Line::new("equity season cap", season_cap, clause));
    lines.push(
        Line::new("equity rolling limit", rolling, clause)
            .flagged(rules.rolling_baselines.unverified),
    );
    lines.push(Line::new("equity counted", allowed, clause));
    Ok(allowed)
}

/// The test: 85% of turnover and trading, plus equity, against the period's costs.
pub fn test(rules: &Rules, inputs: &Inputs) -> Result<Working, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let turnover = *need("turnover", &inputs.turnover, at)?;
    lines.push(Line::new("turnover", turnover, "rule 4: relevant turnover"));
    let traded = trading(rules, inputs, &mut lines)?;
    let period = rules.trading_period.unverified;
    lines.push(Line::new("net trading", traded, "Annex B").flagged(period));
    let equity = equity(rules, inputs, &mut lines)?;

    let mut spent = Vec::new();
    for (name, input) in [
        ("player costs", &inputs.player_costs),
        ("manager costs", &inputs.manager_costs),
        ("agent fees", &inputs.agent_fees),
    ] {
        spent.push(cost(&mut lines, name, input, at, "rule 4: included costs")?);
    }
    spent.push(adjust(&mut lines, "cost adjustments", &inputs.cost_adjustments, at)?);
    let included = Pence::sum(spent)?;
    if included.is_negative() {
        return Err(RuleError::Negative("included cost after adjustments"));
    }

    // Exact amounts, in ten-thousandths of a penny.
    let base = turnover.checked_add(traded)?;
    let share = i128::from(base.pence()) * i128::from(rules.allowance_bps.value);
    let allowable = share + i128::from(equity.pence()) * i128::from(WHOLE);
    let room = allowable - i128::from(included.pence()) * i128::from(WHOLE);
    let headroom = floor_pence(room)?;
    lines.push(Line::new("allowable", floor_pence(allowable)?, "rule 4"));
    lines.push(Line::new("included cost", included, "rule 4"));
    lines.push(Line::new("headroom", headroom, "rule 4"));

    let (finding, reason) = if !turnover.is_positive() {
        let reason = "relevant turnover is not positive";
        (Finding::Adjudicate { reason }, reason.to_string())
    } else if room < 0 {
        let over = ceil_pence(-room)?;
        let reason = format!("short by {over}: open to measures, with no automatic points or fine");
        (Finding::Referred { over, range: MEASURES }, reason)
    } else {
        (Finding::Within, format!("{headroom} remaining"))
    };
    let allowance = &rules.allowance_bps;
    Ok(Working {
        source: rules.source,
        season: rules.season,
        assessed: at,
        periods: vec![rules.cost_period.value, rules.trading_period.value],
        lines,
        ratio: Ratio::new(included, base),
        thresholds: vec![Threshold {
            name: "allowable",
            bps: allowance.value,
            limit: floor_pence(allowable)?,
            clause: allowance.clause,
            unverified: allowance.unverified,
        }],
        outcome: Outcome::new(inputs.standing, finding),
        reason,
        not_covered: NOT_COVERED,
    })
}

/// What a proposed registration would add.
#[derive(Clone, Debug, Default)]
pub struct Proposal {
    pub costs: Vec<Known<Adjustment>>,
    pub instalments: Vec<Known<Instalment>>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Registration {
    /// Real-time testing has not reached this window; other controls still apply.
    NotYetTested,
    Allowed { headroom: Pence },
    Refused { short_by: Pence },
    /// The inputs must be adjudicated first.
    Unavailable,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Quote {
    pub before: Working,
    pub after: Working,
    pub registration: Registration,
    /// What the date the registration control starts rests on.
    pub unverified: Option<&'static str>,
}

/// The working without and with a proposal, so the difference shows before anyone commits.
pub fn quote(rules: &Rules, inputs: &Inputs, proposal: &Proposal) -> Result<Quote, RuleError> {
    let before = test(rules, inputs)?;
    let mut with = inputs.clone();
    if let Some(costs) = &mut with.cost_adjustments {
        costs.extend(proposal.costs.iter().cloned());
    }
    if let Some(trading) = &mut with.trading {
        trading.extend(proposal.instalments.iter().cloned());
    }
    let after = test(rules, &with)?;
    let registration = match after.outcome.finding() {
        _ if inputs.assessed < rules.real_time_from.value => Registration::NotYetTested,
        Finding::Referred { over, .. } => Registration::Refused { short_by: over },
        Finding::Adjudicate { .. } => Registration::Unavailable,
        _ => Registration::Allowed { headroom: after.line("headroom").unwrap_or_default() },
    };
    let unverified = rules.real_time_from.unverified;
    Ok(Quote { before, after, registration, unverified })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::finance::FinanceError;

    fn pounds(pounds: i64) -> Pence {
        Pence::pounds(pounds).unwrap()
    }

    fn known<T>(value: T) -> Option<Known<T>> {
        Some(Known { value, known_on: day(2026, 7, 1) })
    }

    fn flow(key: &str, due: NaiveDate, amount: Pence) -> Known<Instalment> {
        let value = Instalment { key: key.into(), agreed: day(2026, 7, 1), due, amount };
        Known { value, known_on: day(2026, 7, 1) }
    }

    fn charge(key: &str, amount: Pence) -> Known<Adjustment> {
        let value = Adjustment { key: key.into(), clause: "rule 4".into(), amount };
        Known { value, known_on: day(2026, 7, 1) }
    }

    /// The review's club: £30m turnover, £4m net trading spend, £3m equity, £24.6m cost.
    fn example() -> Inputs {
        Inputs {
            assessed: day(2027, 1, 10),
            standing: Standing::Estimate,
            turnover: known(pounds(30_000_000)),
            trading: Some(vec![flow("net", day(2026, 8, 1), pounds(-4_000_000))]),
            player_costs: known(pounds(24_600_000)),
            manager_costs: known(Pence::ZERO),
            agent_fees: known(Pence::ZERO),
            cost_adjustments: Some(Vec::new()),
            parachute_year_one: known(pounds(51_300_000)),
            solidarity: known(pounds(5_580_000)),
            equity_funds: known(pounds(3_000_000)),
            equity_used_before: known(Pence::ZERO),
        }
    }

    fn run(inputs: &Inputs) -> Working {
        test(rules(2026).unwrap(), inputs).unwrap()
    }

    fn headroom(inputs: &Inputs) -> Pence {
        run(inputs).line("headroom").unwrap()
    }

    #[test]
    fn the_review_example_and_its_boundary() {
        let working = run(&example());
        assert_eq!(working.line("allowable"), Some(pounds(25_100_000)));
        assert_eq!(working.line("headroom"), Some(pounds(500_000)));
        assert_eq!(working.outcome, Outcome::Estimate(Finding::Within));

        let mut at = example();
        at.cost_adjustments = Some(vec![charge("add", pounds(500_000))]);
        assert_eq!(headroom(&at), Pence::ZERO);
        assert_eq!(run(&at).outcome.finding(), Finding::Within);
        at.cost_adjustments = Some(vec![charge("add", Pence::new(50_000_001))]);
        let over = Finding::Referred { over: Pence::new(1), range: MEASURES };
        assert_eq!(run(&at).outcome.finding(), over);
        at.cost_adjustments = Some(vec![charge("add", Pence::new(49_999_999))]);
        assert_eq!(headroom(&at), Pence::new(1));
    }

    #[test]
    fn a_purchase_instalment_takes_85_percent_of_itself() {
        let mut bought = example();
        let trading = bought.trading.as_mut().unwrap();
        trading.push(flow("purchase", day(2026, 9, 1), pounds(-1_000_000)));
        let lost = headroom(&example()).checked_sub(headroom(&bought)).unwrap();
        assert_eq!(lost, pounds(850_000));
    }

    #[test]
    fn a_sale_counts_in_the_period_each_instalment_falls_due() {
        // £7m in August 2026 and £3m in August 2027.
        let mut sold = example();
        let trading = sold.trading.as_mut().unwrap();
        trading.push(flow("first", day(2026, 8, 15), pounds(7_000_000)));
        trading.push(flow("second", day(2027, 8, 15), pounds(3_000_000)));
        let gain = headroom(&sold).checked_sub(headroom(&example())).unwrap();
        assert_eq!(gain, pounds(5_950_000));
        let later = run(&sold);
        let second = later.lines.iter().find(|l| l.name == "trading: second").unwrap();
        assert!(!second.counted);

        // The next season's row would take the second; its share of the £3m is £2.55m.
        let mut next = example();
        next.trading = Some(Vec::new());
        let without = headroom(&next);
        next.trading = Some(vec![flow("second", day(2027, 4, 30), pounds(3_000_000))]);
        assert_eq!(headroom(&next).checked_sub(without).unwrap(), pounds(2_550_000));
    }

    #[test]
    fn april_and_may_fall_in_different_trading_periods() {
        // A club closing its books on 31 May still trades to 30 April.
        let with = |due: NaiveDate| {
            let mut inputs = example();
            inputs.trading = Some(vec![flow("x", due, pounds(1_000_000))]);
            run(&inputs).line("net trading").unwrap()
        };
        assert_eq!(with(day(2026, 4, 30)), Pence::ZERO);
        assert_eq!(with(day(2026, 5, 1)), pounds(1_000_000));
        assert_eq!(with(day(2027, 4, 30)), pounds(1_000_000));
        assert_eq!(with(day(2027, 5, 1)), Pence::ZERO);
        assert_eq!(with(day(2027, 5, 31)), Pence::ZERO);
    }

    #[test]
    fn the_equity_baseline_cap_and_rolling_limit() {
        let working = run(&example());
        assert_eq!(working.line("equity baseline"), Some(pounds(11_430_000)));
        assert_eq!(working.line("equity season cap"), Some(pounds(16_002_000)));
        assert_eq!(working.line("equity rolling limit"), Some(pounds(34_290_000)));
        assert_eq!(working.line("equity counted"), Some(pounds(3_000_000)));

        let counted = |funds: Pence, used: Pence| {
            let mut inputs = example();
            inputs.equity_funds = known(funds);
            inputs.equity_used_before = known(used);
            run(&inputs).line("equity counted").unwrap()
        };
        let cap = pounds(16_002_000);
        let penny = Pence::new(1);
        let under = cap.checked_sub(penny).unwrap();
        assert_eq!(counted(under, Pence::ZERO), under);
        assert_eq!(counted(cap.checked_add(penny).unwrap(), Pence::ZERO), cap);
        // Nothing shown is nothing counted, whatever the cap.
        assert_eq!(counted(Pence::ZERO, Pence::ZERO), Pence::ZERO);
        // £34.29m less £30m used leaves £4.29m.
        assert_eq!(counted(cap, pounds(30_000_000)), pounds(4_290_000));
        assert_eq!(counted(cap, pounds(40_000_000)), Pence::ZERO);
    }

    #[test]
    fn a_registration_is_refused_from_the_january_window() {
        let rules = rules(2026).unwrap();
        let mut proposal = Proposal::default();
        proposal.costs.push(charge("signing", pounds(500_000)));
        let fits = quote(rules, &example(), &proposal).unwrap();
        assert_eq!(fits.registration, Registration::Allowed { headroom: Pence::ZERO });
        proposal.instalments.push(flow("fee", day(2027, 2, 1), pounds(-1_000_000)));
        let over = quote(rules, &example(), &proposal).unwrap();
        assert_eq!(over.registration, Registration::Refused { short_by: pounds(850_000) });
        assert_eq!(over.before.line("headroom"), Some(pounds(500_000)));
        assert_eq!(over.after.line("headroom"), Some(pounds(-850_000)));

        let mut summer = example();
        summer.assessed = day(2026, 12, 31);
        let quoted = quote(rules, &summer, &proposal).unwrap();
        assert_eq!(quoted.registration, Registration::NotYetTested);
        summer.assessed = day(2027, 1, 1);
        let quoted = quote(rules, &summer, &proposal).unwrap();
        assert_eq!(quoted.registration, Registration::Refused { short_by: pounds(850_000) });
    }

    #[test]
    fn no_turnover_is_never_a_pass() {
        for turnover in [Pence::ZERO, Pence::new(-1)] {
            let mut inputs = example();
            inputs.turnover = known(turnover);
            inputs.player_costs = known(Pence::ZERO);
            inputs.trading = Some(Vec::new());
            assert!(matches!(run(&inputs).outcome.finding(), Finding::Adjudicate { .. }));
            let quoted = quote(rules(2026).unwrap(), &inputs, &Proposal::default()).unwrap();
            assert_eq!(quoted.registration, Registration::Unavailable);
        }
    }

    #[test]
    fn a_missing_input_is_named_and_an_unseen_one_refused() {
        let rules = rules(2026).unwrap();
        let refused = |edit: &dyn Fn(&mut Inputs)| {
            let mut changed = example();
            edit(&mut changed);
            test(rules, &changed).unwrap_err()
        };
        assert_eq!(refused(&|i| i.turnover = None), RuleError::Missing("turnover"));
        assert_eq!(refused(&|i| i.trading = None), RuleError::Missing("trading"));
        assert_eq!(refused(&|i| i.player_costs = None), RuleError::Missing("player costs"));
        assert_eq!(refused(&|i| i.manager_costs = None), RuleError::Missing("manager costs"));
        assert_eq!(refused(&|i| i.agent_fees = None), RuleError::Missing("agent fees"));
        assert_eq!(refused(&|i| i.cost_adjustments = None), RuleError::Missing("cost adjustments"));
        assert_eq!(
            refused(&|i| i.parachute_year_one = None),
            RuleError::Missing("year-one parachute")
        );
        assert_eq!(refused(&|i| i.solidarity = None), RuleError::Missing("solidarity"));
        assert_eq!(refused(&|i| i.equity_funds = None), RuleError::Missing("equity funds"));
        assert_eq!(
            refused(&|i| i.equity_used_before = None),
            RuleError::Missing("equity used before")
        );
        let later = Known { value: pounds(1), known_on: day(2027, 1, 11) };
        assert!(matches!(refused(&|i| i.turnover = Some(later)), RuleError::Unseen { .. }));
        let mut unseen = flow("later", day(2027, 2, 1), pounds(1));
        unseen.known_on = day(2027, 1, 11);
        assert!(matches!(
            refused(&|i| i.trading = Some(vec![unseen.clone()])),
            RuleError::Unseen { .. }
        ));
        let twice = flow("same", day(2026, 8, 1), pounds(1));
        assert_eq!(
            refused(&|i| i.trading = Some(vec![twice.clone(), twice.clone()])),
            RuleError::Duplicate("same".into())
        );
        assert_eq!(
            refused(&|i| i.solidarity = known(pounds(60_000_000))),
            RuleError::OutOfRange("solidarity")
        );
    }

    #[test]
    fn overflow_is_an_error() {
        let mut huge = example();
        huge.turnover = known(Pence::new(i64::MAX));
        huge.trading = Some(vec![flow("x", day(2026, 8, 1), Pence::new(1))]);
        assert_eq!(test(rules(2026).unwrap(), &huge), Err(FinanceError::Overflow.into()));
    }

    #[test]
    fn an_old_agreement_and_the_read_dates_are_flagged() {
        let mut old = example();
        let mut early = flow("early", day(2026, 8, 1), pounds(1));
        early.value.agreed = day(2026, 5, 14);
        old.trading = Some(vec![early]);
        let election = rules(2026).unwrap().election_before.unverified.unwrap();
        assert!(run(&old).unverified().contains(election));
        assert!(!run(&example()).unverified().contains(election));
        assert_eq!(run(&example()).periods.len(), 2);
    }

    #[test]
    fn more_cost_never_helps_and_more_turnover_never_hurts() {
        let mut seed: u64 = 0xe71;
        let mut next = |span: i64| {
            seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            ((seed >> 17) % span as u64) as i64
        };
        for _ in 0..4_000 {
            let cost = next(5_000_000_000);
            let turnover = next(6_000_000_000) - 500_000_000;
            let more = 1 + next(500_000_000);
            let at = |c: i64, t: i64| {
                let mut inputs = example();
                inputs.player_costs = known(Pence::new(c));
                inputs.turnover = known(Pence::new(t));
                let working = run(&inputs);
                let bad = match working.outcome.finding() {
                    Finding::Within => 0,
                    Finding::Referred { .. } => 1,
                    _ => 2,
                };
                (bad, working.line("headroom").unwrap())
            };
            let (before, costlier, richer) =
                (at(cost, turnover), at(cost + more, turnover), at(cost, turnover + more));
            assert!(costlier.0 >= before.0 && costlier.1 <= before.1);
            assert!(richer.0 <= before.0 && richer.1 >= before.1);
        }
    }
}
