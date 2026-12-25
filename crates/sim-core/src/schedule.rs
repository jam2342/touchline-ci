//! League fixture generation (spec 08 §5.2): a phased double round robin found by
//! simulated annealing over the circle-method 1-factorisation.
//!
//! Rounds 1..n-1 contain every pairing once and rounds n..2(n-1) repeat them with venues
//! reversed, as in the real Premier League list. The state is the spec's `(π, σ, o)` with
//! one change: the second half plays the factors in its own order `τ` rather than `σ`
//! rotated by a shift. The real 2026/27 list puts reverse fixtures 6 to 15 rounds apart,
//! which a single shift cannot reproduce.
//!
//! Each restart starts from the canonical minimum-break circle schedule (de Werra: n-2
//! breaks per half) with a random club-to-slot assignment, and every move keeps partner
//! pairs complementary. From that start the annealer converges in about 2,000 moves per
//! club rather than the spec's 15,000 (measured: the same final cost at 1,000-15,000).
//!
//! Complementary pairs are stronger than the spec's soft term. The real 2026/27 list
//! splits the 20 clubs into 10 pairs whose home and away patterns are exact complements
//! in every round (ARS-TOT, MCI-MUN, LIV-EVE and so on), so a clash costs far more here
//! and a move that flips a whole linked cycle of matches keeps every pair intact.

use serde::{Deserialize, Serialize};

use crate::rng::{Stream, WorldRng};

pub(crate) const SCHED: u16 = 0x0801;
const MOVE_PICK: u16 = 1;
const MOVE_ARG: u16 = 2;
const MOVE_ACCEPT: u16 = 3;
const INIT_PERM: u16 = 4;
pub(crate) const KICKOFF_CLASS: u16 = 5;
pub const SCHEDULE_ALGORITHM: u16 = 1;

const HARD: i64 = 1_000_000;
const BREAK: i64 = 10;
const LONG_RUN: i64 = 40;
const OPENING_CLOSING: i64 = 15;
/// Partner clash (both home or both away in a round). The real list has none.
const PARTNER: i64 = 250;
const FESTIVE: i64 = 20;
const DERBY_OPENER: i64 = 12;
const SPREAD: i64 = 8;
const REVERSE_GAP: i64 = 12;
const MIN_GAP: usize = 4;
const SOFT_GAP: usize = 6;
const RESTARTS: u64 = 4;
const RETRIES: u64 = 5;
const MOVES_PER_TEAM: usize = 2_000;
const T0: f64 = 60.0;
const T_MIN: f64 = 0.05;
/// The temperature is reset once, at this share of the moves.
const REHEAT_AT: f64 = 0.6;
const REPAIR_EVALUATIONS: usize = 100_000;

pub(crate) struct Requirements {
    pub teams: usize,
    /// Clubs whose venues should be exact complements in every round.
    pub partners: Vec<(usize, usize)>,
    /// Derbies are kept out of the opening round.
    pub derbies: Vec<(usize, usize)>,
    /// Round indices of the festive programme; nobody plays all of them at home or away.
    pub festive: Vec<usize>,
}

/// Outcome of a schedule run (spec 08 `ScheduleRun`), with each term's total so a bad
/// weight is visible.
#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScheduleReport {
    pub algorithm: u16,
    /// The restart that produced the accepted list.
    pub restart: u64,
    pub cost: i64,
    pub hard_violations: u32,
    /// Consecutive home or away games, summed over clubs.
    pub breaks: u32,
    pub max_breaks: u32,
    /// Runs of three or more games at the same venue.
    pub long_runs: u32,
    pub partner_clashes: u32,
    pub min_reverse_gap: u32,
    pub opening_repeats: u32,
    pub closing_repeats: u32,
    pub festive_one_sided: u32,
    pub derbies_in_opening_round: u32,
}

#[derive(Debug, thiserror::Error)]
#[error("no fixture list met the hard constraints after {0} restarts")]
pub struct ScheduleError(u64);

/// Fixtures by round as (home, away) club indices.
pub(crate) type Rounds = Vec<Vec<(usize, usize)>>;

