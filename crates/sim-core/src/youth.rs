//! A club's academy (spec 09 §5.1-§5.8, `planning/m7-youth-plan.md`): who the boys of each
//! July's intake are, what an academy of each category is worth, what the club makes of
//! them, and the manager's orders about them.
//!
//! Nothing about a boy is saved before he signs. His birthday, his build and how far ahead
//! of his year he is follow from the seed and his id, which he keeps as a professional.
//! `world::youth` grows him with spec 04's model and runs the two reviews a year.
//!
//! Levels are in z (three points of the 1-20 scale) about the club's first team unless a
//! name says points. Every number is a *prior* unless it says where it was fitted.

use chrono::{Datelike, Days, NaiveDate};
use serde::{Deserialize, Serialize};

use crate::contract;
use crate::hidden::normal;
use crate::rng::WorldRng;
use crate::scouting::{self, Peak, Reading, ToCome, View};
use crate::{PersonId, SimInstant, TeamId};

/// The youth model new careers get with `--youth`.
pub const MODEL: u8 = 1;

/// Spec 09 §8.6's subsystem for the intake, and its draw kinds.
const SUB_INTAKE: u16 = 0x0901;
const CANDIDATE: u16 = 1;
const PLACE: u16 = 2;
const YEAR_GROUP: u16 = 3;
/// And for the reviews: what the coaches and the public get wrong about a boy.
const SUB_REVIEW: u16 = 0x0907;
const COACHES: u16 = 1;
const PUBLIC: u16 = 2;
const WORD: u16 = 3;
const WORD_ON_YEAR: u16 = 4;

/// Boys looked at for each place; the one who looks best gets it.
const CANDIDATES: u32 = 4;
/// How far boys of one intake differ in what they will become, in z.
const POOL_SD: f64 = 0.55;
/// What a year of age is worth at 15, and a year of early growth (spec 09 §5.3 has 0.45
/// for the first), and how much early growth differs, in years.
const OLDER: f64 = 0.45;
const EARLIER: f64 = 0.20;
const GROWTH_SD: f64 = 0.9;
/// Boys have been picked every year since they were nine, and the older ones of each year
/// more often: of all who are looked at, the share born by a part `t` of the school year is
/// `t^(1/SKEW)`. Set so that about 49% of a year are born in its first quarter, as in
/// English academies, and 7-14% in its last, as in Scottish ones (spec 09 §3.3).
const SKEW: f64 = 1.65;
/// The error of the look that picks them (spec 09 §5.3's 1.1 with a usual department).
const LOOK_SD: f64 = 0.8;
/// A good or lean year for one academy.
const YEAR_SD: f64 = 0.15;

/// Where a boy who joins at 15 stands below his club's first team (**fitted** so squads are
/// as good over eight seasons as the old graduates kept them; `diag_long_career` with
/// `YOUTH=0` and `1`, and the plan's table).
pub(crate) const START: f64 = -5.3;
/// What is added to every boy's ceiling, in points, for the two or three years he has
/// already grown by the age the old graduates came in at (**fitted** so graduates are as
/// far from their best at 18 as those were; `diag_youth_to_come`).
pub(crate) const ROOM: f64 = 5.0;
/// Both under development model 3, where a boy grows 0.6 of what he did (**fitted** in the
/// same way).
const START_3: f64 = -3.0;
const ROOM_3: f64 = 3.0;

/// `START` and `ROOM` under a development model.
pub(crate) fn intake(model: u8) -> (f64, f64) {
    if model >= 3 { (START_3 + crate::development::refit("TL_S"), ROOM_3) } else { (START, ROOM) }
}

/// The shares of what a head of academy adds (`staff::growth`, in z) that go into who comes
/// in and, as for a professional under 21, into how they grow. The best one there is comes
/// to seven tenths of a point by 18 (*prior*).
pub(crate) const RECRUITS: f64 = 0.5;
pub(crate) const TEACHES: f64 = 0.5;
/// Match exposure in youth football, all season (spec 04's `E`).
pub(crate) const YOUTH_FOOTBALL: f64 = 0.35;

/// An English academy category (EPPP), 1 to 4, and its like in other countries.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct Category(pub u8);

