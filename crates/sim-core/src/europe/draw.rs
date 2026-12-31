//! The draws: qualifying pairs, the league phase with the order of its matchdays, and the
//! knockout bracket (rules/uefa.md, "Format").
//!
//! **The league phase** (16.02) is an exact search. A club hosts one club of each pot and
//! visits one, so between every two pots there is a perfect matching each way: 144 places for
//! an away side, each with nine candidates. The place with the fewest left is filled next, in
//! a seeded order, and a place or a club with nobody left sends the search back. The Conference
//! League is the same with six pots and one match a pot, whose home sides are settled
//! afterwards. A search alone leans towards the easy pairs, so the draw is then stirred:
//! two hosts swap their visitors wherever the rules allow it, each swap as likely as the one
//! that undoes it, which moves it towards every legal draw being as likely as any other.
//!
//! **The order** (17.02): never more than two in a row at home or away, and one of each over
//! the first two matchdays and the last two. The matches are split into rounds in which every
//! club hosts once and visits once, and each of those into two matchdays. So every couple of
//! matchdays has one of each, and three in a row cannot happen.
//!
//! A hard rule gives way only if it must: first the two clubs from one foreign association
//! become three, then clubs of an association too big for its pots may meet. `Draw::eased`
//! says so.

use std::collections::BTreeMap;

use super::Association;
use crate::TeamId;
use crate::rng::Stream;

/// Clubs in a league phase.
pub const FIELD: usize = 36;
/// Most opponents from one foreign association.
const FOREIGN: u8 = 2;

/// A league phase as drawn.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct LeagueDraw {
    /// Home and away side of each match, by matchday from 0.
    pub matchdays: Vec<Vec<(TeamId, TeamId)>>,
    /// How far the rules on associations had to give way: 0 not at all, 1 for a third club
    /// from one association, 2 for clubs of the same one.
    pub eased: u8,
}

/// Draws random numbers in order from one stream.
pub(super) struct Dice {
    stream: Stream,
    at: u32,
}

impl Dice {
    pub(super) fn new(stream: Stream) -> Self {
        Self { stream, at: 0 }
    }

    pub(super) fn below(&mut self, n: usize) -> usize {
        self.at += 1;
        self.stream.below(self.at - 1, n)
    }

    pub(super) fn shuffle<T>(&mut self, items: &mut [T]) {
        for i in (1..items.len()).rev() {
            items.swap(i, self.below(i + 1));
        }
    }
}

/// What the associations allow. Clubs are numbers 0 to 35 in pot order.
struct Rules {
    /// Small numbers for the associations.
    country: [u8; FIELD],
    /// Most opponents a club may have from each.
    most: [u8; FIELD],
    /// Clubs of this association may meet.
    same: [bool; FIELD],
    /// Each association's clubs.
    of: [u64; FIELD],
}

impl Rules {
    /// The rules for these clubs, eased where counting alone shows that no draw keeps them.
    ///
    /// Take an association with n clubs, n_q of them in pot q, and `each` matches a club has
    /// against every pot. The clubs of pot q from elsewhere can give each pot `each` matches
    /// apiece, so pot p's n_p clubs find theirs only if n_p + n_q is no more than a pot. And
    /// they may take at most `most` of the association's clubs apiece, while all n of those
    /// want `each`: each n ≤ most (size − n_q).
    fn new(countries: &[Association], pots: usize, ease: u8) -> Self {
        let mut names: Vec<Association> = countries.to_vec();
        names.sort_unstable();
        names.dedup();
        let mut rules = Self {
            country: [0; FIELD],
            most: [FOREIGN + u8::from(ease > 0); FIELD],
            same: [ease > 1; FIELD],
            of: [0; FIELD],
        };
        for (i, a) in countries.iter().enumerate() {
            let c = names.binary_search(a).expect("it is in the list");
            rules.country[i] = c as u8;
            rules.of[c] |= 1 << i;
        }
        let size = FIELD / pots;
        for c in 0..names.len() {
            let n = rules.of[c].count_ones() as usize;
            let mut in_pot: Vec<usize> =
                (0..pots).map(|p| (rules.of[c] >> (p * size) & ((1 << size) - 1)).count_ones() as usize).collect();
            in_pot.sort_unstable_by(|a, b| b.cmp(a));
            // The fullest pot is the tightest for both, the first against itself.
            rules.same[c] |= 2 * in_pot[0] > size;
            let each = if pots == 6 { 1 } else { 2 };
            while !rules.same[c] && each * n > usize::from(rules.most[c]) * (size - in_pot[0]) {
                rules.most[c] += 1;
            }
        }
        rules
    }

