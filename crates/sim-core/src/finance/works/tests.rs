use super::*;

fn day(year: i32, month: u32, day: u32) -> NaiveDate {
    NaiveDate::from_ymd_opt(year, month, day).unwrap()
}

/// `clubs` clubs, the k-th of which plans to earn £k million a year.
fn world(clubs: u32) -> Facilities {
    let mut out = Facilities::default();
    for club in 1..=clubs {
        out.size(&Schedule {
            club,
            from: day(2026, 7, 1),
            until: day(2027, 6, 30),
            annual: [(4200, Pence::new(i64::from(club) * 100_000_000))].into(),
            payroll_tax: None,
            sponsors: None,
        });
    }
    out
}

fn works(club: ClubId, date: NaiveDate, training: i64, academy: i64) -> Works {
    Works { club, date, training: Pence::new(training), academy: Pence::new(academy), ground: Pence::ZERO, asked: false }
}

/// The three parts of September's money add up to it to the penny, none is below nothing,
/// and each is within a penny of its share.
#[test]
fn the_three_parts_are_the_whole() {
    for money in (0..2_000).chain([99_999_999_999, 123_456_789_012_345]) {
        for academy in [0, 1, 333, 500, 999, 1_000, 60_000] {
            let share = i128::from(academy.min(1_000));
            for (needs, halves) in [(true, 2), (false, 1)] {
                let (ground, training, boys) = split(money, academy, needs);
                assert_eq!(ground + training + boys, money);
                assert!(ground >= 0 && training >= 0 && boys >= 0);
                assert!((ground * 2 - money * (halves - 1)).abs() <= 2);
                assert!((boys * halves * 1_000 - money * share).abs() <= 2_000 + share);
            }
        }
    }
}

/// By hand: ten clubs earn £1m to £10m a year, £5.5m on average, so the richest's buildings
/// are measured against 12% of 10 + 2.75, £1.53m of each kind, and the poorest's against
/// 12% of 1 + 2.75, £0.45m. £1.53m, paid on 1 September 2026, is in use on 1 July 2027 and
/// doubles the first's. Four years of 365.25 days later 0.92^4 = 0.71639296 of it is left.
/// The poorest sees 12.75/3.75 = 3.4 times as much in it.
#[test]
fn what_is_added_opens_in_july_and_wears_out() {
    let mut f = world(10);
    f.add(works(10, day(2026, 9, 1), 153_000_000, 0));
    f.add(works(1, day(2026, 9, 1), 153_000_000, 0));
    assert_eq!(f.stock(10, Site::Training, day(2027, 6, 30)), 1.0);
    assert!((f.stock(10, Site::Training, day(2027, 7, 1)) - 2.0).abs() < 1e-12);
    assert!((f.stock(10, Site::Training, day(2031, 7, 1)) - 1.716_392_96).abs() < 1e-12);
    assert!((f.stock(1, Site::Training, day(2027, 7, 1)) - 4.4).abs() < 1e-12);
    assert_eq!(f.stock(10, Site::Academy, day(2030, 7, 1)), 1.0);
    // A 30th with no such day ten months on opens on the month's last.
    assert_eq!(works(1, day(2026, 4, 30), 1, 1).opens(), day(2027, 2, 28));
}

/// The same ten clubs from model 3. The common part is four times the mean's £5.5m, so the
/// richest is measured against 12% of 10 + 22, £3.84m, and the poorest against 12% of 1 + 22,
/// £2.76m. £3.84m doubles the first's and adds 32/23 to the other's. The mean club's usual is
/// 12% of 5.5 + 22, six tenths of its year.
#[test]
fn a_pitch_costs_the_poor_nearly_as_much_from_model_three() {
    let mut f = world(10).of_model(3);
    for club in [1, 10] {
        f.add(works(club, day(2026, 9, 1), 384_000_000, 0));
    }
    let opens = day(2027, 7, 1);
    assert!((f.stock(10, Site::Training, opens) - 2.0).abs() < 1e-12);
    assert!((f.stock(1, Site::Training, opens) - (1.0 + 32.0 / 23.0)).abs() < 1e-12);
    // Under the models before it stood at 1 + 3.84/0.45.
    let old = f.of_model(2);
    assert!((old.stock(1, Site::Training, opens) - (1.0 + 3.84 / 0.45)).abs() < 1e-12);
}

