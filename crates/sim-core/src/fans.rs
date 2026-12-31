//! What a club's supporters make of it (spec 10 §5.7 and §5.8, planning/m9-fans-plan.md).
//! Pure arithmetic; `world::fans` reads what happened.
//!
//! Three kinds of supporter follow each club: season ticket holders, who remember; casual
//! ones, who don't; and the organised groups. Each has a mood, a bounded sum of what moves
//! it, and a grievance, which only prices and owners feed. So no run of wins can cancel
//! an anger about the price of a ticket: results are nowhere in it.
//!
//! A protest is a ladder. Each Monday the angriest of the three asks for a level, and the
//! club goes up one rung at a time, after long enough on the last, or down again.

use serde::Serialize;

use crate::fmath::sigmoid;

/// Who feels it.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Segment {
    Holders,
    Casual,
    Organised,
}

impl Segment {
    pub const ALL: [Segment; 3] = [Segment::Holders, Segment::Casual, Segment::Organised];
}

/// What moves a mood.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Driver {
    /// Points against what was expected of the side.
    Results,
    /// Derbies won and lost.
    Rivals,
    /// Money spent on players and taken for them.
    Signings,
    /// What a ticket costs against what they are used to.
    Prices,
    /// The owner: a sale, and administration.
    Owner,
    /// Trophies, promotions and relegations.
    Honours,
    /// What the manager tells the press.
    Press,
}

pub const DRIVERS: [Driver; 7] =
    [Driver::Results, Driver::Rivals, Driver::Signings, Driver::Prices, Driver::Owner, Driver::Honours, Driver::Press];

/// How much each driver weighs with holders, casuals and the organised (spec 10 §5.7's table;
/// honours are not in it, and take what results do less what a season of them has had; what the
/// manager says comes already weighed, `crate::press`).
const WEIGHTS: [[f64; 7]; 3] = [
    [0.45, 0.15, 0.10, 0.30, 0.25, 0.30, 1.0],
    [0.55, 0.10, 0.35, 0.10, 0.05, 0.35, 1.0],
    [0.30, 0.30, 0.05, 0.20, 0.35, 0.25, 1.0],
];
/// How far one match moves the results' part (spec 10 §5.7's `α_r`).
const LEARNS: [f64; 3] = [0.22, 0.35, 0.30];
/// How prices and owners feed grievance (its `gw`).
const PRICED: [f64; 3] = [1.0, 0.25, 0.6];
const OWNED: [f64; 3] = [0.9, 0.2, 1.0];
/// Half-lives in days: rivals, signings, the owner and honours (the last a *prior*).
const RIVALS_LAST: f64 = 730.0;
const SIGNINGS_LAST: f64 = 30.0;
const OWNER_LASTS: f64 = 730.0;
const HONOURS_LAST: f64 = 365.0;
/// A quote is forgotten as fast as a poor game is (*prior*).
const QUOTES_LAST: f64 = 21.0;
/// A derby won, and how much more one lost hurts. Spec 10's `0.25 + 0.5·heat` at the 0.3
/// that keeps a derby won under its cap of 0.35 on the mood.
const DERBY: f64 = 0.40;
const LOSS: f64 = 1.4;
/// Spec 10 has 2.2 and asks two things of it: that a rise of 12% leaves holders at a
/// grievance of 0.45, and one of 15% at about 0.5. 2.2 gives 0.30 and 0.38. 3.68 gives the
/// first exactly and 0.55 for the second.
const DEAR: f64 = 3.68;
/// A rise past this in one year is a shock of its own, felt this much.
const SHOCK: (f64, f64) = (0.05, 0.8);
/// How much of the way from the old price to the new one people come in a year (a *prior*).
/// Without it one rise would be held against a club for thirty years.
const USED_TO: f64 = 0.25;
/// Money worth this share of a year's income is as big as a signing gets, and its impulse;
/// a player sold for the same hurts a little less (*priors*).
const SPLASH: f64 = 0.25;
const SIGNED: f64 = 0.25;
const SOLD: f64 = 0.15;

/// The honours of a season.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Honour {
    Title,
    Cup,
    Promoted,
    Relegated,
}

impl Honour {
    /// (*Priors.*)
    fn worth(self) -> f64 {
        match self {
            Honour::Title => 0.8,
            Honour::Cup => 0.5,
            Honour::Promoted => 0.6,
            Honour::Relegated => -0.8,
        }
    }
}

/// What an owner did.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Conduct {
    /// Somebody new has the club.
    Bought,
    /// A sale came to nothing.
    Failed,
    /// The club is in administration.
    Broke,
}

impl Conduct {
    /// (*Priors.*) A failed company is past what most owners are ever blamed for.
    fn worth(self) -> f64 {
        match self {
            Conduct::Bought => 0.30,
            Conduct::Failed => -0.15,
            Conduct::Broke => -0.70,
        }
    }
}

