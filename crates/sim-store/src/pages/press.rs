//! The press conference in words (`World::conference`): what he is asked, and what each answer
//! says. A question uses only the names and figures of its subject, and claims nothing else.

use serde::Serialize;
use sim_core::fans::Target as Aim;
use sim_core::press::{Claim, Target, Tone, Topic};
use sim_core::{Fact, PressAnswer, PressQuestion, PressSubject, PressView, Streak, World, WorldError};

use super::words::{number, short, the};

/// A conference written up.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Conference {
    #[serde(flatten)]
    pub view: PressView,
    /// Beside `view.questions`, in the same order.
    pub words: Vec<QuestionWords>,
}

#[derive(Debug, Serialize)]
pub struct QuestionWords {
    pub asked: String,
    /// Beside its answers: what he would say, and what stands behind it or against it.
    pub said: Vec<(String, Option<String>)>,
}

pub fn conference(world: &World) -> Result<Conference, WorldError> {
    let view = world.conference()?;
    let words = view.questions.iter().map(|q| QuestionWords {
        asked: question(&view.club, q),
        said: q.answers.iter().map(|a| (reply(q, a.tone), note(a))).collect(),
    }).collect();
    Ok(Conference { view, words })
}

/// Pick one of the ways to put it.
fn one_of<const N: usize>(q: &PressQuestion, ways: [String; N]) -> String {
    let k = (q.variant % N as u64) as usize;
    ways.into_iter().nth(k).expect("a way for each")
}

/// What he is asked.
pub fn question(club: &str, q: &PressQuestion) -> String {
    match &q.subject {
        PressSubject::News { fact } => about(club, q, fact),
        PressSubject::Ending { player, until } => one_of(q, [
            format!("{player}'s contract is up in June {until}. Will he sign another?"),
            format!("{player} can leave for nothing in June {until}. Does that worry you?"),
            format!("{player}'s deal ends in June {until}. Where are you with him?"),
        ]),
        PressSubject::Job { .. } if q.good => one_of(q, [
            "The board seem very happy with you. Is this as good as it gets?".into(),
            "You couldn't be better thought of upstairs. What do you want next?".into(),
        ]),
        PressSubject::Job { lost, .. } => {
            let run = if *lost > 1 { format!("That's {} league defeats in a row. ", number(*lost)) } else { String::new() };
            run + &one_of(q, [
                "Do you still have the board behind you?".into(),
                "Are you worried about your job?".into(),
                "There's talk about your future. What do you say to it?".into(),
            ])
        }
        PressSubject::Next { opponent, home, derby, last } => {
            let last = last.as_ref().map_or_else(String::new, |(against, us, them)| match us.cmp(them) {
                std::cmp::Ordering::Greater => format!("They beat {against} {us}–{them} last time out. "),
                std::cmp::Ordering::Equal => format!("They drew {us}–{them} with {against} last time out. "),
                std::cmp::Ordering::Less => format!("They lost {them}–{us} to {against} last time out. "),
            });
            let who = match (derby, home) {
                (true, _) => format!("It's the derby next, against {opponent}. "),
                (false, true) => format!("{opponent} are here next. "),
                (false, false) => format!("You go to {opponent} next. "),
            };
            who + &last + &one_of(q, ["What do you make of them?".into(), "How do you see it going?".into(), "What are you expecting?".into()])
        }
    }
}