    fn eased(&self) -> u8 {
        let used = self.of.iter().take_while(|&&m| m > 0).count();
        if self.same[..used].contains(&true) { 2 } else { u8::from(self.most[..used].iter().any(|&m| m > FOREIGN)) }
    }

    /// Whom a club may meet at all.
    fn open(&self, club: usize) -> u64 {
        let c = usize::from(self.country[club]);
        let own = if self.same[c] { 1 << club } else { self.of[c] };
        !own & ((1 << FIELD) - 1)
    }
}

/// The state of a search: whom each club can still meet, and whom it has.
#[derive(Clone)]
struct Board {
    /// Clubs it may still meet, by its rules and those of the others.
    open: [u64; FIELD],
    met: [u64; FIELD],
}

impl Board {
    fn new(rules: &Rules) -> Self {
        Self { open: std::array::from_fn(|i| rules.open(i)), met: [0; FIELD] }
    }

    fn meet(&mut self, rules: &Rules, a: usize, b: usize) {
        for (one, two) in [(a, b), (b, a)] {
            self.met[one] |= 1 << two;
            self.open[one] &= !(1 << two);
            let c = usize::from(rules.country[two]);
            if c != usize::from(rules.country[one]) && (self.met[one] & rules.of[c]).count_ones() >= u32::from(rules.most[c]) {
                // It has had its share of this association.
                let mut shut = self.open[one] & rules.of[c];
                self.open[one] &= !shut;
                while shut > 0 {
                    self.open[shut.trailing_zeros() as usize] &= !(1 << one);
                    shut &= shut - 1;
                }
            }
        }
    }
}

/// How many steps back a search may take before it starts again from another order, and how
/// many times it starts before the rules give way. No draw in the tests has come to that.
const STEPS: u32 = 4_000;
const STARTS: u32 = 200;

/// Two matches a pot: `visitor[q][i]` is the club of pot q that club i hosts.
struct TwoEach<'a> {
    rules: &'a Rules,
    steps: u32,
}

#[derive(Clone)]
struct Hosts {
    board: Board,
    /// Clubs whose place against each pot is open: hosts without a visitor, and visitors of
    /// that pot without a host, by pot.
    host: [u64; 4],
    guest: [u64; 4],
    visitor: [[u8; FIELD]; 4],
}

const NINE: u64 = (1 << 9) - 1;

impl TwoEach<'_> {
    fn search(&mut self, state: &Hosts, dice: &mut Dice) -> Option<Hosts> {
        // The tightest place: a host without a visitor from pot q, or a club without a host
        // from pot p.
        let (mut best, mut least) = (None, u32::MAX);
        for q in 0..4 {
            for (home, open) in [(true, state.host[q]), (false, state.guest[q])] {
                let mut left = open;
                while left > 0 {
                    let i = left.trailing_zeros() as usize;
                    left &= left - 1;
                    let mask = NINE << (9 * q)
                        & state.board.open[i]
                        & if home { state.guest[i / 9] } else { state.host[i / 9] };
                    let n = mask.count_ones();
                    if n < least {
                        (best, least) = (Some((home, i, mask)), n);
                        if n == 0 {
                            return None;
                        }
                    }
                }
            }
        }
        let Some((home, i, mut mask)) = best else { return Some(state.clone()) };
        while mask > 0 {
            // One of them at random.
            let mut pick = mask;
            for _ in 0..dice.below(mask.count_ones() as usize) {
                pick &= pick - 1;
            }
            let j = pick.trailing_zeros() as usize;
            mask &= !(1 << j);
            let (h, v) = if home { (i, j) } else { (j, i) };
            let mut next = state.clone();
            next.host[v / 9] &= !(1 << h);
            next.guest[h / 9] &= !(1 << v);
            next.visitor[v / 9][h] = v as u8;
            next.board.meet(self.rules, h, v);
            if let Some(done) = self.search(&next, dice) {
                return Some(done);
            }
            self.steps += 1;
            if self.steps > STEPS {
                return None;
            }
        }
        None
    }
}