/// Something the supporters saw, on a day.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Event {
    Match { points: f64, expected: f64, derby: bool },
    /// Fees paid and taken, as shares of a year's income.
    Bought(f64),
    Sold(f64),
    Honour(Honour),
    /// A new season's prices over the last one's: season tickets and at the gate.
    Prices { season: f64, gate: f64 },
    Owner(Conduct),
    /// What the manager told the press in a week, to each kind.
    Said([f64; 3]),
}

impl Event {
    /// Whether it is what a protest starts from.
    fn is_provocation(self) -> bool {
        match self {
            Event::Prices { season, gate } => season.max(gate) > 1.0,
            Event::Owner(conduct) => conduct.worth() < 0.0,
            _ => false,
        }
    }
}

/// What moves the three moods on one day, each from -1 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct State {
    results: [f64; 3],
    rivals: f64,
    signings: f64,
    owner: f64,
    honours: f64,
    said: [f64; 3],
    /// The log of each price over what people are used to, and this year's shock.
    dear: [f64; 2],
    shock: [f64; 2],
    /// The days it was last moved to.
    day: i64,
}

fn bounded(v: f64) -> f64 {
    v.clamp(-1.0, 1.0)
}

fn left(days: f64, half: f64) -> f64 {
    libm::exp(-std::f64::consts::LN_2 * days / half)
}

impl State {
    pub fn new(day: i64) -> Self {
        Self { day, ..Self::default() }
    }

    /// Let time pass until `day`.
    pub fn wait(&mut self, day: i64) {
        let days = (day - self.day).max(0) as f64;
        self.rivals *= left(days, RIVALS_LAST);
        self.signings *= left(days, SIGNINGS_LAST);
        self.owner *= left(days, OWNER_LASTS);
        self.honours *= left(days, HONOURS_LAST);
        self.said = self.said.map(|x| x * left(days, QUOTES_LAST));
        self.day = self.day.max(day);
    }

    pub fn see(&mut self, event: Event) {
        match event {
            Event::Match { points, expected, derby } => {
                let gap = bounded((points - expected) / 2.0);
                for (was, learns) in self.results.iter_mut().zip(LEARNS) {
                    *was += learns * (gap - *was);
                }
                if derby && points != 1.0 {
                    self.rivals = bounded(self.rivals + if points > 1.0 { DERBY } else { -LOSS * DERBY });
                }
            }
            Event::Bought(share) => self.signings = bounded(self.signings + SIGNED * (share / SPLASH).clamp(0.0, 1.0)),
            Event::Sold(share) => self.signings = bounded(self.signings - SOLD * (share / SPLASH).clamp(0.0, 1.0)),
            Event::Honour(honour) => self.honours = bounded(self.honours + honour.worth()),
            Event::Owner(conduct) => self.owner = bounded(self.owner + conduct.worth()),
            Event::Said(to) => self.said = std::array::from_fn(|k| bounded(self.said[k] + to[k])),
            Event::Prices { season, gate } => {
                for (k, now) in [season, gate].into_iter().enumerate() {
                    self.dear[k] = (1.0 - USED_TO) * self.dear[k] + libm::log(now);
                    self.shock[k] = SHOCK.1 * (now - 1.0 - SHOCK.0).max(0.0);
                }
            }
        }
    }

    /// What tickets do to `of`, who pays for a season or for a match.
    fn price(&self, of: Segment) -> f64 {
        let k = usize::from(of == Segment::Casual);
        bounded(-libm::tanh(DEAR * self.dear[k]) - self.shock[k])
    }

    /// Each driver as `of` feels it, in `DRIVERS`' order.
    pub fn felt(&self, of: Segment) -> [f64; 7] {
        [self.results[of as usize], self.rivals, self.signings, self.price(of), self.owner, self.honours, self.said[of as usize]]
    }

    /// What each adds to `of`'s mood before it is bounded.
    pub fn parts(&self, of: Segment) -> [f64; 7] {
        let (felt, weights) = (self.felt(of), WEIGHTS[of as usize]);
        std::array::from_fn(|k| felt[k] * weights[k])
    }

    /// From -1 to 1.
    pub fn mood(&self, of: Segment) -> f64 {
        libm::tanh(self.parts(of).iter().sum())
    }

    /// From 0 to 1, and nothing in it is a result.
    pub fn grievance(&self, of: Segment) -> f64 {
        ((-self.price(of)).max(0.0) * PRICED[of as usize] + (-self.owner).max(0.0) * OWNED[of as usize]).min(1.0)
    }
}

/// Who a protest is aimed at.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Target {
    /// Prices are the board's.
    Board,
    Owner,
    Manager,
}

/// How far a protest has gone: 0 none, 1 banners and chants, 2 a march or a walkout, 3
/// disruption, 4 a blockade.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Protest {
    pub level: u8,
    pub target: Option<Target>,
    /// The day it reached this level.
    #[serde(skip)]
    pub since: i64,
}

