//! Paired tactical experiments, calibration runs and the `V` fit (spec 02 §5 harness,
//! spec 01 §5.18 Phase B, PLAN §13).
//!
//! A paired experiment plays, for every seed, the baseline and the intervention at
//! each venue: four matches that share their random keys (common random numbers), so
//! the difference isolates the instruction. Effects are reported per relevant
//! possession, not as raw counts, with a 95% interval over seeds.

use rayon::prelude::*;
use serde::Serialize;

use super::{
    MatchInput, MatchOutput, Plan, PlayerInput, Skills, TeamInput, ValueTable, tactics::Role,
    engine::{self, EventKind, Outcome},
    simulate,
};
use crate::{PersonId, TeamId};

/// One measured quantity for the subject side of a match.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Metric {
    GoalsFor,
    GoalsAgainst,
    XgFor,
    XgAgainst,
    RelevantPossessions,
    OverlapRuns,
    OverlapOpportunities,
    OutsideReceptions,
    LeftBackFinalThird,
    ChannelEntriesAgainst,
    CounterShotsAgainst,
    LongThrows,
    CleanFirstContacts,
    ShortReceiverFree,
    LongThrowXg,
    LongThrowGoals,
    RelevantTurnovers,
    ExposedXgAgainst,
    LongThrowXgPerThrow,
    LongThrowSetups,
    CounterXgAgainst,
    FinalThirdEntries,
    ProgressivePasses,
    OwnHalfLosses,
    Crosses,
    LongBallsCompleted,
    BackToGoalReceptions,
    HighLosses,
    HighLossXgAgainst,
    ShotsFor,
    ShotsAgainst,
    XgPerShot,
    OutsideShots,
    Possessions,
    BoxEntries,
    XgPerCross,
    EnergyLeft,
    CrossesAgainst,
    BoxEntriesAgainst,
    CounterXgFor,
    FoulsCommitted,
    Bookings,
    OffsidesWon,
    SetPieceXgAgainst,
    TakeOnsAgainst,
    HighRegains,
    HighRegainXg,
    Switches,
    MarksLost,
    ThroughBallsAgainst,
    FinalThirdEntriesAgainst,
    ThroughXgAgainst,
}

/// Number of metrics in a measurement.
pub const NM: usize = 52;