/// Every match of the Champions or Europa League's league phase, home side first. `clubs`
/// are in pot order, nine to a pot.
fn two_each(rules: &Rules, dice: &mut Dice) -> Option<Vec<(usize, usize)>> {
    let all = (1_u64 << FIELD) - 1;
    let start = Hosts { board: Board::new(rules), host: [all; 4], guest: [all; 4], visitor: [[0; FIELD]; 4] };
    let mut state = (0..STARTS).find_map(|_| TwoEach { rules, steps: 0 }.search(&start, dice))?;
    // Stirred (`the_stirred_draw_is_even`).
    for _ in 0..STIR {
        let q = dice.below(4);
        let p = dice.below(4);
        let (a, b) = (9 * p + dice.below(9), 9 * p + dice.below(9));
        let (x, y) = (usize::from(state.visitor[q][a]), usize::from(state.visitor[q][b]));
        if a == b || !can_swap(rules, &mut state.board.met, (a, x), (b, y)) {
            continue;
        }
        state.visitor[q][a] = y as u8;
        state.visitor[q][b] = x as u8;
    }
    Some((0..4).flat_map(|q| (0..FIELD).map(move |i| (q, i))).map(|(q, i)| (i, usize::from(state.visitor[q][i]))).collect())
}

/// Proposals to swap two clubs' opponents after the search. Over 20,000 draws of 2026/27's
/// Champions League the rarest and the commonest pair come in 8.1% and 40.5% of draws; with
/// four times as many swaps it is 8.3% and 40.8%, so there is nothing left to stir.
const STIR: usize = 4_000;

/// Turns the matches a–x and b–y into a–y and b–x if the rules allow it.
fn can_swap(rules: &Rules, met: &mut [u64; FIELD], (a, x): (usize, usize), (b, y): (usize, usize)) -> bool {
    if a == y || b == x || met[a] >> y & 1 == 1 || met[b] >> x & 1 == 1 {
        return false;
    }
    if rules.open(a) >> y & 1 == 0 || rules.open(b) >> x & 1 == 0 {
        return false;
    }
    let old = [met[a], met[b], met[x], met[y]];
    met[a] ^= 1 << x | 1 << y;
    met[b] ^= 1 << x | 1 << y;
    met[x] ^= 1 << a | 1 << b;
    met[y] ^= 1 << a | 1 << b;
    let within = |club: usize, new: usize| {
        let c = usize::from(rules.country[new]);
        rules.country[club] == rules.country[new] || (met[club] & rules.of[c]).count_ones() <= u32::from(rules.most[c])
    };
    if within(a, y) && within(b, x) && within(x, b) && within(y, a) {
        return true;
    }
    (met[a], met[b], met[x], met[y]) = (old[0], old[1], old[2], old[3]);
    false
}

const SIX: u64 = (1 << 6) - 1;

/// One match a pot: `against[q]` are the clubs still without one from pot q.
fn one_search(rules: &Rules, board: &Board, against: &[u64; 6], pairs: &mut Vec<(usize, usize)>, dice: &mut Dice, steps: &mut u32) -> bool {
    let (mut best, mut least) = (None, u32::MAX);
    for (q, &open) in against.iter().enumerate() {
        let mut left = open;
        while left > 0 {
            let i = left.trailing_zeros() as usize;
            left &= left - 1;
            let mask = SIX << (6 * q) & board.open[i] & against[i / 6];
            let n = mask.count_ones();
            if n < least {
                (best, least) = (Some((i, q, mask)), n);
                if n == 0 {
                    return false;
                }
            }
        }
    }
    let Some((i, q, mut mask)) = best else { return true };
    while mask > 0 {
        let mut pick = mask;
        for _ in 0..dice.below(mask.count_ones() as usize) {
            pick &= pick - 1;
        }
        let j = pick.trailing_zeros() as usize;
        mask &= !(1 << j);
        let (mut next, mut open) = (board.clone(), *against);
        next.meet(rules, i, j);
        open[q] &= !(1 << i);
        open[i / 6] &= !(1 << j);
        pairs.push((i, j));
        if one_search(rules, &next, &open, pairs, dice, steps) {
            return true;
        }
        pairs.pop();
        *steps += 1;
        if *steps > STEPS {
            return false;
        }
    }
    false
}

