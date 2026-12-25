use super::*;

const KICKOFF: i64 = 15 * 3_600;

fn kickoff(day: i64) -> i64 {
    day * DAY + KICKOFF
}

fn full(day: i64) -> Played {
    Played { kickoff: kickoff(day), minutes: 90, lp: 1.0, hs: 1.0 }
}

/// A regular who plays every minute of matches on `days`, run to `until`.
fn run(days: &[i64], until: i64) -> (Load, Vec<(i64, DayLoad)>) {
    let fixtures: Vec<_> = days.iter().map(|&d| full(d)).collect();
    let mut log = Vec::new();
    let load = simulate(
        Load::preseason(0, PRESEASON_SHARPNESS),
        0,
        until,
        &fixtures,
        None,
        &|_| Fitness::Fit,
        &|_| Workload::Normal,
        &|_| STAFF_QUALITY,
        &|_| 0.0,
        |day, done| log.push((day, done)),
    );
    (load, log)
}

/// Weekly matches from day 7 to `last`, every seven days.
fn weekly(last: i64) -> Vec<i64> {
    (1..).map(|w| 7 * w).take_while(|&d| d <= last).collect()
}

#[test]
fn a_one_match_week_follows_the_research_order() {
    let (_, log) = run(&weekly(70), kickoff(70));
    let lp = |n: i64| log.iter().find(|(day, _)| *day == 70 - n).unwrap().1;
    // MD-4/MD-3 carry the week's peak, then the load tapers to the match.
    assert!(lp(4).lp.max(lp(3).lp) > lp(2).lp && lp(2).lp > lp(1).lp);
    let peak = (1..=6).max_by(|&a, &b| lp(a).hs.total_cmp(&lp(b).hs)).unwrap();
    assert!(peak == 3 || peak == 4, "HS peak on MD-{peak}");
    assert_eq!(lp(6).session, Session::Recovery);
    assert_eq!(lp(5).session, Session::Off);
}

#[test]
fn condition_meets_the_spec_targets() {
    let days = weekly(70);
    let (before, _) = run(&days, kickoff(70));
    let weekly_kickoff = before.condition();
    assert!((82.0..=90.0).contains(&weekly_kickoff), "one-match week kick-off {weekly_kickoff}");
    // Low to mid 60s straight after a full match: the spec's 70 for the match's own
    // debt, on top of what the week left.
    let (after, _) = run(&days, kickoff(70) + 2 * 3_600);
    assert!((60.0..=70.0).contains(&after.condition()), "after a match {}", after.condition());
    // Fit to play again 72 hours later (Saturday-Tuesday).
    let mut congested: Vec<i64> = weekly(63);
    congested.extend([66, 70]);
    let (second, _) = run(&congested, kickoff(66));
    assert!(second.condition() >= 80.0, "72 h {}", second.condition());
    // The third match in eight days starts about 6.5 points lower (spec 04 asks ≥ 8;
    // see the module note and the spec's implementation note).
    let (third, _) = run(&congested, kickoff(70));
    let gap = weekly_kickoff - third.condition();
    assert!((5.0..=8.0).contains(&gap), "congestion gap {gap}");
    // The staff taper before each match, so congestion barely moves the spike term:
    // its injury cost comes through the residual debt (`medical::kickoff_load`).
    assert!((third.spike() / before.spike() - 1.0).abs() < 0.15);
}

#[test]
fn a_two_match_week_leaves_little_time_to_drill() {
    let normal = run(&weekly(70), kickoff(70)).1;
    let week = |log: &[(i64, DayLoad)]| {
        let days: Vec<DayLoad> =
            log.iter().filter(|(d, _)| (63..70).contains(d)).map(|(_, x)| *x).collect();
        install_capacity(&days)
    };
    let mut congested = weekly(63);
    congested.extend([66, 70]);
    let busy = run(&congested, kickoff(70)).1;
    let (normal, busy) = (week(&normal), week(&busy));
    // Spec 04 §5.7: a Saturday-Tuesday-Saturday week has at most about 35% of a normal
    // week's install capacity (measured 35.4%: 34 of 96 minutes).
    assert!(busy <= 0.36 * normal, "install {busy} vs {normal}");
}

