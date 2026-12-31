//! Late payment and administration in England (finance plan step F11, regulation model 3;
//! `planning/rules/insolvency.md` has the sources). The figures and the arithmetic are
//! here; `world::regulate::insolvency` reads the books and posts what follows.
//!
//! Three kinds of bill count: the payroll, the tax on it and transfer instalments.

use crate::fmath::Exact as _;
use chrono::{Datelike, Days, Months, NaiveDate, Weekday};

use crate::finance::owner::{Owner, OwnerKind};
use crate::finance::money::Pence;

pub const SOURCE: &str = "EFL Handbook 2024/25, Regulations 12, 17, 52 and 54; Premier League Handbook 2026/27, E.17 to E.38";

/// Wages or their tax may be this many working days late before the EFL registers nobody
/// for the club (17.1, 54.1).
pub const GRACE: u32 = 2;
/// The days late in a year that bring a warning, a fine, and three windows without a fee
/// (52.6.3).
pub const WARNED: u32 = 10;
pub const FINED: u32 = 20;
pub const NO_FEES: u32 = 30;
/// The windows a club goes without paying a fee.
const WINDOWS: u32 = 3;
/// The fine, in percent of what is late.
const FINE_PERCENT: i128 = 5;

/// Points for going into administration (EFL 12.2, Premier League E.35), and for leaving
/// it with less than `DIVIDEND` percent for the creditors who are not football's.
pub const EFL_POINTS: u32 = 12;
pub const PREMIER_POINTS: u32 = 9;
pub const SHORT_POINTS: u32 = 15;
pub const DIVIDEND: i128 = 25;

/// The hazard of administration a month, for each month the oldest bill is late (spec 07
/// §5.20, *prior*).
pub const HAZARD: f64 = 0.15;
/// The tax office presses harder than anybody else.
const TAX_PRESSURE: f64 = 2.0;
/// The months to a sale: the least, the likeliest and the most (*prior*).
const MONTHS: (f64, f64, f64) = (1.0, 4.0, 9.0);

/// The working days after `due` up to `day`: 0 on the day itself.
pub fn working_days_late(due: NaiveDate, day: NaiveDate) -> u32 {
    let workday = |d: &NaiveDate| super::ssr::working_day(*d) == *d;
    due.iter_days().skip(1).take_while(|d| *d <= day).filter(workday).count() as u32
}

/// The days, from `from` to `today`, on which anything was late, each counted once. A bill
/// is late from the day after it fell due to the day it was cleared, both counted.
pub fn days_late(bills: &[(NaiveDate, Option<NaiveDate>)], from: NaiveDate, today: NaiveDate) -> u32 {
    let mut spans: Vec<(NaiveDate, NaiveDate)> = bills
        .iter()
        .map(|&(due, cleared)| (due.succ_opt().expect("a date").max(from), cleared.map_or(today, |day| day.min(today))))
        .filter(|(first, last)| first <= last)
        .collect();
    spans.sort();
    let (mut days, mut counted) = (0, from.pred_opt().expect("a date"));
    for (first, last) in spans {
        let first = first.max(counted.succ_opt().expect("a date"));
        if first <= last {
            days += (last - first).num_days() + 1;
            counted = last;
        }
    }
    days as u32
}

/// The league's fine at `FINED` days: a share of what is late, and at least the division's
/// own minimum (1 is the Premier League, which has none).
pub fn fine(owed: i128, division: u8) -> i128 {
    let least = match division {
        2 => 6_000,
        3 => 3_500,
        _ => 2_000,
    };
    (owed * FINE_PERCENT / 100).max(least * 100)
}

/// The last day a club ordered on `day` pays no fee: the end of the third window that
/// opens after it (1 July to 31 August, and January).
pub fn no_fees_until(day: NaiveDate) -> NaiveDate {
    let date = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).expect("a date");
    (day.year()..)
        .flat_map(|y| [(date(y, 1, 1), date(y, 1, 31)), (date(y, 7, 1), date(y, 8, 31))])
        .filter(|&(opens, _)| opens > day)
        .nth(WINDOWS as usize - 1)
        .expect("windows go on")
        .1
}

/// The fourth Thursday in March of `season` (12.4).
pub fn deadline(season: u16) -> NaiveDate {
    NaiveDate::from_weekday_of_month_opt(i32::from(season) + 1, 3, Weekday::Thu, 4).expect("a fourth Thursday")
}

