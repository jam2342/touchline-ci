//! What one club knows of another club's player (spec 05, `planning/m5-scouting-plan.md`).
//!
//! A level is known by readings of it: what is usual at his club, what the public makes of
//! him, and what the club's own scouts saw. Each reading is the level with an error of a
//! known size, so they add up by precision and the answer comes with its own error. A
//! scout has a lasting bias for each kind of player, which no number of matches averages
//! away. Pure arithmetic: `world::scouting` takes the readings.
//!
//! Levels and errors are in points of the 1-20 scale, three to a z. Every number is a
//! *prior* from spec 05 unless it says where it was fitted.

use crate::fmath::Exact as _;
use serde::{Deserialize, Serialize};

use crate::hidden::normal;
use crate::medical::normal_cdf;
use crate::rng::WorldRng;
use crate::{PersonId, Position, SimInstant, TeamId};

/// The scouting model new careers get with `--scouting`.
pub const MODEL: u8 = 1;

/// Spec 05 §8's subsystem, and its draw kinds.
pub(crate) const SUB_SCOUT: u16 = 0x0501;
/// The public's error about a player: one for everybody, all his career.
pub(crate) const PUBLIC: u16 = 4;
/// A scout's judgement and his kind of player.
const MAKE: u16 = 5;
/// A scout's bias about one kind of player.
const BIAS: u16 = 6;
/// His error in one match about one player.
pub(crate) const MATCH: u16 = 7;
/// A club's own look at a player in one window (`Scout::look`).
pub(crate) const LOOK: u16 = 8;
/// The match a scout with no orders goes to.
pub(crate) const ROUND: u16 = 9;

/// Points of the scale in one z.
pub const POINT: f64 = 3.0;
/// What ninety minutes watched live tell a perfect judge, in 1/points² (spec 05 §5.4: six
/// matches are 30 in 1/z²).
pub const LIVE: f64 = 5.0 / (POINT * POINT);
/// The attention one player gets when a scout has come for him, and what there is to share
/// among several (spec 05 §5.6).
pub const FOLLOWED: f64 = 0.80;
pub const SHARED: f64 = 2.4;
/// Drift in a level since it was read, in points a week^½: settled, and up to 21.
const DRIFT: (f64, f64) = (0.025 * POINT, 0.045 * POINT);

/// A reading of a level: its value and its precision (1/variance).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Reading {
    pub value: f64,
    pub info: f64,
}

/// What a set of readings comes to: a level and its standard deviation.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct View {
    pub mean: f64,
    pub sd: f64,
}

/// The standard deviations either side of the mean that hold 80% of the time.
pub const EIGHTY: f64 = 1.2816;

impl View {
    /// The range the level is in four times out of five, on the scale.
    pub fn range(&self) -> (f64, f64) {
        let on = |x: f64| x.clamp(1.0, 20.0);
        (on(self.mean - EIGHTY * self.sd), on(self.mean + EIGHTY * self.sd))
    }
}

impl Reading {
    pub fn new(value: f64, sd: f64) -> Reading {
        Reading { value, info: 1.0 / (sd * sd) }
    }

    /// The same reading `weeks` later: he has changed since by an amount nobody saw.
    pub fn aged(self, weeks: f64, young: bool) -> Reading {
        let q = if young { DRIFT.1 } else { DRIFT.0 };
        Reading { info: 1.0 / (1.0 / self.info + q * q * weeks.max(0.0)), ..self }
    }
}

/// Put independent readings together, each weighted by its precision.
pub fn combine(readings: impl IntoIterator<Item = Reading>) -> Option<Reading> {
    let (mut sum, mut info) = (0.0, 0.0);
    for r in readings.into_iter().filter(|r| r.info > 0.0) {
        sum += r.info * r.value;
        info += r.info;
    }
    (info > 0.0).then(|| Reading { value: sum / info, info })
}

