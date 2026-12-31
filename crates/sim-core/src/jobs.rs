//! The manager's career between jobs (board model 3; spec 09 §5.17, §5.20 and §5.23 at
//! M4's "job market v1"). The board sacks the manager as it sacks anyone else. Out of
//! work, he sees the vacancies that sackings open, applies, and gets an offer when the
//! club's shortlist reaches him before another candidate says yes. The vacancy, the
//! shortlist and every draw are replayed from the seed and the results. The only facts
//! kept are his applications and the offers he accepted (`Jobs`).

use serde::{Deserialize, Serialize};

use crate::{SimInstant, TeamId};

/// The manager's applications and the offers he accepted, in order.
#[derive(Clone, Debug, Default, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Jobs {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub applications: Vec<Act>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub accepted: Vec<Act>,
    /// The notices he has handed in, less any he took back.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notices: Vec<Notice>,
}

impl Jobs {
    pub fn is_empty(&self) -> bool {
        self.applications.is_empty() && self.accepted.is_empty() && self.notices.is_empty()
    }
}

/// An application or an acceptance: when, for which club, and the vacancy, named by the
/// sacking that opened it.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Act {
    pub at: SimInstant,
    pub club: TeamId,
    pub opened: SimInstant,
}

/// The manager's notice (board model 4): when he handed it in, and at which club. He goes
/// when its board next meets.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Notice {
    pub at: SimInstant,
    pub club: TeamId,
}

/// What the club made of the manager when it settled its shortlist.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Verdict {
    /// His reputation is outside the club's range, or (board model 4) it sacked him before.
    Ineligible,
    /// He was in work or already agreed elsewhere when it was settled.
    Unavailable,
    /// He didn't apply and the club didn't approach him.
    NotConsidered,
    /// A candidate ranked above him said yes.
    Missed,
    /// The club wanted to talk to him and his own said no.
    Refused,
    /// The club offered him the job.
    Offered,
}

/// The manager's starting reputation (spec 09 §5.17: a top-flight playing career, 30 on
/// its 0-100 scale).
pub const START: f64 = 30.0;
/// Club reputation until spec 05's exists: by the board's pre-season rank in its
/// division, the top club first (calibration parameters, not sourced).
const CLUB_RANGE: [(f64, f64); 2] = [(65.0, 35.0), (45.0, 20.0)];
/// Spec 09 §5.17's season update: `R* = L_c + 12·tanh(x/1.5)`, approached at 0.35 a season
/// upwards and 0.25 downwards, scaled by the share of 38 games served (at least 8).
const SEASON_SWING: f64 = 12.0;
const RATE_UP: f64 = 0.35;
const RATE_DOWN: f64 = 0.25;
const MIN_GAMES: u32 = 8;
/// The spread of a season's points per game about expectation across managers (`x`'s
/// scale) and of one game's points (`σ_game`).
const SEASON_SD: f64 = 0.45;
pub const GAME_SD: f64 = 1.2;
/// Out of work, reputation halves its way to 35% of its peak every 24 months.
const FLOOR_SHARE: f64 = 0.35;
const HALF_LIFE_MONTHS: f64 = 24.0;
/// Under board model 4 it fades for this long and no more: a manager without a club by then
/// is doing other work in the game (spec 09's fallback jobs), which keeps his name about.
/// `need_to_work` is full at the same time (§5.20).
pub const FADES_MONTHS: f64 = 12.0;
/// Spec 09 §5.18's belief: the record's mean is shrunk by `k = 30` games.
const BELIEF_GAMES: f64 = 30.0;
/// A believed quality of 0.25 points a game is worth one standard deviation of `F_perf`.
const PERF_SCALE: f64 = 4.0;

/// A club's reputation from its rank (1 = strongest) among `n` in `division`.
pub fn club(division: u8, rank: usize, n: usize) -> f64 {
    let (top, bottom) = CLUB_RANGE[usize::from(division.clamp(1, 2)) - 1];
    top - (top - bottom) * (rank.saturating_sub(1)) as f64 / (n.max(2) - 1) as f64
}

