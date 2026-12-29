//! What `sim-cli europe` and the desktop's page show: the three competitions as they stand.

use std::collections::BTreeMap;

use serde::Serialize;

use super::super::{Score, World, WorldError};
use super::nights;
use crate::europe::edition::Side;
use crate::europe::{self, Association, Competition, Edition, Fixture, MatchKey, Round};
use crate::{EventId, SimInstant, TeamId};

/// UEFA's three competitions in one season. Clubs from abroad play one another by a quick
/// result; only our own clubs' matches are played out.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeView {
    pub season: u16,
    pub association: &'static str,
    pub competitions: Vec<EuropeCompetition>,
    /// When something more is drawn or played.
    pub next: Option<SimInstant>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeCompetition {
    pub name: &'static str,
    /// The league phase, once it is drawn: its table and its matches in order.
    pub table: Vec<EuropeRow>,
    pub finished: bool,
    pub matches: Vec<EuropeMatch>,
    /// Qualifying and the knockouts, as far as they are drawn.
    pub rounds: Vec<EuropeRound>,
    pub winner: Option<EuropeClub>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeClub {
    /// Its number among Europe's clubs, which is its own in the world if it is `ours`.
    pub team: TeamId,
    pub club: String,
    pub association: &'static str,
    pub ours: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeRow {
    pub place: usize,
    pub club: EuropeClub,
    pub played: u32,
    pub won: u32,
    pub drawn: u32,
    pub lost: u32,
    pub goals_for: u32,
    pub goals_against: u32,
    pub points: u32,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeMatch {
    /// The matchday, or the leg.
    pub number: u8,
    pub at: SimInstant,
    pub home: EuropeClub,
    pub away: EuropeClub,
    pub score: Option<Score>,
    /// The fixture, if one of our clubs plays in it.
    pub fixture: Option<EventId>,
}

#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeRound {
    pub name: &'static str,
    pub qualifying: bool,
    pub ties: Vec<EuropeTie>,
}

/// Two clubs, the first at home first; `None` for one who is not known yet.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct EuropeTie {
    pub clubs: [Option<EuropeClub>; 2],
    pub legs: Vec<EuropeMatch>,
    pub extra_time: bool,
    pub penalties: bool,
    /// Whether the first or the second went through.
    pub winner: Option<usize>,
}

const ROUNDS: [&str; 10] = [
    "First qualifying round", "Second qualifying round", "Third qualifying round", "Play-off", "League phase",
    "Knockout play-off", "Round of 16", "Quarter-final", "Semi-final", "Final",
];

impl World {
    /// UEFA's competitions in a season, by default the one being played, as they stand now;
    /// `None` in a career without them.
    pub fn europe_view(&self, season: Option<u16>) -> Result<Option<EuropeView>, WorldError> {
        if self.europe_rule().is_none() {
            return Ok(None);
        }
        let year = season.map_or_else(|| self.cup_season(), i32::from);
        let edition = self.europe_at(year, self.now)?;
        let ids: BTreeMap<MatchKey, EventId> = match self.cup_edition(year) {
            // A tie settled this evening is in the calendar only when the night is over.
            Some(held) => nights(&edition).into_iter().map(|(night, f)| (f.key, night.id(held.block())))
                .filter(|(_, id)| held.events.iter().any(|event| event.id == *id)).collect(),
            None => BTreeMap::new(),
        };
        let competitions = Competition::ALL.into_iter().map(|c| self.competition(&edition, c, &ids)).collect();
        Ok(Some(EuropeView { season: year as u16, association: edition.own.name(), competitions, next: edition.next }))
    }

    fn competition(&self, edition: &Edition, which: Competition, ids: &BTreeMap<MatchKey, EventId>) -> EuropeCompetition {
        let club = |team: TeamId| self.european_club(team, edition.entered[&team], edition.own);
        let shown = |f: &Fixture| EuropeMatch {
            number: f.number,
            at: f.at,
            home: club(f.key.home),
            away: club(f.key.away),
            score: f.result.map(|r| Score { home: r.goals[0], away: r.goals[1] }),
            fixture: ids.get(&f.key).copied(),
        };
        let league = edition.leagues[which as usize].as_ref();
        let table = league.map_or(&[][..], |league| &league.table).iter().enumerate().map(|(k, row)| EuropeRow {
            place: k + 1,
            club: club(row.club),
            played: row.played,
            won: row.won,
            drawn: row.drawn,
            lost: row.lost,
            goals_for: row.goals_for,
            goals_against: row.goals_against,
            points: row.points(),
        }).collect();
        let mut matches: Vec<&Fixture> = edition.fixtures.iter()
            .filter(|f| f.key.competition == which && f.key.round == Round::League).collect();
        matches.sort_by_key(|f| (f.at, f.key));
        let rounds = Round::ALL.into_iter().filter(|&round| round != Round::League).filter_map(|round| {
            let ties: Vec<EuropeTie> = edition.ties.iter().enumerate()
                .filter(|(_, tie)| tie.stage.competition == which && tie.stage.round == round)
                .map(|(k, tie)| {
                    let mut legs: Vec<&Fixture> = edition.fixtures.iter().filter(|f| f.tie == Some(k)).collect();
                    legs.sort_by_key(|f| f.number);
                    let last = legs.last().and_then(|f| f.result);
                    EuropeTie {
                        clubs: tie.sides.map(|side| match side {
                            Side::Club(team) => Some(team),
                            Side::Winner(of) => edition.ties[of].won_by(),
                            Side::Loser(of) => edition.ties[of].lost_by(),
                        }).map(|team| team.map(club)),
                        extra_time: last.is_some_and(|r| r.extra),
                        penalties: last.is_some_and(|r| r.shootout.is_some()),
                        winner: tie.winner,
                        legs: legs.into_iter().map(shown).collect(),
                    }
                })
                .collect();
            (!ties.is_empty()).then_some(EuropeRound { name: ROUNDS[round as usize], qualifying: round.is_qualifying(), ties })
        }).collect();
        EuropeCompetition {
            name: which.name(),
            table,
            finished: league.is_some_and(|league| league.finished),
            matches: matches.into_iter().map(shown).collect(),
            rounds,
            winner: edition.winner(which).map(club),
        }
    }

    fn european_club(&self, team: TeamId, association: Association, own: Association) -> EuropeClub {
        let ours = association == own;
        let here = self.matchday.as_ref().and_then(|state| state.clubs.get(&team)).filter(|_| ours);
        EuropeClub {
            team,
            club: here.map(|club| club.name.clone()).or_else(|| europe::club(team).map(|club| club.name.clone()))
                .unwrap_or_else(|| format!("Club {}", team.0)),
            association: association.name(),
            ours,
        }
    }
}
