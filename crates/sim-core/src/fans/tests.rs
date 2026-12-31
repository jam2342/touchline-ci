use super::*;
use crate::rng::WorldRng;

const HOLDERS: Segment = Segment::Holders;

fn win(expected: f64) -> Event {
    Event::Match { points: 3.0, expected, derby: false }
}

fn prices(rise: f64) -> Event {
    Event::Prices { season: 1.0 + rise, gate: 1.0 + rise }
}

/// By the closed form: n wins, each worth (3 - 1.4)/2 = 0.8, leave the results' part at
/// 0.8·(1 - (1 - α)^n). Spec 10 §5.7 asks that five such matches take the casual past 0.5
/// and ten the holders: 0.8·(1 - 0.65^5) = 0.707 and 0.8·(1 - 0.78^10) = 0.733.
#[test]
fn a_run_of_wins_is_felt_at_each_kinds_own_pace() {
    let mut state = State::new(0);
    for n in 1..=10 {
        state.see(win(1.4));
        for of in Segment::ALL {
            let want = 0.8 * (1.0 - (1.0 - LEARNS[of as usize]).powi(n));
            assert!((state.felt(of)[0] - want).abs() < 1e-12, "{of:?} after {n}");
        }
        if n == 5 {
            assert!((state.felt(Segment::Casual)[0] - 0.707_176_75).abs() < 1e-9);
        }
    }
    assert!((state.felt(HOLDERS)[0] - 0.733_314).abs() < 1e-6);
}

/// Spec 10 §5.7's target: a title-winning season with prices up 12% still leaves holders at
/// 0.45 or more. By hand: tanh(3.68 · ln 1.12) + 0.8 · 0.07 = 0.394 5 + 0.056. No result,
/// signing, derby or trophy moves a grievance by anything at all.
#[test]
fn winning_does_not_cancel_a_grievance() {
    let mut state = State::new(0);
    state.see(prices(0.12));
    let felt = Segment::ALL.map(|of| state.grievance(of));
    assert!((felt[0] - 0.450_5).abs() < 5e-4, "{felt:?}");
    for (k, event) in [
        win(0.1), Event::Match { points: 3.0, expected: 1.0, derby: true }, Event::Bought(1.0), Event::Sold(0.2),
        Event::Honour(Honour::Title), Event::Match { points: 0.0, expected: 2.9, derby: true },
    ].into_iter().cycle().take(60).enumerate() {
        state.wait(k as i64 * 6);
        state.see(event);
        assert_eq!(Segment::ALL.map(|of| state.grievance(of)), felt);
    }
}

/// A price that stops rising is got used to: n quiet years on, a rise of r leaves
/// tanh(3.68 · 0.75^n · ln(1 + r)) and no shock. A cut never makes a grievance.
#[test]
fn people_get_used_to_a_price() {
    let mut state = State::new(0);
    state.see(prices(0.15));
    assert!((state.grievance(HOLDERS) - (f64::tanh(3.68 * 1.15_f64.ln()) + 0.08)).abs() < 1e-12);
    for n in 1..=12 {
        state.see(prices(0.0));
        let want = f64::tanh(3.68 * 0.75_f64.powi(n) * 1.15_f64.ln());
        assert!((state.grievance(HOLDERS) - want).abs() < 1e-12, "{n}");
    }
    let mut cut = State::new(0);
    cut.see(prices(-0.10));
    assert_eq!(cut.grievance(HOLDERS), 0.0);
    assert!(cut.mood(HOLDERS) > 0.0);
}

/// The half-lives: what is left of a derby after 730 days is half, of a signing after 30,
/// of a trophy after 365. Waiting in steps or at once is the same.
#[test]
fn a_memory_halves_on_time() {
    let mut state = State::new(0);
    state.see(Event::Match { points: 3.0, expected: 3.0, derby: true });
    state.see(Event::Bought(1.0));
    state.see(Event::Honour(Honour::Cup));
    state.see(Event::Owner(Conduct::Broke));
    let (mut at_once, mut in_steps) = (state, state);
    at_once.wait(730);
    (1..=730).for_each(|day| in_steps.wait(day));
    let halves = |state: &State| [state.rivals, state.owner, state.honours, state.signings];
    let want = [DERBY / 2.0, -0.35, 0.5 / 4.0, SIGNED * 0.5_f64.powf(730.0 / 30.0)];
    for (state, tolerance) in [(at_once, 1e-12), (in_steps, 1e-10)] {
        for (got, want) in halves(&state).into_iter().zip(want) {
            assert!((got - want).abs() < tolerance, "{got} {want}");
        }
    }
}

/// Spec 10 §5.7's bound: from a calm start one derby moves nobody's mood by more than 0.35,
/// the points and the rivalry together, however little was expected.
#[test]
fn one_derby_does_not_count_twice() {
    for points in [0.0, 1.0, 3.0] {
        for tenth in 0..=30 {
            let mut state = State::new(0);
            state.see(Event::Match { points, expected: f64::from(tenth) / 10.0, derby: true });
            for of in Segment::ALL {
                assert!(state.mood(of).abs() <= 0.35, "{of:?} {points}");
            }
        }
    }
}

