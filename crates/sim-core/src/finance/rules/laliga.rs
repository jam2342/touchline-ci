//! LaLiga's squad cost limit for a Primera or Segunda club (Normas de elaboración de
//! presupuestos, text of November 2025). The limit is the squad cost that lets the club
//! break even (arts. 39 and 44), and at least a share of its turnover (art. 34.3). A club
//! registers new players up to the balance left (art. 93.2). Over the limit it has only the
//! capacity it makes by shedding cost: half of what it sheds, or 60% for a big contract
//! replaced before the summer window closes (art. 100). There are no points and no fines
//! here: the rule refuses a registration, and nothing else follows from the arithmetic.
//! See [the rule note](../../../../../planning/rules/spain.md).

use chrono::NaiveDate;

use super::{
    ceil_pence, cost, day, floor_pence, need, seen, Figure, Finding, Known, Line, Money, Outcome, Period, Ratio, RuleError,
    Standing, Threshold, Working, WHOLE,
};
use crate::finance::money::Pence;

const SOURCE: &str = "LaLiga Normas de elaboración de presupuestos, text of November 2025";
const NOT_COVERED: &[&str] = &[
    "the financial ratios: no club counts last season's profit or gets the wider 30% cap on transfer profit (arts. 24, 45, 64)",
    "groups A, C and D of owners' contributions: every club counts at group B's 65% (art. 84)",
    "the approved share of transfer profit as capacity: the figure for 2026/27 is not confirmed, so it counts as nothing (art. 100)",
    "the second ceiling for squads that are not registered (arts. 35-36)",
    "long injuries, coaches' changes and the other special cases (arts. 101-107)",
    "cuts for false information or unpaid debts, and earlier excess recovered (arts. 62.6, 93.1)",
    "the four-season cap on amortisation for a club over its limit (art. 100.6)",
    "capacity carried into the next season (art. 100.2)",
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Division {
    Primera,
    Segunda,
}

#[derive(Clone, Copy, Debug)]
pub struct Rules {
    /// The calendar year the season starts in.
    pub season: u16,
    pub source: &'static str,
    /// The guaranteed minimum over turnover, and where the formula gives a negative limit.
    pub minimum_bps: Figure<u32>,
    pub least_bps: Figure<u32>,
    /// How much of the average transfer profit a budget may count, and its cap over turnover.
    pub trading_bps: Figure<u32>,
    pub trading_cap_bps: Figure<u32>,
    /// What stays of a budgeted profit not made by the summer close; `None` keeps it all.
    pub trading_left_bps: Option<Figure<u32>>,
    pub contribution_bps: Figure<u32>,
    pub contribution_cap_bps: Figure<u32>,
    pub contribution_cap_least: Figure<Pence>,
    /// Capacity from cost shed, and from a contract of at least `large_bps` of the squad's
    /// first cost when the new ones are signed by the summer close.
    pub shed_bps: Figure<u32>,
    pub shed_large_bps: Figure<u32>,
    pub large_bps: Figure<u32>,
    pub summer_close: Figure<NaiveDate>,
    /// A club this little under its limit may still use its capacity.
    pub small_bps: Figure<u32>,
    pub small_most: Figure<Pence>,
    /// The day the limits are published, and the day the sim looks again.
    pub published: Figure<NaiveDate>,
    pub updated: Figure<NaiveDate>,
}

/// €1 at the pack's 0.86.
const fn euros(euros: i64) -> Pence {
    Pence::new(euros * 86)
}

/// The row for any season from 2026/27 on, as the text stands.
pub fn rules(season: u16, division: Division) -> Rules {
    let season = season.max(2026);
    let year = i32::from(season);
    let later = (season > 2026).then_some("the text for 2026/27; later amendments are unknown");
    let share = |value: u32, clause: &'static str| Figure { value, clause, unverified: later };
    let (minimum, least, trading, cap) = match division {
        Division::Primera => (3_000, 2_000, WHOLE, 2_500),
        Division::Segunda => (4_000, 3_000, 8_000, 1_000),
    };
    Rules {
        season,
        source: SOURCE,
        minimum_bps: share(minimum, "art. 34.3"),
        least_bps: share(least, "art. 34.3 d"),
        trading_bps: share(trading, "item 10.1"),
        trading_cap_bps: share(cap, "art. 64.1"),
        trading_left_bps: (division == Division::Segunda).then(|| share(2_000, "art. 65.2")),
        contribution_bps: share(6_500, "art. 84"),
        contribution_cap_bps: share(2_500, "art. 82"),
        contribution_cap_least: Figure { value: euros(6_000_000), clause: "art. 82", unverified: later },
        shed_bps: share(5_000, "art. 100.1"),
        shed_large_bps: share(6_000, "art. 100.1"),
        large_bps: share(500, "art. 100.1"),
        summer_close: Figure { value: day(year, 9, 1), clause: "RFEF competition rules, art. 23", unverified: later },
        small_bps: share(300, "art. 100.5"),
        small_most: Figure { value: euros(5_000_000), clause: "art. 100.5", unverified: later },
        published: Figure { value: day(year, 9, 10), clause: "LaLiga's list of 10 September 2026", unverified: later },
        updated: Figure {
            value: day(year + 1, 2, 10),
            clause: "art. 62.5",
            unverified: Some("the rules update the limits as things happen; the day is the sim's own"),
        },
    }
}

/// What a player's cost this season fell or rose by.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Change {
    pub key: String,
    pub amount: Pence,
    /// What he was to cost in the squad the season began with.
    pub first: Pence,
    /// Made by the summer close.
    pub early: bool,
}

