//! The Premier League's Sustainability and Systemic Resilience tests (finance plan step
//! F10; [the rules](../../../../../planning/rules/ssr.md)): working capital, liquidity and
//! positive equity. Each takes stated figures and returns the shared [`Working`]; the
//! world reads the figures from a club's books, forecast and squad.
//!
//! A failed test finds a shortfall and nothing else. What follows is the league's
//! judgement, step by step (F.2), so no finding here carries a tariff.

use chrono::{Datelike, Days, NaiveDate, Weekday};

use super::*;

/// One season's figures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rules {
    /// The calendar year the season starts in.
    pub season: u16,
    /// What a club's money must come to in every month (A.1.53), before indexing.
    pub floor: Pence,
    /// The stress a club's liquid assets must stand (A.1.51), before indexing: a poor
    /// season, and any other significant event.
    pub stress: [Pence; 2],
    /// The part of a squad's market value that counts as liquid (A.1.19(b)).
    pub squad_bps: u32,
    /// The most a club may owe of what it has (A.1.26 and H.1).
    pub equity_bps: u32,
    /// Everybody's working capital, and the other two tests of clubs that did not come up.
    pub tested: NaiveDate,
    /// The other two tests of promoted clubs.
    pub promoted: NaiveDate,
}

pub const SOURCE: &str = "Premier League Handbook 2026/27, Appendix 3 (October 2026 edition)";
/// How long a club has to bring its plan (C.4.1, D.3.2, E.4.1).
pub const PLAN_DAYS: u64 = 28;
/// How long a decision can be disputed (G.1.4).
pub const DISPUTE_DAYS: u64 = 7;
/// The worst place the league assumes of a club that may do better: 15th (A.1.32(a)).
pub const ASSUMED_PLACE: usize = 15;

/// The first season the rules hold in.
pub const FIRST: u16 = 2026;

const PERIMETER: &str = "the reporting perimeter: the club's own books are all of it";

/// The figures for a season; none before the rules began.
pub fn rules(season: u16) -> Option<Rules> {
    if season < FIRST {
        return None;
    }
    let year = i32::from(season);
    Some(Rules {
        season,
        floor: Pence::new(12_500_000 * 100),
        stress: [Pence::new(25_000_000 * 100), Pence::new(60_000_000 * 100)],
        squad_bps: 4_000,
        equity_bps: match season {
            2026 => 9_000,
            2027 => 8_500,
            _ => 8_000,
        },
        tested: working_day(day(year, 7, 7)),
        promoted: working_day(day(year, 10, 31)),
    })
}

/// The first weekday from `date` on (A.2). Bank holidays are not known here; none falls on
/// one of the rules' dates but Easter Monday, on 31 March.
pub fn working_day(date: NaiveDate) -> NaiveDate {
    let ahead = match date.weekday() {
        Weekday::Sat => 2,
        Weekday::Sun => 1,
        _ => 0,
    };
    date + Days::new(ahead)
}

/// The latest day squads were valued by `date`: 31 March, 1 June and 30 September
/// (A.1.38).
pub fn valued_by(date: NaiveDate) -> NaiveDate {
    let year = date.year();
    [day(year, 9, 30), day(year, 6, 1), day(year, 3, 31), day(year - 1, 9, 30)]
        .into_iter()
        .map(working_day)
        .find(|&valued| valued <= date)
        .expect("last September was valued")
}

/// The place the league counts merit money at: the mean of a club's last three, a season
/// out of the division counting as 15th, rounded to the nearest whole place, or 15th if
/// that pays more (A.1.32(a)).
pub fn assumed_place(last: [Option<usize>; 3]) -> usize {
    let sum: usize = last.iter().map(|place| place.unwrap_or(ASSUMED_PLACE)).sum();
    // Thirds never fall half way.
    ((2 * sum + 3) / 6).min(ASSUMED_PLACE)
}

/// The mean of three seasons' counts, rounded up (A.1.32(d)(ii)).
pub fn mean_up(counts: [usize; 3]) -> usize {
    counts.iter().sum::<usize>().div_ceil(3)
}

/// Where a club stands at the end of one month.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Month {
    pub ends: NaiveDate,
    /// Its cash: what it started with and everything due since (A.1.7).
    pub cash: Pence,
    /// Transfer money due to it later, which it could sell (A.1.30(b)).
    pub receivable: Pence,
}

