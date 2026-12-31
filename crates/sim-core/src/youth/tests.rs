use chrono::Weekday;

use super::*;

fn day(at: SimInstant) -> NaiveDate {
    at.to_london().date()
}

/// The mean of the best of `n` standard normals, by adding up x·d(Φ^n).
fn best_of(n: i32) -> f64 {
    let cdf = |x: f64| crate::medical::normal_cdf(x).powi(n);
    (-8000..8000).map(|k| f64::from(k) / 1000.0).map(|x| (x + 0.0005) * (cdf(x + 0.001) - cdf(x))).sum()
}

/// A wider reach is worth the better of more candidates and no more: what a look tells
/// (the regression of a boy on how he looked) times how much further out the best of six,
/// five or three is than the best of four.
#[test]
fn reach_is_worth_the_candidates_behind_it() {
    // Known values, to check the sum: 3/(2√π) for three, and 1.0294 for four.
    assert!((best_of(3) - 1.5 / std::f64::consts::PI.sqrt()).abs() < 1e-5);
    assert!((best_of(4) - 1.0294).abs() < 1e-4);
    // A birthday u^k has variance 1/(2k+1) − 1/(k+1)².
    let birthday = 1.0 / (2.0 * SKEW + 1.0) - 1.0 / (SKEW + 1.0).powi(2);
    let boys = POOL_SD.powi(2) + OLDER.powi(2) * birthday + (EARLIER * GROWTH_SD).powi(2);
    let tells = boys / (boys + LOOK_SD.powi(2)).sqrt();
    for (category, candidates) in [(1, 6), (2, 5), (3, 4), (4, 3)] {
        let worth = tells * (best_of(candidates) - best_of(CANDIDATES as i32));
        assert!((Category(category).reach() - worth).abs() < 0.006, "{category}: {worth}");
    }
}

/// Birthdays bunch as they do in real academies: 45-50% in the first quarter of the school
/// year and 7-14% in the last, and everybody is 15 on 31 August of his under-16 season.
#[test]
fn a_year_is_born_early_in_the_school_year() {
    let rng = WorldRng::new(9);
    let mut quarters = [0u32; 4];
    let boys = 12_000;
    for k in 0..boys {
        let person = boy_id(2026 + (k % 10) as u16, TeamId(100 + k / 120), (k / 10 % 12) as u8);
        let born = build(&rng, person).born;
        let august = NaiveDate::from_ymd_opt(i32::from(came_in(person)), 8, 31).unwrap();
        assert_eq!(august.years_since(born), Some(15), "{born}");
        quarters[(born.month0() as usize + 4) % 12 / 3] += 1;
    }
    let share = quarters.map(|n| f64::from(n) / boys as f64);
    // Four standard errors of a share over twelve thousand are under 0.02.
    assert!((0.45..0.50).contains(&share[0]) && (0.07..0.14).contains(&share[3]), "{share:?}");
    assert!(share.is_sorted_by(|a, b| a > b));
}

/// The reviews keep the league's dates (`planning/m7-youth-plan.md`): a scholarship by 31
/// December, a Category 4 club's from 1 January, and a professional offer by the third
/// Saturday in May. No year is over the registration limits.
#[test]
fn the_reviews_keep_the_leagues_dates() {
    for season in 2020..2080u16 {
        for category in 1..=4 {
            let winter = day(Category(category).winter(season));
            assert_eq!(winter.weekday(), Weekday::Mon);
            let new_year = NaiveDate::from_ymd_opt(i32::from(season) + 1, 1, 1).unwrap();
            assert!(if category < 4 { winter < new_year && winter.month() == 12 } else { winter >= new_year && winter.day() <= 8 });
        }
        let summer = day(summer(season));
        let third = (1..=31).filter_map(|d| NaiveDate::from_ymd_opt(i32::from(season) + 1, 5, d))
            .filter(|d| d.weekday() == Weekday::Sat).nth(2).unwrap();
        assert_eq!(third - summer, chrono::Duration::days(5));
        assert_eq!(day(first_of_july(season)), NaiveDate::from_ymd_opt(i32::from(season), 7, 1).unwrap());
    }
    for category in (1..=4).map(Category) {
        assert!(category.intake() <= 20 && 2 * category.places() <= 30 && category.places() < usize::from(category.intake()));
    }
}