pub(crate) fn generate(
    rng: &WorldRng,
    edition: u64,
    requirements: &Requirements,
) -> Result<(Rounds, ScheduleReport), ScheduleError> {
    let layout = Layout::new(requirements.teams);
    for retry in 0..RETRIES {
        let mut best: Option<(i64, u64, State)> = None;
        for restart in retry * RESTARTS..(retry + 1) * RESTARTS {
            let mut annealer = Annealer::new(&layout, requirements, rng, edition, restart);
            let (cost, state) = annealer.run();
            if best.as_ref().is_none_or(|(best, _, _)| cost < *best) {
                best = Some((cost, restart, state));
            }
        }
        let (_, restart, state) = best.expect("at least one restart ran");
        let mut annealer = Annealer::with_state(&layout, requirements, state);
        annealer.repair();
        let report = annealer.report(restart);
        if report.hard_violations == 0 {
            return Ok((annealer.rounds(), report));
        }
    }
    Err(ScheduleError(RETRIES * RESTARTS))
}

/// The circle method: slot n-1 is fixed and the others rotate.
struct Layout {
    n: usize,
    half: usize,
    /// factor -> match -> (slot, slot)
    matches: Vec<Vec<(usize, usize)>>,
    /// factor -> slot -> (match, is the first slot of the match)
    at: Vec<Vec<(usize, bool)>>,
}

impl Layout {
    fn new(n: usize) -> Self {
        assert!(n >= 4 && n % 2 == 0, "a round robin needs an even number of clubs");
        let half = n - 1;
        let mut matches = Vec::with_capacity(half);
        let mut at = vec![vec![(0, false); n]; half];
        for factor in 0..half {
            let mut pairs = vec![(n - 1, factor)];
            for k in 1..n / 2 {
                pairs.push(((factor + k) % half, (factor + half - k) % half));
            }
            for (index, &(a, b)) in pairs.iter().enumerate() {
                at[factor][a] = (index, true);
                at[factor][b] = (index, false);
            }
            matches.push(pairs);
        }
        Self {
            n,
            half,
            matches,
            at,
        }
    }

    fn rounds(&self) -> usize {
        2 * self.half
    }
}

#[derive(Clone)]
struct State {
    /// club -> slot
    slot: Vec<usize>,
    /// slot -> club
    club: Vec<usize>,
    /// first-half round -> factor
    first: Vec<usize>,
    /// second-half round -> factor
    second: Vec<usize>,
    /// factor -> match -> the match's first slot is at home in the first half
    orient: Vec<Vec<bool>>,
}

#[derive(Clone, Copy)]
enum Move {
    /// Swap two clubs and, if both have partners, swap the partners too.
    Clubs(usize, usize),
    /// Swap two clubs only, then re-derive the orientations so partners stay
    /// complementary. This is the move that changes which slots hold partner pairs.
    Single(usize, usize),
    /// Put back the state saved before a `Single`.
    Restore,
    First(usize, usize),
    Second(usize, usize),
    InsertFirst(usize, usize),
    InsertSecond(usize, usize),
    Cycle(usize, usize),
}

struct Annealer<'a> {
    layout: &'a Layout,
    requirements: &'a Requirements,
    streams: Option<[Stream; 4]>,
    state: State,
    /// club -> round -> at home
    venue: Vec<Vec<bool>>,
    club_cost: Vec<i64>,
    partner_of: Vec<Option<usize>>,
    saved: Option<State>,
}