impl Category {
    /// The category of the club `place` places from the top of its country (0 first), by
    /// division and then opening strength. 31 clubs had Category 1 academies in 2026/27;
    /// the other two cuts are rounded from the EFL's list.
    pub fn of(place: usize) -> Category {
        Category(match place {
            0..31 => 1,
            31..52 => 2,
            52..86 => 3,
            _ => 4,
        })
    }

    fn pick<T: Copy>(self, of: [T; 4]) -> T {
        of[usize::from(self.0.clamp(1, 4)) - 1]
    }

    /// Boys who come in at 15 each July.
    pub fn intake(self) -> u8 {
        self.pick([12, 10, 8, 6])
    }

    /// Scholarships for each year group.
    pub fn places(self) -> usize {
        self.pick([8, 6, 5, 4])
    }

    /// What its reach adds to a boy at 15: what six, five, four and three candidates for a
    /// place come to against four, by the mean of the best of n (1.267, 1.163, 1.029 and
    /// 0.846 standard deviations) and what a look tells (`tests::reach_is_worth_...`).
    pub(crate) fn reach(self) -> f64 {
        self.pick([0.08, 0.05, 0.0, -0.06])
    }

    /// How much better its graduates are than the average one of the world `START` was fitted
    /// in, in points against their own clubs (**measured**,
    /// `diag_youth_against_the_old_intake` in England, Germany and Spain).
    fn worth(self) -> f64 {
        self.pick([0.24, -0.08, -0.53, -0.95])
    }

    /// The coaching hours a week for under-16s and for scholars: the least the Premier
    /// League's youth rules allow (2026/27, Rule 130), where a scholar has 14 falling to 12.
    /// A Category 4 academy has scholars only, so the boys it will look at train elsewhere
    /// until then, for 6 (*prior*).
    pub fn hours(self) -> (f64, f64) {
        (self.pick([12.0, 12.0, 7.0, 6.0]), self.pick([13.0, 13.0, 12.0, 13.0]))
    }

    /// What those hours do to growth (spec 09 §5.7).
    pub(crate) fn training(self, scholar: bool) -> f64 {
        let (boys, scholars) = self.hours();
        1.0 + 0.12 * libm::log(if scholar { scholars } else { boys } / 8.0)
    }

    /// The winter review of season `season`: which under-16s are kept on as scholars. They
    /// must hear by 31 December (Rule 306). A Category 4 club may only ask those other
    /// academies have let go, and from January (Rule 309).
    pub fn winter(self, season: u16) -> SimInstant {
        if self.0 < 4 { monday(season, 12, 14) } else { monday(season, 1, 2) }
    }
}

/// How far a club must stand above one of the category over it, in the log of what clubs
/// spend, at two audits running, to take its place (*prior*).
const MARGIN: f64 = 0.10;

/// July's audit (spec 09 §5.1): `now` holds each club's category, `score` how it stands
/// and `before` how it stood a year ago. The best academy of a category that has stood
/// above the worst of the one over it both times changes places with it, one pair a July
/// between each two categories, which is the one to three changes a season of the spec. So
/// each category keeps its number of academies, and the world its number of boys.
pub(crate) fn audit(now: &mut [Category], score: &[f64], before: &[f64]) {
    let opened = now.to_vec();
    for upper in 1..4u8 {
        // Nobody moves twice in a July.
        let of = |category: u8| (0..opened.len()).filter(|&k| opened[k].0 == category && now[k] == opened[k]).collect::<Vec<_>>();
        let order = |&a: &usize, &b: &usize| score[a].total_cmp(&score[b]).then(b.cmp(&a));
        let Some(worst) = of(upper).into_iter().min_by(order) else { continue };
        let above = |k: usize| score[k] > score[worst] + MARGIN && before[k] > before[worst] + MARGIN;
        if let Some(best) = of(upper + 1).into_iter().filter(|&k| above(k)).max_by(order) {
            now.swap(worst, best);
        }
    }
}

/// The clubs of the world `START` was fitted in: England's first two divisions and pool.
const FITTED_CLUBS: usize = 68;

/// What every boy of a world of `clubs` clubs starts above `START`, in points. A country
/// with more small academies would otherwise turn out worse players and run its squads
/// down; the categories differ, and the average does not.
pub(crate) fn evened(clubs: usize) -> f64 {
    let mean = |n: usize| (0..n).map(|place| Category::of(place).worth()).sum::<f64>() / n.max(1) as f64;
    mean(FITTED_CLUBS) - mean(clubs)
}

