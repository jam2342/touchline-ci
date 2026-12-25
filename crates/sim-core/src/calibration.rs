//! Season calibration harness (spec 02 §10, M1 form).
//!
//! Plays complete league seasons headless, with the managed club's sheet picked
//! the same way as `lineup --auto`, and reports the league-level statistics that the
//! engine is tuned against. Only simulated matches count; the real opening results are
//! excluded so they cannot flatter the engine.

mod rankings;
pub use rankings::{Rankings, rankings};

use std::{collections::{BTreeMap, BTreeSet}, sync::{Condvar, Mutex}};

use crate::{
    EventKind, PersonId, TeamId, Until, WorkerCount, World, WorldError, league::ImportedLeague,
    v2::career::MatchEngine,
};

/// Pooled 2024/25 and 2025/26 Premier League, 760 matches (openfootball, pinned in
/// `data/club_strength_2026_27.json`). Bands are for pooled multi-season runs (spec 02
/// §10: single-season gates sit inside one season's standard error).
pub const TARGETS: &[Target] = &[
    Target { metric: Metric::Goals, real: 2.84, tolerance: 0.12 },
    Target { metric: Metric::HomeWins, real: 0.417, tolerance: 0.03 },
    Target { metric: Metric::Draws, real: 0.260, tolerance: 0.03 },
    Target { metric: Metric::NilNil, real: 0.057, tolerance: 0.015 },
    Target { metric: Metric::HomeGoalEdge, real: 0.20, tolerance: 0.08 },
    Target { metric: Metric::PointsSpread, real: 16.8, tolerance: 3.0 },
    Target { metric: Metric::PriorSlope, real: 1.0, tolerance: 0.2 },
];

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Metric {
    Goals,
    HomeWins,
    Draws,
    NilNil,
    HomeGoalEdge,
    /// Standard deviation of points scaled to 38 matches.
    PointsSpread,
    /// Regression slope of simulated goal difference per game on the pre-season prior.
    PriorSlope,
}

impl Metric {
    pub fn label(self) -> &'static str {
        match self {
            Self::Goals => "goals per match",
            Self::HomeWins => "home win share",
            Self::Draws => "draw share",
            Self::NilNil => "0-0 share",
            Self::HomeGoalEdge => "home goal edge",
            Self::PointsSpread => "points SD (38 games)",
            Self::PriorSlope => "GD/game vs prior slope",
        }
    }
}

#[derive(Clone, Copy, Debug)]
pub struct Target {
    pub metric: Metric,
    pub real: f64,
    pub tolerance: f64,
}

impl Target {
    pub fn passes(&self, value: f64) -> bool {
        (value - self.real).abs() <= self.tolerance
    }
}

/// Behaviour that has a published reference but no gate yet: printed beside the targets.
#[derive(Clone, Copy, Debug)]
pub struct Observation {
    pub label: &'static str,
    pub value: f64,
    pub reference: &'static str,
}

#[derive(Clone, Debug, Default)]
pub struct CalibrationReport {
    on_target: u32,
    xg_milli: u64,
    team_matches: u32,
    ai_team_matches: u32,
    ai_substitutions: u32,
    xi_changes: u32,
    xi_pairs: u32,
    goals_by_substitutes: u32,
    substitute_minutes: u32,
    /// Changes by the position of the player taken off: defenders, midfielders, forwards.
    substituted: [u32; 3],
    late_goals: u32,
    substitution_count: u32,
    starter_conditions: Vec<f64>,
    /// Regular starters' kick-off condition and non-contact load (`Readiness::risk`) by
    /// rest since their previous start: four days or fewer, six or more.
    short_rest: (u32, f64, f64),
    long_rest: (u32, f64, f64),
    risk_total: f64,
    /// Training exposure summed over every player (`condition::Exposure`).
    training: crate::condition::Exposure,
    /// Player-seasons and training injuries under that exposure.
    training_players: u32,
    training_injuries: u32,
    /// Hamstring injuries, those that recur within a year of a return to the same injury
    /// and within 60 days, the spells by severity (≤ 7, 8-28, > 28 days), and the summed
    /// individual non-contact multiplier at starters' kick-offs (training model 3).
    hamstrings: u32,
    recurrences: u32,
    early_recurrences: u32,
    /// Injuries the staff cleared before he healed, and days between clearance and healing.
    cleared_early: u32,
    clearance_gap: f64,
    severity: [u32; 3],
    individual_total: f64,
    team_seasons: u32,
    injuries: u32,
    match_injuries: u32,
    days_lost: u64,
    top_scorer_shares: Vec<f64>,
    /// With the discipline rule: matches with cards kept, cautions (second yellows
    /// included), dismissals, and player-matches missed through suspension.
    carded_matches: u32,
    yellows: u32,
    reds: u32,
    second_yellows: u32,
    banned: u32,
    pub seasons: u32,
    pub matches: u32,
    pub shots: u32,
    goals: u32,
    home_wins: u32,
    draws: u32,
    nil_nil: u32,
    home_minus_away: i64,
    /// Sums for the spread of goals: home, away, their squares and their product.
    goal_moments: [f64; 5],
    /// By kick-off style pairing (home, away): matches, 0-0s and goals.
    pub pairings: BTreeMap<(&'static str, &'static str), [u32; 3]>,
    /// By a side's kick-off formation: team-matches, goals for and goals against.
    pub shapes: BTreeMap<&'static str, [u32; 3]>,
    points_per_game: Vec<f64>,
    /// (Seed, club) keeps the same side in different careers distinct after promotion.
    prior_pairs: BTreeMap<(u64, TeamId), (f64, f64)>,
    /// Matches involving a club from outside this division at the start of the career.
    mover_matches: u32,
    mover_draws: u32,
    mover_nil_nil: u32,
    /// Mean starting XI rating against simulated points scaled to 38 games.
    xi_points: [Vec<(f64, f64)>; 2],
    /// Morale (spec 04 §5.13): match grades' sum, sum of squares and count; each
    /// team-match's (expected points, points); minutes played and available by role
    /// (key, first team, rotation, backup, prospect); and states sampled every four weeks
    /// from the eighth: happiness, confidence and role.
    grades: [f64; 3],
    expected_points: Vec<(f64, f64)>,
    role_minutes: [(f64, f64, u32); 6],
    morale_states: Vec<(crate::morale::Role, f64, f64, f64, f64)>,
    /// Requests made in each season (morale model 2): by issue (role, transfer), by the
    /// requester's role, those preceded by three weeks of visible unhappiness, and those
    /// that settled.
    requests: [u32; 2],
    requests_by_role: [u32; 6],
    requests_preceded: u32,
    requests_settled: u32,
    /// The AI managers' answers to requests (morale model 3): requests answered, and the
    /// answers' summed quality and changes to (playing time, trust, confidence).
    requests_answered: u32,
    answers: u32,
    answer_effects: [f64; 4],
    /// The board (model 1, display only): club-seasons, weekly confidence summed, reviews,
    /// clubs below 40 at some review, objectives met (all, and survival targets), and
    /// the expected number of sackings had boards acted.
    boards: u32,
    board_confidence: f64,
    board_weeks: u32,
    boards_below_40: u32,
    objectives_met: u32,
    survival: (u32, u32),
    expected_sackings: f64,
    /// Season-end components summed: results, objective, and points against the target.
    board_ends: [f64; 3],
    /// Under the sackings rule: managers sacked, their league games in charge summed, and
    /// the board's confidence at the sacking summed.
    sackings: u32,
    sacked_games: u32,
    sacked_confidence: f64,
    sackings_rule: bool,
    /// Contracts (model 1): club-seasons, the top earner's and the median player's
    /// shares of the bill summed, top-3 earners outside the club's top three estimates,
    /// seasons left summed over contracts, and the bills' range summed (low, high).
    wage_clubs: u32,
    wage_top: f64,
    wage_median: f64,
    top_earners_outside: u32,
    contract_seasons: (f64, u32),
    bill_range: (f64, f64),
    /// Model 2: expiring opening contracts of first-team players (by the staff's ranking
    /// at the start) and how many were renewed, new contracts' years and uplifts, and
    /// the free agents at the season's end.
    expiring_first_team: (u32, u32),
    renewal_years: Vec<f64>,
    renewal_uplifts: Vec<f64>,
    free_agents: u32,
    renewals_rule: bool,
}

