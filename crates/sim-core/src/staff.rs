//! A club's staff (spec 09 §5.11-§5.14, `planning/m5-staff-plan.md`): who holds each post,
//! how good he is and what he changes. Pure arithmetic and draws: `world::staff` supplies
//! the clubs, the manager's hires and the managers who came and went.
//!
//! A level is on the 1-20 scale, three points to a z. What a man changes is measured from
//! what is usual at his club, so the squads' growth, injuries and graduates, which were
//! all fitted with every club on average staff, keep their means whoever holds the posts.
//! The numbers are *priors* from spec 09 unless they say otherwise.

use serde::{Deserialize, Serialize};

use crate::hidden::normal;
use crate::rng::{Stream, WorldRng};
use crate::scouting::{Reading, View, view};
use crate::{SimInstant, TeamId};

/// The staff model new careers get with `--staff`: 2 has former players among the men
/// looking for work (`Coach`), and 3 gives the managers contracts (`crate::packages`).
pub const MODEL: u8 = 3;

const SUB_STAFF: u16 = 0x0906;
/// Draw kinds under `SUB_STAFF`: a man's level, how his level looks from outside, when
/// somebody else takes him, how long his contract is, whether he stays at its end, and
/// whether a new manager keeps him.
const LEVEL: u16 = 1;
const LOOKS: u16 = 2;
const TAKEN: u16 = 3;
const TERM: u16 = 4;
const STAYS: u16 = 5;
const KEPT: u16 = 6;
/// Whether a player who stops goes into coaching, in which post, and when he is ready.
const AFTER: u16 = 7;

const DAY: i64 = 86_400;
/// Points of the scale in one z.
const POINT: f64 = 3.0;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Hash, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Post {
    Assistant,
    Goalkeeping,
    Fitness,
    Physio,
    Doctor,
    Analyst,
    Academy,
}

impl Post {
    pub const ALL: [Post; 7] =
        [Post::Assistant, Post::Goalkeeping, Post::Fitness, Post::Physio, Post::Doctor, Post::Analyst, Post::Academy];

    pub fn title(self) -> &'static str {
        match self {
            Post::Assistant => "Assistant manager",
            Post::Goalkeeping => "Goalkeeping coach",
            Post::Fitness => "Fitness coach",
            Post::Physio => "Head physio",
            Post::Doctor => "Club doctor",
            Post::Analyst => "Head of analysis",
            Post::Academy => "Head of academy",
        }
    }

    /// What he earns a year in £ at a club with `REFERENCE` a year coming in (§5.13).
    fn salary(self) -> f64 {
        match self {
            Post::Assistant => 450_000.0,
            Post::Goalkeeping => 140_000.0,
            Post::Fitness => 200_000.0,
            Post::Physio => 110_000.0,
            Post::Doctor => 130_000.0,
            Post::Analyst => 150_000.0,
            Post::Academy => 140_000.0,
        }
    }

    /// The chance that a new manager brings his own man (§5.14). The fitness coach, the
    /// medical staff and the academy are the club's: they come and go in their own time.
    fn swept(self) -> f64 {
        match self {
            Post::Assistant => 0.7,
            Post::Goalkeeping => 0.5,
            Post::Analyst => 0.4,
            _ => 0.0,
        }
    }
}

/// A year's revenue in £ at which a post pays its `salary`, and how pay grows with it.
const REFERENCE: f64 = 300e6;
const SIZE: f64 = 0.6;
/// What a z above or below the club's usual level does to the log of a wage. A better man
/// than the club usually has must be tempted there.
const PRICE: (f64, f64) = (0.9, 0.45);

