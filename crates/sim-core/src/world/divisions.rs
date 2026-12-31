//! Promotion and relegation in the national worlds (M4a D3, spec 08 §3.3 and §6.5): the
//! English world first, and from M4c every world with a `competitions::Format`.
//!
//! Next season's divisions are a pure function of the season just finished: the Premier
//! League's bottom three go down, the Championship's top two and the playoff winner go
//! up, the Championship's bottom three drop into the pool, and three pool clubs come up
//! by a seeded draw weighted by squad level. The level is the mean public estimate of a
//! club's best fourteen players, as squads and estimates stood when the playoff final
//! was played, so the draw never reads hidden ability and never depends on when the
//! next season is published. Both divisions are then scheduled: the Premier League as
//! a single-division world schedules it, the Championship on its own 46-round calendar
//! (`calendar::championship_rounds`), RNG key and id range (base + 2,000).
//!
//! A three-tier world (M4c P1, `league::ENGLAND_THREE`) plays League One as well: the
//! Championship's bottom three go down to it, its top two and playoff winner go up, its
//! bottom four drop into the pool (League Two), and four pool clubs are drawn up. League
//! One is scheduled like the Championship, at base + 4,000. Every move goes through
//! `competitions::qualify`, which checks that each boundary balances.
//!
//! The German world (M4c P2) sends two straight up and down between its three divisions
//! and settles a third place in two barrages. A second team ("II") may not reach the 2.
//! Bundesliga nor share a division with its first team: its promotion place passes down
//! the table, and it drops to the pool, in place of the last relegated club, when its
//! first team comes down to the 3. Liga. Spain's may reach the Segunda, so
//! `competitions::seat_second_teams` works down from the top division.
//!
//! Spain, Turkey and Italy (M4c P4 to P6) play their third divisions in groups. Each group has its
//! own table, fixtures and RNG key, and the clubs are shared out again every summer to
//! shorten the travel (`competitions::regroup`).

use std::collections::{BTreeMap, BTreeSet};

use super::{
    playoffs::Playout,
    AdvanceReport, EventId, EventKind, Fixture, SEASON_EVENT_SPACING, ScheduledEvent, World,
    WorldError, kickoff,
};
use crate::{
    SimInstant, TeamId, calendar,
    competitions,
    league::{self, derbies},
    schedule::{self, Requirements},
};

/// Promotion draws from the pool (spec 08 §6.5's persistent feeder clubs).
pub(super) const SUB_DIVISIONS: u16 = 0x0810;
const DRAW_POOL: u16 = 1;
/// The finalists of the Coppa Italia Serie C (M4c P6), and its playoffs' own draws.
pub(super) const DRAW_CUP: u16 = 2;
pub(super) const DRAW_TIES: u16 = 3;
/// How strongly squad level weighs in the pool draw: weight `exp(LEVEL_WEIGHT · z)` for
/// a club `z` standard deviations above the pool's mean level. *Prior.*
const LEVEL_WEIGHT: f64 = 1.5;
/// The players a club's level is read from.
const LEVEL_PLAYERS: usize = 14;

/// A national world's divisions for a season, top first, and the pool below them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Divisions {
    pub tiers: Vec<BTreeSet<TeamId>>,
    pub pool: BTreeSet<TeamId>,
    /// Who went up to and down from the top division, for the report.
    pub promoted: Vec<TeamId>,
    pub relegated: Vec<TeamId>,
    pub drawn: Vec<TeamId>,
    pub dropped: Vec<TeamId>,
}

