//! Dated squad membership (spec 06 §4's registration spells, M4 form). Every player's
//! club now is on his record, and each change of club is a stored `Move`, so the squads
//! at any earlier moment are the record with the later moves undone
//! (`MatchdayState::as_of`). Matches already played replay against the squads of their
//! kick-off.

use super::{World, WorldError};
use crate::{PersonId, TeamId};

impl World {
    /// Move a player to another club, or to none (`TeamId::NONE`), now. Contracts make
    /// moves from M4; until then only tests do.
    pub fn move_player(&mut self, person: PersonId, to: TeamId) -> Result<(), WorldError> {
        let now = self.now;
        let state = self.matchday.as_mut().ok_or(WorldError::NoMatchday)?;
        if state.paused.is_some() {
            return Err(WorldError::InvalidSeed("finish the paused match first".into()));
        }
        state.move_player(person, to, now)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{EventId, SimInstant, Systems, Until, WorkerCount, v2::career::MatchEngine};

    fn play_rounds(world: &mut World, rounds: usize) {
        for _ in 0..rounds {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
        }
    }

    /// A regular starter leaves an AI club mid-season for another, then a second player
    /// leaves the game: every match already played still passes the load checks and
    /// replays to its saved shots, the squads before the moves are as they were, and the
    /// season plays on with each player at his new club.
    #[test]
    fn a_mid_season_move_keeps_every_earlier_match_watchable() {
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 2, managed, MatchEngine::V2).unwrap();
        Systems { development: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        let opening = world.matchday().unwrap().players.clone();
        play_rounds(&mut world, 6);
        let state = world.matchday().unwrap();
        let (from, to) = (TeamId(102), TeamId(103));
        let starters = |team: TeamId| -> Vec<PersonId> {
            let state = world.matchday().unwrap();
            state.played.values()
                .flat_map(|played| played.appearances.iter())
                .filter(|a| state.players[&a.person].team == team && a.minutes >= 60)
                .map(|a| a.person)
                .collect()
        };
        let mover = starters(from)[0];
        let leaver = *starters(to).last().unwrap();
        let played: Vec<EventId> = state.played.keys().copied().collect();
        let moved_at = world.now();
        world.move_player(mover, to).unwrap();
        world.move_player(leaver, TeamId::NONE).unwrap();
        let state = world.matchday().unwrap();
        assert_eq!(state.players[&mover].team, to);
        assert_eq!(state.players[&mover].origin(), from);
        assert_eq!(state.team_at(mover, SimInstant::from_seconds(moved_at.seconds() - 1)), from);
        assert_eq!(state.team_at(leaver, moved_at), TeamId::NONE);
        world.check().unwrap();
        for id in &played {
            assert!(world.match_feed(*id).unwrap().is_some(), "{id:?}");
        }
        play_rounds(&mut world, 4);
        world.check().unwrap();
        let state = world.matchday().unwrap();
        let after: Vec<_> = state.played.iter()
            .filter(|(id, _)| !played.contains(id))
            .flat_map(|(_, played)| played.appearances.iter())
            .collect();
        assert!(after.iter().all(|a| a.person != leaver));
        let mover_after: Vec<_> = after.iter().filter(|a| a.person == mover).collect();
        assert!(!mover_after.is_empty(), "the regular starter should play for his new club");
        assert!(mover_after.iter().all(|a| a.team == to));
        for id in state.played.keys() {
            assert!(world.match_feed(*id).unwrap().is_some(), "{id:?}");
        }
        // Back to where he started: his origin stays, so a view between the moves still
        // draws his generated positions by his first club.
        let between = world.now();
        world.move_player(mover, from).unwrap();
        let state = world.matchday().unwrap();
        assert_eq!(state.players[&mover].origin(), from);
        let past = state.as_of(SimInstant::from_seconds(between.seconds() - 1)).unwrap();
        assert_eq!((past.players[&mover].team, past.players[&mover].origin()), (to, from));
        let first = state.as_of(SimInstant::from_seconds(moved_at.seconds() - 1)).unwrap();
        assert_eq!(first.players[&mover].origin, None);
        world.check().unwrap();
        // A reload replays development from the start over the moves: every week reads
        // the squads of its own Monday, so it lands where uninterrupted play did.
        // (The store keeps each player's opening attributes; development replays from them.)
        let mut stored = world.matchday().cloned().unwrap();
        for (id, player) in &mut stored.players {
            *player = crate::Player { team: player.team, origin: player.origin, ..opening[id].clone() };
        }
        let reloaded = World::restore(
            world.seed(),
            world.now(),
            world.calendar().iter().filter(|e| e.id.0 < super::super::RULE_EVENT_BASE).copied().collect(),
            world.rules().rows().to_vec(),
            world.results().clone(),
            Some(stored),
        ).unwrap();
        assert_eq!(
            serde_json::to_string(reloaded.matchday().unwrap()).unwrap(),
            serde_json::to_string(world.matchday().unwrap()).unwrap(),
        );
        for code in ["ARS", "AVL", "MCI"] {
            assert_eq!(
                serde_json::to_string(&reloaded.squad_attributes(Some(code)).unwrap()).unwrap(),
                serde_json::to_string(&world.squad_attributes(Some(code)).unwrap()).unwrap(),
            );
        }
        // The board and morale replay over the moves.
        assert_eq!(world.board().unwrap().len(), 20);
        assert!(world.morale(None).is_ok());
    }
}
