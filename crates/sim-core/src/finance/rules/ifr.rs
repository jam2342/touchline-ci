//! The financial plan every English club brings the Independent Football Regulator each May
//! ([the rules](../../../../../planning/rules/ifr.md)), and the three stresses it is read
//! under. The regulator publishes no figure for what a club must hold (LG 2.33), so the
//! test here is the guidance's own sentence: the club can pay its way (LG 2.7), which is
//! that its cash and what it could call on never fall below nothing.
//!
//! A plan that falls short finds a shortfall and nothing else. What may follow is a
//! condition on what the club adds to its spending (s.21 to 25); fines are for breaking a
//! condition, and nothing here guesses their size.

use chrono::NaiveDate;

use super::*;

pub const SOURCE: &str = "Football Governance Act 2025; IFR Licensing Guidance (2026)";
/// The first season whose May brings a plan: 2027/28 (LG 2.69).
pub const FIRST: u16 = 2027;
/// How much every kind of income falls (LG 2.48).
pub const INCOME_PERCENT: i128 = 10;
/// How long a club has to answer before a condition is made (s.23; at least 14 days).
pub const ANSWER_DAYS: u64 = 14;
/// What a club can count on from selling players in a hurry, as a part of its squad's
/// market value: a fifth of it at half price (*prior*; LG 2.56 asks for stressed prices).
pub const SALE_BPS: i128 = 1_000;
/// How much of the hole a funder leaves those sales may fill (*prior*; LG 2.56: they
/// cannot be the whole answer).
pub const SALE_SHARE: i128 = 2;

/// What a club saves on a player whose contract ends, if it must: half his wage goes to a
/// cheaper one (*prior*).
pub const SAVED_SHARE: i128 = 2;

const PERIMETER: &[&str] = &["the rest of the business plan: governance, fan consultation and the annual declaration"];

/// The day the season's plan is read: the last it may be filed on (LG 2.59).
pub fn filed(season: u16) -> Option<NaiveDate> {
    (season >= FIRST).then(|| day(i32::from(season) + 1, 5, 31))
}

/// What goes wrong (LG 2.48 to 2.50).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stress {
    /// Every kind of income falls by a tenth to the end of next season.
    Income,
    /// The club goes down at the end of next season.
    Relegation,
    /// Its owner stops paying in September.
    Funder,
}

impl Stress {
    pub fn label(self) -> &'static str {
        match self {
            Stress::Income => "income a tenth lower",
            Stress::Relegation => "relegation next season",
            Stress::Funder => "the owner stops paying",
        }
    }

    fn clause(self) -> &'static str {
        match self {
            Stress::Income => "LG 2.48",
            Stress::Relegation => "LG 2.49",
            Stress::Funder => "LG 2.50",
        }
    }
}

/// Where a club stands at the end of one month of a stress.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Month {
    pub ends: NaiveDate,
    /// Its cash as the stress leaves it, without its owner.
    pub cash: Pence,
    /// What its owner has it in him to have put in by then.
    pub owner: Pence,
    /// What it has saved by then on players whose contracts end, who would otherwise stay.
    pub saved: Pence,
    /// A window has been open since the plan, so players could have gone.
    pub sold: bool,
}

/// One stress over its months. A club that needs nobody's money has no funder to lose, and
/// leaves that one out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    pub stress: Stress,
    pub months: Vec<Month>,
}

/// What a sale of players in a hurry brings against `hole`, what is missing without it.
fn sales(stress: Stress, squad: Pence, hole: i128) -> i128 {
    let most = i128::from(squad.pence()) * SALE_BPS / i128::from(WHOLE);
    if stress == Stress::Funder { most.min(hole.max(0) / SALE_SHARE) } else { most }
}

fn pence(amount: i128) -> Result<Pence, RuleError> {
    i64::try_from(amount).map(Pence::new).map_err(|_| RuleError::Money(FinanceError::Overflow))
}