/// The spread of the men a club finds about its usual level, and the men out of work.
const FOUND: f64 = 2.2;
const LOOKING: (f64, f64) = (11.5, 3.0);
/// The men looking for each post in a quarter, and how far above a club's usual level a
/// man will still come.
pub const LOOKING_NOW: u8 = 5;
pub const REACH: f64 = 4.5;
/// How well a man's level is known before a club has worked with him for `KNOWN` days.
const HEARSAY: f64 = 1.5;
const KNOWN: i64 = 182 * DAY;
/// Contracts run one, two or three seasons, and a man leaves at the end of his with this
/// chance: with a mean of two years, 18% a year (§5.14's turnover).
const TERMS: [f64; 3] = [0.25, 0.45, 0.30];
const LEAVES: f64 = 0.37;
/// The most weeks a club pays a man it lets go before his time.
const PAYOFF_WEEKS: i64 = 26;

/// What the club's usual level is: from 14 at the biggest of its world to 9 at the
/// smallest (`rank` runs from 0 to 1).
pub fn usual(rank: f64) -> f64 {
    9.0 + 5.0 * (1.0 - rank)
}

/// How far a level is from the usual, in z.
pub fn above(level: f64, usual: f64) -> f64 {
    (level - usual) / POINT
}

/// The share a coach adds to growth: 15% at the most.
pub fn growth(z: f64) -> f64 {
    0.15 * libm::tanh(z / 1.2)
}

/// Specs 01 and 04's staff quality from 0 to 1, 0.5 for the usual man.
pub fn quality(z: f64) -> f64 {
    (0.5 + z / 6.0).clamp(0.0, 1.0)
}

/// How many of an opponent's matches the analysts study, 12 for the usual man.
pub fn studied(z: f64) -> usize {
    (6.0 + 12.0 * quality(z)).round() as usize
}

/// What the head of the academy adds to a graduate's level, in points.
pub fn graduates(z: f64) -> f64 {
    POINT * growth(z)
}

/// What a man in a post is worth to the club, in words, against the usual man there.
pub fn worth(post: Post, z: f64) -> String {
    let share = |x: f64| format!("{:+.0}%", 100.0 * x);
    let said = match post {
        Post::Assistant => format!("{} technical and mental growth", share(growth(z))),
        Post::Goalkeeping => format!("{} goalkeepers' growth", share(growth(z))),
        Post::Fitness => format!("{} physical growth, {} recovery", share(growth(z)), share(0.3 * (quality(z) - 0.5))),
        Post::Physio => format!("{:.1}% chance of a setback each week out", 100.0 * 0.03 * (1.0 - 0.5 * quality(z))),
        Post::Doctor => format!("clears players within {:.0}% of the healing date", 100.0 * (0.20 - 0.14 * quality(z))),
        Post::Analyst => format!("studies an opponent's last {} matches", studied(z)),
        Post::Academy => format!("{} growth under 21, graduates {:+.1} of a point", share(0.5 * growth(z)), graduates(z)),
    };
    said.replace('-', "−")
}

/// What the medical and fitness staff give the players in their care, each 0 to 1.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Care {
    pub recovery: f64,
    pub medical: crate::medical::Staff,
}

impl Care {
    pub const AVERAGE: Self = Self { recovery: 0.5, medical: crate::medical::Staff::AVERAGE };
}

/// A man the manager took on, as the save keeps it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Hire {
    /// The morning he starts.
    pub from: SimInstant,
    pub team: TeamId,
    pub post: Post,
    pub person: u64,
    /// When his first contract ends.
    pub until: SimInstant,
    /// His wage in £, and what it costs the club a week beyond what the post usually does,
    /// with the employer's tax (less than nothing for a cheaper man).
    pub weekly: u32,
    pub over: i64,
    /// What the man before him was paid to go, in £.
    pub payoff: u32,
}

/// One man's time in a post. `until` is the end of his contract as it stood last.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Stint {
    pub person: u64,
    pub from: SimInstant,
    pub until: SimInstant,
    /// His wage, if the manager took him on; the others are paid what is usual.
    pub weekly: Option<u32>,
}

/// One post at one club, all career.
pub(crate) struct Desk<'a> {
    pub rng: &'a WorldRng,
    pub team: TeamId,
    pub post: Post,
    pub usual: f64,
    /// When the career's staff were first in post.
    pub opened: SimInstant,
    /// When each new manager of the club took charge, oldest first.
    pub managers: &'a [SimInstant],
    /// The manager's own hires for the post, oldest first.
    pub hires: Vec<&'a Hire>,
}