impl CalibrationReport {
    pub fn value(&self, metric: Metric) -> f64 {
        let matches = f64::from(self.matches.max(1));
        match metric {
            Metric::Goals => f64::from(self.goals) / matches,
            Metric::HomeWins => f64::from(self.home_wins) / matches,
            Metric::Draws => f64::from(self.draws) / matches,
            Metric::NilNil => f64::from(self.nil_nil) / matches,
            Metric::HomeGoalEdge => self.home_minus_away as f64 / matches,
            Metric::PointsSpread => {
                let scaled: Vec<_> = self.points_per_game.iter().map(|ppg| ppg * 38.0).collect();
                standard_deviation(&scaled)
            }
            Metric::PriorSlope => linear_fit(self.prior_pairs.values()).0,
        }
    }

    /// Refit the opening slope on the exact club-seed sample behind this season's
    /// slope. The original gate still uses this season's results and opening priors.
    pub fn opening_slope_for_same_clubs(&self, opening: &Self) -> (usize, f64) {
        let pairs = self.prior_pairs.keys().filter_map(|key| opening.prior_pairs.get(key));
        (pairs.clone().count(), linear_fit(pairs).0)
    }

    /// (Matches, draws, goalless draws) for fixtures between original members and
    /// fixtures involving at least one club that started outside the division.
    pub fn results_by_membership(&self) -> [(u32, u32, u32); 2] {
        [
            (self.matches - self.mover_matches, self.draws - self.mover_draws, self.nil_nil - self.mover_nil_nil),
            (self.mover_matches, self.mover_draws, self.mover_nil_nil),
        ]
    }

    /// Spec 02 §10.6. Points per rating point and R² for the same XI, first on
    /// staff estimates and then on ability. Includes promoted and relegated clubs.
    pub fn lineup_fit(&self) -> [(usize, f64, f64); 2] {
        self.xi_points.each_ref().map(|pairs| {
            let (beta, r2) = linear_fit(pairs.iter());
            (pairs.len(), beta, r2)
        })
    }

    /// Total goals' variance over its mean, and the home-away goals correlation.
    pub fn dispersion(&self) -> (f64, f64) {
        let n = f64::from(self.matches.max(1));
        let [h, a, hh, aa, ha] = self.goal_moments.map(|sum| sum / n);
        let (vh, va, cov) = (hh - h * h, aa - a * a, ha - h * a);
        ((vh + va + 2.0 * cov) / (h + a).max(1e-9), cov / (vh * va).sqrt().max(1e-9))
    }

    pub fn shots_per_match(&self) -> f64 {
        f64::from(self.shots) / f64::from(self.matches.max(1))
    }

    pub fn observations(&self) -> Vec<Observation> {
        let shots = f64::from(self.shots.max(1));
        let mut conditions = self.starter_conditions.clone();
        conditions.sort_by(f64::total_cmp);
        let (spread, correlation) = self.dispersion();
        vec![
            Observation {
                label: "goals variance / mean",
                value: spread,
                reference: "0.89-0.90 (PL 24/25, 25/26; Poisson 1.0)",
            },
            Observation {
                label: "home-away goals correlation",
                value: correlation,
                reference: "-0.09 (PL 24/25-25/26 pooled)",
            },
            Observation {
                label: "shots on target",
                value: f64::from(self.on_target) / shots,
                reference: "about 0.34 (prior)",
            },
            Observation {
                label: "mean xG per shot",
                value: self.xg_milli as f64 / 1000.0 / shots,
                reference: "about 0.10-0.11",
            },
            Observation {
                label: "AI subs per team-match",
                value: f64::from(self.ai_substitutions) / f64::from(self.ai_team_matches.max(1)),
                reference: "4.0-4.2 (Opta: 8.0-8.3 a match, 2023/24-2024/25)",
            },
            Observation {
                label: "minutes per sub appearance",
                value: f64::from(self.substitute_minutes) / f64::from(self.substitutions().max(1)),
                reference: "about 23 of 90 (Opta: 25-26 of a 100-minute match)",
            },
            Observation {
                label: "changes replacing defenders",
                value: f64::from(self.substituted[0]) / f64::from(self.substitutions().max(1)),
                reference: "small: centre backs are rarely changed (Hills et al. 2018)",
            },
            Observation {
                label: "changes replacing forwards",
                value: f64::from(self.substituted[2]) / f64::from(self.substitutions().max(1)),
                reference: "largest with wide players (Harper et al.; Hills et al. 2018)",
            },
            Observation {
                label: "goals by substitutes",
                value: f64::from(self.goals_by_substitutes) / f64::from(self.goals.max(1)),
                reference: "12-14% (PL 2022/23 12.2%, 2023/24 13.3%)",
            },
            Observation {
                label: "goals after the 75th minute",
                value: f64::from(self.late_goals) / f64::from(self.goals.max(1)),
                reference: "20-25% with stoppage time (Opta 2022/23-2024/25)",
            },
            Observation {
                label: "top scorer share of team goals",
                value: mean(&self.top_scorer_shares),
                reference: "20-30% (spec 02 §5.6)",
            },
            Observation {
                label: "XI changes per match",
                value: f64::from(self.xi_changes) / f64::from(self.xi_pairs.max(1)),
                reference: "1.0-1.2 for league-only clubs, about 2 with cups (StatsBomb)",
            },
            Observation {
                label: "injuries per team-season",
                value: f64::from(self.injuries) / f64::from(self.team_seasons.max(1)),
                reference: "about 28 for 21 players at ECIS rates (30-45 for 25)",
            },
            Observation {
                label: "share of injuries in matches",
                value: f64::from(self.match_injuries) / f64::from(self.injuries.max(1)),
                reference: "about 0.5 at ECIS rates with league-only exposure",
            },
            Observation {
                label: "days lost per team-season",
                value: self.days_lost as f64 / f64::from(self.team_seasons.max(1)),
                reference: "about 560 for 21 players at ECIS burden (650-900 for 25)",
            },
            Observation {
                label: "starter kick-off condition",
                value: conditions.get(conditions.len() / 2).copied().unwrap_or(0.0),
                reference: "median 82-90 (spec 04)",
            },
            Observation {
                label: "mean kick-off non-contact load",
                value: self.risk_total / conditions.len().max(1) as f64,
                reference: "near M1's, so the ECIS rates hold",
            },
        ]
        .into_iter()
        // Leagues without midweek rounds have no starts on short rest.
        .chain((self.short_rest.0 > 0 && self.long_rest.0 > 0).then(|| {
            [
                Observation {
                    label: "condition lost on ≤4 days' rest",
                    value: self.long_rest.1 / f64::from(self.long_rest.0.max(1))
                        - self.short_rest.1 / f64::from(self.short_rest.0.max(1)),
                    reference: "a few points (spec 04 note; running output holds up, Julian 2021)",
                },
                Observation {
                    label: "non-contact load, ≤4 vs ≥6 days' rest",
                    value: (self.short_rest.2 / f64::from(self.short_rest.0.max(1)))
                        / (self.long_rest.2 / f64::from(self.long_rest.0.max(1))).max(1e-9),
                    reference: "about 1.3 (Bengtsson et al. 2013: 1.32)",
                },
            ]
        }).into_iter().flatten())
        .chain((self.injuries > 0).then(|| {
            let total = f64::from(self.injuries);
            [
                Observation {
                    label: "hamstring share of injuries",
                    value: f64::from(self.hamstrings) / total,
                    reference: "0.22-0.26 (spec 04 §5.10, 2021/22 era)",
                },
                Observation {
                    label: "hamstring recurrences (within a year)",
                    value: f64::from(self.recurrences) / f64::from(self.hamstrings.max(1)),
                    reference: "about 0.18 (ECIS: same type, same side); a one-season world sees only part of it",
                },
                Observation {
                    label: "of those, within 60 days",
                    value: f64::from(self.early_recurrences) / f64::from(self.recurrences.max(1)),
                    reference: "about 0.69 (ECIS)",
                },
                Observation {
                    label: "injuries out ≤ 7 / 8-28 / > 28 days",
                    value: f64::from(self.severity[0]) / total,
                    reference: "0.38-0.45 / 0.40-0.48 / 0.12-0.18 (UEFA classes)",
                },
                Observation {
                    label: "  8-28 days",
                    value: f64::from(self.severity[1]) / total,
                    reference: "0.40-0.48",
                },
                Observation {
                    label: "  more than 28 days",
                    value: f64::from(self.severity[2]) / total,
                    reference: "0.12-0.18",
                },
                Observation {
                    label: "mean kick-off L_age·L_wear",
                    value: self.individual_total / self.starter_conditions.len().max(1) as f64,
                    reference: "near 1 after K_INDIVIDUAL (1 for models before 3)",
                },
                Observation {
                    label: "returns cleared before healed",
                    value: f64::from(self.cleared_early) / total,
                    reference: "under half at average staff (spec 04 §5.12; 0 before model 4)",
                },
                Observation {
                    label: "days between clearance and healing",
                    value: self.clearance_gap / total,
                    reference: "about 10% of the time out at average staff (0 before model 4)",
                },
            ]
        }).into_iter().flatten())
        .chain((self.training.hours > 0.0).then(|| {
            [
                Observation {
                    label: "training hours per player-season",
                    value: self.training.hours / f64::from(self.training_players.max(1)),
                    reference: "about 220 (spec 04 §5.10: 5,500 for a 25-player squad)",
                },
                Observation {
                    label: "training injuries per 1,000 h",
                    value: f64::from(self.training_injuries) / self.training.hours * 1_000.0,
                    reference: "3.4 (ECIS) times the mean load",
                },
                Observation {
                    label: "mean training non-contact load",
                    value: self.training.loaded / self.training.hours,
                    reference: "near 1, so the ECIS training rates hold",
                },
            ]
        }).into_iter().flatten())
        .chain((self.carded_matches > 0).then(|| {
            let matches = f64::from(self.carded_matches);
            [
                Observation {
                    label: "yellow cards per match",
                    value: f64::from(self.yellows) / matches,
                    reference: "3.6-4.4 (PL 2023/24-2024/25; spec 02 F5)",
                },
                Observation {
                    label: "red cards per match",
                    value: f64::from(self.reds) / matches,
                    reference: "0.10-0.16 (PL; spec 02 §5.9)",
                },
                Observation {
                    label: "second yellows per match",
                    value: f64::from(self.second_yellows) / matches,
                    reference: "about half of reds (prior)",
                },
                Observation {
                    label: "suspended player-matches a team-season",
                    value: f64::from(self.banned) / f64::from(self.team_seasons.max(1)),
                    reference: "measured",
                },
            ]
        }).into_iter().flatten())
        .chain((self.grades[2] > 0.0).then(|| self.morale_observations()).into_iter().flatten())
        .chain((self.boards > 0).then(|| self.board_observations()).into_iter().flatten())
        .chain((self.wage_clubs > 0).then(|| self.contract_observations()).into_iter().flatten())
        .collect()
    }

