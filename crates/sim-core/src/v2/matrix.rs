//! The matchup matrix (spec 02 §5.20): the managers' schools and shapes play each other
//! with the same players on both sides, so whatever separates them is tactics. A diagnostic:
//! an outlier means "look at the match", not "change a number".

use rayon::prelude::*;
use serde::Serialize;

use super::career::{self, house_plan};
use super::engine::{IDEAS_RULES, simulate_under};
use super::tactics::Formation;
use super::{Change, Command, Plan, Squads, TeamInput, ValueTable};
use crate::{TeamId, WorldError};

/// One tactic of the round robin.
#[derive(Clone, Debug, Serialize)]
pub struct Entrant {
    pub name: String,
    pub plan: Plan,
}

/// The eight schools of spec 03 §5.9 in the shapes it gives them, and the slice's three
/// styles.
pub fn entrants() -> Vec<Entrant> {
    use Formation::*;
    const NAMES: [&str; 8] =
        ["positional", "gegenpress", "low block", "man press", "dead ball", "wing-backs", "pragmatist", "counter"];
    const SHAPES: [&[Formation]; 8] = [
        &[F433, F4231], &[F442, F433], &[F442, F532, F4231], &[F343], &[F442, F4231],
        &[F343, F352], &[F433, F4231], &[F4231, F433],
    ];
    let schools = NAMES.iter().zip(career::ARCHETYPES).zip(SHAPES).flat_map(|((name, phi), shapes)| {
        shapes.iter().map(move |&shape| Entrant {
            name: format!("{name} {}", shape.label()),
            plan: house_plan(phi, shape),
        })
    });
    let styles = ["balanced", "high-press", "low-block"].map(|name| Entrant {
        name: format!("style {name}"),
        plan: Plan::style(name).expect("a shipped style"),
    });
    schools.chain(styles).collect()
}

/// What each entrant made of each other one, in expected-goal difference a match.
#[derive(Clone, Debug, Serialize)]
pub struct Matrix {
    pub names: Vec<String>,
    /// `gain[a][b]` is a's mean against b, so `gain[b][a]` is its negative.
    pub gain: Vec<Vec<f64>>,
    /// The standard error of each.
    pub error: Vec<Vec<f64>>,
    pub matches: usize,
}

/// `rounds` of every pairing at both venues, each round with another club's squad on both
/// sides.
pub fn play(entrants: &[Entrant], rounds: u32, seed: u64) -> Result<Matrix, WorldError> {
    let squads = Squads::premier_league(seed)?;
    let clubs: Vec<TeamId> = squads.clubs.keys().copied().collect();
    let n = entrants.len();
    let pairs: Vec<(usize, usize)> =
        (0..n).flat_map(|a| (a + 1..n).map(move |b| (a, b))).collect();
    let cells: Vec<(f64, f64)> = pairs
        .par_iter()
        .map(|&(a, b)| {
            // The mean of a round's two venues is one draw: they share their squad.
            let rounds: Vec<f64> = (0..rounds)
                .map(|round| {
                    let club = clubs[round as usize % clubs.len()];
                    let key = 1 + u64::from(round) * 1_000_000 + (a * n + b) as u64 * 2;
                    both_venues(&squads, club, [entrants[a].plan, entrants[b].plan], key, seed)
                })
                .collect();
            mean_and_error(&rounds)
        })
        .collect();
    let (mut gain, mut error) = (vec![vec![0.0; n]; n], vec![vec![0.0; n]; n]);
    for (&(a, b), (mean, se)) in pairs.iter().zip(cells) {
        (gain[a][b], gain[b][a]) = (mean, -mean);
        (error[a][b], error[b][a]) = (se, se);
    }
    let names = entrants.iter().map(|e| e.name.clone()).collect();
    Ok(Matrix { names, gain, error, matches: pairs.len() * rounds as usize * 2 })
}

/// Five changes in three windows, as AI clubs make them, for the men whose places cost most
/// legs. Each comes on for his own double, so tired legs are priced and the bench is not.
fn fresh_legs(team: &mut TeamInput, side: u8, commands: &mut Vec<Command>) {
    let slots = team.plan.formation.slots();
    let mut busiest: Vec<usize> = (1..11).collect();
    busiest.sort_by(|&a, &b| slots[b].role.load().total_cmp(&slots[a].role.load()).then(b.cmp(&a)));
    team.bench = busiest[..5].iter().map(|&slot| team.players[slot].clone()).collect();
    for (on, minute) in [60, 60, 70, 70, 80].into_iter().enumerate() {
        commands.push(Command {
            side,
            after_s: f64::from(minute) * 60.0,
            change: Change::Sub { off: busiest[on] as u8, on: on as u8 },
            immediate: false,
        });
    }
}