/// The same under board model 4, with the divisions below the second. A club that plays in
/// none of a world's leagues stands in the middle of the division below them.
pub fn rung(division: u8, place: Option<(usize, usize)>) -> f64 {
    const RUNGS: [(f64, f64); 4] = [CLUB_RANGE[0], CLUB_RANGE[1], (30.0, 12.0), (20.0, 8.0)];
    let (top, bottom) = RUNGS[usize::from(division.clamp(1, 4)) - 1];
    match place {
        Some((rank, n)) => top - (top - bottom) * rank.saturating_sub(1) as f64 / (n.max(2) - 1) as f64,
        None => 0.5 * (top + bottom),
    }
}

/// What a cup won is worth to its winner's name, in standard deviations of a league season
/// (spec 09 §5.17).
const CUP_WIN: f64 = 0.6;

/// The end-of-season move of reputation `r` at a club of reputation `club`, after
/// `games` with points per game `ppg` against an expected `expected`, and the `cups` he won.
pub fn season(r: f64, club: f64, games: u32, ppg: f64, expected: f64, cups: u32) -> f64 {
    if games < MIN_GAMES {
        return r;
    }
    let x = (ppg - expected) / SEASON_SD + CUP_WIN * f64::from(cups);
    let target = club + SEASON_SWING * libm::tanh(x / 1.5);
    let rate = if target > r { RATE_UP } else { RATE_DOWN };
    (r + rate * (f64::from(games) / 38.0).min(1.0) * (target - r)).clamp(0.0, 100.0)
}

/// Reputation `r` after `months` out of work, with `peak` the highest it has been.
pub fn idle(r: f64, peak: f64, months: f64) -> f64 {
    let floor = FLOOR_SHARE * peak;
    if r <= floor {
        return r;
    }
    floor + (r - floor) * libm::pow(0.5, months / HALF_LIFE_MONTHS)
}

/// The five parts of spec 09 §5.20's shortlist score that exist at M4, each in [0, 1].
#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Parts {
    /// Tactical fit: neutral for the manager until clubs read styles from matches.
    pub fit: f64,
    pub reputation: f64,
    pub performance: f64,
    pub experience: f64,
    pub availability: f64,
}

/// The weights of `Parts`, renormalised to one over the five.
const WEIGHTS: [f64; 5] = [0.28, 0.22, 0.18, 0.10, 0.08];

impl Parts {
    pub fn score(&self) -> f64 {
        let parts = [self.fit, self.reputation, self.performance, self.experience, self.availability];
        let total: f64 = WEIGHTS.iter().sum();
        parts.iter().zip(WEIGHTS).map(|(part, weight)| part * weight).sum::<f64>() / total
    }
}

/// `F_rep`: how near a candidate's reputation is to the club's target.
pub fn reputation_fit(r: f64, target: f64) -> f64 {
    (1.0 - (r - target).max(0.0) / 60.0 - (target - r).max(0.0) / 40.0).clamp(0.0, 1.0)
}

/// Whether a club with reputation target `target` considers a manager of reputation `r`.
pub fn eligible(r: f64, target: f64) -> bool {
    r >= target - 30.0 && r <= target + 20.0
}

/// `F_perf` from a record of `n` games with `sum` of `(points − expected)/σ_game`.
pub fn performance(sum: f64, n: usize) -> f64 {
    let belief = sum * GAME_SD / (n as f64 + BELIEF_GAMES);
    0.5 * (1.0 + libm::erf(PERF_SCALE * belief / std::f64::consts::SQRT_2))
}

/// `F_exp`: league games managed at the club's level, out of 150.
pub fn experience(games: usize) -> f64 {
    (games as f64 / 150.0).min(1.0)
}

