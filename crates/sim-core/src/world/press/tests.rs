use super::*;
use crate::v2::career::MatchEngine;
use crate::{Systems, Until, WorkerCount};

fn career(seed: u64) -> World {
    let managed = crate::premier_league_clubs().unwrap()[0].id;
    let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, managed, MatchEngine::V2).unwrap();
    let systems = Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) };
    systems.enable(&mut world).unwrap();
    world
}

/// Play until the manager's next match is over.
fn play_one(world: &mut World) {
    let team = world.managed_club().unwrap();
    let played = |world: &World| world.finished().iter().filter(|g| [g.fixture.home, g.fixture.away].contains(&team)).count();
    let before = played(world);
    while played(world) == before {
        if let Some(view) = world.matchday_view().unwrap()
            && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
            && view.at_deadline
            && !view.sheet_submitted
        {
            world.submit_lineup(fixture.id, lineup).unwrap();
        }
        world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
    }
}

/// Every question rests on something: the first is about the last match and says its score,
/// each man named is one of the manager's own, and the next opponent is the real one. No
/// subject comes up twice, and there are at most four.
#[test]
fn a_conference_asks_about_what_happened() {
    let mut world = career(5);
    assert!(world.conference().unwrap().questions.is_empty(), "nobody asks before a match");
    let team = world.managed_club().unwrap();
    for _ in 0..6 {
        play_one(&mut world);
        let view = world.conference().unwrap();
        let game = world.finished().into_iter().rev().find(|g| [g.fixture.home, g.fixture.away].contains(&team)).unwrap();
        assert_eq!((view.fixture, view.left), (Some(game.id), 4));
        assert!((2..=4).contains(&view.questions.len()), "{:?}", view.questions);
        let first = &view.questions[0];
        let Subject::News { fact: Fact::Result { score, .. } } = &first.subject else { panic!("{first:?}") };
        assert_eq!((first.topic, *score), (Topic::Result, game.score));
        let (us, them) = if game.fixture.home == team { (score.home, score.away) } else { (score.away, score.home) };
        assert!(us == them || first.good == (us > them));
        let state = world.matchday().unwrap();
        for (k, q) in view.questions.iter().enumerate() {
            assert!(view.questions[..k].iter().all(|other| other.topic != q.topic));
            assert!(q.person.is_none_or(|p| state.players[&p].team == team), "{q:?}");
            assert!(q.answers.len() >= 3 && q.answers.iter().all(|a| a.claim.is_none_or(|(_, so)| (0.0..=1.0).contains(&so))));
            if let Subject::Next { opponent, home, .. } = &q.subject {
                let next = world.calendar().iter().find_map(|e| match e.kind {
                    EventKind::Fixture(f) if kickoff(e.at) > world.now() && [f.home, f.away].contains(&team) => Some(f),
                    _ => None,
                }).unwrap();
                let other = if *home { next.away } else { next.home };
                assert_eq!((*home, opponent), (next.home == team, &state.clubs[&other].name));
            }
        }
    }
}

/// An answer lands on Monday and no sooner: until then nothing has changed for anybody. On
/// Monday the board moves by exactly what it is worth, the squad's confidence follows, and a
/// manager who says nothing has the career he would have had.
#[test]
fn an_answer_lands_on_monday() {
    let mut quiet = career(5);
    let mut loud = career(5);
    for world in [&mut quiet, &mut loud] {
        play_one(world);
        play_one(world);
    }
    let morale = |world: &World| serde_json::to_string(&world.morale(None).unwrap()).unwrap();
    let team = quiet.managed_club().unwrap();
    let q = loud.conference().unwrap().questions[0].clone();
    // The answer the board minds most.
    let worth = |a: &PressAnswer| press::effect(q.topic, q.good, a.tone).unwrap()[2];
    let tone = q.answers.iter().min_by(|a, b| worth(a).total_cmp(&worth(b))).unwrap().tone;
    let before = loud.board().unwrap().into_iter().find(|b| b.team == team).unwrap();
    let receipt = loud.answer_press(q.topic, q.person, tone).unwrap();
    assert!(receipt.lands > loud.now());
    assert!(loud.answer_press(q.topic, q.person, tone).is_err(), "once");
    let after = loud.board().unwrap().into_iter().find(|b| b.team == team).unwrap();
    assert_eq!(before.confidence, after.confidence, "nobody has read it yet");
    assert_eq!(morale(&loud), morale(&quiet));
    let week = |world: &World| {
        let board = world.board().unwrap().into_iter().find(|b| b.team == team).unwrap();
        board.weeks.into_iter().find(|w| w.at == receipt.lands).unwrap()
    };
    while loud.now() <= receipt.lands {
        play_one(&mut loud);
        play_one(&mut quiet);
    }
    let said = press::week(&loud.matchday().unwrap().press, 0..1);
    assert!(said.board < 0.0);
    assert!((week(&loud).confidence - week(&quiet).confidence - said.board).abs() < 1e-9);
    // Loading replays it from the answer alone.
    let state = loud.matchday().unwrap();
    let json = serde_json::to_string(&state.press).unwrap();
    let back: Vec<Answer> = serde_json::from_str(&json).unwrap();
    assert_eq!(back, state.press);
    assert_ne!(loud.state_hash(), quiet.state_hash());
}