/// One scout's readings of one player as a single reading. They share his bias, so
/// together they are never surer than it: `1 / (1/I + σ_b²)` (spec 05 §5.4).
pub fn together(readings: impl IntoIterator<Item = Reading>, bias_sd: f64) -> Option<Reading> {
    let r = combine(readings)?;
    Some(Reading { info: 1.0 / (1.0 / r.info + bias_sd * bias_sd), ..r })
}

/// The view a set of independent readings gives.
pub fn view(readings: impl IntoIterator<Item = Reading>) -> Option<View> {
    combine(readings).map(|r| View { mean: r.value, sd: r.info.sqrt().recip() })
}

/// How far the public sees into a division, 1 at the top, and the leagues abroad (`None`):
/// what is known of an experienced player when a career opens, and what ninety more
/// minutes add, both in 1/points².
fn coverage(division: Option<u8>) -> (f64, f64) {
    match division {
        Some(1) => (1.9, 0.030),
        Some(2) => (1.2, 0.020),
        Some(3) => (0.8, 0.013),
        Some(_) => (0.5, 0.008),
        None => (0.6, 0.0),
    }
}
/// The most the public ever knows: an error of 0.6 of a point, his own staff's.
const KNOWN: f64 = 2.8;
/// And the least: an error of two points, for a boy nobody has seen.
const UNKNOWN: f64 = 0.25;
/// What it knew two years ago counts half.
const FADES: f64 = 730.0;

/// The public's precision about a player `days` after he came to notice at `age`, with the
/// matches he has played since as (days ago, minutes).
pub fn public_info(division: Option<u8>, age: f64, days: f64, matches: impl IntoIterator<Item = (f64, f64)>) -> f64 {
    let (opening, ninety) = coverage(division);
    let half = |days: f64| (-days.max(0.0) / FADES).exact_exp2();
    // Known in full at 24, hardly at all at 17.
    let grown = ((age - 16.0) / 8.0).clamp(0.1, 1.0);
    let seen: f64 = matches.into_iter().map(|(ago, minutes)| half(ago) * minutes / 90.0).sum();
    (opening * grown * half(days) + ninety * seen).clamp(UNKNOWN, KNOWN)
}

/// A scout: his judgement on the 1-20 scale, and the kind of player he knows best.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Scout {
    pub club: TeamId,
    /// His number in the department, from 1.
    pub number: u8,
    pub judgement: f64,
    pub kind: Position,
}

const KINDS: [Position; 4] = [Position::Goalkeeper, Position::Defender, Position::Midfielder, Position::Forward];

/// How many scouts a club has: eight at the biggest of its world, two at the smallest.
/// `rank` runs from 0 for the best squad to 1.
pub fn heads(rank: f64) -> u8 {
    2 + (6.0 * (1.0 - rank).max(0.0).exact_powf(1.5)).round() as u8
}

impl Scout {
    /// A club's `number`th scout, the same all career. A bigger club has better ones.
    pub(crate) fn draw(rng: &WorldRng, club: TeamId, number: u8, rank: f64) -> Scout {
        let stream = rng.stream(SUB_SCOUT, club.0, u64::from(number), MAKE);
        let judgement = (9.0 + 6.0 * (1.0 - rank) + 2.5 * normal(stream, 0)).clamp(3.0, 20.0);
        // The first three know a line each, and the rest are spread by the draw.
        let kind = match number {
            1 => Position::Defender,
            2 => Position::Forward,
            3 => Position::Midfielder,
            _ => KINDS[stream.below(8, 4)],
        };
        Scout { club, number, judgement, kind }
    }

    /// What divides the precision of a match he watches (spec 05 §5.18).
    pub fn noise(&self, kind: Position) -> f64 {
        (2.4 - 0.07 * self.judgement) * if self.kind == kind { 0.85 } else { 1.1 }
    }

    /// The spread his bias about one kind of player was drawn from, in points.
    pub fn bias_sd(&self, kind: Position) -> f64 {
        let sd = POINT * (0.35 - 0.01 * self.judgement).clamp(0.15, 0.35);
        if self.kind == kind { 0.8 * sd } else { sd }
    }

