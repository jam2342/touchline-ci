//! Spec 04 §5.13-§5.14: morale as three separate states (playing-time satisfaction,
//! trust and confidence) and a happiness score built from them.
//!
//! Like condition and development, morale is a pure function of what the save already
//! holds: the club's played matches, each player's minutes, grades and availability. It
//! is replayed week by week from the start of the career whenever it is asked for, so
//! nothing new is stored. Morale model 1 is display only. With the morale rule
//! (`exec_shift`, rules revision 17) confidence at kick-off also shifts execution;
//! requests and promises come in later steps.

use serde::Serialize;

use crate::{
    SimInstant,
    talk::{self, Context, Effect, Intent, Listener, Promise, Tone, Topic},
};

const DAY: f64 = 86_400.0;

/// A player's squad role (spec 04 §5.13(a)), which sets the minutes he expects.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Role {
    Key,
    FirstTeam,
    Rotation,
    Backup,
    Prospect,
    /// Outside the 25 the staff would register (morale model 2): he plays for the
    /// reserves or the under-21s and expects no league minutes until loans exist.
    Reserve,
}

impl Role {
    pub fn label(self) -> &'static str {
        match self {
            Self::Key => "key player",
            Self::FirstTeam => "first team",
            Self::Rotation => "rotation",
            Self::Backup => "backup",
            Self::Prospect => "prospect",
            Self::Reserve => "reserve",
        }
    }

    /// The share of the minutes he is available for that he expects. Spec 04's shares
    /// count cup football, where squad players get most of their starts; seasons are
    /// league-only until cups exist, so rotation, backup and prospect shares are scaled
    /// by `LEAGUE_ONLY` (prior: about 40% of a squad player's minutes at a Premier League
    /// club come in the cups and Europe). A backup keeper expects only the matches the
    /// first choice misses (0.05).
    ///
    /// From morale model 2, backups and prospects keep `LEAGUE_ONLY_FRINGE` of their
    /// share: beyond the rotation most of a squad player's football comes in the cups.
    /// Real squads' backups got 0.064 of their available league minutes against 0.12.
    fn share(self, keeper: bool, model: u8) -> f64 {
        if keeper && self == Self::Backup {
            return 0.05;
        }
        let fringe = if model >= 2 { LEAGUE_ONLY_FRINGE } else { LEAGUE_ONLY };
        match self {
            Self::Key => 0.85,
            Self::FirstTeam => 0.70,
            Self::Rotation => 0.45 * LEAGUE_ONLY,
            Self::Backup => 0.20 * fringe,
            Self::Prospect => 0.15 * fringe,
            Self::Reserve => 0.0,
        }
    }
}

/// The share of a squad player's expected minutes the league alone supplies (see
/// `Role::share`). Measured on generated 21-player squads over six seasons, the eight
/// outfielders outside the staff's XI get 0.31 of their available minutes, from 0.54
/// for the twelfth man to 0.05 for the last.
const LEAGUE_ONLY: f64 = 0.6;
const LEAGUE_ONLY_FRINGE: f64 = 0.4;

/// The traits morale reads, on the 0-1 scale of `hidden::Traits`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Traits {
    pub ambition: f64,
    pub loyalty: f64,
    pub pressure: f64,
    pub professionalism: f64,
    pub temperament: f64,
}

/// One of the club's matches as a player saw it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Match {
    pub kickoff: SimInstant,
    /// Fit and not suspended at kick-off, or he played.
    pub available: bool,
    pub minutes: u16,
    /// In the starting XI.
    pub started: bool,
    /// Taken off before the hour without an injury.
    pub hooked: bool,
    pub scored: bool,
    /// The coarse match grade (spec 02 §5.14), when he played long enough for one.
    pub grade: Option<f64>,
    /// The club's points and what it expected before kick-off (`expected_points`).
    pub points: f64,
    pub expected: f64,
    /// An FA Cup tie (M4a D5): it counts for morale, but not towards a promise of league
    /// starts.
    pub cup: bool,
}

/// A player's morale at a moment.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct State {
    /// Playing-time satisfaction `s_pt`, −1 to 1.
    pub playing_time: f64,
    /// Trust in the manager, 0 to 1.
    pub trust: f64,
    /// Short-term confidence `C`, −1 to 1.
    pub confidence: f64,
    /// Happiness `H`, −1 to 1, from the factors that exist so far.
    pub happiness: f64,
    /// His share of the minutes he was available for over the last six weeks (weighted
    /// to the most recent), and the share his role expects.
    pub share: Option<f64>,
    pub expected: f64,
    /// The club's points against expectation over the last six weeks, per match.
    pub results: f64,
    /// Broken-promise memory (spec 04 §5.13(b)), 0-1, half-life 365 days (model 3).
    pub broken: f64,
    /// Consecutive weekly updates with `s_pt` below `ROLE_REQUEST_AT` (role requests).
    #[serde(skip)]
    low_weeks: u8,
    /// Consecutive weekly updates with a visible reason to be unhappy: `s_pt` below −0.4
    /// or happiness below −0.25 (spec 04 §5.14's "preceded by ≥ 3 weeks" check).
    #[serde(skip)]
    unhappy_weeks: u8,
}

/// What a request is about (spec 04 §5.14). Contract requests wait for contracts.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Issue {
    /// More minutes, or a bigger role.
    Role,
    /// To leave the club.
    Transfer,
}

impl Issue {
    pub fn label(self) -> &'static str {
        match self {
            Self::Role => "playing time",
            Self::Transfer => "transfer",
        }
    }
}

