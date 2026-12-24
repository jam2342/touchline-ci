//! Ideas that spread between clubs (spec 03 §5.11-§5.15, `planning/m6-ideas-plan.md`): how a
//! club weighs what an idea has brought, whether it takes it up, and how it readies itself
//! against the clubs that use it. Pure arithmetic and draws: `world::ideas` supplies the
//! matches and the managers.
//!
//! Nothing here touches a match's odds. A club decides how often it uses an idea and how
//! often its answer to one is in place, and the engine plays the football that follows
//! (`v2::ideas`).
//!
//! Spreads and worths are measured on the engine (`v2::ideas::diag_idea_values` and
//! `diag_idea_matches`). The rest are spec 03's *priors* unless they say otherwise.

use serde::{Deserialize, Serialize};

use crate::TeamId;
use crate::rng::WorldRng;
use crate::v2::ideas::Idea;

/// The ideas model new careers get with `--ideas`.
pub const MODEL: u8 = 1;

const SUB_IDEAS: u16 = 0x0302;
/// Draw kinds under `SUB_IDEAS`: whether a club tries an idea at a review, and the week of
/// the four it reviews in.
const ADOPT: u16 = 1;
const TURN: u16 = 2;

/// A club reviews its ideas every fourth Monday (§5.13).
pub const REVIEW_WEEKS: i64 = 4;
/// Half of what a match showed is forgotten in a year of weeks.
const MEMORY_WEEKS: f64 = 52.0;
/// How much a club learns from the others: those of its own division, and the rest of its
/// country (§5.11's same league and scouted outsiders).
pub const PEERS: [f64; 2] = [0.55, 0.15];
/// The share a new idea starts at, the most a club goes to and what it drops to when the
/// idea stops paying, in percent; a share moves `STEP` a review (§5.13).
const TRIAL: u8 = 30;
const FULL: u8 = 90;
const LITTLE: u8 = 10;
const STEP: u8 = 20;
/// Reviews that settle a stage: good ones to keep an idea, bad ones to cut it back, and bad
/// ones to drop it.
const GOOD: u8 = 2;
const BAD: u8 = 2;
const DROP: u8 = 3;
/// How long a club leaves alone an idea it has dropped.
const REST_WEEKS: i64 = 26;

/// An idea's numbers.
#[derive(Clone, Copy, Debug)]
pub struct Family {
    /// The spread of one moment's worth, in expected goals.
    pub spread: f64,
    /// The spread of what such ideas are really worth, before anyone has seen them tried.
    pub prior: f64,
    /// What a used moment costs that its next twenty seconds do not show: the ball given
    /// away by a long throw, the legs a press takes. Measured.
    pub cost: f64,
    /// The least a moment must bring, all costs counted, for the idea to be worth its hours
    /// on the training ground (*prior*): below what it brings unanswered, above what is left
    /// of it once the answer is rehearsed.
    pub least: f64,
    /// Uses a club wants to see before it judges its own trial.
    pub enough: f64,
    /// The moments without the idea that a club borrows from its division, as the measure
    /// of what it would have had anyway. A throw is worth much the same to anyone. What a
    /// lost ball costs depends on the side and how high it plays, so there a club is only
    /// ever measured against itself.
    pub borrowed: f64,
    /// §5.13's `b0`: how readily clubs try an idea of the kind.
    pub ready: f64,
}

/// Measured over 22,800 sides' matches a figure: a long throw brings 0.0148 expected goals
/// more than a short one over twenty seconds, 0.0117 over two minutes and more, and against a
/// rehearsed guard 0.0105 and 0.0057. A counter-press brings 0.0012 and 0.0007 against
/// rehearsed outlets, and over whole matches, legs counted, 0.0007 and 0.0001.
pub fn family(idea: Idea) -> Family {
    match idea {
        Idea::LongThrow => Family {
            spread: 0.070, prior: 0.020, cost: 0.004, least: 0.008, enough: 3.0, borrowed: 200.0,
            ready: -2.0,
        },
        Idea::CounterPress => Family {
            spread: 0.045, prior: 0.001, cost: 0.0005, least: 0.0003, enough: 40.0,
            borrowed: 0.0, ready: -3.0,
        },
    }
}

