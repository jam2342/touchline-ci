//! Spec 07 §5.23-§5.25: the board's objective, its confidence in the manager and the
//! weekly sacking hazard (M4). Board model 1 is display only; under model 2 (the sackings
//! rule) owners sack AI clubs' managers and appoint new ones, and under model 3 the
//! manager's too.
//!
//! The board reads public information: the staff's estimates stand in for public
//! ratings, and expected points come from `morale::expected_points` on those estimates.
//! There are no finances, fans, club identity or youth objectives yet, so the confidence
//! index has two of spec 07's seven components, results and objective, at their default
//! weights (0.38 and 0.20), and the cups (0.05) from model 5 on; the rest count as neutral.

use serde::{Deserialize, Serialize};

use crate::SimInstant;

/// The board model for new careers. 1: objectives, confidence and the sacking hazard,
/// display only. 2: owners sack AI clubs' managers, a caretaker takes the side for two to
/// five weeks, and a new manager brings his own philosophy. 3: the manager's own board
/// judges him the same way, and a sacked manager goes looking for work (`crate::jobs`).
/// 4: every manager is a person (`crate::managers`), and clubs choose among them.
pub const MODEL: u8 = 4;
/// Board model 5 is 4 with the cups and Europe in it (`Tie`). Only careers with the domestic
/// cups have it: without them there is nothing to add.
pub const CUPS_MODEL: u8 = 5;

/// The board "forgives" this share of the cost of absences (spec 07 §5.24 `κ`).
const FORGIVE: f64 = 0.6;
/// The weight of expected points from chances on the results it judges (`ψ`).
const XPOINTS: f64 = 0.25;
/// The weekly step towards the confidence the results imply (`λ`; half-life 3.4 weeks).
const STEP: f64 = 0.18;
/// Results, objective and cup weights (spec 07's defaults). The other four components
/// (finance, style, youth, fans) don't exist yet and count as neutral; renormalising the
/// first two to 1 made the board 1.7 times as volatile as the spec's.
const WEIGHTS: [f64; 3] = [0.38, 0.20, 0.05];
/// The board's contentment with a side on expectation (`c* = 59.9`), fitted so the mean
/// weekly confidence over a season is spec 07 §5.24's 58: confidence is concave in the
/// components, so their noise pulls the mean below the value at expectation.
const CONTENT: f64 = 0.2;
/// Added to the sacking threshold `τ_eff`, fitted to spec 07 §5.25's 6-10 Premier League
/// sackings a season while the severance and market terms are fixed priors.
const THRESHOLD_FIT: f64 = 8.0;
/// League games without a sacking at the start of a tenure (the honeymoon).
pub const HONEYMOON: u32 = 10;
/// A new manager's confidence (`c = 60`, average reputation).
pub const START: f64 = 60.0;
/// Spec 07 §5.25's hazard: `Λ = λ0·exp((τ − c)/s)`, capped.
const HAZARD_BASE: f64 = 0.05;
const HAZARD_SCALE: f64 = 6.0;
const HAZARD_CAP: f64 = 0.6;
/// Severance against revenue where managers have no contracts (staff model 3 gives them
/// some): half the spec's full term.
pub(crate) const SEVERANCE_TERM: f64 = 0.5;
/// The manager market's availability until spec 09: neutral.
const AVAILABILITY: f64 = 0.5;

/// The owner's traits the board model reads (spec 07 §4.4's simple M4 owner).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Owner {
    /// 0-1: how long he gives a manager.
    pub patience: f64,
    /// 0-1: how much he interferes.
    pub meddling: f64,
    /// 0-1: how high he sets the target.
    pub ambition: f64,
}

/// A league match as the board judges it.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Game {
    pub kickoff: SimInstant,
    /// Points earned (before any adjustment), and expected points from the chances.
    pub points: f64,
    pub xpoints: f64,
    /// Expected points with the club's usual side, and with the side it had available
    /// (the usual side less its injured and suspended players, against the opponent's).
    pub full: f64,
    pub available: f64,
}

