//! Opposition brief v1 (spec 03 §5.8): the opponent's likely shape, likely XI and at
//! most one exploitable weakness, from what the club can observe. Here that is the
//! opponent's past league matches, replayed from the career record, and injuries that
//! are already public. Nothing reads their team sheet or hidden ratings.

use serde::Serialize;

use super::{EventKind, MatchOutput, engine};

/// The routes a side concedes shots by (spec 03 §5.8 probes; v1 subset).
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Route {
    /// Corners, free kicks and long throws (penalties are left out: too rare to read).
    SetPieces,
    /// Shots soon after they win the ball (the engine's transition actions).
    Counters,
    /// Open play down the defending side's left (the attackers' right).
    LeftChannel,
    /// Open play down the defending side's right.
    RightChannel,
}

pub const ROUTES: [Route; 4] =
    [Route::SetPieces, Route::Counters, Route::LeftChannel, Route::RightChannel];

impl Route {
    pub fn label(self) -> &'static str {
        match self {
            Self::SetPieces => "set pieces",
            Self::Counters => "attacks soon after a turnover",
            Self::LeftChannel => "their left channel",
            Self::RightChannel => "their right channel",
        }
    }
}

/// One shot a side conceded, with the route it came by.
#[derive(Clone, Copy, Debug)]
pub struct Conceded {
    pub route: Route,
    pub chain: u32,
    pub t: f32,
    pub xg: f64,
}

/// The shots `defending` (0 home) conceded in a match, by route. Central open play and
/// penalties belong to no route.
pub fn conceded(out: &MatchOutput, defending: usize) -> Vec<Conceded> {
    let attacking = (1 - defending) as u8;
    let mut shots = Vec::new();
    for (k, e) in out.events.iter().enumerate() {
        if e.kind != EventKind::Shot || e.team != attacking || e.flags & engine::F_PENALTY != 0 {
            continue;
        }
        let chain: Vec<_> = out.events[..k].iter().rev().take_while(|p| p.chain == e.chain).collect();
        let route = if e.flags & (engine::F_SET_PIECE | engine::F_LONG_THROW) != 0 {
            Some(Route::SetPieces)
        } else if e.flags & engine::F_TRANSITION != 0
            || chain.iter().any(|p| p.flags & engine::F_TRANSITION != 0)
        {
            Some(Route::Counters)
        } else {
            // Where the last forward action of the attackers started, in their frame:
            // their left (lanes 0-1) is the defenders' right.
            chain
                .iter()
                .find(|p| {
                    p.team == attacking
                        && matches!(
                            p.kind,
                            EventKind::Pass | EventKind::Cross | EventKind::Carry | EventKind::Dribble
                        )
                })
                .and_then(|p| match p.from.lane() {
                    0 | 1 => Some(Route::RightChannel),
                    3 | 4 => Some(Route::LeftChannel),
                    _ => None,
                })
        };
        if let Some(route) = route {
            shots.push(Conceded { route, chain: e.chain, t: e.t, xg: f64::from(e.xg) });
        }
    }
    shots
}

/// League baseline per team-match for a route: mean xG conceded, its spread between
/// matches, and the spread between teams' true rates. Measured over six seasons of the
/// shipped squads with the AI's house plans and shapes drawn afresh each season, as careers play
/// them (`diag_brief_baselines`); `baselines_match_the_engine` keeps the means in step.
/// A route whose teams do not truly differ (`team_sd` near 0) can never be named a
/// weakness, however a few matches look.
#[derive(Clone, Copy, Debug)]
pub struct Baseline {
    pub mean: f64,
    pub match_sd: f64,
    pub team_sd: f64,
}

pub const BASELINES: [Baseline; 4] = [
    Baseline { mean: 0.351, match_sd: 0.273, team_sd: 0.059 },
    Baseline { mean: 0.654, match_sd: 0.487, team_sd: 0.165 },
    Baseline { mean: 0.049, match_sd: 0.106, team_sd: 0.007 },
    Baseline { mean: 0.063, match_sd: 0.118, team_sd: 0.011 },
];

/// The brief's badge (spec 03 §5.8): Thin under 5 effective matches, Solid over 12.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Confidence {
    Thin,
    Fair,
    Solid,
}

impl Confidence {
    pub fn of(n_eff: f64) -> Self {
        if n_eff < 5.0 {
            Self::Thin
        } else if n_eff <= 12.0 {
            Self::Fair
        } else {
            Self::Solid
        }
    }
}

/// What the staff can say about one route: the weighted rate they saw, the rate they
/// believe once it is shrunk towards the league by how much teams truly differ, and how
/// likely the true rate is above the league's.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Reading {
    pub route: Route,
    pub seen: f64,
    pub estimate: f64,
    pub league: f64,
    pub probability: f64,
    pub n_eff: f64,
}

/// Read a route from `(weight, xG conceded)` per observed match (recency weights).
pub fn read(route: Route, matches: &[(f64, f64)]) -> Reading {
    let index = ROUTES.iter().position(|&r| r == route).expect("a route");
    read_against(route, BASELINES[index], matches)
}

