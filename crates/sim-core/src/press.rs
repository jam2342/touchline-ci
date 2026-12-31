//! What the manager's answers to the press do (spec 10 §5.5 and §5.6, planning/m9-press-plan.md).
//! Pure arithmetic; `world::press` finds the questions and `sim_store`'s words write them.
//!
//! An answer is a tone and never free text. It touches the player it is about, the squad,
//! the board and the three kinds of supporter, and on every subject each tone on offer is
//! better than any other for somebody, so there is no right answer to learn. What helps
//! counts for less when the facts are against what he says, and for less each time he says
//! it again. What hurts always counts in full.
//!
//! It is a garnish. The caps on a week keep the board within two points and the squad within
//! a tenth of what they would have been, however well he talks.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::{EventId, PersonId, SimInstant, TeamId};

/// What a question is about.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Topic {
    Result,
    /// A run, or the top of the table.
    Form,
    /// His goals, his milestone or his award.
    Player,
    /// One signed, or one running out.
    Contract,
    Discipline,
    Injury,
    Signing,
    Sale,
    /// The supporters' protest.
    Fans,
    /// The owner, the administrator or a league's order.
    Club,
    /// A trophy, a promotion or a relegation.
    Season,
    /// The manager's own job.
    Job,
    /// The next match.
    Next,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Tone {
    Praise,
    /// Stand up for them.
    Defend,
    /// Take it on himself.
    Own,
    Calm,
    Confident,
    /// Ask for more.
    Demand,
    Blame,
    Joke,
    Decline,
}

impl Tone {
    pub const ALL: [Tone; 9] = [
        Tone::Praise, Tone::Defend, Tone::Own, Tone::Calm, Tone::Confident, Tone::Demand, Tone::Blame, Tone::Joke, Tone::Decline,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Tone::Praise => "praise",
            Tone::Defend => "defend",
            Tone::Own => "own",
            Tone::Calm => "calm",
            Tone::Confident => "confident",
            Tone::Demand => "demand",
            Tone::Blame => "blame",
            Tone::Joke => "joke",
            Tone::Decline => "decline",
        }
    }
}

/// Who an answer touches, in the order of `Effect`.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Target {
    Player,
    Squad,
    Board,
    Holders,
    Casual,
    Organised,
}

pub const TARGETS: [Target; 6] =
    [Target::Player, Target::Squad, Target::Board, Target::Holders, Target::Casual, Target::Organised];

/// What an answer is worth to each of `TARGETS`: hundredths of confidence for the player and
/// the squad, points of the board's confidence, and hundredths of a mood.
pub type Effect = [f64; 6];