#[derive(Clone, Debug)]
pub struct Inputs {
    pub assessed: NaiveDate,
    pub standing: Standing,
    pub turnover: Money,
    /// The transfer results of up to three seasons before that count towards the average.
    pub trading_before: Option<Vec<Known<Pence>>>,
    /// This season's, so far.
    pub trading: Money,
    /// Every cost outside the squad.
    pub other_costs: Money,
    pub last_loss: Money,
    /// Owners' contributions this season and in the two before.
    pub contributions: [Money; 3],
    pub player_wages: Money,
    pub coach_pay: Money,
    pub social_costs: Money,
    pub agent_costs: Money,
    pub amortisation: Money,
    /// The squad cost the season began with, and what has changed since.
    pub first_cost: Money,
    pub shed: Option<Vec<Known<Change>>>,
    pub added: Option<Vec<Known<Change>>>,
}

fn share(amount: Pence, bps: u32) -> Result<Pence, RuleError> {
    floor_pence(i128::from(amount.pence()) * i128::from(bps))
}

/// Capacity generated and used under article 100: each in the season it belongs to.
///
/// The extra tenth for a big contract counts only as far as contracts signed by the summer
/// close lean on it.
pub fn capacity(rules: &Rules, first_cost: Pence, shed: &[Change], added: &[Change], on: NaiveDate) -> Result<(Pence, Pence), RuleError> {
    let half = i128::from(rules.shed_bps.value);
    let more = i128::from(rules.shed_large_bps.value) - half;
    let (mut generated, mut early, mut extra) = (0i128, 0i128, 0i128);
    for change in shed {
        if change.amount.is_negative() {
            return Err(RuleError::Negative("cost shed"));
        }
        let amount = i128::from(change.amount.pence());
        generated += amount * half;
        if change.early {
            early += amount * half;
            let large = i128::from(change.first.pence()) * i128::from(WHOLE)
                >= i128::from(first_cost.pence()) * i128::from(rules.large_bps.value);
            extra += if large { amount * more } else { 0 };
        }
    }
    let sum = |early: bool| Pence::sum(added.iter().filter(|c| c.early || !early).map(|c| c.amount));
    if added.iter().any(|c| c.amount.is_negative()) {
        return Err(RuleError::Negative("cost added"));
    }
    if on > rules.summer_close.value {
        extra = (i128::from(sum(true)?.pence()) * i128::from(WHOLE) - early).clamp(0, extra);
    }
    Ok((floor_pence(generated + extra)?, sum(false)?))
}

