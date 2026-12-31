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

/// How far a country's top division stands from the clubs from abroad, in goals a match: each
/// of its clubs against a guest made up at the club's own strength, home and away, so that
/// nought is what the scale says. `PACK`, `SEEDS` worlds (default 60, 2,400 matches in a
/// division of 20), and `SQUADS` and `EA` for the real squads.
#[test]
#[ignore]
fn diag_ours_against_guests() {
    let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
    let seeds: u64 = std::env::var("SEEDS").map_or(60, |s| s.parse().unwrap());
    let shift: f64 = std::env::var("SHIFT").map_or(0.0, |s| s.parse().unwrap());
    let source = std::env::var("SQUADS").ok().map(|squads| {
        crate::real_squads::SquadSource::load(squads.as_ref(), std::env::var("EA").expect("EA").as_ref()).unwrap()
    });
    let strengths = crate::league::ImportedWorld::for_pack(&pack).unwrap().divisions[0].squad_strengths();
    let clubs: Vec<(crate::TeamId, f64)> = strengths.into_iter().collect();
    // Each club's lead over its guest, a match.
    let leads: Vec<Vec<f64>> = (0..seeds).into_par_iter().map(|seed| {
        let mut world = crate::World::new_league(&pack, seed, clubs[0].0, career::MatchEngine::V2).unwrap();
        if let Some(source) = &source {
            world.replace_squads(source.seed_for(&pack, seed).unwrap().0).unwrap();
        }
        let guests = clubs.iter().map(|&(id, s)| (crate::TeamId::guest(id), s + shift));
        let squads = Squads::with_guests(world.matchday().unwrap(), seed, guests);
        let rng = WorldRng::new(seed);
        clubs.iter().enumerate().map(|(i, &(id, _))| {
            let side = |team: crate::TeamId, home: f64| {
                squads.team(team, career::baseline(&rng, team.0, career::formation_of(&rng, team.0), home))
            };
            let play = |h: crate::TeamId, a: crate::TeamId, leg: u64| {
                let teams = (side(h, career::HOME_ON_PAPER), side(a, -career::HOME_ON_PAPER));
                let mut input = squads.input(teams.0, teams.1, 100 * seed + 2 * i as u64 + leg, seed);
                input.division = crate::v2::EUROPE;
                let [home, away] = simulate(&input, ValueTable::cached()).score;
                f64::from(home) - f64::from(away)
            };
            let guest = crate::TeamId::guest(id);
            (play(id, guest, 0) - play(guest, id, 1)) / 2.0
        }).collect()
    }).collect();
    let n = seeds as f64;
    let means: Vec<f64> = (0..clubs.len()).map(|i| leads.iter().map(|w| w[i]).sum::<f64>() / n).collect();
    let all: Vec<f64> = leads.iter().map(|w| w.iter().sum::<f64>() / clubs.len() as f64).collect();
    let mean = all.iter().sum::<f64>() / n;
    let se = (all.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / (n - 1.0) / n).sqrt();
    // How the lead moves with the club's strength: nought if ours spread as wide as the guests.
    let centre = clubs.iter().map(|c| c.1).sum::<f64>() / clubs.len() as f64;
    let slope = clubs.iter().zip(&means).map(|(c, m)| (c.1 - centre) * m).sum::<f64>()
        / clubs.iter().map(|c| (c.1 - centre).powi(2)).sum::<f64>();
    println!("{pack} {}: {mean:+.3} goals a match (se {se:.3}) at a strength of {centre:.2}, and {slope:+.3} more a goal of strength",
        if source.is_some() { "real" } else { "generated" });
    for ((id, strength), mean) in clubs.iter().zip(&means) {
        println!("  {} {strength:+.2} {mean:+.2}", id.0);
    }
}