impl World {
    /// Next season's divisions, from the season just finished.
    pub(crate) fn next_divisions(&self) -> Result<Divisions, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let pack = league::league_of(&state.clubs)?;
        let invalid = |what: String| WorldError::InvalidLeague(what);
        let format = league::format_of(pack, &state.clubs)
            .ok_or_else(|| invalid(format!("{pack} has one division")))?;
        let mut tables: Vec<Vec<Vec<TeamId>>> = Vec::new();
        for (tier, rule) in (1..).zip(&format.tiers) {
            let mut groups = Vec::new();
            for (group, &size) in (0..).zip(rule.groups) {
                let table = self.group_table(tier, group)?;
                if table.len() != size {
                    return Err(invalid(format!("division {tier} needs {size} clubs")));
                }
                if table.iter().any(|row| row.played as usize != 2 * (size - 1)) {
                    return Err(invalid(format!("division {tier}'s season is not finished")));
                }
                groups.push(table.iter().map(|row| row.team).collect());
            }
            tables.push(groups);
        }
        // The deciding matches: each playoff's final and each barrage's second leg. The
        // pool is drawn on squads as they stood at the last of them.
        let mut last: Option<SimInstant> = None;
        let mut settled = |found: &dyn Fn(EventId) -> bool, what: String| -> Result<(Fixture, TeamId), WorldError> {
            let (id, fixture, at) = self.current_edition().iter()
                .find_map(|event| match event.kind {
                    EventKind::Fixture(f) if found(event.id) => Some((event.id, f, event.at)),
                    _ => None,
                })
                .ok_or_else(|| WorldError::InvalidLeague(format!("{what} has not been published")))?;
            let winner = self.tie_winner(&(id, fixture))
                .ok_or_else(|| WorldError::InvalidLeague(format!("{what} has not been played")))?;
            last = last.max(Some(at));
            Ok((fixture, winner))
        };
        let mut playoff_winners = Vec::new();
        let mut playout_losers = Vec::new();
        let mut barrages = Vec::new();
        for (tier, rule) in (1_u8..).zip(&format.tiers) {
            let finish = if rule.clear.is_some() || !rule.playouts.is_empty() { self.finish(tier, rule)? } else { None };
            let mut losers = Vec::new();
            for (k, pair) in (0_u8..).zip(finish.iter().flat_map(|finish| finish.playouts(rule))) {
                losers.push(match pair {
                    Playout::Skipped { down } => down,
                    Playout::Tie { .. } => {
                        let (tie, winner) = settled(&|id| league::playout_of(id) == Some((tier, 2 * k + 1)),
                            format!("division {tier}'s playout"))?;
                        if tie.home == winner { tie.away } else { tie.home }
                    }
                });
            }
            playout_losers.push(losers);
            playoff_winners.push(if let Some(third) = finish.and_then(|finish| finish.clear_of_the_rest(rule)) {
                vec![third]
            } else if !rule.finals.is_empty() {
                let mut winners = Vec::new();
                for &stage in rule.finals {
                    let (_, winner) = settled(&|id| league::playoff_of(id) == Some((tier, stage)),
                        format!("division {tier}'s playoff final"))?;
                    winners.push(winner);
                }
                winners
            } else if rule.playoff_up > 0 {
                let stage = league::playoff_stages(tier) as u8 - 1;
                let (_, winner) = settled(&|id| league::playoff_of(id) == Some((tier, stage)),
                    format!("division {tier}'s playoff final"))?;
                vec![winner]
            } else {
                Vec::new()
            });
            barrages.push(if rule.barrage.is_some() {
                let leg = league::BARRAGE_LEGS as u8 - 1;
                let (tie, winner) = settled(&|id| league::barrage_of(id) == Some((tier, leg)),
                    format!("the relegation playoff below division {tier}"))?;
                let upper = tables[usize::from(tier) - 1][0][rule.size() - rule.down - 1];
                let lower = if tie.home == upper { tie.away } else { tie.home };
                Some(competitions::Barrage { upper, lower, winner })
            } else {
                None
            });
        }
        let last = last.ok_or_else(|| invalid("no deciding match in the season".into()))?;
        let mut pool: BTreeSet<TeamId> = state.clubs.keys().copied().collect();
        for team in tables.iter().flatten().flatten() {
            pool.remove(team);
        }
        let mut season = competitions::Season {
            playout_losers,
            barrages,
            tables,
            playoff_winners,
            drawn: Vec::new(),
        };
        // Second teams: held out of the places they may not take (Germany, Spain).
        let mut open = pool.clone();
        let seconds = league::first_teams(&state.clubs);
        if !seconds.is_empty() {
            let above = competitions::seat_second_teams(&format, &mut season, &seconds);
            open.retain(|team| seconds.get(team).is_none_or(|first| above.contains(first)));
        }
        season.drawn = self.draw_clubs(&open, last, format.pool_up, DRAW_POOL)?;
        let drawn = season.drawn.clone();
        let next = competitions::qualify(&format, &season, &pool)
            .map_err(|error| WorldError::InvalidLeague(format!("promotion and relegation: {error}")))?;
        let moved = |from: Option<u8>, to: Option<u8>| -> Vec<TeamId> {
            next.moves.iter().filter(|m| m.from == from && m.to == to).map(|m| m.team).collect()
        };
        let dropped = moved(Some(format.tiers.len() as u8), None);
        // Under board model 3 a manager whose club drops out of the world loses the job
        // at the rollover (`World::spells`).
        if self.board_model() < 3 && dropped.contains(&state.managed) {
            return Err(WorldError::InvalidLeague(
                "the managed club is relegated out of the divisions this world plays".into(),
            ));
        }
        let (promoted, relegated) = (moved(Some(2), Some(1)), moved(Some(1), Some(2)));
        Ok(Divisions { tiers: next.tiers, pool: next.pool, promoted, relegated, drawn, dropped })
    }

    /// Each pool club's level: the mean public estimate of its best fourteen, as squads
    /// and estimates stood at `at`.
    pub(crate) fn pool_levels(
        &self,
        pool: &BTreeSet<TeamId>,
        at: SimInstant,
    ) -> Result<BTreeMap<TeamId, f64>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let past = state.as_of(at);
        let squads = past.as_ref().unwrap_or(state);
        let mut estimates: BTreeMap<TeamId, Vec<u8>> = BTreeMap::new();
        for player in squads.players.values().filter(|p| pool.contains(&p.team)) {
            estimates.entry(player.team).or_default().push(self.estimate_at(player, at));
        }
        Ok(pool
            .iter()
            .map(|team| {
                let mut known = estimates.remove(team).unwrap_or_default();
                known.sort_unstable_by(|a, b| b.cmp(a));
                known.truncate(LEVEL_PLAYERS);
                let level = if known.is_empty() {
                    0.0
                } else {
                    known.iter().map(|&e| f64::from(e)).sum::<f64>() / known.len() as f64
                };
                (*team, level)
            })
            .collect())
    }

    /// `places` clubs drawn without replacement, each weighted by its level: the pool's
    /// promoted clubs, or a cup's finalists that this world does not play.
    pub(super) fn draw_clubs(
        &self, pool: &BTreeSet<TeamId>, at: SimInstant, places: usize, draw: u16,
    ) -> Result<Vec<TeamId>, WorldError> {
        let levels = self.pool_levels(pool, at)?;
        let n = levels.len().max(1) as f64;
        let mean = levels.values().sum::<f64>() / n;
        let sd = (levels.values().map(|l| (l - mean).powi(2)).sum::<f64>() / n).sqrt().max(1e-9);
        let mut weights: Vec<(TeamId, f64)> = levels
            .iter()
            .map(|(&team, &level)| (team, libm::exp(LEVEL_WEIGHT * (level - mean) / sd)))
            .collect();
        let season = super::season_of(at);
        let stream = self.rng.stream(SUB_DIVISIONS, u64::from(season), 0, draw);
        let mut drawn = Vec::new();
        for k in 0..places {
            let total: f64 = weights.iter().map(|(_, w)| w).sum();
            if weights.is_empty() || total <= 0.0 {
                return Err(WorldError::InvalidLeague("the pool has too few clubs".into()));
            }
            let mut ticket = stream.unit(k as u32) * total;
            let index = weights
                .iter()
                .position(|(_, w)| {
                    if ticket < *w {
                        true
                    } else {
                        ticket -= w;
                        false
                    }
                })
                .unwrap_or(weights.len() - 1);
            drawn.push(weights.remove(index).0);
        }
        Ok(drawn)
    }

    /// Schedule every division of a national world's next season.
    pub(super) fn schedule_divisions(
        &mut self,
        pack: &str,
        year: i32,
        edition: u16,
    ) -> Result<AdvanceReport, WorldError> {
        let divisions = self.next_divisions()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let base = u64::from(edition) * SEASON_EVENT_SPACING;
        let shared = league::shared_venues(&state.clubs);
        let rivals = derbies(&state.clubs);
        let format = league::format_of(pack, &state.clubs)
            .ok_or_else(|| WorldError::InvalidLeague(format!("{pack} has one division")))?;
        let mut sections: Vec<(u8, u8, BTreeSet<TeamId>)> = Vec::new();
        for ((tier, members), rule) in (1_u8..).zip(&divisions.tiers).zip(&format.tiers) {
            if rule.groups.len() == 1 {
                sections.push((tier, 0, members.clone()));
                continue;
            }
            let previous = self.current_edition().iter()
                .filter_map(|event| match (event.kind, league::section_of(event.id)) {
                    (EventKind::Fixture(f), Some((t, group))) if t == tier => Some([(f.home, group), (f.away, group)]),
                    _ => None,
                })
                .flatten()
                .collect();
            let groups = competitions::regroup(members, rule.groups, &previous, &league::places_of(pack)?);
            sections.extend((0..).zip(groups).map(|(group, members)| (tier, group, members)));
        }
        let mut added = Vec::new();
        let mut reports = Vec::new();
        for (tier, group, members) in &sections {
            let (tier, group) = (*tier, *group);
            let clubs: Vec<TeamId> = members.iter().copied().collect();
            // An odd-sized group plays with an empty place: its opponent has the week off.
            let even = clubs.len().next_multiple_of(2);
            let index: BTreeMap<TeamId, usize> = clubs.iter().copied().zip(0..).collect();
            let indices = |pairs: Vec<(TeamId, TeamId)>| -> Vec<(usize, usize)> {
                pairs
                    .into_iter()
                    .filter_map(|(a, b)| Some((*index.get(&a)?, *index.get(&b)?)))
                    .collect()
            };
            // Partners carry over from last season's list in the same division, among
            // the clubs still in it; shared grounds first.
            let previous: Vec<(SimInstant, TeamId, TeamId)> = self
                .current_edition()
                .iter()
                .filter_map(|event| match event.kind {
                    EventKind::Fixture(f) if league::division_of(event.id) == Some(tier) => {
                        Some((kickoff(event.at), f.home, f.away))
                    }
                    _ => None,
                })
                .collect();
            let shared_here: Vec<_> =
                shared.iter().copied().filter(|(a, b)| members.contains(a) && members.contains(b)).collect();
            let partners = calendar::partners(&previous, &shared_here);
            // England's lower divisions keep the EFL's midweeks and kick-offs; elsewhere
            // every division plays the domestic weekends.
            let english = pack == league::ENGLAND;
            let rounds = match (english, tier) {
                (true, 1) => calendar::rounds(year, 2 * (clubs.len() - 1)),
                (true, _) => calendar::championship_rounds(year),
                _ if format.tiers[usize::from(tier) - 1].early => calendar::early_rounds(year, 2 * (even - 1)),
                _ => match self.national_cup() {
                    Some(cup) => calendar::rounds_off(year, 2 * (even - 1), &self.busy_days(year, tier))
                        .or_else(|_| calendar::rounds_off_the_cup(year, 2 * (even - 1), &cup.days(year, tier))),
                    None => calendar::domestic_rounds(year, 2 * (even - 1)),
                },
            }
            .map_err(WorldError::InvalidLeague)?;
            let requirements = Requirements {
                teams: even,
                partners: indices(partners),
                derbies: indices(rivals.clone()),
                festive: rounds
                    .iter()
                    .enumerate()
                    .filter_map(|(i, round)| round.festive().then_some(i))
                    .collect(),
            };
            // The lower divisions draw from their own keys, so the top division's draw is
            // the one a single-division world would make for the same clubs.
            let key = if tier == 1 { 0 } else { u64::from(tier) << 32 }
                | u64::from(group) << 40 | u64::from(edition);
            let (mut pairings, report) = schedule::generate(&self.rng, key, &requirements)
                .map_err(|e| WorldError::InvalidLeague(e.to_string()))?;
            for pairs in &mut pairings {
                pairs.retain(|&(home, away)| home.max(away) < clubs.len());
            }
            let times = if tier == 1 || !english {
                calendar::kickoffs(&self.rng, key, &rounds, &pairings, even)
            } else {
                calendar::championship_kickoffs(&self.rng, key, &rounds, &pairings, even)
            };
            let mut fixtures = Vec::new();
            for (pairs, times) in pairings.iter().zip(times) {
                for (&(home, away), at) in pairs.iter().zip(times) {
                    fixtures.push((at, clubs[home], clubs[away]));
                }
            }
            calendar::verify(&fixtures, members).map_err(WorldError::InvalidLeague)?;
            let grouped = format.tiers[usize::from(tier) - 1].groups.len() > 1;
            let first = base + match tier {
                1 => 100,
                2 => 2_000,
                _ if grouped => competitions::group_base(group, false),
                _ => 4_000,
            };
            for (i, (at, home, away)) in fixtures.into_iter().enumerate() {
                added.push(ScheduledEvent::at_kickoff(
                    EventId(first + i as u64),
                    calendar::instant(at),
                    Fixture { home, away },
                ));
            }
            reports.push(report);
        }
        let report = reports.into_iter().next().expect("the top division's report");
        Ok(self.publish_season(year, edition, added, report))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::v2::career::MatchEngine;

    /// The pool draw reads public estimates, never hidden ability: a pool club's level
    /// moves with its players' estimates and not with their true ability.
    #[test]
    fn pool_levels_read_estimates_not_hidden_ability() {
        let mut world = World::new_league(league::ENGLAND, 9, TeamId(102), MatchEngine::V2).unwrap();
        let at = world.now();
        let pool = world.pool_clubs_at(at);
        assert_eq!(pool.len(), 24);
        let before = world.pool_levels(&pool, at).unwrap();
        let state = world.matchday.as_mut().unwrap();
        for player in state.players.values_mut().filter(|p| pool.contains(&p.team)) {
            player.ability = player.ability.saturating_add(30);
        }
        assert_eq!(world.pool_levels(&pool, at).unwrap(), before, "hidden ability is not read");
        let first = *pool.iter().next().unwrap();
        let state = world.matchday.as_mut().unwrap();
        for player in state.players.values_mut().filter(|p| p.team == first) {
            player.estimate = player.estimate.saturating_add(10);
        }
        let after = world.pool_levels(&pool, at).unwrap();
        assert!(after[&first] > before[&first], "estimates are");
    }

    /// M4a D4's continuous check of the English world: `N` seeds (default 1) through
    /// `SEASONS` seasons (default 3) with every system on, contracts and development
    /// included. Each season prints how the clubs that changed division last summer
    /// did (a promoted club survives in the top 17; the playoff winner is the third
    /// promoted), the spread of each table, the smallest squad and keeper count in
    /// the two divisions, and how clubs covered expiring first-choice keepers.
    /// Set SQUADS and EA together to exercise the real English squads, or DIVISIONS=3
    /// for the three-tier world (M4c P1; generated squads only). `PACK=germany` (or `france`,
    /// `spain`, `turkey`, `italy`) plays another national world (M4c P2 on).
    #[test]
    #[ignore]
    fn diag_divisions_three_seasons() {
        use crate::{Position, Systems, Until, WorkerCount};
        let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(1);
        let seasons: u32 = std::env::var("SEASONS").ok().and_then(|v| v.parse().ok()).unwrap_or(3);
        let source = match (std::env::var_os("SQUADS"), std::env::var_os("EA")) {
            (Some(pack), Some(rows)) => {
                Some(crate::real_squads::SquadSource::load(pack.as_ref(), rows.as_ref()).unwrap())
            }
            (None, None) => None,
            _ => panic!("set both SQUADS and EA for real squads"),
        };
        let first_choice = |world: &World, team: TeamId| {
            let state = world.matchday().unwrap();
            let at = world.now();
            state.players.values()
                .filter(|p| p.position == Position::Goalkeeper && state.team_at(p.id, at) == team)
                .max_by_key(|p| (world.estimate_at(p, at), std::cmp::Reverse(p.id)))
                .map(|p| p.id)
        };
        let tiers: u8 = std::env::var("DIVISIONS").ok().and_then(|v| v.parse().ok()).unwrap_or(2);
        let abroad = std::env::var("PACK").ok().filter(|pack| pack != league::ENGLAND);
        let (pack, tiers) = match (&abroad, tiers) {
            (Some(pack), _) => (pack.as_str(), 3),
            (None, 3) => (league::ENGLAND_THREE, 3),
            _ => (league::ENGLAND, 2),
        };
        assert!(tiers == 2 || source.is_none(), "the third divisions have no real squads yet");
        let format = league::format_of(pack, &BTreeMap::new())
            .filter(|_| abroad.is_some())
            .unwrap_or_else(|| crate::competitions::english(tiers));
        let opening = league::ImportedWorld::for_pack(pack).unwrap();
        let managed = *opening.divisions[0].strengths.iter()
            .max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(a.0)))
            .unwrap().0;
        let mut survived = (0, 0);
        for seed in 1..=n {
            let mut world = World::new_league(pack, seed, managed, MatchEngine::V2).unwrap();
            if let Some(source) = &source {
                world.replace_squads(source.seed_for(league::ENGLAND, seed).unwrap().0).unwrap();
            }
            Systems { contracts: true, development: true, ..Systems::new_career(MatchEngine::V2) }
                .enable(&mut world).unwrap();
            let mut moved: Option<Divisions> = None;
            for season in 0..seasons {
                if season > 0 {
                    world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
                }
                let start = world.now();
                let managed = world.matchday().unwrap().managed_at(start);
                let mut expiring = Vec::new();
                for tier in 1..=tiers {
                    for row in world.division_table(tier).unwrap() {
                        let keeper = first_choice(&world, row.team).expect("no first-choice goalkeeper");
                        let deal = world.contract_at(keeper, start).expect("keeper without a contract");
                        if deal.expires == crate::contract::expiry(start, 1) {
                            expiring.push((row.team, keeper));
                        }
                    }
                }
                crate::calibration::play_out(&mut world, WorkerCount::ONE).unwrap();
                world.check().unwrap();
                let state = world.matchday().unwrap();
                let code = |team: &TeamId| state.clubs[team].code.clone();
                let tables: Vec<_> = (1..=tiers).map(|tier| world.division_table(tier).unwrap()).collect();
                for (tier, rule) in (1..).zip(&format.tiers) {
                    for (group, &size) in (0..).zip(rule.groups) {
                        let table = world.group_table(tier, group).unwrap();
                        assert_eq!(table.len(), size);
                        assert!(table.iter().all(|row| row.played as usize == 2 * (size - 1)));
                    }
                }
                if let Some(next) = &moved {
                    for (table, tier) in tables.iter().zip(&next.tiers) {
                        assert_eq!(&table.iter().map(|r| r.team).collect::<BTreeSet<_>>(), tier);
                    }
                    assert_eq!(world.pool_clubs_at(start), next.pool);
                }
                let place = |team: TeamId| tables.iter().enumerate().find_map(|(d, table)| {
                    table.iter().position(|row| row.team == team).map(|p| format!("D{} {}", d + 1, p + 1))
                });
                if let Some(moved) = &moved {
                    for (i, team) in moved.promoted.iter().enumerate() {
                        let pos = tables[0].iter().position(|row| row.team == *team).unwrap();
                        survived.0 += usize::from(pos < tables[0].len() - format.tiers[0].down);
                        survived.1 += 1;
                        let how = if i == 2 { "playoff winner" } else { "promoted" };
                        println!("  {how} {} finished {:?}", code(team), place(*team));
                    }
                    for team in moved.relegated.iter().chain(&moved.drawn) {
                        println!("  {} (from {}) finished {:?}",
                            code(team), if moved.relegated.contains(team) { "D1" } else { "pool" }, place(*team));
                    }
                }
                let spread = |table: &[crate::Standing], games: f64| {
                    let points: Vec<f64> = table.iter().map(|row| f64::from(row.points) * 38.0 / games).collect();
                    let mean = points.iter().sum::<f64>() / points.len() as f64;
                    (points.iter().map(|p| (p - mean).powi(2)).sum::<f64>() / points.len() as f64).sqrt()
                };
                let mut smallest = (usize::MAX, usize::MAX);
                for row in tables.iter().flatten() {
                    let squad: Vec<_> = state.players.values().filter(|p| p.team == row.team).collect();
                    smallest.0 = smallest.0.min(squad.len());
                    smallest.1 = smallest.1.min(squad.iter().filter(|p| p.position == Position::Goalkeeper).count());
                }
                let mut renewed = 0;
                let mut replaced = 0;
                for (team, keeper) in expiring {
                    let stayed = world.contract_at(keeper, world.now()).is_some_and(|c| c.team == team);
                    if stayed {
                        renewed += 1;
                    } else {
                        let replacement = first_choice(&world, team).expect("keeper left without cover");
                        assert_ne!(replacement, keeper);
                        assert_eq!(world.contract_at(replacement, world.now()).unwrap().team, team);
                        replaced += 1;
                    }
                    if Some(team) == managed {
                        println!("  {} first-choice keeper {}", code(&team), if stayed { "renewed" } else { "replaced" });
                    }
                }
                let champions: Vec<_> = tables.iter().map(|table| code(&table[0].team)).collect();
                let spreads: Vec<_> = tables.iter()
                    .map(|table| format!("{:.1}", spread(table, f64::from(table[0].played))))
                    .collect();
                println!(
                    "seed {seed} season {season}: champions {}, points SD {}; smallest squad {}, fewest keepers {}; expiring first-choice keepers: {renewed} renewed, {replaced} replaced",
                    champions.join(", "), spreads.join(" / "), smallest.0, smallest.1,
                );
                if season + 1 < seasons {
                    let next = world.next_divisions().unwrap();
                    assert_eq!(next.pool.len(), opening.pool.len());
                    assert_eq!(next.drawn.iter().collect::<BTreeSet<_>>().len(), format.pool_up);
                    assert_eq!(next.dropped.len(), format.pool_up);
                    let names = |teams: &[TeamId]| teams.iter().map(code).collect::<Vec<_>>().join(" ");
                    println!(
                        "  up {}; down {}; into the pool {}; drawn {}",
                        names(&next.promoted), names(&next.relegated), names(&next.dropped), names(&next.drawn),
                    );
                    moved = Some(next);
                }
            }
        }
        if survived.1 > 0 {
            println!("promoted clubs surviving: {}/{}", survived.0, survived.1);
        }
    }
}