/// The men looking for work are numbered apart from those the clubs find.
const LOOKERS: u64 = 0xFFFF_0000_0000;

/// The `number`th man looking for `post` in `quarter` (`quarter`), from 1.
pub(crate) fn looker(quarter: i32, post: Post, number: u8) -> u64 {
    LOOKERS | (quarter as u64) << 12 | (post as u64) << 8 | u64::from(number)
}

/// The quarter of a year a day is in, and its first day.
pub(crate) fn quarter(at: SimInstant) -> (i32, SimInstant) {
    use chrono::Datelike;
    let day = at.to_london().date();
    let (year, k) = (day.year(), day.month0() / 3);
    let first = chrono::NaiveDate::from_ymd_opt(year, 3 * k + 1, 1).expect("a date");
    (4 * year + k as i32, crate::calendar::instant(first.and_hms_opt(0, 0, 0).expect("midnight")))
}

/// Whether a man looking for work in the quarter from `since` still is at `at`: he finds
/// something within five months.
pub(crate) fn still_looking(rng: &WorldRng, person: u64, since: SimInstant, at: SimInstant) -> bool {
    let days = 150.0 * rng.stream(SUB_STAFF, person, 0, TAKEN).unit(0);
    (at.seconds() - since.seconds()) as f64 <= days * DAY as f64
}

/// A man's level, at a club where `usual` is what they find.
pub(crate) fn level(rng: &WorldRng, person: u64, usual: f64) -> f64 {
    let z = normal(rng.stream(SUB_STAFF, person, 0, LEVEL), 0);
    let (mean, sd) = spread(person, usual);
    (mean + sd * z).clamp(1.0, 20.0)
}

fn spread(person: u64, usual: f64) -> (f64, f64) {
    match played(person) {
        Some((_, standing)) => (LOOKING.0 + POINT * PLAYED.0 * standing, POINT * PLAYED.1),
        None if person >= LOOKERS => LOOKING,
        None => (usual, FOUND),
    }
}

/// What a former player's coaching has of how good a player he was, and what is his own,
/// in z (§5.16): a famous player is hardly a better coach.
const PLAYED: (f64, f64) = (0.2, 0.8);
/// How long after he stops he may still go into coaching.
const AFTER_YEARS: f64 = 3.0;
/// A former player's number among the staff: this, his standing as a player in tenths of a
/// z from bit 48, and who he is.
const FORMER: u64 = 1 << 63;

/// The player that a man on the staff was, and his standing then.
pub(crate) fn played(person: u64) -> Option<(crate::PersonId, f64)> {
    (person & FORMER != 0).then(|| {
        (crate::PersonId(person & 0xFFFF_FFFF_FFFF), ((person >> 48 & 0xFF) as f64 - 128.0) / 10.0)
    })
}

/// A player who stops and will be a coach.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Coach {
    pub post: Post,
    /// Who he is among the staff.
    pub person: u64,
}

/// What a player is when he stops, each in z among players.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Retiring {
    pub person: crate::PersonId,
    pub keeper: bool,
    pub leadership: f64,
    pub decisions: f64,
    /// How good a player he is.
    pub standing: f64,
}

/// The chance that he goes into football's staff within three years (§5.16, without caps,
/// captaincies and wealth, which this world has none of).
fn stays_in_football(r: &Retiring) -> f64 {
    let x = -2.3 + 0.9 * r.leadership + 0.6 * r.decisions + if r.keeper { 0.35 } else { 0.0 };
    1.0 / (1.0 + libm::exp(-x))
}