/// What a tone does on a topic, good news or bad, or `None` where it isn't on offer. The
/// sizes are *priors* on spec 10 §5.6's scale.
pub fn effect(topic: Topic, good: bool, tone: Tone) -> Option<Effect> {
    use Tone::*;
    Some(match (topic, good, tone) {
        (Topic::Result, true, Praise) => [0.0, 1.0, 0.0, 0.2, 0.2, 0.0],
        (Topic::Result, true, Calm) => [0.0, 0.0, 0.3, 0.2, -0.2, -0.1],
        (Topic::Result, true, Confident) => [0.0, 0.5, -0.2, 0.3, 0.6, 0.4],
        (Topic::Result, true, Demand) => [0.0, -0.6, 0.2, 0.4, 0.0, 0.3],
        (Topic::Result, false, Own) => [0.0, 1.0, -0.4, 0.3, 0.1, 0.3],
        (Topic::Result, false, Defend) => [0.0, 0.7, 0.0, -0.3, 0.0, -0.2],
        (Topic::Result, false, Calm) => [0.0, 0.1, 0.1, -0.2, -0.1, -0.3],
        (Topic::Result, false, Blame) => [0.0, -2.0, 0.2, -0.2, 0.3, -0.4],
        (Topic::Form, true, Praise) => [0.0, 0.8, 0.0, 0.1, 0.1, 0.0],
        (Topic::Form, true, Calm) => [0.0, 0.1, 0.3, 0.1, -0.2, -0.1],
        (Topic::Form, true, Confident) => [0.0, 0.4, -0.2, 0.4, 0.6, 0.4],
        (Topic::Form, true, Joke) => [0.0, 0.3, -0.3, 0.3, 0.4, 0.5],
        (Topic::Form, false, Own) => [0.0, 0.8, -0.5, 0.3, 0.1, 0.2],
        (Topic::Form, false, Defend) => [0.0, 0.9, -0.1, -0.3, -0.1, -0.2],
        (Topic::Form, false, Calm) => [0.0, 0.2, 0.2, -0.3, -0.2, -0.3],
        (Topic::Form, false, Demand) => [0.0, -0.8, 0.3, 0.2, 0.1, 0.2],
        (Topic::Player, _, Praise) => [3.0, 0.0, 0.0, 0.2, 0.3, 0.0],
        (Topic::Player, _, Calm) => [0.0, 0.8, 0.1, 0.0, 0.0, 0.0],
        (Topic::Player, _, Demand) => [-1.0, 0.1, 0.2, 0.1, 0.0, 0.2],
        (Topic::Player, _, Joke) => [1.0, 0.3, -0.1, 0.2, 0.4, 0.2],
        (Topic::Contract, true, Praise) => [2.0, 0.0, 0.0, 0.2, 0.3, 0.1],
        (Topic::Contract, true, Calm) => [0.5, 0.3, 0.2, 0.1, 0.0, 0.0],
        (Topic::Contract, true, Confident) => [0.5, 0.3, -0.1, 0.3, 0.5, 0.3],
        (Topic::Contract, false, Praise) => [2.0, 0.0, -0.3, 0.2, 0.2, 0.1],
        (Topic::Contract, false, Calm) => [-0.5, 0.0, 0.2, -0.1, -0.1, -0.1],
        (Topic::Contract, false, Confident) => [0.5, 0.1, -0.1, 0.3, 0.4, 0.2],
        (Topic::Contract, false, Blame) => [-2.5, 0.2, 0.1, 0.2, -0.2, 0.4],
        (Topic::Contract, false, Decline) => [0.0, 0.0, 0.0, -0.1, -0.1, 0.0],
        (Topic::Discipline, _, Defend) => [2.0, 0.3, -0.4, 0.0, 0.0, 0.5],
        (Topic::Discipline, _, Calm) => [0.0, 0.0, 0.1, 0.0, 0.0, -0.1],
        (Topic::Discipline, _, Blame) => [-2.5, 0.2, 0.3, 0.2, 0.1, -0.3],
        (Topic::Injury, _, Praise) => [2.0, -0.2, 0.0, 0.1, 0.1, 0.0],
        (Topic::Injury, _, Calm) => [0.5, 0.0, 0.1, 0.0, 0.0, 0.0],
        (Topic::Injury, _, Confident) => [-0.3, 0.8, 0.0, 0.1, 0.0, 0.1],
        (Topic::Signing, _, Praise) => [2.0, -0.3, 0.0, 0.2, 0.4, 0.1],
        (Topic::Signing, _, Calm) => [0.5, 0.2, 0.1, 0.1, -0.1, 0.0],
        (Topic::Signing, _, Demand) => [-0.8, 0.6, 0.0, 0.2, 0.0, 0.2],
        (Topic::Sale, _, Own) => [0.0, 0.0, 0.3, -0.3, -0.3, -0.4],
        (Topic::Sale, _, Defend) => [0.0, -0.2, 0.5, -0.4, -0.4, -0.5],
        (Topic::Sale, _, Demand) => [0.0, 0.3, -0.8, 0.3, 0.3, 0.4],
        (Topic::Sale, _, Decline) => [0.0, 0.0, 0.0, -0.2, -0.2, -0.2],
        (Topic::Fans, _, Praise) => [0.0, 0.0, -0.7, 0.6, 0.2, 0.9],
        (Topic::Fans, _, Defend) => [0.0, 0.0, 0.5, -0.6, -0.2, -0.9],
        (Topic::Fans, _, Calm) => [0.0, 0.2, 0.1, -0.1, 0.0, -0.2],
        (Topic::Fans, _, Decline) => [0.0, 0.0, 0.0, -0.2, -0.1, -0.1],
        (Topic::Club, true, Praise) => [0.0, 0.0, 0.4, 0.2, 0.3, -0.1],
        (Topic::Club, true, Calm) => [0.0, 0.3, 0.0, 0.1, 0.0, 0.1],
        (Topic::Club, true, Demand) => [0.0, 0.2, -0.4, 0.3, 0.4, 0.3],
        (Topic::Club, false, Defend) => [0.0, 0.0, 0.4, -0.4, -0.2, -0.6],
        (Topic::Club, false, Calm) => [0.0, 0.4, 0.2, 0.0, 0.0, -0.2],
        (Topic::Club, false, Demand) => [0.0, 0.2, -0.9, 0.4, 0.2, 0.5],
        (Topic::Club, false, Decline) => [0.0, 0.0, 0.0, -0.1, -0.1, -0.1],
        (Topic::Season, true, Praise) => [0.0, 1.2, 0.0, 0.2, 0.2, 0.1],
        (Topic::Season, true, Calm) => [0.0, 0.1, 0.4, 0.2, -0.1, 0.0],
        (Topic::Season, true, Confident) => [0.0, 0.6, -0.2, 0.4, 0.7, 0.4],
        (Topic::Season, true, Joke) => [0.0, 0.7, -0.3, 0.3, 0.5, 0.6],
        (Topic::Season, false, Own) => [0.0, 0.8, -0.6, 0.4, 0.2, 0.3],
        (Topic::Season, false, Calm) => [0.0, 0.2, 0.2, -0.3, -0.2, -0.4],
        (Topic::Season, false, Demand) => [0.0, 0.9, -0.9, 0.3, 0.3, 0.4],
        (Topic::Season, false, Blame) => [0.0, -2.5, 0.3, -0.1, 0.2, -0.3],
        (Topic::Job, true, Praise) => [0.0, 0.0, 0.4, -0.1, 0.0, -0.2],
        (Topic::Job, true, Calm) => [0.0, 0.3, 0.1, 0.1, 0.0, 0.0],
        (Topic::Job, true, Confident) => [0.0, 0.5, -0.2, 0.3, 0.5, 0.3],
        (Topic::Job, false, Own) => [0.0, 0.6, -0.4, 0.3, 0.1, 0.2],
        (Topic::Job, false, Confident) => [0.0, 0.5, 0.2, -0.2, 0.1, -0.1],
        (Topic::Job, false, Demand) => [0.0, 0.3, -1.0, 0.4, 0.2, 0.6],
        (Topic::Job, false, Joke) => [0.0, 0.7, -0.5, 0.1, 0.3, 0.2],
        (Topic::Job, false, Decline) => [0.0, 0.0, 0.0, -0.1, 0.0, 0.0],
        (Topic::Next, _, Praise) => [0.0, -0.3, 0.2, 0.1, 0.0, 0.0],
        (Topic::Next, _, Calm) => [0.0, 0.2, 0.1, 0.0, -0.1, 0.0],
        (Topic::Next, _, Confident) => [0.0, 0.8, -0.1, 0.2, 0.4, 0.2],
        (Topic::Next, _, Joke) => [0.0, 0.4, -0.3, 0.3, 0.4, 0.6],
        _ => return None,
    })
}