/// A boy seen as better, or as good a year younger, has the better chance; the bands hold
/// their middle; and nothing about the year to come is said before January.
#[test]
fn chances_follow_what_is_seen_and_how_old_he_is() {
    let view = |mean: f64| View { mean, sd: 1.0 };
    for (model, age) in [2, 3].into_iter().flat_map(|m| [15.0, 15.5, 16.2, 17.0, 18.3, 19.0].map(|a| (m, a))) {
        assert!(chance(model, view(3.0), age, 4.0, 12.0) < chance(model, view(4.0), age, 4.0, 12.0));
        assert!(chance(model, view(3.0), age + 0.5, 4.0, 12.0) <= chance(model, view(3.0), age, 4.0, 12.0));
        let band = peak(model, view(6.0), age, 4.0);
        assert!(band.low < band.middle && band.middle < band.high);
    }
    assert!(TO_COME.iter().chain(&TO_COME_3).all(|row| row.is_sorted()));
    let half = 181 * 86_400;
    assert!((word_error(half).unwrap() - 2.4).abs() < 1e-12 && word_error(0) == Some(1.6));
    assert_eq!((word_error(half + 1), word_error(-1)), (None, None));
    // The coaches learn as he grows up, and never more than they know of a professional.
    assert!((coaches_error(15.0) - 1.5).abs() < 1e-12 && coaches_error(18.0) == 0.6 && coaches_error(19.0) == 0.6);
}

/// July's audit on worlds made up at random: each category keeps its number of academies;
/// nobody rises who did not stand above somebody a category up at both looks, or falls who
/// was not below somebody a category down; nobody moves by more than one; and at most one
/// pair changes places across each of the three lines.
#[test]
fn the_audit_keeps_the_number_of_academies() {
    let rng = crate::rng::WorldRng::new(9);
    let draw = |k: u64, n: usize| crate::hidden::normal(rng.stream(0x07fe, k, 0, 0), n as u32);
    let mut moved = 0;
    for world in 0..200u64 {
        let before: Vec<Category> = (0..92).map(Category::of).collect();
        // The later in the order the smaller the club, and a year changes a little.
        let last: Vec<f64> = (0..92).map(|n| -0.05 * n as f64 + 0.3 * draw(2 * world, n)).collect();
        let score: Vec<f64> = last.iter().enumerate().map(|(n, x)| x + 0.2 * draw(2 * world + 1, n)).collect();
        let mut now = before.clone();
        audit(&mut now, &score, &last);
        for category in 1..=4 {
            let of = |list: &[Category]| list.iter().filter(|c| c.0 == category).count();
            assert_eq!(of(&now), of(&before));
        }
        for k in 0..92 {
            let above = |a: usize, b: usize| score[a] > score[b] + MARGIN && last[a] > last[b] + MARGIN;
            if now[k].0 < before[k].0 {
                moved += 1;
                assert!((0..92).any(|other| before[other].0 < before[k].0 && above(k, other)));
            } else if now[k].0 > before[k].0 {
                assert!((0..92).any(|other| before[other].0 > before[k].0 && above(other, k)));
            }
        }
        assert!((0..92).all(|k| now[k].0.abs_diff(before[k].0) <= 1));
        for line in 1..=3 {
            let across = (0..92).filter(|&k| now[k].0.min(before[k].0) == line && now[k] != before[k]).count();
            assert!(across == 0 || across == 2, "{across}");
        }
    }
    assert!(moved > 100, "{moved}");
}

/// Three academies by hand, two of Category 1 and one of Category 2. The third has stood
/// 0.2 above the second at both looks and takes its place; had it done so only this
/// July, or by less than the margin, everything would have stayed.
#[test]
fn an_academy_must_be_ahead_twice() {
    let order = [Category(1), Category(1), Category(2)];
    let look = |score: [f64; 3], before: [f64; 3]| {
        let mut now = order.to_vec();
        audit(&mut now, &score, &before);
        now.iter().map(|c| c.0).collect::<Vec<_>>()
    };
    assert_eq!(look([2.0, 1.0, 1.2], [2.0, 1.0, 1.2]), [1, 2, 1]);
    assert_eq!(look([2.0, 1.0, 1.2], [2.0, 1.0, 1.0]), [1, 1, 2]);
    assert_eq!(look([2.0, 1.0, 1.05], [2.0, 1.0, 1.05]), [1, 1, 2]);
}