/// Every match of the Conference League's league phase. Of a club's opponents from pots 1
/// and 2 it hosts one and visits the other, and so with 3 and 4 and with 5 and 6.
fn one_each(rules: &Rules, dice: &mut Dice) -> Option<Vec<(usize, usize)>> {
    let all = (1_u64 << FIELD) - 1;
    let mut pairs = Vec::with_capacity(108);
    let found = (0..STARTS).any(|_| {
        pairs.clear();
        one_search(rules, &Board::new(rules), &[all; 6], &mut pairs, dice, &mut 0)
    });
    if !found {
        return None;
    }
    let mut met = [0_u64; FIELD];
    for &(a, b) in &pairs {
        met[a] |= 1 << b;
        met[b] |= 1 << a;
    }
    for _ in 0..STIR {
        let (i, k) = (dice.below(pairs.len()), dice.below(pairs.len()));
        // Either way round, so that every swap has its undoing.
        let ((a, x), (mut b, mut y)) = (pairs[i], pairs[k]);
        if dice.below(2) == 1 {
            (b, y) = (y, b);
        }
        // Both matches must be between the same two pots, a and b from the same one.
        if i == k || a / 6 != b / 6 || x / 6 != y / 6 || !can_swap(rules, &mut met, (a, x), (b, y)) {
            continue;
        }
        pairs[i] = (a, y);
        pairs[k] = (b, x);
    }
    // Who is at home. At each club its two matches of a couple of pots must go opposite ways,
    // so each match has one partner at either end, and following partners makes closed trails:
    // go round each in a direction drawn by lot, and every club on it is entered and left.
    let mut at: BTreeMap<(usize, usize), Vec<usize>> = BTreeMap::new();
    for (m, &(a, b)) in pairs.iter().enumerate() {
        at.entry((a, b / 12)).or_default().push(m);
        at.entry((b, a / 12)).or_default().push(m);
    }
    let mut home: Vec<Option<usize>> = vec![None; pairs.len()];
    for first in 0..pairs.len() {
        if home[first].is_some() {
            continue;
        }
        let (a, b) = pairs[first];
        let (mut m, mut from) = (first, if dice.below(2) == 0 { a } else { b });
        while home[m].is_none() {
            home[m] = Some(from);
            let to = if pairs[m].0 == from { pairs[m].1 } else { pairs[m].0 };
            // Visitors in this match, they are at home in its partner.
            let couple = &at[&(to, from / 12)];
            m = if couple[0] == m { couple[1] } else { couple[0] };
            from = to;
        }
    }
    Some(pairs.iter().zip(home).map(|(&(a, b), h)| if h == Some(a) { (a, b) } else { (b, a) }).collect())
}

/// Splits matches in which every club hosts and visits `days / 2` times into matchdays, each
/// couple of which gives every club one of each.
///
/// Clubs as hosts on one side and as visitors on the other make a regular graph, which always
/// splits into perfect matchings (König). A matching sends every club to the one it hosts, so
/// it falls into cycles of clubs; where every cycle is even its matches go to the two days in
/// turn. About one random matching in eight has only even cycles, so the search draws again.
fn order(matches: &[(usize, usize)], days: usize, dice: &mut Dice) -> Vec<Vec<(usize, usize)>> {
    loop {
        let mut left = [0_u64; FIELD];
        for &(h, a) in matches {
            left[h] |= 1 << a;
        }
        let mut rounds = Vec::new();
        for _ in 0..days / 2 {
            let found = (0..60).find_map(|_| matching(&left, dice).filter(even));
            let Some(round) = found else { break };
            for (h, &a) in round.iter().enumerate() {
                left[h] &= !(1 << a);
            }
            rounds.push(round);
        }
        if rounds.len() < days / 2 {
            continue;
        }
        dice.shuffle(&mut rounds);
        return rounds
            .iter()
            .flat_map(|round| {
                let mut pair = [Vec::with_capacity(FIELD / 2), Vec::with_capacity(FIELD / 2)];
                let mut seen = 0_u64;
                for start in 0..FIELD {
                    let (mut club, mut day) = (start, 0);
                    if seen >> start & 1 == 0 {
                        day = dice.below(2);
                    }
                    while seen >> club & 1 == 0 {
                        seen |= 1 << club;
                        pair[day].push((club, round[club]));
                        club = round[club];
                        day = 1 - day;
                    }
                }
                pair
            })
            .collect();
    }
}

/// A random perfect matching of hosts to visitors.
fn matching(left: &[u64; FIELD], dice: &mut Dice) -> Option<[usize; FIELD]> {
    let mut hosts: [usize; FIELD] = std::array::from_fn(|i| i);
    dice.shuffle(&mut hosts);
    let mut host_of = [usize::MAX; FIELD];
    // Whom each host tries first.
    let turn: [u32; FIELD] = std::array::from_fn(|_| dice.below(FIELD) as u32);
    fn place(h: usize, left: &[u64; FIELD], turn: &[u32; FIELD], host_of: &mut [usize; FIELD], tried: &mut u64) -> bool {
        const ALL: u64 = (1 << FIELD) - 1;
        let t = turn[h];
        // The candidates from number t on, then the rest: a rotation of the 36 bits.
        let mut mask = (left[h] >> t | left[h] << (FIELD as u32 - t)) & ALL;
        while mask > 0 {
            let a = (mask.trailing_zeros() + t) as usize % FIELD;
            mask &= mask - 1;
            if *tried >> a & 1 == 1 {
                continue;
            }
            *tried |= 1 << a;
            if host_of[a] == usize::MAX || place(host_of[a], left, turn, host_of, tried) {
                host_of[a] = h;
                return true;
            }
        }
        false
    }
    for h in hosts {
        if !place(h, left, &turn, &mut host_of, &mut 0) {
            return None;
        }
    }
    let mut round = [0; FIELD];
    for (a, &h) in host_of.iter().enumerate() {
        round[h] = a;
    }
    Some(round)
}

