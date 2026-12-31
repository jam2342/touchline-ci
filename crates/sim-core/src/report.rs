//! Team statistics and coarse v0 match grades (spec 02 §5.14, spec 05 §5.11, M1).
//!
//! Everything here is derived from the saved shots and substitutions, so a halftime
//! report and a full-time report read the same events. The fitted coarse model (trained on
//! masked v2 appearances) replaces the hand-built grade at M6.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::{
    PersonId, Player, Position, TeamId,
    engine::minute,
    matchday::{Shot, Substitution},
    v2::assessment::Assessment,
};

/// Below this many minutes a player gets no grade (spec 05: "under 15 minutes: no number").
const GRADE_MINUTES: u32 = 15;
/// League xG per team per 90 (about half of 2.84 goals per match).
const EXPECTED_XG_PER_90: f64 = 1.42;
/// xG assumed for shots saved before shots carried chance quality.
const LEGACY_SHOT_XG: f64 = 0.105;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TeamStats {
    pub team: TeamId,
    pub goals: u32,
    pub shots: u32,
    /// `None` for matches saved before shots recorded whether they were on target.
    pub on_target: Option<u32>,
    pub xg: f64,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerMatch {
    pub person: PersonId,
    pub team: TeamId,
    pub started: bool,
    pub minutes: u32,
    pub goals: u32,
    pub shots: u32,
    pub xg: f64,
    /// Match grade, 0-10 with 6.5 as "met the role's expectations".
    pub grade: Option<f64>,
    /// Category totals and linked actions from the v2 possession ledger.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub assessment: Option<Assessment>,
    /// Still on the pitch at the time of the report.
    pub on_pitch: bool,
}

pub(crate) struct MatchSummary {
    pub stats: [TeamStats; 2],
    pub players: Vec<PlayerMatch>,
}

pub(crate) fn shot_xg(shot: &Shot) -> f64 {
    shot.xg_milli
        .map_or(LEGACY_SHOT_XG, |milli| f64::from(milli) / 1000.0)
}

/// Statistics and grades for everything that happened before `until` (a match second).
pub(crate) fn summarise(
    players: &BTreeMap<PersonId, Player>,
    teams: [TeamId; 2],
    starting: &[Vec<PersonId>; 2],
    substitutions: &[Substitution],
    shots: &[Shot],
    until: u32,
) -> MatchSummary {
    let mut stats = teams.map(|team| TeamStats {
        team,
        on_target: Some(0),
        ..TeamStats::default()
    });
    for shot in shots.iter().filter(|shot| shot.second < until) {
        let row = &mut stats[usize::from(shot.team != teams[0])];
        row.shots += 1;
        row.goals += u32::from(shot.goal);
        row.xg += shot_xg(shot);
        row.on_target = match (row.on_target, shot.on_target) {
            (Some(count), Some(on)) => Some(count + u32::from(on)),
            _ => None,
        };
    }

    // Spells on the pitch: (person, side, on, off).
    let mut spells: Vec<(PersonId, usize, u32, u32)> = starting
        .iter()
        .enumerate()
        .flat_map(|(side, ids)| ids.iter().map(move |&id| (id, side, 0, u32::MAX)))
        .collect();
    let mut changes: Vec<&Substitution> =
        substitutions.iter().filter(|change| change.second <= until).collect();
    changes.sort_by_key(|change| change.second);
    for change in changes {
        if let Some(spell) = spells
            .iter_mut()
            .find(|spell| spell.0 == change.off && spell.3 == u32::MAX)
        {
            spell.3 = change.second;
            let side = spell.1;
            spells.push((change.on, side, change.second, u32::MAX));
        }
    }

    let players = spells
        .into_iter()
        .map(|(person, side, on, off)| {
            let end = off.min(until);
            let minutes = minute(end).saturating_sub(minute(on));
            let mut line = PlayerMatch {
                person,
                team: teams[side],
                started: on == 0,
                minutes,
                goals: 0,
                shots: 0,
                xg: 0.0,
                grade: None,
                assessment: None,
                on_pitch: off >= until,
            };
            let (mut xg_for, mut xg_against, mut conceded) = (0.0, 0.0, 0);
            for shot in shots.iter().filter(|shot| on <= shot.second && shot.second < end) {
                let xg = shot_xg(shot);
                if shot.team == teams[side] {
                    xg_for += xg;
                    if shot.shooter == person {
                        line.shots += 1;
                        line.goals += u32::from(shot.goal);
                        line.xg += xg;
                    }
                } else {
                    xg_against += xg;
                    conceded += u32::from(shot.goal);
                }
            }
            if minutes >= GRADE_MINUTES {
                let expected = EXPECTED_XG_PER_90 * f64::from(minutes) / 90.0;
                let position = players[&person].position;
                line.grade = Some(grade(
                    position,
                    &line,
                    xg_for - expected,
                    xg_against - expected,
                    xg_against - f64::from(conceded),
                ));
            }
            line
        })
        .collect();
    MatchSummary { stats, players }
}

/// The hand-built v0 coarse grade (spec 02 §5.14): goals and shot quality, the team's
/// chances for and against while the player was on the pitch weighted by role, and for
/// keepers the goals prevented against the chances faced.
fn grade(
    position: Position,
    line: &PlayerMatch,
    xg_for_above: f64,
    xg_against_above: f64,
    goals_prevented: f64,
) -> f64 {
    let (attack, defence) = match position {
        Position::Goalkeeper => (0.0, 0.0),
        Position::Defender => (0.05, 0.35),
        Position::Midfielder => (0.20, 0.20),
        Position::Forward => (0.25, 0.05),
    };
    let keeper = if position == Position::Goalkeeper {
        0.45 * goals_prevented
    } else {
        0.0
    };
    let value = 6.5 + 0.6 * f64::from(line.goals) + 0.25 * line.xg + attack * xg_for_above
        - defence * xg_against_above
        + keeper;
    (value * 10.0).round().clamp(30.0, 100.0) / 10.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::engine::MATCH_SECONDS;

    fn player(id: u64, team: u64, position: Position) -> (PersonId, Player) {
        (
            PersonId(id),
            Player {
                id: PersonId(id),
                team: TeamId(team),
                name: format!("P{id}"),
                position,
                estimate: 12,
                estimated_at: crate::SimInstant::from_seconds(0),
                ability: 12,
                seeded: None,
                origin: None,
                joined: None,
            },
        )
    }

    #[test]
    fn grades_reward_goals_and_skip_cameos() {
        let mut players = BTreeMap::new();
        let mut starting = [Vec::new(), Vec::new()];
        for team in [1, 2] {
            for index in 0..12 {
                let position = match index {
                    0 => Position::Goalkeeper,
                    1..=4 => Position::Defender,
                    5..=7 => Position::Midfielder,
                    _ => Position::Forward,
                };
                let (id, row) = player(team * 100 + index, team, position);
                players.insert(id, row);
                if index < 11 {
                    starting[team as usize - 1].push(id);
                }
            }
        }
        let striker = PersonId(110);
        let shots: Vec<_> = [600, 1800, 3000]
            .into_iter()
            .map(|second| Shot {
                second,
                team: TeamId(1),
                shooter: striker,
                goal: true,
                xg_milli: Some(300),
                on_target: Some(true),
            })
            .collect();
        let late = Substitution {
            off: PersonId(109),
            on: PersonId(111),
            second: 80 * 60,
        };
        let summary = summarise(
            &players,
            [TeamId(1), TeamId(2)],
            &starting,
            &[late],
            &shots,
            MATCH_SECONDS,
        );
        assert_eq!(summary.stats[0].goals, 3);
        assert_eq!(summary.stats[0].on_target, Some(3));
        let line = |id| summary.players.iter().find(|line| line.person == PersonId(id)).unwrap();
        assert!(line(110).grade.unwrap() > 8.0, "{:?}", line(110));
        assert_eq!(line(111).minutes, 10);
        assert_eq!(line(111).grade, None);
        assert_eq!(line(109).minutes, 80);
        // The beaten keeper is below par; his opposite number is not.
        assert!(line(200).grade.unwrap() < 6.5);
        assert!(line(100).grade.unwrap() >= 6.5);
        let at_half = summarise(&players, [TeamId(1), TeamId(2)], &starting, &[late], &shots, 2700);
        assert_eq!(at_half.stats[0].goals, 2);
        assert_eq!(at_half.players.len(), 22);
    }
}