fn about(club: &str, q: &PressQuestion, fact: &Fact) -> String {
    match fact {
        Fact::Result { home, away, score, penalties, late, derby, .. } => {
            let at_home = home == club;
            let other = if at_home { away } else { home };
            let (us, them) = if at_home { (score.home, score.away) } else { (score.away, score.home) };
            let (high, low) = (us.max(them), us.min(them));
            let what = match (penalties, us.cmp(&them)) {
                (Some(winner), _) if winner == club => format!("You beat {other} on penalties"),
                (Some(_), _) => format!("You lost to {other} on penalties"),
                (None, std::cmp::Ordering::Greater) => format!("{high}–{low} against {other}"),
                (None, std::cmp::Ordering::Equal) => format!("{high}–{low} with {other}"),
                (None, std::cmp::Ordering::Less) => format!("Beaten {high}–{low} by {other}"),
            };
            let end = match (derby, late) {
                (true, true) => " in the derby, and settled in the last five minutes",
                (true, false) => " in the derby",
                (false, true) => ", settled in the last five minutes",
                (false, false) => "",
            };
            let ask = if q.good {
                one_of(q, ["How do you feel about that?".into(), "What pleased you most?".into(), "Did you see that coming?".into(), "Where was it won?".into()])
            } else {
                one_of(q, ["What went wrong?".into(), "How do you explain it?".into(), "Did you deserve more?".into(), "What did you say to them afterwards?".into()])
            };
            // Nobody asks where a draw was won.
            let ask = if us == them && penalties.is_none() { ask.replace("Where was it won?", "Would you have taken that beforehand?") } else { ask };
            format!("{what}{end}. {ask}")
        }
        Fact::Trophy { club: winner, trophy, .. } if winner != club => format!("{winner} have {} and you don't. How does that feel?", the(trophy)),
        Fact::Trophy { trophy, .. } => one_of(q, [
            format!("You've won {}. What does it mean to you?", the(trophy)),
            format!("{club} have won {}. Where does that rank?", the(trophy)),
        ]),
        Fact::Promoted { to, .. } => format!("You're going up to {}. Are you ready for it?", the(to)),
        Fact::Relegated { from, .. } => format!("You've gone down from {}. Who answers for that?", the(from)),
        Fact::Goals { player, goals, against, .. } => one_of(q, [
            format!("{player} got {} against {against}. How good is he?", number(u32::from(*goals))),
            format!("{} for {player} against {against}. What can you say about him?", capital(&number(u32::from(*goals)))),
        ]),
        Fact::Award { player, award, .. } => format!("{player} is {award}. Does he deserve it?"),
        Fact::Milestone { player, count, goals, .. } => {
            let what = if *goals { "goals" } else { "matches" };
            format!("{player} has reached {count} {what}. What has he given you?")
        }
        Fact::Run { streak, games, .. } => {
            let games = number(*games);
            match streak {
                Streak::Won => format!("That's {games} wins in a row. How far can this side go?"),
                Streak::Unbeaten => format!("You're unbeaten in {games}. How far can this side go?"),
                Streak::Lost => format!("That's {games} defeats in a row. How do you stop it?"),
                Streak::Winless => format!("You've gone {games} without a win. How do you turn it round?"),
            }
        }
        Fact::Top { division, points, games, .. } => format!("You're top of {} with {points} points from {games}. Can you stay there?", the(division)),
        Fact::Renewed { player, until, .. } => format!("{player} has signed until June {until}. How important is that?"),
        Fact::SentOff { player, against, straight, .. } => {
            let how = if *straight { "a straight red" } else { "two yellows" };
            one_of(q, [
                format!("{player} was sent off against {against}, {how}. Any complaints?"),
                format!("{how} for {player} against {against}. Did he let you down?").replacen(how, &capital(how), 1),
            ])
        }
        Fact::Injury { player, weeks, .. } => one_of(q, [
            format!("{player} is out for about {weeks} weeks. How do you cope?"),
            format!("You've lost {player} for about {weeks} weeks. How big a blow is it?"),
        ]),
        Fact::Transfer { player, to, from, fee, .. } => {
            if to == club {
                one_of(q, [
                    format!("{player} is in from {from} for {}. What does he bring?", short(*fee)),
                    format!("You've paid {} for {player}. Is he worth it?", short(*fee)),
                ])
            } else {
                one_of(q, [
                    format!("{player} has gone to {to} for {}. Why sell him?", short(*fee)),
                    format!("Was {} enough for {player}?", short(*fee)),
                ])
            }
        }
        Fact::Protest { target, .. } => match target {
            Aim::Board => "Supporters are protesting about ticket prices. Do you understand them?".into(),
            Aim::Owner => "Supporters are protesting against the owner. Whose side are you on?".into(),
            Aim::Manager => "Supporters are protesting, and it's you they're protesting about. What do you say to them?".into(),
        },
        Fact::Points { points, by, .. } => {
            let points = if *points == 1 { "a point".into() } else { format!("{points} points") };
            format!("{} has taken {points} off you. How do you react?", capital(by.label()))
        }
        Fact::Administration { .. } => "The club is in administration. How do you keep the players' minds on football?".into(),
        Fact::Sold { to, .. } => format!("The club has been sold to a {to}. What have they told you?"),
        Fact::Left { manager, club, .. } | Fact::Appointed { manager, club } => format!("What do you make of {manager} and {club}?"),
    }
}