impl Metric {
    pub fn label(self) -> &'static str {
        match self {
            Self::GoalsFor => "goals for",
            Self::GoalsAgainst => "goals against",
            Self::XgFor => "xG for",
            Self::XgAgainst => "xG against",
            Self::RelevantPossessions => "relevant possessions",
            Self::OverlapRuns => "overlap runs",
            Self::OverlapOpportunities => "overlap opportunities",
            Self::OutsideReceptions => "outside receptions",
            Self::LeftBackFinalThird => "LB receptions, final third",
            Self::ChannelEntriesAgainst => "entries into exposed left channel",
            Self::CounterShotsAgainst => "counter shots against",
            Self::LongThrows => "long throws",
            Self::CleanFirstContacts => "clean first contacts",
            Self::ShortReceiverFree => "short receiver free",
            Self::LongThrowXg => "xG from long throws",
            Self::LongThrowGoals => "goals from long throws",
            Self::RelevantTurnovers => "turnovers in relevant possessions",
            Self::ExposedXgAgainst => "xG against via exposed channel",
            Self::LongThrowXgPerThrow => "xG per long-throw set-up",
            Self::LongThrowSetups => "long-throw set-ups",
            Self::CounterXgAgainst => "xG against on the counter",
            Self::FinalThirdEntries => "final-third entries",
            Self::ProgressivePasses => "progressive passes, own half",
            Self::OwnHalfLosses => "possessions lost in own half",
            Self::Crosses => "crosses",
            Self::LongBallsCompleted => "long balls completed",
            Self::BackToGoalReceptions => "receptions back to goal",
            Self::HighLosses => "open-play losses, their half",
            Self::HighLossXgAgainst => "xG against within 15 s of one",
            Self::ShotsFor => "shots for",
            Self::ShotsAgainst => "shots against",
            Self::XgPerShot => "xG per shot",
            Self::OutsideShots => "open-play shots, outside the box",
            Self::Possessions => "possessions",
            Self::BoxEntries => "box entries",
            Self::XgPerCross => "xG per cross (same move)",
            Self::EnergyLeft => "energy at full time (XI mean)",
            Self::CrossesAgainst => "crosses against",
            Self::BoxEntriesAgainst => "box entries against",
            Self::CounterXgFor => "xG for on the counter",
            Self::FoulsCommitted => "fouls committed",
            Self::Bookings => "yellow and red cards",
            Self::OffsidesWon => "their offsides",
            Self::SetPieceXgAgainst => "set-piece xG against",
            Self::TakeOnsAgainst => "their take-ons won",
            Self::HighRegains => "open-play regains, their half",
            Self::HighRegainXg => "xG for within 15 s of one",
            Self::Switches => "switches of play completed",
            Self::MarksLost => "marks lost (runner freed)",
            Self::ThroughBallsAgainst => "their balls to a runner completed",
            Self::FinalThirdEntriesAgainst => "their final-third entries",
            Self::ThroughXgAgainst => "xG against after a ball in behind",
        }
    }

    /// What the paired effect is divided by: the exposure metrics are per turnover
    /// from a relevant possession (spec 01 T-OVERLAP: "entries ... increase on
    /// turnover"), the instruction's own counts per relevant possession, and match
    /// totals per match.
    pub fn unit(self) -> Unit {
        match self {
            Self::ChannelEntriesAgainst | Self::CounterShotsAgainst => Unit::Turnover,
            Self::LongThrowXgPerThrow => Unit::Throw,
            Self::HighLossXgAgainst => Unit::Loss,
            Self::XgPerShot => Unit::Shot,
            Self::XgPerCross => Unit::Cross,
            Self::ThroughXgAgainst => Unit::Through,
            Self::GoalsFor
            | Self::GoalsAgainst
            | Self::XgFor
            | Self::XgAgainst
            | Self::LongThrows
            | Self::LongThrowXg
            | Self::LongThrowGoals
            | Self::CleanFirstContacts
            | Self::ShortReceiverFree
            | Self::RelevantPossessions
            | Self::RelevantTurnovers
            | Self::ExposedXgAgainst
            | Self::LongThrowSetups
            | Self::CounterXgAgainst
            | Self::FinalThirdEntries
            | Self::ProgressivePasses
            | Self::OwnHalfLosses
            | Self::Crosses
            | Self::LongBallsCompleted
            | Self::BackToGoalReceptions
            | Self::HighLosses
            | Self::ShotsFor
            | Self::ShotsAgainst
            | Self::OutsideShots
            | Self::Possessions
            | Self::BoxEntries
            | Self::EnergyLeft
            | Self::CrossesAgainst
            | Self::BoxEntriesAgainst
            | Self::CounterXgFor
            | Self::FoulsCommitted
            | Self::Bookings
            | Self::OffsidesWon
            | Self::SetPieceXgAgainst
            | Self::TakeOnsAgainst
            | Self::HighRegains
            | Self::HighRegainXg
            | Self::Switches
            | Self::MarksLost
            | Self::ThroughBallsAgainst
            | Self::FinalThirdEntriesAgainst => Unit::Match,
            _ => Unit::Possession,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
pub enum Unit {
    Possession,
    Turnover,
    Throw,
    /// Per open-play loss in the opponent's half.
    Loss,
    Shot,
    Cross,
    /// Per completed ball to a runner in behind against us.
    Through,
    Match,
}

impl Unit {
    pub fn label(self) -> &'static str {
        match self {
            Self::Possession => "/poss",
            Self::Turnover => "/turnover",
            Self::Throw => "/throw",
            Self::Loss => "/loss",
            Self::Shot => "/shot",
            Self::Cross => "/cross",
            Self::Through => "/ball",
            Self::Match => "/match",
        }
    }
}

pub const OVERLAP_METRICS: &[Metric] = &[
    Metric::OverlapRuns,
    Metric::OverlapOpportunities,
    Metric::OutsideReceptions,
    Metric::LeftBackFinalThird,
    Metric::RelevantTurnovers,
    Metric::ChannelEntriesAgainst,
    Metric::CounterShotsAgainst,
    Metric::ExposedXgAgainst,
    Metric::XgFor,
    Metric::XgAgainst,
    Metric::GoalsFor,
    Metric::GoalsAgainst,
];

/// What a role or duty gives and costs (spec 03 §5.2): chances both ways and on the
/// counter, how the ball travels (entries, progressive passes, crosses, long balls,
/// lay-offs) and where it is lost.
pub const ROLE_METRICS: &[Metric] = &[
    Metric::XgFor,
    Metric::XgAgainst,
    Metric::GoalsFor,
    Metric::GoalsAgainst,
    Metric::CounterXgAgainst,
    Metric::HighLosses,
    Metric::HighLossXgAgainst,
    Metric::FinalThirdEntries,
    Metric::ProgressivePasses,
    Metric::OwnHalfLosses,
    Metric::Crosses,
    Metric::LongBallsCompleted,
    Metric::BackToGoalReceptions,
    Metric::OverlapRuns,
];

/// Team instructions T2-T6 (spec 03 §5.3): what each buys and what it costs.
pub const INSTRUCTION_METRICS: &[Metric] = &[
    Metric::XgFor,
    Metric::XgAgainst,
    Metric::GoalsFor,
    Metric::GoalsAgainst,
    Metric::ShotsFor,
    Metric::ShotsAgainst,
    Metric::XgPerShot,
    Metric::OutsideShots,
    Metric::Possessions,
    Metric::BoxEntries,
    Metric::FinalThirdEntries,
    Metric::Crosses,
    Metric::XgPerCross,
    Metric::OwnHalfLosses,
    Metric::HighLosses,
    Metric::HighLossXgAgainst,
    Metric::CounterXgAgainst,
    Metric::CounterXgFor,
    Metric::CrossesAgainst,
    Metric::BoxEntriesAgainst,
    Metric::FoulsCommitted,
    Metric::Bookings,
    Metric::OffsidesWon,
    Metric::SetPieceXgAgainst,
    Metric::TakeOnsAgainst,
    Metric::HighRegains,
    Metric::HighRegainXg,
    Metric::Switches,
    Metric::MarksLost,
    Metric::ThroughBallsAgainst,
    Metric::ThroughXgAgainst,
    Metric::FinalThirdEntriesAgainst,
    Metric::EnergyLeft,
];

pub const LONG_THROW_METRICS: &[Metric] = &[
    Metric::LongThrows,
    Metric::CleanFirstContacts,
    Metric::ShortReceiverFree,
    Metric::LongThrowXg,
    Metric::LongThrowGoals,
    Metric::LongThrowXgPerThrow,
    Metric::XgFor,
    Metric::GoalsFor,
];

/// Counts for side `me` in one match.
pub fn measure(out: &MatchOutput, me: usize) -> [f64; NM] {
    let mut m = [0.0_f64; NM];
    let opp = 1 - me;
    m[Metric::GoalsFor as usize] = f64::from(out.score[me]);
    m[Metric::GoalsAgainst as usize] = f64::from(out.score[opp]);
    m[Metric::XgFor as usize] = out.stats[me].xg;
    m[Metric::XgAgainst as usize] = out.stats[opp].xg;
    m[Metric::ShotsFor as usize] = f64::from(out.stats[me].shots);
    m[Metric::ShotsAgainst as usize] = f64::from(out.stats[opp].shots);
    m[Metric::XgPerShot as usize] = out.stats[me].xg;
    m[Metric::Possessions as usize] = f64::from(out.stats[me].possessions);
    m[Metric::BoxEntries as usize] = f64::from(out.stats[me].box_entries);
    m[Metric::CrossesAgainst as usize] = f64::from(out.stats[opp].crosses);
    m[Metric::BoxEntriesAgainst as usize] = f64::from(out.stats[opp].box_entries);
    m[Metric::FoulsCommitted as usize] = f64::from(out.stats[me].fouls);
    m[Metric::Bookings as usize] = f64::from(out.stats[me].yellows + out.stats[me].reds);
    m[Metric::OffsidesWon as usize] = f64::from(out.stats[opp].offsides);
    m[Metric::EnergyLeft as usize] =
        out.energy[me * 11..me * 11 + 11].iter().map(|&e| f64::from(e)).sum::<f64>() / 11.0;
    let mut cross_chains = std::collections::BTreeSet::new();
    let lb = (me * 11 + 1) as u8;
    let mut relevant = std::collections::BTreeSet::new();
    let mut entries = std::collections::BTreeSet::new();
    let mut long_chains = std::collections::BTreeSet::new();
    // Each opposing chain and our chain just before it, to count what follows a loss.
    let mut last_mine: Option<u32> = None;
    let mut follows: std::collections::BTreeMap<u32, u32> = std::collections::BTreeMap::new();
    let mut counter_shots: std::collections::BTreeMap<u32, f64> =
        std::collections::BTreeMap::new();
    let mut exposed_chains = std::collections::BTreeSet::new();
    // Opposing chains that start from an open-play loss of ours in their half, with their
    // start: the counter a committed side is exposed to (spec 01 §5.10 rest defence).
    let mut high_chains: std::collections::BTreeMap<u32, f32> =
        std::collections::BTreeMap::new();
    // Where our last action was, in our frame: a chain lost in our own half.
    let mut last_band = 0;
    // The same for their chains: our open-play regains in their half, with their time.
    let mut last_theirs: Option<u32> = None;
    let mut their_band = 0;
    let mut regain_chains: std::collections::BTreeMap<u32, f32> =
        std::collections::BTreeMap::new();
    // Their chains with a completed ball to a runner in behind (T20's bill).
    let mut through_chains = std::collections::BTreeSet::new();
    let complete = |e: &engine::Event| e.outcome == Outcome::Complete;
    for e in &out.events {
        let mine = usize::from(e.team) == me;
        let on_ball = matches!(
            e.kind,
            EventKind::Pass | EventKind::Carry | EventKind::Dribble | EventKind::Cross
                | EventKind::Shot | EventKind::Clearance
        );
        // Events of the side without the ball (a press, a lost mark, a foul or a card) and
        // bookkeeping say nothing about who has it: only the rest mark a change of hands.
        let off_ball = matches!(
            e.kind,
            EventKind::MarkLost
                | EventKind::Press
                | EventKind::Run
                | EventKind::Foul
                | EventKind::Yellow
                | EventKind::Red
                | EventKind::HalfTime
                | EventKind::FullTime
                | EventKind::Sub
                | EventKind::Instruction
                | EventKind::Posture
        );
        let restart = matches!(
            e.kind,
            EventKind::ThrowIn
                | EventKind::GoalKick
                | EventKind::Corner
                | EventKind::FreeKick
                | EventKind::KickOff
                | EventKind::Penalty
        );
        if !off_ball && mine {
            last_mine = Some(e.chain);
            if on_ball {
                last_band = e.from.band();
            }
            // Our chain that directly follows one of theirs: a regain, high if they had the
            // ball in their own half.
            if let Some(prev) = last_theirs.take() {
                if e.chain != prev && their_band <= 2 && !restart {
                    m[Metric::HighRegains as usize] += 1.0;
                    regain_chains.insert(e.chain, e.t);
                }
            }
        } else if !off_ball {
            last_theirs = Some(e.chain);
            if on_ball {
                their_band = e.from.band();
            }
            if let Some(prev) = last_mine.take() {
                // The opposing chain that directly follows one of ours.
                follows.insert(e.chain, prev);
                if last_band <= 2 {
                    m[Metric::OwnHalfLosses as usize] += 1.0;
                }
                if e.chain != prev && last_band >= 3 && !restart {
                    m[Metric::HighLosses as usize] += 1.0;
                    high_chains.insert(e.chain, e.t);
                }
            }
        }
        // A switch of play: a completed pass from one flank lane to the other side of the
        // middle, beyond our first band.
        if mine
            && e.kind == EventKind::Pass
            && complete(e)
            && e.from.band() >= 2
            && (e.from.lane() <= 1 && e.to.lane() >= 3 || e.from.lane() >= 3 && e.to.lane() <= 1)
        {
            m[Metric::Switches as usize] += 1.0;
        }
        if mine && on_ball && complete(e) && e.kind != EventKind::Shot {
            let (from, to) = (e.from.band(), e.to.band());
            if from <= 3 && to >= 4 {
                m[Metric::FinalThirdEntries as usize] += 1.0;
            }
            if e.kind == EventKind::Pass && from <= 2 && to > from {
                m[Metric::ProgressivePasses as usize] += 1.0;
            }
            if e.kind == EventKind::Pass && to >= from + 2 {
                m[Metric::LongBallsCompleted as usize] += 1.0;
            }
            if e.kind == EventKind::Pass && e.flags & engine::F_BACK_TO_GOAL != 0 {
                m[Metric::BackToGoalReceptions as usize] += 1.0;
            }
        }
        if mine && e.kind == EventKind::Cross {
            m[Metric::Crosses as usize] += 1.0;
            cross_chains.insert(e.chain);
        }
        if mine && e.kind == EventKind::Shot {
            if e.flags & engine::F_TRANSITION != 0 {
                m[Metric::CounterXgFor as usize] += f64::from(e.xg);
            }
            if cross_chains.contains(&e.chain) {
                m[Metric::XgPerCross as usize] += f64::from(e.xg);
            }
            // In our frame: outside the penalty area (16.5 m deep, 40.3 m wide).
            let (x, y) = if me == 0 { e.at } else { (105.0 - e.at.0, 68.0 - e.at.1) };
            let set = engine::F_SET_PIECE | engine::F_PENALTY;
            if e.flags & set == 0 && (x < 88.5 || (y - 34.0).abs() > 20.16) {
                m[Metric::OutsideShots as usize] += 1.0;
            }
        }
        if !mine && e.kind == EventKind::Shot && e.flags & engine::F_SET_PIECE != 0 {
            m[Metric::SetPieceXgAgainst as usize] += f64::from(e.xg);
        }
        if !mine && e.kind == EventKind::Dribble && e.outcome == Outcome::Won {
            m[Metric::TakeOnsAgainst as usize] += 1.0;
        }
        // T17: a marker of ours who lost his man on a hand-off or a change of assignment.
        if mine && e.kind == EventKind::MarkLost {
            m[Metric::MarksLost as usize] += 1.0;
        }
        if !mine
            && e.kind == EventKind::Pass
            && complete(e)
            && e.flags & engine::F_THROUGH != 0
            && e.flags & engine::F_OVERLAP == 0
        {
            m[Metric::ThroughBallsAgainst as usize] += 1.0;
            through_chains.insert(e.chain);
        }
        if !mine && e.kind == EventKind::Shot && through_chains.contains(&e.chain) {
            m[Metric::ThroughXgAgainst as usize] += f64::from(e.xg);
        }
        if !mine && on_ball && complete(e) && e.kind != EventKind::Shot {
            if e.from.band() <= 3 && e.to.band() >= 4 {
                m[Metric::FinalThirdEntriesAgainst as usize] += 1.0;
            }
        }
        if !mine && e.kind == EventKind::Shot && e.flags & engine::F_TRANSITION != 0 {
            m[Metric::CounterXgAgainst as usize] += f64::from(e.xg);
        }
        if !mine
            && e.kind == EventKind::Shot
            && high_chains.get(&e.chain).is_some_and(|&t0| e.t - t0 <= 15.0)
        {
            m[Metric::HighLossXgAgainst as usize] += f64::from(e.xg);
        }
        if mine
            && e.kind == EventKind::Shot
            && regain_chains.get(&e.chain).is_some_and(|&t0| e.t - t0 <= 15.0)
        {
            m[Metric::HighRegainXg as usize] += f64::from(e.xg);
        }
        if mine {
            if e.to.band() >= 3 && e.to.lane() <= 1 {
                relevant.insert(e.chain);
            }
            if e.kind == EventKind::Run && e.flags & engine::F_RUN_OVERLAP != 0 {
                m[Metric::OverlapRuns as usize] += 1.0;
            }
            if e.flags & engine::F_OVERLAP_LIVE != 0 {
                m[Metric::OverlapOpportunities as usize] += 1.0;
            }
            if e.kind == EventKind::Pass && e.outcome == Outcome::Complete {
                if e.flags & engine::F_OVERLAP != 0 {
                    m[Metric::OutsideReceptions as usize] += 1.0;
                }
                if e.target == Some(lb) && e.to.band() >= 4 {
                    m[Metric::LeftBackFinalThird as usize] += 1.0;
                }
            }
            if e.kind == EventKind::ThrowIn && e.flags & engine::F_LONG_THROW != 0 {
                if e.flags & engine::F_SHORT_RELEASE == 0 {
                    m[Metric::LongThrows as usize] += 1.0;
                }
                if e.flags & engine::F_FREE_SHORT != 0 {
                    m[Metric::ShortReceiverFree as usize] += 1.0;
                }
                m[Metric::LongThrowSetups as usize] += 1.0;
                long_chains.insert(e.chain);
            }
            if e.kind == EventKind::Contact
                && e.flags & engine::F_LONG_THROW != 0
                && e.flags & engine::F_CLEAN_CONTACT != 0
            {
                m[Metric::CleanFirstContacts as usize] += 1.0;
            }
            if e.kind == EventKind::Shot && long_chains.contains(&e.chain) {
                m[Metric::LongThrowXg as usize] += f64::from(e.xg);
                m[Metric::LongThrowXgPerThrow as usize] += f64::from(e.xg);
                if e.outcome == Outcome::Goal {
                    m[Metric::LongThrowGoals as usize] += 1.0;
                }
            }
        } else if e.flags & engine::F_TRANSITION != 0 || exposed_chains.contains(&e.chain) {
            if e.kind == EventKind::Shot && exposed_chains.contains(&e.chain) {
                m[Metric::ExposedXgAgainst as usize] += f64::from(e.xg);
            }
            if e.to.band() >= 3 && e.to.lane() >= 3 && e.flags & engine::F_EXPOSED != 0 {
                exposed_chains.insert(e.chain);
            }
            // The opponent's frame: our left defensive channel is their band >= 3,
            // lane >= 3 (bands 0-2 and lanes 0-1 in ours).
            if e.to.band() >= 3 && e.to.lane() >= 3 && e.flags & engine::F_EXPOSED != 0 {
                entries.insert(e.chain);
            }
            if e.kind == EventKind::Shot && e.flags & engine::F_TRANSITION != 0 {
                *counter_shots.entry(e.chain).or_default() += 1.0;
            }
        }
    }
    // Only losses from relevant possessions count: that is where the overlap leaves
    // the channel open.
    let after = |chain: &u32| follows.get(chain).is_some_and(|p| relevant.contains(p));
    m[Metric::RelevantPossessions as usize] = relevant.len() as f64;
    m[Metric::RelevantTurnovers as usize] = follows.values().filter(|p| relevant.contains(p))
        .count() as f64;
    m[Metric::ChannelEntriesAgainst as usize] = entries.iter().filter(|c| after(c)).count() as f64;
    m[Metric::CounterShotsAgainst as usize] =
        counter_shots.iter().filter(|(c, _)| after(c)).map(|(_, n)| n).sum();
    m
}

#[derive(Clone, Debug, Serialize)]
pub struct Effect {
    pub metric: Metric,
    pub base: f64,
    pub test: f64,
    /// Paired difference per relevant possession (or per match for match totals).
    pub diff: f64,
    pub low: f64,
    pub high: f64,
    pub unit: Unit,
}

#[derive(Clone, Debug, Serialize)]
pub struct PairedReport {
    pub seeds: u32,
    pub matches: u32,
    pub relevant_base: f64,
    pub relevant_test: f64,
    pub effects: Vec<Effect>,
}

pub struct Arm {
    pub subject: Plan,
    pub opponent: Plan,
}

/// Run a paired experiment: `seeds` × {base, test} × {home, away}.
pub fn paired(
    subject: &TeamInput,
    opponent: &TeamInput,
    base: Arm,
    test: Arm,
    seeds: u32,
    seed: u64,
    values: &ValueTable,
    metrics: &[Metric],
) -> PairedReport {
    paired_squads([subject, subject], opponent, base, test, seeds, seed, values, metrics)
}

/// As [`paired`], with a different subject squad in each arm (an expert thrower vs a
/// weak one, say).
#[allow(clippy::too_many_arguments)]
pub fn paired_squads(
    subjects: [&TeamInput; 2],
    opponent: &TeamInput,
    base: Arm,
    test: Arm,
    seeds: u32,
    seed: u64,
    values: &ValueTable,
    metrics: &[Metric],
) -> PairedReport {
    let per_seed: Vec<[[f64; NM]; 2]> = (0..seeds)
        .into_par_iter()
        .map(|s| {
            let mut sums = [[0.0; NM]; 2];
            for venue in 0..2 {
                for (arm, plans) in [&base, &test].into_iter().enumerate() {
                    let mut me = subjects[arm].clone();
                    me.plan = plans.subject;
                    let mut them = opponent.clone();
                    them.plan = plans.opponent;
                    let teams = if venue == 0 { [me, them] } else { [them, me] };
                    let input = MatchInput {
                        fixture: u64::from(s) * 2 + venue as u64 + 1,
                        seed,
                        teams,
                        record_positions: false,
                        record_options: false,
                        commands: Vec::new(),
                        adapt: [true; 2],
                        division: 1,
                        real: 0.0,
                        knockout: None,
                    };
                    let out = simulate(&input, values);
                    let m = measure(&out, venue);
                    for k in 0..NM {
                        sums[arm][k] += m[k];
                    }
                }
            }
            sums
        })
        .collect();
    let rel = Metric::RelevantPossessions as usize;
    let mean = |v: &[f64]| v.iter().sum::<f64>() / v.len() as f64;
    let mut effects = Vec::new();
    for &metric in metrics {
        let k = metric as usize;
        let unit = metric.unit();
        let denom = match unit {
            Unit::Possession => Some(rel),
            Unit::Turnover => Some(Metric::RelevantTurnovers as usize),
            Unit::Throw => Some(Metric::LongThrowSetups as usize),
            Unit::Loss => Some(Metric::HighLosses as usize),
            Unit::Shot => Some(Metric::ShotsFor as usize),
            Unit::Cross => Some(Metric::Crosses as usize),
            Unit::Through => Some(Metric::ThroughBallsAgainst as usize),
            Unit::Match => None,
        };
        let rate = |s: &[[f64; NM]; 2], arm: usize| match denom {
            Some(n) => s[arm][k] / s[arm][n].max(1.0),
            None => s[arm][k] / 2.0,
        };
        let diffs: Vec<f64> = per_seed.iter().map(|s| rate(s, 1) - rate(s, 0)).collect();
        let d = mean(&diffs);
        let var = diffs.iter().map(|x| (x - d).powi(2)).sum::<f64>()
            / (diffs.len().max(2) - 1) as f64;
        let se = libm::sqrt(var / diffs.len() as f64);
        let pooled = |arm: usize| {
            let total: f64 = per_seed.iter().map(|s| s[arm][k]).sum();
            match denom {
                Some(n) => total / per_seed.iter().map(|s| s[arm][n]).sum::<f64>().max(1.0),
                None => total / (2.0 * per_seed.len() as f64),
            }
        };
        effects.push(Effect {
            metric,
            base: pooled(0),
            test: pooled(1),
            diff: d,
            low: d - 1.96 * se,
            high: d + 1.96 * se,
            unit,
        });
    }
    let relevant = |arm: usize| {
        per_seed.iter().map(|s| s[arm][rel]).sum::<f64>() / (2.0 * per_seed.len() as f64)
    };
    PairedReport {
        seeds,
        matches: seeds * 4,
        relevant_base: relevant(0),
        relevant_test: relevant(1),
        effects,
    }
}

/// League-level aggregates over many matches, for spec 02's gates.
#[derive(Clone, Debug, Default, Serialize)]
pub struct Aggregate {
    pub matches: u32,
    pub goals: f64,
    pub home_goals: f64,
    pub shots: f64,
    pub on_target: f64,
    pub xg: f64,
    pub passes: f64,
    pub completed: f64,
    pub corners: f64,
    pub fouls: f64,
    pub yellows: f64,
    pub reds: f64,
    pub offsides: f64,
    pub throw_ins: f64,
    pub penalties: f64,
    pub set_piece_goals: f64,
    pub non_penalty_goals: f64,
    pub home_wins: f64,
    pub draws: f64,
    pub nil_nil: f64,
    pub ball_in_play_min: f64,
    pub possession_sq: f64,
    pub crosses: f64,
    pub box_entries: f64,
    pub possessions: f64,
    /// Shots by the shooter's slot: defenders, midfielders, forwards (inside forwards,
    /// wingers and strikers).
    pub shots_by_unit: [f64; 3],
    /// Summed over team-matches: the share of the team's shots its busiest shooter took.
    pub top_shooter: f64,
    pub team_matches: f64,
    pub shots_outside_box: f64,
    pub headers: f64,
    /// Goals from 75:00 on the match clock, second-half added time included.
    pub late_goals: f64,
    pub added_min: f64,
    pub goals_sq: f64,
    /// Matches by goals scored by the home side and the away side, 0-4+.
    pub one_side_scoreless: f64,
}

impl Aggregate {
    pub fn add(&mut self, out: &MatchOutput) {
        let s = &out.stats;
        self.matches += 1;
        let goals = f64::from(out.score[0]) + f64::from(out.score[1]);
        self.goals += goals;
        self.goals_sq += goals * goals;
        self.one_side_scoreless += f64::from(u8::from(out.score[0] == 0) + u8::from(out.score[1] == 0));
        self.home_goals += f64::from(out.score[0]);
        for t in s {
            self.shots += f64::from(t.shots);
            self.on_target += f64::from(t.on_target);
            self.xg += t.xg;
            self.passes += f64::from(t.passes);
            self.completed += f64::from(t.completed);
            self.corners += f64::from(t.corners);
            self.fouls += f64::from(t.fouls);
            self.yellows += f64::from(t.yellows);
            self.reds += f64::from(t.reds);
            self.offsides += f64::from(t.offsides);
            self.throw_ins += f64::from(t.throw_ins);
            self.penalties += f64::from(t.penalties);
            self.set_piece_goals += f64::from(t.set_piece_goals);
            self.crosses += f64::from(t.crosses);
            self.box_entries += f64::from(t.box_entries);
            self.possessions += f64::from(t.possessions);
        }
        let pens: u32 = out
            .events
            .iter()
            .filter(|e| e.kind == EventKind::Goal && e.flags & engine::F_PENALTY != 0)
            .count() as u32;
        self.non_penalty_goals += goals - f64::from(pens);
        match out.score[0].cmp(&out.score[1]) {
            std::cmp::Ordering::Greater => self.home_wins += 1.0,
            std::cmp::Ordering::Equal => {
                self.draws += 1.0;
                if goals == 0.0 {
                    self.nil_nil += 1.0;
                }
            }
            std::cmp::Ordering::Less => {}
        }
        self.ball_in_play_min += out.ball_in_play_s / 60.0;
        self.added_min += f64::from(out.added_min[0]) + f64::from(out.added_min[1]);
        self.late_goals += out
            .events
            .iter()
            .filter(|e| e.kind == EventKind::Goal && out.clock(e.t) >= 75.0 * 60.0)
            .count() as f64;
        let total = s[0].possession_s + s[1].possession_s;
        let share = if total > 0.0 { s[0].possession_s / total } else { 0.5 };
        self.possession_sq += (share - 0.5).powi(2);
    }

    /// Who took the shots (the slot that shot; a substitute takes his slot's role).
    pub fn add_shooters(&mut self, input: &MatchInput, out: &MatchOutput) {
        let mut by_slot = [[0_u32; 11]; 2];
        for e in out.events.iter().filter(|e| e.kind == EventKind::Shot) {
            let side = usize::from(e.team.min(1));
            let slot = usize::from(e.actor) % 11;
            by_slot[side][slot] += 1;
            let x = if side == 0 { e.at.0 } else { 105.0 - e.at.0 };
            if x < 88.5 || (e.at.1 - 34.0).abs() > 20.16 {
                self.shots_outside_box += 1.0;
            }
            if e.flags & engine::F_HEADER != 0 {
                self.headers += 1.0;
            }
            let role = input.teams[side].plan.formation.slots()[slot].role;
            let unit = match role {
                Role::Keeper | Role::FullBack | Role::CentreBack => 0,
                Role::Holder | Role::Midfielder | Role::Creator => 1,
                Role::InsideForward | Role::Winger | Role::Striker => 2,
            };
            self.shots_by_unit[unit] += 1.0;
        }
        for slots in by_slot {
            let total: u32 = slots.iter().sum();
            if total > 0 {
                let top = *slots.iter().max().expect("eleven slots");
                self.top_shooter += f64::from(top) / f64::from(total);
                self.team_matches += 1.0;
            }
        }
    }

    pub fn rows(&self) -> Vec<(&'static str, f64, &'static str)> {
        let n = f64::from(self.matches.max(1));
        let all_shots = self.shots_by_unit.iter().sum::<f64>().max(1.0);
        let unit = |k: usize| self.shots_by_unit[k] / all_shots;
        vec![
            ("goals per match", self.goals / n, "2.84 (pooled 24/25-25/26)"),
            ("home goal edge", (2.0 * self.home_goals - self.goals) / n, "0.20"),
            ("home win share", self.home_wins / n, "0.417"),
            ("draw share", self.draws / n, "0.260"),
            ("0-0 share", self.nil_nil / n, "0.057"),
            ("shots per match", self.shots / n, "25-27"),
            ("xG per shot", self.xg / self.shots.max(1.0), "0.10-0.11"),
            ("on target share", self.on_target / self.shots.max(1.0), "~0.33"),
            ("passes per match", self.passes / n, "~873 (2025/26)"),
            ("pass completion", self.completed / self.passes.max(1.0), "0.84-0.86"),
            ("corners per match", self.corners / n, "~10"),
            ("fouls per match", self.fouls / n, "21-22"),
            ("yellows per match", self.yellows / n, "4.0"),
            ("reds per match", self.reds / n, "0.10"),
            ("offsides per match", self.offsides / n, "~3.5"),
            ("throw-ins per match", self.throw_ins / n, "~40"),
            ("penalties per match", self.penalties / n, "0.25-0.30"),
            (
                "set-piece share, non-pen goals",
                self.set_piece_goals / self.non_penalty_goals.max(1.0),
                "0.22-0.28",
            ),
            ("crosses per match", self.crosses / n, "~35"),
            ("possessions per team", self.possessions / (2.0 * n), "~100-110"),
            ("ball in play (min)", self.ball_in_play_min / n, "55-60"),
            ("possession SD (pp)", 100.0 * libm::sqrt(self.possession_sq / n), "~10"),
            ("shots from outside the box", self.shots_outside_box / self.shots.max(1.0), "~0.38"),
            ("headed shots", self.headers / self.shots.max(1.0), "~0.15"),
            // By slot role, wingers and inside forwards with the forwards (FPL-style
            // position lists count wide forwards as midfielders and read higher).
            ("shots by defenders", unit(0), "~0.13-0.17 (by role)"),
            ("shots by midfielders", unit(1), "~0.22-0.25 (by role)"),
            ("shots by forwards", unit(2), "~0.60 (ST, IF, W)"),
            (
                "busiest shooter's share",
                self.top_shooter / self.team_matches.max(1.0),
                "~0.33",
            ),
            (
                "goals after 75:00",
                self.late_goals / self.goals.max(1.0),
                "0.20-0.25 (with added time)",
            ),
            (
                "goals variance / mean",
                (self.goals_sq / n - (self.goals / n).powi(2)) / (self.goals / n).max(1e-9),
                "0.89-0.90 (PL 24/25, 25/26)",
            ),
            ("team-matches without a goal", self.one_side_scoreless / (2.0 * n), "~0.27"),
            ("added time (min)", self.added_min / n, "9-11 (fewer here: no subs)"),
        ]
    }
}

/// Play `matches` fixtures between the given teams (cycled pairings) in parallel.
pub fn run_many(
    teams: &[TeamInput],
    matches: u32,
    seed: u64,
    values: &ValueTable,
) -> (Aggregate, Vec<(u32, f32)>) {
    let n = teams.len();
    let outs: Vec<(Aggregate, Vec<(u32, f32)>)> = (0..matches)
        .into_par_iter()
        .map(|m| {
            let home = m as usize % n;
            let away = (home + 1 + (m as usize / n) % (n - 1)) % n;
            let input = MatchInput {
                fixture: u64::from(m) + 1,
                seed,
                teams: [teams[home].clone(), teams[away].clone()],
                record_positions: false,
                record_options: false,
                commands: Vec::new(),
                adapt: [true; 2],
                division: 1,
                real: 0.0,
                knockout: None,
            };
            let out = simulate(&input, values);
            let mut agg = Aggregate::default();
            agg.add(&out);
            agg.add_shooters(&input, &out);
            (agg, out.returns)
        })
        .collect();
    let mut total = Aggregate::default();
    let mut returns = Vec::new();
    for (agg, r) in outs {
        merge(&mut total, &agg);
        returns.extend(r);
    }
    (total, returns)
}

fn merge(a: &mut Aggregate, b: &Aggregate) {
    a.matches += b.matches;
    a.goals += b.goals;
    a.home_goals += b.home_goals;
    a.shots += b.shots;
    a.on_target += b.on_target;
    a.xg += b.xg;
    a.passes += b.passes;
    a.completed += b.completed;
    a.corners += b.corners;
    a.fouls += b.fouls;
    a.yellows += b.yellows;
    a.reds += b.reds;
    a.offsides += b.offsides;
    a.throw_ins += b.throw_ins;
    a.penalties += b.penalties;
    a.set_piece_goals += b.set_piece_goals;
    a.non_penalty_goals += b.non_penalty_goals;
    a.home_wins += b.home_wins;
    a.draws += b.draws;
    a.nil_nil += b.nil_nil;
    a.ball_in_play_min += b.ball_in_play_min;
    a.possession_sq += b.possession_sq;
    a.crosses += b.crosses;
    a.box_entries += b.box_entries;
    a.possessions += b.possessions;
    for k in 0..3 {
        a.shots_by_unit[k] += b.shots_by_unit[k];
    }
    a.top_shooter += b.top_shooter;
    a.shots_outside_box += b.shots_outside_box;
    a.headers += b.headers;
    a.late_goals += b.late_goals;
    a.goals_sq += b.goals_sq;
    a.one_side_scoreless += b.one_side_scoreless;
    a.added_min += b.added_min;
    a.team_matches += b.team_matches;
}

/// What one side's set pieces of a kind produced in a match, and what came back the other
/// way (the set-piece experiments, spec 03 §5.5). Shots count to a set piece when they
/// are flagged as set-piece play within 15 s of it, second balls included; the counter
/// is every opponent shot within 30 s.
#[derive(Clone, Copy, Debug, Default, Serialize)]
pub struct SetPieceTally {
    pub matches: f64,
    pub taken: f64,
    pub shots: f64,
    pub xg: f64,
    pub goals: f64,
    /// Deliveries the opposing keeper claimed.
    pub claims: f64,
    /// First contacts won by the side and by the defenders.
    pub won: f64,
    pub lost: f64,
    /// Attacking fouls that end the routine before the defence wins the ball.
    pub fouls: f64,
    pub counter_shots: f64,
    pub counter_xg: f64,
    pub counter_goals: f64,
    pub goals_for: f64,
    pub goals_against: f64,
    pub xg_for: f64,
    pub xg_against: f64,
}

impl SetPieceTally {
    pub fn add(&mut self, other: &Self) {
        self.matches += other.matches;
        self.taken += other.taken;
        self.shots += other.shots;
        self.xg += other.xg;
        self.goals += other.goals;
        self.claims += other.claims;
        self.won += other.won;
        self.lost += other.lost;
        self.fouls += other.fouls;
        self.counter_shots += other.counter_shots;
        self.counter_xg += other.counter_xg;
        self.counter_goals += other.counter_goals;
        self.goals_for += other.goals_for;
        self.goals_against += other.goals_against;
        self.xg_for += other.xg_for;
        self.xg_against += other.xg_against;
    }

    /// Count side `me`'s set pieces that `start` picks out.
    pub fn of(out: &MatchOutput, me: usize, start: impl Fn(&engine::Event) -> bool) -> Self {
        let opp = 1 - me;
        let mut t = Self {
            matches: 1.0,
            goals_for: f64::from(out.score[me]),
            goals_against: f64::from(out.score[opp]),
            xg_for: out.stats[me].xg,
            xg_against: out.stats[opp].xg,
            ..Self::default()
        };
        let mut last: Option<f32> = None;
        for e in &out.events {
            let mine = usize::from(e.team) == me;
            if mine && start(e) {
                t.taken += 1.0;
                last = Some(e.t);
                continue;
            }
            if matches!(e.kind, EventKind::Corner | EventKind::FreeKick | EventKind::ThrowIn
                | EventKind::GoalKick | EventKind::Penalty | EventKind::KickOff
                | EventKind::HalfTime | EventKind::FullTime)
            {
                last = None;
            }
            let Some(t0) = last else { continue };
            let since = e.t - t0;
            if mine && e.kind == EventKind::Shot && since <= 15.0
                && e.flags & engine::F_SET_PIECE != 0
            {
                t.shots += 1.0;
                t.xg += f64::from(e.xg);
                t.goals += f64::from(u8::from(e.outcome == Outcome::Goal));
            }
            if mine && e.kind == EventKind::Foul && e.flags & engine::F_SET_PIECE != 0 {
                t.fouls += 1.0;
            }
            if e.kind == EventKind::Contact && since <= 5.0
                && e.flags & engine::F_SET_PIECE != 0
            {
                if mine {
                    t.won += 1.0;
                } else if e.actor % 11 == 0 {
                    t.claims += 1.0;
                } else {
                    t.lost += 1.0;
                }
            }
            if !mine && e.kind == EventKind::Shot && since <= 30.0 {
                t.counter_shots += 1.0;
                t.counter_xg += f64::from(e.xg);
                t.counter_goals += f64::from(u8::from(e.outcome == Outcome::Goal));
            }
        }
        t
    }
}

/// Which set pieces an experiment counts.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SetPieceKind {
    Corner,
    /// Free kicks in the attacking third and central: in or near shooting range.
    FreeKickRange,
    /// Free kicks in the attacking third out wide.
    FreeKickWide,
    LongThrow,
}