    /// The precision of `minutes` watched with a share of his attention.
    pub fn info(&self, kind: Position, attention: f64, minutes: f64) -> f64 {
        LIVE * attention * (minutes / 90.0).clamp(0.0, 1.0) / self.noise(kind)
    }

    fn id(&self) -> u64 {
        self.club.0 << 8 | u64::from(self.number)
    }

    /// His bias about one kind of player, in points. Never shown.
    pub(crate) fn bias(&self, rng: &WorldRng, kind: Position) -> f64 {
        let k = KINDS.iter().position(|&p| p == kind).expect("four kinds") as u64;
        self.bias_sd(kind) * normal(rng.stream(SUB_SCOUT, self.id(), k, BIAS), 0)
    }

    /// What he makes of a level of `truth` with a precision of `info`: his bias, and an
    /// error of his own for `event` (a match, or a window), the `part`th of that look.
    pub(crate) fn read(&self, rng: &WorldRng, person: PersonId, kind: Position, truth: f64, info: f64, event: (u16, u64), part: u32) -> Reading {
        let stream = rng.stream(SUB_SCOUT, person.0, event.1 << 24 ^ self.id(), event.0);
        Reading { value: truth + self.bias(rng, kind) + normal(stream, part) / info.sqrt(), info }
    }
}

/// The matches a club sends a scout to before it makes up its mind about a player, and how
/// many scouts it asks.
pub const LOOKS: f64 = 3.0;
pub const ASKED: usize = 2;

/// The scouts a department asks about one kind of player: those who will tell it most.
pub fn asked(scouts: &[Scout], kind: Position) -> impl Iterator<Item = &Scout> {
    let worth = |s: &Scout| 1.0 / (1.0 / (LOOKS * s.info(kind, FOLLOWED, 90.0)) + s.bias_sd(kind).powi(2));
    let mut order: Vec<&Scout> = scouts.iter().collect();
    order.sort_by(|a, b| worth(b).total_cmp(&worth(a)).then(a.number.cmp(&b.number)));
    order.into_iter().take(ASKED)
}

/// One part of a player's game in a report: its name, and the attributes it averages (by
/// catalogue index).
pub struct Skill {
    pub name: &'static str,
    parts: &'static [usize],
    /// How far a player's own stands from what his level and position say, in points,
    /// over an opening and two seasons (`diag_scouting_skills`).
    spread: f64,
}

const fn skill(name: &'static str, parts: &'static [usize], spread: f64) -> Skill {
    Skill { name, parts, spread }
}

/// The parts of an outfielder's game and of a goalkeeper's.
const OUTFIELD: [Skill; 9] = [
    skill("Passing", &[0, 1, 12], 0.93),
    skill("Crossing and dead balls", &[2, 3], 1.3),
    skill("On the ball", &[4, 5], 1.13),
    skill("Finishing", &[6, 7], 1.46),
    skill("In the air", &[8, 28], 1.12),
    skill("Defending", &[9, 15, 17], 0.95),
    skill("Pace", &[23, 24], 1.55),
    skill("Strength and stamina", &[20, 27, 29, 30], 0.92),
    skill("Reading and nerve", &[13, 14, 21, 22], 0.9),
];
const KEEPING: [Skill; 4] = [
    skill("Shot-stopping", &[31, 33, 34], 0.81),
    skill("Handling and crosses", &[32, 37, 39], 0.95),
    skill("Feet and sweeping", &[35, 36, 38], 0.78),
    skill("Reading and nerve", &[13, 14, 21, 22], 0.9),
];
/// How much harder one part of his game is to judge than the whole: the share of a match's
/// precision it gets.
pub const PART: f64 = 0.5;

pub fn skills(kind: Position) -> &'static [Skill] {
    if kind == Position::Goalkeeper { &KEEPING } else { &OUTFIELD }
}

impl Skill {
    fn mean(&self, of: impl Fn(usize) -> f64) -> f64 {
        10.5 + POINT * self.parts.iter().map(|&k| of(k)).sum::<f64>() / self.parts.len() as f64
    }

