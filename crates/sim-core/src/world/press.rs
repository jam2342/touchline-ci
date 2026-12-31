//! The manager and the press (`crate::press`, spec 10 §5.5 and §5.6, planning/m9-press-plan.md).
//!
//! After each of his matches, until the next, he can hold a conference. Every question comes
//! from something that happened: the match, the club's news since the one before, a contract
//! running out, his own standing or who is next. Only his answers are saved. A club whose
//! manager says nothing is touched by none of this, so careers without answers play as they
//! always did.

use std::collections::BTreeMap;

use serde::Serialize;

use super::board::board_monday;
use super::news::{Fact, NewsAsk, NewsRow, Streak};
use super::{EventKind, World, WorldError, kickoff};
use crate::board::Band;
use crate::matchday::MatchdayState;
use crate::news::Band as Size;
use crate::press::{self, Answer, Claim, PLAIN, Target, Tone, Topic};
use crate::{EventId, PersonId, SimInstant, TeamId, morale, report};

/// Which questions are asked, by the match, and the words for each.
const PRESS: u16 = 0x1008;
const ASKED: u16 = 1;
const WORDS: u16 = 2;
/// The most questions in a conference, and how long after a match it can be held.
const MOST: usize = 4;
const OPEN_DAYS: i64 = 7;
/// A thing has to be worth this much to be asked about, and how much of its weight is luck.
const LEAST: f64 = 0.12;
const LUCK: f64 = 0.4;
/// What the standing subjects are worth beside the news (*priors*).
const NEXT: f64 = 0.35;
const DERBY: f64 = 0.70;
const STAR: f64 = 0.35;
const STARTER: f64 = 0.20;
/// The best paid, whose contracts people ask about, and how long before the end.
const STARS: usize = 3;
const STARTERS: usize = 11;
const RUNS_OUT: i64 = 365;

/// What a question is about, with the names and figures its words may use and no others.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", tag = "about")]
pub enum Subject {
    News { fact: Fact },
    /// A contract that ends in June of that year.
    Ending { player: String, until: i32 },
    /// The board's mood, and his league defeats in a row.
    Job { band: Band, lost: u32 },
    /// Who is next, where (`None` on neutral ground), and how their last match went.
    Next { opponent: String, home: bool, derby: bool, last: Option<(String, u8, u8)> },
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PressQuestion {
    pub topic: Topic,
    /// Whether it is good news.
    pub good: bool,
    pub person: Option<PersonId>,
    pub subject: Subject,
    /// Which of the ways to put it.
    pub variant: u64,
    /// What he said, if he has.
    pub answered: Option<Tone>,
    pub answers: Vec<PressAnswer>,
}

/// A tone on offer: whom it would please and whom not.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PressAnswer {
    pub tone: Tone,
    /// What it says is so, and how far it is, from 0 to 1.
    pub claim: Option<(Claim, f64)>,
    /// How many times he has said the same lately.
    pub repeats: u32,
    /// One arrow or two, up or down.
    pub does: Vec<(Target, i8)>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PressView {
    pub team: TeamId,
    pub club: String,
    /// The match it is after. `None` when there is nobody to talk to.
    pub fixture: Option<EventId>,
    /// How many more he can answer.
    pub left: usize,
    pub questions: Vec<PressQuestion>,
}

/// What he said and when it lands.
#[derive(Clone, Debug, serde::Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PressReceipt {
    pub answer: Answer,
    pub lands: SimInstant,
}

struct Candidate {
    topic: Topic,
    good: bool,
    person: Option<PersonId>,
    subject: Subject,
    weight: f64,
}

/// A piece of the club's news as something to ask its manager about, and whether it is good.
fn topic_of(row: &NewsRow, team: TeamId, club: &str, drew: bool) -> Option<(Topic, bool)> {
    let ours = row.clubs.first() == Some(&team);
    Some(match &row.fact {
        Fact::Result { home, score, penalties, .. } => {
            let (us, them) = if home == club { (score.home, score.away) } else { (score.away, score.home) };
            let good = penalties.as_ref().map_or(us > them || us == them && drew, |winner| winner == club);
            (Topic::Result, good)
        }
        // Whoever lost the final is second in the row.
        Fact::Trophy { .. } => if ours { (Topic::Season, true) } else { (Topic::Result, false) },
        Fact::Promoted { .. } => (Topic::Season, true),
        Fact::Relegated { .. } => (Topic::Season, false),
        Fact::Goals { .. } | Fact::Award { .. } | Fact::Milestone { .. } => (Topic::Player, true),
        Fact::Run { streak, .. } => (Topic::Form, matches!(streak, Streak::Won | Streak::Unbeaten)),
        Fact::Top { .. } => (Topic::Form, true),
        Fact::Renewed { .. } => (Topic::Contract, true),
        Fact::SentOff { .. } => (Topic::Discipline, false),
        Fact::Injury { .. } => (Topic::Injury, false),
        Fact::Transfer { to, .. } => if to == club { (Topic::Signing, true) } else { (Topic::Sale, false) },
        Fact::Protest { .. } => (Topic::Fans, false),
        Fact::Points { .. } | Fact::Administration { .. } => (Topic::Club, false),
        Fact::Sold { .. } => (Topic::Club, true),
        Fact::Left { .. } | Fact::Appointed { .. } => return None,
    })
}

