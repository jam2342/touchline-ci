//! The TFF's spending limit (Club Licensing and Financial Sustainability Instruction, art.
//! 121 and Annex XIII): a share of a club's own income, by how deep its debt is, and what
//! a club over it pays. See [the rule note](../../../../../planning/rules/turkey.md).

use chrono::NaiveDate;

use super::{cost, floor_pence, need, Figure, Finding, Known, Line, Money, Outcome, Ratio, RuleError, Standing, Threshold,
    Working, WHOLE};
use crate::finance::money::Pence;

const SOURCE: &str = "TFF Club Licensing and Financial Sustainability Instruction, art. 121 and Annex XIII";
const NOT_COVERED: &[&str] = &[
    "the ban, squad cut or fine that comes with a points deduction",
    "applications to raise the limit: what they may add is added as it is booked",
    "the consumer-price restatement: the books are in constant 2026 money",
    "overdue debts and the national licence",
];
/// Under 16% there is no formula for what the band's measure amounts to.
const SQUAD_CUT: &[&str] = &["a cut in squad size"];
const TRANSFER_BAN: &[&str] = &["a transfer ban"];

/// How deep in debt a club is against its yearly income.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub enum Class {
    /// Exempt from the limit.
    A,
    B,
    C,
    D,
    E,
    F,
}

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    pub season: u16,
    /// The limit's share of the income base for classes B to F, in basis points.
    pub rates: [Figure<u32>; 5],
    pub appeal_days: Figure<u64>,
}

pub fn rules(season: u16) -> Rules {
    let season = season.max(2026);
    let later = (season > 2026).then_some("the rates of 2026/27 are carried on");
    let rate = |value| Figure { value, clause: "Annex XIII", unverified: later };
    Rules {
        season,
        rates: [rate(7_000), rate(6_500), rate(6_000), rate(5_500), rate(5_000)],
        appeal_days: Figure { value: 7, clause: "Annex XIII, H", unverified: None },
    }
}

impl Rules {
    /// The share of the base a class may spend; `None` for the exempt one.
    pub fn rate(&self, class: Class) -> Option<Figure<u32>> {
        (class != Class::A).then(|| self.rates[class as usize - 1])
    }
}

/// A club's class. The published ranges share their ends (0.5-1, 1-2, ...), so a club on
/// one is given the class above it: an assumption, but for 0.5, since A is under it.
pub fn class(net_debt: Pence, operating_income: Pence) -> Class {
    if !net_debt.is_positive() {
        return Class::A;
    }
    if !operating_income.is_positive() {
        return Class::F;
    }
    let (debt, income) = (i128::from(net_debt.pence()), i128::from(operating_income.pence()));
    match () {
        _ if 2 * debt < income => Class::A,
        _ if debt <= income => Class::B,
        _ if debt <= 2 * income => Class::C,
        _ if debt <= 3 * income => Class::D,
        _ if debt <= 5 * income => Class::E,
        _ => Class::F,
    }
}

/// What a club new to a division may spend: the average of the given limits, leaving out the
/// highest and the lowest, to the nearest unit. `None` if that leaves nothing.
pub fn newcomer(limits: &[Pence]) -> Option<Pence> {
    let of = |p: &Pence| i128::from(p.pence());
    let (low, high) = (limits.iter().map(of).min()?, limits.iter().map(of).max()?);
    let rest = limits.len().checked_sub(2).filter(|&n| n > 0)? as i128;
    let sum: i128 = limits.iter().map(of).sum::<i128>() - low - high;
    i64::try_from((2 * sum + rest) / (2 * rest)).ok().map(Pence::new)
}