/// How a request closed.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Closed {
    /// The grievance eased: the minutes came, or he is happy again.
    Settled,
    /// Nothing changed for `REQUEST_LAPSE_DAYS` (provisional until spec 06 handles
    /// moves).
    Lapsed,
    /// The manager turned it down (model 3).
    Refused,
    /// The manager answered it with a promise (model 3).
    Promised,
}

/// A request a player made to the manager (spec 04 §5.14).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Request {
    pub issue: Issue,
    pub made: SimInstant,
    pub closed: Option<(SimInstant, Closed)>,
    /// He had shown a reason to be unhappy for three weeks or more before asking.
    pub preceded: bool,
    /// When it was first answered in a conversation, and how (model 3).
    pub answered: Option<(SimInstant, Intent)>,
}

/// A conversation with the player (spec 04 §5.16): the manager's, from the save, or the
/// assistant's answer to a request at an AI club.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Talk {
    pub at: SimInstant,
    pub intent: Intent,
    pub tone: Tone,
    pub promise: Option<Promise>,
    /// The topic his situation set when he was spoken to (`topic`); worked out when it
    /// lands if `None`.
    pub topic: Option<Topic>,
    /// Past the manager's weekly budget of effective talks (`TALK_BUDGET`): it lands at
    /// ×0.3, as a second talk to him inside a week does.
    pub over_budget: bool,
}

/// What his manager told the press in a week, as he hears of it on the Monday after
/// (`crate::press`): what it does to the squad's confidence, and to his if it was about him.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Quote {
    pub monday: SimInstant,
    pub squad: f64,
    pub his: f64,
}

/// Spec 04 §5.16's budget: the manager's first six conversations landing at a review are
/// effective, and the rest count at ×0.3.
pub const TALK_BUDGET: usize = 6;

/// A conversation as it landed, at the weekly update after it.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Heard {
    pub at: SimInstant,
    pub landed: SimInstant,
    pub intent: Intent,
    pub tone: Tone,
    pub topic: Topic,
    pub effect: Effect,
    /// The assistant held it (an AI club's answer to a request).
    pub assistant: bool,
}

/// A promise's standing (spec 04 §5.15).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Standing {
    Open,
    Kept(SimInstant),
    Broken(SimInstant),
}

/// A promise made to the player and how it stands.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Promised {
    pub made: SimInstant,
    pub promise: Promise,
    pub standing: Standing,
    /// Matches he was available for since, and those he started.
    pub seen: u8,
    pub started: u8,
}

/// A player's morale replay: his state at the end, and the requests he made on the way.
#[derive(Clone, Debug, PartialEq)]
pub struct Replay {
    pub state: State,
    pub requests: Vec<Request>,
    /// Conversations as they landed (model 3).
    pub heard: Vec<Heard>,
    pub promises: Vec<Promised>,
}

/// From morale model 3 the replay looks back at most this far: confidence (21 days),
/// playing time (21 days) and trust's drift (120 days) have long converged by then, and
/// it keeps a long career's kick-offs from replaying every season since the first.
const MEMORY_DAYS: i64 = 400;
/// A player keeps at most this many open promises (spec 04 §5.15).
const OPEN_PROMISES: usize = 2;

/// Morale model 2's playing-time slope: `s_pt`'s target is `tanh(gap / SPT_SCALE)`, losses
/// ×1.4. Spec 04's `2.5·gap/0.30` (model 1) reaches −0.5 at a gap of 0.045, so a third
/// keeper on no minutes held a strong grievance; see spec 04's note after §5.14.
const SPT_SCALE: f64 = 0.30;
/// A player may ask about his role after three weekly updates in a row below this
/// `s_pt` (spec 04 §5.14's trigger), and then does so with a weekly hazard of
/// `ROLE_HAZARD·exp(0.8·(ambition − 0.5))`: asking is a choice, as a transfer request
/// is. Spec 04's trigger alone made 3-7 role requests a club-season, because two or three
/// squad players are short of minutes at any time; the hazard is fitted to its 0.5-1.5
/// requests a club-season in all (`calibrate`'s request lines).
const ROLE_REQUEST_AT: f64 = -0.5;
const ROLE_REQUEST_WEEKS: u8 = 3;
const ROLE_HAZARD: f64 = 0.01;
/// A player does not repeat a request about the same issue within this many days.
const REPEAT_DAYS: i64 = 300;
/// A role request is settled once `s_pt` is back above this.
const ROLE_SETTLED_AT: f64 = -0.2;
/// A transfer request made out of a grievance is withdrawn once happiness is back above
/// this; one out of the blue stands until it lapses.
const TRANSFER_SETTLED_AT: f64 = 0.1;
/// An open request with no change lapses after this many days.
const REQUEST_LAPSE_DAYS: i64 = 182;
/// Spec 04 §5.14's transfer-request hazard scale. Its prior, 0.0025 a week, gave 1.9
/// transfer requests a club-season, most from contented players; fitted to about 0.5.
const TRANSFER_HAZARD: f64 = 0.0005;

/// The coarse grade's mean and spread over appearances with a grade, to standardise
/// `q_player` (`sim-cli calibrate`'s morale lines: 6.59 and 0.38 over four generated
/// seasons).
const GRADE_MEAN: f64 = 6.59;
const GRADE_SD: f64 = 0.38;

/// Spec 04 §5.13's six-week window and weighting.
const WINDOW_DAYS: f64 = 42.0;
const AGE_WEIGHT_DAYS: f64 = 28.0;