/// The answers he gave in each week at each club, by the moment `land` says they are heard.
fn weeks(all: &[Answer], land: impl Fn(SimInstant) -> SimInstant) -> BTreeMap<(TeamId, SimInstant), press::Week> {
    let key = |a: &Answer| (a.team, land(a.at));
    let mut out = BTreeMap::new();
    let mut from = 0;
    for run in all.chunk_by(|a, b| key(a) == key(b)) {
        out.insert(key(&run[0]), press::week(all, from..from + run.len()));
        from += run.len();
    }
    out
}

impl World {
    /// What the boards make of the manager's answers, by club and the Monday they review him.
    pub(super) fn said_to_boards(&self) -> BTreeMap<(TeamId, SimInstant), f64> {
        let answers = self.matchday.as_ref().map_or(&[][..], |state| &state.press);
        weeks(answers, board_monday).into_iter().map(|(key, week)| (key, week.board)).collect()
    }

    /// What the supporters make of them.
    pub(super) fn said_to_fans(&self) -> BTreeMap<(TeamId, SimInstant), [f64; 3]> {
        let answers = self.matchday.as_ref().map_or(&[][..], |state| &state.press);
        weeks(answers, board_monday).into_iter().map(|(key, week)| (key, week.fans)).collect()
    }

    /// What `team`'s players make of them, by the Monday of their weekly review.
    pub(super) fn said_to_players(state: &MatchdayState, team: TeamId) -> Vec<(SimInstant, press::Week)> {
        weeks(&state.press, morale::next_monday).into_iter().filter(|((club, _), _)| *club == team)
            .map(|((_, monday), week)| (monday, week)).collect()
    }

    /// The manager's last match, if he can still talk about it, and the one before.
    fn talked_about(&self, team: TeamId) -> Option<(super::almanac::Game, Option<SimInstant>)> {
        let state = self.matchday.as_ref()?;
        let since = state.spell_start(self.now);
        let mut games = self.finished().into_iter().rev().filter(|g| [g.fixture.home, g.fixture.away].contains(&team) && g.at >= since);
        let last = games.next().filter(|g| state.paused.is_none() && self.now.seconds() - g.at.seconds() <= OPEN_DAYS * 86_400)?;
        // The pack's opening results are nobody's to explain.
        state.played.contains_key(&last.id).then(|| (last, games.next().map(|g| g.at)))
    }

    /// How far each claim is so today, for a question about `person`.
    fn claims(&self, team: TeamId, fixture: EventId, person: Option<PersonId>, results: f64) -> impl Fn(Claim) -> f64 {
        let state = self.matchday.as_ref().expect("a career with clubs");
        let played = &state.played[&fixture];
        let chances: f64 = played.shots.iter().map(|shot| {
            let xg = shot.xg_milli.map_or(0.1, |milli| f64::from(milli) / 1000.0);
            if shot.team == team { xg } else { -xg }
        }).sum();
        let grade = person.and_then(|person| {
            let event = self.calendar.iter().find(|e| e.id == fixture)?;
            let EventKind::Fixture(f) = event.kind else { return None };
            let teams = [f.home, f.away];
            let people = state.people(played.appearances.iter().map(|a| a.person));
            let starting = played.starting(teams);
            let summary = report::summarise(&people, teams, &starting, &played.substitutions, &played.shots, played.end());
            summary.players.iter().find(|line| line.person == person)?.grade
        });
        let (deserved, form) = (press::deserved(chances), press::form(results));
        // A man who didn't play, or not long enough to be marked, is neither here nor there.
        let well = grade.map_or(0.5, press::played);
        move |claim| match claim {
            Claim::Deserved => deserved,
            Claim::Undeserved => 1.0 - deserved,
            Claim::Form => form,
            Claim::Played => well,
            Claim::Lacking => 1.0 - well,
        }
    }

