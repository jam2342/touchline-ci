//! What a screen needs to know to put a face to a player: whether he is a real one, whose
//! photograph it may look for, or one the game made up, and where he is from.
//!
//! Nothing is stored and nothing in play reads it.

use serde::Serialize;

use super::World;
use crate::{PersonId, TeamId};

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Face {
    pub person: PersonId,
    /// His name in the squad files if he is real; a made-up player's face needs none.
    pub real: Option<String>,
    /// The country he plays for.
    pub nation: String,
    /// The year he was born, for anyone in a squad.
    pub born: Option<i32>,
}

/// A club's best known player, as a poster names him.
#[derive(Clone, Debug, Serialize)]
pub struct Watched {
    pub person: PersonId,
    pub name: String,
    /// His natural place.
    pub place: &'static str,
}

impl World {
    /// Who these people are to look at, in the order asked.
    pub fn faces(&self, people: &[PersonId]) -> Vec<Face> {
        let players = self.matchday.as_ref().map(|state| &state.players);
        people.iter().map(|&person| match players.and_then(|players| players.get(&person)) {
            Some(player) => Face {
                person,
                real: player.seeded.as_ref().is_some_and(|s| s.seed.is_real()).then(|| player.name.clone()),
                nation: self.nation(player).to_string(),
                born: Some(self.born_in(player)),
            },
            None => Face {
                person,
                real: None,
                nation: crate::names::nation(&self.rng, self.home(), person.0, self.came_from(person)).to_string(),
                born: None,
            },
        }).collect()
    }

    /// The best known of a club's players who could play today, by what the public makes of
    /// him: the man on the poster for its next match.
    pub fn man_to_watch(&self, club: TeamId) -> Option<Watched> {
        let state = self.matchday.as_ref()?;
        let eyes = self.managed_club().filter(|&ours| ours != club).and_then(|ours| self.eyes(ours, self.now));
        let level = |player: &crate::Player| match &eyes {
            Some(eyes) => self.through(eyes, player).0.mean,
            None => f64::from(self.estimate_at(player, self.now)),
        };
        let out = self.injured(state, &[club], self.now, self.now, &self.history());
        state.players.values().filter(|p| p.team == club && !out.contains(&p.id))
            .map(|p| (level(p), p.id)).max_by(|a, b| a.0.total_cmp(&b.0).then(b.1.cmp(&a.1)))
            .map(|(_, person)| Watched {
                person,
                name: state.players[&person].name.clone(),
                place: crate::positions::profile(&self.rng, &state.players[&person]).primary.code(),
            })
    }
}
