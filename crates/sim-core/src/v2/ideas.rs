//! The two idea families as the engine meets them (spec 03 §5.11-§5.12): every moment a
//! side could have used one, and what the next seconds brought it.
//!
//! An idea is worth what its moments give: the expected goals a side makes less those it
//! concedes over the next twenty seconds. The engine adds nothing for an idea. It changes
//! where players stand and what they do, and the shots that follow are ordinary shots.

use serde::{Deserialize, Serialize};

use super::{EventKind, MatchOutput, Outcome, TeamInput, tactics::Role};

/// Spec 03 §5.12's families that careers play.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Idea {
    /// F1: long throws into the box, and the second ball.
    LongThrow,
    /// F2: pressing at once where the ball was lost.
    CounterPress,
}

impl Idea {
    pub const ALL: [Self; 2] = [Self::LongThrow, Self::CounterPress];
}

/// A moment when a side could have used an idea, and whether it did.
#[derive(Clone, Copy, Debug)]
pub struct Situation {
    /// Event time: when the throw was taken or the ball lost.
    pub t: f64,
    pub side: u8,
    pub idea: Idea,
    pub used: bool,
    /// The other side had its rehearsed counter in place.
    pub countered: bool,
}

/// How long a moment is followed for (spec 03 §5.11's horizon).
pub const HORIZON_S: f64 = 20.0;

/// Each moment of a match with its net expected goals over the horizon, for the side that
/// had it.
pub fn values(out: &MatchOutput) -> Vec<(Situation, f64)> {
    values_over(out, HORIZON_S)
}

fn values_over(out: &MatchOutput, horizon: f64) -> Vec<(Situation, f64)> {
    let shots: Vec<(f64, u8, f64)> = out
        .events
        .iter()
        .filter(|e| e.kind == EventKind::Shot && e.outcome != Outcome::None)
        .map(|e| (f64::from(e.t), e.team, f64::from(e.xg)))
        .collect();
    out.situations
        .iter()
        .map(|&s| {
            let after = |t: f64| t >= s.t - 1e-3 && t <= s.t + horizon;
            let net = shots
                .iter()
                .filter(|shot| after(shot.0))
                .map(|shot| if shot.1 == s.side { shot.2 } else { -shot.2 })
                .sum();
            (s, net)
        })
        .collect()
}