/// How a club's limit is set.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Basis {
    /// On its own accounts.
    Own { net_debt: Pence, operating_income: Pence, base: Pence },
    /// New to the division: `newcomer`, whatever it earns. Extra money is added at the
    /// class its own accounts give it.
    Newcomer { limit: Pence, net_debt: Pence, operating_income: Pence },
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    pub basis: Option<Known<Basis>>,
    /// What raises the limit at the class's rate: capital paid in, UEFA's money, and a net
    /// transfer surplus.
    pub capital: Money,
    pub uefa: Money,
    pub transfer_surplus: Money,
    /// Pay with its taxes, players under 21 at the season's start left out.
    pub player_wages: Money,
    pub coach_pay: Money,
    pub taxes: Money,
    pub agent_costs: Money,
    pub amortisation: Money,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Tested {
    pub working: Working,
    pub class: Class,
    /// `None` for an exempt club.
    pub limit: Option<Pence>,
    pub used: Pence,
    pub points: u32,
}

/// How far over the limit a club is, in whole percent rounded up: the published bands (up
/// to 5, 6 to 10, ...) leave gaps between whole numbers and say nothing about rounding.
pub fn percent_over(used: Pence, limit: Pence) -> i128 {
    let (used, limit) = (i128::from(used.pence()), i128::from(limit.pence()));
    match used - limit {
        over if over <= 0 => 0,
        _ if limit <= 0 => i128::MAX,
        over => (over * 100 + limit - 1) / limit,
    }
}

fn points(percent: i128) -> u32 {
    match percent {
        ..=15 => 0,
        16..=20 => 1,
        21..=25 => 2,
        _ => 3,
    }
}

pub fn test(rules: &Rules, inputs: &Inputs) -> Result<Tested, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let mut used = Vec::new();
    for (name, input) in [
        ("player wages", &inputs.player_wages),
        ("coach pay", &inputs.coach_pay),
        ("taxes on pay", &inputs.taxes),
        ("agent costs", &inputs.agent_costs),
        ("amortisation", &inputs.amortisation),
    ] {
        used.push(cost(&mut lines, name, input, at, "art. 121")?);
    }
    let used = Pence::sum(used)?;
    let show = |name: &str, amount: Pence| {
        let mut line = Line::new(name, amount, "Annex XIII");
        line.counted = false;
        line
    };
    lines.push(show("spending", used));
    let extra = Pence::sum([
        cost(&mut lines, "capital paid in", &inputs.capital, at, "Annex XIII, E")?,
        cost(&mut lines, "UEFA money", &inputs.uefa, at, "Annex XIII, E")?,
        cost(&mut lines, "transfer surplus", &inputs.transfer_surplus, at, "Annex XIII, E")?,
    ])?;
    let basis = *need("the limit's basis", &inputs.basis, at)?;
    let (class, base, own) = match basis {
        Basis::Own { net_debt, operating_income, base } => {
            lines.push(show("net debt", net_debt));
            lines.push(show("net operating income", operating_income));
            lines.push(show("income base", base));
            (class(net_debt, operating_income), base, true)
        }
        Basis::Newcomer { limit, net_debt, operating_income } => {
            lines.push(show("net debt", net_debt));
            lines.push(show("net operating income", operating_income));
            lines.push(show("newcomers' limit", limit));
            // Its limit is not a share of its income, so no debt is low enough to lift it.
            (class(net_debt, operating_income).max(Class::B), limit, false)
        }
    };
    let part = |amount: Pence, bps: u32| i128::from(amount.pence()) * i128::from(bps);
    let limit = rules.rate(class).map(|rate| {
        let whole = if own { part(base, rate.value) } else { part(base, WHOLE) };
        floor_pence(whole.max(0) + part(extra, rate.value))
    }).transpose()?;

    let (finding, points, reason) = match limit {
        None => (Finding::Within, 0, "class A: exempt from the limit".to_string()),
        Some(limit) => {
            lines.push(show("limit", limit));
            let percent = percent_over(used, limit);
            let over = used.checked_sub(limit)?;
            let points = points(percent);
            let by = if percent == i128::MAX { "with no limit to spend".to_string() } else { format!("{percent}% over") };
            match percent {
                0 => (Finding::Within, 0, format!("class {class:?}: inside its limit")),
                1..=5 => (Finding::Over { by: over }, 0, format!("class {class:?}, {by}: a warning")),
                6..=10 => (Finding::Referred { over, range: SQUAD_CUT }, 0, format!("class {class:?}, {by}: a cut in squad size")),
                11..=15 => (Finding::Referred { over, range: TRANSFER_BAN }, 0, format!("class {class:?}, {by}: a transfer ban")),
                _ => (Finding::Points { over, points: u64::from(points) }, points, format!("class {class:?}, {by}: {points} point(s)")),
            }
        }
    };
    let thresholds = match (limit, rules.rate(class)) {
        (Some(limit), Some(rate)) => vec![Threshold {
            name: "limit",
            bps: if own { rate.value } else { WHOLE },
            limit,
            clause: rate.clause,
            unverified: rate.unverified,
        }],
        _ => Vec::new(),
    };
    let working = Working {
        source: SOURCE,
        season: rules.season,
        assessed: at,
        periods: Vec::new(),
        lines,
        // Spending over the limit itself.
        ratio: limit.and_then(|limit| Ratio::new(used, limit)),
        thresholds,
        outcome: Outcome::new(inputs.standing, finding),
        reason,
        not_covered: NOT_COVERED,
    };
    Ok(Tested { working, class, limit, used, points })
}