fn read_against(route: Route, base: Baseline, matches: &[(f64, f64)]) -> Reading {
    let total: f64 = matches.iter().map(|(w, _)| w).sum();
    let squares: f64 = matches.iter().map(|(w, _)| w * w).sum();
    let n_eff = if squares > 0.0 { total * total / squares } else { 0.0 };
    let seen = if total > 0.0 {
        matches.iter().map(|(w, x)| w * x).sum::<f64>() / total
    } else {
        base.mean
    };
    // Normal prior on the team's rate, normal noise on the observed mean.
    let prior = base.team_sd * base.team_sd;
    let noise = if n_eff > 0.0 { base.match_sd * base.match_sd / n_eff } else { f64::INFINITY };
    let (estimate, sd) = if prior <= 0.0 || noise.is_infinite() {
        (base.mean, 0.0)
    } else {
        let gain = prior / (prior + noise);
        (base.mean + gain * (seen - base.mean), (prior * noise / (prior + noise)).sqrt())
    };
    let probability = if sd > 0.0 {
        0.5 * (1.0 + libm::erf((estimate - base.mean) / (sd * core::f64::consts::SQRT_2)))
    } else {
        0.5
    };
    Reading { route, seen, estimate, league: base.mean, probability, n_eff }
}

/// The one weakness worth naming: the route most likely to be above the league's rate,
/// if that is at least 80% likely, at least 5% above it, and read from 4 or more
/// effective matches. Otherwise there is nothing reliable to say.
pub fn weakness(readings: &[Reading]) -> Option<Reading> {
    readings
        .iter()
        .filter(|r| r.n_eff >= 4.0 && r.probability >= 0.8 && r.estimate >= 1.05 * r.league)
        .max_by(|a, b| a.probability.total_cmp(&b.probability))
        .copied()
}

/// Instructions in the slice that aim at a route.
pub fn suggestions(route: Route) -> &'static [&'static str] {
    match route {
        Route::SetPieces => &["Long throws: put throw-ins in the final third into their box."],
        Route::Counters => &[
            "Press higher: win the ball where they lose it.",
            "More direct: go forward before they recover their shape.",
        ],
        Route::RightChannel => &["Overlap left: your left-back attacks their right channel."],
        Route::LeftChannel => &[
            "Attack down your right. The slice has no right-side overlap yet; your right-sided \
             players carry it.",
        ],
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Brief {
    pub fixture: crate::EventId,
    pub opponent: crate::TeamId,
    pub name: String,
    /// Their league matches the staff have seen, newest first (at most 12).
    pub seen: Vec<crate::EventId>,
    pub confidence: Confidence,
    /// Likely formations with probabilities, most likely first.
    pub shapes: Vec<(&'static str, f32)>,
    /// How they set up in the v2 matches seen, by recency-weighted share: the shipped
    /// styles (balanced, high-press, low-block) or "own" for anything else.
    pub approach: Vec<(&'static str, f32)>,
    /// The most probable XI: goalkeeper, then defenders, midfielders and forwards.
    pub likely_xi: Vec<LikelyStarter>,
    /// Players publicly known to be out.
    pub out: Vec<crate::PersonId>,
    pub readings: Vec<Reading>,
    pub weakness: Option<Weakness>,
    /// Changes to the club's own plan that suit how they usually set up, best first (the
    /// ideas rule).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub changes: Vec<super::matchup::Suggestion>,
    /// When their manager took charge, if after some of the matches seen (the sackings
    /// rule): those matches show his predecessor's side.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub new_manager: Option<crate::SimInstant>,
}

#[derive(Clone, Debug, Serialize)]
pub struct LikelyStarter {
    pub person: crate::PersonId,
    pub name: String,
    pub position: crate::Position,
    /// The formation's position he is expected to fill.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub slot: Option<crate::positions::Pos>,
    pub p_start: f32,
}

#[derive(Clone, Debug, Serialize)]
pub struct Weakness {
    pub reading: Reading,
    pub text: String,
    /// The chances that show it, biggest first: open these in the viewer.
    pub evidence: Vec<Evidence>,
    pub suggestions: &'static [&'static str],
}

#[derive(Clone, Copy, Debug, Serialize)]
pub struct Evidence {
    pub fixture: crate::EventId,
    pub chain: u32,
    /// Match minute, as the scoreboard shows it (45 or 90 in added time).
    pub minute: u32,
    pub xg: f32,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Thin evidence and routes where teams do not truly differ never make a weakness;
    /// a long run well above the league on a route where they do differ does.
    #[test]
    fn only_real_differences_are_named() {
        let matches = |n: usize, xg: f64| vec![(1.0, xg); n];
        let strong = read(Route::Counters, &matches(12, 1.0));
        assert!(strong.probability > 0.9 && strong.estimate > strong.league);
        assert_eq!(weakness(&[strong]).map(|r| r.route), Some(Route::Counters));
        let thin = read(Route::Counters, &matches(3, 1.5));
        assert_eq!(weakness(&[thin]).map(|r| r.route), None);
        // A route on which teams do not truly differ reads as the league, whatever it saw.
        let level = Baseline { team_sd: 0.0, ..BASELINES[2] };
        let flat = read_against(Route::LeftChannel, level, &matches(12, 0.4));
        assert_eq!((flat.estimate, flat.probability), (level.mean, 0.5));
        assert!(weakness(&[flat]).is_none());
        let average = read(Route::SetPieces, &matches(12, BASELINES[0].mean));
        assert!(weakness(&[average]).is_none());
        assert_eq!(Confidence::of(3.0), Confidence::Thin);
        assert_eq!(Confidence::of(11.0), Confidence::Fair);
        assert_eq!(Confidence::of(13.0), Confidence::Solid);
    }
}