/// The expected points of a side whose XI is `quality` (latent z, the staff's estimates)
/// against one of `opponent`, at home or away: `1.37 + 1.25·tanh(0.7·d)`, with the
/// goal-difference proxy `d = Δquality/0.95 ± 0.20`. The scale and home edge are fitted
/// by least squares over 7,000 generated matches (20 seasons); the staff's whole-number
/// estimates flatten the generator's 0.70 z a goal to 0.95. Every band of quality
/// difference then lands within 0.02 points of its realised mean.
pub fn expected_points(quality: f64, opponent: f64, home: bool) -> f64 {
    let edge = if home { 0.20 } else { -0.20 };
    let difference = (quality - opponent) / 0.95 + edge;
    1.37 + 1.25 * libm::tanh(0.7 * difference)
}

/// Run a player's morale from `start` to `at` over the club's matches (in kick-off
/// order). Each Monday updates playing-time satisfaction (half-life 21 days towards the
/// gap between the minutes he got and the minutes his role expects, losses felt 1.4×),
/// trust (half-life 120 days towards 0.5) and happiness (a quarter of the way to its
/// target). Each appearance moves confidence by spec 04 §5.13(c)'s event, which fades
/// towards its baseline with a 21-day half-life.
pub fn run(traits: Traits, young: bool, keeper: bool, role: Role, matches: &[Match], start: SimInstant, at: SimInstant) -> State {
    replay(traits, young, keeper, role, matches, start, at, 1, &[], &[], &|_| false, &|_, _| 1.0).state
}

/// The draw kinds a replay asks for (`replay`'s `draw(kind, day)`).
pub mod draws {
    /// The request hazards, one a Monday: playing time and transfer.
    pub const ROLE: u16 = 1;
    pub const TRANSFER: u16 = 2;
    /// A conversation's hidden draw, from two uniforms (on the day of the talk).
    pub const TALK: [u16; 2] = [3, 4];
    /// The assistant's answer to a request (on the Monday it is made).
    pub const ASSISTANT: [u16; 2] = [5, 6];
}

/// As `run`, under morale model `model`, with the requests he made. Model 2 changes the
/// playing-time slope (`SPT_SCALE`) and adds requests. Model 3 adds conversations
/// (`talks`, in order, and the assistant's answers on the Mondays `assistant` holds) and
/// promises, and
/// looks back at most `MEMORY_DAYS`. `draw(kind, day)` is his uniform draw of a kind
/// (`draws`) on the day `day` days after the epoch.
#[allow(clippy::too_many_arguments)]
pub fn replay(
    traits: Traits,
    young: bool,
    keeper: bool,
    role: Role,
    matches: &[Match],
    start: SimInstant,
    at: SimInstant,
    model: u8,
    talks: &[Talk],
    press: &[Quote],
    assistant: &dyn Fn(SimInstant) -> bool,
    draw: &dyn Fn(u16, i64) -> f64,
) -> Replay {
    let start = if model >= 3 {
        start.max(SimInstant::from_seconds(at.seconds() - MEMORY_DAYS * 86_400))
    } else {
        start
    };
    let expected = (role.share(keeper, model) * if traits.ambition >= 0.7 { 1.05 } else { 1.0 }
        * if young { 0.9 } else { 1.0 })
        .min(1.0);
    let mut state = State {
        playing_time: 0.0,
        trust: 0.5,
        confidence: 0.0,
        happiness: 0.0,
        share: None,
        expected,
        results: 0.0,
        broken: 0.0,
        low_weeks: 0,
        unhappy_weeks: 0,
    };
    let mut requests: Vec<Request> = Vec::new();
    let mut heard: Vec<Heard> = Vec::new();
    let mut promises: Vec<Promised> = Vec::new();
    let mut talks = talks.iter().filter(|talk| talk.at >= start && talk.at <= at).peekable();
    state.confidence = baseline(traits, &state);
    let mut clock = start;
    let mut next = 0;
    let first_monday = monday_after(start, model);
    let mut monday = first_monday;
    loop {
        let until = if monday <= at { monday } else { at };
        // Appearances up to this Monday move confidence.
        while let Some(game) = matches.get(next).filter(|game| game.kickoff <= until) {
            next += 1;
            if game.kickoff < start {
                continue;
            }
            fade(&mut state, traits, clock, game.kickoff);
            clock = game.kickoff;
            if game.minutes > 0 {
                state.confidence = (state.confidence + event(traits, game)).clamp(-1.0, 1.0);
            }
            if model >= 3 {
                keep_promises(&mut state, traits, game, &mut promises);
            }
        }
        fade(&mut state, traits, clock, until);
        clock = until;
        if monday > at {
            break;
        }
        weekly(&mut state, traits, matches, monday, model, &promises);
        if model >= 3 {
            while let Some(talk) = talks.next_if(|talk| talk.at <= monday) {
                let noise = normal(draw, draws::TALK, talk.at.seconds().div_euclid(86_400));
                let mut ctx = Hearing { state: &mut state, traits, matches, monday };
                ctx.hear(talk, false, noise, &mut requests, &mut heard, &mut promises);
            }
            for quote in press.iter().filter(|quote| quote.monday == monday) {
                read(&mut state, traits, quote);
            }
        }
        if model >= 2 {
            let before = requests.len();
            request(&mut state, traits, monday, draw, &mut requests);
            if model >= 3 && requests.len() > before && assistant(monday) {
                // The assistant answers a new request the week it is made.
                let mut ctx = Hearing { state: &mut state, traits, matches, monday };
                let listener = ctx.listener();
                let (intent, tone) = talk::assistant(&listener, ctx.topic(&requests));
                let talk = Talk { at: monday, intent, tone, promise: None, topic: None, over_budget: false };
                let noise = normal(draw, draws::ASSISTANT, monday.seconds().div_euclid(86_400));
                ctx.hear(&talk, true, noise, &mut requests, &mut heard, &mut promises);
            }
        }
        monday = SimInstant::from_seconds(monday.seconds() + 7 * 86_400);
    }
    Replay { state, requests, heard, promises }
}

