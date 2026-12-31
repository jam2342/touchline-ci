//! The viewer feed (spec 11 §4, spec 01 §8): one v2 match's recorded positions and
//! events for the 2D viewer, cut at the second on show so the screen cannot look ahead
//! (spec 11 §5.4 V-PEEK).
//!
//! Positions are decimetres in the home side's attacking frame: x runs 0-1050 towards
//! the away goal and y 0-680. A player off the pitch (sent off) is at (−1, −1).

use std::collections::BTreeMap;

use serde::Serialize;

use super::{EventKind, MatchInput, MatchOutput, Outcome, tactics::Role};
use crate::{Club, EventId, PersonId, Player, Position, TeamId};

#[derive(Clone, Debug, Serialize)]
pub struct MatchFeed {
    pub fixture: EventId,
    /// Match-clock seconds the feed covers: the stop while the match is paused, or the
    /// final whistle, past 5400 with added time.
    pub until: u32,
    pub finished: bool,
    /// Event time at which the second half kicked off. Frames between 2700 and this are
    /// first-half added time, shown as 45+.
    pub second_half_at: f32,
    /// Added minutes announced by `until` (spec 01 §5.20): the second half's only at the
    /// final whistle.
    pub added_min: [Option<u8>; 2],
    pub score: [u8; 2],
    pub teams: [FeedTeam; 2],
    pub frames: Vec<FeedFrame>,
    /// What each slot has left in his legs, in percent, once a minute: entry `m` is the
    /// first moment on show from event time `60 m`.
    pub energy: Vec<Vec<u8>>,
    pub events: Vec<FeedEvent>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FeedTeam {
    pub team: TeamId,
    pub name: String,
    pub code: String,
    pub formation: &'static str,
    /// The starting eleven in formation-slot order. Frames and events index slots 0-10
    /// for home and 11-21 for away; a substitute takes over the slot of the player he
    /// replaces.
    pub starting: Vec<FeedPlayer>,
    pub bench: Vec<FeedPlayer>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FeedPlayer {
    pub person: PersonId,
    pub name: String,
    pub position: Position,
    /// The formation slot's label for starters ("LB", "ST"); empty for the bench.
    pub slot: &'static str,
    pub role: Option<Role>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FeedFrame {
    /// Event time in seconds; it runs on through first-half added time.
    pub t: f32,
    pub ball: [i16; 2],
    /// The slot in possession, when the ball is live.
    pub carrier: Option<u8>,
    /// x and y for each slot in turn, home 0-10 then away 11-21.
    pub players: Vec<i16>,
}

#[derive(Clone, Debug, Serialize)]
pub struct FeedEvent {
    pub t: f32,
    pub chain: u32,
    pub team: u8,
    pub kind: EventKind,
    /// The acting slot (0-21).
    pub actor: u8,
    pub target: Option<u8>,
    pub outcome: Outcome,
    pub xg: f32,
    /// Ball position when the event starts, decimetres in the home frame.
    pub at: [i16; 2],
    /// Who was in the acting slot.
    pub person: Option<PersonId>,
    /// Who was in the target slot, or the substitute coming on.
    pub other: Option<PersonId>,
}

/// The match clock for an event time, as the viewer shows it: first-half added time
/// stays on 45:00 and the second half starts from 2700 at `second_half_at`. The feed
/// cuts on this, in `f32` like the viewer, so the two agree on every frame.
pub fn clock(second_half_at: f32, t: f32) -> f32 {
    if t < second_half_at { t.min(2699.999) } else { 2700.0 + (t - second_half_at) }
}

fn dm(metres: f32) -> i16 {
    if metres < 0.0 { -1 } else { (metres * 10.0).round() as i16 }
}

impl MatchFeed {
    /// The feed for a match recorded with positions, up to the match-clock second
    /// `until` (5400 or more shows it to the final whistle).
    pub(crate) fn new(
        fixture: EventId,
        input: &MatchInput,
        out: &MatchOutput,
        until: u32,
        players: &BTreeMap<PersonId, Player>,
        clubs: &BTreeMap<TeamId, Club>,
    ) -> Self {
        let finished = until >= crate::engine::MATCH_SECONDS;
        let second_half_at = out.second_half_at as f32;
        let shown = |t: f32| finished || clock(second_half_at, t) < until as f32;
        let teams = std::array::from_fn(|side| {
            let team = &input.teams[side];
            let club = clubs.get(&team.team);
            let person = |id: PersonId, slot: Option<usize>| {
                let player = &players[&id];
                let def = slot.map(|slot| team.plan.slots_under(out.rules)[slot]);
                FeedPlayer {
                    person: id,
                    name: player.name.clone(),
                    position: player.position,
                    slot: def.map_or("", |def| def.label),
                    role: def.map(|def| def.role),
                }
            };
            FeedTeam {
                team: team.team,
                name: club.map_or_else(String::new, |club| club.name.clone()),
                code: club.map_or_else(String::new, |club| club.code.clone()),
                formation: team.plan.formation.label(),
                starting: team
                    .players
                    .iter()
                    .enumerate()
                    .map(|(slot, p)| person(p.id, Some(slot)))
                    .collect(),
                bench: team.bench.iter().map(|p| person(p.id, None)).collect(),
            }
        });
        let frames = out
            .frames
            .iter()
            .take_while(|frame| shown(frame.t))
            .map(|frame| FeedFrame {
                t: frame.t,
                ball: [dm(frame.ball.0), dm(frame.ball.1)],
                carrier: frame.carrier,
                players: frame.players.iter().flat_map(|&(x, y)| [dm(x), dm(y)]).collect(),
            })
            .collect();
        let mut energy: Vec<Vec<u8>> = Vec::new();
        for frame in out.frames.iter().take_while(|frame| shown(frame.t)) {
            if frame.t >= 60.0 * energy.len() as f32 {
                energy.push(frame.energy.clone());
            }
        }
        let mut on: [Vec<PersonId>; 2] =
            std::array::from_fn(|side| input.teams[side].players.iter().map(|p| p.id).collect());
        let mut score = [0; 2];
        let mut events = Vec::new();
        for e in out.events.iter().take_while(|e| shown(e.t)) {
            let at = |slot: u8| {
                let side = usize::from(slot) / 11;
                on.get(side).and_then(|ids| ids.get(usize::from(slot) % 11)).copied()
            };
            let person = at(e.actor);
            let mut other = e.target.and_then(at);
            match e.kind {
                EventKind::Sub => {
                    let side = usize::from(e.actor) / 11;
                    let coming = e
                        .target
                        .and_then(|bench| input.teams[side].bench.get(usize::from(bench)))
                        .map(|p| p.id);
                    if let Some(id) = coming {
                        on[side][usize::from(e.actor) % 11] = id;
                    }
                    other = coming;
                }
                EventKind::Goal => score[usize::from(e.actor) / 11] += 1,
                EventKind::Instruction | EventKind::Posture => other = None,
                _ => {}
            }
            events.push(FeedEvent {
                t: e.t,
                chain: e.chain,
                team: e.team,
                kind: e.kind,
                actor: e.actor,
                target: e.target,
                outcome: e.outcome,
                xg: e.xg,
                at: [dm(e.at.0), dm(e.at.1)],
                person: if matches!(e.kind, EventKind::Instruction | EventKind::Posture) {
                    None
                } else {
                    person
                },
                other,
            });
        }
        Self {
            fixture,
            until: if finished {
                out.events.last().map_or(until, |e| clock(second_half_at, e.t).ceil() as u32)
            } else {
                until
            },
            finished,
            second_half_at,
            added_min: [
                (until >= crate::engine::HALF_SECONDS).then_some(out.added_min[0]),
                finished.then_some(out.added_min[1]),
            ],
            score,
            teams,
            frames,
            energy,
            events,
        }
    }
}