    /// His own, in points.
    pub(crate) fn truth(&self, attributes: &crate::attributes::Attributes) -> f64 {
        self.mean(|k| attributes.get(k).unwrap_or(-3.0))
    }

    /// What his level and position say it is: three points of level are 0.45 of an
    /// attribute z in the squads the engine is calibrated on.
    pub(crate) fn usual(&self, place: crate::positions::Pos, level: View) -> Reading {
        let means = crate::v2::skills::generated_means(place);
        let slope = crate::v2::skills::BASE_SPREAD;
        let value = self.mean(|k| means[k]) + slope * (level.mean - 10.5 - POINT * crate::engine::LEAGUE_MEAN_Z);
        Reading::new(value, self.spread.exact_hypot(slope * level.sd))
    }
}

/// All there is for a scout to read about a player: his level, then each of `skills`, in
/// points.
pub(crate) fn game(kind: Position, ability: u8, attributes: &crate::attributes::Attributes) -> Box<[f32]> {
    std::iter::once(f64::from(ability)).chain(skills(kind).iter().map(|s| s.truth(attributes))).map(|x| x as f32).collect()
}

/// How much higher than today a regular's best level is still to come, in points, at each
/// age from 16 to 30 (nothing after): the middles of eight equal parts of the players
/// (`diag_scouting_growth`).
const GROWTH: [[f64; 8]; 15] = [
    [5.41, 6.69, 7.58, 8.38, 9.26, 10.19, 11.23, 13.02],
    [5.37, 6.55, 7.47, 8.13, 8.88, 9.75, 10.88, 12.82],
    [4.68, 5.78, 6.64, 7.36, 8.13, 8.93, 9.94, 11.72],
    [4.06, 5.12, 5.86, 6.56, 7.16, 7.94, 8.80, 10.61],
    [3.21, 4.09, 4.79, 5.29, 5.90, 6.60, 7.53, 9.15],
    [2.49, 3.27, 3.86, 4.32, 4.86, 5.45, 6.20, 7.57],
    [1.76, 2.46, 2.91, 3.40, 3.86, 4.39, 4.95, 6.34],
    [1.17, 1.71, 2.10, 2.43, 2.80, 3.20, 3.71, 4.73],
    [0.72, 1.09, 1.38, 1.64, 1.90, 2.19, 2.72, 3.65],
    [0.30, 0.59, 0.78, 0.96, 1.17, 1.43, 1.78, 2.39],
    [0.07, 0.20, 0.32, 0.46, 0.62, 0.79, 1.06, 1.53],
    [0.00, 0.03, 0.07, 0.13, 0.20, 0.30, 0.43, 0.85],
    [0.00, 0.00, 0.01, 0.03, 0.05, 0.08, 0.15, 0.32],
    [0.00, 0.00, 0.00, 0.00, 0.01, 0.02, 0.03, 0.09],
    [0.0; 8],
];

/// The same under development model 3, where what is left at 30 (0.03 at most) is nothing.
const GROWTH_3: [[f64; 8]; 15] = [
    [2.57, 3.19, 3.55, 3.91, 4.27, 4.68, 5.12, 5.96],
    [2.55, 3.09, 3.50, 3.80, 4.11, 4.49, 4.97, 5.93],
    [2.27, 2.76, 3.12, 3.44, 3.79, 4.13, 4.59, 5.37],
    [1.95, 2.44, 2.79, 3.10, 3.35, 3.68, 4.08, 4.89],
    [1.58, 2.01, 2.32, 2.55, 2.83, 3.13, 3.51, 4.25],
    [1.26, 1.65, 1.93, 2.13, 2.36, 2.65, 2.95, 3.53],
    [0.93, 1.29, 1.52, 1.72, 1.92, 2.13, 2.44, 3.05],
    [0.67, 0.94, 1.11, 1.28, 1.45, 1.60, 1.85, 2.35],
    [0.40, 0.62, 0.77, 0.91, 1.04, 1.19, 1.44, 1.83],
    [0.20, 0.37, 0.49, 0.59, 0.69, 0.81, 0.97, 1.29],
    [0.05, 0.17, 0.26, 0.33, 0.41, 0.50, 0.62, 0.90],
    [0.00, 0.04, 0.10, 0.15, 0.19, 0.24, 0.32, 0.52],
    [0.00, 0.00, 0.02, 0.05, 0.07, 0.10, 0.14, 0.26],
    [0.00, 0.00, 0.00, 0.01, 0.02, 0.03, 0.04, 0.09],
    [0.0; 8],
];