fn capital(text: &str) -> String {
    let mut letters = text.chars();
    letters.next().map_or_else(String::new, |first| format!("{}{}", first.to_uppercase(), letters.as_str()))
}

/// What he says.
pub fn reply(q: &PressQuestion, tone: Tone) -> String {
    use Tone::*;
    let aim = match &q.subject {
        PressSubject::News { fact: Fact::Protest { target, .. } } => Some(*target),
        _ => None,
    };
    match (q.topic, q.good, tone) {
        (_, _, Decline) => "I've nothing to say about that today.",
        (Topic::Result, true, Praise) => "The players were terrific. All the credit is theirs.",
        (Topic::Result, true, Calm) => "It's one result. We'll be back at work tomorrow.",
        (Topic::Result, true, Confident) => "On days like this we can beat anybody.",
        (Topic::Result, true, _) => "I'll take it, but we have to play better than that.",
        (Topic::Result, false, Own) => "That's my fault. I picked the side and I got it wrong.",
        (Topic::Result, false, Defend) => "We deserved more than that. I can't fault them.",
        (Topic::Result, false, Blame) => "Some of them weren't good enough, and they know it.",
        (Topic::Result, false, _) => "We'll look at it, learn from it and go again.",
        (Topic::Form, true, Praise) => "It's down to the work they put in every day.",
        (Topic::Form, true, Calm) => "Nobody wins anything at this point. One match at a time.",
        (Topic::Form, true, Confident) => "Why shouldn't we go all the way?",
        (Topic::Form, true, _) => "I've stopped looking at the table. I get dizzy.",
        (Topic::Form, false, Own) => "It's my job to stop it, so look at me and not at them.",
        (Topic::Form, false, Defend) => "We're playing well. The results will come.",
        (Topic::Form, false, Demand) => "I want more from them. This can't go on.",
        (Topic::Form, false, _) => "Every side goes through this. We stay together.",
        (Topic::Player, _, Praise) => "He's a special player, and he's working harder than anyone.",
        (Topic::Player, _, Calm) => "He'd be the first to tell you it was the whole team.",
        (Topic::Player, _, Demand) => "He can do better still. I'll keep on at him.",
        (Topic::Player, _, _) => "He'll be asking for a day off now. He's not getting one.",
        (Topic::Contract, true, Praise) => "I'm delighted. He's just the sort of player we want here.",
        (Topic::Contract, true, Calm) => "Good for him and good for us. Now he has to play.",
        (Topic::Contract, true, _) => "It shows where this club is going.",
        (Topic::Contract, false, Praise) => "I want him to stay, and he knows it.",
        (Topic::Contract, false, Calm) => "We'll talk when the time is right, and not in here.",
        (Topic::Contract, false, Confident) => "He'll sign. I'm not losing any sleep.",
        (Topic::Contract, false, _) => "Nobody is bigger than this club.",
        (Topic::Discipline, _, Defend) => "I'm behind him. It was a hard decision.",
        (Topic::Discipline, _, Blame) => "He's let everybody down and I've told him so.",
        (Topic::Discipline, _, _) => "It happens. We'll talk about it in private.",
        (Topic::Injury, _, Praise) => "We'll miss him badly. You can't replace a player like that.",
        (Topic::Injury, _, Confident) => "Somebody else gets his chance, and they're ready.",
        (Topic::Injury, _, _) => "He'll have all the time he needs.",
        (Topic::Signing, _, Praise) => "He was the one I wanted. People here will love him.",
        (Topic::Signing, _, Calm) => "Give him time. He's only just walked in.",
        (Topic::Signing, _, _) => "He gets nothing for free. He has to earn his place.",
        (Topic::Sale, _, Own) => "It was my decision and I'd make it again.",
        (Topic::Sale, _, Defend) => "It was the right money for the club.",
        (Topic::Sale, _, _) => "I didn't want to lose him, and I want the money to spend.",
        (Topic::Fans, _, Praise) if aim == Some(Aim::Manager) => "They pay their money. They've every right to tell me.",
        (Topic::Fans, _, Praise) => "They're right to speak up. Somebody should listen.",
        (Topic::Fans, _, Defend) if aim == Some(Aim::Manager) => "I'm the right man for this club, whatever they shout.",
        (Topic::Fans, _, Defend) => "People don't see how much is done for this club.",
        (Topic::Fans, _, _) => "I hear them. The players need them behind them all the same.",
        (Topic::Club, true, Praise) => "I like what I've heard. It's a good day for the club.",
        (Topic::Club, true, Calm) => "It changes nothing for us. We have matches to play.",
        (Topic::Club, true, _) => "Now I hope to see it in the squad.",
        (Topic::Club, false, Defend) => "People upstairs are doing all they can.",
        (Topic::Club, false, Demand) => "The players didn't cause this. I want answers.",
        (Topic::Club, false, _) => "We can only look after the football.",
        (Topic::Season, true, Praise) => "It belongs to the players, every one of them.",
        (Topic::Season, true, Calm) => "We'll enjoy it tonight. Then we start again.",
        (Topic::Season, true, Confident) => "This is only the beginning.",
        (Topic::Season, true, _) => "I may have a glass of something. Possibly two.",
        (Topic::Season, false, Own) => "I do. I'm the manager.",
        (Topic::Season, false, Demand) => "They gave all they had. They needed more help.",
        (Topic::Season, false, Blame) => "The players have to look at themselves.",
        (Topic::Season, false, _) => "It hurts. We get up and we build again.",
        (Topic::Job, true, Praise) => "I have a board that lets me work. That's rare.",
        (Topic::Job, true, Calm) => "It lasts until we lose. I know how this goes.",
        (Topic::Job, true, _) => "We've hardly started.",
        (Topic::Job, false, Own) => "Results are my job. I'd ask the same question.",
        (Topic::Job, false, Confident) => "I'm the right man, and I'll show it.",
        (Topic::Job, false, Demand) => "Give me the players and I'll give you the results.",
        (Topic::Job, false, _) => "I bought a season ticket for the car park. I'm staying.",
        (Topic::Next, _, Praise) => "They're a very good side. We'll have to be at our best.",
        (Topic::Next, _, Confident) => "If we play as we can, we win.",
        (Topic::Next, _, Joke) => "I've told my lot they're terrible. Don't let on.",
        (Topic::Next, _, _) => "We know them well. We'll be ready.",
    }.into()
}