impl SetPieceKind {
    pub fn starts(self, e: &engine::Event) -> bool {
        match self {
            Self::Corner => e.kind == EventKind::Corner,
            Self::FreeKickRange | Self::FreeKickWide => {
                let own = super::geom::Pt::new(f64::from(e.at.0), f64::from(e.at.1))
                    .frame(usize::from(e.team));
                e.kind == EventKind::FreeKick && own.x >= 66.0
                    && engine::set_play::free_kick_in_range(own) == (self == Self::FreeKickRange)
            }
            Self::LongThrow => e.kind == EventKind::ThrowIn && e.flags & engine::F_LONG_THROW != 0,
        }
    }
}

/// A set-piece experiment: every arm (subject plan, opponent plan) plays the same
/// `seeds` pairings of `teams` at both venues, sharing random keys across arms, so arms
/// compare seed by seed. Returns each arm's tallies per seed.
pub fn set_piece_arms(
    teams: &[TeamInput],
    arms: &[(Plan, Plan)],
    kind: SetPieceKind,
    seeds: u32,
    seed: u64,
    values: &ValueTable,
) -> Vec<Vec<SetPieceTally>> {
    let n = teams.len();
    let per_seed: Vec<Vec<SetPieceTally>> = (0..seeds)
        .into_par_iter()
        .map(|s| {
            let a = s as usize % n;
            let b = (a + 1 + (s as usize / n) % (n - 1)) % n;
            arms.iter()
                .map(|&(mine, theirs)| {
                    let mut total = SetPieceTally::default();
                    for venue in 0..2 {
                        let mut me = teams[a].clone();
                        me.plan = Plan { formation: me.plan.formation, ..mine };
                        let mut them = teams[b].clone();
                        them.plan = Plan { formation: them.plan.formation, ..theirs };
                        let pair = if venue == 0 { [me, them] } else { [them, me] };
                        let input = MatchInput {
                            fixture: u64::from(s) * 2 + venue as u64 + 1,
                            seed,
                            teams: pair,
                            record_positions: false,
                            record_options: false,
                            commands: Vec::new(),
                            adapt: [true; 2],
                            division: 1,
                            real: 0.0,
                            knockout: None,
                        };
                        let out = simulate(&input, values);
                        total.add(&SetPieceTally::of(&out, venue, |e| kind.starts(e)));
                    }
                    total
                })
                .collect()
        })
        .collect();
    (0..arms.len()).map(|k| per_seed.iter().map(|arm| arm[k]).collect()).collect()
}

