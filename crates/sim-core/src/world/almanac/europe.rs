//! Europe in the almanac: who won UEFA's trophies, and how far a club of ours went.

use serde::Serialize;

use super::Game;
use crate::competitions::Kind;
use crate::europe::{Competition, Edition, Round};
use crate::world::{Score, World, WorldError};
use crate::{SimInstant, TeamId, europe};

/// One of UEFA's trophies in a season.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeanFinal {
    pub competition: &'static str,
    pub winner: String,
    pub finalist: String,
    /// The winner's goals first, before any shoot-out.
    pub score: Score,
    pub penalties: bool,
    /// Whether a club of this world won it.
    pub ours: bool,
}

impl World {
    /// A season of Europe as it stands; `None` in a world without it.
    pub(super) fn european_season(&self, season: u16) -> Result<Option<Edition>, WorldError> {
        let year = i32::from(season);
        if self.europe_rule().is_none() || year < europe::OPENING {
            return Ok(None);
        }
        self.europe_at(year, self.now).map(Some)
    }

    pub(super) fn european_finals(&self, edition: &Edition) -> Vec<EuropeanFinal> {
        let named = |team: TeamId| self.european_club(team, edition.entered[&team], edition.own).club;
        Competition::ALL.into_iter().filter_map(|c| {
            let last = edition.ties.iter().position(|t| t.stage.competition == c && t.stage.round == Round::Final)?;
            let (winner, finalist) = (edition.ties[last].won_by()?, edition.ties[last].lost_by()?);
            let fixture = edition.fixtures.iter().find(|f| f.tie == Some(last))?;
            let (result, first) = (fixture.result?, usize::from(fixture.key.away == winner));
            Some(EuropeanFinal {
                competition: c.name(),
                winner: named(winner),
                finalist: named(finalist),
                score: Score { home: result.goals[first], away: result.goals[1 - first] },
                penalties: result.shootout.is_some(),
                ours: edition.entered[&winner] == edition.own,
            })
        }).collect()
    }

    /// This world's clubs that won one of the trophies, when, and its name.
    pub(super) fn european_winners(&self, edition: &Edition) -> Vec<(TeamId, SimInstant, &'static str)> {
        Competition::ALL.into_iter().filter_map(|c| {
            let last = edition.ties.iter().position(|t| t.stage.competition == c && t.stage.round == Round::Final)?;
            let (winner, at) = (edition.ties[last].won_by()?, edition.fixtures.iter().find(|f| f.tie == Some(last))?.at);
            (edition.entered[&winner] == edition.own).then_some((winner, at, c.name()))
        }).collect()
    }

    /// The last round `team` played in Europe in a season, and the trophy it won.
    pub(super) fn european_run(&self, games: &[Game], edition: &Edition, season: u16, team: TeamId) -> (Option<&'static str>, Option<&'static str>) {
        let last = games.iter().rfind(|g| g.season == season && g.kind == Kind::Europe && g.has(team));
        let won = Competition::ALL.into_iter().find(|&c| edition.winner(c) == Some(team)).map(Competition::name);
        (last.and_then(|game| self.round_of(game.id)), won)
    }
}