fn even(round: &[usize; FIELD]) -> bool {
    let mut seen = 0_u64;
    (0..FIELD).all(|start| {
        let (mut club, mut length) = (start, 0);
        while seen >> club & 1 == 0 {
            seen |= 1 << club;
            club = round[club];
            length += 1;
        }
        length % 2 == 0
    })
}

/// Draws a league phase. `clubs` are the 36 in pot order (seeding order, with the Champions
/// League's holder first), and `pots` is four, or six for the Conference League.
pub(crate) fn league_phase(clubs: &[(TeamId, Association)], pots: usize, stream: Stream) -> LeagueDraw {
    assert_eq!(clubs.len(), FIELD, "a league phase has 36 clubs");
    let countries: Vec<Association> = clubs.iter().map(|c| c.1).collect();
    let mut dice = Dice::new(stream);
    let days = if pots == 6 { 6 } else { 8 };
    for ease in 0..3 {
        let rules = Rules::new(&countries, pots, ease);
        let found = if pots == 6 { one_each(&rules, &mut dice) } else { two_each(&rules, &mut dice) };
        if let Some(matches) = found {
            let matchdays = order(&matches, days, &mut dice)
                .into_iter()
                .map(|day| day.into_iter().map(|(h, a)| (clubs[h].0, clubs[a].0)).collect())
                .collect();
            return LeagueDraw { matchdays, eased: rules.eased() };
        }
    }
    unreachable!("with clubs of one association allowed to meet a draw always exists")
}

/// Pairs seeded with unseeded clubs for a qualifying round, keeping clubs of one association
/// apart if any draw does. Each side is a list of the clubs that may turn up, since a tie of
/// the round before can still be open; `pairs[i]` is whom the i-th seeded side meets.
pub(crate) fn pairs(seeded: &[Vec<Association>], unseeded: &[Vec<Association>], stream: Stream) -> Vec<usize> {
    assert_eq!(seeded.len(), unseeded.len(), "as many seeded as not");
    let n = seeded.len();
    let mut dice = Dice::new(stream);
    let mut order: Vec<usize> = (0..n).collect();
    dice.shuffle(&mut order);
    let mut balls: Vec<usize> = (0..n).collect();
    dice.shuffle(&mut balls);
    let clash = |s: usize, u: usize| seeded[s].iter().any(|a| unseeded[u].contains(a));
    // As it is done with balls: each seeded side in turn takes the first one drawn that may
    // meet it, and if somebody is left with nobody, places move along a chain to let them in.
    let mut taken: Vec<Option<usize>> = vec![None; n];
    fn place(s: usize, balls: &[usize], clash: &dyn Fn(usize, usize) -> bool, taken: &mut [Option<usize>], tried: &mut [bool]) -> bool {
        for free in [true, false] {
            for &u in balls {
                if tried[u] || clash(s, u) || taken[u].is_none() != free {
                    continue;
                }
                tried[u] = true;
                if free || place(taken[u].expect("it is taken"), balls, clash, taken, tried) {
                    taken[u] = Some(s);
                    return true;
                }
            }
        }
        false
    }
    let mut homeless = Vec::new();
    for s in order {
        if !place(s, &balls, &clash, &mut taken, &mut vec![false; n]) {
            homeless.push(s);
        }
    }
    // No draw keeps them all apart: the ones left meet whoever is left.
    for u in balls {
        if taken[u].is_none() {
            taken[u] = homeless.pop();
        }
    }
    let mut result = vec![0; n];
    for (u, s) in taken.into_iter().enumerate() {
        result[s.expect("everyone has an opponent")] = u;
    }
    result
}

/// February's play-offs: the places, 1 for first, of the eight pairs by bracket slot. Slot k
/// is the pair whose winner meets one of 1/2, 3/4, 5/6 or 7/8 (`ROUND_OF_16`). The better
/// place, first here, is at home second.
pub(crate) fn play_offs(stream: Stream) -> [[u8; 2]; 8] {
    // 15/16 v 17/18 for 1 and 2, 13/14 v 19/20 for 3 and 4, 11/12 v 21/22, 9/10 v 23/24.
    std::array::from_fn(|slot| {
        let four = slot as u8 / 2;
        let (high, low) = (15 - 2 * four, 17 + 2 * four);
        let coin = stream.below(u32::from(four), 2) as u8;
        let second = slot as u8 % 2;
        [high + second, low + (second ^ coin)]
    })
}

