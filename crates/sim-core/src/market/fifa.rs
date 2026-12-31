//! FIFA's transfer rules that move money or bind a contract (market model 8,
//! `planning/m5-market-plan.md`, step T8). Every figure is from the Regulations on the
//! Status and Transfer of Players in force from 1 January 2027; `planning/rules/fifa.md`
//! has the articles and links. Pure arithmetic: `world::fifa` reads the careers.

use std::collections::BTreeMap;

use chrono::{Months, NaiveDate};

/// The day the rewritten regulations take effect. The player's share and the under-18s'
/// longer deals bind contracts signed from then on (art. 26); the training clubs' share is
/// older and binds every deal.
pub const FROM: NaiveDate = NaiveDate::from_ymd_opt(2027, 1, 1).expect("a date");

/// A whole fee, in the parts the shares are counted in.
pub const WHOLE: u32 = 1_000_000;
/// The training clubs' part of a fee (art. 21 and Annexe 5): 0.25% for each calendar year
/// from the one he turned 12 in to the one he turned 15 in, then 0.5% for each to 23.
pub const SOLIDARITY: u32 = 50_000;
const FIRST: i32 = 12;
const LAST: i32 = 23;

fn year_share(age: i32) -> u64 {
    if age < 16 { 2_500 } else { 5_000 }
}

/// 365 × 366, so a day of either kind of year is a whole number of parts.
const DAYS: u64 = 365 * 366;

/// Each place's part of a fee for a player born in `born` and sold on `sold`, in millionths
/// of it rounded down, by the days he was registered there. `stays` has each place and the
/// day he came, in order; `None` is no club, whose days are nobody's.
pub fn solidarity<P: Copy + Ord>(born: i32, sold: NaiveDate, stays: &[(NaiveDate, Option<P>)]) -> BTreeMap<P, u32> {
    let mut parts: BTreeMap<P, u64> = BTreeMap::new();
    for (k, &(from, place)) in stays.iter().enumerate() {
        let Some(place) = place else { continue };
        let until = stays.get(k + 1).map_or(sold, |&(next, _)| next).min(sold);
        for age in FIRST..=LAST {
            let start = NaiveDate::from_ymd_opt(born + age, 1, 1).expect("a date");
            let end = NaiveDate::from_ymd_opt(born + age + 1, 1, 1).expect("a date");
            let days = (until.min(end) - from.max(start)).num_days();
            if days > 0 {
                let year = (end - start).num_days() as u64;
                *parts.entry(place).or_default() += year_share(age) * days as u64 * (DAYS / year);
            }
        }
    }
    parts.into_iter().map(|(place, part)| (place, (part / DAYS) as u32)).filter(|&(_, part)| part > 0).collect()
}

/// The player's own part of a fixed fee when he goes abroad on low pay (art. 21bis), before
/// the training clubs' share comes off it.
pub const PLAYER: u32 = 50_000;
/// The yearly fixed pay below which he has it: EUR 150,000 at the packs' rate of 0.86, in £.
pub const LOW_PAY: u32 = 129_000;

pub fn low_paid(weekly: u32) -> bool {
    u64::from(weekly) * 52 < u64::from(LOW_PAY)
}

/// The years a contract signed at `age` on `signed` is protected for. The regulations count
/// so many entire seasons or years, whichever comes first; an entire season starts no
/// sooner than the contract, so the years always come first.
pub fn protected_years(age: f64, signed: NaiveDate) -> u32 {
    match age {
        a if signed < FROM => if a < 28.0 { 3 } else { 2 },
        a if a < 23.0 => 4,
        a if a < 28.0 => 3,
        a if a < 32.0 => 2,
        _ => 1,
    }
}

/// The last day of the protected period of a contract that ends on `end`.
pub fn protected_until(age: f64, signed: NaiveDate, end: NaiveDate) -> NaiveDate {
    let years = Months::new(12 * protected_years(age, signed));
    signed.checked_add_months(years).and_then(|day| day.pred_opt()).expect("a date").min(end)
}

/// Under 18 he signs for three seasons at most, or five with a club he has been registered
/// at for twenty months (art. 18(2)). Two whole competitions take longer than that, so the
/// article's other measure never comes first.
pub const MINOR: u16 = 3;
pub const MINOR_LONG: u16 = 5;
pub const REGISTERED_MONTHS: u32 = 20;
/// The most such deals a club may sign in a season.
pub const LONG_DEALS: usize = 5;
/// The first-team matches, of more than a half each, that raise his pay the season after.
pub const APPEARANCES: usize = 10;
pub const HALF: u8 = 45;

/// The least a week he is paid in the fourth or fifth season of such a deal, to the next
/// £100: a tenth more in the fourth and a fifth on top if he played in the third, and a
/// fifth more in the fifth if he played in the fourth.
pub fn minor_wage(weekly: u32, season: u16, played: bool) -> u32 {
    let percent = match (season, played) {
        (4, false) => 110,
        (4, true) => 130,
        (5, true) => 120,
        _ => return weekly,
    };
    (weekly * percent).div_ceil(10_000) * 100
}

#[cfg(test)]
mod tests {
    use super::*;
    use chrono::Datelike;

    fn day(y: i32, m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(y, m, d).unwrap()
    }