/// He reads what his manager said. A slight in public hurts as a poor game in a defeat does,
/// least of all a man who stands pressure, and half of what was said of him goes to trust.
fn read(state: &mut State, traits: Traits, quote: &Quote) {
    let felt = |x: f64| if x < 0.0 { x * (1.3 - 0.6 * traits.pressure) } else { x };
    state.confidence = (state.confidence + felt(quote.squad + quote.his)).clamp(-1.0, 1.0);
    state.trust = (state.trust + felt(quote.his) / 2.0).clamp(0.0, trust_cap(state));
}

/// A standard normal from two of his uniform draws (Box-Muller).
fn normal(draw: &dyn Fn(u16, i64) -> f64, kinds: [u16; 2], day: i64) -> f64 {
    let u = draw(kinds[0], day).max(1e-12);
    let v = draw(kinds[1], day);
    libm::sqrt(-2.0 * libm::log(u)) * libm::cos(2.0 * std::f64::consts::PI * v)
}

/// A match for each open promise: count it if he was available, and settle the promise
/// as soon as its starts are in (kept) or out of reach (broken; spec 04 §5.15).
fn keep_promises(state: &mut State, traits: Traits, game: &Match, promises: &mut [Promised]) {
    for promised in promises.iter_mut().filter(|p| p.standing == Standing::Open) {
        if game.kickoff <= promised.made || !game.available || game.cup {
            continue;
        }
        let Promise::Starts { starts, matches } = promised.promise;
        promised.seen += 1;
        promised.started += u8::from(game.started);
        let left = matches.saturating_sub(promised.seen);
        if promised.started >= starts {
            promised.standing = Standing::Kept(game.kickoff);
            state.trust = (state.trust + talk::kept(state.trust, state.broken)).min(trust_cap(state));
        } else if promised.started + left < starts {
            promised.standing = Standing::Broken(game.kickoff);
            let importance = promised.promise.importance();
            state.trust = (state.trust - talk::broken_cost(importance, traits.ambition, traits.loyalty)).max(0.0);
            state.broken = (state.broken + 0.5 * importance).min(1.0);
        }
    }
}

/// Broken promises cap how far trust can recover: `T ≤ 1 − 0.5·broken_memory`.
fn trust_cap(state: &State) -> f64 {
    1.0 - 0.5 * state.broken
}

/// A conversation landing at a weekly update.
struct Hearing<'a> {
    state: &'a mut State,
    traits: Traits,
    matches: &'a [Match],
    monday: SimInstant,
}

impl Hearing<'_> {
    /// His recent form for the conversation model: the mean of his last three grades,
    /// standardised.
    fn listener(&self) -> Listener {
        let grades: Vec<f64> = self.matches.iter().rev()
            .filter(|game| game.kickoff <= self.monday)
            .filter_map(|game| game.grade)
            .take(3)
            .collect();
        let form = if grades.is_empty() {
            0.0
        } else {
            (grades.iter().sum::<f64>() / grades.len() as f64 - GRADE_MEAN) / GRADE_SD
        };
        Listener {
            playing_time: self.state.playing_time,
            trust: self.state.trust,
            confidence: self.state.confidence,
            form,
            ambition: self.traits.ambition,
            pressure: self.traits.pressure,
            professionalism: self.traits.professionalism,
            temperament: self.traits.temperament,
            broken: self.state.broken,
        }
    }

    fn topic(&self, requests: &[Request]) -> Topic {
        topic(self.state, requests)
    }

    fn hear(
        &mut self,
        talk: &Talk,
        assistant: bool,
        noise: f64,
        requests: &mut [Request],
        heard: &mut Vec<Heard>,
        promises: &mut Vec<Promised>,
    ) {
        let topic = talk.topic.unwrap_or_else(|| self.topic(requests));
        let days = |h: &Heard| (talk.at.seconds() - h.at.seconds()) / 86_400;
        let repeats = heard.iter().filter(|h| h.intent == talk.intent && days(h) < 30).count() as u32;
        let recent = talk.over_budget || heard.iter().any(|h| days(h) < 7);
        let opposite = match talk.intent {
            Intent::Praise => Some(Intent::Warn),
            Intent::Warn => Some(Intent::Praise),
            _ => None,
        };
        let contradicts = heard.iter().any(|h| Some(h.intent) == opposite && days(h) < 7);
        let open_promises = promises.iter().filter(|p| p.standing == Standing::Open).count();
        let promise = talk.promise.filter(|_| talk.intent == Intent::Promise && open_promises < OPEN_PROMISES);
        let unfeasible = promise.is_some_and(|p| feasibility(p, self.state.expected) < 0.6);
        let context = Context { topic, repeats, recent, contradicts, unfeasible, noise };
        let effect = talk::effect(&self.listener(), talk.intent, talk.tone, &context);
        let state = &mut *self.state;
        state.playing_time = (state.playing_time + effect.playing_time).clamp(-1.0, 1.0);
        state.trust = (state.trust + effect.trust).clamp(0.0, trust_cap(state));
        state.confidence = (state.confidence + effect.confidence).clamp(-1.0, 1.0);
        let issue = match topic {
            Topic::Transfer => Some(Issue::Transfer),
            Topic::PlayingTime => Some(Issue::Role),
            _ => None,
        };
        if let Some(request) = requests.iter_mut().find(|r| Some(r.issue) == issue && r.closed.is_none()) {
            request.answered.get_or_insert((self.monday, talk.intent));
            match talk.intent {
                Intent::Refuse => request.closed = Some((self.monday, Closed::Refused)),
                Intent::Promise if promise.is_some() => {
                    request.closed = Some((self.monday, Closed::Promised));
                }
                _ => {}
            }
        }
        if let Some(promise) = promise {
            promises.push(Promised { made: talk.at, promise, standing: Standing::Open, seen: 0, started: 0 });
        }
        heard.push(Heard { at: talk.at, landed: self.monday, intent: talk.intent, tone: talk.tone, topic, effect, assistant });
    }
}