/// How well an eleven suits an idea, from −1 to 1: a thrower who can find the near post and
/// men to meet it, or outfielders who run all afternoon (spec 03 §5.12's profiles).
pub fn suits(idea: Idea, team: &TeamInput) -> f64 {
    let slots = team.plan.formation.slots();
    let field = || team.players.iter().zip(slots).filter(|(_, s)| s.role != Role::Keeper).map(|(p, _)| &p.skills);
    match idea {
        Idea::LongThrow => {
            let thrower = field().map(|s| s.long_throw).fold(f64::MIN, f64::max);
            let mut heads: Vec<f64> = field().map(|s| s.aerial + 0.5 * s.height).collect();
            heads.sort_by(|a, b| b.total_cmp(a));
            let heads = heads.iter().take(3).sum::<f64>() / 3.0;
            (0.8 * (thrower - 1.2) + 0.2 * (heads - 1.0)).clamp(-1.0, 1.0)
        }
        Idea::CounterPress => {
            let engines: f64 = field().map(|s| s.stamina + s.work_rate).sum::<f64>() / 20.0;
            (1.5 * engines).clamp(-1.0, 1.0)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{TeamId, v2::{
        IDEAS_RULES, Ideas, MatchInput, Plan, Squads, ValueTable, engine::simulate_under,
    }};

    fn play(squads: &Squads, home: (TeamId, Plan), away: (TeamId, Plan), fixture: u64) -> MatchOutput {
        let team = |(id, plan): (TeamId, Plan)| squads.team(id, plan);
        let input = MatchInput {
            fixture,
            seed: 11,
            teams: [team(home), team(away)],
            record_positions: false,
            record_options: false,
            commands: Vec::new(),
            adapt: [true; 2],
            division: 1,
            real: 0.0,
            knockout: None,
        };
        simulate_under(&input, ValueTable::cached(), IDEAS_RULES)
    }

    /// Mean, SD and count.
    fn stats(values: &[f64]) -> (f64, f64, usize) {
        let n = values.len().max(1) as f64;
        let mean = values.iter().sum::<f64>() / n;
        let var = values.iter().map(|v| (v - mean).powi(2)).sum::<f64>() / n;
        (mean, var.sqrt(), values.len())
    }

    /// What each idea is worth a moment, against no counter, a half-rehearsed and a fully
    /// rehearsed one, from sides that use it half the time (so a used and an unused moment
    /// come from the same matches). `N` rounds of every pairing; `RELEASE`
    /// lets a guarded throw go short.
    #[test]
    #[ignore = "diagnostic"]
    fn diag_idea_values() {
        use rayon::prelude::*;
        let squads = Squads::premier_league(1).unwrap();
        let rounds: u64 = std::env::var("N").map_or(2, |n| n.parse().unwrap());
        let clubs: Vec<TeamId> = squads.clubs.keys().copied().collect();
        for counter in [0, 50, 100] {
            let plan = Plan {
                long_throw: true,
                counter_press_s: 5.0,
                near_post_counter: true,
                short_release: std::env::var("RELEASE").is_ok(),
                ideas: Ideas { throws: 50, presses: 50, guard: counter, outlets: true, outlet: counter },
                ..Plan::default()
            };
            let jobs: Vec<(usize, usize, u64)> = (0..clubs.len())
                .flat_map(|h| (0..clubs.len()).map(move |a| (h, a)))
                .filter(|&(h, a)| h != a)
                .flat_map(|(h, a)| (0..rounds).map(move |r| (h, a, r)))
                .collect();
            // Each moment's worth over each of `OVER` seconds.
            type Found = (Situation, [f64; OVER.len()]);
            const OVER: [f64; 4] = [HORIZON_S, 60.0, 120.0, 240.0];
            let found: Vec<Found> = jobs
                .par_iter()
                .flat_map_iter(|&(h, a, r)| {
                    let id = 1 + r * 10_000 + (h * 100 + a) as u64;
                    let out = play(&squads, (clubs[h], plan), (clubs[a], plan), id);
                    let worth = OVER.map(|s| values_over(&out, s));
                    (0..worth[0].len())
                        .map(|k| {
                            (worth[0][k].0, std::array::from_fn(|o| worth[o][k].1))
                        })
                        .collect::<Vec<Found>>()
                })
                .collect();
            let sides = 2.0 * jobs.len() as f64;
            for idea in Idea::ALL {
                for (o, over) in OVER.iter().enumerate() {
                    let of = |used: bool| -> Vec<f64> {
                        found
                            .iter()
                            .filter(|(s, ..)| s.idea == idea && s.used == used)
                            .map(|f| f.1[o])
                            .collect()
                    };
                    let (on, off) = (stats(&of(true)), stats(&of(false)));
                    let se = (on.1.powi(2) / on.2 as f64 + off.1.powi(2) / off.2 as f64).sqrt();
                    println!(
                        "{idea:?} counter {counter:>3}%, {over:.0} s: {:.2} moments a side; used \
                         {:+.4} (sd {:.3}), not {:+.4} (sd {:.3}); worth {:+.4} ± {:.4}",
                        (on.2 + off.2) as f64 / sides, on.0, on.1, off.0, off.1, on.0 - off.0,
                        1.96 * se,
                    );
                }
            }
        }
    }

    /// What each idea is worth over a whole match to the side that plays it every time,
    /// legs included, against an answer rehearsed not at all and fully: its expected-goal
    /// difference against the same match without it. Every pairing at both venues, `N` times.
    #[test]
    #[ignore = "diagnostic"]
    fn diag_idea_matches() {
        use rayon::prelude::*;
        let squads = Squads::premier_league(1).unwrap();
        let rounds: u64 = std::env::var("N").map_or(2, |n| n.parse().unwrap());
        let clubs: Vec<TeamId> = squads.clubs.keys().copied().collect();
        let jobs: Vec<(TeamId, TeamId, u64)> = (0..clubs.len())
            .flat_map(|h| (0..clubs.len()).map(move |a| (h, a)))
            .filter(|&(h, a)| h != a)
            .flat_map(|(h, a)| (0..rounds).map(move |r| (h, a, r)))
            .map(|(h, a, r)| (clubs[h], clubs[a], 1 + r * 10_000 + (h * 100 + a) as u64))
            .collect();
        for idea in Idea::ALL {
            for counter in [0, 100] {
                let theirs = Plan {
                    near_post_counter: true,
                    ideas: Ideas { guard: counter, outlets: true, outlet: counter, ..Ideas::default() },
                    ..Plan::default()
                };
                let ours = match idea {
                    Idea::LongThrow => Plan { long_throw: true, ..Plan::default() },
                    Idea::CounterPress => Plan { counter_press_s: 5.0, ..Plan::default() },
                };
                let runs: Vec<(f64, f64, f64)> = jobs
                    .par_iter()
                    .map(|&(h, a, id)| {
                        let xgd = |plan| {
                            let out = play(&squads, (h, plan), (a, theirs), id);
                            let used = values(&out)
                                .iter()
                                .filter(|(s, _)| s.side == 0 && s.idea == idea && s.used)
                                .count();
                            (out.stats[0].xg - out.stats[1].xg, used as f64)
                        };
                        let ((on, used), (off, _)) = (xgd(ours), xgd(Plan::default()));
                        (on - off, used, suits(idea, &squads.team(h, ours)))
                    })
                    .collect();
                let (mean, sd, n) = stats(&runs.iter().map(|r| r.0).collect::<Vec<_>>());
                let used = runs.iter().map(|r| r.1).sum::<f64>() / n as f64;
                println!(
                    "{idea:?} against counter {counter:>3}%: {mean:+.4} ± {:.4} xG a match, \
                     {used:.2} moments used, {:+.5} each",
                    1.96 * sd / (n as f64).sqrt(), mean / used,
                );
                let mut order: Vec<usize> = (0..runs.len()).collect();
                order.sort_by(|&a, &b| runs[a].2.total_cmp(&runs[b].2));
                for third in order.chunks(order.len().div_ceil(3)) {
                    let of = |f: &dyn Fn(usize) -> f64| stats(&third.iter().map(|&k| f(k)).collect::<Vec<_>>());
                    let (fit, _, _) = of(&|k| runs[k].2);
                    let (mean, sd, n) = of(&|k| runs[k].0);
                    let (used, _, _) = of(&|k| runs[k].1);
                    println!(
                        "    sides suited {fit:+.2}: {mean:+.4} ± {:.4}, {used:.2} moments",
                        1.96 * sd / (n as f64).sqrt(),
                    );
                }
            }
        }
    }
}