/// The first plan's expected-goal difference from the second's over both venues, with one
/// club's squad on both sides.
pub(super) fn both_venues(squads: &Squads, club: TeamId, plans: [Plan; 2], key: u64, seed: u64) -> f64 {
    let xgd = |home: Plan, away: Plan, key: u64| {
        let [home, away] = [home, away].map(|plan| squads.team(club, plan));
        let mut input = squads.input(home, away, key, seed);
        for side in 0..2 {
            fresh_legs(&mut input.teams[side], side as u8, &mut input.commands);
        }
        let out = simulate_under(&input, ValueTable::cached(), IDEAS_RULES);
        out.stats[0].xg - out.stats[1].xg
    };
    let [ours, theirs] = plans;
    (xgd(ours, theirs, key) - xgd(theirs, ours, key + 1)) / 2.0
}

/// What each plan makes of a whole field of tactics: its mean expected-goal difference a
/// match, and what it gains on the first plan of the list, each with its standard error.
/// Every plan meets the same rounds, so the gain has the luck they share taken out.
pub fn against(
    plans: &[Plan], field: &[Entrant], rounds: u32, seed: u64,
) -> Result<Vec<[(f64, f64); 2]>, WorldError> {
    let squads = Squads::premier_league(seed)?;
    let clubs: Vec<TeamId> = squads.clubs.keys().copied().collect();
    let games: Vec<Vec<f64>> = (0..rounds as usize * field.len())
        .into_par_iter()
        .map(|game| {
            let club = clubs[game / field.len() % clubs.len()];
            let theirs = field[game % field.len()].plan;
            let key = 1 + 2 * game as u64;
            plans.iter().map(|&p| both_venues(&squads, club, [p, theirs], key, seed)).collect()
        })
        .collect();
    Ok((0..plans.len())
        .map(|k| {
            let own: Vec<f64> = games.iter().map(|g| g[k]).collect();
            let gain: Vec<f64> = games.iter().map(|g| g[k] - g[0]).collect();
            [mean_and_error(&own), mean_and_error(&gain)]
        })
        .collect())
}

fn mean_and_error(values: &[f64]) -> (f64, f64) {
    let n = values.len() as f64;
    let mean = values.iter().sum::<f64>() / n;
    let sum = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>();
    (mean, (sum / (n - 1.0).max(1.0) / n).sqrt())
}

/// A difference this large in most of an entrant's matchups makes it a suspect (§5.20).
const BEATEN_BY: f64 = 0.20;
const DOMINANT: f64 = 0.85;

/// How the matrix splits into what each entrant is worth against anybody and what is left
/// for the matchup.
#[derive(Clone, Debug, Serialize)]
pub struct Split {
    /// Each entrant's worth, summing to zero: `gain[a][b] = worth[a] - worth[b] + rest`.
    pub worth: Vec<f64>,
    pub rest: Vec<Vec<f64>>,
    /// The share of its opponents each beats by at least `BEATEN_BY`.
    pub beats: Vec<f64>,
    /// `Σ (rest/error)²` over the pairs, and the value to expect of it if matchups did not
    /// matter: the pairs less the free worths, `(n − 1)(n − 2)/2`.
    pub chi: f64,
    pub freedom: f64,
    /// The spread of the matchup term behind its noise.
    pub matchup: f64,
    /// Entrants worth two spreads more than the rest, or that beat nearly everyone.
    pub suspects: Vec<usize>,
}