/// The topic a player's situation sets for a conversation (spec 04 §5.16): an open
/// request, else his strongest grievance.
pub fn topic(state: &State, requests: &[Request]) -> Topic {
    let open = |issue| requests.iter().any(|r| r.issue == issue && r.closed.is_none());
    if open(Issue::Transfer) {
        Topic::Transfer
    } else if open(Issue::Role) || state.playing_time < -0.4 {
        Topic::PlayingTime
    } else if state.confidence < -0.3 {
        Topic::Confidence
    } else {
        Topic::General
    }
}

/// The staff's view of a promise (spec 04 §5.15's feasibility check, from the depth chart
/// rather than truth), 0-1: 1 when the starts promised are within the share his role
/// expects, falling to 0 at twice it.
pub fn feasibility(promise: Promise, expected: f64) -> f64 {
    let Promise::Starts { starts, matches } = promise;
    let asked = f64::from(starts) / f64::from(matches.max(1));
    if asked <= expected {
        1.0
    } else {
        (1.0 - (asked - expected) / expected.max(0.05)).clamp(0.0, 1.0)
    }
}

/// Spec 04 §5.14's requests at a weekly update: close what has settled or lapsed, then
/// a role request after `ROLE_REQUEST_WEEKS` below `ROLE_REQUEST_AT`, and a transfer
/// request by the weekly hazard. One open request per issue.
fn request(
    state: &mut State,
    traits: Traits,
    monday: SimInstant,
    draw: &dyn Fn(u16, i64) -> f64,
    requests: &mut Vec<Request>,
) {
    let measured = state.share.is_some();
    if measured {
        let low = state.playing_time < ROLE_REQUEST_AT;
        state.low_weeks = if low { state.low_weeks.saturating_add(1) } else { 0 };
    }
    let unhappy = state.playing_time < -0.4 || state.happiness < -0.25;
    state.unhappy_weeks = if unhappy { state.unhappy_weeks.saturating_add(1) } else { 0 };
    for open in requests.iter_mut().filter(|r| r.closed.is_none()) {
        let settled = match open.issue {
            Issue::Role => measured && state.playing_time >= ROLE_SETTLED_AT,
            // A request out of the blue (ambition, not a grievance) is not soothed.
            Issue::Transfer => open.preceded && state.happiness >= TRANSFER_SETTLED_AT,
        };
        if settled {
            open.closed = Some((monday, Closed::Settled));
        } else if (monday.seconds() - open.made.seconds()) / 86_400 >= REQUEST_LAPSE_DAYS {
            open.closed = Some((monday, Closed::Lapsed));
        }
    }
    let open = |issue: Issue, requests: &[Request]| {
        requests.iter().any(|r| r.issue == issue && r.closed.is_none())
    };
    let preceded = state.unhappy_weeks >= ROLE_REQUEST_WEEKS;
    // A request already made about the issue this season stands: asking again amends it.
    let recent = |issue: Issue, requests: &[Request]| {
        let since = |r: &Request| (monday.seconds() - r.made.seconds()) / 86_400;
        requests.iter().any(|r| r.issue == issue && since(r) < REPEAT_DAYS)
    };
    let day = monday.seconds().div_euclid(86_400);
    let role_hazard = ROLE_HAZARD * libm::exp(0.8 * (traits.ambition - 0.5));
    if state.low_weeks >= ROLE_REQUEST_WEEKS
        && !open(Issue::Role, requests)
        && !recent(Issue::Role, requests)
        && draw(draws::ROLE, day) < role_hazard
    {
        requests.push(Request { issue: Issue::Role, made: monday, closed: None, preceded, answered: None });
        state.low_weeks = 0;
    }
    if !open(Issue::Transfer, requests) && !recent(Issue::Transfer, requests) {
        let h = state.happiness;
        let exponent = 2.4 * (-h - 0.25).max(0.0)
            + 0.8 * (traits.ambition - 0.5)
            + if state.playing_time < -0.4 { 0.6 } else { 0.0 }
            - if h > -0.5 { 0.9 * traits.loyalty } else { 0.0 }
            + if state.broken > 0.4 { 0.7 } else { 0.0 };
        let hazard = TRANSFER_HAZARD * libm::exp(exponent);
        if draw(draws::TRANSFER, day) < 1.0 - libm::exp(-hazard) {
            let request = Request { issue: Issue::Transfer, made: monday, closed: None, preceded, answered: None };
            requests.push(request);
        }
    }
}

/// Spec 04 §5.13's bounded execution effect: the shift, in skill z, that confidence `C`
/// puts on a player's composure, decisions, finishing, first touch and penalties at
/// kick-off, `0.10·C·(1 − 0.4·pressure)` within ±0.10 (at most 0.3 display points).
/// Players who handle pressure feel their confidence less.
pub fn exec_shift(confidence: f64, pressure: f64) -> f64 {
    (0.10 * confidence * (1.0 - 0.4 * pressure)).clamp(-0.10, 0.10)
}