/// What one side did with one idea in one match, saved with it.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(default)]
pub struct Tally {
    /// Moments the idea was used in, and moments it could have been.
    pub used: u16,
    pub not: u16,
    /// Their net expected goals over the next twenty seconds, in thousandths.
    pub gain: i32,
    pub usual: i32,
    /// Moments of use the other side had its answer ready for.
    pub met: u16,
    /// How well the eleven suited the idea, from −100 to 100.
    pub fit: i8,
}

/// What a club has seen of an idea in its own matches, each week counting less than the next.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Seen {
    pub used: f64,
    pub not: f64,
    pub gain: f64,
    pub usual: f64,
    pub met: f64,
    pub matches: f64,
    pub fit: f64,
}

impl Seen {
    pub fn add(&mut self, tally: Tally) {
        self.used += f64::from(tally.used);
        self.not += f64::from(tally.not);
        self.gain += f64::from(tally.gain) / 1000.0;
        self.usual += f64::from(tally.usual) / 1000.0;
        self.met += f64::from(tally.met);
        self.matches += 1.0;
        self.fit += f64::from(tally.fit) / 100.0;
    }

    /// A week goes by.
    pub fn fade(&mut self) {
        let keep = libm::pow(0.5, 1.0 / MEMORY_WEEKS);
        for value in [
            &mut self.used, &mut self.not, &mut self.gain, &mut self.usual, &mut self.met,
            &mut self.matches, &mut self.fit,
        ] {
            *value *= keep;
        }
    }

    pub fn join(&mut self, other: &Self) {
        self.used += other.used;
        self.not += other.not;
        self.gain += other.gain;
        self.usual += other.usual;
        self.met += other.met;
        self.matches += other.matches;
        self.fit += other.fit;
    }

    /// The share of the moments that saw the idea used.
    pub fn share(&self) -> f64 {
        if self.used + self.not > 0.0 { self.used / (self.used + self.not) } else { 0.0 }
    }

    /// How well the club's elevens have suited the idea, from −1 to 1.
    pub fn suits(&self) -> f64 {
        if self.matches > 0.0 { self.fit / self.matches } else { 0.0 }
    }

    /// What a used moment brought over an unused one, less what it takes out of the legs, and
    /// how many moments of evidence the comparison is worth: `n·m/(n + m)`, as for any
    /// difference of two means. The unused side borrows moments at the division's usual rate,
    /// so a club that always uses the idea still has a measure.
    pub fn compared(&self, usual: f64, idea: Idea) -> (f64, f64) {
        let family = family(idea);
        let without = self.not + family.borrowed;
        if self.used <= 0.0 || without <= 0.0 {
            return (0.0, 0.0);
        }
        let base = (self.usual + family.borrowed * usual) / without;
        let gain = self.gain / self.used - base - family.cost;
        (gain, self.used * without / (self.used + without))
    }
}

/// A belief about what an idea's moment is worth, and how sure it is (§5.11).
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Belief {
    pub worth: f64,
    pub error: f64,
}

/// §5.11's shrunk mean: evidence `(gain, moments)` pooled at its weights against a prior of
/// nothing, worth `(spread/prior)²` moments.
pub fn belief(idea: Idea, evidence: impl Iterator<Item = (f64, f64, f64)>) -> Belief {
    let family = family(idea);
    let prior = (family.spread / family.prior).powi(2);
    let (mut sum, mut moments) = (0.0, 0.0);
    for (weight, gain, n) in evidence {
        sum += weight * n * gain;
        moments += weight * n;
    }
    Belief {
        worth: sum / (moments + prior),
        error: family.spread / (moments + prior).sqrt(),
    }
}

impl Belief {
    /// §5.11's evidence gate: worth its hours, and by more than its own error.
    pub fn convinces(&self, idea: Idea) -> bool {
        self.worth >= family(idea).least && self.worth >= self.error
    }
}

/// Where a club stands with an idea.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Stage {
    /// It knows of the idea and does not use it.
    #[default]
    Aware,
    /// It is trying it.
    Trial,
    Regular,
    /// It has cut it back.
    Occasional,
    /// It has dropped it.
    Dormant,
}