/// What a player may become: his best level from now on if he plays every week. Half the
/// time it is between the ends.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
pub struct Peak {
    pub low: f64,
    pub middle: f64,
    pub high: f64,
}

/// Under model 3 a player better than the usual one of his age has less still to come: this
/// much of every point he is above him, at each age as `GROWTH_3` (`diag_scouting_growth`,
/// where the eight amounts are the usual man's).
const PULL_3: [f64; 15] = [
    0.726, 0.704, 0.651, 0.645, 0.579, 0.503, 0.433, 0.343, 0.278, 0.191,
    0.124, 0.067, 0.028, 0.009, 0.0,
];

/// What is still to come for somebody: eight equally likely amounts for the usual one of his
/// age, and how much less there is for each point he is above `usual`.
#[derive(Clone, Copy, Debug)]
pub(crate) struct ToCome {
    pub amounts: [f64; 8],
    pub pull: f64,
    pub usual: f64,
}

/// What is still to come at `age` under a development model.
fn growth(model: u8, age: f64) -> ToCome {
    let table = if model >= 3 { &GROWTH_3 } else { &GROWTH };
    let x = (age - 16.0).clamp(0.0, GROWTH.len() as f64 - 1.0);
    let (k, t) = ((x as usize).min(GROWTH.len() - 2), x - x.floor().min(GROWTH.len() as f64 - 2.0));
    let between = |a: f64, b: f64| (1.0 - t) * a + t * b;
    ToCome {
        amounts: std::array::from_fn(|i| between(table[k][i], table[k + 1][i])),
        pull: if model >= 3 { between(PULL_3[k], PULL_3[k + 1]) } else { 0.0 },
        usual: crate::development::usual_level(age),
    }
}

/// The chance that a level known as `view` is `need` or more.
pub fn good_enough(view: View, need: f64) -> f64 {
    normal_cdf((view.mean - need) / view.sd)
}

/// The chance that his best level still to come is `need` or more. It reads the view and
/// his age and nothing else, so two players seen alike are judged alike (spec 05 §5.14).
pub fn may_become(model: u8, view: View, age: f64, need: f64) -> f64 {
    may_grow_to(view, &growth(model, age), need)
}

/// `may_become` for somebody with this still to come. His best level `P` follows from
/// today's `L`: `P = L + max(0, g - pull (L - usual))`, which rises with `L`, so he gets to
/// `need` from one level of today on.
pub(crate) fn may_grow_to(view: View, of: &ToCome, need: f64) -> f64 {
    let from = |g: &f64| need.min((need - of.pull * of.usual - g) / (1.0 - of.pull));
    of.amounts.iter().map(|g| good_enough(view, from(g))).sum::<f64>() / of.amounts.len() as f64
}

/// The band his best level is in half the time.
pub fn peak(model: u8, view: View, age: f64) -> Peak {
    peak_of(view, &growth(model, age))
}

/// `peak` for somebody with this still to come.
pub(crate) fn peak_of(view: View, of: &ToCome) -> Peak {
    let at = |share: f64| {
        let reach = of.amounts.iter().copied().fold(0.0, f64::max) + 6.0 * view.sd + of.pull * (view.mean - of.usual).abs();
        let (mut low, mut high) = (view.mean - reach, view.mean + reach);
        for _ in 0..40 {
            let half = 0.5 * (low + high);
            if may_grow_to(view, of, half) > 1.0 - share { low = half } else { high = half }
        }
        (0.5 * (low + high)).clamp(1.0, 20.0)
    };
    Peak { low: at(0.25), middle: at(0.5), high: at(0.75) }
}