/// The score an unsolicited application loses (spec 09 §5.23).
pub const UNSOLICITED: f64 = 0.03;
/// The committee's noise on every score (`SHORTLIST_NOISE`).
pub const NOISE: f64 = 0.07;
/// The other candidates on each shortlist until managers are people in the world.
pub const RIVALS: usize = 8;
/// The chance a rival approached says yes (spec 09's `P_acc` at a neutral `U`).
pub const RIVAL_ACCEPTS: f64 = 0.6;
/// The share of approaches to a rival in work that his club lets go ahead.
pub const RELEASED: f64 = 0.65;
/// The chance a rival with availability `availability` takes the job: one out of work
/// is free to, and one in work needs his club's leave first (calibrated so a sacked
/// manager finds work in spec 09's median 18 months).
pub fn rival_accepts(availability: f64) -> f64 {
    if availability >= 1.0 { RIVAL_ACCEPTS } else { RIVAL_ACCEPTS * RELEASED }
}
/// The chance a man approached says yes (spec 09 §5.20 `P_acc`), by what the job is worth
/// to him against what he has. The world has no managers' wages, budgets or decision
/// rights yet, so `u` holds only reputation, fit, the need to work and loyalty.
pub fn accepts(u: f64) -> f64 {
    1.0 / (1.0 + libm::exp(-1.6 * u))
}
/// A club approaches a manager who did not apply with `σ(8·(S − 0.55))`.
pub fn invited(score: f64) -> f64 {
    1.0 / (1.0 + libm::exp(-8.0 * (score - 0.55)))
}
/// When a manager in work who agrees at `at` to join another club leaves his own: the next
/// morning at six, so a match that day is still his.
pub fn leaves(at: SimInstant) -> SimInstant {
    const DAY: i64 = 86_400;
    const SIX: i64 = 6 * 3_600;
    SimInstant::from_seconds(((at.seconds() - SIX).div_euclid(DAY) + 1) * DAY + SIX)
}
/// The shortlist is settled and the offers made this long before the appointment; an
/// offer lasts until then.
pub const OFFER_DAYS: i64 = 7;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reputation_moves_towards_the_club_with_the_results() {
        // A season on expectation at a 50 club moves a 30 manager a third of the way.
        let r = season(30.0, 50.0, 38, 1.4, 1.4, 0);
        assert!((r - 37.0).abs() < 1e-9, "{r}");
        // Fewer than eight games leave it; a bad season at a big club still lifts a small name.
        assert_eq!(season(30.0, 50.0, 7, 0.5, 1.4, 0), 30.0);
        assert!(season(30.0, 60.0, 38, 0.9, 1.4, 0) > 30.0);
        // A cup is 0.6 of a season's spread: at his club's own level, `0.35·12·tanh(0.4)`.
        assert!((season(50.0, 50.0, 38, 1.4, 1.4, 1) - (50.0 + 0.35 * 12.0 * 0.4f64.tanh())).abs() < 1e-9);
        // Out of work it halves its way to 35% of the peak in two years.
        let idle = idle(40.0, 40.0, 24.0);
        assert!((idle - (14.0 + 13.0)).abs() < 1e-9, "{idle}");
    }

    #[test]
    fn he_leaves_at_the_next_six_in_the_morning() {
        for at in [0, 1, 21_599, 21_600, 21_601, 86_399, 86_400, -1, -64_800] {
            let leaves = leaves(SimInstant::from_seconds(at)).seconds();
            assert!((1..=86_400).contains(&(leaves - at)) && leaves.rem_euclid(86_400) == 21_600, "{at}: {leaves}");
        }
    }

    #[test]
    fn the_shortlist_score_weighs_the_five_parts() {
        let even = Parts { fit: 0.5, reputation: 0.5, performance: 0.5, experience: 0.5, availability: 0.5 };
        assert!((even.score() - 0.5).abs() < 1e-12);
        assert!(reputation_fit(30.0, 30.0) == 1.0 && reputation_fit(70.0, 10.0) == 0.0);
        assert!(eligible(30.0, 55.0) && !eligible(30.0, 61.0) && !eligible(30.0, 9.0));
        assert!((performance(0.0, 40) - 0.5).abs() < 1e-12);
        assert!(performance(20.0, 60) > 0.6);
        assert_eq!(club(1, 1, 20), 65.0);
        assert_eq!(club(2, 24, 24), 20.0);
    }
}