/// However organised, supporters with nothing against the club never ask for a rung, in a
/// news week or not: sigmoid(6 · (0 - 0.30) + 1.5 · 0.35 + 0.5) = 0.315, short of 0.35.
#[test]
fn nobody_marches_for_nothing() {
    for tenth in 0..=10 {
        let organisation = organisation(f64::from(tenth) / 10.0);
        for of in Segment::ALL {
            assert!(propensity(&State::new(0), of, organisation, true) < ASKS[0]);
        }
    }
    let most = propensity(&State::new(0), Segment::Organised, organisation(1.0), true);
    assert!((most - 0.315_4).abs() < 1e-3, "{most}");
}

/// Something new every few days for two hundred years: every part and mood stays within -1
/// and 1 and every grievance within 0 and 1; a protest moves one rung a Monday at most,
/// goes up without news only after its days on the rung, and comes down only after a
/// fortnight on it. A shorter look at the same club sees the same weeks.
#[test]
fn a_protest_climbs_one_rung_at_a_time() {
    let stream = WorldRng::new(7).stream(1, 0, 0, 0);
    let mut n = 0;
    let mut draw = || { n += 1; stream.unit(n) };
    let mut peaks = [0_u32; 5];
    for club in 0..20_u32 {
        let mut events = Vec::new();
        let mut day = 0;
        while day < 3_650 {
            day += (draw() * 14.0) as i64;
            events.push((day, match (draw() * 8.0) as u8 {
                0 => Event::Prices { season: 0.9 + 0.35 * draw(), gate: 0.9 + 0.35 * draw() },
                1 if draw() < 0.1 => Event::Owner(Conduct::Broke),
                1 => Event::Owner(if draw() < 0.5 { Conduct::Failed } else { Conduct::Bought }),
                2 => Event::Bought(draw()),
                3 => Event::Sold(draw()),
                4 if draw() < 0.1 => Event::Honour(Honour::Relegated),
                _ => Event::Match { points: [0.0, 1.0, 3.0][(draw() * 3.0) as usize], expected: 3.0 * draw(), derby: draw() < 0.1 },
            }));
        }
        let mondays: Vec<i64> = (0..=3_650).step_by(7).collect();
        let weekly = |day: i64| stream.unit(1 << 20 | club << 12 | (day / 7) as u32);
        let organisation = organisation(draw());
        let (weeks, now) = follow(organisation, (0, 3_650), &events, &mondays, weekly);
        for state in weeks.iter().map(|w| w.state).chain([now]) {
            for of in Segment::ALL {
                assert!(state.felt(of).iter().all(|c| c.abs() <= 1.0) && state.mood(of).abs() < 1.0);
                assert!((0.0..=1.0).contains(&state.grievance(of)));
            }
        }
        for pair in weeks.windows(2) {
            let (was, is) = (pair[0].protest, pair[1].protest);
            peaks[usize::from(is.level)] += 1;
            assert_eq!(is.level > 0, is.target.is_some());
            let calls = |p: Protest| p.target == Some(Target::Manager);
            if calls(is) || calls(was) {
                assert!(is.level <= 2);
                continue;
            }
            let news = events.iter().any(|&(day, e)| e.is_provocation() && day < pair[1].day && pair[1].day - day <= NEWS);
            match i16::from(is.level) - i16::from(was.level) {
                0 => {}
                1 => assert!(news || pair[1].day - was.since >= DWELL[usize::from(was.level)]),
                -1 => assert!(pair[1].day - was.since >= COOLS),
                jump => panic!("{jump}"),
            }
        }
        let half = 1_825;
        let short: Vec<i64> = mondays.iter().copied().filter(|&m| m <= half).collect();
        let (early, _) = follow(organisation, (0, half), &events, &short, weekly);
        assert_eq!(early, weeks[..short.len()]);
    }
    assert!(peaks.iter().all(|&weeks| weeks > 0), "{peaks:?}");
}

/// A side far below what was asked is the manager's fault, and only while it is what hurts
/// most. By hand for holders: thirty defeats where 2 points were expected leave the results
/// at -1, so the mood at tanh(-0.45) = -0.42: banners, and no more.
#[test]
fn a_bad_season_is_the_managers() {
    let mut state = State::new(0);
    (0..30).for_each(|_| state.see(Event::Match { points: 0.0, expected: 2.0, derby: false }));
    assert!((state.mood(HOLDERS) - f64::tanh(-0.45)).abs() < 1e-3);
    let protest = look(Protest::default(), &state, 0.55, false, 7, 0.0);
    assert_eq!((protest.level, protest.target), (1, Some(Target::Manager)));
    state.see(Event::Owner(Conduct::Broke));
    state.see(Event::Owner(Conduct::Broke));
    let protest = look(protest, &state, 0.55, true, 14, 0.0);
    assert_eq!((protest.level, protest.target), (1, Some(Target::Owner)));
}
