//! How the quick result and the match engine compare: a diagnostic for whoever changes
//! either. A guest in our world is a generated squad at `strength_in(level, our country)`.

use rayon::prelude::*;

use super::Association;
use super::abroad::{expected_goals, offset};
use crate::league::ImportedLeague;
use crate::rng::WorldRng;
use crate::v2::{Squads, ValueTable, career, simulate};

/// Goals a match between generated squads at given levels, from the engine and from
/// `expected_goals`. `SEEDS` worlds of ten pairs, home and away (default 200: a standard
/// error near 0.09 a row, the squads' own luck in it).
#[test]
#[ignore]
fn diag_engine_against_quick() {
    let seeds: u64 = std::env::var("SEEDS").map_or(200, |s| s.parse().unwrap());
    let england = Association::named("England").unwrap();
    let zero = offset(england).unwrap();
    println!("England's average top side stands at level {zero:.2}");
    let clubs: Vec<_> = ImportedLeague::load().unwrap().clubs.keys().copied().collect();
    let gaps = [0.0, 0.5, 1.0, 1.5, 2.0, 2.5, 3.0, 3.5, 4.0, 0.0];
    println!("centre  gap | engine: strong home, away    | quick                 | difference: engine quick  se | draws");
    let (mut slope, mut home, mut goals) = (Vec::new(), [0.0; 2], [0.0; 2]);
    for centre in [0.0, -1.0] {
        // One world a seed: pair i holds clubs 2i and 2i + 1, `gaps[i]` apart about `centre`.
        let scores: Vec<Vec<[[u8; 2]; 2]>> = (0..seeds).into_par_iter().map(|seed| {
            let mut league = ImportedLeague::load().unwrap();
            for (i, gap) in gaps.iter().enumerate() {
                league.strengths.insert(clubs[2 * i], centre + gap / 2.0);
                league.strengths.insert(clubs[2 * i + 1], centre - gap / 2.0);
            }
            let squads = Squads::of(league, seed).unwrap();
            let rng = WorldRng::new(seed);
            (0..gaps.len()).map(|i| {
                [[2 * i, 2 * i + 1], [2 * i + 1, 2 * i]].map(|[h, a]| {
                    // The staff's plans, as in a career. A goal of strength is 0.7 × 3 points
                    // of ability (`matchday::QUALITY_PER_GOAL_DIFFERENCE`).
                    let side = |k: usize, home: f64| {
                        let edge = 2.1 * gaps[i] * if k % 2 == 0 { 1.0 } else { -1.0 } + home;
                        let shape = career::formation_of(&rng, clubs[k].0);
                        squads.team(clubs[k], career::baseline(&rng, clubs[k].0, shape, edge))
                    };
                    let (h, a) = (side(h, career::HOME_ON_PAPER), side(a, -career::HOME_ON_PAPER));
                    let mut input = squads.input(h, a, (100 * seed) + i as u64 + 1, seed);
                    input.division = crate::v2::EUROPE;
                    simulate(&input, ValueTable::cached()).score
                })
            }).collect()
        }).collect();
        for (i, gap) in gaps.iter().enumerate().take(gaps.len() - 1) {
            let n = seeds as f64;
            let mean = |leg: usize, side: usize| scores.iter().map(|w| f64::from(w[i][leg][side])).sum::<f64>() / n;
            let (strong, weak) = (zero + centre + gap / 2.0, zero + centre - gap / 2.0);
            let quick = [expected_goals(strong, weak, false), expected_goals(weak, strong, false)];
            // The strong side's lead over both legs, a match.
            let lead: Vec<f64> = scores.iter().map(|w| {
                let g = |leg: usize, side: usize| f64::from(w[i][leg][side]);
                (g(0, 0) - g(0, 1) + g(1, 1) - g(1, 0)) / 2.0
            }).collect();
            let m = lead.iter().sum::<f64>() / n;
            let se = (lead.iter().map(|l| (l - m).powi(2)).sum::<f64>() / (n - 1.0) / n).sqrt();
            let q = (quick[0][0] - quick[0][1] + quick[1][1] - quick[1][0]) / 2.0;
            let draws = scores.iter().flat_map(|w| w[i]).filter(|s| s[0] == s[1]).count() as f64 / n / 2.0;
            println!(
                "{centre:>5.1} {gap:>5.1} | {:.2}-{:.2}  {:.2}-{:.2} | {:.2}-{:.2}  {:.2}-{:.2} | {m:>5.2} {q:>5.2} {se:.2} | {:.0}%",
                mean(0, 0), mean(0, 1), mean(1, 0), mean(1, 1),
                quick[0][0], quick[0][1], quick[1][0], quick[1][1], 100.0 * draws,
            );
            slope.push((q, m));
            if *gap <= 2.0 {
                let legs = [[mean(0, 0), mean(0, 1), mean(1, 0), mean(1, 1)], [quick[0][0], quick[0][1], quick[1][0], quick[1][1]]];
                for (k, [a, b, c, d]) in legs.into_iter().enumerate() {
                    home[k] += (a - b + c - d) / 20.0;
                    goals[k] += (a + b + c + d) / 20.0;
                }
            }
        }
    }
    let ratio = slope.iter().map(|(q, m)| q * m).sum::<f64>() / slope.iter().map(|(q, _)| q * q).sum::<f64>();
    println!("the engine's difference is {ratio:.3} of the quick result's");
    println!("up to a gap of two, home advantage {:.2} goals against {:.2}, and goals {:.2} against {:.2}", home[0], home[1], goals[0], goals[1]);
}