impl<'a> Annealer<'a> {
    fn new(
        layout: &'a Layout,
        requirements: &'a Requirements,
        rng: &WorldRng,
        edition: u64,
        restart: u64,
    ) -> Self {
        let stream = |kind| rng.stream(SCHED, edition, restart, kind);
        let init = stream(INIT_PERM);
        let mut ordinal = 0;
        let mut shuffle = |values: &mut Vec<usize>| {
            for index in (1..values.len()).rev() {
                let other = init.below(ordinal, index + 1);
                ordinal += 1;
                values.swap(index, other);
            }
        };
        // Start from the canonical circle schedule (de Werra): the fixed slot alternates
        // and the others alternate by distance, giving n-2 breaks per half, with slots
        // 2k and 2k+1 exact complements. Partner pairs take those slot pairs in a random
        // order, so restarts differ only in who plays whom when.
        let n = layout.n;
        let mut paired: Vec<usize> = Vec::new();
        let mut order: Vec<usize> = (0..requirements.partners.len()).collect();
        shuffle(&mut order);
        for index in order {
            let (a, b) = requirements.partners[index];
            let flip = init.draw(10_000 + index as u32) >> 63 == 1;
            paired.extend(if flip { [b, a] } else { [a, b] });
        }
        let mut single: Vec<usize> = (0..n).filter(|club| !paired.contains(club)).collect();
        shuffle(&mut single);
        let club: Vec<usize> = paired.into_iter().chain(single).collect();
        let first: Vec<usize> = (0..layout.half).collect();
        let second = first.clone();
        let orient = (0..layout.half)
            .map(|factor| {
                (0..n / 2)
                    .map(|index| if index == 0 { factor % 2 == 0 } else { index % 2 == 1 })
                    .collect()
            })
            .collect();
        let slot = invert(&club);
        let mut annealer = Self::with_state(
            layout,
            requirements,
            State {
                club,
                slot,
                first,
                second,
                orient,
            },
        );
        annealer.complement();
        annealer.refresh_all();
        annealer.streams = Some([
            stream(MOVE_PICK),
            stream(MOVE_ARG),
            stream(MOVE_ACCEPT),
            init,
        ]);
        annealer
    }

    fn with_state(layout: &'a Layout, requirements: &'a Requirements, state: State) -> Self {
        let n = layout.n;
        let mut partner_of = vec![None; n];
        for &(a, b) in &requirements.partners {
            partner_of[a] = Some(b);
            partner_of[b] = Some(a);
        }
        let mut annealer = Self {
            layout,
            requirements,
            streams: None,
            state,
            venue: vec![vec![false; layout.rounds()]; n],
            club_cost: vec![0; n],
            partner_of,
            saved: None,
        };
        annealer.refresh_all();
        annealer
    }

    fn home(&self, club: usize, round: usize) -> bool {
        let layout = self.layout;
        let slot = self.state.slot[club];
        let (factor, reversed) = if round < layout.half {
            (self.state.first[round], false)
        } else {
            (self.state.second[round - layout.half], true)
        };
        let (index, is_first) = layout.at[factor][slot];
        (self.state.orient[factor][index] == is_first) != reversed
    }

    fn refresh(&mut self, club: usize) {
        for round in 0..self.layout.rounds() {
            self.venue[club][round] = self.home(club, round);
        }
        self.club_cost[club] = self.row_cost(&self.venue[club]);
    }

    fn refresh_all(&mut self) {
        for club in 0..self.layout.n {
            self.refresh(club);
        }
    }

    fn row_cost(&self, row: &[bool]) -> i64 {
        let stats = row_stats(row, self.layout.half, &self.requirements.festive);
        BREAK * i64::from(stats.breaks)
            + LONG_RUN * i64::from(stats.extra_run_games)
            + OPENING_CLOSING * i64::from(stats.opening + stats.closing)
            + SPREAD * i64::from(stats.spread)
            + FESTIVE * i64::from(stats.festive_one_sided)
    }

    /// Partner, derby and reverse-gap terms, with the hard-violation count.
    fn pair_cost(&self) -> (i64, u32) {
        let layout = self.layout;
        let mut cost = 0;
        for &(a, b) in &self.requirements.partners {
            let clashes = self.venue[a]
                .iter()
                .zip(&self.venue[b])
                .filter(|(x, y)| x == y)
                .count();
            cost += PARTNER * clashes as i64;
        }
        let opener = self.state.first[0];
        for &(a, b) in &self.requirements.derbies {
            let (x, y) = (self.state.slot[a], self.state.slot[b]);
            if layout.at[opener][x].0 == layout.at[opener][y].0 {
                cost += DERBY_OPENER;
            }
        }
        let mut hard = 0;
        let pairs = (layout.n / 2) as i64;
        for (gap, _) in self.gaps() {
            if gap < MIN_GAP {
                hard += 1;
                cost += HARD;
            }
            if gap < SOFT_GAP {
                cost += REVERSE_GAP * (SOFT_GAP - gap) as i64 * pairs;
            }
        }
        (cost, hard)
    }

