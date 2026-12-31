//! Private M3 pack diagnostics. Never feed these truth readings to squad selection.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{
    PersonId, Player, Position, World, WorldError, positions::Pos, real_squads::SquadSource,
    v2::{Formation, Skills, career},
};

#[derive(Serialize)]
pub struct ClubDepth {
    pub code: String,
    pub xi: f64,
    pub bench: f64,
}

#[derive(Serialize)]
pub struct RankedPlayer {
    pub code: String,
    pub name: String,
    pub position: Pos,
    pub level: f64,
    pub skills: f64,
}

#[derive(Serialize)]
pub struct Rankings {
    pub clubs: Vec<ClubDepth>,
    pub players: Vec<RankedPlayer>,
}

// Equal weights within a position. This measures whether the seed reaches relevant
// engine skills, independently of the overall used for the XI and the bench.
fn score(pos: Pos, s: Skills) -> f64 {
    use Pos::*;
    let skills = match pos {
        GK => [s.gk_handling, s.gk_reflex, s.gk_command, s.anticipation],
        CB => [s.mark, s.tackle, s.intercept, s.aerial],
        RB | LB => [s.pace, s.mark, s.tackle, s.cross],
        RWB | LWB | RM | LM => [s.pace, s.stamina, s.dribble, s.cross],
        DM => [s.intercept, s.tackle, s.mark, s.pass],
        CM => [s.pass, s.first_touch, s.vision, s.decisions],
        AM => [s.first_touch, s.vision, s.dribble, s.pass],
        RW | LW => [s.pace, s.dribble, s.cross, s.finish],
        CF | ST => [s.finish, s.first_touch, s.anticipation, s.composure],
    };
    skills.iter().sum::<f64>() / skills.len() as f64
}

fn level(player: &Player) -> f64 {
    player.seeded.as_ref().and_then(|p| p.level).expect("seeded pack with levels")
}

pub fn rankings(pack: &str, source: &SquadSource, draws: u32) -> Result<Rankings, WorldError> {
    if draws == 0 {
        return Err(WorldError::InvalidSeed("rankings require at least one draw".into()));
    }
    let managed = crate::league_clubs(pack)?[0].id;
    let mut clubs = Vec::new();
    let mut rows = BTreeMap::<PersonId, RankedPlayer>::new();
    for seed in 1..=u64::from(draws) {
        let (squads, _) = source.seed_for(pack, seed)?;
        let mut world = World::new_league(pack, seed, managed, career::MatchEngine::V2)?;
        world.replace_squads(squads)?;
        let state = world.matchday().ok_or(WorldError::NoMatchday)?;
        // The English world's League One pool keeps its generated squads.
        for p in state.players.values().filter(|p| p.seeded.is_some()) {
            let data = p.seeded.as_ref().expect("filtered");
            let row = rows.entry(p.id).or_insert_with(|| RankedPlayer {
                code: state.clubs[&p.team].code.clone(),
                name: p.name.clone(),
                position: data.primary,
                level: level(p),
                skills: 0.0,
            });
            let skills = Skills::from_attributes(&data.attributes);
            row.skills += score(data.primary, skills) / f64::from(draws);
        }
        if seed != 1 {
            continue;
        }
        for club in state.clubs.values() {
            let mut pool: Vec<_> = state.players.values()
                .filter(|p| p.team == club.id && p.seeded.is_some()).collect();
            if pool.is_empty() {
                continue;
            }
            pool.sort_by(|a, b| level(b).total_cmp(&level(a)));
            let xi = career::best_xi(world.rng(), &pool, Formation::F433, career::SLOT_FIT_RULES, level);
            let reserves: Vec<_> = pool.iter().filter(|p| !xi.contains(&p.id)).collect();
            let mut bench = Vec::new();
            for (keeper, count) in [(true, 1), (false, 8)] {
                bench.extend(reserves.iter()
                    .filter(|p| (p.position == Position::Goalkeeper) == keeper)
                    .take(count).map(|p| p.id));
            }
            if xi.len() != 11 || bench.len() != 9 {
                return Err(WorldError::InvalidSeed(format!("{} lacks depth", club.code)));
            }
            let average = |ids: &[PersonId]| {
                ids.iter().map(|id| level(&state.players[id])).sum::<f64>() / ids.len() as f64
            };
            clubs.push(ClubDepth {
                code: club.code.clone(), xi: average(&xi), bench: average(&bench),
            });
        }
    }
    clubs.sort_by(|a, b| b.xi.total_cmp(&a.xi));
    let mut players: Vec<_> = rows.into_values().collect();
    players.sort_by(|a, b| a.position.cmp(&b.position).then(b.skills.total_cmp(&a.skills)));
    Ok(Rankings { clubs, players })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeper_rank_responds_to_handling_not_finishing() {
        let keeper = Skills { gk_handling: 1.0, ..Skills::default() };
        let striker = Skills { finish: 1.0, ..Skills::default() };
        assert!(score(Pos::GK, keeper) > score(Pos::GK, striker));
        assert!(score(Pos::ST, keeper) < score(Pos::ST, striker));
    }
}