/// Equal-strength reference sides (every skill z = 0) for the neutral rollouts that fit
/// `V` (spec 01 §5.18: no hidden-skill leakage, tactic-neutral).
pub fn reference_teams() -> Vec<TeamInput> {
    let formations = [super::Formation::F433, super::Formation::F4231, super::Formation::F442];
    formations
        .iter()
        .enumerate()
        .map(|(n, &formation)| {
            let players = (0..11)
                .map(|k| PlayerInput {
                    id: PersonId(900_000 + n as u64 * 100 + k),
                    name: format!("Ref {k}"),
                    skills: Skills::reference(k == 0),
                    left_footed: k == 1,
                    energy: 1.0,
                    familiarity: Default::default(),
                })
                .collect();
            TeamInput {
                team: TeamId(900 + n as u64),
                code: format!("RF{n}"),
                plan: Plan { formation, ..Plan::default() },
                players,
                bench: Vec::new(),
            }
        })
        .collect()
}

/// Phase B: iterate rollouts and damped updates from `start`.
pub fn fit_value(
    start: &ValueTable,
    iterations: u32,
    matches: u32,
    seed: u64,
    mut progress: impl FnMut(u32, f64, &Aggregate),
) -> ValueTable {
    let teams = reference_teams();
    let mut table = start.clone();
    for k in 0..iterations {
        let (agg, returns) = run_many(&teams, matches, seed + u64::from(k), &table);
        let (next, delta) = table.update(&returns, matches);
        table = next;
        progress(k + 1, delta, &agg);
    }
    table
}
