use super::*;

fn of(pack: &str) -> &'static Country {
    country(pack).unwrap()
}

fn near(a: f64, b: f64, by: f64) -> bool {
    (a - b).abs() <= by
}

/// The mean of a normal's crowd cut off at the seats, summed slice by slice: no closed form.
fn summed(middle: f64, noise: f64, seats: f64) -> f64 {
    let (slices, reach) = (200_000, 10.0);
    let width = 2.0 * reach / f64::from(slices);
    (0..slices).map(|k| {
        let z = -reach + (f64::from(k) + 0.5) * width;
        let density = (-z * z / 2.0).exp() / (2.0 * std::f64::consts::PI).sqrt();
        (middle + noise * z).exp().min(seats) * density * width
    }).sum()
}

/// With the pull at the seats themselves and a deviation of 0.2, half the matches sell out
/// and the rest average e^0.02·Φ(−0.2)·10,000 = 1.020201 × 0.420740 × 10,000 = 4,292.4.
#[test]
fn the_mean_crowd_is_the_closed_form_of_a_cut_off_normal() {
    let seats = 10_000.0f64;
    assert!(near(mean_crowd(seats.ln(), 0.2, seats), 5_000.0 + 4_292.4, 0.1));
    // With seats for everybody it is the lognormal's own mean, e^(m + s²/2).
    assert!(near(mean_crowd(8.0, 0.3, 1e12), (8.0f64 + 0.045).exp(), 1e-6));
    // And with far too few, the seats.
    assert!(near(mean_crowd(12.0, 0.1, 1_000.0), 1_000.0, 1e-9));
    for (middle, noise) in [(8.0, 0.11), (9.0, 0.39), (9.2, 0.2), (9.21, 0.13), (9.6, 0.31)] {
        let (closed, sum) = (mean_crowd(middle, noise, seats), summed(middle, noise, seats));
        assert!(near(closed / sum, 1.0, 1e-7), "{middle} {noise}: {closed} against {sum}");
    }
}

/// The pull found gives back the gate it was solved from, over any mix of visitors, and one
/// that fills its ground is held where one match in 44 (Φ(−2) = 0.0228) has seats left.
#[test]
fn the_pull_gives_back_the_gate() {
    let effects = [-0.3, -0.1, 0.0, 0.05, 0.4];
    for seats in [900.0f64, 24_000.0, 81_000.0] {
        for share in [0.02, 0.3, 0.6, 0.9, 0.95] {
            for noise in [0.11, 0.2, 0.39] {
                let gate = share * seats;
                let middle = pull(gate, seats, noise, &effects);
                let held = middle >= seats.ln() + HELD * noise - 1e-9;
                let mean = effects.iter().map(|e| mean_crowd(middle + e, noise, seats)).sum::<f64>() / 5.0;
                assert!(held && mean <= gate || near(mean / gate, 1.0, 1e-9), "{seats} {share} {noise}: {mean}");
            }
        }
        let full = pull(seats, seats, 0.1, &[]);
        assert!(near(full, seats.ln() + 0.2, 1e-12) && near(normal_cdf((seats.ln() - full) / 0.1), 0.02275, 1e-5));
    }
}

/// Never more than the seats, never fewer than nobody, and more demand never brings fewer.
#[test]
fn a_crowd_fits_its_ground() {
    let mut last = 0;
    for k in -400..400 {
        let now = crowd(f64::from(k) / 20.0, 7_500.0);
        assert!(now <= 7_500 && now >= last);
        last = now;
    }
    assert_eq!((crowd(-30.0, 7_500.0), last), (0, 7_500));
}

/// Worked by hand. Three wins from three for a Spanish side with no other season: the
/// season reads (6·1.37 + 9)/9 = 1.91333 a game, so the last three beat it by 1.08667, and
/// 0.034 of that is 0.036947. Had it taken a point a game before, the season reads 15/9 and
/// the two parts are 0.034·4/3 = 0.045333 and 0.054·2/3 = 0.036.
#[test]
fn form_is_what_the_last_matches_and_the_season_add() {
    let spain = of("spain");
    let run = Run { matches: 3, points: 9, last: (3, 9), before: None };
    assert!(near(run.effect(spain), 0.0369467, 1e-7));
    assert!(near(Run { before: Some(1.0), ..run }.effect(spain), 0.0813333, 1e-7));
    assert_eq!(Run::default().effect(spain), 0.0);
    assert_eq!(Run { before: Some(2.1), ..Run::default() }.effect(spain), 0.0);
    // Better last results never cost a side anything, whatever came before.
    for country in &COUNTRIES {
        for (matches, points, before) in [(3, 0, None), (10, 12, Some(1.2)), (37, 80, Some(2.4))] {
            let effects: Vec<f64> = (0..=9)
                .map(|won| Run { matches: matches + 3, points: points + won, last: (3, won), before }.effect(country))
                .collect();
            assert!(effects.windows(2).all(|w| w[1] > w[0]), "{} {effects:?}", country.pack);
        }
    }
}

/// Going down undoes going up, and a longer move is the sum of its steps: from England's
/// fourth division to its first, 0.05 + 0.06 + 0.05.
#[test]
fn a_move_and_its_return_cancel() {
    assert!(near(of("england").moved(4, 1), 0.16, 1e-12));
    assert!(near(of("germany").moved(3, 4), -0.51, 1e-12));
    // The National League is below any step measured, and takes the last.
    assert!(near(of("england").moved(5, 4), 0.05, 1e-12));
    for country in &COUNTRIES {
        for (from, to) in [(1, 2), (2, 4), (4, 1), (5, 3), (2, 2)] {
            assert!(near(country.moved(from, to), -country.moved(to, from), 1e-12));
        }
        assert!(country.steps.iter().all(|&step| step > 0.0), "a step up never costs a gate");
    }
}

/// What data/import_grounds.py worked out is marked, and nothing else is.
#[test]
fn every_ground_is_whole() {
    let grounds = grounds();
    assert_eq!(grounds.len(), 92 + 80 + 78 + 122 + 136 + 97);
    for (team, ground) in grounds {
        assert!(ground.capacity >= 400 && ground.gate > 0 && (1..=5).contains(&ground.division), "{team:?}");
        assert!(!ground.name.is_empty() && !ground.town.is_empty(), "{team:?}");
    }
    let guessed = |k: usize| grounds.values().filter(|g| g.guessed[k]).count();
    assert_eq!([guessed(0), guessed(1)], [12, 231], "data/import_grounds.py's own count");
    // By hand from the pages: Old Trafford, and Crewe's mean gate in League Two.
    assert_eq!(grounds[&TeamId(116)].capacity, 74_158);
    assert_eq!((grounds[&TeamId(908)].gate, grounds[&TeamId(908)].division), (5_563, 4));
}