/// The tones on offer for a question.
pub fn tones(topic: Topic, good: bool) -> impl Iterator<Item = Tone> {
    Tone::ALL.into_iter().filter(move |&tone| effect(topic, good, tone).is_some())
}

/// What an answer says is so, and anybody can check.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Claim {
    /// That the side deserved what it got, or more.
    Deserved,
    /// That it did not.
    Undeserved,
    /// That the side is playing well.
    Form,
    /// That he played well, or could play better.
    Played,
    Lacking,
}

pub fn claim(topic: Topic, good: bool, tone: Tone) -> Option<Claim> {
    Some(match (topic, tone) {
        (Topic::Result, Tone::Praise) if good => Claim::Deserved,
        (Topic::Result, Tone::Defend) => Claim::Deserved,
        (Topic::Result, Tone::Blame) => Claim::Undeserved,
        (Topic::Result, Tone::Demand) => Claim::Undeserved,
        (Topic::Result | Topic::Form | Topic::Season | Topic::Job | Topic::Next, Tone::Confident) => Claim::Form,
        (Topic::Form, Tone::Defend) => Claim::Form,
        (Topic::Player, Tone::Praise) => Claim::Played,
        (Topic::Player, Tone::Demand) => Claim::Lacking,
        _ => return None,
    })
}

/// How far the facts bear a claim out, from 0 to 1: a goal's worth of chances either way,
/// the board's reading of the results (-1 to 1) or a grade in the match.
pub fn deserved(chances: f64) -> f64 {
    (0.5 + chances / 2.0).clamp(0.0, 1.0)
}

pub fn form(results: f64) -> f64 {
    (0.5 + results).clamp(0.0, 1.0)
}

pub fn played(grade: f64) -> f64 {
    ((grade - 6.0) / 2.0).clamp(0.0, 1.0)
}