fn baseline(traits: Traits, state: &State) -> f64 {
    0.15 * (traits.pressure - 0.5) * 2.0 + 0.10 * (2.0 * state.trust - 1.0) + 0.05 * state.playing_time
}

fn fade(state: &mut State, traits: Traits, from: SimInstant, to: SimInstant) {
    let days = (to.seconds() - from.seconds()) as f64 / DAY;
    if days <= 0.0 {
        return;
    }
    let base = baseline(traits, state);
    state.confidence = base + (state.confidence - base) * libm::exp2(-days / 21.0);
}

/// Spec 04 §5.13(c)'s confidence event for an appearance. Costly errors and being
/// dropped after a poor game wait for the events that mark them.
fn event(traits: Traits, game: &Match) -> f64 {
    let q = game.grade.map_or(0.0, |grade| ((grade - GRADE_MEAN) / GRADE_SD).clamp(-2.0, 2.0));
    let mut e = 0.18 * q + 0.06 * (game.points - game.expected) + if game.scored { 0.10 } else { 0.0 }
        - if game.hooked { 0.10 } else { 0.0 };
    if e < 0.0 && game.points == 0.0 {
        e *= 1.3 - 0.6 * traits.pressure;
    }
    e
}

fn weekly(
    state: &mut State,
    traits: Traits,
    matches: &[Match],
    monday: SimInstant,
    model: u8,
    promises: &[Promised],
) {
    // The matches are in kick-off order: take the six weeks before the Monday directly.
    let end = matches.partition_point(|game| game.kickoff <= monday);
    let from = matches[..end].partition_point(|game| {
        ((monday.seconds() - game.kickoff.seconds()) as f64 / DAY) >= WINDOW_DAYS
    });
    let window: Vec<(f64, &Match)> = matches[from..end]
        .iter()
        .map(|game| ((monday.seconds() - game.kickoff.seconds()) as f64 / DAY, game))
        .filter(|&(age, _)| age < WINDOW_DAYS)
        .collect();
    let weight = |age: f64| libm::exp(-age / AGE_WEIGHT_DAYS);
    let available: f64 = window.iter().filter(|(_, g)| g.available).map(|&(age, _)| 90.0 * weight(age)).sum();
    if available > 0.0 {
        let played: f64 = window.iter().filter(|(_, g)| g.available)
            .map(|&(age, g)| f64::from(g.minutes.min(90)) * weight(age))
            .sum();
        let share = played / available;
        let gap = share - state.expected;
        let slope = if model >= 2 { 1.0 / SPT_SCALE } else { 2.5 / 0.30 };
        let mut target = (libm::tanh(slope * gap) * if gap < 0.0 { 1.4 } else { 1.0 }).clamp(-1.0, 1.0);
        // An open promise softens a playing-time grievance while it stands (spec 04 §5.15).
        if model >= 3 && target < 0.0 && promises.iter().any(|p| p.standing == Standing::Open) {
            target *= 0.7;
        }
        state.playing_time += (target - state.playing_time) * (1.0 - libm::exp2(-7.0 / 21.0));
        state.share = Some(share);
    } else {
        // Injured or banned throughout: his expectation is on available minutes, so the
        // spell does not make him want more football.
        state.share = None;
    }
    state.results = if window.is_empty() {
        0.0
    } else {
        window.iter().map(|(_, g)| g.points - g.expected).sum::<f64>() / window.len() as f64
    };
    state.trust = 0.5 + (state.trust - 0.5) * libm::exp2(-7.0 / 120.0);
    if model >= 3 {
        state.broken *= libm::exp2(-7.0 / 365.0);
        state.trust = state.trust.min(trust_cap(state));
    }
    // Spec 04 §5.14: the factors that exist so far, each weighted for this player.
    let factors = [
        (1.0 * (0.6 + 0.8 * traits.ambition), state.playing_time),
        (0.9, 2.0 * state.trust - 1.0),
        (0.5, state.results.clamp(-1.0, 1.0)),
    ];
    let total: f64 = factors.iter().map(|(w, _)| w).sum();
    let target = factors.iter().map(|(w, f)| w * f).sum::<f64>() / total;
    state.happiness += (target - state.happiness) * 0.25;
}

/// The weekly review after `t` (morale model 3): the next Monday at midnight UTC, or `t`
/// itself if it is one.
pub fn next_monday(t: SimInstant) -> SimInstant {
    monday_after(t, 3)
}

/// The weekly review at or after `t`. Simulation time counts from 2000-01-01, a Saturday.
/// Models 1 and 2 counted as if from 1970-01-01, a Thursday, so their reviews fall on
/// Wednesdays; they keep that, so their careers replay unchanged. From model 3 reviews are
/// on Mondays.
fn monday_after(t: SimInstant, model: u8) -> SimInstant {
    let offset = if model >= 3 { 5 } else { 3 };
    let days = t.seconds().div_euclid(86_400);
    let monday = days - (days + offset).rem_euclid(7);
    let next = if monday * 86_400 < t.seconds() { monday + 7 } else { monday };
    SimInstant::from_seconds(next * 86_400)
}

#[cfg(test)]
mod tests {
    use super::*;

    const TRAITS: Traits =
        Traits { ambition: 0.5, loyalty: 0.5, pressure: 0.5, professionalism: 0.5, temperament: 0.5 };

