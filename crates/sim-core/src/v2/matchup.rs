//! What one plan is worth against another beyond what each is worth to anybody (spec 03
//! §5.9's matchup term `M`): a surrogate fitted offline on the engine, so a manager can
//! weigh a rival's usual plan without playing the match first.

use rayon::prelude::*;
use serde::Serialize;

use super::career::PRESS_S;
use super::matrix::both_venues;
use super::tactics::{Formation, Instructions};
use super::{Plan, Squads};
use crate::rng::WorldRng;
use crate::{TeamId, WorldError};

/// The settings the surrogate reads, each on a scale from −1 to 1 about its middle.
pub const SETTINGS: usize = 14;
pub const NAMES: [&str; SETTINGS] = [
    "line", "press", "directness", "counter-press", "tempo", "width", "risk", "counter",
    "compactness", "marking", "directness and tempo", "line and press", "long throw", "trap",
];

/// The settings with a middle to be best or worst in.
const SQUARED: [usize; 9] = [0, 1, 2, 4, 5, 6, 7, 8, 9];

/// The middle and the reach of the line and the press that AI plans use (`house_plan`).
const LINE: [f64; 2] = [-0.2, 0.6];
const PRESS: [f64; 2] = [0.525, 0.425];

/// A plan's settings on the surrogate's scales.
pub fn settings(plan: &Plan) -> [f64; SETTINGS] {
    let orders = plan.instructions;
    let line = (plan.line - LINE[0]) / LINE[1];
    let press = (plan.press - PRESS[0]) / PRESS[1];
    [
        line,
        press,
        f64::from(plan.directness),
        if plan.counter_press_s > 0.0 { 1.0 } else { -1.0 },
        f64::from(orders.tempo),
        f64::from(orders.width) / 2.0,
        f64::from(orders.risk) / 2.0,
        f64::from(orders.counter),
        f64::from(orders.compact),
        f64::from(orders.marking),
        f64::from(plan.directness * orders.tempo),
        line * press,
        if plan.long_throw { 1.0 } else { -1.0 },
        if orders.trap > 0 { 1.0 } else { -1.0 },
    ]
    .map(|x: f64| x.clamp(-1.0, 1.0))
}

/// What a plan is worth to anybody, by setting: its term in the setting and in its square,
/// in expected goals a match. Like `AGAINST`, the mean of two fits of 250,000 pairs of drawn
/// plans each (`sim-cli v2 matrix --fit 250000 --seed 1|2`), without the terms inside three
/// errors. The two fits' 91 matchup terms differ by a χ² of 91.
const OWN: [f64; SETTINGS] =
    [-0.038, 0.022, 0.0, 0.0215, 0.0, 0.0235, -0.0235, 0.0115, -0.0665, 0.022, 0.0, 0.0165, 0.007, 0.0035];
const SQUARE: [f64; SETTINGS] =
    [-0.046, -0.08, 0.0, 0.0, -0.023, -0.031, 0.0, 0.0065, -0.027, 0.03, 0.0, 0.0, 0.0, 0.0];
/// `(i, j, K_ij)` for `i < j`: what setting `i` at its top gains on `j` at its top, beyond
/// what each is worth to anybody. `K_ji = −K_ij`.
const AGAINST: [(usize, usize, f64); 19] = [
    (0, 1, 0.024), (0, 2, -0.0205), (0, 3, 0.006), (0, 4, -0.0575), (0, 5, -0.0335),
    (0, 6, 0.006), (0, 7, -0.0185), (0, 8, 0.01), (0, 9, 0.0145), (1, 2, 0.009),
    (1, 4, -0.01), (1, 5, -0.006), (3, 7, 0.0045), (4, 8, 0.0115), (4, 11, 0.01),
    (5, 8, 0.03), (5, 9, 0.0065), (5, 11, -0.0085), (5, 13, -0.0025),
];

/// What a side of these settings is worth to anybody.
fn worth(ours: &[f64; SETTINGS]) -> f64 {
    (0..SETTINGS).map(|i| OWN[i] * ours[i] + SQUARE[i] * ours[i] * ours[i]).sum()
}

/// What each of our settings gains on a rival of these settings, beyond what it is worth to
/// anybody. The matchup is linear in what the rival plays, so on a rival who varies it is
/// what we gain on his average.
fn pull(theirs: &[f64; SETTINGS]) -> [f64; SETTINGS] {
    let mut pull = [0.0; SETTINGS];
    for &(i, j, k) in &AGAINST {
        pull[i] += k * theirs[j];
        pull[j] -= k * theirs[i];
    }
    pull
}