/// The first of July that starts season `season`, when each intake comes in and
/// professional contracts start.
pub(crate) fn first_of_july(season: u16) -> SimInstant {
    midnight(NaiveDate::from_ymd_opt(i32::from(season), 7, 1).expect("a date"))
}

fn midnight(day: NaiveDate) -> SimInstant {
    crate::calendar::instant(day.and_hms_opt(0, 0, 0).expect("midnight"))
}

/// The Monday morning on or after `day` of a season's `month`.
fn monday(season: u16, month: u32, day: u32) -> SimInstant {
    let year = i32::from(season) + i32::from(month < 7);
    let day = NaiveDate::from_ymd_opt(year, month, day).expect("a date");
    let wait = (7 - u64::from(day.weekday().num_days_from_monday())) % 7;
    crate::calendar::instant((day + Days::new(wait)).and_hms_opt(6, 0, 0).expect("morning"))
}

/// The summer review of season `season`: who turns professional on 1 July. The Monday
/// before the third Saturday in May, by when a scholar must be told (PLYD Form 1, cl. 6).
pub fn summer(season: u16) -> SimInstant {
    monday(season, 5, 10)
}

/// A boy of the academy of `team` who came in in July of `season`.
pub fn boy_id(season: u16, team: TeamId, place: u8) -> PersonId {
    contract::joiner_id(false, season, team, place)
}

/// The season a boy came in, by his id.
pub fn came_in(person: PersonId) -> u16 {
    (person.0 >> 24 & 0x7fff) as u16
}

pub(crate) fn place_of(person: PersonId) -> u8 {
    (person.0 & 0xff) as u8
}

/// What a boy brought with him at 15.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Build {
    pub born: NaiveDate,
    /// Years ahead of his age in growing up (`Simulated::maturation`).
    pub maturation: f64,
    /// What he will become against his intake, in z.
    pub promise: f64,
}

impl Build {
    /// How much better he looks today for being older or bigger than the rest of his year.
    /// It is gone by the time everyone has grown up.
    pub fn ahead(&self) -> f64 {
        let first = NaiveDate::from_ymd_opt(self.born.year() - i32::from(self.born.month() < 9), 9, 1).expect("a date");
        let elapsed = (self.born - first).num_days() as f64 / 365.0;
        OLDER * (0.5 - elapsed) + EARLIER * self.maturation
    }

    /// His level against his intake's middle.
    pub fn now(&self) -> f64 {
        self.promise + self.ahead()
    }
}

/// The boy who got a place: of `CANDIDATES` born in one school year (1 September to 31
/// August, which is how the league's Rule 2.3 has it), the one who looked best. Early
/// birthdays and early growth look like talent, so a kept year is older and bigger than
/// the country's.
pub(crate) fn build(rng: &WorldRng, person: PersonId) -> Build {
    let school = i32::from(came_in(person)) - 16;
    let first = NaiveDate::from_ymd_opt(school, 9, 1).expect("a date");
    let mut best: Option<(f64, Build)> = None;
    for k in 0..CANDIDATES {
        let draws = rng.stream(SUB_INTAKE, person.0, u64::from(k), CANDIDATE);
        let boy = Build {
            born: first + Days::new((365.0 * libm::pow(draws.unit(0), SKEW)) as u64),
            maturation: GROWTH_SD * normal(draws, 1).clamp(-2.5, 2.5),
            promise: POOL_SD * normal(draws, 2),
        };
        let looks = boy.now() + LOOK_SD * normal(draws, 3);
        if best.is_none_or(|(most, _)| looks > most) {
            best = Some((looks, boy));
        }
    }
    best.expect("somebody was looked at").1
}

/// His birthday, which nobody has to guess.
pub(crate) fn born(rng: &WorldRng, person: PersonId) -> NaiveDate {
    build(rng, person).born
}

/// His age in years at `at`.
pub(crate) fn age(born: NaiveDate, at: SimInstant) -> f64 {
    (at.seconds() - midnight(born).seconds()) as f64 / (365.25 * 86_400.0)
}

