//! The training rule in a career: the staff's microcycle and the daily load model
//! (`crate::training`) in place of M1's condition from appearances.

use serde::Serialize;

use super::{World, WorldError};
use crate::{
    PersonId, Position, SimInstant,
    rules::{RuleId, RulePayload, RuleRow},
    training::{self, DAY, MODEL, Session, Workload},
};

/// The sports-science report for a club (spec 04 §5.7-§5.8): the staff's week and each
/// player's loads. Condition is the staff's report; loads are measured.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrainingReport {
    pub club: String,
    pub workload: Workload,
    pub week: Vec<PlannedDay>,
    /// Tactical install capacity over the week, in minutes (§5.6).
    pub install_minutes: f64,
    pub players: Vec<PlayerLoad>,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlannedDay {
    pub date: SimInstant,
    /// For those who played the last match and for the rest.
    pub regulars: Session,
    pub others: Session,
    /// The regulars' planned load points.
    pub load: f64,
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerLoad {
    pub id: PersonId,
    pub name: String,
    pub position: Position,
    pub condition: u8,
    pub sharpness: u8,
    /// 7- and 28-day EWMA load points a day, and the high-speed acute:chronic ratio.
    pub acute: f64,
    pub chronic: f64,
    pub ratio: f64,
    /// Spec 04 §5.10's spike multiplier on non-contact risk (1 for the average regular).
    pub spike: f64,
    pub injured: bool,
    /// His sessions over the last seven days, oldest first.
    pub recent: Vec<Session>,
}

impl World {
    /// When the training rule took effect and its model, for careers created with it.
    pub fn training(&self) -> Option<(crate::SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Training { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Switch on the load model in a new career, before its first match.
    pub fn enable_training(&mut self) -> Result<(), WorldError> {
        if self.training().is_some() {
            return Ok(());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if !state.played.is_empty() {
            return Err(WorldError::InvalidSeed(
                "training can only be switched on for a new career".into(),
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
            payload: RulePayload::Training { model: MODEL },
        });
        self.rules = crate::rules::RuleSet::new(rows)
            .map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// The managed club's workload at `at` (Normal until the manager changes it).
    pub fn workload(&self, at: crate::SimInstant) -> crate::training::Workload {
        self.matchday.as_ref()
            .filter(|state| state.managed_at(at).is_some())
            .and_then(|state| {
                let start = state.spell_start(at);
                state.workloads.iter().rev().find(|(from, _)| *from <= at && *from >= start)
            })
            .map_or(crate::training::Workload::Normal, |&(_, workload)| workload)
    }

    /// Set the managed club's training workload (spec 04 §5.6) from the next day: the
    /// staff rebuild the week at midnight.
    pub fn set_workload(&mut self, workload: crate::training::Workload) -> Result<(), WorldError> {
        if self.training().is_none() {
            return Err(WorldError::NoTraining);
        }
        self.managed_now()?;
        let from = crate::SimInstant::from_seconds(
            (crate::training::day_of(self.now.seconds()) + 1) * crate::training::DAY,
        );
        let current = self.workload(from);
        let state = self.matchday.as_mut().ok_or(WorldError::NoMatchday)?;
        state.workloads.retain(|(at, _)| *at < from);
        if current != workload || !state.workloads.is_empty() {
            state.workloads.push((from, workload));
        }
        Ok(())
    }

    /// The sports-science report for `club` (a code; the managed club by default).
    pub fn training_report(&self, club: Option<&str>) -> Result<TrainingReport, WorldError> {
        if self.training().is_none() {
            return Err(WorldError::NoTraining);
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let managed = state.managed_at(self.now);
        let team = match club {
            None => managed.unwrap_or(state.managed),
            Some(code) => state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))
                .ok_or_else(|| WorldError::UnknownClub(code.to_string()))?
                .id,
        };
        let history = self.history();
        let schedule: Vec<i64> = history.loads().and_then(|l| l.schedule.get(&team))
            .map_or(Vec::new(), |s| s.iter().map(|k| training::day_of(k.seconds())).collect());
        let today = training::day_of(self.now.seconds());
        let workload = if Some(team) == managed { self.workload(self.now) } else { Workload::Normal };
        let week: Vec<PlannedDay> = (today..today + 7).map(|day| {
            let next = schedule.iter().find(|&&d| d >= day).map(|&d| d - day);
            let last = schedule.iter().rev().find(|&&d| d < day).map(|&d| day - d);
            let workload = if Some(team) == managed {
                self.workload(SimInstant::from_seconds(day * DAY))
            } else {
                Workload::Normal
            };
            let regulars = training::planned(next, last, true, workload);
            PlannedDay {
                date: SimInstant::from_seconds(day * DAY),
                regulars: if next == Some(0) { Session::Match } else { regulars.session },
                others: if next == Some(0) { Session::Match } else {
                    training::planned(next, last, false, workload).session
                },
                load: if next == Some(0) { 100.0 } else { regulars.lp },
            }
        }).collect();
        let install_minutes = training::install_capacity(&(today..today + 7).filter_map(|day| {
            let next = schedule.iter().find(|&&d| d >= day).map(|&d| d - day);
            let last = schedule.iter().rev().find(|&&d| d < day).map(|&d| day - d);
            (next != Some(0)).then(|| training::planned(next, last, true, workload))
        }).collect::<Vec<_>>());
        let mut players: Vec<PlayerLoad> = state.players.values()
            .filter(|player| player.team == team)
            .map(|player| {
                let mut recent = Vec::new();
                let (load, _) = history.load(player.id, team, self.now, &self.rng, |day, done| {
                    if day >= today - 7 {
                        recent.push(done.session);
                    }
                });
                let ready = history.readiness(player.id, team, self.now, &self.rng);
                PlayerLoad {
                    id: player.id,
                    name: player.name.clone(),
                    position: player.position,
                    condition: libm::round(ready.reported) as u8,
                    sharpness: libm::round(load.sharpness) as u8,
                    acute: load.acute,
                    chronic: load.chronic,
                    ratio: load.acute_hs.max(10.0) / load.chronic_hs.max(10.0),
                    spike: load.spike(),
                    injured: history.injury(player.id, self.now, &self.rng).is_some(),
                    recent: recent.split_off(recent.len().saturating_sub(7)),
                }
            })
            .collect();
        players.sort_by_key(|p| (p.position as u8, p.id));
        Ok(TrainingReport {
            club: state.clubs[&team].code.clone(),
            workload,
            week,
            install_minutes,
            players,
        })
    }
}