    fn contract_observations(&self) -> Vec<Observation> {
        let clubs = f64::from(self.wage_clubs);
        let seasons = f64::from(self.seasons.max(1));
        vec![
            Observation {
                label: "top earner's share of the bill",
                value: self.wage_top / clubs,
                reference: "0.09-0.12 (spec 06 §5.11, real squads; 21-player generated squads run high)",
            },
            Observation {
                label: "median player's share of the bill",
                value: self.wage_median / clubs,
                reference: "0.025-0.035 (real squads; generated squads' mean share is 0.048)",
            },
            Observation {
                label: "top-3 earners outside the top-3 estimates",
                value: f64::from(self.top_earners_outside) / (3.0 * clubs),
                reference: "below 0.35 (spec 06 §5.11)",
            },
            Observation {
                label: "years left on opening contracts",
                value: self.contract_seasons.0 / f64::from(self.contract_seasons.1.max(1)),
                reference: "measured (age-banded prior)",
            },
            Observation {
                label: "smallest bill, £m a season",
                value: self.bill_range.0 / seasons,
                reference: "prior by league (contract::bills)",
            },
            Observation { label: "largest bill, £m a season", value: self.bill_range.1 / seasons, reference: "" },
        ]
        .into_iter()
        .chain(self.renewals_rule.then(|| {
            let mut uplifts = self.renewal_uplifts.clone();
            uplifts.sort_by(f64::total_cmp);
            [
                Observation {
                    label: "expiring first-team contracts renewed",
                    value: f64::from(self.expiring_first_team.1) / f64::from(self.expiring_first_team.0.max(1)),
                    reference: "0.55-0.70 (spec 06 §10.2)",
                },
                Observation {
                    label: "  years on a new contract",
                    value: mean(&self.renewal_years),
                    reference: "3.0-3.8 (spec 06 §10.2)",
                },
                Observation {
                    label: "  median renewal uplift",
                    value: uplifts.get(uplifts.len() / 2).copied().unwrap_or(0.0),
                    reference: "+0.05-0.25 (spec 06 §5.11)",
                },
                Observation {
                    label: "free agents at the season's end",
                    value: f64::from(self.free_agents) / seasons,
                    reference: "measured (signings start at the first review of July)",
                },
            ]
        }).into_iter().flatten())
        .collect()
    }

    fn board_observations(&self) -> Vec<Observation> {
        let boards = f64::from(self.boards);
        vec![
            Observation {
                label: "board confidence, mean of reviews",
                value: self.board_confidence / f64::from(self.board_weeks.max(1)),
                reference: "about 58 (spec 07 §5.24)",
            },
            Observation {
                label: "boards below 40 at some review",
                value: f64::from(self.boards_below_40) / boards,
                reference: "measured (spec 07's 0.15 can't hold with 6-10 sackings)",
            },
            Observation {
                label: "objectives met",
                value: f64::from(self.objectives_met) / boards,
                reference: "0.55-0.65 (spec 07 §5.23)",
            },
            Observation {
                label: "survival objectives met",
                value: f64::from(self.survival.0) / f64::from(self.survival.1.max(1)),
                reference: "spec 07 §5.23 says above 0.85; open (spec 07 note)",
            },
            Observation {
                label: "season-end results / objective z",
                value: self.board_ends[0] / boards,
                reference: "near 0 for unbiased expectations (objective next)",
            },
            Observation { label: "  ", value: self.board_ends[1] / boards, reference: "objective z" },
            Observation {
                label: "  points against target",
                value: self.board_ends[2] / boards,
                reference: "near 0, less the owners' push",
            },
            Observation {
                label: "expected sackings a season",
                value: self.expected_sackings / f64::from(self.seasons.max(1)),
                reference: if self.sackings_rule {
                    "the AI reviews' hazard summed: near the sackings below"
                } else {
                    "6-10 a Premier League season (spec 07 §5.25)"
                },
            },
        ]
        .into_iter()
        .chain(self.sackings_rule.then(|| {
            let sacked = f64::from(self.sackings.max(1));
            [
                Observation {
                    label: "managers sacked a season",
                    value: f64::from(self.sackings) / f64::from(self.seasons.max(1)),
                    reference: "6-10 a Premier League season (spec 07 §5.25; LMA 9 in 2024/25)",
                },
                Observation {
                    label: "  league games in charge when sacked",
                    value: f64::from(self.sacked_games) / sacked,
                    reference: "measured (one-season careers: tenure starts at kick-off)",
                },
                Observation {
                    label: "  board confidence at the sacking",
                    value: self.sacked_confidence / sacked,
                    reference: "measured",
                },
            ]
        }).into_iter().flatten())
        .collect()
    }

