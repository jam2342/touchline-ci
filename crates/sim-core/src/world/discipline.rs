//! The discipline rule in a career: cards kept on the record and bans served from them
//! (`crate::discipline`).

use super::{World, WorldError};
use crate::{
    discipline::MODEL,
    rules::{RuleId, RulePayload, RuleRow},
};

impl World {
    /// When the discipline rule took effect and its model, for careers created with it.
    pub fn discipline(&self) -> Option<(crate::SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Discipline { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Keep cards and serve suspensions in a new career, before its first match.
    pub fn enable_discipline(&mut self) -> Result<(), WorldError> {
        self.enable_discipline_model(MODEL)
    }

    /// `enable_discipline` with an earlier model, for checking that old careers replay.
    pub(crate) fn enable_discipline_model(&mut self, model: u8) -> Result<(), WorldError> {
        if self.discipline().is_some() {
            return Ok(());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if !state.played.is_empty() {
            return Err(WorldError::InvalidSeed(
                "discipline can only be switched on for a new career".into(),
            ));
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Discipline { model },
        });
        self.rules = crate::rules::RuleSet::new(rows)
            .map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::{EventKind, PersonId, Systems, TeamId, Until, WorkerCount, v2::career::MatchEngine, world::World};

    /// New v2 careers keep cards and run the load model; v1 careers keep the M1 model,
    /// and development does not start on.
    #[test]
    fn new_v2_careers_keep_cards() {
        let v2 = Systems::new_career(MatchEngine::V2);
        assert_eq!((v2.discipline, v2.training, v2.development), (true, true, false));
        let v1 = Systems::new_career(MatchEngine::V1);
        assert!(!v1.discipline && !v1.training);
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 4, managed, MatchEngine::V2).unwrap();
        Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
        assert!(world.discipline().is_some() && world.training().is_some());
        assert!(world.development().is_none());
    }

    /// Over half a season every ban is served: no player appears in a match he was
    /// suspended for, bans happen, and the rates sit near the Premier League's.
    #[test]
    fn suspended_players_sit_out_their_bans() {
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 4, managed, MatchEngine::V2).unwrap();
        world.enable_discipline().unwrap();
        for _ in 0..40 {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
        }
        let history = world.history();
        let state = world.matchday().unwrap();
        let (mut bans, mut matches, mut reds) = (0, 0, 0);
        for event in world.calendar() {
            let (EventKind::Fixture(fixture), Some(played)) = (event.kind, state.played.get(&event.id)) else {
                continue;
            };
            let Some(plans) = &played.v2 else { continue };
            matches += 1;
            reds += plans.cards.iter().filter(|c| c.kind.dismissal()).count();
            let at = super::super::kickoff(event.at);
            for team in [fixture.home, fixture.away] {
                let banned = history.suspended(team, at);
                bans += banned.len();
                for appearance in &played.appearances {
                    assert!(!banned.contains_key(&appearance.person),
                        "{:?} played while suspended", appearance.person);
                }
            }
        }
        assert!(matches > 150, "{matches} v2 matches");
        assert!(bans > 0, "no bans served");
        let reds = reds as f64 / f64::from(matches);
        assert!((0.03..0.25).contains(&reds), "reds a match {reds}");
    }

    fn step(world: &mut World) {
        if let Some(view) = world.matchday_view().unwrap()
            && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
            && view.at_deadline
            && !view.sheet_submitted
        {
            world.submit_lineup(fixture.id, lineup).unwrap();
        }
        world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
    }

    /// A club's played matches after `after`: kick-off and who played for it.
    fn matches_after(world: &World, team: TeamId, after: crate::SimInstant) -> Vec<(crate::SimInstant, Vec<PersonId>)> {
        let state = world.matchday().unwrap();
        world.calendar().iter()
            .filter_map(|event| {
                let EventKind::Fixture(fixture) = event.kind else { return None };
                let played = state.played.get(&event.id)?;
                let at = super::super::kickoff(event.at);
                (at > after && (fixture.home == team || fixture.away == team)).then(|| {
                    (at, played.appearances.iter().filter(|a| a.team == team).map(|a| a.person).collect())
                })
            })
            .collect()
    }

    /// Discipline model 2: a player banned at one AI club who serves part of the ban and
    /// moves to another with matches still to serve sits out his new club's next matches
    /// until the ban is served, and his old club no longer lists him. A ban served before
    /// a move costs nothing. Model 1 careers keep serving the ban by the old club's
    /// matches, so the player is free at once at his new club.
    #[test]
    fn a_ban_follows_a_moved_player() {
        for model in [1, super::MODEL] {
            let managed = crate::premier_league_clubs().unwrap()[0].id;
            let mut world = World::new_league(crate::PREMIER_LEAGUE, 4, managed, MatchEngine::V2).unwrap();
            world.enable_discipline_model(model).unwrap();
            assert_eq!(world.discipline().unwrap().1, model);
            // Play on until a player of an AI club has a ban of two matches or more to serve.
            let (person, from, banned) = loop {
                step(&mut world);
                if world.matchday().unwrap().paused.is_some() {
                    continue;
                }
                let (history, now) = (world.history(), world.now());
                let state = world.matchday().unwrap();
                let found = state.clubs.keys().filter(|&&team| team != managed).find_map(|&team| {
                    history.suspended(team, now).into_iter().find(|&(_, n)| n >= 2).map(|(person, n)| (person, team, n))
                });
                if let Some(found) = found {
                    break found;
                }
            };
            // He serves the first match of it at his old club, and moves with the rest.
            let found_at = world.now();
            while world.matchday().unwrap().paused.is_some() || matches_after(&world, from, found_at).is_empty() {
                step(&mut world);
            }
            let remaining = banned - 1;
            assert_eq!(world.history().suspended(from, world.now()).get(&person), Some(&remaining));
            let state = world.matchday().unwrap();
            assert_eq!(state.players[&person].team, from);
            let to = *state.clubs.keys().find(|&&team| team != managed && team != from).unwrap();
            let moved_at = world.now();
            world.move_player(person, to).unwrap();
            let history = world.history();
            let (at_from, at_to) = (history.suspended(from, moved_at), history.suspended(to, moved_at));
            if model >= 2 {
                assert!(!at_from.contains_key(&person), "the old club still lists him");
                assert_eq!(at_to.get(&person), Some(&remaining), "the ban did not follow him");
            } else {
                assert_eq!(at_from.get(&person), Some(&remaining));
                assert!(!at_to.contains_key(&person));
            }
            // Play until both clubs have played past the ban.
            for _ in 0..60 {
                if world.matchday().unwrap().paused.is_none()
                    && matches_after(&world, to, moved_at).len() > usize::from(remaining)
                    && !matches_after(&world, from, moved_at).is_empty()
                {
                    break;
                }
                step(&mut world);
            }
            let history = world.history();
            let new_club = matches_after(&world, to, moved_at);
            let old_club = matches_after(&world, from, moved_at);
            assert!(new_club.len() > usize::from(remaining) && !old_club.is_empty());
            if model >= 2 {
                for (k, (kickoff, players)) in new_club.iter().enumerate().take(usize::from(remaining) + 1) {
                    let left = remaining - k as u8;
                    assert_eq!(history.suspended(to, *kickoff).get(&person).copied(), (left > 0).then_some(left),
                        "new club's match {k}");
                    if left > 0 {
                        assert!(!players.contains(&person), "played while suspended in the new club's match {k}");
                    }
                }
                for (kickoff, _) in &old_club {
                    assert!(!history.suspended(from, *kickoff).contains_key(&person));
                }
                // Served now: a second move carries nothing.
                let now = world.now();
                assert!(!history.suspended(to, now).contains_key(&person), "a new ban: pick another seed");
                let third = *world.matchday().unwrap().clubs.keys()
                    .find(|&&team| ![managed, from, to].contains(&team))
                    .unwrap();
                world.move_player(person, third).unwrap();
                let history = world.history();
                assert!(!history.suspended(third, now).contains_key(&person));
                assert!(!history.suspended(to, now).contains_key(&person));
            } else {
                assert!(!history.suspended(to, new_club[0].0).contains_key(&person));
                assert_eq!(history.suspended(from, old_club[0].0).get(&person), Some(&remaining));
            }
            world.check().unwrap();
        }
    }

    /// The quick count of bans is the one walking every match gives, for every club
    /// through three seasons of contracts, moves and free agents.
    #[test]
    fn bans_counted_quickly_are_the_ones_walked() {
        // The English world: its pool clubs play only cup ties, so their bans can outlast
        // a season (they do on this seed).
        let mut world = World::new_league(crate::ENGLAND, 1, TeamId(102), MatchEngine::V2).unwrap();
        crate::Systems { contracts: true, sackings: false, ..crate::Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        for season in 0..3 {
            if season > 0 {
                world.advance(crate::Until::FullTime, crate::WorkerCount::all()).unwrap();
            }
            while !world.season_ended() {
                if let Some(view) = world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    world.submit_lineup(fixture.id, lineup).unwrap();
                }
                world.advance(crate::Until::FullTime, crate::WorkerCount::all()).unwrap();
            }
        }
        let state = world.matchday().unwrap();
        assert!(state.moves.len() > 50);
        let history = world.history();
        let (mut found, mut moved) = (0, 0);
        for week in 0..150 {
            let at = crate::SimInstant::from_seconds(world.now().seconds() - week * 7 * 86_400);
            for &team in state.clubs.keys() {
                let bans = history.suspended(team, at);
                assert_eq!(bans, history.suspended_by_walk(team, at), "{team:?} at {at}");
                for player in state.players.keys().filter(|p| state.team_at(**p, at) == team) {
                    assert_eq!(history.is_suspended(*player, team, at), bans.contains_key(player), "{player:?} at {at}");
                }
                found += bans.len();
                moved += bans.keys().filter(|p| state.moves.iter().any(|m| m.person == **p)).count();
            }
        }
        assert!(found > 200 && moved > 20, "{found} {moved}");
    }
}