    /// Rounds between each factor's first and second meeting.
    fn gaps(&self) -> impl Iterator<Item = (usize, usize)> + '_ {
        let half = self.layout.half;
        let mut position = vec![0; half];
        for (round, &factor) in self.state.second.iter().enumerate() {
            position[factor] = round;
        }
        self.state
            .first
            .iter()
            .enumerate()
            .map(move |(round, &factor)| (half + position[factor] - round, factor))
    }

    fn cost(&self) -> (i64, u32) {
        let (pairs, hard) = self.pair_cost();
        (self.club_cost.iter().sum::<i64>() + pairs, hard)
    }

    fn pick(&self, ordinal: u32) -> Move {
        let [pick, arg, _, _] = self.streams.expect("a seeded annealer");
        let layout = self.layout;
        let a = |k: u32, n: usize| arg.below(ordinal * 4 + k, n);
        let two = |n: usize| {
            let x = a(0, n);
            let y = (x + 1 + a(1, n - 1)) % n;
            (x, y)
        };
        let roll = pick.unit(ordinal);
        if roll < 0.20 {
            let (x, y) = two(layout.n);
            Move::Clubs(x, y)
        } else if roll < 0.30 {
            let (x, y) = two(layout.n);
            Move::Single(x, y)
        } else if roll < 0.40 {
            let (x, y) = two(layout.half);
            Move::First(x, y)
        } else if roll < 0.50 {
            let (x, y) = two(layout.half);
            Move::Second(x, y)
        } else if roll < 0.55 {
            let (x, y) = two(layout.half);
            Move::InsertFirst(x, y)
        } else if roll < 0.60 {
            let (x, y) = two(layout.half);
            Move::InsertSecond(x, y)
        } else {
            Move::Cycle(a(0, layout.half), a(1, layout.n / 2))
        }
    }

    /// Apply a move and return the move that undoes it.
    fn apply(&mut self, change: Move) -> Move {
        let state = &mut self.state;
        match change {
            Move::Clubs(a, b) => {
                self.swap_clubs(a, b);
                // Partners move with them, so complementary pairs stay complementary.
                if let (Some(x), Some(y)) = (self.partner_of[a], self.partner_of[b])
                    && x != b
                {
                    self.swap_clubs(x, y);
                }
                change
            }
            Move::Single(a, b) => {
                self.saved = Some(self.state.clone());
                self.swap_clubs(a, b);
                self.complement();
                self.refresh_all();
                Move::Restore
            }
            Move::Restore => {
                self.state = self.saved.take().expect("a saved state to restore");
                self.refresh_all();
                change
            }
            Move::First(x, y) => {
                state.first.swap(x, y);
                self.refresh_all();
                change
            }
            Move::Second(x, y) => {
                state.second.swap(x, y);
                self.refresh_all();
                change
            }
            Move::InsertFirst(from, to) => {
                let factor = state.first.remove(from);
                state.first.insert(to, factor);
                self.refresh_all();
                Move::InsertFirst(to, from)
            }
            Move::InsertSecond(from, to) => {
                let factor = state.second.remove(from);
                state.second.insert(to, factor);
                self.refresh_all();
                Move::InsertSecond(to, from)
            }
            Move::Cycle(factor, start) => {
                let matches = self.linked(factor, start);
                let mut clubs = Vec::with_capacity(2 * matches.len());
                for index in matches {
                    self.state.orient[factor][index] ^= true;
                    let (x, y) = self.layout.matches[factor][index];
                    clubs.extend([self.state.club[x], self.state.club[y]]);
                }
                for club in clubs {
                    self.refresh(club);
                }
                change
            }
        }
    }

    fn swap_clubs(&mut self, a: usize, b: usize) {
        let state = &mut self.state;
        state.slot.swap(a, b);
        state.club[state.slot[a]] = a;
        state.club[state.slot[b]] = b;
        self.venue.swap(a, b);
        self.club_cost.swap(a, b);
    }

    /// Re-derive orientations so every partner pair has opposite venues in every round.
    /// Within a factor the partner links form cycles of matches, and propagating from one
    /// match always closes consistently, so only one bit per cycle is free; it keeps the
    /// current orientation of the cycle's lowest match.
    fn complement(&mut self) {
        let layout = self.layout;
        for factor in 0..layout.half {
            let mut seen = vec![false; layout.n / 2];
            for start in 0..layout.n / 2 {
                if seen[start] {
                    continue;
                }
                seen[start] = true;
                let mut queue = vec![start];
                while let Some(index) = queue.pop() {
                    let (x, y) = layout.matches[factor][index];
                    for (slot, is_first) in [(x, true), (y, false)] {
                        let Some(partner) = self.partner_of[self.state.club[slot]] else {
                            continue;
                        };
                        let home = self.state.orient[factor][index] == is_first;
                        let (other, partner_first) = layout.at[factor][self.state.slot[partner]];
                        if !seen[other] {
                            seen[other] = true;
                            self.state.orient[factor][other] = !home == partner_first;
                            queue.push(other);
                        }
                    }
                }
            }
        }
    }

    /// The matches of a factor linked to `start` through partner clubs. Flipping all of
    /// them keeps every partner pair's venues complementary.
    fn linked(&self, factor: usize, start: usize) -> Vec<usize> {
        let layout = self.layout;
        let mut seen = vec![false; layout.n / 2];
        let mut queue = vec![start];
        seen[start] = true;
        let mut out = Vec::new();
        while let Some(index) = queue.pop() {
            out.push(index);
            let (x, y) = layout.matches[factor][index];
            for slot in [x, y] {
                let Some(partner) = self.partner_of[self.state.club[slot]] else {
                    continue;
                };
                let other = layout.at[factor][self.state.slot[partner]].0;
                if !seen[other] {
                    seen[other] = true;
                    queue.push(other);
                }
            }
        }
        out
    }

    fn run(&mut self) -> (i64, State) {
        let [_, _, accept, _] = self.streams.expect("a seeded annealer");
        let moves = MOVES_PER_TEAM * self.layout.n;
        let reheat = (moves as f64 * REHEAT_AT) as usize;
        let (mut cost, _) = self.cost();
        let mut best = (cost, self.state.clone());
        for index in 0..moves {
            let (phase_start, phase_moves) = if index < reheat {
                (0, reheat)
            } else {
                (reheat, moves - reheat)
            };
            let progress = (index - phase_start) as f64 / phase_moves as f64;
            let temperature = T0 * libm::pow(T_MIN / T0, progress);
            let ordinal = index as u32;
            let change = self.pick(ordinal);
            let undo = self.apply(change);
            let (next, _) = self.cost();
            let delta = next - cost;
            if delta <= 0 || accept.unit(ordinal) < libm::exp(-(delta as f64) / temperature) {
                cost = next;
                if cost < best.0 {
                    best = (cost, self.state.clone());
                }
            } else {
                self.apply(undo);
            }
        }
        best
    }

    /// Steepest descent on round order while a hard constraint is broken (spec 08 §5.2).
    fn repair(&mut self) {
        let half = self.layout.half;
        let mut evaluations = 0;
        loop {
            let (cost, hard) = self.cost();
            if hard == 0 || evaluations >= REPAIR_EVALUATIONS {
                return;
            }
            let mut best: Option<(i64, Move)> = None;
            for x in 0..half {
                for y in x + 1..half {
                    for change in [Move::First(x, y), Move::Second(x, y)] {
                        let undo = self.apply(change);
                        let (next, _) = self.cost();
                        self.apply(undo);
                        evaluations += 1;
                        if next < cost && best.is_none_or(|(best, _)| next < best) {
                            best = Some((next, change));
                        }
                    }
                }
            }
            match best {
                Some((_, change)) => {
                    self.apply(change);
                }
                None => return,
            }
        }
    }

    fn report(&self, restart: u64) -> ScheduleReport {
        let (cost, hard) = self.cost();
        let mut report = ScheduleReport {
            algorithm: SCHEDULE_ALGORITHM,
            restart,
            cost,
            hard_violations: hard,
            min_reverse_gap: self.gaps().map(|(gap, _)| gap).min().unwrap_or(0) as u32,
            ..ScheduleReport::default()
        };
        for row in &self.venue {
            let stats = row_stats(row, self.layout.half, &self.requirements.festive);
            report.breaks += stats.breaks;
            report.max_breaks = report.max_breaks.max(stats.breaks);
            report.long_runs += stats.long_runs;
            report.opening_repeats += stats.opening;
            report.closing_repeats += stats.closing;
            report.festive_one_sided += stats.festive_one_sided;
        }
        for &(a, b) in &self.requirements.partners {
            report.partner_clashes += self.venue[a]
                .iter()
                .zip(&self.venue[b])
                .filter(|(x, y)| x == y)
                .count() as u32;
        }
        let opener = self.state.first[0];
        report.derbies_in_opening_round = self
            .requirements
            .derbies
            .iter()
            .filter(|&&(a, b)| {
                let at = &self.layout.at[opener];
                at[self.state.slot[a]].0 == at[self.state.slot[b]].0
            })
            .count() as u32;
        report
    }

    fn rounds(&self) -> Rounds {
        let layout = self.layout;
        (0..layout.rounds())
            .map(|round| {
                let (factor, reversed) = if round < layout.half {
                    (self.state.first[round], false)
                } else {
                    (self.state.second[round - layout.half], true)
                };
                layout.matches[factor]
                    .iter()
                    .enumerate()
                    .map(|(index, &(x, y))| {
                        let (a, b) = (self.state.club[x], self.state.club[y]);
                        if self.state.orient[factor][index] != reversed {
                            (a, b)
                        } else {
                            (b, a)
                        }
                    })
                    .collect()
            })
            .collect()
    }
}