/// What stands behind an answer, or against it.
fn note(a: &PressAnswer) -> Option<String> {
    let facts = a.claim.filter(|(_, so)| !(0.35..0.65).contains(so)).map(|(claim, so)| {
        let what = match claim {
            Claim::Deserved | Claim::Undeserved => "The chances",
            Claim::Form => "Your results",
            Claim::Played | Claim::Lacking => "His figures",
        };
        format!("{what} {}.", if so > 0.5 { "back you up" } else { "say otherwise" })
    });
    let again = (a.repeats > 0).then(|| match a.repeats {
        1 => "You said the same not long ago.".to_string(),
        n => format!("You've said the same {} times lately.", number(n)),
    });
    match (facts, again) {
        (Some(facts), Some(again)) => Some(format!("{facts} {again}")),
        (facts, again) => facts.or(again),
    }
}

/// Whom an answer pleases and whom it doesn't, as arrows.
pub fn arrows(a: &PressAnswer) -> String {
    a.does.iter().map(|&(target, n)| {
        let who = match target {
            Target::Player => "player",
            Target::Squad => "squad",
            Target::Board => "board",
            Target::Holders => "season ticket holders",
            Target::Casual => "other fans",
            Target::Organised => "supporters' groups",
        };
        format!("{who} {}", if n > 0 { "↑" } else { "↓" }.repeat(n.unsigned_abs().into()))
    }).collect::<Vec<_>>().join(", ")
}