pub fn test(rules: &Rules, inputs: &Inputs) -> Result<Working, RuleError> {
    let at = inputs.assessed;
    let mut lines = Vec::new();
    let turnover = *need("turnover", &inputs.turnover, at)?;
    lines.push(Line::new("turnover", turnover, "art. 39"));
    let base = turnover.max(Pence::ZERO);

    let before = inputs.trading_before.as_ref().ok_or(RuleError::Missing("transfer results before"))?;
    let before = before.iter().map(|k| seen("transfer results before", k, at).copied()).collect::<Result<Vec<_>, _>>()?;
    if before.len() > 3 {
        return Err(RuleError::OutOfRange("transfer results before"));
    }
    let average = Pence::new(Pence::sum(before.iter().copied())?.pence().max(0) / before.len().max(1) as i64);
    let budgeted = share(average, rules.trading_bps.value)?.min(share(base, rules.trading_cap_bps.value)?);
    let made = *need("transfer result", &inputs.trading, at)?;
    lines.push(Line::new("transfer profit budgeted", budgeted, rules.trading_bps.clause));
    lines.push(Line::new("transfer result so far", made, "art. 67"));
    let trading = match rules.trading_left_bps {
        Some(left) if at > rules.summer_close.value && made < budgeted => {
            made.checked_add(share(budgeted, left.value)?)?.min(budgeted)
        }
        _ => budgeted.max(made),
    };
    lines.push(Line::new("transfer profit counted", trading, "arts. 64, 65, 67"));

    let mut given = Vec::with_capacity(3);
    for (name, input) in ["contributions", "contributions a season before", "contributions two seasons before"]
        .into_iter()
        .zip(&inputs.contributions)
    {
        given.push(cost(&mut lines, name, input, at, "art. 84")?);
    }
    let whole = i128::from(Pence::sum(given)?.pence()) * i128::from(rules.contribution_bps.value);
    let cap = share(base, rules.contribution_cap_bps.value)?.max(rules.contribution_cap_least.value);
    let contributed = floor_pence(whole / 3)?.min(cap);
    lines.push(Line::new("contributions counted", contributed, "arts. 82, 84"));

    let other = cost(&mut lines, "other costs", &inputs.other_costs, at, "art. 44")?;
    let loss = cost(&mut lines, "last season's loss", &inputs.last_loss, at, "art. 44")?;
    let even = Pence::sum([turnover, trading, contributed])?.checked_sub(other)?.checked_sub(loss)?;
    lines.push(Line::new("break-even limit", even, "art. 44"));
    let minimum = if even.is_negative() { rules.least_bps } else { rules.minimum_bps };
    let floor = share(base, minimum.value)?;
    lines.push(Line::new("guaranteed minimum", floor, minimum.clause));
    let limit = even.max(floor);
    lines.push(Line::new("squad cost limit", limit, "arts. 34, 44"));

    let mut spent = Vec::new();
    for (name, input) in [
        ("player wages", &inputs.player_wages),
        ("coaches", &inputs.coach_pay),
        ("social costs", &inputs.social_costs),
        ("agent costs", &inputs.agent_costs),
        ("amortisation", &inputs.amortisation),
    ] {
        spent.push(cost(&mut lines, name, input, at, "art. 39")?);
    }
    let squad = Pence::sum(spent)?;
    lines.push(Line::new("squad cost", squad, "art. 39"));

    let first_cost = cost(&mut lines, "squad cost the season began with", &inputs.first_cost, at, "art. 96")?;
    let changes = |name: &'static str, list: &Option<Vec<Known<Change>>>| -> Result<Vec<Change>, RuleError> {
        let list = list.as_ref().ok_or(RuleError::Missing(name))?;
        list.iter().map(|k| seen(&k.value.key, k, at).cloned()).collect()
    };
    let (shed, added) = (changes("cost shed", &inputs.shed)?, changes("cost added", &inputs.added)?);
    let (generated, used) = capacity(rules, first_cost, &shed, &added, at)?;
    let left = generated.checked_sub(used)?.max(Pence::ZERO);
    lines.push(Line::new("capacity generated", generated, "art. 100"));
    lines.push(Line::new("capacity used", used, "art. 100"));

    let balance = limit.checked_sub(squad)?;
    let small = share(base, rules.small_bps.value)?.min(rules.small_most.value);
    let room = if balance.is_negative() {
        left
    } else if balance <= small {
        balance.max(left)
    } else {
        balance
    };
    lines.push(Line::new("registration room", room, "arts. 93.2, 100"));

    let finding = if balance.is_negative() {
        Finding::Over { by: Pence::ZERO.checked_sub(balance)? }
    } else {
        Finding::Within
    };
    let reason = match finding {
        Finding::Over { by } => format!("{by} over its limit: it may register new players for {room} this season"),
        _ => format!("inside its limit, with {room} left for new players this season"),
    };
    // The limit as a share of turnover, for the reader. The limit itself decides.
    let bps = if base.is_positive() {
        let bps = ceil_pence(i128::from(limit.pence()) * i128::from(WHOLE) * i128::from(WHOLE) / i128::from(base.pence()))?;
        u32::try_from(bps.pence()).unwrap_or(u32::MAX)
    } else {
        0
    };
    let year = i32::from(rules.season);
    Ok(Working {
        source: rules.source,
        season: rules.season,
        assessed: at,
        periods: vec![Period { name: "season", from: day(year, 7, 1), to: day(year + 1, 6, 30) }],
        lines,
        ratio: Ratio::new(squad, turnover),
        thresholds: vec![Threshold {
            name: "Limit",
            bps,
            limit,
            clause: "arts. 34, 44",
            unverified: rules.minimum_bps.unverified,
        }],
        outcome: Outcome::new(inputs.standing, finding),
        reason,
        not_covered: NOT_COVERED,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const JULY: NaiveDate = day(2026, 7, 20);
    const AUTUMN: NaiveDate = day(2026, 10, 1);

    fn pounds(thousands: i64) -> Pence {
        Pence::new(thousands * 100_000)
    }

    /// Thousands, known all along.
    fn k(thousands: i64) -> Money {
        Some(Known { value: pounds(thousands), known_on: day(2026, 7, 1) })
    }

    fn change(thousands: i64, first: i64, early: bool) -> Change {
        Change { key: "x".into(), amount: pounds(thousands), first: pounds(first), early }
    }

    fn known(changes: &[Change]) -> Option<Vec<Known<Change>>> {
        Some(changes.iter().map(|c| Known { value: c.clone(), known_on: day(2026, 7, 1) }).collect())
    }

    /// £100m of turnover, £60m of other costs and a squad of £40m: exactly at its limit.
    fn even(at: NaiveDate) -> Inputs {
        Inputs {
            assessed: at,
            standing: Standing::Filed,
            turnover: k(100_000),
            trading_before: Some(Vec::new()),
            trading: k(0),
            other_costs: k(60_000),
            last_loss: k(0),
            contributions: [k(0), k(0), k(0)],
            player_wages: k(30_000),
            coach_pay: k(1_000),
            social_costs: k(1_000),
            agent_costs: k(2_000),
            amortisation: k(6_000),
            first_cost: k(40_000),
            shed: Some(Vec::new()),
            added: Some(Vec::new()),
        }
    }

    fn line(division: Division, inputs: &Inputs, name: &str) -> Pence {
        test(&rules(2026, division), inputs).unwrap().line(name).unwrap()
    }

    #[test]
    fn a_budget_that_breaks_even_is_within_to_the_penny() {
        use Division::*;
        for division in [Primera, Segunda] {
            let mut inputs = even(JULY);
            let found = |i: &Inputs| test(&rules(2026, division), i).unwrap().outcome.finding();
            assert_eq!(found(&inputs), Finding::Within);
            assert_eq!(line(division, &inputs, "registration room"), Pence::ZERO);
            inputs.agent_costs = Some(Known { value: Pence::new(200_000_001), known_on: JULY });
            assert_eq!(found(&inputs), Finding::Over { by: Pence::new(1) });
        }
        // A loss last season comes off the limit whole, and a pound of cost elsewhere too.
        let worse = Inputs { last_loss: k(3_000), other_costs: k(62_000), ..even(JULY) };
        assert_eq!(line(Primera, &worse, "squad cost limit"), pounds(35_000));
    }

    /// Article 34.3 by hand on a turnover of £100m: 30% and 40%, or 20% and 30% when the
    /// formula goes below nothing. At nothing exactly it is not negative.
    #[test]
    fn the_guaranteed_minimum_by_hand() {
        use Division::*;
        for (division, other, limit) in [
            (Primera, 69_000, 31_000),
            (Primera, 71_000, 30_000),
            (Primera, 100_000, 30_000),
            (Primera, 100_001, 20_000),
            (Segunda, 59_000, 41_000),
            (Segunda, 61_000, 40_000),
            (Segunda, 100_001, 30_000),
        ] {
            let inputs = Inputs { other_costs: k(other), ..even(JULY) };
            assert_eq!(line(division, &inputs, "squad cost limit"), pounds(limit), "{division:?} {other}");
        }
    }

    /// Item 10.1 and article 65 by hand: an average of (12 + 9 − 3) / 3 = £6m.
    #[test]
    fn transfer_profit_by_hand() {
        use Division::*;
        let of = |at, made: i64, before: &[i64]| Inputs {
            trading: k(made),
            trading_before: Some(before.iter().map(|&b| k(b).unwrap()).collect()),
            ..even(at)
        };
        let past = [12_000, 9_000, -3_000];
        for (division, at, made, before, counted) in [
            (Primera, JULY, 0, &past[..], 6_000),
            (Segunda, JULY, 0, &past[..], 4_800),
            // The caps: 25% and 10% of the £100m.
            (Primera, JULY, 0, &[90_000][..], 25_000),
            (Segunda, JULY, 0, &[90_000][..], 10_000),
            // An average below nothing counts as nothing.
            (Primera, JULY, 0, &[1_000, -4_000][..], 0),
            // More than the budget counts once it is made (art. 67).
            (Primera, AUTUMN, 9_000, &past[..], 9_000),
            // Segunda after the close: what was made and a fifth of 4.8, never above it.
            (Segunda, AUTUMN, 0, &past[..], 960),
            (Segunda, AUTUMN, 3_000, &past[..], 3_960),
            (Segunda, AUTUMN, 4_500, &past[..], 4_800),
            (Segunda, AUTUMN, 5_000, &past[..], 5_000),
            (Primera, AUTUMN, 0, &past[..], 6_000),
        ] {
            assert_eq!(line(division, &of(at, made, before), "transfer profit counted"), pounds(counted), "{division:?} {at} {made}");
        }
    }

    /// 65% of a contribution in thirds: £9m gives £1.95m a season for three. The cap is a
    /// quarter of turnover, or €6m (£5.16m) if that is more.
    #[test]
    fn contributions_by_hand() {
        use Division::*;
        let of = |turnover, given: [i64; 3]| Inputs { turnover: k(turnover), contributions: given.map(k), ..even(JULY) };
        for (turnover, given, counted) in [
            (100_000, [9_000, 0, 0], 1_950),
            (100_000, [0, 0, 9_000], 1_950),
            (100_000, [9_000, 9_000, 9_000], 5_850),
            (100_000, [600_000, 0, 0], 25_000),
            (10_000, [60_000, 0, 0], 5_160),
        ] {
            assert_eq!(line(Segunda, &of(turnover, given), "contributions counted"), pounds(counted), "{turnover} {given:?}");
        }
    }

    /// The rule review's worked club: £100m of squad against a limit of £70m. Releasing a
    /// £3m player makes £1.5m of room. Selling an £8m player before the summer close makes
    /// £4.8m, and after it £4m. Each is cut by what has been used.
    #[test]
    fn article_100_by_hand() {
        let rules = rules(2026, Division::Primera);
        let first = pounds(100_000);
        let release = change(3_000, 3_000, true);
        let sale = |early| change(8_000, 8_000, early);
        let of = |shed: &[Change], added: &[Change], on| capacity(&rules, first, shed, added, on).unwrap();
        assert_eq!(of(&[release.clone()], &[], JULY), (pounds(1_500), Pence::ZERO));
        assert_eq!(of(&[release.clone(), sale(true)], &[], JULY).0, pounds(6_300));
        assert_eq!(of(&[release.clone(), sale(false)], &[], AUTUMN).0, pounds(5_500));
        // Unused by the close, the extra tenth is gone; used, it stands for those contracts.
        assert_eq!(of(&[sale(true)], &[], AUTUMN).0, pounds(4_000));
        assert_eq!(of(&[sale(true)], &[change(4_600, 0, true)], AUTUMN), (pounds(4_600), pounds(4_600)));
        assert_eq!(of(&[sale(true)], &[change(4_600, 0, false)], AUTUMN), (pounds(4_000), pounds(4_600)));
        // A later release adds its half beside it.
        assert_eq!(of(&[sale(true), change(2_000, 2_000, false)], &[change(4_800, 0, true)], AUTUMN).0, pounds(5_800));
        // 5% of the first cost is large, and a pound less is not.
        assert_eq!(of(&[change(5_000, 5_000, true)], &[], JULY).0, pounds(3_000));
        assert_eq!(of(&[change(4_999, 4_999, true)], &[], JULY).0, Pence::new(4_999 * 50_000));
    }

    /// However cost comes and goes, a club that registers inside its room never ends
    /// further over than the season began, and a club inside its limit never goes over.
    #[test]
    fn registering_within_the_room_never_makes_a_club_worse() {
        for division in [Division::Primera, Division::Segunda] {
            let rules = rules(2026, division);
            for wages in [20_000, 30_000, 45_000, 70_000] {
                let first = wages + 10_000;
                let start = Inputs { player_wages: k(wages), first_cost: k(first), ..even(JULY) };
                let limit = line(division, &start, "squad cost limit");
                let over = pounds(first).checked_sub(limit).unwrap().max(Pence::ZERO);
                let (mut shed, mut added) = (Vec::new(), Vec::new());
                let mut now = wages;
                // A fixed sequence of departures, some large, each followed by all the
                // registrations the room allows.
                for (step, gone) in [900, 4_000, 150, 2_500, 700, 5_200, 60].into_iter().enumerate() {
                    let early = step < 4;
                    let at = if early { JULY } else { AUTUMN };
                    shed.push(change(gone, gone, early));
                    now -= gone;
                    for _ in 0..2 {
                        let inputs = Inputs { assessed: at, player_wages: k(now), first_cost: k(first), shed: known(&shed),
                            added: known(&added), ..even(at) };
                        let working = test(&rules, &inputs).unwrap();
                        let room = working.line("registration room").unwrap().pence() / 100_000;
                        added.push(change(room, 0, early));
                        now += room;
                        let after = pounds(now + 10_000).checked_sub(limit).unwrap();
                        assert!(after <= over, "{division:?} {wages} step {step}: {after} over, from {over}");
                    }
                }
            }
        }
    }

    /// Just under its limit a club may still use the capacity it made (art. 100.5).
    #[test]
    fn a_small_balance_keeps_the_capacity() {
        let inputs = |saved: i64| Inputs {
            player_wages: k(30_000 - saved),
            shed: known(&[change(20_000, 0, true)]),
            ..even(JULY)
        };
        // £10m of capacity. The threshold is the lesser of 3% of £100m and €5m: £3m.
        assert_eq!(line(Division::Primera, &inputs(3_000), "registration room"), pounds(10_000));
        assert_eq!(line(Division::Primera, &inputs(3_001), "registration room"), pounds(3_001));
    }

    #[test]
    fn nothing_missing_or_unknown_is_guessed() {
        let rules = rules(2026, Division::Primera);
        assert_eq!(test(&rules, &Inputs { turnover: None, ..even(JULY) }).unwrap_err(), RuleError::Missing("turnover"));
        assert_eq!(test(&rules, &Inputs { shed: None, ..even(JULY) }).unwrap_err(), RuleError::Missing("cost shed"));
        let late = Some(Known { value: Pence::ZERO, known_on: AUTUMN });
        assert!(matches!(test(&rules, &Inputs { trading: late, ..even(JULY) }), Err(RuleError::Unseen { .. })));
        // No turnover: no ratio, a minimum of nothing, and the whole squad over.
        let none = Inputs { turnover: k(0), other_costs: k(0), ..even(JULY) };
        let working = test(&rules, &none).unwrap();
        assert_eq!((working.ratio, working.outcome.finding()), (None, Finding::Over { by: pounds(40_000) }));
    }
}