    fn morale_observations(&self) -> Vec<Observation> {
        use crate::morale::Role;
        let n = self.grades[2];
        let mean = self.grades[0] / n;
        let sd = (self.grades[1] / n - mean * mean).max(0.0).sqrt();
        let residual = |keep: &dyn Fn(f64) -> bool| {
            let rows: Vec<_> = self.expected_points.iter().filter(|(e, _)| keep(*e)).collect();
            rows.iter().map(|(e, p)| p - e).sum::<f64>() / rows.len().max(1) as f64
        };
        let share = |role: Role| {
            let (played, available, _) = self.role_minutes[role as usize];
            played / available.max(1.0)
        };
        let states = |role: Option<Role>| -> Vec<&(Role, f64, f64, f64, f64)> {
            self.morale_states.iter().filter(|s| role.is_none_or(|r| s.0 == r)).collect()
        };
        let all = states(None);
        let count = all.len().max(1) as f64;
        let happy = |role: Role| {
            let rows = states(Some(role));
            rows.iter().map(|s| s.1).sum::<f64>() / rows.len().max(1) as f64
        };
        let confidence_mean = all.iter().map(|s| s.2).sum::<f64>() / count;
        let confidence_sd = (all.iter().map(|s| (s.2 - confidence_mean).powi(2)).sum::<f64>() / count).sqrt();
        vec![
            Observation { label: "match grade mean", value: mean, reference: "morale::GRADE_MEAN" },
            Observation { label: "match grade spread (sd)", value: sd, reference: "morale::GRADE_SD" },
            Observation { label: "points minus expected, all", value: residual(&|_| true), reference: "near 0 (morale::expected_points)" },
            Observation { label: "  favourites (expected ≥ 1.8)", value: residual(&|e| e >= 1.8), reference: "near 0" },
            Observation { label: "  underdogs (expected ≤ 1.0)", value: residual(&|e| e <= 1.0), reference: "near 0" },
            Observation { label: "minutes share: key players", value: share(Role::Key), reference: "role expects 0.85 of available" },
            Observation { label: "  first team", value: share(Role::FirstTeam), reference: "0.70" },
            Observation { label: "  rotation", value: share(Role::Rotation), reference: "0.45" },
            Observation { label: "  backup", value: share(Role::Backup), reference: "0.20 (keepers 0.05)" },
            Observation { label: "  prospects", value: share(Role::Prospect), reference: "0.15" },
            Observation { label: "  reserves", value: share(Role::Reserve), reference: "none expected (outside the 25)" },
            Observation { label: "mean happiness: key players", value: happy(Role::Key), reference: "measured" },
            Observation { label: "  first team", value: happy(Role::FirstTeam), reference: "measured" },
            Observation { label: "  rotation", value: happy(Role::Rotation), reference: "measured" },
            Observation { label: "  backup", value: happy(Role::Backup), reference: "measured" },
            Observation { label: "  prospects", value: happy(Role::Prospect), reference: "measured" },
            Observation { label: "  reserves", value: happy(Role::Reserve), reference: "measured" },
            Observation {
                label: "players with H < -0.5",
                value: all.iter().filter(|s| s.1 < -0.5).count() as f64 / count,
                reference: "World Health metric (spec 04 §10); few",
            },
            Observation {
                label: "players with s_pt < -0.5",
                value: all.iter().filter(|s| s.3 < -0.5).count() as f64 / count,
                reference: "would ask about their role (§5.14)",
            },
            Observation {
                label: "  of whom key / first team",
                value: all.iter().filter(|s| s.3 < -0.5 && matches!(s.0, Role::Key | Role::FirstTeam)).count() as f64 / count,
                reference: "measured",
            },
            Observation {
                label: "  of whom backups",
                value: all.iter().filter(|s| s.3 < -0.5 && s.0 == Role::Backup).count() as f64 / count,
                reference: "measured",
            },
            Observation { label: "confidence mean", value: confidence_mean, reference: "near 0" },
            Observation { label: "confidence spread (sd)", value: confidence_sd, reference: "small; events ±0.1-0.3" },
            Observation {
                label: "players with |C| ≥ 0.8",
                value: all.iter().filter(|s| s.2.abs() >= 0.8).count() as f64 / count,
                reference: "rare (spec 04 §5.13 failure mode)",
            },
            Observation {
                label: "requests a club-season",
                value: f64::from(self.requests[0] + self.requests[1]) / f64::from(self.team_seasons.max(1)),
                reference: "0.5-1.5 (spec 04 §5.14 prior)",
            },
            Observation {
                label: "  playing time",
                value: f64::from(self.requests[0]) / f64::from(self.team_seasons.max(1)),
                reference: "measured",
            },
            Observation {
                label: "  transfer",
                value: f64::from(self.requests[1]) / f64::from(self.team_seasons.max(1)),
                reference: "measured",
            },
            Observation {
                label: "  preceded by 3 weeks unhappy",
                value: f64::from(self.requests_preceded) / f64::from((self.requests[0] + self.requests[1]).max(1)),
                reference: "≥ 0.5 of requests",
            },
            Observation {
                label: "  settled by the season's end",
                value: f64::from(self.requests_settled) / f64::from((self.requests[0] + self.requests[1]).max(1)),
                reference: "measured",
            },
            Observation {
                label: "  from key / first team",
                value: f64::from(self.requests_by_role[0] + self.requests_by_role[1])
                    / f64::from(self.team_seasons.max(1)),
                reference: "measured, a club-season",
            },
            Observation {
                label: "  from rotation",
                value: f64::from(self.requests_by_role[2]) / f64::from(self.team_seasons.max(1)),
                reference: "measured, a club-season",
            },
            Observation {
                label: "  from backups / prospects / reserves",
                value: f64::from(self.requests_by_role[3] + self.requests_by_role[4] + self.requests_by_role[5])
                    / f64::from(self.team_seasons.max(1)),
                reference: "measured, a club-season",
            },
            Observation {
                label: "  answered by an AI manager",
                value: f64::from(self.requests_answered) / f64::from((self.requests[0] + self.requests[1]).max(1)),
                reference: "morale model 3; the managed club answers its own",
            },
            Observation {
                label: "  answers' mean quality",
                value: self.answer_effects[0] / f64::from(self.answers.max(1)),
                reference: "measured; the assistant never promises, praises or warns",
            },
            Observation {
                label: "  answers' mean change to s_pt / trust",
                value: self.answer_effects[1] / f64::from(self.answers.max(1)),
                reference: "measured (s_pt; trust on the next line)",
            },
            Observation {
                label: "  ",
                value: self.answer_effects[2] / f64::from(self.answers.max(1)),
                reference: "trust",
            },
            Observation {
                label: "execution shift spread (sd, z)",
                value: (all.iter().map(|s| s.4 * s.4).sum::<f64>() / count).sqrt(),
                reference: "the morale rule's shift; at most 0.10",
            },
        ]
    }

    fn substitutions(&self) -> u32 {
        self.substitution_count
    }

    /// One season of division `division` (1 = the top; a single league is all one
    /// division). `strengths` holds that division's priors.
    fn add_season(&mut self, world: &World, strengths: &BTreeMap<TeamId, f64>, division: u8) {
        self.add_in(world, strengths, division, None, &BTreeMap::new());
    }