/// The clubs' standings add up to nothing however they build, so the growth of all of them
/// together keeps its mean; none is two or more from another; if everybody adds the same
/// for his size nobody gains; and more money never makes a club worse.
#[test]
fn everybody_together_gains_nothing() {
    let when = day(2027, 7, 1);
    let mut f = world(92);
    assert!(f.standing(Site::Training, when).values().all(|v| *v == 0.0));
    for club in 1..=92 {
        f.add(works(club, day(2026, 9, 1), 0, (i64::from(club) * 100 + 2_325) * 60_000));
    }
    assert!(f.standing(Site::Academy, when).values().all(|v| v.abs() < 1e-12));
    let mut seed = 1u64;
    for club in 1..=92 {
        // A linear congruential walk: any amounts will do.
        seed = seed.wrapping_mul(6_364_136_223_846_793_005).wrapping_add(1_442_695_040_888_963_407);
        f.add(works(club, day(2026, 9, 1), (seed >> 24) as i64 % 40_000_000_000, 0));
    }
    let before = f.standing(Site::Training, when);
    assert!(before.values().sum::<f64>().abs() < 1e-10);
    let (low, high) = before.values().fold((f64::MAX, f64::MIN), |(l, h), &v| (l.min(v), h.max(v)));
    assert!(high - low < 2.0 && high < 2.0 && low > -2.0);
    let mut more = f.clone();
    more.add(works(40, day(2026, 9, 1), 500_000_000, 0));
    let after = more.standing(Site::Training, when);
    assert!(after[&40] > before[&40]);
}

/// By hand: a new seat costs £6,000 and £8,000 more in step with income up to £200m. So a
/// club of £30m pays £7,200 and one of £488m £14,000, between the real stands' £8,900 at
/// Wrexham, £11,400 at Anfield Road and £22,600 at the Etihad.
#[test]
fn what_a_stand_costs() {
    let million = 100_000_000i128;
    assert_eq!(stand_cost(30 * million, 1), 720_000);
    assert_eq!(stand_cost(488 * million, 7_000), 7_000 * 1_400_000);
    assert_eq!(stand_cost(200 * million, 7_000), stand_cost(488 * million, 7_000));
    assert_eq!(stand_cost(0, 3), 1_800_000);
}

/// What is put by is what was paid less the stands bought with it, whatever the order, and
/// a stand opens on the second 1 July after it was ordered: September 2027's in 2029/30 and
/// May 2027's in 2028/29. Money for the ground adds nothing to what makes players grow.
#[test]
fn a_ground_grows_out_of_what_was_put_by() {
    let mut f = world(3);
    let stand = |date, seats, cost| Stand { club: 2, date, seats, cost: Pence::new(cost), asked: false };
    for year in 2026..2030 {
        f.add(Works { ground: Pence::new(700_000_000), ..works(2, day(year, 9, 1), 0, 0) });
    }
    assert_eq!(f.saved(2), 2_800_000_000);
    f.order(stand(day(2027, 9, 1), 900, 1_100_000_000));
    f.order(stand(day(2027, 5, 1), 50, 100_000_000));
    assert_eq!((f.saved(2), f.saved(1)), (1_600_000_000, 0));
    assert_eq!([2027, 2028, 2029, 2040].map(|season| f.added(2, season)), [0, 50, 950, 950]);
    assert_eq!(f.added(1, 2040), 0);
    assert_eq!((f.stock(2, Site::Training, day(2031, 7, 1)), f.stock(2, Site::Academy, day(2031, 7, 1))), (1.0, 1.0));
}