fn along(ours: &[f64; SETTINGS], pull: &[f64; SETTINGS]) -> f64 {
    ours.iter().zip(pull).map(|(x, v)| x * v).sum()
}

/// How a side usually sets up: the average of the plans it kicked off with, the last ones
/// counting most.
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
pub struct Usual {
    /// The matches behind it, faded.
    pub matches: f64,
    sum: [f64; SETTINGS],
}

/// A week leaves this much of a side's habits: half of them in ten weeks.
const WEEK: f64 = 0.933;
/// Matches as good as the doubt a scout starts with (§5.8's shrinkage).
const DOUBT: f64 = 6.0;
/// Fewer matches than this say nothing.
const ENOUGH: f64 = 3.0;

impl Usual {
    pub fn fade(&mut self) {
        self.matches *= WEEK;
        self.sum = self.sum.map(|x| x * WEEK);
    }

    pub fn add(&mut self, plan: &Plan, weight: f64) {
        self.matches += weight;
        for (sum, x) in self.sum.iter_mut().zip(settings(plan)) {
            *sum += weight * x;
        }
    }

    /// What each of our settings is expected to gain on this side: its average plan, shrunk
    /// towards a side of no habits by how little has been seen.
    fn pull(&self) -> Option<[f64; SETTINGS]> {
        (self.matches >= ENOUGH).then(|| pull(&self.sum.map(|x| x / (self.matches + DOUBT))))
    }
}

/// One change a manager can make to a plan for a match, in words that finish "They could".
struct Turn {
    label: &'static str,
    make: fn(&mut Plan),
}

/// How far a match's plan moves the line and the press from the house plan's.
const LINE_STEP: f64 = 0.3;
const PRESS_STEP: f64 = 0.2;

/// Every single change. The long throw and the counter-press are not here: those are ideas a
/// club takes up over weeks (`world::ideas`).
const TURNS: [Turn; 17] = [
    Turn { label: "hold a higher line", make: |p| p.line = (p.line + LINE_STEP).min(LINE[0] + LINE[1]) },
    Turn { label: "drop the line deeper", make: |p| p.line = (p.line - LINE_STEP).max(LINE[0] - LINE[1]) },
    Turn { label: "press harder", make: |p| p.press = (p.press + PRESS_STEP).min(PRESS[0] + PRESS[1]) },
    Turn { label: "press less", make: |p| p.press = (p.press - PRESS_STEP).max(PRESS[0] - PRESS[1]) },
    Turn { label: "go more direct", make: |p| p.directness = (p.directness + 1).min(1) },
    Turn { label: "build more patiently", make: |p| p.directness = (p.directness - 1).max(-1) },
    Turn { label: "raise the tempo", make: |p| p.instructions.tempo += 1 },
    Turn { label: "slow the tempo", make: |p| p.instructions.tempo -= 1 },
    Turn { label: "play wider", make: |p| p.instructions.width += 1 },
    Turn { label: "play narrower", make: |p| p.instructions.width -= 1 },
    Turn { label: "take more risks on the ball", make: |p| p.instructions.risk += 1 },
    Turn { label: "take fewer risks on the ball", make: |p| p.instructions.risk -= 1 },
    Turn { label: "break at once when they win it", make: |p| p.instructions.counter += 1 },
    Turn { label: "keep the ball when they win it", make: |p| p.instructions.counter -= 1 },
    Turn { label: "defend compactly", make: |p| p.instructions.compact += 1 },
    Turn { label: "mark man to man", make: |p| p.instructions.marking += 1 },
    Turn { label: "mark by zones", make: |p| p.instructions.marking -= 1 },
];

/// `plan` after `turn`, if that changes it: a setting already at its end stays there, and a
/// deep line springs no trap.
fn turned(plan: &Plan, turn: &Turn) -> Option<Plan> {
    let mut new = *plan;
    (turn.make)(&mut new);
    new.instructions = new.instructions.clamped();
    if new.line < 0.0 {
        new.instructions.trap = 0;
    }
    (settings(&new) != settings(plan)).then_some(new)
}

/// What a change must promise, in expected goals a match, for the most and the least
/// flexible manager to make it (*prior*).
const BOTHER: [f64; 2] = [0.006, 0.024];