impl Game {
    /// What the board expected of it: most of an absence's cost is forgiven.
    pub fn expected(&self) -> f64 {
        (1.0 - FORGIVE) * self.full + FORGIVE * self.available
    }

    /// The result it judges: mostly points, partly chances.
    fn achieved(&self) -> f64 {
        (1.0 - XPOINTS) * self.points + XPOINTS * self.xpoints
    }

    pub fn lost(&self) -> bool {
        self.points == 0.0
    }
}

/// The results component (spec 07 §5.24 `z_res`) after `games`, oldest first: the last 20
/// at most, the last 12 at full weight, standardised and squashed, and blended with the
/// prior 0 until 12 have been played.
pub fn results(games: &[Game]) -> f64 {
    let recent = &games[games.len().saturating_sub(20)..];
    let (mut gap, mut weights) = (0.0, 0.0);
    for (age, game) in recent.iter().rev().enumerate() {
        let w = if age < 12 { 1.0 } else { 0.5 };
        gap += w * (game.achieved() - game.expected());
        weights += w * w;
    }
    if weights == 0.0 {
        return 0.0;
    }
    let z = libm::tanh(gap / (1.25 * libm::sqrt(weights)) / 1.5);
    z * (recent.len() as f64 / 12.0).min(1.0)
}

/// The objective component (`z_obj`): projected points against the target's.
pub fn objective(projected: f64, target: f64) -> f64 {
    libm::tanh((projected - target) / 6.0)
}

/// A cup tie settled, or a night of a European league phase, as the board takes it (spec 07
/// §5.24's pulse): what came of it less what was expected of it. A board that expects what
/// is likely is as often let down as pleased, so over many ties these come to nothing and
/// the mean confidence the sackings are fitted to stays where it is.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Tie {
    /// The kick-off that settled it.
    pub at: SimInstant,
    pub event: crate::EventId,
    pub opponent: crate::TeamId,
    /// The chance of going through, or the points expected of the night.
    pub expected: f64,
    /// 1 for going through and 0 for going out, or the night's points.
    pub came: f64,
    pub kind: TieKind,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum TieKind {
    /// A match of a league phase.
    Night,
    Round,
    Final,
}

/// Spec 07's sizes: a favourite's shock exit costs about 0.4 and an outsider's run brings as
/// much a round; a final is worth 0.6. A night moves less than a round: three points where
/// one and a half were expected bring 0.15.
const ROUND: f64 = 0.4;
const FINAL: f64 = 0.6;
const NIGHT: f64 = 0.1;
/// How long a pulse takes to halve.
const FADES_DAYS: f64 = 21.0;

impl Tie {
    pub fn pulse(&self) -> f64 {
        let size = match self.kind {
            TieKind::Night => NIGHT,
            TieKind::Round => ROUND,
            TieKind::Final => FINAL,
        };
        size * (self.came - self.expected)
    }

    /// Whether it won the club a trophy.
    pub fn trophy(&self) -> bool {
        self.kind == TieKind::Final && self.came == 1.0
    }
}

/// The cup component (`z_cup`) at `at`: every tie since the manager came, each fading.
pub fn cups(ties: &[Tie], since: SimInstant, at: SimInstant) -> f64 {
    let sum = ties.iter().filter(|tie| since <= tie.at && tie.at < at).fold(0.0, |sum, tie| {
        let days = (at.seconds() - tie.at.seconds()) as f64 / 86_400.0;
        sum + tie.pulse() * libm::exp2(-days / FADES_DAYS)
    });
    f64::clamp(sum, -1.0, 1.0)
}

/// The chance of going through a tie, from the same strengths and goal scale as
/// `morale::expected_points` (0.95 a goal, `tanh(0.7·difference)`). Over 90 minutes the
/// chance of a win and half that of a draw is a half and a sixth of the gap between the two
/// sides' expected points, however many matches are drawn, and a tie level after 90 minutes
/// goes either way. Two legs double the gap and the noise grows by √2.
pub fn chance_through(quality: f64, opponent: f64, ground: Ground) -> f64 {
    let gap = (quality - opponent) / 0.95;
    let edge = match ground {
        Ground::Home => gap + 0.20,
        Ground::Away => gap - 0.20,
        Ground::Neutral => gap,
        Ground::Both => std::f64::consts::SQRT_2 * gap,
    };
    0.5 + 2.5 / 6.0 * libm::tanh(0.7 * edge)
}