/// Which table the points come off.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Falls {
    /// This season's, at once.
    Now,
    /// This season's if the club has stayed up without them, or else the next's (12.5).
    IfSafe,
    /// The next season's: this one is over.
    Next,
}

/// Where the points of a club that went in on `day` fall, its last league match of
/// `season` being on `last` (`None` for a club whose division is not played).
pub fn falls(premier: bool, season: u16, day: NaiveDate, last: Option<NaiveDate>) -> Falls {
    let early = day <= deadline(season);
    match last {
        Some(last) if last <= day => Falls::Next,
        Some(_) if premier || early => Falls::Now,
        Some(_) => Falls::IfSafe,
        None if early => Falls::Now,
        None => Falls::Next,
    }
}

/// How long the oldest bill has been late, in whole months.
pub fn months_late(due: NaiveDate, day: NaiveDate) -> u32 {
    (1..).take_while(|&k| due + Months::new(k) <= day).count() as u32
}

/// The chance that a club whose oldest bill is `months` late goes into administration this
/// month.
pub fn hazard(months: u32, tax: bool) -> f64 {
    let pressure = if tax { TAX_PRESSURE } else { 1.0 };
    1.0 - (-HAZARD * f64::from(months) * pressure).exact_exp()
}

/// The months to a sale for a uniform draw `u`: a triangular draw, to the nearest month.
pub fn months_to_sale(u: f64) -> u32 {
    let (least, mode, most) = MONTHS;
    let rise = (mode - least) / (most - least);
    let months = if u < rise {
        least + (u * (most - least) * (mode - least)).sqrt()
    } else {
        most - ((1.0 - u) * (most - least) * (most - mode)).sqrt()
    };
    months.round() as u32
}

/// What the buyer and the club pay at the sale.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Price {
    /// New money from the buyer, his loan to the club apart.
    pub capital: i128,
    /// What all the rest get between them.
    pub rest: i128,
}

/// The price of a club with `cash`: `full` is paid in full, and `rest` is owed to those who
/// get `DIVIDEND` percent if `money`, what a buyer has left this year, and the club's cash
/// allow it, or whatever is left if they do not. His money goes first.
pub fn price(money: i128, cash: i128, full: i128, rest: i128, fair: i128) -> Price {
    let money = money.max(full - cash).max(0);
    let paid = fair.min(money + cash - full).min(rest).max(0);
    Price { capital: money.min(full + paid), rest: paid }
}

/// `DIVIDEND` percent of a claim, rounded up: at least that much in the pound.
pub fn fair_share(claim: i128) -> i128 {
    (claim * DIVIDEND + 99) / 100
}

/// What each claim gets of `paid`: its fair share if that is what all of them get, or by
/// size, rounded down. Never more than `paid` in all.
pub fn shares(claims: &[i128], paid: i128) -> Vec<i128> {
    let (total, fair) = (claims.iter().sum::<i128>(), claims.iter().map(|&c| fair_share(c)).sum::<i128>());
    claims.iter().map(|&claim| if paid >= fair { fair_share(claim) } else { claim * paid / total }).collect()
}

/// The kinds of owner a division's clubs are bought by, with their weights in percent, as
/// `data/build_finance_pack.py` draws the first ones (spec 07 §5.21's priors).
fn mix(division: u8) -> &'static [(OwnerKind, u32)] {
    use OwnerKind::*;
    match division {
        1 => &[(Billionaire, 35), (MultiSport, 35), (PrivateEquity, 10), (StateLinked, 10), (MultiClub, 10)],
        2 => &[(Billionaire, 25), (MultiSport, 20), (LocalBusiness, 35), (MultiClub, 10), (PrivateEquity, 10)],
        3 => &[(LocalBusiness, 60), (Billionaire, 10), (MultiSport, 15), (MultiClub, 5), (FanTrust, 10)],
        _ => &[(LocalBusiness, 75), (MultiSport, 10), (Billionaire, 5), (FanTrust, 10)],
    }
}

/// The uniform draws a buyer takes.
pub const BUYER_DRAWS: u32 = 5;

/// A buyer for a club of `division`, from uniform draws of his kind, wealth, gambling,
/// stance and ambition.
pub fn buyer(division: u8, u: [f64; BUYER_DRAWS as usize]) -> Owner {
    buyer_from(mix(division), u)
}