/// A world's division gaps in engine skills, generated against real squads: each club's
/// eleven best by position score, averaged by division, then the pool. Run with SQUADS
/// (the world's squad pack) and EA (the canonical rows) set; PACK names another world than England.
#[cfg(test)]
mod division_gap {
    use super::*;

    fn means(world: &World, divisions: &[Vec<crate::Club>]) -> Vec<f64> {
        let state = world.matchday().expect("matchday");
        divisions.iter().map(|division| {
            let elevens = division.iter().map(|club| {
                let mut scores: Vec<f64> = state.players.values().filter(|p| p.team == club.id)
                    .map(|p| {
                        let pos = crate::positions::profile(world.rng(), p).primary;
                        let attributes = match &p.seeded {
                            Some(s) => s.attributes.clone(),
                            None => crate::v2::skills::generate(world.rng(), p, crate::v2::RULES),
                        };
                        score(pos, Skills::from_attributes(&attributes))
                    })
                    .collect();
                scores.sort_by(|a, b| b.total_cmp(a));
                scores.iter().take(11).sum::<f64>() / 11.0
            });
            elevens.sum::<f64>() / division.len() as f64
        }).collect()
    }

    /// Each division's mean level and what that level is worth in the engine: over every
    /// player of its clubs, the staff's estimate as a latent level put on the engine's scale
    /// (`BASE_SPREAD` a z about `LEAGUE_MEAN_Z`), and his skills above his position's.
    fn judged(world: &World, divisions: &[Vec<crate::Club>]) -> Vec<(f64, f64)> {
        let state = world.matchday().expect("matchday");
        divisions.iter().map(|division| {
            let (mut level, mut skill, mut men) = (0.0, 0.0, 0.0);
            for p in state.players.values().filter(|p| division.iter().any(|club| club.id == p.team)) {
                let pos = crate::positions::profile(world.rng(), p).primary;
                let attributes = match &p.seeded {
                    Some(s) => s.attributes.clone(),
                    None => crate::v2::skills::generate(world.rng(), p, crate::v2::RULES),
                };
                let usual = crate::v2::skills::generated_means(pos);
                let of = |values: &[f64], at: usize| values.iter().enumerate()
                    .map(|(i, v)| v - usual[at + i]).sum::<f64>() / values.len() as f64;
                skill += (of(&attributes.mental, 12) + of(&attributes.phys, 23)) / 2.0;
                level += crate::v2::skills::BASE_SPREAD
                    * ((f64::from(p.estimate) - 10.5) / 3.0 - crate::engine::LEAGUE_MEAN_Z);
                men += 1.0;
            }
            (level / men, skill / men)
        }).collect()
    }

    /// The divisions and, after them, the clubs that play in none: the pool.
    fn with_pool(world: &World, mut divisions: Vec<Vec<crate::Club>>) -> Vec<Vec<crate::Club>> {
        let played: std::collections::BTreeSet<_> = divisions.iter().flatten()
            .map(|club| club.id).collect();
        let clubs = &world.matchday().expect("matchday").clubs;
        divisions.push(clubs.values().filter(|c| !played.contains(&c.id)).cloned().collect());
        divisions
    }

    fn line(gaps: &[f64]) -> String {
        let means: Vec<_> = gaps.iter().map(|m| format!("{m:+.3}")).collect();
        let steps: Vec<_> = gaps.windows(2).map(|w| format!("{:.3}", w[0] - w[1])).collect();
        format!("tiers {} gaps {}", means.join(" "), steps.join(" "))
    }

    #[test]
    #[ignore = "needs the private squad files"]
    fn diag_division_gap() {
        let squads = std::env::var("SQUADS").expect("SQUADS");
        let ea = std::env::var("EA").expect("EA");
        let pack = std::env::var("PACK").unwrap_or_else(|_| crate::ENGLAND.into());
        let source = SquadSource::load(squads.as_ref(), ea.as_ref()).expect("source");
        let divisions = crate::league::divisions_of(&pack).unwrap();
        for seed in 1..=3 {
            let managed = divisions[0][0].id;
            let generated = World::new_league(&pack, seed, managed, career::MatchEngine::V2)
                .unwrap();
            let mut real = World::new_league(&pack, seed, managed, career::MatchEngine::V2)
                .unwrap();
            real.replace_squads(source.seed_for(&pack, seed).unwrap().0).unwrap();
            let tiers = with_pool(&real, divisions.clone());
            println!("{pack} seed {seed} (the last tier is the pool): generated {}; real {}",
                line(&means(&generated, &tiers)), line(&means(&real, &tiers)));
            println!("   every man, what his level says and what he plays like: generated {:.2?}; real {:.2?}", judged(&generated, &tiers), judged(&real, &tiers));
        }
    }
}