/// How far apart two independent views are, in standard errors of the difference. Past 1
/// they differ, and past 2 one of them is wrong (spec 05 §5.18).
pub fn apart(a: View, b: View) -> f64 {
    (a.mean - b.mean) / a.sd.exact_hypot(b.sd)
}

/// What a scout is told to do, from `at` until he is told something else.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase", rename_all_fields = "camelCase")]
pub enum Task {
    /// Watch one player's next `matches` matches.
    Player { person: PersonId, matches: u8 },
    /// Watch a club's next `matches`, and its players of his kind.
    Club { team: TeamId, matches: u8 },
    /// Go to a match a week in one division.
    Division { division: u8 },
}

/// One order to a scout, as the save keeps it.
#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Order {
    pub at: SimInstant,
    pub scout: u8,
    pub task: Task,
}

/// The manager's scouting as the save keeps it (in the managed plan's row): his orders and
/// his shortlist, each as dated facts. What the scouts saw follows from these.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Desk {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub orders: Vec<Order>,
    /// Players put on the shortlist (`true`) or taken off it.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub listed: Vec<(SimInstant, PersonId, bool)>,
}

impl Desk {
    pub fn is_empty(&self) -> bool {
        self.orders.is_empty() && self.listed.is_empty()
    }

    /// The players on the shortlist at `at`, of those put there from `since` on, in order.
    pub fn shortlist(&self, since: SimInstant, at: SimInstant) -> Vec<PersonId> {
        let mut list = Vec::new();
        for &(_, person, on) in self.listed.iter().filter(|(when, ..)| (since..=at).contains(when)) {
            list.retain(|&p| p != person);
            if on {
                list.push(person);
            }
        }
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, within: f64) {
        assert!((a - b).abs() < within, "{a} is not {b}");
    }

    fn scout(judgement: f64, kind: Position) -> Scout {
        Scout { club: TeamId(1), number: 1, judgement, kind }
    }

    /// Spec 05 §5.4's figures, in z: six matches of information 30 are worth 8.1 from a
    /// generalist (bias 0.30) and 17.9 from a specialist (0.15), and a hundred matches by
    /// the generalist never pass 1/0.09 = 11.1.
    #[test]
    fn repeats_never_average_a_bias_away() {
        let matches = |n: usize| std::iter::repeat_n(Reading { value: 1.0, info: 5.0 }, n);
        close(together(matches(6), 0.30).unwrap().info, 1.0 / (1.0 / 30.0 + 0.09), 1e-12);
        close(together(matches(6), 0.30).unwrap().info, 8.1, 0.05);
        close(together(matches(6), 0.15).unwrap().info, 17.9, 0.05);
        close(together(matches(20), 0.30).unwrap().info, 10.0, 1e-9);
        assert!(together(matches(1_000_000), 0.30).unwrap().info < 1.0 / 0.09);
    }

    /// Spec 05 §5.5's ageing: information 20 (in 1/z²) is 15.1 after 26 weeks at 0.025 z.
    #[test]
    fn an_old_reading_counts_for_less() {
        let z = 1.0 / (POINT * POINT);
        let aged = Reading { value: 3.0, info: 20.0 * z }.aged(26.0, false);
        close(aged.info / z, 15.1, 0.05);
        close(aged.info / z, 1.0 / (1.0 / 20.0 + 0.025 * 0.025 * 26.0), 1e-9);
        assert_eq!(aged.value, 3.0);
        assert!(Reading { value: 3.0, info: 1.0 }.aged(26.0, true).info < Reading { value: 3.0, info: 1.0 }.aged(26.0, false).info);
        // Nothing is learnt by waiting, and nothing lost at once.
        close(Reading { value: 3.0, info: 1.0 }.aged(0.0, true).info, 1.0, 1e-12);
    }