#[cfg(test)]
mod tests {
    use super::super::day;
    use super::*;

    const ON: NaiveDate = day(2027, 2, 6);

    /// Hundredths of a million.
    fn h(hundredths: i64) -> Pence {
        Pence::new(hundredths * 1_000_000)
    }

    fn known(amount: Pence) -> Money {
        Some(Known { value: amount, known_on: ON })
    }

    fn inputs(basis: Basis, used: Pence) -> Inputs {
        Inputs {
            assessed: ON,
            standing: Standing::Filed,
            basis: Some(Known { value: basis, known_on: ON }),
            capital: known(Pence::ZERO),
            uefa: known(Pence::ZERO),
            transfer_surplus: known(Pence::ZERO),
            player_wages: known(used),
            coach_pay: known(Pence::ZERO),
            taxes: known(Pence::ZERO),
            agent_costs: known(Pence::ZERO),
            amortisation: known(Pence::ZERO),
        }
    }

    /// Annex XIII's own club: a base of 253m, net debt 275m on income of 285m (0.96).
    const ANNEX: Basis = Basis::Own { net_debt: Pence::new(27_500_000_000), operating_income: Pence::new(28_500_000_000), base: Pence::new(25_300_000_000) };

    /// It is class B: 70% of 253 is 177.1. At 203 it is 25.9 over, 14.6%, which rounds to
    /// 15 and a ban; at 205 27.9 over, 15.75%, which rounds to 16 and a point.
    #[test]
    fn the_annexs_club_is_banned_at_203_and_loses_a_point_at_205() {
        let run = |used| test(&rules(2026), &inputs(ANNEX, h(used))).unwrap();
        let ban = run(20_300);
        assert_eq!((ban.class, ban.limit), (Class::B, Some(h(17_710))));
        assert!(matches!(ban.working.outcome.finding(), Finding::Referred { over, range: &["a transfer ban"] } if over == h(2_590)));
        let point = run(20_500);
        assert_eq!((point.points, point.working.outcome.finding()), (1, Finding::Points { over: h(2_790), points: 1 }));
        assert_eq!(run(17_710).working.outcome.finding(), Finding::Within);
        assert!(matches!(run(17_711).working.outcome.finding(), Finding::Over { .. }));
    }

    /// The gaps between the bands, on a limit of 100: 15.0% is the last ban, and 15.4 and
    /// 15.6 both cost a point, as anything past a whole percent takes the next band.
    #[test]
    fn a_part_of_a_percent_counts_as_the_next() {
        let limit = Pence::new(100_000);
        let at = |tenths: i64| points(percent_over(Pence::new(100_000 + tenths * 100), limit));
        assert_eq!([0, 50, 100, 150, 154, 156, 200, 201, 250, 251, 260, 900].map(at), [0, 0, 0, 0, 1, 1, 1, 2, 2, 3, 3, 3]);
        assert_eq!(percent_over(Pence::new(100_001), limit), 1);
        assert_eq!((percent_over(limit, limit), percent_over(Pence::ZERO, limit)), (0, 0));
        assert_eq!(points(percent_over(Pence::new(1), Pence::ZERO)), 3);
    }