/// Where a tie is played.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Ground {
    Home,
    Away,
    Neutral,
    Both,
}

/// The points a finishing position takes, from spec 07's Premier League prior table
/// (1st 86, 4th 70, 8th 55, 12th 47, 17th 38, 20th 28), interpolated, with the position
/// placed on a 20-club scale and the points on the league's number of games.
pub fn target_points(position: u8, clubs: usize, games: usize) -> f64 {
    const TABLE: [(f64, f64); 6] = [(1.0, 86.0), (4.0, 70.0), (8.0, 55.0), (12.0, 47.0), (17.0, 38.0), (20.0, 28.0)];
    let scaled = if clubs > 1 {
        1.0 + (f64::from(position) - 1.0) * 19.0 / (clubs as f64 - 1.0)
    } else {
        1.0
    };
    let points = TABLE
        .windows(2)
        .find(|pair| scaled <= pair[1].0)
        .map_or(TABLE[5].1, |pair| {
            let (a, b) = (pair[0], pair[1]);
            a.1 + (b.1 - a.1) * (scaled - a.0) / (b.0 - a.0)
        });
    points * games as f64 / 38.0
}

/// The points the board wants from the season. Spec 07 §5.24 reads `P_target` from a
/// table of realised points by position, but realised points carry luck: the strongest
/// side expects about 74 points and the champion takes about 86. So the target is the
/// club's own expected points at full strength (its ranking), moved by the table's points
/// between its ranking and the target position (the owner's push).
pub fn season_target(expected: f64, rank: usize, target: u8, clubs: usize, games: usize) -> f64 {
    let rank = u8::try_from(rank).unwrap_or(u8::MAX);
    expected + target_points(target, clubs, games) - target_points(rank, clubs, games)
}

/// The target finishing position (spec 07 §5.23): the board's ranking of the club's
/// strength (1 = strongest), less an ambitious owner's push. Wage bills join the ranking
/// with spec 06's contracts.
pub fn target_position(rank: usize, owner: Owner, clubs: usize) -> u8 {
    let push = 2.0 * (owner.ambition - 0.5);
    (rank as f64 - push).round().clamp(1.0, clubs as f64) as u8
}

/// The confidence the components imply (`c*`).
pub fn implied(results: f64, objective: f64, cups: f64) -> f64 {
    50.0 + 50.0 * libm::tanh(2.0 * (WEIGHTS[0] * results + WEIGHTS[1] * objective + WEIGHTS[2] * cups) + CONTENT)
}

/// One weekly update of the board's confidence.
pub fn step(confidence: f64, implied: f64) -> f64 {
    confidence + STEP * (implied - confidence)
}

/// The board's mood (spec 07 §5.24's bands), from best to worst.
#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Band {
    Delighted,
    Satisfied,
    Concerned,
    UnderPressure,
    Crisis,
}

const DELIGHTED: f64 = 75.0;

impl Band {
    pub fn of(confidence: f64) -> Self {
        match confidence {
            c if c >= DELIGHTED => Self::Delighted,
            c if c >= 55.0 => Self::Satisfied,
            c if c >= 40.0 => Self::Concerned,
            c if c >= 25.0 => Self::UnderPressure,
            _ => Self::Crisis,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Delighted => "delighted",
            Self::Satisfied => "satisfied",
            Self::Concerned => "concerned",
            Self::UnderPressure => "under pressure",
            Self::Crisis => "crisis",
        }
    }
}