#[derive(Default)]
struct RowStats {
    breaks: u32,
    long_runs: u32,
    extra_run_games: u32,
    opening: u32,
    closing: u32,
    spread: u32,
    festive_one_sided: u32,
}

fn row_stats(row: &[bool], half: usize, festive: &[usize]) -> RowStats {
    let mut stats = RowStats::default();
    let mut run = 1;
    for round in 1..row.len() {
        if row[round] == row[round - 1] {
            stats.breaks += 1;
            run += 1;
            if run >= 3 {
                stats.extra_run_games += 1;
            }
            if run == 3 {
                stats.long_runs += 1;
            }
        } else {
            run = 1;
        }
    }
    let last = row.len() - 1;
    stats.opening = u32::from(row[0] == row[1]);
    stats.closing = u32::from(row[last] == row[last - 1]);
    let home = row[..half].iter().filter(|&&home| home).count() as i64;
    stats.spread = (((2 * home - half as i64).abs() - 1).max(0) / 2) as u32;
    if festive.len() >= 2 {
        let first = row[festive[0]];
        stats.festive_one_sided = u32::from(festive.iter().all(|&round| row[round] == first));
    }
    stats
}

fn invert(values: &[usize]) -> Vec<usize> {
    let mut out = vec![0; values.len()];
    for (index, &value) in values.iter().enumerate() {
        out[value] = index;
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;

    fn requirements() -> Requirements {
        Requirements {
            teams: 20,
            partners: (0..10).map(|k| (2 * k, 2 * k + 1)).collect(),
            derbies: vec![(0, 1), (2, 3), (4, 6)],
            festive: vec![16, 17, 18],
        }
    }

    #[test]
    fn generated_lists_are_phased_double_round_robins() {
        let rng = WorldRng::new(3);
        let (rounds, report) = generate(&rng, 2027, &requirements()).unwrap();
        assert_eq!(rounds.len(), 38);
        let mut pairs = BTreeSet::new();
        for (index, round) in rounds.iter().enumerate() {
            let clubs: BTreeSet<_> = round.iter().flat_map(|&(h, a)| [h, a]).collect();
            assert_eq!(clubs.len(), 20, "everyone plays once in round {index}");
            for &(h, a) in round {
                assert!(pairs.insert((h, a)));
            }
        }
        assert_eq!(pairs.len(), 380);
        let first: BTreeSet<_> = rounds[..19]
            .iter()
            .flatten()
            .map(|&(h, a)| (h.min(a), h.max(a)))
            .collect();
        assert_eq!(first.len(), 190, "phased: every pairing once in the first half");
        assert_eq!(report.hard_violations, 0);
        assert!(report.min_reverse_gap >= 6, "{report:?}");
        assert_eq!(report.partner_clashes, 0, "{report:?}");
        // Real 2026/27 list: 5.1 breaks per club (spec 08 §10.2 measures, not hard-codes).
        assert!(f64::from(report.breaks) / 20.0 <= 5.5, "{report:?}");
        assert_eq!(generate(&rng, 2027, &requirements()).unwrap().0, rounds);
        assert_ne!(generate(&rng, 2028, &requirements()).unwrap().0, rounds);
    }
}