/// `buyer` from any mix of kinds, in percent.
pub fn buyer_from(mix: &[(OwnerKind, u32)], u: [f64; BUYER_DRAWS as usize]) -> Owner {
    use OwnerKind::*;
    let mut below = 0;
    let kind = mix.iter().find(|&&(_, weight)| {
        below += weight;
        u[0] * 100.0 < f64::from(below)
    }).unwrap_or(&mix[mix.len() - 1]).0;
    // £m, evenly spread by its log, and the archetype's stance.
    let (low, high, stance) = match kind {
        LocalBusiness => (5.0, 80.0, 8_500),
        Billionaire => (1_000.0, 20_000.0, 10_000),
        StateLinked => (50_000.0, 300_000.0, 10_000),
        PrivateEquity => (1_000.0, 10_000.0, 7_800),
        MultiSport => (2_000.0, 20_000.0, 8_500),
        MultiClub => (1_000.0, 10_000.0, 8_500),
        FanTrust => (0.0, 0.0, 7_800),
    };
    let wealth: f64 = if kind == FanTrust { 0.0 } else { low * (high / low as f64).exact_powf(u[1]) };
    let stance = if matches!(kind, Billionaire | LocalBusiness) && u[2] < 0.2 { 11_000 } else { stance };
    Owner {
        kind,
        wealth: Pence::new((wealth * 1e6).round() as i64 * 100),
        stance: (stance + ((u[3] - 0.5) * 1_000.0).round() as i32).clamp(5_000, 12_000) as u16,
        ambition: (u[4] * 1_000.0).round() as u16,
    }
}