    /// The results lines of season `season` (named by the year it starts) of division
    /// `division`: the world-wide lines (boards, contracts, medical, morale) would pool
    /// every season the world has played, so they are left out.
    fn add_in(
        &mut self,
        world: &World,
        strengths: &BTreeMap<TeamId, f64>,
        division: u8,
        season: Option<u16>,
        opening: &BTreeMap<TeamId, [f64; 2]>,
    ) {
        let start = world
            .matchday()
            .and_then(|state| state.league_source.as_ref())
            .and_then(|source| source.start_instant().ok());
        let mut table: BTreeMap<TeamId, (f64, f64, u32)> = BTreeMap::new();
        let mut last_xi: BTreeMap<TeamId, BTreeSet<PersonId>> = BTreeMap::new();
        let mut starts: BTreeMap<PersonId, Vec<crate::SimInstant>> = BTreeMap::new();
        let mut scorers: BTreeMap<(TeamId, PersonId), u32> = BTreeMap::new();
        for event in world.calendar() {
            let (EventKind::Fixture(fixture), Some(result)) =
                (event.kind, world.results().get(&event.id))
            else {
                continue;
            };
            if start.is_some_and(|start| event.at <= start)
                || crate::league::division_of(event.id) != Some(division)
                || season.is_some_and(|season| crate::world::season_of(event.at) != season)
            {
                continue;
            }
            let (home, away) = (result.score.home, result.score.away);
            self.matches += 1;
            self.goals += u32::from(home) + u32::from(away);
            self.home_minus_away += i64::from(home) - i64::from(away);
            let (h, a) = (f64::from(home), f64::from(away));
            for (sum, add) in self.goal_moments.iter_mut().zip([h, a, h * h, a * a, h * a]) {
                *sum += add;
            }
            match home.cmp(&away) {
                std::cmp::Ordering::Greater => self.home_wins += 1,
                std::cmp::Ordering::Equal => {
                    self.draws += 1;
                    if home == 0 {
                        self.nil_nil += 1;
                    }
                }
                std::cmp::Ordering::Less => {}
            }
            if season.is_some()
                && (!strengths.contains_key(&fixture.home) || !strengths.contains_key(&fixture.away))
            {
                self.mover_matches += 1;
                self.mover_draws += u32::from(home == away);
                self.mover_nil_nil += u32::from(home == 0 && away == 0);
            }
            if let Some(state) = world.matchday()
                && let Some(played) = state.played.get(&event.id)
            {
                self.shots += played.shots.len() as u32;
                self.team_matches += 2;
                if let Some(plans) = &played.v2 {
                    if world.discipline().is_some() {
                        use crate::discipline::CardKind;
                        self.carded_matches += 1;
                        for card in &plans.cards {
                            self.yellows += u32::from(matches!(card.kind, CardKind::Yellow | CardKind::SecondYellow));
                            self.reds += u32::from(card.kind.dismissal());
                            self.second_yellows += u32::from(card.kind == CardKind::SecondYellow);
                        }
                    }
                    let name = |side: usize| plans.plans[side].approach();
                    let row = self.pairings.entry((name(0), name(1))).or_default();
                    row[0] += 1;
                    row[1] += u32::from(home + away == 0);
                    row[2] += u32::from(home) + u32::from(away);
                    let sides = [(home, away), (away, home)];
                    for (side, (scored, conceded)) in sides.into_iter().enumerate() {
                        let shape = plans.plans[side].formation.label();
                        let row = self.shapes.entry(shape).or_default();
                        row[0] += 1;
                        row[1] += u32::from(scored);
                        row[2] += u32::from(conceded);
                    }
                }
                for shot in &played.shots {
                    self.on_target += u32::from(shot.on_target == Some(true));
                    self.xg_milli += u64::from(shot.xg_milli.unwrap_or(0));
                }
                let entering: BTreeSet<_> =
                    played.substitutions.iter().map(|change| change.on).collect();
                for change in &played.substitutions {
                    self.substitution_count += 1;
                    match state.players[&change.off].position {
                        crate::Position::Defender => self.substituted[0] += 1,
                        crate::Position::Midfielder => self.substituted[1] += 1,
                        crate::Position::Forward => self.substituted[2] += 1,
                        crate::Position::Goalkeeper => {}
                    }
                    self.substitute_minutes += 90 - crate::engine::minute(change.second);
                }
                self.match_injuries += played.injuries.len() as u32;
                for shot in played.shots.iter().filter(|shot| shot.goal) {
                    *scorers.entry((shot.team, shot.shooter)).or_insert(0) += 1;
                    self.late_goals += u32::from(shot.second >= 75 * 60);
                }
                self.goals_by_substitutes += played
                    .shots
                    .iter()
                    .filter(|shot| shot.goal && entering.contains(&shot.shooter))
                    .count() as u32;
                for team in [fixture.home, fixture.away] {
                    if Some(team) != state.managed_at(crate::world::kickoff(event.at)) {
                        self.ai_team_matches += 1;
                        self.ai_substitutions += played
                            .substitutions
                            .iter()
                            .filter(|change| state.team_at(change.off, crate::world::kickoff(event.at)) == team)
                            .count() as u32;
                    }
                    let [starting, _] = played.starting([team, team]);
                    let starting: BTreeSet<PersonId> = starting.into_iter().collect();
                    if let Some(previous) = last_xi.insert(team, starting.clone()) {
                        self.xi_changes += starting.difference(&previous).count() as u32;
                        self.xi_pairs += 1;
                    }
                    for &person in &starting {
                        starts.entry(person).or_default().push(event.at);
                    }
                }
            }
            for (team, scored, conceded) in [(fixture.home, home, away), (fixture.away, away, home)]
            {
                let row = table.entry(team).or_default();
                row.0 += f64::from(crate::standings::points(scored, conceded));
                row.1 += f64::from(scored) - f64::from(conceded);
                row.2 += 1;
            }
        }
        // Kick-off condition of regular starters (20 or more starts).
        let history = world.history();
        let mut team_goals: BTreeMap<TeamId, (u32, u32)> = BTreeMap::new();
        for (&(team, _), &goals) in &scorers {
            let entry = team_goals.entry(team).or_default();
            entry.0 += goals;
            entry.1 = entry.1.max(goals);
        }
        self.top_scorer_shares.extend(
            team_goals
                .values()
                .filter(|(total, _)| *total > 0)
                .map(|&(total, top)| f64::from(top) / f64::from(total)),
        );
        for (team, (points, difference, games)) in table {
            let games = f64::from(games);
            self.points_per_game.push(points / games);
            if let Some(ratings) = opening.get(&team) {
                for (pairs, &rating) in self.xi_points.iter_mut().zip(ratings) {
                    pairs.push((rating, points / games * 38.0));
                }
            }
            if let Some(&prior) = strengths.get(&team) {
                self.prior_pairs.insert((world.seed(), team), (prior, difference / games));
            }
        }
        if season.is_some() {
            self.seasons += 1;
            return;
        }
        if world.contracts_rule().is_some()
            && let Some(state) = world.matchday()
        {
            let start = world.contracts_rule().map(|(at, _)| at).expect("checked");
            let mut bills = Vec::new();
            for club in state.clubs.values() {
                let Ok(view) = world.contracts_at(Some(&club.code), start) else { continue };
                let mut shares: Vec<f64> = view.rows.iter().map(|r| r.share).collect();
                shares.sort_by(f64::total_cmp);
                if shares.is_empty() {
                    continue;
                }
                self.wage_clubs += 1;
                self.wage_top += shares[shares.len() - 1];
                self.wage_median += shares[shares.len() / 2];
                // Ties in the estimate count as inside: the third best estimate is the bar.
                let mut estimates: Vec<u8> = view.rows.iter().map(|r| r.estimate).collect();
                estimates.sort_unstable_by(|a, b| b.cmp(a));
                let bar = estimates.get(2).copied().unwrap_or(0);
                self.top_earners_outside += view.rows.iter().take(3).filter(|r| r.estimate < bar).count() as u32;
                for row in &view.rows {
                    self.contract_seasons.0 += (row.expires.seconds() - start.seconds()) as f64 / (365.25 * 86_400.0);
                    self.contract_seasons.1 += 1;
                }
                bills.push(view.bill / 1e6);
            }
            if !bills.is_empty() {
                bills.sort_by(f64::total_cmp);
                self.bill_range.0 += bills[0];
                self.bill_range.1 += bills[bills.len() - 1];
            }
            if world.contracts_rule().is_some_and(|(_, model)| model >= 2) {
                self.renewals_rule = true;
                let mut first_team = BTreeMap::new();
                for team in state.clubs.keys() {
                    let mut squad: Vec<_> = state.players.values()
                        .filter(|p| state.team_at(p.id, start) == *team)
                        .collect();
                    squad.sort_by(|a, b| world.estimate_at(b, start).cmp(&world.estimate_at(a, start)).then(a.id.cmp(&b.id)));
                    for (rank, p) in squad.iter().enumerate() {
                        first_team.insert(p.id, rank < 18);
                    }
                }
                let end = world.now();
                for c in state.contracts.iter().filter(|c| c.signed == start && c.expires <= end) {
                    if first_team.get(&c.person).copied().unwrap_or(false) {
                        self.expiring_first_team.0 += 1;
                        self.expiring_first_team.1 += u32::from(state.contracts.iter()
                            .any(|r| r.person == c.person && r.team == c.team && r.signed > start && r.expires > c.expires));
                    }
                }
                // Renewals only: a graduate's or a signing's first deal with the club is not one.
                for r in state.contracts.iter().filter(|c| c.signed > start) {
                    let Some(old) = state.contracts.iter()
                        .filter(|c| c.person == r.person && c.team == r.team && c.signed < r.signed)
                        .max_by_key(|c| c.signed)
                    else {
                        continue;
                    };
                    // A division clause moves the wage and keeps the deal's end.
                    if r.expires == old.expires {
                        continue;
                    }
                    self.renewal_years.push((r.expires.seconds() - r.signed.seconds()) as f64 / (365.25 * 86_400.0));
                    self.renewal_uplifts.push(f64::from(r.weekly) / f64::from(old.weekly) - 1.0);
                }
                self.free_agents += state.players.values().filter(|p| p.team == TeamId::NONE).count() as u32;
            }
        }
        if let Ok(boards) = world.board() {
            let clubs = boards.len();
            for view in &boards {
                self.boards += 1;
                self.board_confidence += view.weeks.iter().map(|week| week.confidence).sum::<f64>();
                self.board_weeks += view.weeks.len() as u32;
                self.boards_below_40 += u32::from(view.weeks.iter().any(|week| week.confidence < 40.0));
                let met = view.position <= usize::from(view.target);
                self.objectives_met += u32::from(met);
                if usize::from(view.target) > clubs.saturating_sub(4) {
                    self.survival.0 += u32::from(met);
                    self.survival.1 += 1;
                }
                // With the rule, the hazard summed over the judged clubs' reviews (several
                // managers can go in a season; board model 3 judges the manager's club too);
                // without it, the chance the one manager would have gone.
                self.expected_sackings += if world.board_rule().is_some() {
                    let managed = world.matchday().map(|state| state.managed).filter(|_| world.board_model() < 3);
                    if Some(view.team) == managed { 0.0 } else { view.weeks.iter().map(|week| week.sack).sum() }
                } else {
                    view.sacked_by_now
                };
                self.board_ends[0] += view.results;
                self.board_ends[1] += view.objective;
                self.board_ends[2] += f64::from(view.points) - view.target_points;
                for change in view.changes.iter().filter(|change| start.is_none_or(|start| change.sacked > start)) {
                    if change.cause.is_some_and(|cause| cause != crate::managers::Cause::Sacked) {
                        continue;
                    }
                    self.sackings += 1;
                    self.sacked_games += change.games;
                    self.sacked_confidence += change.confidence;
                }
            }
            self.sackings_rule |= world.board_rule().is_some();
        }
        if let (Some(state), Some(start)) = (world.matchday(), start) {
            self.team_seasons += state.clubs.len() as u32;
            if world.discipline().is_some() {
                for event in world.calendar().iter().filter(|e| e.at > start) {
                    if let (EventKind::Fixture(fixture), true) =
                        (event.kind, state.played.contains_key(&event.id))
                    {
                        let at = crate::SimInstant::from_seconds(event.at.seconds());
                        for team in [fixture.home, fixture.away] {
                            self.banned += history.suspended(team, at).len() as u32;
                        }
                    }
                }
            }
            // The season's players: not the graduates who joined at its end.
            let last = last_kickoff(world);
            for player in state.players.values().filter(|p| p.joined.is_none_or(|j| last.is_none_or(|last| j.at <= last))) {
                if let Some(exposure) = history.exposure(player.id, world.now(), world.rng()) {
                    self.training_players += 1;
                    self.training_injuries += history.spells(player.id, world.now(), world.rng())
                        .iter()
                        .filter(|spell| !spell.in_match)
                        .count() as u32;
                    self.training.days += exposure.days;
                    self.training.hours += exposure.hours;
                    self.training.loaded += exposure.loaded;
                }
                let spells = history.spells(player.id, world.now(), world.rng());
                // ECIS counts a recurrence as the same type on the same side.
                let fit = crate::medical::recurrence_fit(history.loads().map_or(0, |loads| loads.model));
                let sided = crate::medical::sides(world.rng(), player.id, &spells, fit);
                for &(spell, side) in sided.iter().filter(|(spell, _)| spell.from > start) {
                    self.injuries += 1;
                    let days = (spell.until.seconds() - spell.from.seconds()) / 86_400;
                    self.days_lost += days as u64;
                    self.severity[match days { ..=7 => 0, 8..=28 => 1, _ => 2 }] += 1;
                    self.cleared_early += u32::from(spell.until < spell.healed);
                    self.clearance_gap += (spell.until.seconds() - spell.healed.seconds()).abs() as f64 / 86_400.0;
                    if spell.kind == crate::InjuryKind::Hamstring {
                        self.hamstrings += 1;
                        let gap = sided.iter()
                            .filter(|&&(p, s)| s == side && p.kind == spell.kind && p.until <= spell.from)
                            .map(|(p, _)| p)
                            .map(|p| (spell.from.seconds() - p.until.seconds()) / 86_400)
                            .min();
                        if gap.is_some_and(|gap| gap <= 365) {
                            self.recurrences += 1;
                        }
                        if gap.is_some_and(|gap| gap <= 60) {
                            self.early_recurrences += 1;
                        }
                    }
                }
            }
        }
        for (person, kickoffs) in starts.iter().filter(|(_, at)| at.len() >= 20) {
            let mut previous: Option<crate::SimInstant> = None;
            for &at in kickoffs {
                let kickoff = crate::SimInstant::from_seconds(at.seconds() - 2 * 60 * 60);
                let Some(team) = world.matchday().and_then(|s| s.players.get(person)).map(|p| p.team) else {
                    continue;
                };
                let ready = history.readiness(*person, team, kickoff, world.rng());
                self.starter_conditions.push(ready.condition);
                self.risk_total += ready.risk;
                self.individual_total += ready.profile.chronic;
                if let Some(previous) = previous {
                    let rest = (at.seconds() - previous.seconds()) as f64 / 86_400.0;
                    let bucket = if rest <= 4.5 {
                        Some(&mut self.short_rest)
                    } else if rest >= 5.5 {
                        Some(&mut self.long_rest)
                    } else {
                        None
                    };
                    if let Some(bucket) = bucket {
                        bucket.0 += 1;
                        bucket.1 += ready.condition;
                        bucket.2 += ready.risk;
                    }
                }
                previous = Some(at);
            }
        }
        if let Some(now) = world.matchday() {
            // The squads as the season's last match kicked off: before the summer's
            // expiries and graduates.
            let view = last_kickoff(world).and_then(|last| now.as_of(last));
            let state = view.as_ref().unwrap_or(now);
            let history = world.history();
            for &team in state.clubs.keys() {
                let (start, inputs) = world.morale_inputs_at(state, team, world.now(), &history);
                if let Some(first) = inputs.first() {
                    self.expected_points.extend(first.matches.iter().map(|game| (game.expected, game.points)));
                }
                for input in &inputs {
                    let row = &mut self.role_minutes[input.role as usize];
                    row.2 += 1;
                    for game in input.matches.iter().filter(|game| game.available) {
                        row.0 += f64::from(game.minutes.min(90));
                        row.1 += 90.0;
                        if let Some(grade) = game.grade {
                            self.grades[0] += grade;
                            self.grades[1] += grade * grade;
                            self.grades[2] += 1.0;
                        }
                    }
                    let replay = input.replay(world.rng(), start, world.now());
                    for request in &replay.requests {
                        self.requests[request.issue as usize] += 1;
                        self.requests_by_role[input.role as usize] += 1;
                        self.requests_preceded += u32::from(request.preceded);
                        self.requests_settled += u32::from(matches!(
                            request.closed,
                            Some((_, crate::morale::Closed::Settled))
                        ));
                        self.requests_answered += u32::from(request.answered.is_some());
                    }
                    for heard in replay.heard.iter().filter(|heard| heard.assistant) {
                        self.answers += 1;
                        let effect = heard.effect;
                        let parts = [effect.quality, effect.playing_time, effect.trust, effect.confidence];
                        for (sum, part) in self.answer_effects.iter_mut().zip(parts) {
                            *sum += part;
                        }
                    }
                    let mut at = start.seconds() + 56 * 86_400;
                    while at <= world.now().seconds() {
                        let morale = input.run(world.rng(), start, crate::SimInstant::from_seconds(at));
                        let shift =
                            crate::morale::exec_shift(morale.confidence, input.traits.pressure);
                        self.morale_states.push((
                            input.role,
                            morale.happiness,
                            morale.confidence,
                            morale.playing_time,
                            shift,
                        ));
                        at += 28 * 86_400;
                    }
                }
            }
        }
        self.seasons += 1;
    }
}