/// The round of 16: for each of the eight, 1st to 8th, which play-off slot it meets, and the
/// half of the bracket it is in. The two of a couple (1/2, 3/4, 5/6, 7/8) are in different
/// halves.
///
/// In each half the 1/2 side meets the 7/8 side in the quarter-finals, and the 3/4 side the
/// 5/6 side (Annex B). So one coin says who meets whom, and another which half each is in.
pub(crate) fn sixteen(stream: Stream) -> [[u8; 2]; 8] {
    std::array::from_fn(|place| {
        let couple = place as u8 / 2;
        let coin = |k: u32| stream.below(2 * u32::from(couple) + k, 2) as u8;
        [2 * couple + (place as u8 % 2 ^ coin(0)), place as u8 % 2 ^ coin(1)]
    })
}

#[cfg(test)]
mod tests {
    use rayon::prelude::*;

    use super::super::facts::facts;
    use super::super::{Competition, club, data};
    use super::*;
    use crate::rng::WorldRng;

    fn dice_stream(seed: u64) -> Stream {
        WorldRng::new(seed).stream(0xfff0, 0, 0, 0)
    }

    /// Every hard rule: each club's matches, one home and one away against each pot (or its
    /// couple of pots), nobody twice, the associations, and the order of 17.02.
    fn check(clubs: &[(TeamId, Association)], pots: usize, matchdays: &[Vec<(TeamId, TeamId)>], eased: u8) -> Result<(), String> {
        let at = |t: TeamId| clubs.iter().position(|c| c.0 == t).unwrap();
        let size = FIELD / pots;
        // By club: (home, opponent) for each matchday.
        let mut games = vec![Vec::new(); FIELD];
        for (d, day) in matchdays.iter().enumerate() {
            for &(h, a) in day {
                games[at(h)].push((true, at(a)));
                games[at(a)].push((false, at(h)));
            }
            if day.len() != FIELD / 2 || games.iter().any(|g| g.len() != d + 1) {
                return Err(format!("matchday {}", d + 1));
            }
        }
        for (i, g) in games.iter().enumerate() {
            let mut met: Vec<usize> = g.iter().map(|x| x.1).collect();
            met.sort_unstable();
            met.dedup();
            if met.len() != g.len() || met.contains(&i) {
                return Err(format!("{i} meets somebody twice"));
            }
            for p in 0..pots {
                let own = |home: bool, q: usize| g.iter().filter(|x| x.0 == home && x.1 / size == q).count();
                let fair = if pots == 4 { own(true, p) == 1 && own(false, p) == 1 } else {
                    own(true, p) + own(false, p) == 1 && own(true, p) + own(true, p ^ 1) == 1
                };
                if !fair {
                    return Err(format!("{i} and pot {}", p + 1));
                }
            }
            for a in 0..FIELD {
                let from = met.iter().filter(|&&m| clubs[m].1 == clubs[a].1).count();
                let most = if clubs[a].1 == clubs[i].1 { 0 } else { usize::from(FOREIGN) };
                if from > most && eased == 0 {
                    return Err(format!("{i} meets {from} from {}", clubs[a].1.name()));
                }
            }
            let last = g.len() - 1;
            if g[0].0 == g[1].0 || g[last].0 == g[last - 1].0 || g.windows(3).any(|w| w[0].0 == w[1].0 && w[1].0 == w[2].0) {
                return Err(format!("{i}: the order"));
            }
        }
        Ok(())
    }

    /// The field of a competition in 2026/27 in pot order.
    fn field(competition: Competition) -> Vec<(TeamId, Association)> {
        data::league_field(competition).iter().map(|&id| (id, club(id).unwrap().association)).collect()
    }

    /// The fields of 2024/25 and 2025/26, in the order of their final tables: not their pots,
    /// but real mixtures of associations.
    fn old_field(year: i32, competition: Competition) -> Vec<(TeamId, Association)> {
        facts().phases[&year][competition as usize].clubs.iter().map(|c| (*c, facts().country[c])).collect()
    }

    fn pots(competition: Competition) -> usize {
        if competition == Competition::Conference { 6 } else { 4 }
    }

    /// The checker itself: UEFA's own three draws of 2026/27 pass it.
    #[test]
    fn the_real_draws_keep_the_rules() {
        for c in Competition::ALL {
            let mut days = vec![Vec::new(); c.matchdays()];
            for m in data::league_fixtures(c) {
                days[usize::from(m.matchday) - 1].push((m.home, m.away));
            }
            check(&field(c), pots(c), &days, 0).unwrap_or_else(|e| panic!("{}: {e}", c.name()));
        }
    }