/// One club and one idea.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Standing {
    pub stage: Stage,
    /// How often it uses the idea when it could, in percent.
    pub share: u8,
    /// Uses since its last review, each counted once.
    pub fresh: f64,
    pub good: u8,
    pub bad: u8,
    /// The Monday (`week`) it came to this stage.
    pub since: i64,
}

/// What a club weighs at a review (§5.13), each from −1 to 1 but the last two, from 0 to 1.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Case {
    pub own: f64,
    pub peers: f64,
    pub fit: f64,
    pub philosophy: f64,
    /// How well somebody at the club knows the idea.
    pub sponsor: f64,
    pub upheaval: f64,
}

/// An evidence term of `Case`: a belief against twice what the idea needs.
pub fn weighed(belief: Belief, idea: Idea) -> f64 {
    (belief.worth / (2.0 * family(idea).least)).clamp(-1.0, 1.0)
}

/// The chance that a club which may try an idea does at this review (§5.13).
pub fn tries(idea: Idea, case: &Case) -> f64 {
    let logit = family(idea).ready + 1.2 * case.own + 0.65 * case.peers + 0.9 * case.fit
        + 0.7 * case.philosophy + 0.8 * case.sponsor - 0.9 * case.upheaval;
    crate::fmath::sigmoid(logit)
}

impl Standing {
    /// An idea the club's manager has always used, or has brought with him.
    pub fn brought(&mut self, week: i64, settled: bool) {
        match self.stage {
            Stage::Trial | Stage::Regular => {}
            _ if settled => *self = Self::at(Stage::Regular, FULL, week),
            _ => *self = Self::at(Stage::Trial, TRIAL, week),
        }
    }

    fn at(stage: Stage, share: u8, week: i64) -> Self {
        Self { stage, share, since: week, ..Self::default() }
    }

    /// A review (§5.13's stage machine). `draw` is uniform, `belief` the club's own and its
    /// peers' evidence together. `sponsored` says its manager believes in the idea: he keeps
    /// it until he is shown that it does not pay, where another wants to see that it does.
    pub fn review(
        &mut self, idea: Idea, belief: Belief, case: &Case, sponsored: bool, week: i64, draw: f64,
    ) {
        let doubt = if sponsored { belief.error } else { 0.0 };
        let good = belief.worth + doubt >= family(idea).least;
        match self.stage {
            Stage::Aware => {
                if (belief.convinces(idea) || sponsored) && draw < tries(idea, case) {
                    *self = Self::at(Stage::Trial, TRIAL, week);
                }
            }
            Stage::Dormant => {
                if week - self.since >= REST_WEEKS {
                    *self = Self::at(Stage::Aware, 0, week);
                }
            }
            Stage::Trial | Stage::Regular | Stage::Occasional => {
                // Uses are counted once, and a review waits until there are enough.
                if self.fresh < family(idea).enough {
                    return;
                }
                self.fresh = 0.0;
                if good {
                    (self.good, self.bad) = (self.good.saturating_add(1), 0);
                } else {
                    (self.good, self.bad) = (0, self.bad.saturating_add(1));
                }
                match self.stage {
                    Stage::Regular => {
                        if self.bad >= BAD {
                            *self = Self { share: self.share, ..Self::at(Stage::Occasional, 0, week) };
                        }
                    }
                    _ if self.good >= GOOD => {
                        *self = Self { share: self.share, ..Self::at(Stage::Regular, 0, week) };
                    }
                    _ if self.bad >= DROP => {
                        *self = Self::at(Stage::Dormant, 0, week);
                    }
                    _ => {}
                }
                let aim = match self.stage {
                    Stage::Regular => FULL,
                    Stage::Occasional => LITTLE,
                    _ => return,
                };
                self.share = if aim > self.share {
                    aim.min(self.share + STEP)
                } else {
                    aim.max(self.share.saturating_sub(STEP))
                };
            }
        }
    }
}

/// The draw behind a club's answer at a review.
pub(crate) fn draw(rng: &WorldRng, team: TeamId, idea: Idea, week: i64) -> f64 {
    rng.stream(SUB_IDEAS, team.0, week as u64, ADOPT).unit(idea as u32)
}

