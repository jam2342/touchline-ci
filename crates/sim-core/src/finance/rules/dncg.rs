//! The DNCG's two tests of a Ligue 1 or Ligue 2 club's budget (Annexe à la convention
//! FFF/LFP 2026/2027, art. 11 e and annexe 3): squad pay, amortisation and agents over
//! eligible income at most 70%, and equity funds at least the eligible liabilities. A
//! club over 70% whose own funds cover the excess is let off. For the rest the text lists
//! measures the commission may take and gives no scale for them, so a breach is referred
//! and never priced. See [the rule note](../../../../../planning/rules/france.md).

use chrono::NaiveDate;

use super::{
    adjust, ceil_pence, cost, day, floor_pence, need, Adjustment, Figure, Finding, Known, Line, Money, Outcome, Period,
    Ratio, RuleError, Standing, Threshold, Working, WHOLE,
};
use crate::finance::money::Pence;

const SOURCE: &str = "Annexe à la convention FFF/LFP 2026/2027, version of 8 September 2026";
const NOT_COVERED: &[&str] = &[
    "the look at the budget by 15 May, before the season's divisions are settled",
    "the commission's general view of a club's position, which it may act on alone",
    "Ligue 3's own wage limit from 2027/28: the text was not read",
];

/// What the commission may do about a breach (art. 11 i, annexe 2 1 b). Nothing says how
/// much of any of it.
pub const MEASURES: &[&str] = &[
    "a ban on signing players, whole or in part",
    "signings approved one by one within a capped budget or wage bill",
    "a limit on incoming transfers",
    "relegation, or no promotion",
    "exclusion from competitions",
    "a fine of €3,000 to €50,000",
    "no new contracts registered for one or more seasons",
    "a points deduction",
];

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// The calendar year the season starts in.
    pub season: u16,
    pub source: &'static str,
    pub wage_bps: Figure<u32>,
    pub equity_bps: Figure<u32>,
    /// The day the updated budget is looked at.
    pub reviewed: Figure<NaiveDate>,
}

/// The row for any season from 2026/27 on, as the text stands.
pub fn rules(season: u16) -> Rules {
    let season = season.max(2026);
    let later = (season > 2026).then_some("the text for 2026/27; later amendments are unknown");
    Rules {
        season,
        source: SOURCE,
        wage_bps: Figure { value: 7_000, clause: "art. 11 e 1", unverified: later },
        equity_bps: Figure { value: WHOLE, clause: "art. 11 e 2", unverified: later },
        reviewed: Figure {
            value: day(i32::from(season), 10, 31),
            clause: "annexe 3",
            unverified: Some("the text says 31 October \"as a rule\""),
        },
    }
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    pub player_wages: Money,
    pub coach_pay: Money,
    pub social_costs: Money,
    pub image_fees: Money,
    pub agent_costs: Money,
    pub amortisation: Money,
    pub impairment: Money,
    pub cost_adjustments: Option<Vec<Known<Adjustment>>>,
    pub operating_income: Money,
    /// Gains and losses on players sold, with loan fees.
    pub transfer_result: Money,
    pub income_adjustments: Option<Vec<Known<Adjustment>>>,
    /// Equity on the last season's balance sheet, without grants or revaluations.
    pub equity: Money,
    /// Shareholders' loans locked for the season, and those that are not.
    pub locked_loans: Money,
    pub open_loans: Money,
    /// Financial and other long debt, without stadium or transfer debt, and the cash that
    /// comes off it.
    pub debt: Money,
    pub cash: Money,
    /// The club changed hands this season or in one of the two before.
    pub new_owner: Option<Known<bool>>,
}

