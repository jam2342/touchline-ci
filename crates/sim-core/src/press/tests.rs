use super::*;

const TOPICS: [Topic; 13] = [
    Topic::Result, Topic::Form, Topic::Player, Topic::Contract, Topic::Discipline, Topic::Injury, Topic::Signing,
    Topic::Sale, Topic::Fans, Topic::Club, Topic::Season, Topic::Job, Topic::Next,
];

fn on(day: i64) -> SimInstant {
    SimInstant::from_seconds(day * 86_400)
}

fn said(day: i64, topic: Topic, good: bool, tone: Tone) -> Answer {
    Answer { at: on(day), team: TeamId(1), fixture: EventId(1), topic, good, person: Some(PersonId(7)), tone, fit: 130 }
}

/// On every subject, of any two tones on offer each does more than the other for somebody.
/// So none is ever the answer to give whatever you care about.
#[test]
fn no_answer_is_better_all_round() {
    for topic in TOPICS {
        for good in [true, false] {
            let on_offer: Vec<Tone> = tones(topic, good).collect();
            assert!((3..=5).contains(&on_offer.len()), "{topic:?} {good}: {on_offer:?}");
            for &a in &on_offer {
                for &b in on_offer.iter().filter(|&&b| b != a) {
                    let (x, y) = (effect(topic, good, a).unwrap(), effect(topic, good, b).unwrap());
                    assert!(x.iter().zip(&y).any(|(x, y)| x > y), "{topic:?} {good}: {b:?} beats {a:?} everywhere");
                }
            }
        }
    }
}

/// `1.3 - 0.9·gap`: a claim the facts bear out is worth 1.3, one they half bear out 0.85 and
/// one against them 0.4. Two goals of chances the wrong way is all the way against.
#[test]
fn a_claim_is_worth_what_the_facts_say() {
    assert_eq!([1.0, 0.5, 0.0].map(fit), [130, 85, 40]);
    assert_eq!([1.0, 0.0, -1.0, -2.0].map(deserved), [1.0, 0.5, 0.0, 0.0]);
    assert_eq!([0.5, 0.0, -0.25, -0.9].map(form), [1.0, 0.5, 0.25, 0.0]);
    assert_eq!([8.0, 7.0, 6.0, 5.0].map(played), [1.0, 0.5, 0.0, 0.0]);
}

/// Praise for a man, worth 3 hundredths, at a fit of 0.4 and said twice before: 3·0.4·0.49.
/// What hurts is not touched by either.
#[test]
fn only_what_helps_wears_out() {
    let praised = worth(Topic::Player, true, Tone::Praise, 40, 2);
    assert!((praised[0] - 3.0 * 0.4 * 0.49).abs() < 1e-12);
    assert_eq!(worth(Topic::Result, false, Tone::Blame, 40, 5)[1], -2.0);
    let before = [said(0, Topic::Player, true, Tone::Praise), said(30, Topic::Player, true, Tone::Praise), said(31, Topic::Player, true, Tone::Joke)];
    assert_eq!(repeats(&before, Topic::Player, Tone::Praise, on(40)), 2);
    assert_eq!(repeats(&before, Topic::Player, Tone::Praise, on(56)), 1, "eight weeks on, the first is forgotten");
}

/// The most the press can ever do for good. The board moves 0.18 of the way to what the
/// results say each week, so a lift of `b` every week comes to `b/0.18`; the squad's
/// confidence halves in 21 days, so one of `s` comes to `s/(1 - 2^(-1/3))`. Spec 10 §5.6 asks
/// for no more than 2 points of the board's hundred and a twentieth of the squad's range of 2.
#[test]
fn a_life_of_good_answers_is_a_garnish() {
    assert!(BOARD.0 / 0.18 <= 2.0 + 1e-12);
    assert!(SQUAD.0 / 100.0 / (1.0 - 0.5_f64.powf(1.0 / 3.0)) <= 2.0 / 20.0);
    // And no week of answers gets past the caps, whatever they are.
    let all: Vec<Answer> = TOPICS.into_iter().flat_map(|topic| [true, false].map(|good| (topic, good)))
        .flat_map(|(topic, good)| tones(topic, good).map(move |tone| said(0, topic, good, tone))).collect();
    for k in 0..all.len() {
        for run in 1..=(all.len() - k) {
            let w = week(&all, k..k + run);
            assert!((-1.5..=0.36).contains(&w.board) && (-0.03..=0.02).contains(&w.squad), "{w:?}");
            assert!(w.people.values().all(|x| x.abs() <= 0.05) && w.fans.iter().all(|x| x.abs() <= 0.015), "{w:?}");
        }
    }
}

/// One man praised, by hand: 3 hundredths at 1.3, and the supporters' share beside it.
#[test]
fn a_week_adds_up() {
    let all = [said(0, Topic::Player, true, Tone::Praise), said(1, Topic::Next, true, Tone::Confident)];
    let w = week(&all, 0..2);
    assert!((w.people[&PersonId(7)] - 0.039).abs() < 1e-12);
    assert!((w.squad - 0.0104).abs() < 1e-12);
    assert!((w.board + 0.1).abs() < 1e-12);
    assert!((w.fans[1] - 1.3 * (0.3 + 0.4) / 100.0).abs() < 1e-12);
}

/// Whoever always picks what is best for one of them ends up with several tones: over all
/// the subjects no tone is the best for anybody more than seven times in ten.
#[test]
fn no_tone_is_the_answer_to_everything() {
    for target in 0..TARGETS.len() {
        let mut picked: BTreeMap<Tone, usize> = BTreeMap::new();
        for topic in TOPICS {
            for good in [true, false] {
                let best = tones(topic, good).max_by(|&a, &b| {
                    let does = |tone| effect(topic, good, tone).unwrap()[target];
                    does(a).total_cmp(&does(b))
                });
                *picked.entry(best.unwrap()).or_default() += 1;
            }
        }
        let most = *picked.values().max().unwrap();
        assert!(10 * most <= 7 * 2 * TOPICS.len(), "{:?}: {picked:?}", TARGETS[target]);
    }
}
