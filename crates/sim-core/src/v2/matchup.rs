//! What one plan is worth against another beyond what each is worth to anybody (spec 03
//! §5.9's matchup term `M`): a surrogate fitted offline on the engine, so a manager can
//! weigh a rival's usual plan without playing the match first.

use rayon::prelude::*;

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
    let rng = WorldRng::new(seed);
    let rows: Vec<Row> = (0..pairs)
        .into_par_iter()
        .map(|k| {
            let stream = rng.stream(MATCHUP_FIT, k as u64, 0, 0);
            let plans = [draw_plan(&stream, 0), draw_plan(&stream, 16)];
            let gain = both_venues(&squads, clubs[k % clubs.len()], plans, 1 + 2 * k as u64, seed);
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
    Ok(Fit {
        own: std::array::from_fn(|i| project(&|r| r.a[i] - r.b[i])),
        square: std::array::from_fn(|i| project(&|r| r.a[i] * r.a[i] - r.b[i] * r.b[i])),
        against: std::array::from_fn(|i| std::array::from_fn(|j| {
            if i < j { project(&|r| r.a[i] * r.b[j] - r.a[j] * r.b[i]) } else { (0.0, 0.0) }
        })),
        shapes: std::array::from_fn(|i| std::array::from_fn(|j| {
            let meets = |r: &Row, i: usize, j: usize| f64::from(r.shapes == [SHAPES[i], SHAPES[j]]);
            if i == j { (0.0, 0.0) } else { project(&|r| meets(r, i, j) - meets(r, j, i)) }
        })),
        pairs,
    })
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