    fn games(minutes: impl Fn(usize) -> u16, available: impl Fn(usize) -> bool, n: usize) -> Vec<Match> {
        (0..n)
            .map(|k| Match {
                kickoff: SimInstant::from_seconds((10 + 7 * k as i64) * 86_400 + 54_000),
                available: available(k),
                minutes: minutes(k),
                started: minutes(k) >= 60,
                hooked: false,
                scored: false,
                grade: (minutes(k) >= 30).then_some(GRADE_MEAN),
                points: 1.0,
                expected: 1.0,
                cup: false,
            })
            .collect()
    }

    #[test]
    fn playing_time_follows_the_role_and_ignores_injury() {
        let start = SimInstant::from_seconds(0);
        let end = SimInstant::from_seconds(200 * 86_400);
        let starter = games(|_| 90, |_| true, 25);
        let benched = games(|_| 0, |_| true, 25);
        let injured = games(|_| 0, |_| false, 25);
        let key = |m: &[Match]| run(TRAITS, false, false, Role::Key, m, start, end);
        assert!(key(&starter).playing_time > 0.3, "{:?}", key(&starter));
        assert!(key(&benched).playing_time < -0.9);
        // Out injured: no grievance about minutes.
        assert_eq!(key(&injured).playing_time, 0.0);
        // A backup content with a half every fourth match.
        let backup = run(TRAITS, false, false, Role::Backup, &games(|k| if k % 4 == 0 { 45 } else { 0 }, |_| true, 25), start, end);
        assert!(backup.playing_time.abs() < 0.4, "{backup:?}");
        // Losing minutes hurts more than gaining them pleases: 0.07 under and over the
        // league-only rotation share (0.27).
        let rotation_low = run(TRAITS, false, false, Role::Rotation, &games(|_| 18, |_| true, 25), start, end);
        let rotation_high = run(TRAITS, false, false, Role::Rotation, &games(|_| 31, |_| true, 25), start, end);
        assert!(-rotation_low.playing_time > rotation_high.playing_time);
        // An unhappy benched player is unhappier overall.
        assert!(key(&benched).happiness < key(&starter).happiness);
    }

    #[test]
    fn confidence_moves_with_performances_and_fades() {
        let start = SimInstant::from_seconds(0);
        let good = |k: usize| Match { grade: Some(GRADE_MEAN + 2.0 * GRADE_SD), scored: k % 2 == 0, points: 3.0, ..games(|_| 90, |_| true, 30)[k] };
        let poor = |k: usize| Match { grade: Some(GRADE_MEAN - 2.0 * GRADE_SD), points: 0.0, ..games(|_| 90, |_| true, 30)[k] };
        let run_of = |f: &dyn Fn(usize) -> Match, n: usize, days: i64| {
            let matches: Vec<Match> = (0..n).map(f).collect();
            run(TRAITS, false, false, Role::Key, &matches, start, SimInstant::from_seconds(days * 86_400))
        };
        let high = run_of(&good, 6, 50);
        let low = run_of(&poor, 6, 50);
        assert!(high.confidence > 0.4 && low.confidence < -0.4, "{high:?} {low:?}");
        assert!(high.confidence <= 1.0 && low.confidence >= -1.0);
        // Three months after the run ends it has faded most of the way back.
        let later = run_of(&good, 6, 140);
        assert!(later.confidence < 0.4 * high.confidence, "{later:?}");
    }

    #[test]
    fn favourites_expect_more_points() {
        let equal_home = expected_points(0.0, 0.0, true);
        // The engine's home sides take 1.53 points a game over 20 generated seasons.
        assert!((equal_home - 1.54).abs() < 0.02, "{equal_home}");
        assert!(expected_points(0.7, 0.0, false) > 1.75);
        assert!(expected_points(-1.4, 0.0, false) < 0.6);
    }

    /// Model 2: a first-teamer dropped for good asks about his role once his grievance has
    /// lasted, and only once while it stays open; it settles when he plays again. A
    /// contented player makes no role request, and model 1 makes none at all.
    #[test]
    fn a_dropped_player_asks_about_his_role_once() {
        let start = SimInstant::from_seconds(0);
        let end = SimInstant::from_seconds(220 * 86_400);
        let always = |_: u16, _: i64| 0.0;
        let role_requests = |matches: &[Match], model: u8, at: SimInstant| {
            replay(TRAITS, false, false, Role::FirstTeam, matches, start, at, model, &[], &[], &|_| false, &always)
                .requests
                .into_iter()
                .filter(|r| r.issue == Issue::Role)
                .collect::<Vec<_>>()
        };
        let dropped = games(|k| if k < 8 { 90 } else { 0 }, |_| true, 30);
        let asked = role_requests(&dropped, 2, end);
        assert_eq!(asked.len(), 1, "{asked:?}");
        assert!(asked[0].preceded);
        assert!(asked[0].made.seconds() > 8 * 7 * 86_400);
        assert!(role_requests(&dropped, 1, end).is_empty());
        assert!(role_requests(&games(|_| 90, |_| true, 30), 2, end).is_empty());
        // Back in the side after twenty matches: the request settles.
        let recalled = games(|k| if !(8..20).contains(&k) { 90 } else { 0 }, |_| true, 30);
        let settled = role_requests(&recalled, 2, end);
        assert!(matches!(settled[0].closed, Some((_, Closed::Settled))), "{settled:?}");
    }