/// The plan under each stress. The lines that count are the worst month's of the worst
/// stress; every stress's least is shown.
pub fn plan(season: u16, assessed: NaiveDate, standing: Standing, facility: Pence, squad: Pence, cases: &[Case])
    -> Result<Working, RuleError> {
    for (name, amount) in [("facility", facility), ("squad market value", squad)] {
        if amount.is_negative() {
            return Err(RuleError::Negative(name));
        }
    }
    let mut lines = Vec::new();
    let mut worst: Option<(i128, Stress, Month, i128)> = None;
    for case in cases {
        let mut least: Option<(i128, Month, i128)> = None;
        for month in &case.months {
            let held: i128 = [month.cash, month.owner, month.saved, facility].iter().map(|a| i128::from(a.pence())).sum();
            let sold = if month.sold { sales(case.stress, squad, -held) } else { 0 };
            if least.is_none_or(|(low, ..)| held + sold < low) {
                least = Some((held + sold, *month, sold));
            }
        }
        let (low, month, sold) = least.ok_or(RuleError::Missing("months"))?;
        let mut line = Line::new(format!("{}: least", case.stress.label()), pence(low)?, case.stress.clause());
        line.counted = false;
        lines.push(line);
        if worst.is_none_or(|(least, ..)| low < least) {
            worst = Some((low, case.stress, month, sold));
        }
    }
    let (headroom, stress, month, sold) = worst.ok_or(RuleError::Missing("stresses"))?;
    lines.extend([
        Line::new("cash in the worst month", month.cash, "LG 2.9"),
        Line::new("undrawn facility", facility, "LG 2.15"),
        Line::new("owner's commitment", month.owner, "LG 2.15 to 2.24"),
        Line::new("contracts not renewed", month.saved, "LG 2.56"),
        Line::new("players sold in a hurry", pence(sold)?, "LG 2.31, 2.56"),
    ]);
    let finding = if headroom < 0 { Finding::Over { by: pence(-headroom)? } } else { Finding::Within };
    Ok(Working {
        source: SOURCE,
        season,
        assessed,
        periods: Vec::new(),
        lines,
        ratio: None,
        thresholds: Vec::new(),
        outcome: Outcome::new(standing, finding),
        reason: format!("{}, at the end of {}", stress.label(), month.ends.format("%B %Y")),
        not_covered: PERIMETER,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(millions: i64) -> Pence {
        Pence::new(millions * 100_000_000)
    }

    const PLAN: NaiveDate = day(2028, 5, 31);

    fn month(year: i32, month: u32, cash: Pence, owner: Pence) -> Month {
        Month { ends: day(year, month, 30), cash, owner, saved: Pence::ZERO, sold: month > 6 || year > 2028 }
    }

    fn run(facility: Pence, squad: Pence, cases: &[Case]) -> Working {
        plan(2027, PLAN, Standing::Filed, facility, squad, cases).unwrap()
    }

    #[test]
    fn plans_begin_in_may_2028() {
        assert_eq!([2025, 2026, 2027, 2030].map(filed), [None, None, Some(PLAN), Some(day(2031, 5, 31))]);
    }

    /// £12m short in November, less £3m of facility and £4m from the owner, leaves £5m. A
    /// tenth of a £40m squad brings £4m, so the club is £1m short; £50m of squad covers it.
    #[test]
    fn a_plan_is_short_by_what_nothing_covers() {
        let income = Case {
            stress: Stress::Income,
            months: vec![month(2028, 9, m(2), m(4)), month(2028, 11, m(-12), m(4)), month(2029, 4, m(-11), m(4))],
        };
        let short = run(m(3), m(40), std::slice::from_ref(&income));
        assert_eq!(short.outcome, Outcome::Filed(Finding::Over { by: m(1) }));
        assert_eq!(short.reason, "income a tenth lower, at the end of November 2028");
        assert_eq!(run(m(3), m(50), std::slice::from_ref(&income)).outcome.finding(), Finding::Within);
        // So does £1m of wages not renewed.
        let mut careful = income;
        careful.months[1].saved = m(1);
        assert_eq!(run(m(3), m(40), &[careful]).outcome.finding(), Finding::Within);
    }

    /// The same £5m hole when the owner has gone: sales fill half of it and no more,
    /// whatever the squad is worth.
    #[test]
    fn sales_are_never_the_whole_answer_to_a_lost_funder() {
        for squad in [m(25), m(40), m(4_000)] {
            let funder = Case { stress: Stress::Funder, months: vec![month(2028, 11, m(-8), m(0))] };
            let short = run(m(3), squad, &[funder]);
            assert_eq!(short.outcome.finding(), Finding::Over { by: Pence::new(m(5).pence() / 2) });
        }
        // Too small a squad fills less.
        let funder = Case { stress: Stress::Funder, months: vec![month(2028, 11, m(-8), m(0))] };
        assert_eq!(run(m(3), m(10), &[funder]).outcome.finding(), Finding::Over { by: m(4) });
    }

    /// Nobody can be sold before a window opens.
    #[test]
    fn june_comes_before_any_sale() {
        let june = Case { stress: Stress::Income, months: vec![month(2028, 6, m(-1), m(0))] };
        assert_eq!(run(m(0), m(400), &[june]).outcome.finding(), Finding::Over { by: m(1) });
    }

    /// The counted lines come to the shortfall, it is the worst of the three stresses, and
    /// no stress reads better than its own months.
    #[test]
    fn the_lines_add_up_and_the_worst_stress_decides() {
        let mut state = 7u64;
        let mut next = |low: i64, high: i64| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            low + ((state >> 17) % (high - low) as u64) as i64
        };
        for _ in 0..3_000 {
            let cases: Vec<Case> = [Stress::Income, Stress::Relegation, Stress::Funder].into_iter().map(|stress| {
                let months = (6..=11).map(|at| {
                    let owner = if stress == Stress::Funder { 0 } else { next(0, 900_000_000) };
                    month(2028, at, Pence::new(next(-3_000_000_000, 4_000_000_000)), Pence::new(owner))
                }).collect();
                Case { stress, months }
            }).collect();
            let (facility, squad) = (Pence::new(next(0, 500_000_000)), Pence::new(next(0, 9_000_000_000)));
            let all = run(facility, squad, &cases);
            let counted: i64 = all.lines.iter().filter(|l| l.counted).map(|l| l.amount.pence()).sum();
            let short = |w: &Working| match w.outcome.finding() {
                Finding::Over { by } => by.pence(),
                _ => 0,
            };
            assert_eq!(short(&all), (-counted).max(0));
            let alone: Vec<i64> = cases.iter().map(|c| short(&run(facility, squad, std::slice::from_ref(c)))).collect();
            assert_eq!(short(&all), *alone.iter().max().unwrap());
            // A richer squad or a bigger facility never makes it worse.
            assert!(short(&run(facility.checked_add(m(1)).unwrap(), squad, &cases)) <= short(&all));
            assert!(short(&run(facility, squad.checked_add(m(9)).unwrap(), &cases)) <= short(&all));
        }
    }

    #[test]
    fn nothing_to_read_is_no_pass() {
        assert_eq!(plan(2027, PLAN, Standing::Filed, m(0), m(0), &[]), Err(RuleError::Missing("stresses")));
        let empty = Case { stress: Stress::Income, months: Vec::new() };
        assert_eq!(plan(2027, PLAN, Standing::Filed, m(0), m(0), &[empty]), Err(RuleError::Missing("months")));
        assert_eq!(plan(2027, PLAN, Standing::Filed, m(0), m(-1), &[]), Err(RuleError::Negative("squad market value")));
    }
}