    /// Annexe 5's table: four years at 5% of the 5% and eight at 10% make all of it, and a
    /// club that had him from 12 to 15 has a fifth of it.
    #[test]
    fn a_whole_upbringing_is_the_whole_five_percent() {
        let stays = [(day(2000, 1, 1), Some('a')), (day(2016, 1, 1), Some('b'))];
        let parts = solidarity(2000, day(2030, 7, 1), &stays);
        assert_eq!(parts, BTreeMap::from([('a', 10_000), ('b', 40_000)]));
        assert_eq!(parts.values().sum::<u32>(), SOLIDARITY);
        // Nothing before the year he turned 12 in, nor after the one he turned 23 in.
        assert!(solidarity(2000, day(2011, 12, 31), &stays).is_empty());
        assert_eq!(solidarity(2000, day(2040, 1, 1), &stays), parts);
    }

    /// Spec 06's example: one born in 2000 and at A from the start of 2014 to the end of
    /// 2018 (14 to 18) earns it two years at 0.25% and three at 0.5%, 2% of the fee.
    #[test]
    fn a_club_is_paid_for_its_own_years() {
        let stays = [(day(2008, 1, 1), Some('x')), (day(2014, 1, 1), Some('a')), (day(2019, 1, 1), Some('b'))];
        let parts = solidarity(2000, day(2020, 1, 1), &stays);
        assert_eq!(parts, BTreeMap::from([('a', 20_000), ('b', 5_000), ('x', 5_000)]));
    }

    /// Part of a year counts by its days: 1 January to 1 July is 181 of 365, and 182 of 366
    /// in a leap year. A day with no club is nobody's.
    #[test]
    fn part_years_count_by_the_day() {
        let half = |year: i32| solidarity(year - 20, day(year, 7, 1), &[(day(year, 1, 1), Some('a'))])[&'a'];
        assert_eq!((half(2026), half(2028)), (5_000 * 181 / 365, 5_000 * 182 / 366));
        let stays = [(day(2026, 1, 1), Some('a')), (day(2026, 7, 1), None), (day(2026, 10, 1), Some('a'))];
        // 181 days, then the 92 from 1 October.
        assert_eq!(solidarity(2006, day(2027, 1, 1), &stays)[&'a'], 5_000 * (181 + 92) / 365);
        // Two clubs in one day: the first has none of it.
        let stays = [(day(2026, 1, 1), Some('a')), (day(2026, 1, 1), Some('b'))];
        assert_eq!(solidarity(2006, day(2027, 1, 1), &stays), BTreeMap::from([('b', 5_000)]));
    }

    /// However his years were split, the clubs never have more than the 5%, and rounding
    /// loses less than a millionth of the fee for each.
    #[test]
    fn the_parts_never_pass_the_whole() {
        for gap in 1..400 {
            let stays: Vec<_> = (0..40).map(|k| (day(2012, 1, 1) + chrono::Days::new(k * gap), Some(k))).collect();
            let sold = day(2024, 1, 1);
            let parts = solidarity(2000, sold, &stays);
            let sum: u32 = parts.values().sum();
            assert!(sum <= SOLIDARITY && sum + 40 > SOLIDARITY, "{gap}: {sum}");
        }
    }

    /// EUR 150,000 at 0.86 is £129,000: £2,480 a week is £128,960, and £2,481 is £129,012.
    #[test]
    fn low_pay_is_strictly_under_the_line() {
        assert!(low_paid(2_480) && !low_paid(2_481));
        assert_eq!(150_000 * 86 / 100, LOW_PAY);
    }

    #[test]
    fn the_younger_he_signs_the_longer_he_is_protected() {
        let (old, new) = (day(2026, 12, 31), day(2027, 1, 1));
        let years = |signed| [22.9, 23.0, 27.9, 28.0, 31.9, 32.0].map(|age| protected_years(age, signed));
        assert_eq!(years(new), [4, 3, 3, 2, 2, 1]);
        assert_eq!(years(old), [3, 3, 3, 2, 2, 2]);
        let end = day(2032, 6, 30);
        assert_eq!(protected_until(20.0, new, end), day(2030, 12, 31));
        assert_eq!(protected_until(20.0, old, end), day(2029, 12, 30));
        assert_eq!(protected_until(20.0, new, day(2029, 6, 30)), day(2029, 6, 30));
        // On no day of four years do so many whole July-to-June seasons end before the years do.
        for k in 0..4 * 365 {
            let signed = new + chrono::Days::new(k);
            let first = if (signed.month(), signed.day()) <= (7, 1) { signed.year() } else { signed.year() + 1 };
            for years in 1..=4 {
                assert!(day(first + years, 7, 1) >= signed.checked_add_months(Months::new(12 * years as u32)).unwrap());
            }
        }
    }

    /// FIFA's three examples (Explanatory Notes, art. 18): 20,000 to 22,000 and no more;
    /// 60,000 to 66,000 and then 79,200; 90,000 to 117,000 and then 140,400.
    #[test]
    fn a_minors_pay_rises_as_the_notes_say() {
        let years = |weekly, third, fourth| {
            let year_four = minor_wage(weekly, 4, third);
            (year_four, minor_wage(year_four, 5, fourth))
        };
        assert_eq!(years(20_000, false, false), (22_000, 22_000));
        assert_eq!(years(60_000, false, true), (66_000, 79_200));
        assert_eq!(years(90_000, true, true), (117_000, 140_400));
        // A small wage is never rounded under what he is due.
        assert_eq!(minor_wage(400, 4, false), 500);
        assert!((1..500).all(|w| minor_wage(100 * w, 4, false) * 10 >= 1_100 * w));
        assert_eq!(minor_wage(700, 3, true), 700);
    }
}