    /// The transfer hazard rises with unhappiness: with the same draws, a player stuck on
    /// the bench asks to leave more often than one in the side.
    #[test]
    fn unhappy_players_ask_to_leave_more_often() {
        let start = SimInstant::from_seconds(0);
        let end = SimInstant::from_seconds(220 * 86_400);
        let count = |minutes: u16| -> usize {
            (0..4_000_u64)
                .map(|seed| {
                    let draw = |kind: u16, day: i64| {
                        let key = (seed << 20) ^ (u64::from(kind) << 40) ^ day as u64;
                        let mut x = key ^ 0x9E37_79B9_7F4A_7C15;
                        x ^= x >> 33;
                        x = x.wrapping_mul(0xff51_afd7_ed55_8ccd);
                        x ^= x >> 33;
                        (x >> 11) as f64 / (1_u64 << 53) as f64
                    };
                    let matches = games(|_| minutes, |_| true, 30);
                    replay(TRAITS, false, false, Role::Key, &matches, start, end, 2, &[], &[], &|_| false, &draw)
                        .requests
                        .iter()
                        .filter(|r| r.issue == Issue::Transfer)
                        .count()
                })
                .sum()
        };
        let (benched, playing) = (count(0), count(90));
        // About 85 against 40 over 4,000 seasons.
        assert!(2 * benched > 3 * playing.max(1), "benched {benched}, playing {playing}");
    }

    #[test]
    fn reviews_are_on_mondays_from_model_3() {
        // 2026-08-17 is a Monday: 9,725 days after 2000-01-01, the simulation's epoch.
        let monday = SimInstant::from_seconds(9_725 * 86_400);
        assert!(monday.to_string().starts_with("2026-08-17"), "{monday}");
        assert_eq!(monday_after(monday, 3), monday);
        let later = SimInstant::from_seconds(monday.seconds() + 1);
        assert_eq!(monday_after(later, 3).seconds(), monday.seconds() + 7 * 86_400);
        // Models 1 and 2 keep their Wednesday reviews.
        let wednesday = SimInstant::from_seconds(9_727 * 86_400);
        assert!(wednesday.to_string().starts_with("2026-08-19"), "{wednesday}");
        assert_eq!(monday_after(later, 2), wednesday);
    }

    /// Draws with no hidden luck in a conversation (a Box-Muller angle of π/2) and no
    /// requests.
    fn calm(kind: u16, _day: i64) -> f64 {
        if kind % 2 == 0 { 0.25 } else { 0.5 }
    }

    #[test]
    fn a_talk_lands_at_the_next_review() {
        let start = SimInstant::from_seconds(0);
        let benched = games(|_| 0, |_| true, 20);
        let at = SimInstant::from_seconds(80 * 86_400 + 3_600);
        let review = next_monday(at);
        let talk = Talk { at, intent: Intent::Listen, tone: Tone::Gentle, promise: None, topic: None, over_budget: false };
        let replay_to = |end: SimInstant, talks: &[Talk]| {
            replay(TRAITS, false, false, Role::Key, &benched, start, end, 3, talks, &[], &|_| false, &calm)
        };
        let before = replay_to(SimInstant::from_seconds(review.seconds() - 1), &[talk]);
        assert!(before.heard.is_empty());
        let (heard, unheard) = (replay_to(review, &[talk]), replay_to(review, &[]));
        assert_eq!(heard.heard.len(), 1);
        assert_eq!(heard.heard[0].landed, review);
        assert_eq!(heard.heard[0].topic, Topic::PlayingTime);
        assert!(heard.heard[0].effect.quality > 0.0, "{:?}", heard.heard[0]);
        assert!(heard.state.playing_time > unheard.state.playing_time);
        // Past the weekly budget it lands at ×0.3.
        let spent = replay_to(review, &[Talk { over_budget: true, ..talk }]);
        let ratio = spent.heard[0].effect.quality / heard.heard[0].effect.quality;
        assert!((ratio - 0.3).abs() < 1e-9, "{ratio}");
        // A topic saved with the talk is the one it is heard under.
        let general = Talk { topic: Some(Topic::General), ..talk };
        assert_eq!(replay_to(review, &[general]).heard[0].topic, Topic::General);
    }

    #[test]
    fn promises_are_kept_or_broken_by_the_starts() {
        let start = SimInstant::from_seconds(0);
        let made = SimInstant::from_seconds(80 * 86_400);
        let promise = Promise::Starts { starts: 2, matches: 3 };
        let talk = Talk {
            at: made, intent: Intent::Promise, tone: Tone::Direct, promise: Some(promise), topic: None,
            over_budget: false,
        };
        let end = SimInstant::from_seconds(150 * 86_400);
        let after = |minutes: u16| move |k: usize| if 10 + 7 * k as i64 > 80 { minutes } else { 0 };
        let run_with = |matches: &[Match]| {
            replay(TRAITS, false, false, Role::Key, matches, start, end, 3, &[talk], &[], &|_| false, &calm)
        };
        let kept = run_with(&games(after(90), |_| true, 20));
        let broken = run_with(&games(after(0), |_| true, 20));
        assert!(matches!(kept.promises[0].standing, Standing::Kept(_)), "{:?}", kept.promises);
        assert_eq!((kept.promises[0].seen, kept.promises[0].started), (2, 2));
        assert!(matches!(broken.promises[0].standing, Standing::Broken(_)), "{:?}", broken.promises);
        assert_eq!(broken.promises[0].seen, 2);
        assert!(broken.state.broken > 0.0 && kept.state.broken == 0.0);
        assert!(kept.state.trust > broken.state.trust + 0.1, "{} {}", kept.state.trust, broken.state.trust);
        assert!(broken.state.trust <= trust_cap(&broken.state));
        // Matches he is unavailable for do not count against it.
        let injured = run_with(&games(after(0), |k| 10 + 7 * k as i64 <= 80, 20));
        assert_eq!(injured.promises[0].standing, Standing::Open);
    }
}