/// Play `seasons` full Premier League seasons on `engine` with seeds `first_seed..` and
/// pool them.
pub fn calibrate_premier_league(
    first_seed: u64,
    seasons: u32,
    workers: WorkerCount,
    engine: MatchEngine,
) -> Result<CalibrationReport, WorldError> {
    calibrate_premier_league_with(first_seed, seasons, workers, engine, &|_| Ok(BTreeMap::new()))
}

/// Real squads for one season's world seed (a player's seed draw depends on it).
pub type SquadSource<'a> =
    dyn Fn(u64) -> Result<BTreeMap<TeamId, Vec<crate::matchday::RealPlayer>>, WorldError> + Sync + 'a;

/// As `calibrate_premier_league`, with each season's squads from `squads` (an empty map
/// keeps the generated squads).
pub fn calibrate_premier_league_with(
    first_seed: u64,
    seasons: u32,
    workers: WorkerCount,
    engine: MatchEngine,
    squads: &SquadSource<'_>,
) -> Result<CalibrationReport, WorldError> {
    calibrate_league(crate::PREMIER_LEAGUE, first_seed, seasons, workers, engine, squads)
}

/// Use each competition's own pooled reference, with the same seven tolerance bands.
pub fn league_targets(pack: &str) -> Result<Vec<Target>, WorldError> {
    division_targets(pack, 1)
}