/// What a claim is worth in hundredths, by how far it is so: spec 10 §5.6's `1.3 - 0.9·gap`.
/// A whole number, because it is saved.
pub fn fit(so: f64) -> u8 {
    (130.0 - 90.0 * (1.0 - so)).round() as u8
}

/// With nothing in it to check.
pub const PLAIN: u8 = 100;

/// An answer he gave. Everything it depends on is in it, so a replay never asks how the
/// question came about.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Answer {
    pub at: SimInstant,
    /// The club he had, because who had which follows from what the boards made of it.
    pub team: TeamId,
    /// The match it was after.
    pub fixture: EventId,
    pub topic: Topic,
    pub good: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub person: Option<PersonId>,
    pub tone: Tone,
    pub fit: u8,
}

/// How long an answer is remembered, and what saying it again is worth each time (spec 10
/// §5.5 has 0.85 for a question asked again; an answer given again wears faster, a *prior*).
const MEMORY: i64 = 56 * 86_400;
const AGAIN: f64 = 0.7;

/// How many times he had said the same to the same question lately.
pub fn repeats(before: &[Answer], topic: Topic, tone: Tone, at: SimInstant) -> u32 {
    before.iter().filter(|a| a.topic == topic && a.tone == tone && at.seconds() - a.at.seconds() < MEMORY).count() as u32
}

/// What an answer does after the facts and the repeats have had their say.
pub fn worth(topic: Topic, good: bool, tone: Tone, fit: u8, repeats: u32) -> Effect {
    let share = f64::from(fit) / 100.0 * AGAIN.powi(repeats as i32);
    effect(topic, good, tone).unwrap_or_default().map(|x| if x > 0.0 { x * share } else { x })
}

/// The most a week can do: up and down, for a player, the squad, the board and each kind of
/// supporter. With a step of 0.18 a week towards what the results say, 0.36 a week lifts the
/// board by no more than 2 points for good; at a half-life of 21 days, 2 hundredths a week
/// lift the squad's confidence by less than a tenth (spec 10 §5.6 asks for both). Down are
/// its caps on one session.
const PLAYER: (f64, f64) = (5.0, 5.0);
const SQUAD: (f64, f64) = (2.0, 3.0);
const BOARD: (f64, f64) = (0.36, 1.5);
const FANS: (f64, f64) = (1.5, 1.5);

/// What a week's answers came to, in confidence, points and moods.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Week {
    pub people: BTreeMap<PersonId, f64>,
    pub squad: f64,
    pub board: f64,
    pub fans: [f64; 3],
}

/// The answers in `all` from `of` onwards were heard in one week; those before them are what
/// he had said by then.
pub fn week(all: &[Answer], of: std::ops::Range<usize>) -> Week {
    let mut out = Week::default();
    for k in of {
        let a = all[k];
        let does = worth(a.topic, a.good, a.tone, a.fit, repeats(&all[..k], a.topic, a.tone, a.at));
        if let Some(person) = a.person {
            *out.people.entry(person).or_default() += does[0];
        }
        out.squad += does[1];
        out.board += does[2];
        for (fans, does) in out.fans.iter_mut().zip(&does[3..]) {
            *fans += does;
        }
    }
    let kept = |x: f64, (up, down): (f64, f64)| x.clamp(-down, up);
    out.people.values_mut().for_each(|x| *x = kept(*x, PLAYER) / 100.0);
    out.squad = kept(out.squad, SQUAD) / 100.0;
    out.board = kept(out.board, BOARD);
    out.fans = out.fans.map(|x| kept(x, FANS) / 100.0);
    out
}

/// How a part of an effect is shown: one arrow, or two from half of what a week can do.
pub fn arrows(does: &Effect) -> Vec<(Target, i8)> {
    let full = [PLAYER.0, SQUAD.0, 1.0, FANS.0, FANS.0, FANS.0];
    TARGETS.into_iter().zip(does.iter().zip(full)).filter(|(_, (x, _))| x.abs() >= 0.05).map(|(target, (&x, full))| {
        (target, x.signum() as i8 * if x.abs() >= full / 2.0 { 2 } else { 1 })
    }).collect()
}

/// How much a question deserves to be asked: what it is worth, less if he has answered on it
/// lately (spec 10 §5.5's `1 - exp(-days/τ)` at a middling ten days, and never nothing).
pub fn wanted(weight: f64, days: Option<f64>) -> f64 {
    weight * days.map_or(1.0, |days| (1.0 - libm::exp(-days / 10.0)).max(0.1))
}

#[cfg(test)]
mod tests;