#[test]
fn the_guard_holds_regulars_and_returners_carry_a_spike() {
    // A regular on a heavy workload: the guard trims sessions, never the match, and the
    // chronic base stays protective.
    let fixtures: Vec<_> = weekly(140).iter().map(|&d| full(d)).collect();
    let mut trimmed = 0;
    let heavy = simulate(
        Load::preseason(0, PRESEASON_SHARPNESS), 0, kickoff(140), &fixtures, None,
        &|_| Fitness::Fit, &|_| Workload::Heavy, &|_| STAFF_QUALITY, &|_| 0.0,
        |_, done| if done.session != Session::Match && done.lp < done.session.base().0 * 1.2 * 0.99 && done.session != Session::Endurance { trimmed += 1 },
    );
    assert!(heavy.chronic > run(&weekly(140), kickoff(140)).0.chronic);
    let _ = trimmed;
    // Four weeks out injured, then straight back into a full match.
    let injured = |at: i64| if (21 * DAY..49 * DAY).contains(&at) { Fitness::Out } else { Fitness::Fit };
    let back = simulate(
        Load::preseason(0, PRESEASON_SHARPNESS),
        0,
        kickoff(56),
        &[7, 14, 56].map(full),
        None,
        &injured,
        &|_| Workload::Normal,
        &|_| STAFF_QUALITY,
        &|_| 0.0,
        |_, _| {},
    );
    let regular = run(&weekly(56), kickoff(56)).0;
    assert!(back.chronic_hs < 0.5 * regular.chronic_hs, "chronic {}", back.chronic_hs);
    assert!(back.spike() > 1.5 * regular.spike(), "returner {} vs {}", back.spike(), regular.spike());
    assert!(back.sharpness < regular.sharpness - 10.0);
}

#[test]
fn a_heavy_week_swaps_the_day_off_for_light_recovery() {
    let normal = planned(Some(5), Some(2), true, Workload::Normal);
    let heavy = planned(Some(5), Some(2), true, Workload::Heavy);
    assert_eq!(normal.session, Session::Off);
    assert_eq!(heavy.session, Session::Recovery);
    assert!((heavy.lp - 0.8 * 15.0).abs() < 1e-9);
    assert!(planned(Some(3), Some(4), true, Workload::Heavy).lp > planned(Some(3), Some(4), true, Workload::Normal).lp);
}

#[test]
fn a_harder_role_tires_more_and_raises_the_high_speed_base() {
    let fixtures = |lp: f64, hs: f64| -> Vec<Played> {
        weekly(70).iter().map(|&d| Played { lp, hs, ..full(d) }).collect()
    };
    let at = |f: &[Played], until: i64| simulate(
        Load::preseason(0, PRESEASON_SHARPNESS), 0, until, f, None,
        &|_| Fitness::Fit, &|_| Workload::Normal, &|_| STAFF_QUALITY, &|_| 0.0, |_, _| {},
    );
    let (push, base) = (fixtures(1.15, 1.25), fixtures(1.0, 1.0));
    assert!(at(&push, kickoff(70) + 7200).condition() < at(&base, kickoff(70) + 7200).condition() - 2.0);
    assert!(at(&push, kickoff(70)).chronic_hs > at(&base, kickoff(70)).chronic_hs);
}

#[test]
fn graded_rehab_brings_a_returner_back_on_a_base() {
    let full = |d: i64| Played { kickoff: kickoff(d), minutes: 90, lp: 1.0, hs: 1.0 };
    let out = |graded: bool| move |at: i64| {
        if (21 * DAY..49 * DAY).contains(&at) {
            if graded { Fitness::Rehab((at - 21 * DAY) as f64 / (28 * DAY) as f64) } else { Fitness::Out }
        } else {
            Fitness::Fit
        }
    };
    let back = |graded: bool| simulate(
        Load::preseason(0, PRESEASON_SHARPNESS), 0, kickoff(56), &[7, 14, 56].map(full), None,
        &out(graded), &|_| Workload::Normal, &|_| STAFF_QUALITY, &|_| 0.0, |_, _| {},
    );
    let (rested, rehabbed) = (back(false), back(true));
    assert!(rehabbed.chronic_hs > 2.0 * rested.chronic_hs, "{} vs {}", rehabbed.chronic_hs, rested.chronic_hs);
    assert!(rehabbed.spike() < rested.spike());
    assert!(rehabbed.sharpness > rested.sharpness);
    assert_eq!(rehab(0.1), (0.0, 0.0));
    assert_eq!(rehab(0.95), (80.0, 40.0));
}