    /// Everything there is to ask about, the last match first.
    fn to_ask(&self, team: TeamId, last: &super::almanac::Game, before: Option<SimInstant>, board: Option<&super::BoardView>) -> Result<Vec<Candidate>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let club = &state.clubs[&team];
        let day = |at: SimInstant| at.to_london().date();
        let since = before.filter(|&at| at.seconds() > last.at.seconds() - OPEN_DAYS * 86_400)
            .unwrap_or(SimInstant::from_seconds(last.at.seconds() - OPEN_DAYS * 86_400));
        let days = (self.today() - day(since)).num_days().max(0) as u16 + 1;
        let news = self.news(NewsAsk { days, back: 0, club: Some(&club.code), least: Size::Fact })?;
        // A draw is good news for a side that was expected to take less than a point and a half.
        let drew = {
            let augusts = self.augusts();
            let quality = |team: TeamId| augusts.get(&last.season).and_then(|a| a.quality.get(&team)).copied();
            let home = last.fixture.home == team;
            let other = if home { last.fixture.away } else { last.fixture.home };
            quality(team).zip(quality(other)).is_some_and(|(us, them)| morale::expected_points(us, them, home) < 1.2)
        };
        let mut out: Vec<Candidate> = Vec::new();
        for row in &news {
            // What came before the last match was for the last conference.
            if before.is_some_and(|at| row.at <= at) {
                continue;
            }
            let Some((topic, good)) = topic_of(row, team, &club.name, drew) else { continue };
            // A man asked about is one of his own.
            let person = row.person.filter(|p| topic != Topic::Sale && state.players.get(p).is_some_and(|p| p.team == team));
            if row.person.is_some() && person.is_none() && topic != Topic::Sale {
                continue;
            }
            out.push(Candidate { topic, good, person, subject: Subject::News { fact: row.fact.clone() }, weight: row.importance / 100.0 });
        }
        if let Some(board) = board {
            let lost = self.finished().iter().rev().filter(|g| g.section.is_some() && g.season == last.season)
                .filter_map(|g| (g.fixture.home == team).then_some((g.score.home, g.score.away)).or((g.fixture.away == team).then_some((g.score.away, g.score.home))))
                .take_while(|(us, them)| us < them).count() as u32;
            // A side that has just won is not asked how long its manager has left.
            let weight = match board.band {
                Band::Crisis => 0.9,
                Band::UnderPressure if lost > 0 => 0.7,
                Band::Concerned if lost > 1 => 0.4,
                Band::Delighted if lost == 0 => 0.2,
                _ => 0.0,
            };
            out.push(Candidate { topic: Topic::Job, good: board.band == Band::Delighted, person: None, subject: Subject::Job { band: board.band, lost }, weight });
        }
        if let Ok(contracts) = self.contracts(None) {
            for (k, row) in contracts.rows.iter().take(STARTERS).enumerate() {
                let left = (row.expires.seconds() - self.now.seconds()) / 86_400;
                if !(0..=RUNS_OUT).contains(&left) || row.stopping || self.agreement(row.person, self.now).is_some() {
                    continue;
                }
                let subject = Subject::Ending { player: row.name.clone(), until: day(row.expires).format("%Y").to_string().parse().expect("a year") };
                out.push(Candidate { topic: Topic::Contract, good: false, person: Some(row.person), subject, weight: if k < STARS { STAR } else { STARTER } });
            }
        }
        let next = self.calendar.iter().find_map(|event| match event.kind {
            EventKind::Fixture(f) if kickoff(event.at) > self.now && [f.home, f.away].contains(&team) && !self.results.contains_key(&event.id) => Some(f),
            _ => None,
        });
        if let Some(f) = next {
            let home = f.home == team;
            let other = if home { f.away } else { f.home };
            let name = |team: TeamId| state.side(team).map_or_else(String::new, |c| c.name.clone());
            let last = self.finished().iter().rev().find(|g| [g.fixture.home, g.fixture.away].contains(&other)).map(|g| {
                if g.fixture.home == other { (name(g.fixture.away), g.score.home, g.score.away) } else { (name(g.fixture.home), g.score.away, g.score.home) }
            });
            let derby = self.derbies().contains(&(f.home, f.away));
            out.push(Candidate {
                topic: Topic::Next, good: true, person: None, subject: Subject::Next { opponent: name(other), home, derby, last },
                weight: if derby { DERBY } else { NEXT },
            });
        }
        Ok(out)
    }

    /// The conference he could hold now: what he is asked, and what each answer would do.
    pub fn conference(&self) -> Result<PressView, WorldError> {
        if self.morale_model() < 3 {
            return Err(WorldError::InvalidTalk("the press needs morale model 3: start a new career".into()));
        }
        let team = self.managed_now()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let mut view = PressView { team, club: state.clubs[&team].name.clone(), fixture: None, left: 0, questions: Vec::new() };
        let Some((last, before)) = self.talked_about(team) else { return Ok(view) };
        let given: Vec<&Answer> = state.press.iter().filter(|a| a.fixture == last.id).collect();
        (view.fixture, view.left) = (Some(last.id), MOST.saturating_sub(given.len()));
        let boards = self.board()?;
        let board = boards.iter().find(|b| b.team == team && !b.weeks.is_empty());
        let earlier: Vec<Answer> = state.press.iter().copied().filter(|a| a.fixture != last.id).collect();
        let mut wanted: Vec<(f64, Candidate)> = self.to_ask(team, &last, before, board)?.into_iter().map(|c| {
            let days = earlier.iter().rev().find(|a| a.topic == c.topic && a.person == c.person)
                .map(|a| (self.now.seconds() - a.at.seconds()) as f64 / 86_400.0);
            let about = c.person.map_or(0, |p| p.0) << 8 | c.topic as u64;
            let luck = 1.0 - LUCK * self.rng.stream(PRESS, about, last.id.0, ASKED).unit(0);
            // The match is always asked about, and first.
            let first = if c.topic == Topic::Result { 10.0 } else { 0.0 };
            (first + press::wanted(c.weight, days) * luck, c)
        }).filter(|(weight, _)| *weight >= LEAST).collect();
        wanted.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut asked: Vec<Candidate> = Vec::new();
        for (_, c) in wanted {
            if asked.len() < MOST && asked.iter().all(|a| a.topic != c.topic) {
                asked.push(c);
            }
        }
        let results = board.map_or(0.0, |b| b.results);
        view.questions = asked.into_iter().map(|c| {
            let so = self.claims(team, last.id, c.person, results);
            let about = c.person.map_or(0, |p| p.0) << 8 | c.topic as u64;
            PressQuestion {
                variant: self.rng.draw(PRESS, about, last.id.0, WORDS, 0),
                answered: given.iter().find(|a| a.topic == c.topic && a.person == c.person).map(|a| a.tone),
                answers: press::tones(c.topic, c.good).map(|tone| {
                    let claim = press::claim(c.topic, c.good, tone).map(|claim| (claim, so(claim)));
                    let repeats = press::repeats(&earlier, c.topic, tone, self.now);
                    let fit = claim.map_or(PLAIN, |(_, so)| press::fit(so));
                    PressAnswer { tone, claim, repeats, does: press::arrows(&press::worth(c.topic, c.good, tone, fit, repeats)) }
                }).collect(),
                topic: c.topic, good: c.good, person: c.person, subject: c.subject,
            }
        }).collect();
        Ok(view)
    }

    /// Answer a question of today's conference. It lands on Monday, like a talk, so loading
    /// the game again can't be used to see what it does first.
    pub fn answer_press(&mut self, topic: Topic, person: Option<PersonId>, tone: Tone) -> Result<PressReceipt, WorldError> {
        let invalid = |message: &str| WorldError::InvalidTalk(message.to_string());
        let view = self.conference()?;
        let fixture = view.fixture.ok_or_else(|| invalid("nobody is asking: talk to the press after a match"))?;
        let question = view.questions.iter().find(|q| q.topic == topic && q.person == person)
            .ok_or_else(|| invalid("nobody asked that"))?;
        if question.answered.is_some() {
            return Err(invalid("you have already answered that"));
        }
        if view.left == 0 {
            return Err(invalid("the conference is over"));
        }
        let chosen = question.answers.iter().find(|a| a.tone == tone).ok_or_else(|| invalid("that is no answer to this question"))?;
        let fit = chosen.claim.map_or(PLAIN, |(_, so)| press::fit(so));
        let answer = Answer { at: self.now, team: view.team, fixture, topic, good: question.good, person, tone, fit };
        self.matchday.as_mut().ok_or(WorldError::NoMatchday)?.press.push(answer);
        Ok(PressReceipt { answer, lands: board_monday(self.now) })
    }
}

#[cfg(test)]
mod tests;