/// The confidence below which the owner starts to think about a change (spec 07 §5.25
/// `τ_eff`). `dear` is what the sacking costs, from 0 to 1 (`packages::Package::dearness`);
/// the manager market is neutral.
pub fn threshold(owner: Owner, dear: f64) -> f64 {
    THRESHOLD_FIT + 30.0 - 12.0 * (2.0 * (owner.patience - 0.5)) - 10.0 * dear
        + 8.0 * (2.0 * (AVAILABILITY - 0.5))
        + 8.0 * owner.meddling
}

/// The chance of a sacking at a weekly review (spec 07 §5.25), outside the honeymoon.
pub fn sack_chance(confidence: f64, owner: Owner, dear: f64) -> f64 {
    let hazard = (HAZARD_BASE * libm::exp((threshold(owner, dear) - confidence) / HAZARD_SCALE)).min(HAZARD_CAP);
    1.0 - libm::exp(-hazard)
}

/// One week's review in a replay.
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Week {
    pub at: SimInstant,
    pub confidence: f64,
    pub results: f64,
    pub objective: f64,
    /// The cup component (board model 5).
    #[serde(skip_serializing_if = "is_zero")]
    pub cups: f64,
    pub projected: f64,
    /// The chance the owner would sack him this week (0 in the honeymoon, under a
    /// caretaker or without a league match since the last review).
    pub sack: f64,
    /// The owner sacked him at this review (board model 2).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub sacked: bool,
}

pub(crate) fn is_zero(x: &f64) -> bool {
    *x == 0.0
}

/// One of the club's league fixtures in a season, in calendar order: its full-strength
/// expectation, and the game once played.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fixture {
    pub kickoff: SimInstant,
    pub full: f64,
    pub game: Option<Game>,
}

/// Points at `at` plus the full-strength expectation of every match not yet played by
/// then. A match played later counts at its expectation, not its fielded XI, so a later
/// team sheet never changes an earlier review. Summed in calendar order, so a review's
/// value never depends on how many matches had been played when it was replayed.
pub fn projection(fixtures: &[Fixture], at: SimInstant) -> f64 {
    fixtures.iter().fold(0.0, |total, fixture| {
        total + match fixture.game.filter(|game| game.kickoff < at) {
            Some(game) => game.points,
            None => fixture.full,
        }
    })
}

/// The season's expected points at full strength, in calendar order.
pub fn expected(fixtures: &[Fixture]) -> f64 {
    fixtures.iter().fold(0.0, |total, fixture| total + fixture.full)
}

/// The manager in charge as the board sees him, carried from review to review and across
/// seasons (spec 07 §5.24-§5.25).
#[derive(Clone, Debug, PartialEq)]
pub struct Tenure {
    pub confidence: f64,
    /// League games in charge, for the honeymoon.
    pub games: u32,
    /// When he took charge: the results the board judges him on start here.
    pub since: SimInstant,
    /// While a caretaker has the side, the appointment of the next manager.
    pub caretaker_until: Option<SimInstant>,
    /// His league defeats in a row, and whether the run rule has fired for this run.
    pub streak: usize,
    pub run_rule: bool,
    /// His last 20 league games before this season: the results window runs on across
    /// seasons.
    pub recent: Vec<Game>,
}

impl Tenure {
    /// The manager the career starts with.
    pub fn first() -> Self {
        Self::appointed(SimInstant::from_seconds(i64::MIN / 2))
    }

    /// A new manager appointed at `at` (spec 07 §5.24: `c = 60` at average reputation; a
    /// fresh honeymoon and his own results).
    pub fn appointed(at: SimInstant) -> Self {
        Self {
            confidence: START, games: 0, since: at, caretaker_until: None, streak: 0, run_rule: false,
            recent: Vec::new(),
        }
    }

    /// A new manager of `reputation` (board model 4): a known name starts with a little more
    /// of the board's trust (spec 07 §5.24: `c = 60 + 5·(rep − 50)/50`).
    pub fn of_name(at: SimInstant, reputation: f64) -> Self {
        Self { confidence: START + 5.0 * (reputation - 50.0) / 50.0, ..Self::appointed(at) }
    }
}