/// The coach a player becomes. The scouts, youth coaches below the head of the academy and
/// club ambassadors he might be instead hold none of the seven posts.
pub(crate) fn after(rng: &WorldRng, r: &Retiring) -> Option<Coach> {
    let stream = rng.stream(SUB_STAFF, r.person.0, 0, AFTER);
    if stream.unit(0) >= stays_in_football(r) {
        return None;
    }
    let mut unit = stream.unit(1);
    if r.keeper {
        if unit < 0.35 {
            return Some(Post::Goalkeeping).map(|post| coach(r, post));
        }
        unit = (unit - 0.35) / 0.65;
    }
    // Half of them coach the young, 15% the first team and 3% study matches.
    let post = match unit {
        u if u < 0.50 => Post::Academy,
        u if u < 0.65 => Post::Assistant,
        u if u < 0.68 => Post::Analyst,
        _ => return None,
    };
    Some(coach(r, post))
}

fn coach(r: &Retiring, post: Post) -> Coach {
    let tenths = (10.0 * r.standing).round().clamp(-128.0, 127.0) + 128.0;
    Coach { post, person: FORMER | (tenths as u64) << 48 | r.person.0 }
}

/// When a player who stopped at `stopped` starts to look for a post.
pub(crate) fn ready(rng: &WorldRng, person: u64, stopped: SimInstant) -> SimInstant {
    let player = played(person).map_or(person, |(p, _)| p.0);
    let days = 365.25 * AFTER_YEARS * rng.stream(SUB_STAFF, player, 0, AFTER).unit(2);
    SimInstant::from_seconds(stopped.seconds() + days as i64 * DAY)
}

/// His level as a club sees it before it has worked with him: what is usual for a man
/// like him, and what people say.
pub(crate) fn hearsay(rng: &WorldRng, person: u64, usual: f64) -> View {
    let said = level(rng, person, usual) + HEARSAY * normal(rng.stream(SUB_STAFF, person, 0, LOOKS), 0);
    let (mean, sd) = spread(person, usual);
    view([Reading::new(mean, sd), Reading::new(said, HEARSAY)]).expect("two readings")
}

/// When a contract of `seasons` from `from` ends: on a 30 June, at least half a year on.
pub fn term(from: SimInstant, seasons: u16) -> SimInstant {
    crate::contract::expiry(SimInstant::from_seconds(from.seconds() + 180 * DAY), seasons)
}

/// The seasons a drawn contract runs, with the chances in `of`.
fn seasons(stream: Stream, of: [f64; 3]) -> u16 {
    let mut unit = stream.unit(0) * of.iter().sum::<f64>();
    of.iter().position(|p| { unit -= p; unit < 0.0 }).unwrap_or(2) as u16 + 1
}

/// Whether a man whose contract ends at `until` signs again, and to when.
fn renewed(rng: &WorldRng, person: u64, until: SimInstant) -> Option<SimInstant> {
    let when = until.seconds() as u64;
    (rng.stream(SUB_STAFF, person, when, STAYS).unit(0) >= LEAVES)
        .then(|| term(until, seasons(rng.stream(SUB_STAFF, person, when, TERM), TERMS)))
}