/// How good a year it is for the academy of `team`.
pub(crate) fn year(rng: &WorldRng, team: TeamId, season: u16) -> f64 {
    YEAR_SD * normal(rng.stream(SUB_INTAKE, team.0, u64::from(season), YEAR_GROUP), 0)
}

/// The position group of a boy, by the outfield shape of his club's squad. Every year has
/// one goalkeeper.
pub(crate) fn group(rng: &WorldRng, person: PersonId, shape: &[usize; 4]) -> usize {
    if place_of(person) == 0 {
        return 0;
    }
    let total: usize = shape[1..].iter().sum();
    let mut ticket = (rng.stream(SUB_INTAKE, person.0, 0, PLACE).unit(0) * total as f64) as usize;
    (1..4).find(|&g| if ticket < shape[g] { true } else { ticket -= shape[g]; false }).unwrap_or(3)
}

/// Points and spread of a year group each half year from the July it came in, about its
/// club's level plus `START` and `Category::reach`: what is usual there (**measured**,
/// `diag_youth_years`).
const USUAL: [(f64, f64); 7] = [
    (1.25, 1.69), (2.69, 1.75), (3.94, 1.90), (5.06, 2.01), (6.06, 2.14), (6.97, 2.22), (7.78, 2.32),
];

/// The same under development model 3.
const USUAL_3: [(f64, f64); 7] = [
    (1.24, 1.67), (1.81, 1.54), (2.30, 1.46), (2.75, 1.41), (3.14, 1.39), (3.50, 1.38), (3.82, 1.39),
];

fn year_groups(model: u8) -> &'static [(f64, f64); 7] {
    if model >= 3 { &USUAL_3 } else { &USUAL }
}

/// What is known of a boy before anybody looks at him: the usual one of his year, `years`
/// after they came in.
pub(crate) fn usual(model: u8, start: f64, years: f64) -> Reading {
    let table = year_groups(model);
    let x = (2.0 * years).clamp(0.0, USUAL.len() as f64 - 1.0);
    let k = (x as usize).min(USUAL.len() - 2);
    let t = x - k as f64;
    let of = |f: fn((f64, f64)) -> f64| (1.0 - t) * f(table[k]) + t * f(table[k + 1]);
    Reading::new(start + of(|u| u.0), of(|u| u.1))
}

/// The error of his own coaches' reading at `age`, in points: 1.5 at 15, 0.6 at 18, which is
/// what a club knows its professionals to.
pub(crate) fn coaches_error(age: f64) -> f64 {
    0.6 + 0.3 * (18.0 - age).clamp(0.0, 3.0)
}

/// What a rival's academy makes of him from youth matches.
const PUBLIC_ERROR: f64 = 2.0;

/// What is known of a boy at `level` points: by his own club, or by everybody else. The
/// error is one draw for each, so waiting tells his club more only as he grows up.
pub(crate) fn view(rng: &WorldRng, person: PersonId, level: f64, age: f64, usual: Reading, ours: bool) -> View {
    let (kind, sd) = if ours { (COACHES, coaches_error(age)) } else { (PUBLIC, PUBLIC_ERROR) };
    let error = normal(rng.stream(SUB_REVIEW, person.0, 0, kind), 0);
    scouting::view([usual, Reading::new(level + sd * error, sd)]).expect("two readings")
}

/// The error of what the recruiters say of one boy of the year to come, in points, `left`
/// seconds before he joins: 2.4 in January, 1.6 by July; nothing is said before January.
pub(crate) fn word_error(left: i64) -> Option<f64> {
    let half_years = left as f64 / (181.0 * 86_400.0);
    (0.0..=1.0).contains(&half_years).then_some(1.6 + 0.8 * half_years)
}

/// What they say of a boy `level` points better than the usual one: a prior and one look.
pub(crate) fn word(model: u8, rng: &WorldRng, person: PersonId, level: f64, error: f64) -> View {
    let miss = error * normal(rng.stream(SUB_REVIEW, person.0, 0, WORD), 0);
    against_usual(model, level, miss, error, year_groups(model)[0].1)
}