/// Where each kind starts to think of protesting (spec 10 §5.8's `g0`).
const STARTS: [f64; 3] = [0.40, 0.80, 0.30];
/// How steeply a grievance turns into a protest. Spec 10 has 4, and its organisation on
/// top of that puts half the clubs of a contented country out with banners. At 6, about a
/// usual club's organisation, a club with no grievance never asks for a rung.
const STEEP: f64 = 6.0;
const ORGANISED: f64 = 1.5;
const USUAL: f64 = 0.55;
const TRIGGER: f64 = 0.5;
/// How much a happy crowd takes the edge off it.
const SOFTENS: f64 = 0.35;
/// The propensity that asks for each rung, and the days at a rung before the next.
const ASKS: [f64; 4] = [0.35, 0.55, 0.72, 0.87];
const DWELL: [i64; 4] = [0, 7, 21, 28];
const COOLS: i64 = 14;
/// A price or an owner's act is news for this long.
const NEWS: i64 = 10;
/// How low holders must be, on results, to call for the manager, and to walk out over him.
const CALLS: [f64; 2] = [-0.30, -0.45];

/// How organised a club's supporters are, from a draw in 0 to 1: 0.2 to 0.9 (spec 10 §5.8).
pub fn organisation(draw: f64) -> f64 {
    0.2 + 0.7 * draw
}

/// How ready `of` are to protest, from 0 to 1.
pub fn propensity(state: &State, of: Segment, organisation: f64, news: bool) -> f64 {
    sigmoid(
        STEEP * (state.grievance(of) - STARTS[of as usize]) + ORGANISED * (organisation - USUAL)
            + if news { TRIGGER } else { 0.0 } - SOFTENS * state.mood(of).max(0.0),
    )
}

/// The rung a propensity asks for.
pub fn asks(propensity: f64) -> u8 {
    ASKS.iter().filter(|&&least| propensity >= least).count() as u8
}

/// A Monday: the state of the crowd, and the protest after it was looked at.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Week {
    pub day: i64,
    pub state: State,
    pub protest: Protest,
}

/// Look at a protest on `day`: the angriest of the three asks for a rung, and it goes up or
/// down one at a time. `draw`, in 0 to 1, says whether a week that could go up does.
pub fn look(protest: Protest, state: &State, organisation: f64, news: bool, day: i64, draw: f64) -> Protest {
    // A call for the manager is no grievance and stands on no ladder.
    let laddered = if protest.target == Some(Target::Manager) { Protest::default() } else { protest };
    let ready = Segment::ALL.map(|of| propensity(state, of, organisation, news)).into_iter().fold(0.0, f64::max);
    let (asked, on) = (asks(ready), day - laddered.since);
    let level = if asked > laddered.level && (on >= DWELL[usize::from(laddered.level)] || news) && draw < ready {
        laddered.level + 1
    } else if asked < laddered.level && on >= COOLS {
        laddered.level - 1
    } else {
        laddered.level
    };
    let since = |level: u8, target| if protest.level == level && protest.target == target { protest.since } else { day };
    if level > 0 {
        let owner = -state.owner * OWNED[0] >= -state.price(Segment::Holders) * PRICED[0];
        let target = Some(if owner { Target::Owner } else { Target::Board });
        // The rung's days count whatever it is aimed at.
        let since = if level == laddered.level { laddered.since } else { day };
        return Protest { level, target, since };
    }
    let (mood, parts) = (state.mood(Segment::Holders), state.parts(Segment::Holders));
    let results = parts[0] < 0.0 && parts.iter().all(|&p| p >= parts[0]);
    let calls = if results { CALLS.iter().filter(|&&low| mood < low).count() as u8 } else { 0 };
    let target = (calls > 0).then_some(Target::Manager);
    Protest { level: calls, target, since: since(calls, target) }
}

/// Follow a club from `from` to `today`, over what happened (in order of days) and every
/// Monday in `mondays`: the protest as each Monday left it, and how things stand today. A
/// Monday's look is in the morning, so what happens that day counts the next week. `draw` is
/// by the day.
pub fn follow(
    organisation: f64, (from, today): (i64, i64), events: &[(i64, Event)], mondays: &[i64], draw: impl Fn(i64) -> f64,
) -> (Vec<Week>, State) {
    let (mut state, mut protest, mut news) = (State::new(from), Protest { since: from, ..Protest::default() }, i64::MIN);
    let mut events = events.iter().peekable();
    let mut live = |state: &mut State, news: &mut i64, before: i64| {
        while let Some(&(day, event)) = events.next_if(|(day, _)| *day < before) {
            state.wait(day);
            state.see(event);
            if event.is_provocation() {
                *news = day;
            }
        }
    };
    let weeks = mondays.iter().map(|&monday| {
        live(&mut state, &mut news, monday);
        state.wait(monday);
        protest = look(protest, &state, organisation, monday.saturating_sub(news) <= NEWS, monday, draw(monday));
        Week { day: monday, state, protest }
    }).collect();
    live(&mut state, &mut news, today + 1);
    state.wait(today);
    (weeks, state)
}

/// A mood in a word, in five steps.
pub fn word(mood: f64) -> &'static str {
    match mood {
        m if m < -0.45 => "angry",
        m if m < -0.15 => "unhappy",
        m if m <= 0.15 => "calm",
        m if m <= 0.45 => "happy",
        _ => "thrilled",
    }
}

#[cfg(test)]
mod tests;