    /// Each class's range, its ends included, on an income of 100.
    #[test]
    fn a_class_follows_the_debt() {
        use Class::*;
        let at = |debt| class(h(debt), h(100));
        assert_eq!([-20, 0, 49, 50, 100, 101, 200, 201, 300, 301, 500, 501].map(at), [A, A, A, B, B, C, C, D, D, E, E, F]);
        assert_eq!((class(h(1), Pence::ZERO), class(h(0), h(-5))), (F, A));
        let shares: Vec<u32> = [B, C, D, E, F].map(|c| rules(2026).rate(c).unwrap().value).to_vec();
        assert_eq!(shares, [7_000, 6_500, 6_000, 5_500, 5_000]);
        assert!(rules(2026).rate(A).is_none());
        // An exempt club may spend anything.
        let free = Basis::Own { net_debt: h(0), operating_income: h(100), base: h(100) };
        let tested = test(&rules(2026), &inputs(free, h(90_000))).unwrap();
        assert_eq!((tested.limit, tested.points, tested.working.outcome.finding()), (None, 0, Finding::Within));
    }

    /// The TFF's published limits for 2026/27, in lira: last season's 7th to 15th in the
    /// Süper Lig and the 1. Lig's twelve stayers that filed. Without the highest and the
    /// lowest they average what the TFF gave the clubs new to each division, to the lira.
    #[test]
    fn a_newcomers_limit_is_the_published_one() {
        let average = |limits: &[i64]| newcomer(&limits.iter().map(|&l| Pence::new(l)).collect::<Vec<_>>()).unwrap().pence();
        let super_lig = [
            1_124_529_320, 1_817_301_750, 1_101_846_407, 571_608_883, 953_682_308, 817_925_936, 647_958_968, 805_716_149,
            801_174_603,
        ];
        assert_eq!(average(&super_lig), 893_261_956);
        let first_lig = [
            476_173_702, 431_132_006, 421_039_095, 328_665_980, 305_291_101, 160_181_601, 158_711_721, 145_094_559, 139_577_869,
            123_144_131, 108_181_421, 107_337_579,
        ];
        assert_eq!(average(&first_lig), 232_101_948);
        assert_eq!(newcomer(&[h(1), h(2)]), None);
        assert_eq!(newcomer(&[h(1), h(2), h(9)]), Some(h(2)));
    }

    /// Money paid in raises the limit by the class's share of it: 100 more at 70% is 70.
    /// A newcomer's limit does not shrink with its class, only what is added to it.
    #[test]
    fn new_money_raises_the_limit_at_the_classs_rate() {
        let limit = |basis, capital| {
            let given = Inputs { capital: known(h(capital)), ..inputs(basis, h(1)) };
            test(&rules(2026), &given).unwrap().limit.unwrap()
        };
        assert_eq!(limit(ANNEX, 10_000), h(17_710 + 7_000));
        let new = |debt| Basis::Newcomer { limit: h(5_000), net_debt: h(debt), operating_income: h(100) };
        assert_eq!([0, 100, 501].map(|debt| limit(new(debt), 100)), [h(5_070), h(5_070), h(5_050)]);
        // Never negative, whatever the base.
        let broke = Basis::Own { net_debt: h(100), operating_income: h(100), base: h(-100) };
        assert_eq!(limit(broke, 0), Pence::ZERO);
    }

    /// Spending more never lightens the sanction, and earning more never makes it worse.
    #[test]
    fn the_limit_moves_one_way() {
        let run = |base, used| {
            let basis = Basis::Own { net_debt: h(100), operating_income: h(100), base: h(base) };
            test(&rules(2026), &inputs(basis, h(used))).unwrap().points
        };
        for used in 60..110 {
            assert!(run(100, used + 1) >= run(100, used));
            assert!(run(101, used) <= run(100, used));
        }
        assert_eq!((run(100, 70), run(100, 110)), (0, 3));
    }
}