/// The first of the month `months` after `day`.
pub fn sale_day(entered: NaiveDate, months: u32) -> NaiveDate {
    let first = entered - Days::new(u64::from(entered.day0()));
    first + Months::new(months)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn d(year: i32, month: u32, day: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(year, month, day).unwrap()
    }

    #[test]
    fn working_days_leave_out_weekends() {
        // 28 August 2026 is a Friday: Monday 31st is one, Wednesday 2nd three.
        let due = d(2026, 8, 28);
        assert_eq!([28, 29, 30, 31].map(|k| working_days_late(due, d(2026, 8, k))), [0, 0, 0, 1]);
        assert_eq!([1, 2].map(|k| working_days_late(due, d(2026, 9, k))), [2, 3]);
        // From a Saturday the first is Monday.
        assert_eq!(working_days_late(d(2026, 11, 28), d(2026, 12, 2)), 3);
    }

    /// Days are counted once however many bills are late on them, against counting them one
    /// by one.
    #[test]
    fn days_late_count_each_day_once() {
        let from = d(2026, 7, 1);
        // Due on the 28th and paid on the 31st: three days.
        assert_eq!(days_late(&[(d(2026, 8, 28), Some(d(2026, 8, 31)))], from, d(2027, 6, 30)), 3);
        // Paid on the day: none. A bill from last season counts from 1 July.
        assert_eq!(days_late(&[(d(2026, 8, 28), Some(d(2026, 8, 28)))], from, d(2027, 6, 30)), 0);
        assert_eq!(days_late(&[(d(2026, 5, 1), None)], from, d(2026, 7, 10)), 10);
        // 2nd to 11th and 6th to 15th are fourteen days, not twenty.
        let two = [(d(2026, 9, 1), Some(d(2026, 9, 11))), (d(2026, 9, 5), Some(d(2026, 9, 15)))];
        assert_eq!(days_late(&two, from, d(2026, 12, 1)), 14);
        let mut state = 11u64;
        let mut next = |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            state % below
        };
        for _ in 0..500 {
            let start = d(2026, 5, 1);
            let bills: Vec<_> = (0..next(7)).map(|_| {
                let due = start + Days::new(next(300));
                (due, (next(3) > 0).then(|| due + Days::new(next(60))))
            }).collect();
            let today = start + Days::new(next(365));
            let late = |day: &NaiveDate| bills.iter().any(|&(due, cleared)| due < *day && cleared.is_none_or(|c| *day <= c));
            let by_day = from.iter_days().take_while(|day| *day <= today).filter(late).count() as u32;
            assert_eq!(days_late(&bills, from, today), by_day, "{bills:?} {today}");
        }
    }

    #[test]
    fn a_fine_is_a_twentieth_and_never_under_the_divisions_least() {
        assert_eq!(fine(100_000_000, 2), 5_000_000); // 5% of £1m
        assert_eq!([2, 3, 4].map(|division| fine(100, division)), [600_000, 350_000, 200_000]);
        // £120,000 is where the Championship's minimum stops binding.
        assert_eq!((fine(12_000_000, 2), fine(12_000_100, 2)), (600_000, 600_005));
    }

    #[test]
    fn three_full_windows_pass_before_a_fee() {
        // From December: January, the summer and January again.
        assert_eq!(no_fees_until(d(2026, 12, 5)), d(2028, 1, 31));
        // A window already open does not count, not even on its first day.
        assert_eq!(no_fees_until(d(2027, 1, 1)), d(2028, 8, 31));
        assert_eq!(no_fees_until(d(2026, 12, 31)), d(2028, 1, 31));
        assert_eq!(no_fees_until(d(2027, 2, 3)), d(2028, 8, 31));
        assert_eq!(no_fees_until(d(2026, 8, 20)), d(2028, 1, 31));
    }

    /// Regulation 12.4 and 12.5, either side of the fourth Thursday in March and of the last
    /// match.
    #[test]
    fn the_points_fall_by_the_date() {
        assert_eq!((deadline(2026), deadline(2027)), (d(2027, 3, 25), d(2028, 3, 23)));
        let last = Some(d(2027, 5, 1));
        assert_eq!(falls(false, 2026, d(2026, 10, 1), last), Falls::Now);
        assert_eq!(falls(false, 2026, d(2027, 3, 25), last), Falls::Now);
        assert_eq!(falls(false, 2026, d(2027, 3, 26), last), Falls::IfSafe);
        assert_eq!(falls(false, 2026, d(2027, 5, 1), last), Falls::Next);
        // The Premier League has no such date: what is still to be scored will do.
        assert_eq!(falls(true, 2026, d(2027, 5, 1), Some(d(2027, 5, 23))), Falls::Now);
        assert_eq!(falls(true, 2026, d(2027, 6, 1), Some(d(2027, 5, 23))), Falls::Next);
        assert_eq!(falls(false, 2026, d(2026, 7, 1), None), Falls::Now);
        assert_eq!(falls(false, 2026, d(2027, 4, 1), None), Falls::Next);
    }

    #[test]
    fn the_hazard_grows_with_the_months_and_the_taxman() {
        assert_eq!([(28, 9), (28, 10), (1, 11)].map(|(day, month)| months_late(d(2026, 8, 28), d(2026, month, day))), [1, 2, 2]);
        assert_eq!(months_late(d(2026, 8, 28), d(2026, 9, 27)), 0);
        assert_eq!(hazard(0, true), 0.0);
        // 1 − e^−x, by its series: x is the hazard for one month, twice it with tax owed.
        for (months, tax, x) in [(1, false, HAZARD), (1, true, 2.0 * HAZARD), (3, true, 6.0 * HAZARD)] {
            let (mut term, mut sum) = (1.0, 0.0);
            for n in 1..40 {
                term *= -x / f64::from(n);
                sum -= term;
            }
            assert!((hazard(months, tax) - sum).abs() < 1e-12);
        }
    }

    /// The triangular draw against its own distribution: (m − 1)² / 24 up to the mode of 4,
    /// and 1 − (9 − m)² / 40 after it.
    #[test]
    fn a_sale_takes_one_to_nine_months_and_most_often_four() {
        assert_eq!((months_to_sale(0.0), months_to_sale(1.0 - 1e-12)), (1, 9));
        let n = 240_000;
        let mut counts = [0; 10];
        for k in 0..n {
            counts[months_to_sale((f64::from(k) + 0.5) / f64::from(n)) as usize] += 1;
        }
        let below = |m: f64| if m <= 4.0 { (m - 1.0).max(0.0).powi(2) / 24.0 } else { 1.0 - (9.0 - m).max(0.0).powi(2) / 40.0 };
        for m in 1..=9 {
            let share = f64::from(counts[m]) / f64::from(n);
            assert!((share - (below(m as f64 + 0.5) - below(m as f64 - 0.5))).abs() < 1e-4, "{m}: {share}");
        }
        assert_eq!(counts.iter().max(), Some(&counts[4]));
        assert_eq!(sale_day(d(2026, 10, 1), 9), d(2027, 7, 1));
    }

    #[test]
    fn a_price_pays_football_first_and_a_quarter_if_it_can() {
        // £10m to football and the bank, £8m to the rest, £1m in the bank.
        let m = 100_000_000;
        let (full, rest, cash) = (10 * m, 8 * m, m);
        let fair = fair_share(rest);
        assert_eq!(fair, 2 * m);
        // £50m to spend: he pays all £12m and the club keeps its cash.
        assert_eq!(price(50 * m, cash, full, rest, fair), Price { capital: 12 * m, rest: 2 * m });
        // £11.5m: the club's cash makes up the rest.
        assert_eq!(price(23 * m / 2, cash, full, rest, fair), Price { capital: 23 * m / 2, rest: 2 * m });
        // £10m: with £1m of the club's that is £1m for the rest, 12.5p in the pound.
        assert_eq!(price(10 * m, cash, full, rest, fair), Price { capital: 10 * m, rest: m });
        // Nobody with less than £9m gets the club; if it must be he, he finds it.
        assert_eq!(price(m, cash, full, rest, fair), Price { capital: 9 * m, rest: 0 });
        // A club with more cash than it owes needs nothing.
        assert_eq!(price(0, 20 * m, full, rest, fair), Price { capital: 0, rest: 2 * m });
        assert_eq!(shares(&[6 * m, 2 * m], 2 * m), [3 * m / 2, m / 2]);
        assert_eq!(shares(&[6 * m, 2 * m], m), [3 * m / 4, m / 4]);
        assert_eq!(shares(&[], 0), Vec::<i128>::new());
    }

    /// Whatever the figures: nobody is paid from nowhere or more than he is owed, football
    /// always in full, and the rest a quarter whenever there is the money.
    #[test]
    fn a_price_never_makes_or_loses_a_penny() {
        let mut state = 5u64;
        let mut next = |below: u64| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            i128::from(state % below)
        };
        for _ in 0..5_000 {
            let claims: Vec<i128> = (0..next(6)).map(|_| 1 + next(900_000)).collect();
            let (money, cash, full) = (next(2_000_000), next(500_000), next(1_500_000));
            let (rest, fair) = (claims.iter().sum(), claims.iter().map(|&c| fair_share(c)).sum());
            let Price { capital, rest: paid } = price(money, cash, full, rest, fair);
            let got = shares(&claims, paid);
            let sum: i128 = got.iter().sum();
            assert!(sum <= paid && paid - sum < claims.len().max(1) as i128);
            // What the club has left is not below nothing.
            assert!(cash + capital >= full + sum);
            assert!(capital <= money || capital == full - cash);
            assert!(claims.iter().zip(&got).all(|(claim, got)| (0..=*claim).contains(got)));
            if money + cash >= full + fair {
                assert!(claims.iter().zip(&got).all(|(claim, got)| 4 * got >= *claim));
                assert_eq!(sum, fair);
            }
        }
    }

    /// The buyers of a division come in its mix, each within his kind's range.
    #[test]
    fn buyers_follow_the_divisions_mix() {
        for division in 1..=4 {
            assert_eq!(mix(division).iter().map(|m| m.1).sum::<u32>(), 100);
            let n = 1_000;
            for &(kind, weight) in mix(division) {
                let count = (0..n).filter(|k| buyer(division, [(f64::from(*k) + 0.5) / f64::from(n), 0.5, 0.5, 0.5, 0.5]).kind == kind).count();
                assert_eq!(count as u32, weight * 10, "{division} {kind:?}");
            }
        }
        // A local business owner (from 45% in the Championship) at the middle of £5m to £80m:
        // their geometric mean, £20m, and his kind's stance.
        let owner = buyer(2, [0.5, 0.5, 0.9, 0.5, 0.25]);
        assert_eq!((owner.kind, owner.wealth, owner.stance, owner.ambition), (OwnerKind::LocalBusiness, Pence::new(2_000_000_000), 8_500, 250));
        assert_eq!(buyer(2, [0.5, 0.5, 0.1, 1.0, 0.25]).stance, 11_500);
        assert_eq!(buyer(4, [0.95, 0.5, 0.1, 0.5, 0.5]).cap(), 0);
        for k in 0..50 {
            assert!(buyer(1 + k as u8 % 4, [k as f64 / 50.0, 0.99, 0.0, 0.999, 0.9999]).check().is_ok());
        }
    }
}