    /// Two readings of 10 ± 1 and 13 ± 0.5: weights 1 and 4, so 12.4 ± 1/√5.
    #[test]
    fn readings_add_by_precision() {
        let v = view([Reading::new(10.0, 1.0), Reading::new(13.0, 0.5)]).unwrap();
        close(v.mean, 12.4, 1e-12);
        close(v.sd, 5f64.sqrt().recip(), 1e-12);
        assert_eq!(view([]), None);
        // The order they came in does not matter.
        let all = [Reading::new(7.0, 2.0), Reading::new(9.0, 1.5), Reading::new(8.0, 0.7)];
        let back = view(all.iter().rev().copied()).unwrap();
        close(view(all).unwrap().mean, back.mean, 1e-12);
    }

    /// Spec 05 §5.18's scouts: judgement 20 divides a match by 1.0 and errs by 0.15 z,
    /// judgement 10 by 1.7 and 0.25; his own kind of player ×0.85 and ×0.8, others ×1.1.
    #[test]
    fn better_judges_see_more() {
        use Position::{Defender, Forward};
        close(scout(20.0, Defender).noise(Forward), 1.1, 1e-12);
        close(scout(10.0, Defender).noise(Defender), 1.7 * 0.85, 1e-12);
        close(scout(20.0, Defender).bias_sd(Forward), 0.45, 1e-12);
        close(scout(10.0, Defender).bias_sd(Defender), 0.75 * 0.8, 1e-12);
        // Six full matches by a perfect judge with nothing else to look at: 30 in 1/z².
        close(6.0 * LIVE * 9.0, 30.0, 1e-12);
        let scouts = [scout(12.0, Forward), Scout { number: 2, ..scout(12.0, Defender) }, Scout { number: 3, ..scout(18.0, Forward) }];
        let order: Vec<u8> = asked(&scouts, Defender).map(|s| s.number).collect();
        assert_eq!(order, [3, 2]);
        assert_eq!((heads(0.0), heads(1.0)), (8, 2));
    }

    /// What the public knows: more of the top division, more of the grown, more of those
    /// who play, and never more than his own staff.
    #[test]
    fn the_public_knows_who_it_has_seen() {
        let info = |division, age, days| public_info(division, age, days, []);
        assert!(info(Some(1), 27.0, 0.0) > info(Some(2), 27.0, 0.0));
        assert!(info(Some(2), 27.0, 0.0) > info(None, 27.0, 0.0));
        assert!(info(Some(1), 27.0, 0.0) > info(Some(1), 19.0, 0.0));
        close(info(Some(1), 27.0, 730.0), 0.95, 1e-12);
        // Nobody has seen him: two points either way.
        close(info(Some(3), 17.0, 0.0).sqrt().recip(), 2.0, 1e-12);
        // A regular in the top division settles where the fade meets 35 matches a year:
        // 0.03 · 35 a year against ln 2 / 2, or 3.03, past the most anyone knows.
        let regular = (0..380).map(|k| (f64::from(k) * 365.25 / 35.0, 90.0));
        close(public_info(Some(1), 27.0, 1e6, regular.clone()), KNOWN, 1e-12);
        // In the fourth it is 0.81.
        close(public_info(Some(4), 27.0, 1e6, regular), 0.008 * 35.0 / (2f64.ln() / 2.0), 0.02);
    }

    /// The chance is the share of today's levels that lead to `need`, summed over 20,000
    /// slices of the view: each level grows by its amount less the pull, and never shrinks.
    #[test]
    fn a_good_boys_growth_is_pulled_back() {
        let of = ToCome { amounts: [0.1, 0.5, 1.0, 1.5, 2.0, 2.6, 3.4, 5.0], pull: 0.4, usual: 9.0 };
        for view in [View { mean: 12.0, sd: 1.5 }, View { mean: 7.0, sd: 1.0 }] {
            for need in [8.0, 10.0, 12.5, 15.0] {
                let slices = 20_000;
                let share: f64 = (0..slices).map(|k| {
                    let z = -8.0 + 16.0 * (f64::from(k) + 0.5) / f64::from(slices);
                    let level = view.mean + view.sd * z;
                    let made = of.amounts.iter().filter(|g| level + (*g - of.pull * (level - of.usual)).max(0.0) >= need).count();
                    made as f64 / 8.0 * libm::exp(-z * z / 2.0) / (2.0 * std::f64::consts::PI).sqrt() * 16.0 / f64::from(slices)
                }).sum();
                close(may_grow_to(view, &of, need), share, 1e-3);
            }
        }
    }