/// The targets of division `division` of `pack`'s world.
pub fn division_targets(pack: &str, division: u8) -> Result<Vec<Target>, WorldError> {
    let mut targets = TARGETS.to_vec();
    let imported = if crate::league::is_world(pack) {
        crate::league::ImportedWorld::for_pack(pack)?.divisions.into_iter()
            .nth(usize::from(division.max(1)) - 1)
            .ok_or_else(|| WorldError::InvalidLeague(format!("{pack} has no division {division}")))?
    } else {
        ImportedLeague::for_pack(pack)?
    };
    // The Premier League's targets are the defaults, in its own pack and at the top of
    // the English world.
    let premier = division == 1 && ([crate::PREMIER_LEAGUE, crate::ENGLAND, crate::ENGLAND_THREE].contains(&pack));
    if let Some(values) = imported.targets {
        for (target, value) in targets.iter_mut().zip(values) {
            target.real = value;
        }
    } else if !premier {
        return Err(WorldError::InvalidLeague(format!("no calibration targets for {pack}")));
    }
    Ok(targets)
}

pub fn calibrate_league(
    pack: &str,
    first_seed: u64,
    seasons: u32,
    workers: WorkerCount,
    engine: MatchEngine,
    squads: &SquadSource<'_>,
) -> Result<CalibrationReport, WorldError> {
    calibrate_league_with(pack, first_seed, seasons, workers, engine, squads, Default::default())
}

/// As `calibrate_league`, with the M4 systems in `systems` switched on.
pub fn calibrate_league_with(
    pack: &str,
    first_seed: u64,
    seasons: u32,
    workers: WorkerCount,
    engine: MatchEngine,
    squads: &SquadSource<'_>,
    systems: crate::Systems,
) -> Result<CalibrationReport, WorldError> {
    calibrate_division(pack, 1, first_seed, seasons, workers, engine, squads, systems)
}

/// As `calibrate_league_with`, measuring division `division` of `pack`'s world (the
/// English world's second division is the Championship). The managed club is the
/// division's first.
#[allow(clippy::too_many_arguments)]
pub fn calibrate_division(
    pack: &str,
    division: u8,
    first_seed: u64,
    seasons: u32,
    workers: WorkerCount,
    engine: MatchEngine,
    squads: &SquadSource<'_>,
    systems: crate::Systems,
) -> Result<CalibrationReport, WorldError> {
    let strengths = if crate::league::is_world(pack) {
        crate::league::ImportedWorld::for_pack(pack)?.divisions.into_iter()
            .nth(usize::from(division.max(1)) - 1)
            .ok_or_else(|| WorldError::InvalidLeague(format!("{pack} has no division {division}")))?
            .strengths
    } else {
        ImportedLeague::for_pack(pack)?.strengths
    };
    let managed = *strengths.keys().next().expect("the pack has clubs");
    let report = Mutex::new(CalibrationReport::default());
    each_seed(first_seed..first_seed + u64::from(seasons), 1, workers, |seed, workers, turns| {
        let mut world = World::new_league(pack, seed, managed, engine)?;
        let real = squads(seed)?;
        if !real.is_empty() {
            world.replace_squads(real)?;
        }
        systems.enable(&mut world)?;
        play_out(&mut world, workers)?;
        turns.take(0, seed, || {
            report.lock().expect("no season panicked").add_season(&world, &strengths, division);
        });
        Ok(())
    })?;
    Ok(report.into_inner().expect("no season panicked"))
}

/// The seeds' turns to add to each of a run's reports, in seed order, so the sums come out
/// the same however the seeds are spread over the workers.
struct Turns {
    /// The next seed to add to each report, and whether a seed has failed.
    next: Mutex<(Vec<u64>, bool)>,
    moved: Condvar,
}

impl Turns {
    /// Run `add` once every earlier seed has added to `report`; not at all once a seed has
    /// failed, since the run ends with its error.
    fn take(&self, report: usize, seed: u64, add: impl FnOnce()) {
        let next = self.next.lock().expect("no season panicked");
        let next = self.moved
            .wait_while(next, |(next, failed)| !*failed && next[report] < seed)
            .expect("no season panicked");
        if next.1 {
            return;
        }
        // Only this seed's turn can move this report on, so the lock need not be held.
        drop(next);
        add();
        self.next.lock().expect("no season panicked").0[report] += 1;
        self.moved.notify_all();
    }

    fn fail(&self) {
        if let Ok(mut next) = self.next.lock() {
            next.1 = true;
        }
        self.moved.notify_all();
    }
}

/// Play every seed's world with `play`, side by side when there are workers for it. Worlds
/// share nothing, and `play` adds to each of the `reports` in its turn. The error is the
/// first failing seed's.
fn each_seed(
    seeds: std::ops::Range<u64>,
    reports: usize,
    workers: WorkerCount,
    play: impl Fn(u64, WorkerCount, &Turns) -> Result<(), WorldError> + Sync,
) -> Result<(), WorldError> {
    /// Lets the seeds after this one go if it panics.
    struct Release<'a>(&'a Turns);
    impl Drop for Release<'_> {
        fn drop(&mut self) {
            if std::thread::panicking() {
                self.0.fail();
            }
        }
    }
    let (threads, each) = workers.split(seeds.clone().count());
    let turns = Turns { next: Mutex::new((vec![seeds.start; reports], false)), moved: Condvar::new() };
    let (queue, failure) = (Mutex::new(seeds), Mutex::new(None));
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                let _release = Release(&turns);
                loop {
                    let Some(seed) = queue.lock().expect("the queue").next() else { return };
                    if let Err(error) = play(seed, each, &turns) {
                        let mut failure = failure.lock().expect("the failure");
                        if failure.as_ref().is_none_or(|(first, _)| seed < *first) {
                            *failure = Some((seed, error));
                        }
                        // No new seeds; those already playing finish or give up their turn.
                        queue.lock().expect("the queue").by_ref().for_each(drop);
                        turns.fail();
                        return;
                    }
                }
            });
        }
    });
    failure.into_inner().expect("the failure").map_or(Ok(()), |(_, error)| Err(error))
}

/// Freeze the staff's preferred XI assuming full fitness before play. Use one shape for every club
/// so the comparison does not change with a manager's tactical preferences.
fn opening_lineups(world: &World) -> Result<BTreeMap<TeamId, [f64; 2]>, WorldError> {
    use crate::v2::{Formation, career};
    let state = world.matchday().ok_or(WorldError::NoMatchday)?;
    let mut ratings = BTreeMap::new();
    for tier in [1, 2] {
        for row in world.division_table(tier)? {
            let mut squad: Vec<_> = state.players.values()
                .filter(|p| state.team_at(p.id, world.now()) == row.team)
                .collect();
            squad.sort_by_key(|p| (std::cmp::Reverse(p.estimate), p.id));
            let xi = career::best_xi(world.rng(), &squad, Formation::F433, career::SLOT_FIT_RULES,
                |p| crate::engine::latent(p.estimate));
            if xi.len() != 11 {
                return Err(WorldError::InvalidLeague(format!("no opening XI for {:?}", row.team)));
            }
            let mut sums = [0.0; 2];
            for id in xi {
                let player = &state.players[&id];
                sums[0] += f64::from(player.estimate);
                sums[1] += f64::from(player.ability);
            }
            ratings.insert(row.team, sums.map(|sum| sum / 11.0));
        }
    }
    Ok(ratings)
}

/// One season of results in the English world, per division.
pub struct SeasonReports {
    /// The season, named by the year it starts.
    pub season: u16,
    /// Top first.
    pub divisions: Vec<CalibrationReport>,
    /// Each division's finishing places (1 = champions) of the clubs that opened the world
    /// in another division, and the division's size: how movers fare.
    pub movers: Vec<(Vec<usize>, usize)>,
}

