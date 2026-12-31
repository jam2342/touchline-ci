//! What the boards make of the cups and Europe (board model 5; `board::Tie`), and what they
//! aim at in Europe. Read from the saved results like the rest of a review.

use std::collections::BTreeMap;

use serde::Serialize;

use super::{Edition, best_side, level};
use crate::board::{self, Ground, Tie, TieKind};
use crate::europe::{Competition, Night, Round};
use crate::matchday::MatchdayState;
use crate::world::{EventKind, ScheduledEvent, World, WorldError, kickoff};
use crate::{SimInstant, TeamId};

/// What a board hopes for from a league phase, by where the club's strength puts it among
/// the 36 in it. It is what the nights are judged against, said in words.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Aim {
    /// The first eight, who miss the play-offs.
    TopEight,
    PlayOffs,
    /// Better sides than it go out here.
    Points,
}

impl Aim {
    fn of(rank: usize) -> Self {
        match rank {
            ..=8 => Self::TopEight,
            9..=24 => Self::PlayOffs,
            _ => Self::Points,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::TopEight => "finish in the top eight",
            Self::PlayOffs => "reach the knockout rounds",
            Self::Points => "take what points it can",
        }
    }
}

/// A club's season in Europe as its board sees it.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeAim {
    pub competition: &'static str,
    /// Its place among the 36 by strength.
    pub rank: usize,
    pub aim: Aim,
}

impl World {
    /// Every tie settled and every European night played by `at` in `edition`, for each club
    /// of ours in it, as its board takes them.
    pub(in crate::world) fn board_ties(
        &self, state: &MatchdayState, edition: &[ScheduledEvent], ranking: &Edition, at: SimInstant,
    ) -> BTreeMap<TeamId, Vec<Tie>> {
        let mut ties: BTreeMap<TeamId, Vec<Tie>> = BTreeMap::new();
        if self.board_model() < board::CUPS_MODEL {
            return ties;
        }
        for event in edition.iter().filter(|event| crate::league::is_cup(event.id)) {
            let (EventKind::Fixture(fixture), start) = (event.kind, kickoff(event.at)) else { continue };
            let Some(result) = self.results.get(&event.id).filter(|_| start < at) else { continue };
            let year = i32::from(crate::world::season_of(start));
            let quality = |team: TeamId| {
                ranking.quality.get(&team).copied()
                    .unwrap_or_else(|| best_side(state.guests.squad(team, year).map(|(_, p)| (p.position, level(p.estimate)))))
            };
            let [home, away] = [fixture.home, fixture.away].map(quality);
            let mut take = |tie: [f64; 2], came: [f64; 2], kind: TieKind| {
                for (side, (team, opponent)) in [(fixture.home, fixture.away), (fixture.away, fixture.home)].into_iter().enumerate() {
                    if !team.is_guest() {
                        let tie = Tie { at: start, event: event.id, opponent, expected: tie[side], came: came[side], kind };
                        ties.entry(team).or_default().push(tie);
                    }
                }
            };
            let night = Night::of(event.id);
            if night.is_some_and(|night| night.round == Round::League) {
                let score = result.score;
                let expected = [crate::morale::expected_points(home, away, true), crate::morale::expected_points(away, home, false)];
                let points = |a, b| f64::from(crate::standings::points(a, b));
                take(expected, [points(score.home, score.away), points(score.away, score.home)], TieKind::Night);
                continue;
            }
            let Some(rule) = self.knockout_of(event).filter(|rule| rule.decide) else { continue };
            let Some(winner) = self.tie_winner(&(event.id, fixture)) else { continue };
            let ground = match (rule.neutral, rule.aggregate) {
                (true, _) => Ground::Neutral,
                (_, true) => Ground::Both,
                _ => Ground::Home,
            };
            let last = night.is_some_and(|night| night.round == Round::Final)
                || crate::league::cup_stage(event.id).is_some_and(|(round, _)| round == 5)
                || self.cup_round(event.id).is_some_and(|(place, _)| self.national_cup().is_some_and(|cup| place.round == cup.last()));
            let chance = board::chance_through(home, away, ground);
            let through = f64::from(u8::from(winner == fixture.home));
            take([chance, 1.0 - chance], [through, 1.0 - through], if last { TieKind::Final } else { TieKind::Round });
        }
        ties
    }

    /// What the board of each of our clubs in a league phase hopes for in the season that
    /// begins in `year`, once it is drawn.
    pub(in crate::world) fn europe_aims(&self, year: i32, at: SimInstant) -> Result<BTreeMap<TeamId, EuropeAim>, WorldError> {
        let mut aims = BTreeMap::new();
        if self.board_model() < board::CUPS_MODEL || self.europe_rule().is_none() {
            return Ok(aims);
        }
        let (continent, edition) = (self.continent(year)?, self.europe_at(year, at)?);
        for competition in Competition::ALL {
            let Some(league) = &edition.leagues[competition as usize] else { continue };
            let mut order: Vec<(f64, TeamId)> = league.clubs.iter().map(|&club| (continent.level(club), club)).collect();
            order.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
            for (rank, (_, club)) in (1..).zip(order).filter(|(_, (_, club))| edition.entered[club] == edition.own) {
                aims.insert(club, EuropeAim { competition: competition.name(), rank, aim: Aim::of(rank) });
            }
        }
        Ok(aims)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Systems, WorkerCount, v2::career::MatchEngine};