    /// What a grown player may become is what he is: the band is the middle half of a
    /// normal, 0.6745 of an error either side, and the chance of 1.5 errors more is 6.68%.
    /// A boy's is higher and wider, and nobody is ever less likely to become good enough
    /// than to be it already.
    #[test]
    fn a_peak_is_today_and_what_is_to_come() {
        let v = View { mean: 10.0, sd: 2.0 };
        let grown = peak(3, v, 34.0);
        close(grown.low, 10.0 - 2.0 * 0.67449, 1e-4);
        close(grown.middle, 10.0, 1e-6);
        close(grown.high, 10.0 + 2.0 * 0.67449, 1e-4);
        close(good_enough(v, 13.0), 0.066807, 1e-6);
        // Known exactly at 16, half of them reach what the middle two of the eight do.
        let sure = View { mean: 5.0, sd: 1e-3 };
        let of = growth(3, 16.0);
        let boy = peak(3, sure, 16.0);
        let best = |k: usize| 5.0 + (of.amounts[k] - of.pull * (5.0 - of.usual)).max(0.0);
        assert!(best(3) - 0.01 < boy.middle && boy.middle < best(4) + 0.01, "{boy:?}");
        close(may_become(3, sure, 16.0, 0.5 * (best(5) + best(6))), 0.25, 1e-9);
        for age in 16..34 {
            let (now, next) = (peak(3, v, f64::from(age)), peak(3, v, f64::from(age) + 1.0));
            assert!(now.low >= next.low - 1e-9 && now.middle >= next.middle - 1e-9 && now.high >= next.high - 1e-9, "{age}");
            assert!(growth(3, f64::from(age)).amounts.windows(2).all(|g| g[0] <= g[1]));
            for need in [8.0, 10.0, 14.0] {
                assert!(may_become(3, v, f64::from(age), need) >= good_enough(v, need));
            }
        }
        // 3-4-5: views 5 apart with errors of 3 and 4 are one standard error apart.
        close(apart(View { mean: 12.0, sd: 3.0 }, View { mean: 7.0, sd: 4.0 }), 1.0, 1e-12);
    }

    /// Over many scouts and players the errors are as big as they claim: the truth is
    /// within a view's 80% range 80% of the time, whoever looks and however often.
    #[test]
    fn the_ranges_are_honest() {
        let rng = WorldRng::new(9);
        for (judgement, matches) in [(6.0, 1), (12.0, 3), (19.0, 30)] {
            let (mut within, mut z2, n) = (0, 0.0, 4_000);
            for k in 0..n {
                let s = Scout { club: TeamId(k), ..scout(judgement, Position::Defender) };
                let (truth, kind) = (6.0 + (k % 9) as f64, KINDS[(k % 4) as usize]);
                let info = s.info(kind, FOLLOWED, 90.0);
                let seen = (0..matches).map(|m| s.read(&rng, PersonId(k), kind, truth, info, (MATCH, m), 0));
                let v = view(together(seen, s.bias_sd(kind))).unwrap();
                within += u32::from((truth - v.mean).abs() < EIGHTY * v.sd);
                z2 += ((truth - v.mean) / v.sd).powi(2);
            }
            // Four standard errors of a share of 0.8, and of a mean square of 1.
            let n = n as f64;
            close(f64::from(within) / n, 0.8, 4.0 * (0.16 / n).sqrt());
            close(z2 / n, 1.0, 4.0 * (2.0 / n).sqrt());
        }
    }
}