    fn many(draws: u64) {
        for c in Competition::ALL {
            for clubs in [field(c), old_field(2024, c), old_field(2025, c)] {
                let eased: Vec<u8> = (0..draws / 3 + 1).into_par_iter().map(|seed| {
                    let draw = league_phase(&clubs, pots(c), dice_stream(seed));
                    check(&clubs, pots(c), &draw.matchdays, draw.eased).unwrap_or_else(|e| panic!("{} {seed}: {e}", c.name()));
                    draw.eased
                }).collect();
                let expected = Rules::new(&clubs.iter().map(|c| c.1).collect::<Vec<_>>(), pots(c), 0).eased();
                assert!(eased.iter().all(|&e| e == expected), "{} gave way to {:?}, not {expected}", c.name(), eased.iter().max());
            }
        }
    }

    #[test]
    fn draws_keep_every_rule() {
        many(300);
    }

    /// Ten thousand of each competition, over the fields of three seasons.
    #[test]
    #[ignore = "ten thousand draws of each kind, under a minute"]
    fn ten_thousand_draws_of_each_competition_keep_every_rule() {
        many(10_000);
    }

    /// Fields a long career can bring: the six countries with up to eight clubs, any pots.
    /// The rules give way only where counting proves that they must (`Rules::new`).
    #[test]
    fn crowded_fields_are_drawn_too() {
        let hard: Vec<(u8, u8)> = (0..600_u64).into_par_iter().map(|seed| {
            let mut dice = Dice::new(dice_stream(seed));
            let six = ["England", "Spain", "Italy", "Germany", "France", "Turkey"].map(|n| Association::named(n).unwrap());
            let mut countries = Vec::new();
            for a in six {
                countries.extend(std::iter::repeat_n(a, 3 + dice.below(if a == six[0] { 6 } else { 4 })));
            }
            let others: Vec<Association> = super::super::associations().filter(|a| !six.contains(a)).collect();
            let mut rest = others.iter().copied().cycle();
            while countries.len() < FIELD {
                countries.extend(rest.next());
            }
            countries.truncate(FIELD);
            // Half of them with the strong ones at the top.
            if seed % 2 == 0 {
                dice.shuffle(&mut countries);
            }
            let clubs: Vec<_> = countries.iter().enumerate().map(|(i, &a)| (TeamId(i as u64), a)).collect();
            let c = if seed % 3 == 0 { 6 } else { 4 };
            let draw = league_phase(&clubs, c, dice_stream(seed + 10_000));
            check(&clubs, c, &draw.matchdays, draw.eased).unwrap();
            (Rules::new(&countries, c, 0).eased(), draw.eased)
        }).collect();
        let count = |f: &dyn Fn(&(u8, u8)) -> bool| hard.iter().filter(|x| f(x)).count();
        println!("must give way {}, gave way beyond that {}", count(&|x| x.0 > 0), count(&|x| x.1 > x.0));
        assert!(count(&|x| x.0 == 0) > 100, "some fields need nothing eased");
        assert!(count(&|x| x.1 > x.0) * 50 <= hard.len(), "at most one in fifty beyond what counting proves");
    }

    /// With no associations in the way every legal draw is alike under a renaming of the clubs
    /// inside a pot, so an even draw has any two clubs of different pots meet with
    /// probability 2/9 and of the same pot 2/8 (1/6 and 1/5 in the Conference League). Over
    /// n = 4,000 draws each of the 630 counts lies within 5.2 standard errors (a normal
    /// passes that once in five million), and their mean square is near 1: counts within a
    /// draw are not independent, but the mean of z² is exact, and 0.85 to 1.15 is far wider
    /// than its scatter, √(2/630) = 0.06.
    #[test]
    fn the_stirred_draw_is_even() {
        let all: Vec<_> = super::super::associations().take(FIELD).enumerate().map(|(i, a)| (TeamId(i as u64), a)).collect();
        for pots in [4, 6] {
            let n = 4_000;
            let count = (0..n).into_par_iter().map(|seed| {
                let mut met = vec![0_u32; FIELD * FIELD];
                for (h, a) in league_phase(&all, pots, dice_stream(seed)).matchdays.into_iter().flatten() {
                    met[(h.0.min(a.0) * 36 + h.0.max(a.0)) as usize] += 1;
                }
                met
            }).reduce(|| vec![0; FIELD * FIELD], |a, b| a.iter().zip(b).map(|(x, y)| x + y).collect());
            let size = FIELD / pots;
            let mut squares = 0.0;
            for i in 0..FIELD {
                for j in i + 1..FIELD {
                    let each = if pots == 4 { 2.0 } else { 1.0 };
                    let p = each / if i / size == j / size { size as f64 - 1.0 } else { size as f64 };
                    let z = (f64::from(count[i * 36 + j]) - n as f64 * p) / (n as f64 * p * (1.0 - p)).sqrt();
                    assert!(z.abs() < 5.2, "{i} and {j}: {z}");
                    squares += z * z / 630.0;
                }
            }
            assert!((0.85..1.15).contains(&squares), "{pots} pots: {squares}");
        }
    }