/// The plan for a match against a side of `rival`'s habits (spec 03 §5.9): `house`, or a
/// variant of it at most two changes away, if what the change gains on them, less
/// what it is worse for against anybody, is worth the bother. A change that would be better
/// against anybody earns nothing for that: it is not what the manager believes in.
pub(crate) fn answer(house: Plan, rival: &Usual, flexibility: f64) -> Plan {
    let Some(pull) = rival.pull() else { return house };
    let at = settings(&house);
    let (gain, own) = (along(&at, &pull), worth(&at));
    let bother = BOTHER[1] + (BOTHER[0] - BOTHER[1]) * flexibility.clamp(0.0, 1.0);
    let score = |plan: &Plan, turns: f64| {
        let to = settings(plan);
        along(&to, &pull) - gain + (worth(&to) - own).min(0.0) - turns * bother
    };
    let mut best = (0.0, house);
    let mut weigh = |plan: Plan, turns: f64| {
        let score = score(&plan, turns);
        if score > best.0 {
            best = (score, plan);
        }
    };
    for first in &TURNS {
        let Some(one) = turned(&house, first) else { continue };
        weigh(one, 1.0);
        for second in &TURNS {
            if let Some(two) = turned(&one, second) {
                weigh(two, 2.0);
            }
        }
    }
    best.1
}

/// A change to a plan and what it should bring against the next rival.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Suggestion {
    pub label: &'static str,
    /// Expected goals a match: on this rival beyond what it does to anybody, less what it
    /// costs against anybody.
    pub gain: f64,
}

/// The single changes to `plan` that gain most on a side of `rival`'s habits, best first.
pub(crate) fn suggestions(plan: &Plan, rival: &Usual) -> Vec<Suggestion> {
    let Some(pull) = rival.pull() else { return Vec::new() };
    let at = settings(plan);
    let mut found: Vec<Suggestion> = TURNS
        .iter()
        .filter_map(|turn| {
            let to = settings(&turned(plan, turn)?);
            let gain = along(&to, &pull) - along(&at, &pull) + (worth(&to) - worth(&at)).min(0.0);
            Some(Suggestion { label: turn.label, gain })
        })
        .filter(|s| s.gain >= BOTHER[0])
        .collect();
    found.sort_by(|a, b| b.gain.total_cmp(&a.gain));
    found.truncate(3);
    found
}

/// A coefficient and its standard error, in expected goals a match.
pub type Fitted = (f64, f64);

/// The stream the fit draws its plans from.
const MATCHUP_FIT: u16 = 0x03F0;

/// The surrogate: `gain(a, b) = q(a) − q(b) + Σ_{i<j} K_ij (a_i b_j − a_j b_i)`, where `q`
/// holds what a setting is worth to anybody (`own`, and `square` for a setting best in its
/// middle) and `K` what it is worth against the other side's.
pub struct Fit {
    pub own: [Fitted; SETTINGS],
    pub square: [Fitted; SETTINGS],
    /// `K_ij` for `i < j`; the rest is its negative.
    pub against: [[Fitted; SETTINGS]; SETTINGS],
    pub pairs: usize,
    /// The same for each shape against each other.
    pub shapes: [[Fitted; SHAPES.len()]; SHAPES.len()],
}

pub const SHAPES: [Formation; 6] = [
    Formation::F433, Formation::F4231, Formation::F442, Formation::F343, Formation::F352,
    Formation::F532,
];

/// A plan with every setting drawn by itself, evenly over its reach, in any shape.
fn draw_plan(stream: &crate::rng::Stream, first: u32) -> Plan {
    let unit = |k: u32| stream.unit(first + k);
    // One of −r..=r.
    let notch = |k: u32, r: i8| ((unit(k) * f64::from(2 * r + 1)) as i8).min(2 * r) - r;
    Plan {
        formation: SHAPES[((unit(10) * 6.0) as usize).min(5)],
        line: LINE[0] + LINE[1] * (2.0 * unit(0) - 1.0),
        press: PRESS[0] + PRESS[1] * (2.0 * unit(1) - 1.0),
        directness: notch(2, 1),
        long_throw: unit(11) < 0.5,
        counter_press_s: if unit(3) < 0.5 { PRESS_S } else { 0.0 },
        instructions: Instructions {
            tempo: notch(4, 1),
            width: notch(5, 2),
            risk: notch(6, 2),
            counter: notch(7, 1),
            compact: notch(8, 1),
            marking: notch(9, 1),
            trap: i8::from(unit(12) < 0.5),
            ..Instructions::default()
        },
        ..Plan::default()
    }
}