/// Whether `week` is one of the club's review weeks. Clubs take their turns, so a division
/// never changes its mind on one Monday.
pub(crate) fn reviews(rng: &WorldRng, team: TeamId, week: i64) -> bool {
    let turn = (rng.stream(SUB_IDEAS, team.0, 0, TURN).unit(0) * REVIEW_WEEKS as f64) as i64;
    (week + turn).rem_euclid(REVIEW_WEEKS) == 0
}

/// How far a rehearsed answer has come, from 0 (never worked on) to 1. A week's work closes
/// `CLOSES` of what is left, and half of it is lost over `LAPSE_WEEKS` without any
/// (§5.15, with its matches as weeks).
pub fn rehearse(level: f64, worked: bool) -> f64 {
    const CLOSES: f64 = 0.20;
    const LAPSE_WEEKS: f64 = 8.0;
    if worked { level + CLOSES * (1.0 - level) } else { level * libm::pow(0.5, 1.0 / LAPSE_WEEKS) }
}

/// The chance that the answer is in place when it is needed: the side must see the idea
/// coming, which it does better for having watched more of it, and then do what it has
/// rehearsed (§5.15).
pub fn answers(level: f64, watched: f64) -> f64 {
    const SEES: f64 = 0.75;
    const RAW: f64 = 0.35;
    SEES * watched / (watched + 2.0) * (RAW + (1.0 - RAW) * level)
}