    /// How often each pair meets where associations are in the way. Run it again with another
    /// `STIR` to see whether that is enough.
    #[test]
    #[ignore = "a measurement"]
    fn diag_how_even_the_real_draw_is() {
        for c in Competition::ALL {
            let clubs = field(c);
            let n = 20_000_u64;
            let count = |from: u64| -> Vec<f64> {
                (0..n).into_par_iter().map(|seed| {
                    let mut met = vec![0.0; FIELD * FIELD];
                    let at = |t: TeamId| clubs.iter().position(|c| c.0 == t).unwrap();
                    for (h, a) in league_phase(&clubs, pots(c), dice_stream(from + seed)).matchdays.into_iter().flatten() {
                        let (h, a) = (at(h), at(a));
                        met[h.min(a) * 36 + h.max(a)] += 1.0 / n as f64;
                    }
                    met
                }).reduce(|| vec![0.0; FIELD * FIELD], |a, b| a.iter().zip(b).map(|(x, y)| x + y).collect())
            };
            let seen: Vec<f64> = count(0).into_iter().filter(|&p| p > 0.0).collect();
            let (low, high) = seen.iter().fold((1.0_f64, 0.0_f64), |(l, h), &p| (l.min(p), h.max(p)));
            println!("{}: {} pairs can meet, each in {:.1}% to {:.1}% of draws", c.name(), seen.len(), 100.0 * low, 100.0 * high);
        }
    }

    /// Qualifying pairs keep associations apart as far as any draw can: against every way to
    /// pair five with five, on small random cases.
    #[test]
    fn pairs_keep_as_many_apart_as_can_be() {
        let some: Vec<Association> = super::super::associations().take(4).collect();
        let mut forced = 0;
        for seed in 0..400 {
            let mut dice = Dice::new(dice_stream(seed));
            let n = 5_usize;
            let mut side = || -> Vec<Vec<Association>> {
                (0..n).map(|_| (0..1 + dice.below(2)).map(|_| some[dice.below(4)]).collect()).collect()
            };
            let (seeded, unseeded) = (side(), side());
            let clash = |s: usize, u: usize| usize::from(seeded[s].iter().any(|a| unseeded[u].contains(a)));
            let mut best = usize::MAX;
            for code in 0..n.pow(n as u32) {
                let way: Vec<usize> = (0..n).map(|i| code / n.pow(i as u32) % n).collect();
                if (0..n).all(|u| way.contains(&u)) {
                    best = best.min((0..n).map(|s| clash(s, way[s])).sum());
                }
            }
            let ours = pairs(&seeded, &unseeded, dice_stream(seed + 1_000));
            assert!((0..n).all(|u| ours.contains(&u)));
            assert_eq!((0..n).map(|s| clash(s, ours[s])).sum::<usize>(), best);
            forced += usize::from(best > 0);
        }
        assert!(forced > 20 && forced < 380, "{forced}");
    }

    /// The bracket of 19.02, 19.03 and Annex B, over all its draws.
    #[test]
    fn the_bracket_is_annex_b() {
        for seed in 0..200 {
            let offs = play_offs(dice_stream(seed));
            let want = [[15, 16, 17, 18], [13, 14, 19, 20], [11, 12, 21, 22], [9, 10, 23, 24]];
            for (four, places) in want.into_iter().enumerate() {
                let mut got = [offs[2 * four], offs[2 * four + 1]].concat();
                assert!(got[0] < got[1] && got[2] < got[3], "the better place first");
                assert!(got[0] <= places[1] && got[2] <= places[1]);
                got.sort_unstable();
                assert_eq!(got, places);
            }
            let draw = sixteen(dice_stream(seed));
            for couple in 0..4 {
                let (a, b) = (draw[2 * couple], draw[2 * couple + 1]);
                assert_eq!([a[0].min(b[0]), a[0].max(b[0])], [2 * couple as u8, 2 * couple as u8 + 1]);
                assert_eq!(a[1] + b[1], 1, "one in each half");
            }
        }
    }
}