impl Matrix {
    /// The least-squares worths of a full round robin. Setting the derivative in `worth[a]`
    /// of `Σ (gain[a][b] − worth[a] + worth[b])²` to nothing, with the worths summing to
    /// zero, gives `n·worth[a] = Σ_b gain[a][b]`.
    pub fn split(&self) -> Split {
        let n = self.gain.len();
        let worth: Vec<f64> =
            self.gain.iter().map(|row| row.iter().sum::<f64>() / n as f64).collect();
        let rest: Vec<Vec<f64>> = (0..n)
            .map(|a| (0..n).map(|b| self.gain[a][b] - worth[a] + worth[b]).collect())
            .collect();
        let beats: Vec<f64> = self
            .gain
            .iter()
            .map(|row| row.iter().filter(|g| **g > BEATEN_BY).count() as f64 / (n - 1) as f64)
            .collect();
        let pairs = || (0..n).flat_map(|a| (a + 1..n).map(move |b| (a, b)));
        let chi = pairs()
            .filter(|&(a, b)| self.error[a][b] > 0.0)
            .map(|(a, b)| (rest[a][b] / self.error[a][b]).powi(2))
            .sum();
        let freedom = ((n - 1) * (n - 2)) as f64 / 2.0;
        // The rest's squares hold the matchups' own and `freedom` cells' worth of noise.
        let count = pairs().count() as f64;
        let squares = pairs().map(|(a, b)| rest[a][b].powi(2)).sum::<f64>();
        let noise = pairs().map(|(a, b)| self.error[a][b].powi(2)).sum::<f64>() / count;
        let matchup = (squares / freedom - noise).max(0.0).sqrt();
        let spread = (worth.iter().map(|w| w * w).sum::<f64>() / (n - 1) as f64).sqrt();
        let suspects = (0..n)
            .filter(|&k| worth[k] > 2.0 * spread || beats[k] > DOMINANT)
            .collect();
        Split { worth, rest, beats, chi, freedom, matchup, suspects }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn matrix(gain: Vec<Vec<f64>>, error: f64) -> Matrix {
        let n = gain.len();
        let names = (0..n).map(|k| k.to_string()).collect();
        Matrix { names, gain, error: vec![vec![error; n]; n], matches: 0 }
    }

    /// Three sides worth 0.3, 0 and −0.3 with no matchups come apart exactly; and a pure
    /// rock-paper-scissors leaves every side worth nothing and all of it in the rest.
    #[test]
    fn worth_and_matchup_come_apart() {
        let worth = [0.3, 0.0, -0.3];
        let plain = matrix((0..3).map(|a| (0..3).map(|b| worth[a] - worth[b]).collect()).collect(), 0.1);
        let split = plain.split();
        for (found, w) in split.worth.iter().zip(worth) {
            assert!((found - w).abs() < 1e-12);
        }
        assert!(split.rest.iter().flatten().all(|r| r.abs() < 1e-12));
        // The best beats both others by more than 0.2: all of them, so it is a suspect.
        assert_eq!((split.beats[0], split.suspects.clone()), (1.0, vec![0]));
        assert!(split.chi < 1e-12 && split.freedom == 1.0 && split.matchup == 0.0);

        let cycle = matrix(vec![vec![0.0, 0.3, -0.3], vec![-0.3, 0.0, 0.3], vec![0.3, -0.3, 0.0]], 0.1);
        let split = cycle.split();
        assert!(split.worth.iter().all(|w| w.abs() < 1e-12));
        assert_eq!(split.rest, cycle.gain);
        // Three cells of (0.3/0.1)² on one degree of freedom.
        assert!((split.chi - 27.0).abs() < 1e-9);
        assert!((split.matchup - (0.27f64 - 0.01).sqrt()).abs() < 1e-12);
        assert!(split.suspects.is_empty());
    }

    /// No other worths fit a full round robin better: moving any one of them either way
    /// makes the squares larger.
    #[test]
    fn the_worths_are_least_squares() {
        let n = 5;
        let gain: Vec<Vec<f64>> = (0..n)
            .map(|a: usize| (0..n).map(|b: usize| {
                let (lo, hi) = (a.min(b), a.max(b));
                let g = ((lo * 7 + hi * 3) % 11) as f64 / 11.0 - 0.4;
                if a == b { 0.0 } else if a < b { g } else { -g }
            }).collect())
            .collect();
        let matrix = matrix(gain, 0.1);
        let squares = |worth: &[f64]| -> f64 {
            (0..n).flat_map(|a| (a + 1..n).map(move |b| (a, b)))
                .map(|(a, b)| (matrix.gain[a][b] - worth[a] + worth[b]).powi(2)).sum()
        };
        let worth = matrix.split().worth;
        assert!(worth.iter().sum::<f64>().abs() < 1e-12);
        for k in 0..n {
            for step in [-0.01, 0.01] {
                let mut other = worth.clone();
                other[k] += step;
                assert!(squares(&other) > squares(&worth));
            }
        }
    }

    /// Two sides with one plan are the same side: their mean is nothing within its error,
    /// and the same rounds give the same matrix.
    #[test]
    fn a_tactic_is_level_with_itself() {
        let plan = Plan::default();
        let twins: Vec<Entrant> =
            ["a", "b"].map(|name| Entrant { name: name.into(), plan }).into();
        let first = play(&twins, 40, 1).unwrap();
        assert!(first.gain[0][1].abs() < 4.0 * first.error[0][1], "{:?}", first);
        assert_eq!(first.gain, play(&twins, 40, 1).unwrap().gain);
        assert_eq!(first.matches, 80);
        assert_eq!(first.gain[0][1], -first.gain[1][0]);
    }

    /// A plan gains nothing on itself, exactly, because it plays the very same matches.
    #[test]
    fn the_same_plan_gains_nothing_on_itself() {
        let field = &entrants()[..2];
        let rows = against(&[Plan::default(); 2], field, 3, 1).unwrap();
        assert_eq!(rows[1][1], (0.0, 0.0));
        assert_eq!(rows[0], rows[1]);
    }

    /// Every entrant is a legal plan with a name of its own.
    #[test]
    fn the_entrants_are_different_tactics() {
        let all = entrants();
        assert_eq!(all.len(), 19);
        for (k, one) in all.iter().enumerate() {
            assert!(one.plan.valid(), "{}", one.name);
            assert!(all[..k].iter().all(|o| o.name != one.name && o.plan != one.plan), "{}", one.name);
        }
    }
}