    fn season(pack: &str, club: u64, seed: u64, workers: WorkerCount) -> World {
        let mut world = World::new_league(pack, seed, TeamId(club), MatchEngine::V2).unwrap();
        Systems { cups: true, europe: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        crate::calibration::play_out(&mut world, workers).unwrap();
        world
    }

    /// Every tie of the season is on the two clubs' boards and nowhere else, one through and
    /// one out, with chances that add up to one; the holders' boards know they won.
    #[test]
    fn a_boards_ties_are_the_cups() {
        let mut world = season(crate::ENGLAND, 102, 3, WorkerCount::all());
        assert_eq!(world.board_model(), board::CUPS_MODEL);
        let (state, history) = (world.matchday().unwrap(), world.history());
        let mut managers = world.managers.as_deref().cloned().unwrap();
        let editions = super::super::editions(&world.calendar);
        let edition = editions[0];
        let start = super::super::first_review(edition).unwrap();
        let squads = super::super::Squads::new(state);
        let ranking = world.ranking(&squads, start, world.now(), &mut managers);
        let ties = world.board_ties(state, edition, &ranking, world.now());
        let mut by_event: BTreeMap<crate::EventId, Vec<(TeamId, Tie)>> = BTreeMap::new();
        for (&team, list) in &ties {
            assert!(!team.is_guest() && list.windows(2).all(|w| w[0].at <= w[1].at));
            for tie in list {
                by_event.entry(tie.event).or_default().push((team, *tie));
            }
        }
        // The domestic ones are the page's, tie for tie.
        let (mut seen, mut trophies) = (0, Vec::new());
        for view in world.cup_views(None).unwrap() {
            for tie in view.rounds.iter().flat_map(|r| &r.ties).filter(|t| t.winner.is_some()) {
                let two = &by_event[&tie.legs.last().unwrap().0];
                assert_eq!(two.len(), 2);
                let through = two.iter().find(|(team, _)| Some(*team) == tie.winner).unwrap();
                let out = two.iter().find(|(team, _)| Some(*team) != tie.winner).unwrap();
                assert_eq!((through.1.came, out.1.came, through.1.opponent, out.1.opponent), (1.0, 0.0, out.0, through.0));
                assert!((through.1.expected + out.1.expected - 1.0).abs() < 1e-12);
                assert!((through.1.pulse() + out.1.pulse()).abs() < 1e-12);
                if through.1.trophy() {
                    trophies.push(through.0);
                }
                seen += 1;
            }
        }
        let mut winners: Vec<TeamId> = world.cup_honours(2026).iter().map(|h| h.winner).collect();
        winners.sort();
        trophies.sort();
        assert_eq!((trophies, winners.len()), (winners, 2));
        // Nine English clubs play eight or six nights each, and some knockout ties after them.
        let nights = |team: &TeamId| ties[team].iter().filter(|t| t.kind == TieKind::Night).count();
        let abroad = by_event.keys().filter(|id| Night::of(**id).is_some()).count();
        assert_eq!(by_event.len(), seen + abroad);
        let aims = world.europe_aims(2026, world.now()).unwrap();
        assert!(aims.len() == 9 && aims.keys().all(|team| (6..=8).contains(&nights(team))), "{aims:?}");
        assert!(ties.keys().filter(|team| !aims.contains_key(team)).all(|team| nights(team) == 0));
        // As loaded: the boards replayed from the results are the ones played with.
        let board = serde_json::to_string(&world.board().unwrap()).unwrap();
        world.managers = None;
        world.review_boards_until(world.now(), &history).unwrap();
        assert_eq!(serde_json::to_string(&world.board().unwrap()).unwrap(), board);
    }

    /// How often sides went through against the chance their boards gave them, and what the
    /// cups did to the boards (ignored diagnostic; `PACK`, `N` careers of a season).
    #[test]
    #[ignore]
    fn diag_board_ties() {
        use rayon::prelude::*;
        let pack = std::env::var("PACK").unwrap_or_else(|_| "england".into());
        let n: u64 = std::env::var("N").ok().and_then(|v| v.parse().ok()).unwrap_or(8);
        let club = crate::league::league_clubs(&pack).unwrap()[0].id.0;
        let all: Vec<(TeamId, Vec<Tie>, f64)> = (1..=n).into_par_iter().flat_map_iter(|seed| {
            let world = season(&pack, club, seed, WorkerCount::ONE);
            world.board().unwrap().into_iter().map(|view| {
                let moved = view.weeks.iter().map(|w| w.cups).sum::<f64>() / view.weeks.len().max(1) as f64;
                (view.team, view.ties, moved)
            })
        }).collect();
        for (kind, name) in [(TieKind::Round, "rounds"), (TieKind::Final, "finals"), (TieKind::Night, "nights")] {
            let of: Vec<&Tie> = all.iter().flat_map(|(_, ties, _)| ties).filter(|t| t.kind == kind).collect();
            let mean = |f: &dyn Fn(&Tie) -> f64, of: &[&Tie]| of.iter().map(|t| f(t)).sum::<f64>() / of.len().max(1) as f64;
            eprintln!("{pack} {name}: {} at {:.3} expected, {:.3} came, pulse {:+.4}", of.len(), mean(&|t| t.expected, &of), mean(&|t| t.came, &of), mean(&|t| t.pulse(), &of));
            let top = if kind == TieKind::Night { 2.7 } else { 1.0 };
            for band in 0..5 {
                let (low, high) = (top * f64::from(band) / 5.0, top * f64::from(band + 1) / 5.0);
                let within: Vec<&Tie> = of.iter().copied().filter(|t| low <= t.expected && t.expected < high).collect();
                eprintln!("  {low:.2} to {high:.2}: {:5} at {:.3}, {:.3} came", within.len(), mean(&|t| t.expected, &within), mean(&|t| t.came, &within));
            }
        }
        eprintln!("the component over a season, by club: {:+.4}", all.iter().map(|c| c.2).sum::<f64>() / all.len() as f64);
    }
}