/// The board's weekly reviews over a season, from `confidence` at its start. `games` are
/// the club's league matches played, oldest first, and `remaining` the expected points
/// of those still to play at full strength, by kick-off. `tenure` is the number of league
/// games the manager had before the season. Reviews fall on `mondays`. Nobody is sacked
/// (board model 1).
pub fn season(
    owner: Owner,
    target: f64,
    confidence: f64,
    tenure: u32,
    games: &[Game],
    remaining: &[(SimInstant, f64)],
    mondays: &[SimInstant],
) -> Vec<Week> {
    let mut fixtures: Vec<Fixture> = games.iter()
        .map(|game| Fixture { kickoff: game.kickoff, full: game.full, game: Some(*game) })
        .chain(remaining.iter().map(|&(kickoff, full)| Fixture { kickoff, full, game: None }))
        .collect();
    fixtures.sort_by_key(|fixture| fixture.kickoff);
    let mut tenure = Tenure { confidence, games: tenure, ..Tenure::first() };
    reviews(|_| owner, target, &mut tenure, &fixtures, mondays, |_| 0.0, |_, _, _| None)
}

/// The season's reviews, carrying `tenure` through it and on to the next. At a review
/// with a sacking chance, `sack(monday, chance, manager)` decides: `Some(appointment)`
/// sacks him, and a caretaker has the side until the new manager arrives then (board
/// model 2). The caretaker is never sacked, and the new manager is judged on his own
/// results from his appointment, with his own honeymoon and run. `owner` is who has the
/// club at each review, and `said` what the manager told the press the week before is worth.
pub fn reviews(
    owner: impl Fn(SimInstant) -> Owner,
    target: f64,
    tenure: &mut Tenure,
    fixtures: &[Fixture],
    mondays: &[SimInstant],
    said: impl Fn(SimInstant) -> f64,
    mut sack: impl FnMut(SimInstant, f64, &Tenure) -> Option<SimInstant>,
) -> Vec<Week> {
    let games: Vec<Game> = fixtures.iter().filter_map(|fixture| fixture.game).collect();
    let mut reviewed = 0;
    let weeks = mondays.iter()
        .map(|&monday| {
            let projected = projection(fixtures, monday);
            review(owner(monday), target, tenure, &games, &[], &mut reviewed, projected, monday, said(monday), SEVERANCE_TERM, &mut sack)
        })
        .collect();
    carry(tenure, &games, reviewed);
    weeks
}

/// The review on `monday`. `games` are the club's judged matches this season, oldest first,
/// `reviewed` how many of them the reviews before this one have seen, and `ties` its cup ties
/// and European nights (none before board model 5). `said` is what the manager's answers to the
/// press that week are worth (`crate::press`), and `dear` how much a sacking would cost
/// (`threshold`).
#[allow(clippy::too_many_arguments)]
pub fn review(
    owner: Owner,
    target: f64,
    tenure: &mut Tenure,
    games: &[Game],
    ties: &[Tie],
    reviewed: &mut usize,
    projected: f64,
    monday: SimInstant,
    said: f64,
    dear: f64,
    mut sack: impl FnMut(SimInstant, f64, &Tenure) -> Option<SimInstant>,
) -> Week {
    let played = games.partition_point(|game| game.kickoff < monday);
    // Six straight league defeats put him in crisis once a run, whenever in the week the
    // sixth comes.
    let mut crisis = false;
    let mut manager_played = false;
    for game in &games[*reviewed..played] {
        if let Some(appointed) = tenure.caretaker_until.filter(|&at| at <= game.kickoff) {
            *tenure = Tenure::appointed(appointed);
        }
        // A caretaker's games, and those before the manager arrived (the human manager's
        // club's results before the career began), are not his.
        if tenure.caretaker_until.is_some() || game.kickoff < tenure.since {
            continue;
        }
        tenure.games += 1;
        manager_played = true;
        if game.lost() {
            tenure.streak += 1;
            if tenure.streak >= 6 && !tenure.run_rule {
                crisis = true;
                tenure.run_rule = true;
            }
        } else {
            (tenure.streak, tenure.run_rule) = (0, false);
        }
    }
    if let Some(appointed) = tenure.caretaker_until.filter(|&at| at <= monday) {
        *tenure = Tenure::appointed(appointed);
    }
    let first = games[..played].partition_point(|game| game.kickoff < tenure.since);
    let window: Vec<Game> = tenure.recent.iter().chain(&games[first..played]).copied().collect();
    let (results, objective) = (results(&window), objective(projected, target));
    let cups = cups(ties, tenure.since, monday);
    let mut confidence = step(tenure.confidence, implied(results, objective, cups));
    if said != 0.0 {
        confidence = (confidence + said).clamp(0.0, 100.0);
    }
    if crisis {
        confidence = confidence.min(24.0);
    }
    // A trophy delights the board as six defeats put it in crisis: at its first review after.
    let week = monday.seconds() - 7 * 86_400;
    if ties.iter().any(|tie| tie.trophy() && tie.at.seconds() >= week && tie.at < monday && tie.at >= tenure.since) {
        confidence = confidence.max(DELIGHTED);
    }
    tenure.confidence = confidence;
    *reviewed = played;
    let judged = manager_played && tenure.caretaker_until.is_none() && tenure.games > HONEYMOON;
    let chance = if judged { sack_chance(confidence, owner, dear) } else { 0.0 };
    let mut sacked = false;
    if chance > 0.0
        && let Some(appointment) = sack(monday, chance, &*tenure)
    {
        sacked = true;
        tenure.caretaker_until = Some(appointment);
        (tenure.streak, tenure.run_rule) = (0, false);
    }
    Week { at: monday, confidence, results, objective, cups, projected, sack: chance, sacked }
}