/// What a club could call on within 28 days, beside its transfer money (A.1.30).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Funds {
    /// Bank money not drawn (A.1.54). It is lent against the league's money, so that is
    /// not counted again.
    pub facility: Pence,
    /// What its owner commits himself to put in.
    pub owner: Pence,
}

impl Funds {
    fn lines(&self) -> [Line; 2] {
        [
            Line::new("undrawn facility", self.facility, "A.1.30(a)"),
            Line::new("owner's commitment", self.owner, "A.1.30(d), (e)"),
        ]
    }
}

fn sum(amounts: impl IntoIterator<Item = Pence>) -> Result<Pence, RuleError> {
    Ok(Pence::sum(amounts)?)
}

fn judged(headroom: Pence) -> Result<Finding, RuleError> {
    Ok(if headroom.is_negative() {
        Finding::Over { by: Pence::ZERO.checked_sub(headroom)? }
    } else {
        Finding::Within
    })
}

fn working(rules: &Rules, assessed: NaiveDate, standing: Standing, lines: Vec<Line>, headroom: Pence, reason: String)
    -> Result<Working, RuleError> {
    Ok(Working {
        source: SOURCE,
        season: rules.season,
        assessed,
        periods: Vec::new(),
        lines,
        ratio: None,
        thresholds: Vec::new(),
        outcome: Outcome::new(standing, judged(headroom)?),
        reason,
        not_covered: &[PERIMETER],
    })
}

/// The working capital test: in every month, cash and what the club could call on come to
/// £12.5m (Section C). The working shows the month with least.
pub fn working_capital(rules: &Rules, assessed: NaiveDate, standing: Standing, months: &[Month], funds: &Funds)
    -> Result<Working, RuleError> {
    let mut least: Option<(Pence, &Month)> = None;
    for month in months {
        let held = sum([month.cash, month.receivable, funds.facility, funds.owner])?;
        if least.is_none_or(|(low, _)| held < low) {
            least = Some((held, month));
        }
    }
    let (held, month) = least.ok_or(RuleError::Missing("months"))?;
    let headroom = held.checked_sub(rules.floor)?;
    let mut lines = vec![
        Line::new("cash in the lowest month", month.cash, "A.1.3, A.1.7"),
        Line::new("transfer money due later", month.receivable, "A.1.30(b)"),
    ];
    lines.extend(funds.lines());
    lines.push(Line::new("working capital needed", Pence::ZERO.checked_sub(rules.floor)?, "A.1.53"));
    let mut shown = Line::new("headroom", headroom, "A.1.55");
    shown.counted = false;
    lines.push(shown);
    let reason = format!("least at the end of {}", month.ends.format("%B %Y"));
    working(rules, assessed, standing, lines, headroom, reason)
}

/// What the liquidity test reads.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Liquidity {
    /// The club's cash at the end of the next season (A.1.7), below zero if it runs out.
    pub cash: Pence,
    /// Transfer money due after that.
    pub receivable: Pence,
    pub funds: Funds,
    /// Its squad's market value.
    pub squad: Pence,
    /// Wages its contracts cut if it goes down (A.1.10).
    pub relegation: Pence,
}

/// The liquidity test: what the club could raise over two seasons stands a shock of £85m
/// (Section D).
pub fn liquidity(rules: &Rules, assessed: NaiveDate, standing: Standing, inputs: &Liquidity) -> Result<Working, RuleError> {
    for (name, amount) in [("squad market value", inputs.squad), ("relegation clauses", inputs.relegation)] {
        if amount.is_negative() {
            return Err(RuleError::Negative(name));
        }
    }
    let squad = floor_pence(i128::from(inputs.squad.pence()) * i128::from(rules.squad_bps))?;
    let mut lines = vec![
        Line::new("cash at the end of next season", inputs.cash, "A.1.19(d), A.1.20"),
        Line::new("transfer money due later", inputs.receivable, "A.1.30(b)"),
    ];
    lines.extend(inputs.funds.lines());
    lines.extend([
        Line::new("40% of the squad's market value", squad, "A.1.19(b)"),
        Line::new("wages cut on relegation", inputs.relegation, "A.1.10, A.1.19(c)"),
        Line::new("a poor season", Pence::ZERO.checked_sub(rules.stress[0])?, "A.1.51(a)"),
        Line::new("another shock", Pence::ZERO.checked_sub(rules.stress[1])?, "A.1.51(b)"),
    ]);
    let headroom = sum(lines.iter().map(|l| l.amount))?;
    let mut shown = Line::new("headroom", headroom, "A.1.22");
    shown.counted = false;
    lines.push(shown);
    let reason = if headroom.is_negative() { "it would not stand the shock" } else { "it would stand the shock" };
    working(rules, assessed, standing, lines, headroom, reason.into())
}