impl Desk<'_> {
    /// The man the club finds at `at`.
    fn found(&self, at: SimInstant) -> Stint {
        let person = self.team.0 << 32 | (self.post as u64) << 24 | (at.seconds() / DAY) as u64;
        let stream = self.rng.stream(SUB_STAFF, person, 0, TERM);
        // Those in post on the first day are part of the way through theirs: a contract is
        // in its last season, its last but one or its first of three as often as there are
        // contracts that long.
        let until = if at == self.opened {
            crate::contract::expiry(at, seasons(stream, [1.0, TERMS[1] + TERMS[2], TERMS[2]]))
        } else {
            term(at, seasons(stream, TERMS))
        };
        Stint { person, from: at, until, weekly: None }
    }

    /// Who has held the post, up to `to`. What happened by a day never depends on how far
    /// the list is asked to run.
    pub fn stints(&self, to: SimInstant) -> Vec<Stint> {
        let mut done = Vec::new();
        let (mut now, mut at) = (self.found(self.opened), self.opened);
        loop {
            let hire = self.hires.iter().find(|h| h.from > at);
            let manager = self.managers.iter().copied().find(|&m| m > at);
            let next = hire.map_or(now.until, |h| h.from.min(now.until)).min(manager.unwrap_or(now.until));
            if next > to {
                break;
            }
            at = next;
            let after = if let Some(h) = hire.filter(|h| h.from == at) {
                Some(Stint { person: h.person, from: at, until: h.until, weekly: Some(h.weekly) })
            } else if manager == Some(at) && self.brings_his_own(at) {
                Some(self.found(at))
            } else if at == now.until {
                match renewed(self.rng, now.person, at) {
                    Some(until) => { now.until = until; None }
                    None => Some(self.found(at)),
                }
            } else {
                None
            };
            if let Some(after) = after {
                done.push(std::mem::replace(&mut now, after));
            }
        }
        done.push(now);
        done
    }

    fn brings_his_own(&self, at: SimInstant) -> bool {
        let entity = self.team.0 << 8 | self.post as u64;
        self.rng.stream(SUB_STAFF, entity, at.seconds() as u64, KEPT).unit(0) < self.post.swept()
    }

    pub fn holder(&self, at: SimInstant) -> Stint {
        *self.stints(at).last().expect("somebody holds the post")
    }

    pub fn level(&self, stint: &Stint) -> f64 {
        level(self.rng, stint.person, self.usual)
    }

    /// How far the man in post at `at` is from the club's usual, in z.
    pub fn above(&self, at: SimInstant) -> f64 {
        above(self.level(&self.holder(at)), self.usual)
    }

    /// His level as the club knows it at `at`: exactly, once it has worked with him.
    pub fn known(&self, stint: &Stint, at: SimInstant) -> View {
        if stint.from == self.opened || at.seconds() - stint.from.seconds() >= KNOWN {
            return View { mean: self.level(stint), sd: 0.0 };
        }
        hearsay(self.rng, stint.person, self.usual)
    }

    /// What the manager's hires cost the club in `days` (the first and the day after the
    /// last) beyond its usual staff, in pence, as far as anyone knows at `known`: a man is
    /// paid to the end of his contract whoever the next manager brings, and one whose
    /// contract has yet to end is taken to sign again at his wage.
    pub fn cost(&self, days: (SimInstant, SimInstant), known: SimInstant) -> i128 {
        self.hires.iter().enumerate().map(|(k, h)| {
            let mut stop = h.until;
            while stop <= known && let Some(until) = renewed(self.rng, h.person, stop) {
                stop = until;
            }
            if stop > known {
                stop = days.1.max(stop);
            }
            let stop = self.hires.get(k + 1).map_or(stop, |next| next.from.min(stop));
            let (from, to) = (h.from.max(days.0), stop.min(days.1));
            let paid = (date(to) - date(from)).num_days().max(0);
            let gone = if h.from >= days.0 && h.from < days.1 { i128::from(h.payoff) * 100 } else { 0 };
            i128::from(h.over) * 100 * i128::from(paid) / 7 + gone
        }).sum()
    }
}

fn date(at: SimInstant) -> chrono::NaiveDate {
    at.to_london().date()
}

/// What a post usually pays a week in £ at a club with `revenue` £ a year.
fn usual_weekly(post: Post, revenue: f64) -> f64 {
    post.salary() / 52.0 * libm::pow(revenue.max(1e5) / REFERENCE, SIZE)
}

/// What a man `z` above the club's usual level asks a week there, to the nearest £10.
pub fn weekly(post: Post, revenue: f64, z: f64) -> u32 {
    let price = if z > 0.0 { PRICE.0 } else { PRICE.1 };
    (usual_weekly(post, revenue) * libm::exp(price * z) / 10.0).round() as u32 * 10
}

/// What `weekly` costs beyond the usual man's wage, with employer's tax.
pub fn over(post: Post, revenue: f64, weekly: u32, tax_percent: i128) -> i64 {
    ((f64::from(weekly) - usual_weekly(post, revenue)) * (100 + tax_percent) as f64 / 100.0).round() as i64
}