/// After a season's last review: the games he played in it join his window for the next.
pub fn carry(tenure: &mut Tenure, games: &[Game], reviewed: usize) {
    if tenure.caretaker_until.is_some() {
        return;
    }
    // Only the reviewed games: a club can play after its last review and before the
    // manager's first match (League One's midweek round before the Fresh date).
    let first = games[..reviewed].partition_point(|game| game.kickoff < tenure.since);
    let mut recent = std::mem::take(&mut tenure.recent);
    recent.extend(games[first..reviewed].iter().copied());
    let keep = recent.len().saturating_sub(20);
    tenure.recent = recent.split_off(keep);
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWNER: Owner = Owner { patience: 0.5, meddling: 0.2, ambition: 0.5 };

    fn games(points: impl Fn(usize) -> f64, n: usize) -> Vec<Game> {
        (0..n)
            .map(|k| Game {
                kickoff: SimInstant::from_seconds((7 * k as i64 + 3) * 86_400),
                points: points(k),
                xpoints: points(k),
                full: 1.4,
                available: 1.4,
            })
            .collect()
    }

    fn mondays(n: usize) -> Vec<SimInstant> {
        (1..=n).map(|k| SimInstant::from_seconds(7 * k as i64 * 86_400)).collect()
    }

    #[test]
    fn a_manager_arriving_after_an_unreviewed_game_carries_nothing() {
        // Five games, reviews after four, and the manager appointed after the fifth (a
        // League One club's midweek round between its last review and the Fresh date).
        let fixtures: Vec<Fixture> = games(|_| 1.0, 5).into_iter()
            .map(|game| Fixture { kickoff: game.kickoff, full: game.full, game: Some(game) })
            .collect();
        let mut tenure = Tenure::appointed(SimInstant::from_seconds(35 * 86_400));
        let weeks = reviews(|_| OWNER, 1.4 * 46.0, &mut tenure, &fixtures, &mondays(4), |_| 0.0, |_, _, _| None);
        assert_eq!(weeks.len(), 4);
        assert!(tenure.recent.is_empty());
        assert_eq!(tenure.games, 0);
    }

    #[test]
    fn a_side_on_expectation_keeps_the_board_settled() {
        let on_target = games(|_| 1.4, 38);
        assert!(results(&on_target).abs() < 1e-12);
        let target = 1.4 * 38.0;
        let weeks = season(OWNER, target, START, 0, &on_target, &[], &mondays(38));
        let end = weeks.last().unwrap();
        assert!((end.confidence - 59.9).abs() < 1.0, "{end:?}");
        assert!(end.objective.abs() < 1e-9);
    }

    #[test]
    fn results_move_confidence_and_a_losing_run_brings_risk() {
        let target = 1.4 * 20.0;
        let good = season(OWNER, target, START, 0, &games(|_| 2.5, 20), &[], &mondays(20));
        let bad = season(OWNER, target, START, 0, &games(|_| 0.0, 20), &[], &mondays(20));
        assert_eq!(Band::of(good.last().unwrap().confidence), Band::Delighted);
        assert_eq!(Band::of(bad.last().unwrap().confidence), Band::Crisis);
        // No risk in the honeymoon, then a real one.
        assert!(bad[..10].iter().all(|week| week.sack == 0.0));
        assert!(bad.last().unwrap().sack > 0.2, "{:?}", bad.last());
        assert!(good.iter().all(|week| week.sack < 0.01));
        // Absences are mostly forgiven.
        let short = |available: f64| Game { available, ..games(|_| 1.0, 1)[0] };
        assert!(results(&[short(1.0); 12]) > results(&[short(1.4); 12]));
    }

    #[test]
    fn a_run_ending_midweek_counts_and_later_sheets_leave_earlier_reviews_alone() {
        // Five defeats, a sixth on Wednesday, a win on Sunday: the Monday review still
        // sees the run.
        let mut played = games(|_| 0.0, 7);
        for (k, game) in played.iter_mut().enumerate() {
            game.kickoff = SimInstant::from_seconds(if k < 5 { 7 * k as i64 + 3 } else { 7 * 4 + 3 + 2 * (k as i64 - 4) } * 86_400);
        }
        played[6].points = 3.0;
        let weeks = season(OWNER, 30.0, 80.0, 20, &played, &[], &mondays(6));
        assert!(weeks.iter().any(|week| week.confidence <= 24.0), "{weeks:?}");
        // A match played after a review counts there at its full-strength expectation,
        // whatever XI later took the field.
        let before = |available: f64| {
            let mut later = games(|_| 1.0, 10);
            later[9].available = available;
            season(OWNER, 14.0, START, 0, &later, &[], &mondays(5))
        };
        assert_eq!(before(0.2), before(1.4));
    }

    fn tie(day: i64, expected: f64, came: f64, kind: TieKind) -> Tie {
        let at = SimInstant::from_seconds(day * 86_400);
        Tie { at, event: crate::EventId(day as u64), opponent: crate::TeamId(1), expected, came, kind }
    }

    /// The chance of going through is a half and a sixth of the gap in expected points: with
    /// `w + d + l = 1` and points `3w + d` against `3l + d`, that is `w + d/2`.
    #[test]
    fn a_chance_is_the_wins_and_half_the_draws() {
        use crate::morale::expected_points;
        for k in -30..=30 {
            let (a, b) = (0.1 * f64::from(k), 0.3);
            let home = chance_through(a, b, Ground::Home);
            let gap = expected_points(a, b, true) - expected_points(b, a, false);
            assert!((home - (0.5 + gap / 6.0)).abs() < 1e-12);
            // One of the two goes through, wherever they play.
            assert!((home + chance_through(b, a, Ground::Away) - 1.0).abs() < 1e-12);
            for ground in [Ground::Neutral, Ground::Both] {
                assert!((chance_through(a, b, ground) + chance_through(b, a, ground) - 1.0).abs() < 1e-12);
            }
            // The better side would rather play twice than once on neutral ground.
            let (once, twice) = (chance_through(a, b, Ground::Neutral), chance_through(a, b, Ground::Both));
            assert!((twice - once) * (a - b) >= -1e-15);
        }
    }

    #[test]
    fn a_cup_brings_as_much_as_it_costs() {
        for kind in [TieKind::Night, TieKind::Round, TieKind::Final] {
            for p in [0.1, 0.5, 0.9] {
                let mean = p * tie(0, p, 1.0, kind).pulse() + (1.0 - p) * tie(0, p, 0.0, kind).pulse();
                assert!(mean.abs() < 1e-15);
            }
        }
        // Spec 07: about 0.4 off for a favourite's shock exit; 0.3 for winning an even final.
        assert!((tie(0, 0.9, 0.0, TieKind::Round).pulse() + 0.36).abs() < 1e-12);
        assert!((tie(0, 0.5, 1.0, TieKind::Final).pulse() - 0.3).abs() < 1e-12);
        assert!((tie(0, 1.5, 3.0, TieKind::Night).pulse() - 0.15).abs() < 1e-12);
        // Half of it is left after three weeks, a quarter after six, and only his own count.
        let (day, one) = (|d: i64| SimInstant::from_seconds(d * 86_400), [tie(10, 0.5, 1.0, TieKind::Round)]);
        assert!((cups(&one, day(0), day(31)) - 0.1).abs() < 1e-12 && (cups(&one, day(0), day(52)) - 0.05).abs() < 1e-12);
        assert_eq!((cups(&one, day(11), day(31)), cups(&one, day(0), day(10))), (0.0, 0.0));
        // `50·tanh(2·0.05·z)` has a slope of 5 at the most, so the cups never move what the
        // board thinks by more than 5 points either way.
        for (r, o) in [(0.0, 0.0), (0.5, -0.5), (-1.0, -1.0)] {
            let moved = implied(r, o, 1.0) - implied(r, o, -1.0);
            assert!(moved > 0.0 && moved <= 10.0);
        }
    }

    #[test]
    fn a_trophy_delights_the_board_once() {
        let fixtures: Vec<Game> = games(|_| 1.4, 20);
        let run = |ties: &[Tie]| -> Vec<Week> {
            let (mut tenure, mut reviewed) = (Tenure::first(), 0);
            mondays(20).into_iter()
                .map(|monday| review(OWNER, 28.0, &mut tenure, &fixtures, ties, &mut reviewed, 28.0, monday, 0.0, SEVERANCE_TERM, |_, _, _| None))
                .collect()
        };
        let (plain, won, lost) = (run(&[]), run(&[tie(75, 0.5, 1.0, TieKind::Final)]), run(&[tie(75, 0.5, 0.0, TieKind::Final)]));
        // Day 75 is in the week of the eleventh review.
        assert_eq!((&plain[..10], &plain[..10]), (&won[..10], &lost[..10]));
        assert_eq!(won[10].confidence, 75.0);
        assert!(won[11].confidence < 75.0 && won[11].confidence > plain[11].confidence);
        // Half the lift is gone in the 3.4 weeks a board's mood takes, but for what the pulse adds.
        assert!((won[19].confidence - plain[19].confidence) < 0.35 * (75.0 - plain[10].confidence));
        assert!(lost[10].confidence < plain[10].confidence && lost[10].confidence > plain[10].confidence - 1.0);
    }

    #[test]
    fn targets_follow_the_table_and_the_owner() {
        assert_eq!(target_points(1, 20, 38), 86.0);
        assert_eq!(target_points(20, 20, 38), 28.0);
        assert!((target_points(10, 20, 38) - 51.0).abs() < 1e-9);
        assert!((target_points(18, 18, 34) - 28.0 * 34.0 / 38.0).abs() < 1e-9);
        let keen = Owner { ambition: 1.0, ..OWNER };
        assert_eq!(target_position(5, OWNER, 20), 5);
        assert_eq!(target_position(5, keen, 20), 4);
        assert_eq!(target_position(1, keen, 20), 1);
        // A patient owner waits longer.
        let patient = Owner { patience: 0.9, ..OWNER };
        assert!(sack_chance(30.0, patient, SEVERANCE_TERM) < sack_chance(30.0, OWNER, SEVERANCE_TERM));
        // The target is his expectation, raised by the owner's push.
        assert_eq!(season_target(60.0, 5, 5, 20, 38), 60.0);
        assert!(season_target(60.0, 5, 4, 20, 38) > 60.0);
    }
}