/// §5.15's read of a rival: the share of its moments it will use the idea in, from `used` of
/// `moments` matches' worth it has been watched for, against a mild prior of a quarter.
pub fn read(used: f64, not: f64) -> f64 {
    (1.0 + used) / (4.0 + used + not)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} against {b}");
    }

    /// Ten throws worth half a goal between them, against forty short ones worth 0.4 and two
    /// hundred borrowed at the division's 0.01: 0.05 − 0.01 on 10 · 240 / 250 moments, less
    /// the cost of a throw.
    #[test]
    fn a_comparison_is_the_difference_of_two_means() {
        let mut seen = Seen::default();
        seen.add(Tally { used: 10, not: 40, gain: 500, usual: 400, met: 4, fit: 50 });
        assert_eq!(family(Idea::LongThrow).borrowed, 200.0);
        let (gain, moments) = seen.compared(0.01, Idea::LongThrow);
        near(gain, 0.04 - family(Idea::LongThrow).cost);
        near(moments, 9.6);
        near(seen.share(), 0.2);
        near(seen.suits(), 0.5);
        // A press is measured against the club's own lost balls and nobody else's.
        let press = Seen { used: 30.0, not: 60.0, gain: 0.06, usual: 0.06, ..Seen::default() };
        let (gain, moments) = press.compared(9.0, Idea::CounterPress);
        near(gain, 0.001 - family(Idea::CounterPress).cost);
        near(moments, 20.0);
        assert_eq!(Seen { not: 0.0, ..press }.compared(9.0, Idea::CounterPress), (0.0, 0.0));
        assert_eq!(Seen::default().compared(0.3, Idea::LongThrow), (0.0, 0.0));
    }

    /// A year of Mondays leaves half of everything, and so the same means.
    #[test]
    fn a_year_halves_what_was_seen_and_keeps_its_means() {
        let mut seen = Seen::default();
        seen.add(Tally { used: 8, not: 24, gain: 320, usual: 240, met: 2, fit: -40 });
        let before = seen;
        (0..52).for_each(|_| seen.fade());
        near(seen.used, before.used / 2.0);
        near(seen.gain / seen.used, before.gain / before.used);
        near(seen.share(), before.share());
        near(seen.suits(), -0.4);
    }

    /// As many moments as the prior is worth pull a belief halfway to what they showed.
    #[test]
    fn a_belief_is_shrunk_by_the_prior() {
        for idea in Idea::ALL {
            let Family { spread, prior, .. } = family(idea);
            let k = (spread / prior).powi(2);
            let half = belief(idea, [(1.0, 0.04, k)].into_iter());
            near(half.worth, 0.02);
            near(half.error, prior / 2f64.sqrt());
            // Half the weight is half the moments, and nothing seen is the prior itself.
            let weighted = belief(idea, [(0.5, 0.04, 2.0 * k)].into_iter());
            near(weighted.worth, half.worth);
            let nothing = belief(idea, std::iter::empty());
            assert_eq!((nothing.worth, nothing.error), (0.0, prior));
        }
    }

    /// Clubs that believe what the arithmetic tells them are right on average, and wrong by
    /// as much as they say: over 40,000 ideas drawn from the prior and seen for `n` moments,
    /// `(truth − worth)/error` has mean 0 and variance 1. Both are held to four standard
    /// errors, `4/√N` and `4·√(2/N)`.
    #[test]
    fn beliefs_are_honest() {
        let rng = WorldRng::new(7);
        const N: u64 = 40_000;
        for idea in Idea::ALL {
            let Family { spread, prior, .. } = family(idea);
            let k = (spread / prior).powi(2);
            for n in [k / 8.0, k, 5.0 * k] {
                let (mut sum, mut square) = (0.0, 0.0);
                for i in 0..N {
                    let stream = rng.stream(0x7fff, i, n.to_bits(), idea as u16);
                    let truth = prior * normal(stream.unit(0), stream.unit(1));
                    let shown = truth + spread / n.sqrt() * normal(stream.unit(2), stream.unit(3));
                    let held = belief(idea, [(1.0, shown, n)].into_iter());
                    let z = (truth - held.worth) / held.error;
                    sum += z;
                    square += z * z;
                }
                let n = N as f64;
                assert!((sum / n).abs() < 4.0 / n.sqrt(), "{idea:?}: mean {}", sum / n);
                let spread = (square / n - 1.0).abs();
                assert!(spread < 4.0 * (2.0 / n).sqrt(), "{idea:?}: variance {}", square / n);
            }
        }
    }

    /// Box and Muller's normal from two uniforms.
    fn normal(a: f64, b: f64) -> f64 {
        (-2.0 * (1.0 - a).ln()).sqrt() * (std::f64::consts::TAU * b).cos()
    }

    /// The whole life of an idea at a club that nobody there believes in: tried, kept after
    /// two good reviews, raised by a step a review to the most, cut back after two bad ones,
    /// dropped after three more and thought of again half a year later.
    #[test]
    fn an_idea_is_tried_kept_cut_back_and_dropped() {
        let idea = Idea::LongThrow;
        let least = family(idea).least;
        let good = Belief { worth: 2.0 * least, error: least };
        let bad = Belief { worth: 0.5 * least, error: least };
        let case = Case::default();
        let mut club = Standing::default();
        let mut week = 0;
        let mut review = |club: &mut Standing, belief, fresh: f64, draw| {
            week += REVIEW_WEEKS;
            club.fresh += fresh;
            club.review(idea, belief, &case, false, week, draw);
            (club.stage, club.share)
        };
        let chance = tries(idea, &case);
        assert_eq!(review(&mut club, bad, 0.0, 0.0), (Stage::Aware, 0), "no evidence, no trial");
        assert_eq!(review(&mut club, good, 0.0, chance + 1e-9), (Stage::Aware, 0));
        assert_eq!(review(&mut club, good, 0.0, chance - 1e-9), (Stage::Trial, 30));
        // Too few uses settle nothing; the next review counts them with its own.
        let enough = family(idea).enough;
        assert_eq!(review(&mut club, good, enough / 2.0, 0.0), (Stage::Trial, 30));
        assert_eq!((club.good, club.fresh), (0, enough / 2.0));
        assert_eq!(review(&mut club, good, enough / 2.0, 0.0), (Stage::Trial, 30));
        assert_eq!((club.good, club.fresh), (1, 0.0));
        let shares = [50, 70, 90, 90];
        for share in shares {
            assert_eq!(review(&mut club, good, enough, 0.0), (Stage::Regular, share));
        }
        assert_eq!(review(&mut club, bad, enough, 0.0).0, Stage::Regular);
        assert_eq!(review(&mut club, good, enough, 0.0).0, Stage::Regular, "one bad month is noise");
        review(&mut club, bad, enough, 0.0);
        assert_eq!(review(&mut club, bad, enough, 0.0), (Stage::Occasional, 70));
        assert_eq!(review(&mut club, bad, enough, 0.0), (Stage::Occasional, 50));
        assert_eq!(review(&mut club, bad, enough, 0.0), (Stage::Occasional, 30));
        assert_eq!(review(&mut club, bad, enough, 0.0), (Stage::Dormant, 0));
        let dropped = club.since;
        while club.stage == Stage::Dormant {
            review(&mut club, good, 0.0, 0.0);
        }
        // The first review at least 26 weeks on, with one every four.
        assert_eq!(club.since - dropped, 28);
    }

    /// The same evidence, short of what the idea needs by less than its own error: a manager
    /// who believes in the idea keeps it for good, and any other drops it after two bad
    /// reviews and three more. Once it is short by more than the error they drop it together.
    #[test]
    fn a_believer_wants_to_be_shown() {
        let idea = Idea::CounterPress;
        let least = family(idea).least;
        let last = |belief, sponsored| {
            let mut club = Standing::default();
            club.brought(0, true);
            assert_eq!((club.stage, club.share), (Stage::Regular, 90));
            (1..100).find(|&n| {
                club.fresh = family(idea).enough;
                club.review(idea, belief, &Case::default(), sponsored, 4 * n, 0.0);
                club.stage == Stage::Dormant
            })
        };
        let short = |by: f64| Belief { worth: least - by, error: 0.001 };
        assert_eq!(last(short(0.0009), true), None);
        assert_eq!(last(short(0.0009), false), Some(i64::from(BAD + DROP)));
        assert_eq!(last(short(0.0011), true), Some(i64::from(BAD + DROP)));
        assert_eq!(last(short(-0.0001), false), None);
    }

    /// Spec 03 §5.13's logit, worked by hand, and its direction in every term.
    #[test]
    fn the_chance_of_a_trial_follows_the_case() {
        let full = Case { own: 1.0, peers: 1.0, fit: 1.0, philosophy: 1.0, sponsor: 1.0, upheaval: 0.0 };
        // −2 + 1.2 + 0.65 + 0.9 + 0.7 + 0.8 = 2.25.
        near(tries(Idea::LongThrow, &full), 1.0 / (1.0 + (-2.25f64).exp()));
        let none = tries(Idea::LongThrow, &Case::default());
        near(none, 1.0 / (1.0 + 2f64.exp()));
        for case in [
            Case { own: 0.5, ..Case::default() },
            Case { peers: 0.5, ..Case::default() },
            Case { fit: 0.5, ..Case::default() },
            Case { philosophy: 0.5, ..Case::default() },
            Case { sponsor: 0.5, ..Case::default() },
        ] {
            assert!(tries(Idea::LongThrow, &case) > none);
        }
        assert!(tries(Idea::LongThrow, &Case { upheaval: 0.5, ..Case::default() }) < none);
    }

    /// Each club reviews once in any four Mondays, and the clubs share the Mondays out: of
    /// 400, each takes 100 ± 4·√(400 · ¼ · ¾).
    #[test]
    fn clubs_take_turns() {
        let rng = WorldRng::new(3);
        let mut turns = [0i32; 4];
        for team in 0..400 {
            let on: Vec<i64> = (5..13).filter(|&week| reviews(&rng, TeamId(team), week)).collect();
            assert_eq!(on.len(), 2);
            assert_eq!(on[1] - on[0], REVIEW_WEEKS);
            turns[on[0].rem_euclid(4) as usize] += 1;
        }
        let spread = 4.0 * (400.0f64 * 0.25 * 0.75).sqrt();
        assert!(turns.iter().all(|n| f64::from((n - 100).abs()) < spread), "{turns:?}");
    }

    /// `1 − 0.8ⁿ` after `n` weeks' work, half of it gone eight weeks later; and an answer is
    /// never surer than the three reads in four a side makes at best.
    #[test]
    fn rehearsal_closes_on_ready_and_lapses() {
        let worked = (0..10).fold(0.0, |level, _| rehearse(level, true));
        near(worked, 1.0 - 0.8f64.powi(10));
        near((0..8).fold(worked, |level, _| rehearse(level, false)), worked / 2.0);
        near(answers(0.0, 2.0), 0.75 * 0.5 * 0.35);
        near(answers(1.0, 2.0), 0.75 * 0.5);
        assert_eq!(answers(1.0, 0.0), 0.0, "a side answers nothing it has never seen");
        assert!(answers(1.0, 1e9) <= 0.75);
        near(read(0.0, 0.0), 0.25);
        near(read(6.0, 2.0), 7.0 / 12.0);
    }
}