/// Fit the surrogate on `pairs` pairs of drawn plans at both venues, the same players on
/// both sides. The settings are drawn apart from one another and about their middles, so no
/// two terms of the surrogate go together and each one is its own projection:
/// `E[y·z] / E[z²]`.
pub fn fit(pairs: usize, seed: u64) -> Result<Fit, WorldError> {
    let squads = Squads::premier_league(seed)?;
    let clubs: Vec<TeamId> = squads.clubs.keys().copied().collect();
    Ok(fit_to(pairs, seed, |k, plans| {
        both_venues(&squads, clubs[k % clubs.len()], plans, 1 + 2 * k as u64, seed)
    }))
}

/// The surrogate of `gain`, what the first of the `k`th two plans gains on the second.
fn fit_to(pairs: usize, seed: u64, gain: impl Fn(usize, [Plan; 2]) -> f64 + Sync) -> Fit {
    let rng = WorldRng::new(seed);
    let rows: Vec<Row> = (0..pairs)
        .into_par_iter()
        .map(|k| {
            let stream = rng.stream(MATCHUP_FIT, k as u64, 0, 0);
            let plans = [draw_plan(&stream, 0), draw_plan(&stream, 16)];
            let gain = gain(k, plans);
            Row { a: settings(&plans[0]), b: settings(&plans[1]), shapes: plans.map(|p| p.formation), gain }
        })
        .collect();
    let project = |term: &dyn Fn(&Row) -> f64| -> Fitted {
        let (mut yz, mut zz) = (0.0, 0.0);
        for row in &rows {
            let z = term(row);
            yz += row.gain * z;
            zz += z * z;
        }
        let found = yz / zz;
        let noise: f64 = rows.iter().map(|row| {
            let z = term(row);
            ((row.gain - found * z) * z).powi(2)
        }).sum();
        (found, noise.sqrt() / zz)
    };
    Fit {
        own: std::array::from_fn(|i| project(&|r| r.a[i] - r.b[i])),
        // A setting of two values has no square of its own, and a product's goes with the
        // squares of the settings it is made of, so it is no projection.
        square: std::array::from_fn(|i| {
            if SQUARED.contains(&i) { project(&|r| r.a[i] * r.a[i] - r.b[i] * r.b[i]) } else { (0.0, 0.0) }
        }),
        against: std::array::from_fn(|i| std::array::from_fn(|j| {
            if i < j { project(&|r| r.a[i] * r.b[j] - r.a[j] * r.b[i]) } else { (0.0, 0.0) }
        })),
        shapes: std::array::from_fn(|i| std::array::from_fn(|j| {
            let meets = |r: &Row, i: usize, j: usize| f64::from(r.shapes == [SHAPES[i], SHAPES[j]]);
            if i == j { (0.0, 0.0) } else { project(&|r| meets(r, i, j) - meets(r, j, i)) }
        })),
        pairs,
    }
}

/// A pair of drawn plans and what the first gained over both venues.
struct Row {
    a: [f64; SETTINGS],
    b: [f64; SETTINGS],
    shapes: [Formation; 2],
    gain: f64,
}