/// What the positive equity test reads, from the accounts of the season that ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Equity {
    pub liabilities: Pence,
    pub assets: Pence,
    /// What the books carry the squad at, which the assets include.
    pub carried: Pence,
    /// Its market value, counted where it is more (A.1.2).
    pub squad: Pence,
    /// What owners have put in as capital, or turned from loans into it, since.
    pub since: Pence,
}

/// The positive equity test: a club owes no more than a share of what it has (Section E).
pub fn equity(rules: &Rules, assessed: NaiveDate, standing: Standing, inputs: &Equity) -> Result<Working, RuleError> {
    let above = inputs.squad.checked_sub(inputs.carried)?.max(Pence::ZERO);
    let assets = sum([inputs.assets, above])?;
    let owed = inputs.liabilities.checked_sub(inputs.since)?;
    let limit = floor_pence(i128::from(assets.pence()) * i128::from(rules.equity_bps))?;
    let ratio = Ratio::new(owed, assets);
    let finding = match ratio.as_ref() {
        Some(ratio) if ratio.compare(rules.equity_bps) != Ordering::Greater => Finding::Within,
        // Below a whole penny the limit rounds down, so an excess always shows.
        _ => Finding::Over { by: owed.checked_sub(limit)? },
    };
    let shown = |name: &str, amount: Pence, clause: &str| {
        let mut line = Line::new(name, amount, clause);
        line.counted = false;
        line
    };
    let mut lines = vec![Line::new("liabilities", inputs.liabilities, "A.1.18")];
    if !inputs.since.is_zero() {
        lines.push(Line::new("capital put in since the accounts", inputs.since, "A.1.42(a), (f)"));
    }
    lines.extend([
        Line::new("assets", inputs.assets, "A.1.2"),
        Line::new("squad's market value above its cost", above, "A.1.2"),
        shown("adjusted assets", assets, "A.1.2"),
    ]);
    Ok(Working {
        source: SOURCE,
        season: rules.season,
        assessed,
        periods: Vec::new(),
        lines,
        ratio,
        thresholds: vec![Threshold { name: "the most it may owe", bps: rules.equity_bps, limit, clause: "A.1.26, H.1", unverified: None }],
        outcome: Outcome::new(standing, finding),
        reason: format!("what it owes against {}% of what it has", rules.equity_bps / 100),
        not_covered: &[PERIMETER],
    })
}

