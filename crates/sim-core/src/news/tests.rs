use super::*;

/// Spec 10 §5.1's worked example: a 4-1 away win by a side given 8%, with the title 0.4 at
/// stake in a league match. z = -2.6 + 0.74 + 0.20 + 0.63 + 0.15 = -0.88, and 100/(1+e^0.88)
/// is 29. log2(12.5)/6 = 0.607, where the spec rounds to 0.62.
#[test]
fn the_specs_example_scores_29() {
    let upset = Factors { surprise: surprise(0.08), stakes: 0.2, fame: 0.7, negativity: 0.3, ..Factors::default() };
    assert!((surprise(0.08) - 12.5_f64.log2() / 6.0).abs() < 1e-12);
    let score = importance(Kind::Result, upset);
    assert!((score - 29.0).abs() < 0.5, "{score}");
    assert_eq!(band(score), Band::Item);
}

/// The three chances add up to 1, are never below nothing for any two sides the expected
/// points can come from, and give those points back: 3w + d is the home side's.
#[test]
fn the_chances_give_the_expected_points_back() {
    for k in -40..=40 {
        let gap = f64::from(k) / 20.0;
        let (home, away) = (crate::morale::expected_points(gap, 0.0, true), crate::morale::expected_points(0.0, gap, false));
        let [win, draw, loss] = chances(home, away);
        assert!((win + draw + loss - 1.0).abs() < 1e-12);
        assert!((3.0 * win + draw - home).abs() < 1e-12 && (3.0 * loss + draw - away).abs() < 1e-12);
        // 1.37 twice, whatever the gap, so a match is drawn 26 times in 100.
        assert!((draw - 0.26).abs() < 1e-12);
    }
}

/// More of anything never makes a smaller story, and the score stays inside 0 and 100.
#[test]
fn every_factor_adds() {
    let kinds = [Kind::Result, Kind::Goals, Kind::Trophy, Kind::Moved, Kind::Manager, Kind::Transfer, Kind::Order,
        Kind::Owner, Kind::Protest, Kind::Award, Kind::Injury, Kind::Card, Kind::Run, Kind::Top, Kind::Contract, Kind::Milestone];
    for kind in kinds {
        let least = importance(kind, Factors::default());
        let one = |f: Factors| importance(kind, f);
        for more in [
            Factors { surprise: 0.1, ..Factors::default() }, Factors { stakes: 0.1, ..Factors::default() },
            Factors { fame: 0.1, ..Factors::default() }, Factors { rivalry: 0.1, ..Factors::default() },
            Factors { negativity: 0.1, ..Factors::default() }, Factors { drama: true, ..Factors::default() },
            Factors { size: 0.1, ..Factors::default() },
        ] {
            assert!(one(more) > least);
        }
        let most = one(Factors { surprise: 1.0, stakes: 1.0, fame: 1.0, rivalry: 1.0, negativity: 1.0, drama: true, size: 1.0 });
        assert!(least > 0.0 && most < 100.0);
    }
}

/// The spec's two transfers: a small one is worth its -2.4 and one past £20m its -0.6.
#[test]
fn a_big_fee_is_a_bigger_story() {
    for (pounds, z) in [(0, -2.4), (5_000_000, -2.4), (12_500_000, -1.5), (20_000_000, -0.6), (90_000_000, -0.6)] {
        let score = importance(Kind::Transfer, Factors { size: size(pounds * 100), ..Factors::default() });
        assert!((score - 100.0 / (1.0 + f64::exp(-z))).abs() < 1e-9, "{pounds}");
    }
}

/// The spec's two contracts, by the same measure: a starter's is worth -2.2 and a star's -1.0.
#[test]
fn a_stars_contract_is_a_bigger_story() {
    for (size, z) in [(0.0, -2.2), (STAR, -1.0)] {
        let score = importance(Kind::Contract, Factors { size, ..Factors::default() });
        assert!((score - 100.0 / (1.0 + f64::exp(-z))).abs() < 1e-9, "{score}");
    }
}

/// A round number is a bigger story the further along it is, and one of goals than one of
/// matches. The log odds of its importance are -1.4 for a hundred matches and -0.8 for
/// fifty goals, and 0.24 more for each number after.
#[test]
fn round_numbers_grow() {
    let odds = |k, goals| {
        let score = importance(Kind::Milestone, Factors { size: rare(k, goals), ..Factors::default() });
        score / (100.0 - score)
    };
    for (k, goals, z) in [(0, false, -1.4), (1, false, -1.16), (5, false, -0.2), (0, true, -0.8), (2, true, -0.32), (5, true, 0.4)] {
        assert!((odds(k, goals) - f64::exp(z)).abs() < 1e-9, "{k} {goals}");
    }
    for k in 0..5 {
        assert!(odds(k + 1, false) > odds(k, false) && odds(k, true) > odds(k, false));
    }
    // A big club's regular reaches a hundred matches: a story, and not the front page.
    let hundredth = importance(Kind::Milestone, Factors { fame: 1.0, size: rare(0, false), ..Factors::default() });
    assert_eq!(band(hundredth), Band::Story);
}