impl Fit {
    /// What `ours` gains on `theirs` beyond what either is worth to anybody.
    pub fn matchup(&self, ours: &Plan, theirs: &Plan) -> f64 {
        let (a, b) = (settings(ours), settings(theirs));
        (0..SETTINGS)
            .flat_map(|i| (i + 1..SETTINGS).map(move |j| (i, j)))
            .map(|(i, j)| self.against[i][j].0 * (a[i] * b[j] - a[j] * b[i]))
            .sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn drawn(seed: u64, k: u64) -> Plan {
        draw_plan(&WorldRng::new(seed).stream(MATCHUP_FIT, k, 0, 0), 0)
    }

    /// The table is `K_ij` for `i < j`, each pair once, so what one side gains the other
    /// loses and a side gains nothing on itself.
    #[test]
    fn what_one_side_gains_the_other_loses() {
        let mut met = std::collections::BTreeSet::new();
        assert!(AGAINST.iter().all(|&(i, j, k)| i < j && j < SETTINGS && k != 0.0 && met.insert((i, j))));
        for k in 0..200 {
            let (a, b) = (settings(&drawn(1, k)), settings(&drawn(2, k)));
            assert!((along(&a, &pull(&b)) + along(&b, &pull(&a))).abs() < 1e-12);
            assert!(along(&a, &pull(&a)).abs() < 1e-12);
        }
    }

    /// `E[M(a, B)] = M(a, E[B])`: what a plan gains on a side's average plan is what it gains
    /// on average on the plans, less the doubt: `n / (n + 6)` of it.
    #[test]
    fn a_rivals_average_plan_stands_for_all_of_them() {
        let ours = settings(&drawn(3, 0));
        let theirs: Vec<Plan> = (0..12).map(|k| drawn(4, k)).collect();
        let mut usual = Usual::default();
        for plan in &theirs {
            usual.add(plan, 1.0);
        }
        let mean = theirs.iter().map(|b| along(&ours, &pull(&settings(b)))).sum::<f64>() / 12.0;
        let seen = along(&ours, &usual.pull().unwrap());
        assert!((seen - mean * 12.0 / 18.0).abs() < 1e-12, "{seen} against {mean}");
        // One match a week for ever comes to 1 / (1 − w) matches: just before its fade, 14.9.
        let mut steady = Usual::default();
        for _ in 0..1000 {
            steady.fade();
            steady.add(&theirs[0], 1.0);
        }
        assert!((steady.matches - 1.0 / (1.0 - WEEK)).abs() < 1e-9);
        assert!((WEEK.powi(10) - 0.5).abs() < 0.001);
    }

    /// The fit gives back a surrogate it is shown: every coefficient of a known one within
    /// 4.5 errors, and the squared misses in errors near one on average, so the errors it
    /// states are the errors it makes.
    #[test]
    fn the_fit_gives_back_what_it_is_shown() {
        let known = |i: usize, j: usize| ((7 * i + 3 * j) % 5) as f64 / 50.0 - 0.04;
        let own = |i: usize| (i % 4) as f64 / 40.0 - 0.03;
        let shape = |f: Formation| SHAPES.iter().position(|&s| s == f).unwrap() as f64;
        let gain = |k: usize, plans: [Plan; 2]| {
            let (a, b) = (settings(&plans[0]), settings(&plans[1]));
            let mut gain = 0.0;
            for i in 0..SETTINGS {
                gain += own(i) * (a[i] - b[i]);
                if SQUARED.contains(&i) {
                    gain -= own(i) / 2.0 * (a[i] * a[i] - b[i] * b[i]);
                }
                for j in i + 1..SETTINGS {
                    gain += known(i, j) * (a[i] * b[j] - a[j] * b[i]);
                }
            }
            // Noise of one goal, the size of a pair of matches.
            let noise = WorldRng::new(9).stream(MATCHUP_FIT, k as u64, 1, 0);
            gain + 0.01 * (shape(plans[0].formation) - shape(plans[1].formation))
                + crate::engine::standard_normal(noise.draw(0), noise.draw(1))
        };
        let fit = fit_to(40_000, 5, gain);
        let mut misses = Vec::new();
        for i in 0..SETTINGS {
            misses.push((fit.own[i].0 - own(i)) / fit.own[i].1);
            if SQUARED.contains(&i) {
                misses.push((fit.square[i].0 + own(i) / 2.0) / fit.square[i].1);
            }
            for j in i + 1..SETTINGS {
                misses.push((fit.against[i][j].0 - known(i, j)) / fit.against[i][j].1);
            }
        }
        assert!(misses.iter().all(|z| z.abs() < 4.5), "{misses:?}");
        let mean = misses.iter().map(|z| z * z).sum::<f64>() / misses.len() as f64;
        // 114 squares of a unit normal average 1 with a spread of √(2/114) = 0.13.
        assert!((mean - 1.0).abs() < 4.0 * 0.13, "{mean}");
    }

    /// The plan for a match is the best of the house plan and every variant two changes away,
    /// by a count of its own; it is the house plan against a side nobody has seen or one
    /// without habits; and more flexible managers never settle for less.
    #[test]
    fn the_answer_is_the_best_variant_within_two_changes() {
        for k in 0..60 {
            let house = drawn(6, k);
            assert_eq!(answer(house, &Usual::default(), 1.0), house);
            let mut usual = Usual::default();
            usual.add(&drawn(7, k), 2.9);
            assert_eq!(answer(house, &usual, 1.0), house, "too little seen");
            let blank = Usual { matches: 20.0, sum: [0.0; SETTINGS] };
            assert_eq!(answer(house, &blank, 1.0), house, "nothing to answer");
            usual.add(&drawn(7, k), 9.1);
            let net = |plan: &Plan| {
                let (from, to) = (settings(&house), settings(plan));
                let pull = usual.pull().unwrap();
                along(&to, &pull) - along(&from, &pull) + (worth(&to) - worth(&from)).min(0.0)
            };
            let once: Vec<Plan> = TURNS.iter().filter_map(|t| turned(&house, t)).collect();
            let twice: Vec<Plan> =
                once.iter().flat_map(|p| TURNS.iter().filter_map(|t| turned(p, t))).collect();
            let mut least = -1.0;
            for flexibility in [0.0, 0.5, 1.0] {
                let bother = BOTHER[1] + (BOTHER[0] - BOTHER[1]) * flexibility;
                let best = once.iter().map(|p| net(p) - bother)
                    .chain(twice.iter().map(|p| net(p) - 2.0 * bother)).fold(0.0, f64::max);
                let plan = answer(house, &usual, flexibility);
                assert!(plan.valid());
                let turns = if plan == house { 0.0 } else if once.contains(&plan) { 1.0 } else { 2.0 };
                assert!((net(&plan) - turns * bother - best).abs() < 1e-12, "{k}: {}", plan.summary());
                assert!(best >= least);
                least = best;
            }
        }
    }

    /// What the staff suggest is worth having, best first, and never more than three.
    #[test]
    fn suggestions_come_best_first() {
        for k in 0..60 {
            let mut usual = Usual::default();
            assert!(suggestions(&drawn(8, k), &usual).is_empty());
            usual.add(&drawn(9, k), 10.0);
            let found = suggestions(&drawn(8, k), &usual);
            assert!(found.len() <= 3 && found.iter().all(|s| s.gain >= BOTHER[0]));
            assert!(found.windows(2).all(|w| w[0].gain >= w[1].gain));
        }
    }

    /// Whether the answers pay in the engine, and how often managers give one: `N` pairs of
    /// drawn managers' house plans, the first manager having seen the second's twelve times.
    /// The gain promised (without the scout's doubt) should be the gain measured.
    #[test]
    #[ignore = "diagnostic: run in release"]
    fn diag_answers_pay() {
        use crate::v2::career::{flexibility, formation_of, house_plan, philosophy_of};
        let var = |name: &str, or: usize| std::env::var(name).map_or(or, |v| v.parse().unwrap());
        let n = var("N", 2_000);
        let squads = Squads::premier_league(1).unwrap();
        let clubs: Vec<TeamId> = squads.clubs.keys().copied().collect();
        let rows: Vec<Option<(f64, f64, f64)>> = (0..n).into_par_iter().map(|k| {
            let rng = WorldRng::new(1000 + k as u64);
            let manager = |team: TeamId| {
                let phi = philosophy_of(&rng, team, 0);
                (phi, house_plan(phi, formation_of(&rng, team, 0)))
            };
            let ((phi, ours), (_, theirs)) = (manager(clubs[0]), manager(clubs[1]));
            let mut usual = Usual::default();
            usual.add(&theirs, 12.0);
            let new = answer(ours, &usual, flexibility(phi));
            (new != ours).then(|| {
                let pull = pull(&settings(&theirs));
                let (from, to) = (settings(&ours), settings(&new));
                let on_them = along(&to, &pull) - along(&from, &pull);
                let play = |plan| both_venues(&squads, clubs[k % clubs.len()], [plan, theirs], 1 + 2 * k as u64, 1);
                (on_them, worth(&to) - worth(&from), play(new) - play(ours))
            })
        }).collect();
        let changed: Vec<_> = rows.iter().flatten().collect();
        let m = changed.len() as f64;
        let mean = |f: &dyn Fn(&(f64, f64, f64)) -> f64| changed.iter().map(|r| f(r)).sum::<f64>() / m;
        let got = mean(&|r| r.2);
        let error = (changed.iter().map(|r| (r.2 - got).powi(2)).sum::<f64>() / m / m).sqrt();
        println!(
            "{:.0}% of managers change something. Promised {:+.4} on the rival and {:+.4} against anybody; \
             measured {got:+.4} ±{:.4}",
            100.0 * m / n as f64, mean(&|r| r.0), mean(&|r| r.1), 1.96 * error,
        );
    }
}