/// Play the English world (`pack`: two or three played divisions) for `1 + rollovers`
/// seasons from each seed, rolling over
/// with promotion and relegation, and measure each season's results by division
/// (M4a D4). The managed club is the strongest Premier League club, so it is never
/// relegated into the pool. Only the results lines are measured: the world-wide lines
/// (boards, medical, morale, contracts) would pool every season. A club's prior is
/// its opening division's, so a promoted or relegated club drops out of that
/// division's prior slope.
#[allow(clippy::too_many_arguments)]
pub fn calibrate_rollovers(
    pack: &str,
    first_seed: u64,
    seeds: u32,
    rollovers: u32,
    workers: WorkerCount,
    squads: &SquadSource<'_>,
    systems: crate::Systems,
) -> Result<Vec<SeasonReports>, WorldError> {
    let world_pack = crate::league::ImportedWorld::for_pack(pack)?;
    let strengths: Vec<BTreeMap<TeamId, f64>> =
        world_pack.divisions.iter().map(|d| d.strengths.clone()).collect();
    let managed = *strengths[0]
        .iter()
        .max_by(|a, b| a.1.total_cmp(b.1).then(b.0.cmp(a.0)))
        .map(|(team, _)| team)
        .expect("the Premier League has clubs");
    let count = rollovers as usize + 1;
    let seasons: Vec<Mutex<Option<SeasonReports>>> = (0..count).map(|_| Mutex::new(None)).collect();
    each_seed(first_seed..first_seed + u64::from(seeds), count, workers, |seed, workers, turns| {
        let mut world = World::new_league(pack, seed, managed, MatchEngine::V2)?;
        let real = squads(seed)?;
        if !real.is_empty() {
            world.replace_squads(real)?;
        }
        systems.enable(&mut world)?;
        for index in 0..=rollovers as usize {
            if index > 0 {
                world.advance(Until::FullTime, workers)?;
            }
            let opening = opening_lineups(&world)?;
            play_out(&mut world, workers)?;
            let season = crate::world::season_of(last_kickoff(&world).unwrap_or(world.now()));
            turns.take(index, seed, || {
                let mut reports = seasons[index].lock().expect("no season panicked");
                let reports = reports.get_or_insert_with(|| SeasonReports {
                    season,
                    divisions: strengths.iter().map(|_| CalibrationReport::default()).collect(),
                    movers: strengths.iter().map(|_| (Vec::new(), 0)).collect(),
                });
                for (d, report) in reports.divisions.iter_mut().enumerate() {
                    report.add_in(&world, &strengths[d], d as u8 + 1, Some(season), &opening);
                }
                for (d, movers) in reports.movers.iter_mut().enumerate() {
                    for table in final_tables(&world, d as u8 + 1, season) {
                        movers.1 = movers.1.max(table.len());
                        movers.0.extend(table.iter().enumerate()
                            .filter(|(_, team)| !strengths[d].contains_key(team))
                            .map(|(place, _)| place + 1));
                    }
                }
            });
        }
        Ok(())
    })?;
    Ok(seasons.into_iter().filter_map(|season| season.into_inner().expect("no season panicked")).collect())
}

/// A division's league table for a season (each group's, if it has them), top first, by
/// points, goal difference and goals scored.
fn final_tables(world: &World, division: u8, season: u16) -> Vec<Vec<TeamId>> {
    let mut tables: BTreeMap<u8, BTreeMap<TeamId, (u32, i32, u32)>> = BTreeMap::new();
    for event in world.calendar() {
        let (EventKind::Fixture(fixture), Some(result)) =
            (event.kind, world.results().get(&event.id))
        else {
            continue;
        };
        let Some((_, group)) = crate::league::section_of(event.id)
            .filter(|&(tier, _)| tier == division && crate::world::season_of(event.at) == season)
        else {
            continue;
        };
        let table = tables.entry(group).or_default();
        let (h, a) = (u32::from(result.score.home), u32::from(result.score.away));
        for (team, scored, conceded) in [(fixture.home, h, a), (fixture.away, a, h)] {
            let row = table.entry(team).or_default();
            row.0 += match scored.cmp(&conceded) {
                std::cmp::Ordering::Greater => 3,
                std::cmp::Ordering::Equal => 1,
                std::cmp::Ordering::Less => 0,
            };
            row.1 += scored as i32 - conceded as i32;
            row.2 += scored;
        }
    }
    tables.into_values().map(|table| {
        let mut rows: Vec<_> = table.into_iter().collect();
        rows.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        rows.into_iter().map(|(team, _)| team).collect()
    }).collect()
}

/// Advance to the end of the season, submitting the suggested sheet at each deadline.
pub fn play_out(world: &mut World, workers: WorkerCount) -> Result<(), WorldError> {
    while !world.season_ended() {
        if let Some(view) = world.matchday_view()?
            && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
            && view.at_deadline
            && !view.sheet_submitted
        {
            world.submit_lineup(fixture.id, lineup)?;
        }
        world.advance(Until::FullTime, workers)?;
    }
    Ok(())
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    values.iter().sum::<f64>() / values.len() as f64
}

fn standard_deviation(values: &[f64]) -> f64 {
    if values.is_empty() {
        return 0.0;
    }
    let mean = values.iter().sum::<f64>() / values.len() as f64;
    let variance =
        values.iter().map(|value| (value - mean).powi(2)).sum::<f64>() / values.len() as f64;
    variance.sqrt()
}

/// Least-squares slope with an intercept, and the fraction of variance explained.
fn linear_fit<'a>(pairs: impl Iterator<Item = &'a (f64, f64)> + Clone) -> (f64, f64) {
    let n = pairs.clone().count() as f64;
    if n < 2.0 {
        return (0.0, 0.0);
    }
    let mean_x = pairs.clone().map(|(x, _)| x).sum::<f64>() / n;
    let mean_y = pairs.clone().map(|(_, y)| y).sum::<f64>() / n;
    let (mut xx, mut xy, mut yy) = (0.0, 0.0, 0.0);
    for &(x, y) in pairs {
        xx += (x - mean_x).powi(2);
        xy += (x - mean_x) * (y - mean_y);
        yy += (y - mean_y).powi(2);
    }
    if xx == 0.0 || yy == 0.0 {
        return (0.0, 0.0);
    }
    (xy / xx, xy * xy / (xx * yy))
}

/// The kick-off of the last match played in the world's calendar.
fn last_kickoff(world: &World) -> Option<crate::SimInstant> {
    let state = world.matchday()?;
    world.calendar().iter()
        .filter(|event| matches!(event.kind, EventKind::Fixture(_)) && state.played.contains_key(&event.id))
        .map(|event| crate::world::kickoff(event.at))
        .max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_match_between_two_movers_counts_once() {
        let mut world = World::new_matchday(5);
        play_out(&mut world, WorkerCount::ONE).unwrap();
        let opening = BTreeMap::from([(TeamId(1), -1.0), (TeamId(2), 1.0)]);
        let mut report = CalibrationReport::default();
        let ratings = opening_lineups(&world).unwrap();
        report.add_in(&world, &opening, 1, Some(2026), &ratings);
        assert_eq!(report.lineup_fit().map(|fit| fit.0), [4, 4]);
        let [original, movers] = report.results_by_membership();
        assert_eq!((original.0, movers.0), (2, 10));
        assert_eq!(original.1 + movers.1, report.draws);
        assert_eq!(original.2 + movers.2, report.nil_nil);
        assert_eq!(report.prior_pairs.len(), 2);
    }

    #[test]
    fn lineup_fit_includes_an_intercept_and_handles_constant_ratings() {
        let mut report = CalibrationReport::default();
        report.xi_points[0] = vec![(9., 40.), (10., 55.), (11., 50.)];
        report.xi_points[1] = vec![(10., 40.), (10., 55.), (10., 50.)];
        let [(n, beta, r2), constant] = report.lineup_fit();
        assert_eq!((n, beta), (3, 5.0));
        assert!((r2 - 3.0 / 7.0).abs() < 1e-12);
        assert_eq!(constant, (3, 0.0, 0.0));
    }

    #[test]
    fn opening_slope_matches_both_club_and_seed() {
        let mut opening = CalibrationReport::default();
        let mut later = CalibrationReport::default();
        for (seed, club, prior, gd) in [(1, 1, -1., -2.), (1, 2, 1., 2.), (2, 1, -1., 0.)] {
            opening.prior_pairs.insert((seed, TeamId(club)), (prior, gd));
        }
        later.prior_pairs.insert((1, TeamId(1)), (-1., -1.));
        later.prior_pairs.insert((1, TeamId(2)), (1., 1.));
        assert_eq!(later.opening_slope_for_same_clubs(&opening), (2, 2.0));
        assert_eq!(later.value(Metric::PriorSlope), 1.0);
        assert!((opening.value(Metric::PriorSlope) - 1.5).abs() < 1e-12);
    }
}