/// How much of `loans` must become capital for the club to owe no more than its limit:
/// `over`, in round sums of £10,000, as far as the loans go.
pub fn converted(over: Pence, loans: Pence) -> Pence {
    const STEP: u64 = 1_000_000;
    let whole = (over.pence().max(0) as u64).div_ceil(STEP) * STEP;
    Pence::new((whole as i64).min(loans.pence().max(0)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn m(millions: i64) -> Pence {
        Pence::new(millions * 100_000_000)
    }

    const NONE: Funds = Funds { facility: Pence::ZERO, owner: Pence::ZERO };

    fn on(year: i32, month: u32, date: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, date).unwrap()
    }

    #[test]
    fn the_dates_and_the_limits_are_the_handbooks() {
        assert_eq!(rules(2025), None);
        assert_eq!([2026, 2027, 2028, 2040].map(|s| rules(s).unwrap().equity_bps), [9_000, 8_500, 8_000, 8_000]);
        // 7 July 2026 is a Tuesday. 31 October 2026 is a Saturday, so Monday it is, and
        // 7 July 2029 one too.
        assert_eq!((rules(2026).unwrap().tested, rules(2026).unwrap().promoted), (on(2026, 7, 7), on(2026, 11, 2)));
        assert_eq!(rules(2029).unwrap().tested, on(2029, 7, 9));
        assert_eq!(valued_by(on(2027, 7, 7)), on(2027, 6, 1));
        assert_eq!(valued_by(on(2026, 11, 2)), on(2026, 9, 30));
        assert_eq!(valued_by(on(2027, 3, 30)), on(2026, 9, 30));
        assert_eq!(valued_by(on(2027, 3, 31)), on(2027, 3, 31));
        // 1 June 2030 is a Saturday.
        assert_eq!(valued_by(on(2030, 6, 2)), on(2030, 4, 1));
        assert_eq!(valued_by(on(2030, 6, 3)), on(2030, 6, 3));
    }

    #[test]
    fn merit_is_counted_at_the_mean_of_three_places_or_at_15th() {
        assert_eq!(assumed_place([Some(1), Some(1), Some(2)]), 1);
        assert_eq!(assumed_place([Some(1), Some(2), Some(2)]), 2);
        assert_eq!(assumed_place([Some(8), Some(9), Some(11)]), 9);
        // 17th three times running is still counted at 15th.
        assert_eq!(assumed_place([Some(17); 3]), 15);
        assert_eq!(assumed_place([None; 3]), 15);
        // Up for a season and 6th: (6 + 15 + 15) / 3.
        assert_eq!(assumed_place([Some(6), None, None]), 12);
        // Against the division worked out with fractions.
        for a in 1..=20 {
            for b in 1..=20 {
                for c in 1..=20 {
                    let mean = ((a + b + c) as f64 / 3.0).round() as usize;
                    assert_eq!(assumed_place([Some(a), Some(b), Some(c)]), mean.min(15));
                }
            }
        }
        assert_eq!([mean_up([0, 0, 0]), mean_up([1, 0, 0]), mean_up([2, 1, 0]), mean_up([2, 1, 1])], [0, 1, 1, 2]);
    }

    #[test]
    fn every_month_must_hold_twelve_and_a_half_million() {
        let rules = rules(2027).unwrap();
        let month = |ends, cash: Pence, receivable: Pence| Month { ends, cash, receivable };
        let run = |months: &[Month], funds: &Funds| {
            working_capital(&rules, on(2027, 7, 7), Standing::Filed, months, funds).unwrap()
        };
        let half = Pence::new(1_250_000_000);
        let at = [month(on(2027, 7, 31), m(40), m(0)), month(on(2027, 8, 31), half, m(0)), month(on(2027, 9, 30), m(90), m(0))];
        assert_eq!(run(&at, &NONE).outcome, Outcome::Filed(Finding::Within));
        let mut short = at;
        short[1].cash = Pence::new(half.pence() - 1);
        let filed = run(&short, &NONE);
        assert_eq!(filed.outcome.finding(), Finding::Over { by: Pence::new(1) });
        assert_eq!(filed.reason, "least at the end of August 2027");
        // Any of the four puts it right, and it is their sum that counts.
        short[1].receivable = Pence::new(1);
        assert_eq!(run(&short, &NONE).outcome.finding(), Finding::Within);
        short[1].cash = m(-30);
        let funds = Funds { facility: m(20), owner: m(10) };
        assert_eq!(run(&short, &funds).outcome.finding(), Finding::Over { by: Pence::new(half.pence() - 1) });
        // The lines that count add up to the headroom shown.
        let filed = run(&short, &funds);
        let counted: i64 = filed.lines.iter().filter(|l| l.counted).map(|l| l.amount.pence()).sum();
        assert_eq!(filed.line("headroom").unwrap().pence(), counted);
        assert_eq!(working_capital(&rules, on(2027, 7, 7), Standing::Filed, &[], &NONE), Err(RuleError::Missing("months")));
    }

    #[test]
    fn liquidity_stands_eighty_five_million() {
        let rules = rules(2026).unwrap();
        let inputs = Liquidity { cash: m(5), receivable: m(0), funds: NONE, squad: m(200), relegation: m(0) };
        let found = |inputs: &Liquidity| liquidity(&rules, on(2026, 7, 7), Standing::Filed, inputs).unwrap().outcome.finding();
        // 5 + 40% of 200 is 85.
        assert_eq!(found(&inputs), Finding::Within);
        let short = Liquidity { cash: Pence::new(m(5).pence() - 1), ..inputs };
        assert_eq!(found(&short), Finding::Over { by: Pence::new(1) });
        // A club that runs out of cash carries what it lacks as a liability.
        assert_eq!(found(&Liquidity { cash: m(-20), ..inputs }), Finding::Over { by: m(25) });
        assert_eq!(found(&Liquidity { cash: m(-20), relegation: m(15), funds: Funds { facility: m(4), owner: m(6) }, ..inputs }), Finding::Within);
        assert!(liquidity(&rules, on(2026, 7, 7), Standing::Filed, &Liquidity { squad: m(-1), ..inputs }).is_err());
    }

    #[test]
    fn a_club_owes_no_more_than_its_share_of_what_it_has() {
        let rules = rules(2026).unwrap();
        let inputs = Equity { liabilities: m(270), assets: m(250), carried: m(100), squad: m(150), since: m(0) };
        let run = |rules: &Rules, inputs: &Equity| equity(rules, on(2026, 7, 7), Standing::Filed, inputs).unwrap();
        // 270 of 250 + 50 is 90%.
        let filed = run(&rules, &inputs);
        assert_eq!((filed.outcome.finding(), filed.ratio.unwrap().basis_points()), (Finding::Within, 9_000));
        let over = run(&rules, &Equity { liabilities: Pence::new(m(270).pence() + 1), ..inputs });
        assert_eq!(over.outcome.finding(), Finding::Over { by: Pence::new(1) });
        // A squad worth less than it cost stays at what it cost.
        let cheap = Equity { squad: m(40), liabilities: m(225), ..inputs };
        assert_eq!(run(&rules, &cheap).outcome.finding(), Finding::Within);
        // 85% of 300 is 255: 15 over, which turning 15 of loans into capital cures.
        let next = super::rules(2027).unwrap();
        assert_eq!(run(&next, &inputs).outcome.finding(), Finding::Over { by: m(15) });
        assert_eq!(converted(m(15), m(40)), m(15));
        assert_eq!(run(&next, &Equity { since: m(15), ..inputs }).outcome.finding(), Finding::Within);
        // Nothing to own is no pass.
        let empty = Equity { liabilities: m(1), assets: m(0), carried: m(0), squad: m(0), since: m(0) };
        assert_eq!(run(&rules, &empty).outcome.finding(), Finding::Over { by: m(1) });
    }

    #[test]
    fn loans_become_capital_in_round_sums_as_far_as_they_go() {
        assert_eq!(converted(Pence::new(1), m(40)), Pence::new(1_000_000));
        assert_eq!(converted(Pence::new(1_000_000), m(40)), Pence::new(1_000_000));
        assert_eq!(converted(m(50), Pence::new(1_234_567)), Pence::new(1_234_567));
        assert_eq!(converted(m(-5), m(40)), Pence::ZERO);
        assert_eq!(converted(m(5), m(-1)), Pence::ZERO);
    }

    /// More money, a dearer squad or fewer debts never fail a test that was passed.
    #[test]
    fn better_figures_never_fail() {
        let rules = rules(2028).unwrap();
        let mut state = 11u64;
        let mut next = |span: i64| {
            state = state.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1);
            Pence::new(((state >> 17) % span as u64) as i64)
        };
        let today = on(2028, 7, 7);
        for _ in 0..3_000 {
            let (cash, squad, more) = (next(20_000_000_000), next(60_000_000_000), next(5_000_000_000));
            let base = Liquidity { cash: cash.checked_sub(m(100)).unwrap(), receivable: next(1_000_000_000), funds: NONE, squad, relegation: Pence::ZERO };
            let better = Liquidity { cash: base.cash.checked_add(more).unwrap(), squad: squad.checked_add(more).unwrap(), ..base };
            let headroom = |i: &Liquidity| liquidity(&rules, today, Standing::Filed, i).unwrap().line("headroom").unwrap();
            assert!(headroom(&better) >= headroom(&base));
            let base = Equity { liabilities: cash, assets: next(20_000_000_000), carried: next(9_000_000_000), squad, since: Pence::ZERO };
            let better = Equity { squad: squad.checked_add(more).unwrap(), since: next(1_000_000_000), ..base };
            let over = |i: &Equity| match equity(&rules, today, Standing::Filed, i).unwrap().outcome.finding() {
                Finding::Over { by } => by.pence(),
                _ => 0,
            };
            assert!(over(&better) <= over(&base));
        }
    }
}