pub fn test(rules: &Rules, inputs: &Inputs) -> Result<Working, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let mut spent = Vec::new();
    for (name, input, clause) in [
        ("player wages", &inputs.player_wages, "annexe 3 1 a"),
        ("head coach", &inputs.coach_pay, "annexe 3 1 a"),
        ("social charges", &inputs.social_costs, "annexe 3 1 a"),
        ("image fees", &inputs.image_fees, "annexe 3 1 a"),
        ("agent costs", &inputs.agent_costs, "annexe 3 1"),
        ("amortisation", &inputs.amortisation, "annexe 3 1 b"),
        ("impairment", &inputs.impairment, "annexe 3 1 b"),
    ] {
        spent.push(cost(&mut lines, name, input, at, clause)?);
    }
    spent.push(adjust(&mut lines, "cost adjustment", &inputs.cost_adjustments, at)?);
    let squad = Pence::sum(spent)?;
    if squad.is_negative() {
        return Err(RuleError::Negative("squad cost"));
    }
    lines.push(Line::new("squad cost", squad, "annexe 3 1"));

    let operating = *need("operating income", &inputs.operating_income, at)?;
    let transfers = *need("transfer result", &inputs.transfer_result, at)?;
    lines.push(Line::new("operating income", operating, "annexe 3 1 c"));
    lines.push(Line::new("transfer result", transfers, "annexe 3 1 c"));
    let income = Pence::sum([operating, transfers, adjust(&mut lines, "income adjustment", &inputs.income_adjustments, at)?])?;
    // The CLI and the filings read a club's income under this name.
    lines.push(Line::new("football revenue", income, "annexe 3 1 c"));

    let equity = *need("equity", &inputs.equity, at)?;
    lines.push(Line::new("equity", equity, "annexe 3 2 a"));
    let locked = cost(&mut lines, "locked shareholder loans", &inputs.locked_loans, at, "annexe 3 2 a")?;
    let open = cost(&mut lines, "other shareholder loans", &inputs.open_loans, at, "annexe 3 2 b")?;
    let debt = cost(&mut lines, "long debt", &inputs.debt, at, "annexe 3 2 b")?;
    let cash = cost(&mut lines, "cash", &inputs.cash, at, "annexe 3 2 b")?;
    let funds = Pence::sum([equity, locked])?;
    let owed = Pence::sum([debt, open])?.checked_sub(cash)?;
    lines.push(Line::new("equity funds", funds, "annexe 3 2 a"));
    lines.push(Line::new("eligible liabilities", owed, "annexe 3 2 b"));
    let new_owner = *need("change of owner", &inputs.new_owner, at)?;

    let whole = i128::from(WHOLE);
    let bps = i128::from(rules.wage_bps.value);
    let scaled = i128::from(income.pence().max(0)) * bps;
    let limit = floor_pence(scaled)?;
    let excess = ceil_pence((i128::from(squad.pence()) * whole - scaled).max(0))?;
    lines.push(Line::new("over 70%", excess, "art. 11 e 1"));
    let solid = i128::from(funds.pence()) * whole >= i128::from(owed.pence()) * i128::from(rules.equity_bps.value);

    let (finding, reason) = if !excess.is_positive() {
        if solid {
            (Finding::Within, "inside both tests".to_string())
        } else {
            let short = owed.checked_sub(funds)?;
            (Finding::Over { by: short }, format!("inside 70%, but its funds are {short} less than its eligible liabilities: \
                the text names no measure for that alone"))
        }
    } else if equity.is_positive() && solid && funds >= excess {
        (Finding::Within, format!("{excess} over 70%, which its own funds of {funds} cover: no measure"))
    } else if equity.is_positive() && solid && new_owner {
        (Finding::Within, format!("{excess} over 70% in the first three seasons of a new owner: no measure"))
    } else {
        let why = if !equity.is_positive() {
            "its equity is not positive".to_string()
        } else if !solid {
            "its funds are less than its eligible liabilities".to_string()
        } else {
            format!("its funds of {funds} do not cover that")
        };
        (Finding::Referred { over: excess, range: MEASURES },
            format!("{excess} over 70% and {why}: for the commission, which has no published scale"))
    };
    let year = i32::from(rules.season);
    Ok(Working {
        source: rules.source,
        season: rules.season,
        assessed: at,
        periods: vec![Period { name: "budget", from: day(year, 7, 1), to: day(year + 1, 6, 30) }],
        lines,
        ratio: Ratio::new(squad, income),
        thresholds: vec![Threshold {
            name: "Limit",
            bps: rules.wage_bps.value,
            limit,
            clause: rules.wage_bps.clause,
            unverified: rules.wage_bps.unverified,
        }],
        outcome: Outcome::new(inputs.standing, finding),
        reason,
        not_covered: NOT_COVERED,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const ON: NaiveDate = day(2026, 10, 31);

    fn m(millions: i64) -> Money {
        Some(Known { value: Pence::new(millions * 100_000_000), known_on: ON })
    }

    /// A budget of £100m, a squad of `squad`, equity, locked loans, open loans, debt and
    /// cash, all in millions.
    fn budget(squad: i64, [equity, locked, open, debt, cash]: [i64; 5]) -> Inputs {
        Inputs {
            assessed: ON,
            standing: Standing::Filed,
            player_wages: m(squad - 25),
            coach_pay: m(1),
            social_costs: m(10),
            image_fees: m(1),
            agent_costs: m(3),
            amortisation: m(9),
            impairment: m(1),
            cost_adjustments: Some(Vec::new()),
            operating_income: m(80),
            transfer_result: m(20),
            income_adjustments: Some(Vec::new()),
            equity: m(equity),
            locked_loans: m(locked),
            open_loans: m(open),
            debt: m(debt),
            cash: m(cash),
            new_owner: Some(Known { value: false, known_on: ON }),
        }
    }

    fn found(inputs: &Inputs) -> Finding {
        test(&rules(2026), inputs).unwrap().outcome.finding()
    }

    fn pounds(millions: i64) -> Pence {
        Pence::new(millions * 100_000_000)
    }

    /// Every branch of article 11 e, by hand on an eligible income of £80m + £20m: the
    /// limit is £70m.
    #[test]
    fn article_11_by_hand() {
        let referred = |over: i64| Finding::Referred { over: pounds(over), range: MEASURES };
        for (squad, sheet, expected) in [
            // At 70% exactly, with funds of 10 + 5 against 20 − 5: both tests met.
            (70, [10, 5, 0, 20, 5], Finding::Within),
            // One more of debt and the second test is missed by one, with no measure named.
            (70, [10, 5, 0, 21, 5], Finding::Over { by: pounds(1) }),
            // 10 over 70%, and funds of 10 cover it exactly.
            (80, [10, 0, 0, 10, 0], Finding::Within),
            // 11 over it: they do not.
            (81, [10, 0, 0, 10, 0], referred(11)),
            // Locked loans are funds; open ones are debt.
            (81, [6, 5, 0, 10, 0], Finding::Within),
            (81, [6, 0, 5, 10, 0], referred(11)),
            // Funds that cover the excess and not the debt.
            (75, [10, 0, 0, 11, 0], referred(5)),
            // Loans cannot stand in for equity: it must be positive itself.
            (75, [0, 90, 0, 10, 0], referred(5)),
            // More cash than debt leaves nothing to cover.
            (71, [1, 0, 0, 5, 40], Finding::Within),
        ] {
            assert_eq!(found(&budget(squad, sheet)), expected, "{squad} {sheet:?}");
        }
    }

    /// A new owner's first three seasons need the equity test and not the cover.
    #[test]
    fn a_new_owner_is_let_off_only_with_sound_equity() {
        let new = |squad, sheet| Inputs { new_owner: Some(Known { value: true, known_on: ON }), ..budget(squad, sheet) };
        assert_eq!(found(&new(95, [10, 0, 0, 10, 0])), Finding::Within);
        assert!(matches!(found(&new(95, [10, 0, 0, 11, 0])), Finding::Referred { .. }));
        assert!(matches!(found(&new(95, [-1, 50, 0, 10, 0])), Finding::Referred { .. }));
    }

    #[test]
    fn the_limit_turns_on_a_penny_and_nothing_is_guessed() {
        let mut inputs = budget(70, [10, 0, 0, 20, 0]);
        // Inside 70% the equity gap shows; a penny more squad and the wage test comes first.
        assert_eq!(found(&inputs), Finding::Over { by: pounds(10) });
        inputs.player_wages = Some(Known { value: Pence::new(4_500_000_001), known_on: ON });
        assert_eq!(found(&inputs), Finding::Referred { over: Pence::new(1), range: MEASURES });
        // No income: no ratio, and the whole squad is over.
        let none = Inputs { operating_income: m(0), transfer_result: m(0), ..budget(70, [10, 0, 0, 5, 0]) };
        let working = test(&rules(2026), &none).unwrap();
        assert_eq!((working.ratio, working.line("over 70%")), (None, Some(pounds(70))));
        // A missing figure is an error, and so is one nobody could have known.
        assert_eq!(test(&rules(2026), &Inputs { equity: None, ..none.clone() }), Err(RuleError::Missing("equity")));
        let late = Some(Known { value: Pence::ZERO, known_on: ON.succ_opt().unwrap() });
        assert!(matches!(test(&rules(2026), &Inputs { cash: late, ..none }), Err(RuleError::Unseen { .. })));
    }

    /// Whatever the sheet, more squad cost never helps, more equity never hurts, and no
    /// finding carries points.
    #[test]
    fn spending_never_helps_and_equity_never_hurts() {
        let rank = |f: Finding| match f {
            Finding::Within => 0,
            Finding::Over { .. } => 1,
            Finding::Referred { .. } => 2,
            _ => panic!("the rule has no scale"),
        };
        for debt in [0, 10, 40] {
            for cash in [0, 15] {
                for equity in (-10..=40).step_by(5) {
                    let mut last = 0;
                    for squad in 30..=110 {
                        let now = rank(found(&budget(squad, [equity, 0, 0, debt, cash])));
                        // Over 70% the escape needs what the second test needs, and more.
                        assert!(now >= last, "{squad} {equity} {debt} {cash}");
                        let richer = rank(found(&budget(squad, [equity + 5, 0, 0, debt, cash])));
                        assert!(richer <= now, "{squad} {equity} {debt} {cash}");
                        last = now;
                    }
                }
            }
        }
    }
}