/// What a man on `weekly` is owed if he is let go at `at`.
pub fn payoff(weekly: u32, until: SimInstant, at: SimInstant) -> u32 {
    let weeks = ((until.seconds() - at.seconds()) / (7 * DAY)).clamp(0, PAYOFF_WEEKS);
    weekly * weeks as u32
}

#[cfg(test)]
mod tests {
    use super::*;

    const YEAR: i64 = 31_557_600;
    const OPENED: SimInstant = SimInstant::from_seconds(842_000_000);

    fn on(years: f64) -> SimInstant {
        SimInstant::from_seconds(OPENED.seconds() + (years * YEAR as f64) as i64)
    }

    fn desk<'a>(rng: &'a WorldRng, team: u64, post: Post, managers: &'a [SimInstant], hires: Vec<&'a Hire>) -> Desk<'a> {
        Desk { rng, team: TeamId(team), post, usual: 11.5, opened: OPENED, managers, hires }
    }

    fn close(a: f64, b: f64, within: f64) {
        assert!((a - b).abs() < within, "{a} is not {b}");
    }

    /// 12 to 15% of players go into the game's staff (§5.16's own figure), two thirds of
    /// them to one of the seven posts, and what they are worth there hardly follows how
    /// well they played: 0.2 / sqrt(0.2^2 + 0.8^2) = 0.2425.
    #[test]
    fn a_few_who_stop_become_coaches() {
        let rng = WorldRng::new(11);
        let n = 40_000_u64;
        let z = |k: u64, kind: u16| normal(rng.stream(SUB_STAFF, k, 1, 100 + kind), 0);
        let (mut stay, mut posts, mut var) = (0.0, 0.0, 0.0);
        let mut pairs = Vec::new();
        for k in 1..=n {
            let r = Retiring { person: crate::PersonId(k), keeper: k % 10 == 0, leadership: z(k, 1), decisions: z(k, 2), standing: z(k, 3) };
            let chance = stays_in_football(&r);
            let share = if r.keeper { 0.35 + 0.65 * 0.68 } else { 0.68 };
            stay += chance;
            posts += chance * share;
            var += chance * share * (1.0 - chance * share);
            if let Some(coach) = after(&rng, &r) {
                let (person, standing) = played(coach.person).unwrap();
                assert_eq!(person, r.person);
                assert!((standing - r.standing).abs() <= 0.05 + 1e-9);
                assert!(coach.post != Post::Goalkeeping || r.keeper);
                assert!(!matches!(coach.post, Post::Fitness | Post::Physio | Post::Doctor));
                let wait = ready(&rng, coach.person, OPENED).seconds() - OPENED.seconds();
                assert!((0..3 * YEAR).contains(&wait));
                pairs.push((r.standing, level(&rng, coach.person, 5.0)));
            }
        }
        let share = stay / n as f64;
        assert!((0.12..0.15).contains(&share), "{share}");
        let m = pairs.len() as f64;
        assert!((m - posts).abs() < 4.0 * f64::sqrt(var), "{m} of {posts}");
        let mean = |f: &dyn Fn(&(f64, f64)) -> f64| pairs.iter().map(f).sum::<f64>() / m;
        let (a, b) = (mean(&|p| p.0), mean(&|p| p.1));
        let (sa, sb) = (mean(&|p| (p.0 - a).powi(2)).sqrt(), mean(&|p| (p.1 - b).powi(2)).sqrt());
        let r = mean(&|p| (p.0 - a) * (p.1 - b)) / (sa * sb);
        close(r, 0.2 / f64::sqrt(0.68), 4.0 / m.sqrt());
        close(b, LOOKING.0, 4.0 * sb / m.sqrt());
        assert_eq!((played(looker(8100, Post::Doctor, 5)), played(1 << 46)), (None, None));
    }

    /// The usual man leaves everything as it was fitted, and the best adds 15%.
    #[test]
    fn the_usual_man_changes_nothing() {
        assert_eq!((growth(0.0), quality(0.0), studied(0.0), graduates(0.0)), (0.0, 0.5, 12, 0.0));
        close(growth(1.2), 0.15 * 0.761_594_155_955_765, 1e-12);
        assert!(growth(20.0) <= 0.15 && growth(-20.0) >= -0.15);
        assert_eq!((quality(3.0), quality(-3.0), studied(9.0), studied(-9.0)), (1.0, 0.0, 18, 6));
        assert_eq!((usual(0.0), usual(1.0), above(14.5, 11.5)), (14.0, 9.0, 1.0));
        // £450,000 a year is £8,653.85 a week, and twice the revenue pays 2^0.6 as much.
        assert_eq!(weekly(Post::Assistant, REFERENCE, 0.0), 8_650);
        close(usual_weekly(Post::Doctor, 2.0 * REFERENCE) / usual_weekly(Post::Doctor, REFERENCE), 1.515_716_566_510_398, 1e-12);
        // Two £'s of tax in fourteen: a man on £1,000 more than usual costs £1,140 more.
        let same = usual_weekly(Post::Physio, REFERENCE);
        assert_eq!(over(Post::Physio, REFERENCE, 3_115, 14), ((3_115.0 - same) * 1.14_f64).round() as i64);
        assert_eq!(payoff(1_000, on(3.0), on(0.0)), 26_000);
        assert_eq!(payoff(1_000, SimInstant::from_seconds(OPENED.seconds() + 15 * DAY), OPENED), 2_000);
        assert_eq!(payoff(1_000, OPENED, on(1.0)), 0);
    }

    /// Over many clubs the staff change nothing on average: the draws are even about the
    /// usual level and what they change is odd in it, so each mean is within four standard
    /// errors of none.
    #[test]
    fn staff_change_nothing_on_average() {
        let rng = WorldRng::new(5);
        let n = 20_000;
        let of = |f: fn(f64) -> f64| {
            let values: Vec<f64> = (0..n).map(|k| f(above(level(&rng, k + 1, 11.5), 11.5))).collect();
            let mean = values.iter().sum::<f64>() / n as f64;
            let sd = (values.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n as f64).sqrt();
            assert!(mean.abs() < 4.0 * sd / (n as f64).sqrt(), "{mean} with a spread of {sd}");
            sd
        };
        close(of(|z| z), FOUND / POINT, 0.01);
        of(growth);
        of(|z| quality(z) - 0.5);
    }

    /// 37% leave at the end of a contract of 2.05 seasons on average: 18% a year.
    #[test]
    fn staff_turn_over_as_often_as_the_spec_says() {
        let rng = WorldRng::new(6);
        let (mut left, clubs, years) = (0, 2_000_u64, 20.0);
        for team in 1..=clubs {
            let stints = desk(&rng, team, Post::Physio, &[], vec![]).stints(on(years));
            left += stints.len() - 1;
            assert!(stints.windows(2).all(|w| w[1].from == w[0].until));
        }
        let mean: f64 = TERMS.iter().zip([1.0, 2.0, 3.0]).map(|(p, n)| p * n).sum();
        let expected = LEAVES / mean;
        close(expected, 0.18, 0.002);
        let trials = clubs as f64 * years;
        close(left as f64 / trials, expected, 4.0 * (expected / trials).sqrt());
    }

    /// Who held a post by a day never depends on how far ahead anyone looks, whatever
    /// managers and hires come between.
    #[test]
    fn the_past_does_not_move() {
        let rng = WorldRng::new(7);
        let managers = [on(0.4), on(1.7), on(5.1), on(5.6)];
        for team in 1..=60 {
            let hire = |years: f64, n: u8| Hire {
                from: on(years), team: TeamId(team), post: Post::Assistant, person: looker(8_000, Post::Assistant, n),
                until: term(on(years), 2), weekly: 5_000, over: 100, payoff: 0,
            };
            let hires = [hire(1.0, 1), hire(4.2, 2)];
            let whole = desk(&rng, team, Post::Assistant, &managers, hires.iter().collect());
            let all = whole.stints(on(9.0));
            for k in 0..90 {
                let at = on(0.1 * f64::from(k));
                let holder = *all.iter().rev().find(|s| s.from <= at).unwrap();
                // A desk that knows only what had happened by then says the same.
                let known: Vec<SimInstant> = managers.iter().copied().filter(|&m| m <= at).collect();
                let early = desk(&rng, team, Post::Assistant, &known, hires.iter().filter(|h| h.from <= at).collect());
                let now = early.holder(at);
                assert_eq!((now.person, now.from), (holder.person, holder.from));
                assert_eq!(whole.level(&now), early.level(&now));
            }
            assert_eq!(all.iter().filter(|s| s.weekly.is_some()).map(|s| s.person).collect::<Vec<_>>(), hires.map(|h| h.person));
        }
    }

    /// A new manager replaces 70% of assistants, half the goalkeeping coaches and 40% of
    /// the analysts, and nobody the club employs for itself.
    #[test]
    fn a_new_manager_brings_his_own_coaches() {
        let rng = WorldRng::new(8);
        let (at, clubs) = (on(0.3), 4_000_u64);
        for post in Post::ALL {
            let gone = (1..=clubs).filter(|&team| desk(&rng, team, post, &[at], vec![]).holder(at).from == at).count();
            let p = post.swept();
            assert!((gone as f64 / clubs as f64 - p).abs() <= 4.0 * (p * (1.0 - p) / clubs as f64).sqrt(), "{post:?} {gone}");
        }
    }

    /// The range shown for a man the club has yet to work with holds his level four times
    /// in five, whether the club found him or he was looking for work.
    #[test]
    fn what_people_say_is_honest() {
        let rng = WorldRng::new(9);
        let n = 8_000_u64;
        for (first, usual) in [(1, 12.0), (LOOKERS, 9.5)] {
            let held = (first..first + n).filter(|&person| {
                let said = hearsay(&rng, person, usual);
                let truth = level(&rng, person, usual);
                (truth - said.mean).abs() <= crate::scouting::EIGHTY * said.sd
            }).count();
            close(held as f64 / n as f64, 0.80, 4.0 * (0.16_f64 / n as f64).sqrt() + 0.005);
        }
    }

    /// A man on £700 a week more than usual costs £3,000 in a thirty-day month, and what he
    /// cost in a month gone by never changes, whatever is learnt later.
    #[test]
    fn a_hire_costs_what_he_is_paid_beyond_the_usual() {
        let rng = WorldRng::new(10);
        let date = |y, m, d| crate::calendar::instant(chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap().and_hms_opt(0, 0, 0).unwrap());
        for n in 1..=40 {
            let hire = |from, person, payoff| Hire {
                from, team: TeamId(1), post: Post::Doctor, person: looker(8_000, Post::Doctor, person),
                until: term(from, 1), weekly: 3_000, over: 700, payoff,
            };
            let hires = [hire(date(2026, 11, 1), n, 5_000), hire(date(2029, 1, 16), 100 + n, 0)];
            let desk = desk(&rng, 1, Post::Doctor, &[], hires.iter().collect());
            let month = |y, m, known| desk.cost((date(y, m, 1), if m == 12 { date(y + 1, 1, 1) } else { date(y, m + 1, 1) }), known);
            assert_eq!(month(2026, 10, date(2026, 11, 1)), 0);
            assert_eq!(month(2026, 11, date(2026, 12, 1)), 700 * 100 * 30 / 7 + 5_000 * 100);
            let mut known = Vec::new();
            for k in 0..48 {
                let (y, m) = (2026 + (9 + k) / 12, (9 + k as u32) % 12 + 1);
                let after = if m == 12 { date(y + 1, 1, 1) } else { date(y, m + 1, 1) };
                known.push(month(y, m, after));
                assert_eq!(month(y, m, date(2035, 1, 1)), known[k as usize]);
            }
            // Both are paid in January 2029 if the first was still there: 15 days and 16.
            let january = known[27];
            assert!(january == 700 * 100 * 16 / 7 || (january - 700 * 100 * 31 / 7).abs() <= 1, "{january}");
        }
    }
}