/// What they say of the whole year of `boys`, which is `mean` points better than a usual
/// one. A year's mean is known better than a boy, and varies less.
pub(crate) fn word_on_year(model: u8, rng: &WorldRng, team: TeamId, season: u16, mean: f64, boys: u8, error: f64) -> View {
    let error = 0.4 * error;
    let miss = error * normal(rng.stream(SUB_REVIEW, team.0, u64::from(season), WORD_ON_YEAR), 0);
    let shared = (YEAR_SD * scouting::POINT).powi(2);
    let own = year_groups(model)[0].1.powi(2) - shared;
    against_usual(model, mean, miss, error, (shared + own / f64::from(boys)).sqrt())
}

/// A reading of `level` that is out by `miss`, with what is usual (the first of `USUAL`)
/// taken off both.
fn against_usual(model: u8, level: f64, miss: f64, error: f64, spread: f64) -> View {
    let seen = Reading::new(level - year_groups(model)[0].0 + miss, error);
    scouting::view([Reading::new(0.0, spread), seen]).expect("two readings")
}

/// How much higher than today a boy's best level is still to come, in points, if he
/// plays every week, at each birthday from 15 to 19, as `scouting::GROWTH` has it for a
/// professional: the middles of eight equal parts (**measured**, `diag_youth_to_come`).
/// `START` and `ROOM` are set so that at 18 it is within a point of any other
/// 18-year-old's, whose table he is read by once he signs.
const TO_COME: [[f64; 8]; 5] = [
    [9.54, 10.88, 11.88, 12.72, 13.60, 14.55, 15.75, 17.73],
    [8.29, 9.50, 10.38, 11.15, 11.91, 12.83, 13.87, 15.63],
    [6.34, 7.42, 8.15, 8.80, 9.43, 10.16, 11.08, 12.56],
    [4.79, 5.67, 6.32, 6.85, 7.39, 7.99, 8.77, 10.07],
    [3.54, 4.29, 4.80, 5.28, 5.71, 6.21, 6.85, 7.99],
];

/// The same under development model 3.
const TO_COME_3: [[f64; 8]; 5] = [
    [3.83, 4.51, 4.96, 5.35, 5.79, 6.21, 6.75, 7.72],
    [3.27, 3.88, 4.34, 4.71, 5.08, 5.52, 6.02, 6.84],
    [2.40, 2.94, 3.35, 3.72, 4.04, 4.45, 4.95, 5.70],
    [1.70, 2.20, 2.56, 2.90, 3.20, 3.55, 4.03, 4.72],
    [1.26, 1.70, 2.02, 2.31, 2.58, 2.91, 3.32, 3.97],
];

/// How much less a boy has still to come for each point he is above the usual one of his
/// year, at each of those birthdays, as `scouting::PULL_3` (**measured**, `diag_youth_to_come`).
const PULL_3: [f64; 5] = [0.789, 0.720, 0.616, 0.503, 0.378];

/// `usual` is the level of the usual boy of his year today.
fn to_come(model: u8, age: f64, usual: f64) -> ToCome {
    let table = if model >= 3 { &TO_COME_3 } else { &TO_COME };
    let x = (age - 15.0).clamp(0.0, TO_COME.len() as f64 - 1.0);
    let k = (x as usize).min(TO_COME.len() - 2);
    let t = x - k as f64;
    let between = |a: f64, b: f64| (1.0 - t) * a + t * b;
    ToCome {
        amounts: std::array::from_fn(|i| between(table[k][i], table[k + 1][i])),
        pull: if model >= 3 { between(PULL_3[k], PULL_3[k + 1]) } else { 0.0 },
        usual,
    }
}

/// The chance he would be good enough for the first team if he played every week. Its
/// fourteenth man is about a point below the best fourteen's mean (`level`).
pub fn chance(model: u8, view: View, age: f64, usual: f64, level: f64) -> f64 {
    scouting::may_grow_to(view, &to_come(model, age, usual), level - 1.0)
}

/// The band his best level is in half the time.
pub fn peak(model: u8, view: View, age: f64, usual: f64) -> Peak {
    scouting::peak_of(view, &to_come(model, age, usual))
}

/// What can be decided about a boy.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Step {
    /// A scholarship in winter, a professional contract in summer.
    Offer,
    /// Another year as a scholar.
    Extend,
    Release,
}

/// The manager's word on one boy, which his next review follows.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Order {
    pub at: SimInstant,
    pub person: PersonId,
    pub step: Step,
}

#[cfg(test)]
mod tests;
