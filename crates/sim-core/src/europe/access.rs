//! Who gets in, where, and why (rules/uefa.md, "Who gets in").
//!
//! Each association has places by its rank, given to its league and cup. Then three things
//! move clubs about: the holders of the three titles, the two European Performance Spots, and
//! whatever is left empty. The later rounds have fixed sizes, and two clubs in a round make
//! one in the next, so moving k clubs up from Q1 to Q2 adds k entrants and takes k/2 winners
//! away. If Q2 needs W winners and Q1 has D clubs, then k = 2W − D (`balance`): D − k = 2(D − W)
//! is even, whatever is missing, so a list balances whenever Q1 has at least W clubs. That
//! rule alone gives the real lists of 2024/25, 2025/26 and 2026/27 club for club.

use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use super::abroad::Domestic;
use super::{Association, Competition, Round};
use crate::TeamId;

/// One round of one path. The league path of the Champions League and the main path of the
/// other two are `champions: false`, and so are the Europa League's play-offs and every
/// league phase.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct Stage {
    pub competition: Competition,
    pub champions: bool,
    pub round: Round,
}

impl Stage {
    pub(super) const fn new(competition: Competition, champions: bool, round: Round) -> Self {
        Self { competition, champions, round }
    }

    /// Its name in access-list.json: "ucl.league_path.Q3".
    pub(super) fn from_key(key: &str) -> Option<Self> {
        let mut parts = key.split('.');
        let first = parts.next()?;
        let competition = Competition::ALL.into_iter().find(|c| c.key() == first)?;
        let champions = key.contains("champions_path");
        Some(Self { competition, champions, round: Round::from_key(parts.next_back()?)? })
    }

    /// Where a club that loses here goes on, if anywhere (15.03).
    pub fn drops_to(self) -> Option<Self> {
        use Competition::{Champions, Conference, Europa};
        use Round::{League, PlayOff, Q1, Q2, Q3};
        Some(match (self.competition, self.champions, self.round) {
            (Champions, true, Q1) => Self::new(Conference, true, Q2),
            (Champions, true, Q2) => Self::new(Europa, true, Q3),
            (Champions, true, Q3) => Self::new(Europa, false, PlayOff),
            (Champions, false, Q2) => Self::new(Europa, false, Q3),
            (Champions, false, Q3) | (Champions, _, PlayOff) => Self::new(Europa, false, League),
            (Europa, true, Q3) => Self::new(Conference, true, PlayOff),
            (Europa, false, Q1) => Self::new(Conference, false, Q2),
            (Europa, false, Q2) => Self::new(Conference, false, Q3),
            (Europa, false, Q3) => Self::new(Conference, false, PlayOff),
            (Europa, false, PlayOff) => Self::new(Conference, false, League),
            _ => return None,
        })
    }

    /// Where a club that wins here goes on, up to the league phase.
    pub fn leads_to(self) -> Option<Self> {
        let round = match self.round {
            Round::Q1 => Round::Q2,
            Round::Q2 => Round::Q3,
            Round::Q3 => Round::PlayOff,
            Round::PlayOff => Round::League,
            _ => return None,
        };
        // The Europa League's two paths meet in its play-offs, the others' in the league phase.
        let champions = self.champions
            && round != Round::League
            && !(self.competition == Competition::Europa && round == Round::PlayOff);
        Some(Self { competition: self.competition, champions, round })
    }
}

/// How a club earned its place.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Place {
    /// Its place in the league, 1 for the champion.
    League(u8),
    Cup,
    LeagueCup,
    /// Its association's play-off for the last place (only in 2026/27, as it was).
    PlayOff,
    /// It holds this title.
    Holder(Competition),
    /// A European Performance Spot, from this place in the league.
    Spot(u8),
}

/// One club's way in.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Entry {
    pub club: TeamId,
    pub association: Association,
    pub stage: Stage,
    pub place: Place,
    /// Where it would have started, had nobody left a gap ahead of it.
    pub moved_from: Option<Stage>,
    /// Its place is the one kept for the cup winner, whoever has it.
    cup_slot: bool,
}

impl fmt::Display for Entry {
    /// "4th in the league, moved up from the third qualifying round".
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let nth = |n: u8| match n {
            1 => "1st".to_owned(),
            2 => "2nd".to_owned(),
            3 => "3rd".to_owned(),
            _ => format!("{n}th"),
        };
        match self.place {
            Place::League(1) => write!(f, "champions")?,
            Place::League(n) => write!(f, "{} in the league", nth(n))?,
            Place::Cup => write!(f, "cup winners")?,
            Place::LeagueCup => write!(f, "league cup winners")?,
            Place::PlayOff => write!(f, "winners of the play-off at home")?,
            Place::Holder(c) => write!(f, "{} holders", c.name())?,
            Place::Spot(n) => write!(f, "{} in the league, on a European Performance Spot", nth(n))?,
        }
        if let Some(from) = self.moved_from {
            let round = match from.round {
                Round::Q1 => "first qualifying round",
                Round::Q2 => "second qualifying round",
                Round::Q3 => "third qualifying round",
                _ => "play-offs",
            };
            let up = if from.round < self.stage.round || from.competition > self.stage.competition { "up" } else { "back" };
            write!(f, ", moved {up} from the {}'s {round}", from.competition.name())?;
        }
        Ok(())
    }
}

/// The clubs of a season, each once.
#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Field {
    pub entries: Vec<Entry>,
    /// Losers of the champions path's first round who go straight to the Conference League's
    /// third.
    pub byes: usize,
}

/// What the summer before a season decided.
pub struct Summer<'a> {
    /// Associations by the table this list is drawn on, all 55 (`Ledger::access_ranking`).
    pub ranking: &'a [Association],
    pub domestic: &'a BTreeMap<Association, Domestic>,
    /// The holders of the three titles and their associations.
    pub holders: [(TeamId, Association); 3],
    pub spots: [Association; 2],
    /// A club's five-year figure.
    pub coefficient: &'a dyn Fn(TeamId, Association) -> i64,
}

use Competition::{Champions, Conference, Europa};
const LEAGUE: [Stage; 3] = [
    Stage::new(Champions, false, Round::League),
    Stage::new(Europa, false, Round::League),
    Stage::new(Conference, false, Round::League),
];

/// The usual places of the association ranked `rank` (Liechtenstein left out of the count):
/// the Champions League's by league place, then the Europa League's and the Conference
/// League's. Without a cup in the way the first Europa League place is the cup winner's, or
/// where there is none the first in the Conference League (access-list.json, "default").
fn quota(rank: usize) -> [Vec<Stage>; 3] {
    use Round::{PlayOff, Q1, Q2, Q3};
    let ucl = |champion: Round, second: Option<Round>| {
        let first = Stage::new(Champions, champion != Round::League, champion);
        [Some(first), second.map(|r| Stage::new(Champions, false, r))].into_iter().flatten().collect::<Vec<_>>()
    };
    let uel = |rounds: &[Round]| rounds.iter().map(|&r| Stage::new(Europa, false, r)).collect::<Vec<_>>();
    let uecl = |rounds: &[Round]| rounds.iter().map(|&r| Stage::new(Conference, false, r)).collect::<Vec<_>>();
    let lp = LEAGUE[0];
    let q3 = Stage::new(Champions, false, Q3);
    match rank {
        1..=4 => [vec![lp; 4], vec![LEAGUE[1]; 2], uecl(&[PlayOff])],
        5 => [vec![lp, lp, lp, q3], vec![LEAGUE[1]; 2], uecl(&[PlayOff])],
        6 => [vec![lp, lp, q3], uel(&[Round::League, Q2]), uecl(&[Q2])],
        7 => [vec![lp, q3], uel(&[Round::League, Q2]), uecl(&[Q2])],
        8..=9 => [vec![lp, q3], uel(&[PlayOff, Q2]), uecl(&[Q2])],
        10 => [ucl(Round::League, Some(Q2)), uel(&[PlayOff, Q2]), uecl(&[Q2])],
        11..=12 => [ucl(PlayOff, Some(Q2)), uel(&[PlayOff, Q2]), uecl(&[Q2])],
        13..=14 => [ucl(PlayOff, Some(Q2)), uel(&[Q3]), uecl(&[Q2, Q2])],
        15 => [ucl(Q2, Some(Q2)), uel(&[Q3]), uecl(&[Q2, Q2])],
        16..=22 => [ucl(Q2, None), uel(&[Q1]), uecl(&[Q2, Q2])],
        23..=29 => [ucl(Q1, None), uel(&[Q1]), uecl(&[Q2, Q2])],
        30..=33 => [ucl(Q1, None), uel(&[Q1]), uecl(&[Q2, Q1])],
        34..=37 => [ucl(Q1, None), vec![], uecl(&[Q2, Q1, Q1])],
        38..=49 => [ucl(Q1, None), vec![], uecl(&[Q1, Q1, Q1])],
        _ => [ucl(Q1, None), vec![], uecl(&[Q1, Q1])],
    }
}

/// Clubs that must enter a round directly for the later ones to come out at their size
/// (`balance` sees to the first two).
const DIRECT: [(Stage, usize); 5] = [
    // 25 by the default list, two holders and two Performance Spots.
    (LEAGUE[0], 29),
    (Stage::new(Champions, true, Round::PlayOff), 4),
    // Twelve by the list and the Conference League's holder.
    (LEAGUE[1], 13),
    (Stage::new(Europa, false, Round::PlayOff), 5),
    (Stage::new(Conference, false, Round::PlayOff), 5),
];

struct Builder<'a> {
    summer: &'a Summer<'a>,
    entries: Vec<Entry>,
    entered: BTreeSet<TeamId>,
    /// Titles whose place in a league phase its holder does not need.
    spare: [bool; 3],
}

impl Builder<'_> {
    fn enter(&mut self, club: TeamId, association: Association, stage: Stage, place: Place, cup_slot: bool) {
        assert!(self.entered.insert(club), "{club:?} enters twice");
        self.entries.push(Entry { club, association, stage, place, moved_from: None, cup_slot });
    }

    fn association(&mut self, association: Association, places: [Vec<Stage>; 3], domestic: &Domestic) {
        let [(ucl_holder, _), (uel_holder, _), (uecl_holder, _)] = self.summer.holders;
        let [champions, europa, conference] = places;
        let title = |club: TeamId| {
            if club == ucl_holder { Some(Champions) } else if club == uel_holder { Some(Europa) } else { None }
        };
        let league = |i: usize| Place::League(i as u8 + 1);
        // The Champions League, by league place.
        let mut slots = champions.into_iter().peekable();
        let mut spot = self.summer.spots.contains(&association);
        for (i, &club) in domestic.league.iter().enumerate() {
            let next = slots.peek().copied();
            if next.is_none() && !spot {
                break;
            }
            if let Some(held) = title(club) {
                slots.next();
                // In by its league, the title's place is spare. With a place in qualifying it
                // goes in on the title, and its association loses the other.
                if next == Some(LEAGUE[0]) {
                    self.spare[held as usize] = true;
                    self.enter(club, association, LEAGUE[0], league(i), false);
                } else {
                    self.enter(club, association, LEAGUE[0], Place::Holder(held), false);
                }
            } else if spot && next != Some(LEAGUE[0]) {
                spot = false;
                self.enter(club, association, LEAGUE[0], Place::Spot(i as u8 + 1), false);
                // Only a champion may have a champion's place: it stays empty. Any other goes
                // to the next club down.
                if next.is_some_and(|s| s.champions) {
                    slots.next();
                }
            } else {
                self.enter(club, association, slots.next().expect("it was there"), league(i), false);
            }
        }
        // A holder that did not come so high may still have earned a lower place at home. That
        // is lost once, wherever it was (3.03).
        let lost = Cell::new(false);
        let mut open = Vec::new();
        let has_cup = !europa.is_empty();
        let by_cup = |this: &mut Self, slot: Stage, winner: Option<TeamId>, place: Place, passed: &mut Vec<(Stage, bool)>| {
            let cup_slot = place == Place::Cup;
            match winner {
                Some(club) if title(club).is_some() && !this.entered.contains(&club) => lost.set(true),
                Some(club) if !this.entered.contains(&club) => {
                    if club == uecl_holder && slot != LEAGUE[1] {
                        this.enter(club, association, LEAGUE[1], Place::Holder(Conference), false);
                    } else {
                        this.enter(club, association, slot, place, cup_slot);
                    }
                }
                // Already in, or no cup: the place passes to the league.
                _ => passed.push((slot, cup_slot)),
            }
        };
        let mut europa = europa.into_iter();
        if let Some(slot) = europa.next() {
            by_cup(self, slot, domestic.cup, Place::Cup, &mut open);
        }
        open.extend(europa.map(|s| (s, false)));
        self.by_league(association, domestic, &title, std::mem::take(&mut open), &lost);
        let mut conference = conference.into_iter();
        if !has_cup {
            if let Some(slot) = conference.next() {
                by_cup(self, slot, domestic.cup, Place::Cup, &mut open);
            }
        } else if domestic.league_cup.is_some() {
            if let Some(slot) = conference.next() {
                by_cup(self, slot, domestic.league_cup, Place::LeagueCup, &mut open);
            }
        }
        open.extend(conference.map(|s| (s, false)));
        self.by_league(association, domestic, &title, open, &lost);
    }

    /// Gives these places to the best league finishers not in yet.
    fn by_league(&mut self, association: Association, domestic: &Domestic, title: &dyn Fn(TeamId) -> Option<Competition>, slots: Vec<(Stage, bool)>, lost: &Cell<bool>) {
        let uecl_holder = self.summer.holders[2].0;
        let mut slots = slots.into_iter();
        for (i, &club) in domestic.league.iter().enumerate() {
            if self.entered.contains(&club) || slots.len() == 0 {
                continue;
            }
            if title(club).is_some() {
                // The place it earned here goes with it.
                if !lost.replace(true) {
                    slots.next();
                }
                continue;
            }
            let (slot, cup_slot) = slots.next().expect("there is one");
            if club == uecl_holder && slot != LEAGUE[1] {
                self.enter(club, association, LEAGUE[1], Place::Holder(Conference), false);
            } else {
                self.enter(club, association, slot, Place::League(i as u8 + 1), cup_slot);
            }
        }
    }

    fn count(&self, stage: Stage) -> usize {
        self.entries.iter().filter(|e| e.stage == stage).count()
    }

    fn rank(&self, entry: &Entry) -> usize {
        self.summer.ranking.iter().position(|&a| a == entry.association).expect("every association is ranked")
    }

    /// The entrants of these rounds in the order they move up: by club coefficient, or cup
    /// places first and then by association.
    fn line(&self, by_coefficient: bool, of: impl Fn(&Entry) -> bool) -> Vec<usize> {
        let mut line: Vec<usize> = (0..self.entries.len()).filter(|&i| of(&self.entries[i])).collect();
        line.sort_by_key(|&i| {
            let e = &self.entries[i];
            let figure = if by_coefficient { -(self.summer.coefficient)(e.club, e.association) } else { 0 };
            // A lower league place stands behind a better one of the same association.
            (figure, !by_coefficient && !e.cup_slot, self.rank(e), i)
        });
        line
    }

    fn move_to(&mut self, entry: usize, stage: Stage) {
        let e = &mut self.entries[entry];
        e.moved_from = e.moved_from.or(Some(e.stage)).filter(|&from| from != stage);
        e.stage = stage;
    }

    /// Fills `stage` up to `size` from the nearest earlier round of its path with anyone in
    /// it.
    fn fill(&mut self, stage: Stage, size: usize, by_coefficient: bool) {
        while self.count(stage) < size {
            let from = Round::QUALIFYING
                .into_iter()
                .rev()
                .filter(|&r| r < stage.round)
                .map(|round| Stage { round, ..stage })
                .find(|&s| self.count(s) > 0)
                .expect("some earlier round has a club");
            let first = self.line(by_coefficient, |e| e.stage == from)[0];
            self.move_to(first, stage);
        }
    }

    /// Moves clubs between the first round of a path and the second until its second is
    /// `size` clubs, `coming` of whom arrive from elsewhere (see the head of this file).
    fn balance(&mut self, first: Stage, second: Stage, size: usize, coming: usize, by_coefficient: bool) {
        let winners = size - coming - self.count(second);
        let clubs = self.count(first);
        assert!(clubs >= winners, "{first:?} has {clubs} clubs for {winners} winners");
        if 2 * winners >= clubs {
            for i in self.line(by_coefficient, |e| e.stage == first).into_iter().take(2 * winners - clubs) {
                self.move_to(i, second);
            }
        } else {
            for i in self.line(by_coefficient, |e| e.stage == second).into_iter().rev().take(clubs - 2 * winners) {
                self.move_to(i, first);
            }
        }
    }
}

/// The access list of a season.
pub fn field(summer: &Summer) -> Field {
    use Round::{PlayOff, Q1, Q2, Q3};
    let mut b = Builder { summer, entries: Vec::new(), entered: BTreeSet::new(), spare: [false; 3] };
    let mut rank = 0;
    for &association in summer.ranking {
        let places = if association == Association::liechtenstein() {
            // No league of its own, so only a cup winner, in the round its rank gives one.
            let round = if (34..=37).contains(&(rank + 1)) || rank < 33 { Q2 } else { Q1 };
            [vec![], vec![], vec![Stage::new(Conference, false, round)]]
        } else {
            rank += 1;
            quota(rank)
        };
        // Russia is banned but keeps its rank, so its places stand empty.
        if association == Association::russia() {
            continue;
        }
        if let Some(domestic) = summer.domestic.get(&association) {
            b.association(association, places, domestic);
        }
    }
    for (i, (club, association)) in summer.holders.into_iter().enumerate() {
        if !b.entered.contains(&club) {
            let place = Place::Holder(Competition::ALL[i]);
            b.enter(club, association, LEAGUE[usize::from(i == 2)], place, false);
        } else if i == 2 {
            // In the league phase already, or in the Champions League.
            let by_title = b.entries.iter().any(|e| e.club == club && matches!(e.place, Place::Holder(_)));
            b.spare[2] |= !by_title;
        }
    }
    let path = |c: Competition, champions: bool, r: Round| Stage::new(c, champions, r);
    // First the places empty for want of a club, Russia's among them: they go to the clubs of
    // the highest associations (3.06). Then those the holders do not need, by coefficient: the
    // Champions League holder's to the best champion, the Europa League holder's to the best
    // club in either path, and the gaps those leave to the next (3.04). In that order the
    // lists of 2024/25 and 2025/26 come out, and not the other way about (D).
    let level = |b: &mut Builder, by_coefficient: bool| {
        b.fill(LEAGUE[0], DIRECT[0].1 - [0, 1].iter().filter(|&&t| b.spare[t]).count(), false);
        b.fill(path(Champions, true, PlayOff), DIRECT[1].1, by_coefficient);
        b.balance(path(Champions, true, Q1), path(Champions, true, Q2), 24, 0, by_coefficient);
        b.balance(path(Champions, false, Q2), path(Champions, false, Q3), 8, 0, by_coefficient);
    };
    level(&mut b, false);
    for (title, champions_only) in [(0, true), (1, false)] {
        if std::mem::take(&mut b.spare[title]) {
            let line = b.line(true, |e| {
                e.stage.competition == Champions && e.stage.round.is_qualifying() && (e.stage.champions || !champions_only)
            });
            b.move_to(line[0], LEAGUE[0]);
        }
    }
    level(&mut b, true);
    // The Conference League holder's spare place goes to the best coefficient among the
    // Europa League's cup places, and one out of its first round is replaced by the best cup
    // place of the Conference League. So it went in 2025/26, to Dinamo Zagreb and to HJK (D).
    if b.spare[2] {
        let line = b.line(true, |e| e.stage.competition == Europa && e.stage.round.is_qualifying() && e.cup_slot);
        if let Some(&first) = line.first() {
            let from = b.entries[first].stage;
            b.move_to(first, LEAGUE[1]);
            if from.round == Q1 {
                let next = b.line(false, |e| e.stage.competition == Conference && e.cup_slot)[0];
                b.move_to(next, from);
            }
        }
    }
    b.fill(LEAGUE[1], DIRECT[2].1, false);
    b.fill(path(Europa, false, PlayOff), DIRECT[3].1, false);
    // Q3 has 14 clubs: its entrants, those out of the league path's Q2, and winners of Q2.
    let dropped = b.count(path(Champions, false, Q2)) / 2;
    let through = 14 - b.count(path(Europa, false, Q3)) - dropped;
    b.balance(path(Europa, false, Q1), path(Europa, false, Q2), 2 * through, 0, false);
    b.fill(path(Conference, false, PlayOff), DIRECT[4].1, false);
    // Q3 has 52: those out of the Europa League's Q2 and winners of Q2.
    let dropped = b.count(path(Europa, false, Q1)) / 2;
    b.balance(path(Conference, false, Q1), path(Conference, false, Q2), 2 * (52 - through), dropped, false);
    // Of the L clubs out of the champions path's Q1 enough skip a round that four ties are
    // left in the next but one: b + (L − b) / 2 = 8.
    let out = b.count(path(Champions, true, Q1)) / 2;
    let byes = 16_usize.checked_sub(out).expect("Q1 has at most 32 clubs");
    let mut entries = b.entries;
    entries.sort_by_key(|e| e.stage);
    Field { entries, byes }
}

/// The clubs of 2026/27 as they really came in.
pub fn opening() -> Field {
    let past = super::data::opening();
    let mut entries: Vec<Entry> = past
        .entrants
        .iter()
        .map(|(&club, e)| {
            let stage = Stage::from_key(&e.round).expect("a round of access-list.json");
            let place = match (e.how.as_str(), e.also.as_deref()) {
                ("CW", _) => Place::Cup,
                ("LC", _) => Place::LeagueCup,
                ("PW", _) => Place::PlayOff,
                ("holder", _) => Place::Holder(if stage == LEAGUE[0] { Europa } else { Conference }),
                (how, also) => {
                    let n = if how == "CH" { 1 } else { how[1..].parse().expect("N2 on") };
                    if also == Some("EPS") { Place::Spot(n) } else { Place::League(n) }
                }
            };
            let association = super::club(club).expect("it is in the pools").association;
            Entry { club, association, stage, place, moved_from: None, cup_slot: false }
        })
        .collect();
    entries.sort_by_key(|e| (e.stage, e.club));
    Field { entries, byes: past.byes.len() }
}

#[cfg(test)]
mod tests {
    use super::super::abroad::{domestic, offset};
    use super::super::coefficients::Ledger;
    use super::super::facts::facts;
    use super::super::draw::Dice;
    use super::super::{associations, clubs_of};
    use super::*;
    use crate::rng::WorldRng;

    /// `quota` against the list in access-list.json.
    #[test]
    fn the_quotas_are_the_published_ones() {
        let file: serde_json::Value =
            serde_json::from_str(include_str!("../../../../data/uefa/access-list.json")).unwrap();
        let mut seen = 0;
        for row in file["default"]["quotas"].as_array().unwrap() {
            let ranks = row["ranks"].as_str().unwrap();
            if ranks == "Liechtenstein" {
                continue;
            }
            let ends: Vec<usize> = ranks.split('-').map(|r| r.parse().unwrap()).collect();
            for rank in ends[0]..=*ends.last().unwrap() {
                let got = quota(rank);
                for (competition, stages) in Competition::ALL.into_iter().zip(got) {
                    let mut want: BTreeMap<String, usize> = BTreeMap::new();
                    for (round, n) in row[competition.key()].as_object().unwrap() {
                        let round = round.trim_end_matches(" champions").to_owned();
                        *want.entry(round).or_default() += n.as_u64().unwrap() as usize;
                    }
                    let mut have: BTreeMap<String, usize> = BTreeMap::new();
                    for s in &stages {
                        *have.entry(if s.round == Round::League { "LP".into() } else { s.round.key().into() }).or_default() += 1;
                    }
                    assert_eq!(have, want, "{rank} {}", competition.name());
                }
                seen += 1;
            }
        }
        assert_eq!(seen, 54);
        // 25 of the Champions League's places, as rules/uefa.md counts them.
        let lp = (1..=54).flat_map(|r| quota(r)[0].clone()).filter(|s| *s == LEAGUE[0]).count();
        assert_eq!(lp, 25);
    }

    /// Every round's clubs, from the entries on: what comes in is what goes on.
    fn sizes(field: &Field) -> BTreeMap<Stage, usize> {
        let mut sizes: BTreeMap<Stage, usize> = BTreeMap::new();
        for e in &field.entries {
            *sizes.entry(e.stage).or_default() += 1;
        }
        for competition in Competition::ALL {
            for champions in [true, false] {
                for round in Round::QUALIFYING {
                    let stage = Stage { competition, champions, round };
                    let Some(&n) = sizes.get(&stage) else { continue };
                    assert_eq!(n % 2, 0, "{stage:?} has {n} clubs");
                    let mut down = n / 2;
                    if (competition, champions, round) == (Champions, true, Round::Q1) {
                        down -= field.byes;
                        *sizes.entry(Stage::new(Conference, true, Round::Q3)).or_default() += field.byes;
                    }
                    *sizes.entry(stage.leads_to().unwrap()).or_default() += n / 2;
                    if let Some(to) = stage.drops_to() {
                        *sizes.entry(to).or_default() += down;
                    }
                }
            }
        }
        sizes
    }

    /// The rounds that have the same size every season.
    fn fixed(sizes: &BTreeMap<Stage, usize>) {
        for (key, n) in [
            ("ucl.champions_path.Q2", 24), ("ucl.champions_path.Q3", 12), ("ucl.champions_path.PO", 10),
            ("ucl.league_path.Q3", 8), ("ucl.league_path.PO", 4), ("ucl.league_phase", 36),
            ("uel.champions_path.Q3", 12), ("uel.main_path.Q3", 14), ("uel.play_offs.PO", 24), ("uel.league_phase", 36),
            ("uecl.champions_path.Q3", 8), ("uecl.champions_path.PO", 10), ("uecl.main_path.Q3", 52),
            ("uecl.main_path.PO", 38), ("uecl.league_phase", 36),
        ] {
            assert_eq!(sizes[&Stage::from_key(key).unwrap()], n, "{key}");
        }
    }

    /// The lists of 2024/25, 2025/26 and 2026/27 as they were, club for club: 709 clubs, each
    /// in its real first round, from nothing but the league places, the cup winners, the
    /// holders and the coefficients.
    #[test]
    fn the_three_real_lists_come_out_club_for_club() {
        let facts = facts();
        let ledger = Ledger::opening();
        for (year, titles) in [
            (2024, ["Real Madrid", "Atalanta", "Olympiacos"]),
            (2025, ["Paris Saint-Germain", "Tottenham Hotspur", "Chelsea"]),
            (2026, ["Paris Saint-Germain", "Aston Villa", "Crystal Palace"]),
        ] {
            let mut leagues: BTreeMap<Association, Vec<(u8, TeamId)>> = BTreeMap::new();
            let mut cups: BTreeMap<Association, TeamId> = BTreeMap::new();
            for e in &facts.entries[&year] {
                let place = match e.how.as_str() {
                    "CH" => 1,
                    // Won the play-off for the last place.
                    "PW" => 90,
                    "CW" => {
                        cups.insert(facts.country[&e.club], e.club);
                        99
                    }
                    // Tottenham came 17th and Palace low too; Olympiacos were 3rd, with a
                    // place of their own that Greece lost.
                    "holder" if year == 2024 => 3,
                    "holder" => 99,
                    n => n[1..].parse().unwrap(),
                };
                leagues.entry(facts.country[&e.club]).or_default().push((place, e.club));
            }
            let domestic: BTreeMap<Association, Domestic> = leagues.into_iter().map(|(a, mut clubs)| {
                clubs.sort();
                // Gaps in the places are clubs that could not enter. With no cup winner named
                // the champion or another club already in had won it.
                let cup = cups.get(&a).copied().or(Some(clubs[0].1));
                (a, Domestic { league: clubs.into_iter().map(|c| c.1).collect(), cup, league_cup: None })
            }).collect();
            let holders = titles.map(|t| (facts.names[t], facts.country[&facts.names[t]]));
            let got = field(&Summer {
                ranking: &facts.rankings[&year], domestic: &domestic, holders,
                spots: ledger.performance_spots(year),
                coefficient: &|club, association| {
                    let real = facts.seeding.get(&(year, club)).copied();
                    real.unwrap_or_else(|| ledger.club_five(club, association, year))
                },
            });
            fixed(&sizes(&got));
            assert_eq!(got.byes, facts.byes[&year].len(), "byes in {year}");
            let mut wrong = Vec::new();
            for e in &facts.entries[&year] {
                let real = Stage::from_key(&e.round).unwrap();
                let ours = got.entries.iter().find(|g| g.club == e.club).map(|g| g.stage);
                if ours != Some(real) {
                    let name = facts.names.iter().find(|n| *n.1 == e.club).unwrap().0;
                    wrong.push((name.as_str(), real, ours));
                }
            }
            assert_eq!(got.entries.len(), facts.entries[&year].len(), "{year}");
            // UEFA moved Crystal Palace down in 2025 for sharing an owner with Lyon, and
            // Nottingham Forest took their place: a ruling, not the list.
            let expected: &[&str] = if year == 2025 { &["Crystal Palace", "Nottingham Forest"] } else { &[] };
            let names: Vec<&str> = wrong.iter().map(|w| w.0).collect();
            assert!(names.iter().all(|n| expected.contains(n)), "{year}: {wrong:?}");
        }
    }

    /// Ten thousand invented seasons: any clubs as holders, any associations with the
    /// Performance Spots, any cup winners, ranks shuffled about. Every league phase has 36
    /// clubs, no club is in twice, and the best clubs at home are never left behind a worse
    /// one without a cup or a title.
    fn invented(seasons: std::ops::Range<u64>) {
        let ledger = Ledger::opening();
        let six: Vec<Association> = associations().filter(|&a| offset(a).is_some()).collect();
        for seed in seasons {
            let rng = WorldRng::new(seed);
            let mut dice = Dice::new(rng.stream(0xfff1, 0, 0, 0));
            let mut ranking = ledger.access_ranking(2026);
            // Neighbours change places, some many times.
            for _ in 0..dice.below(400) {
                let i = dice.below(ranking.len() - 1);
                ranking.swap(i, i + 1);
            }
            let year = 2027 + (seed % 40) as i32;
            let mut all: BTreeMap<Association, Domestic> = BTreeMap::new();
            for a in associations().filter(|&a| a != Association::russia()) {
                let mut d = domestic(&rng, a, year);
                // Cups to anyone, mostly to the good; England has a second.
                let any = |dice: &mut Dice| d.league[dice.below(d.league.len()).min(dice.below(d.league.len()))];
                d.cup = (dice.below(20) > 0).then(|| any(&mut dice));
                d.league_cup = d.league_cup.map(|_| any(&mut dice));
                all.insert(a, d);
            }
            // The titles go mostly to the six countries, at any league place.
            let mut holders: Vec<(TeamId, Association)> = Vec::new();
            while holders.len() < 3 {
                let a = if dice.below(4) > 0 { six[dice.below(6)] } else { ranking[dice.below(40)] };
                if a == Association::russia() {
                    continue;
                }
                let league = &all[&a].league;
                let club = league[dice.below(league.len()).min(dice.below(league.len()))];
                if holders.iter().all(|h| h.0 != club) {
                    holders.push((club, a));
                }
            }
            let first = dice.below(20);
            let second = (first + 1 + dice.below(19)) % 20;
            let spots = [first, second].map(|i| {
                let a = ranking[i];
                if a == Association::russia() || a == Association::liechtenstein() { ranking[20] } else { a }
            });
            let summer = Summer {
                ranking: &ranking, domestic: &all, holders: [holders[0], holders[1], holders[2]], spots,
                coefficient: &|club, association| ledger.club_five(club, association, 2026),
            };
            let got = field(&summer);
            fixed(&sizes(&got));
            let clubs: BTreeSet<TeamId> = got.entries.iter().map(|e| e.club).collect();
            assert_eq!(clubs.len(), got.entries.len());
            let stage = |club: TeamId| got.entries.iter().find(|e| e.club == club);
            // Holders in their league phases, or higher.
            assert_eq!(stage(holders[0].0).unwrap().stage, LEAGUE[0]);
            assert_eq!(stage(holders[1].0).unwrap().stage, LEAGUE[0]);
            assert!(stage(holders[2].0).unwrap().stage <= LEAGUE[1]);
            for (a, d) in &all {
                // Among clubs in by the league alone, a better place is never in a lower
                // competition, and nobody is passed over.
                let mut last = Champions;
                let mut out = false;
                for club in &d.league {
                    match stage(*club) {
                        Some(e) if matches!(e.place, Place::League(_) | Place::Spot(_)) => {
                            assert!(!out && (e.stage.competition >= last || e.moved_from.is_some()), "{seed} {}", a.name());
                            last = e.moved_from.map_or(e.stage.competition, |m| m.competition);
                        }
                        Some(_) => {}
                        // Out, and so is everyone below it: no title or cup of theirs.
                        None => out = true,
                    }
                }
            }
        }
    }

    #[test]
    fn invented_seasons_balance() {
        invented(0..400);
    }

    #[test]
    #[ignore = "ten thousand seasons"]
    fn ten_thousand_invented_seasons_balance() {
        use rayon::prelude::*;
        (0..100_u64).into_par_iter().for_each(|k| invented(100 * k..100 * k + 100));
    }

    /// A holder with a lower place at home takes that place with it, once (3.03). Germany has
    /// seven places. Its Champions League holder came fifth and has an eighth from the title,
    /// but the fifth's place is gone: seven again, down to 7th. The same if the holder came
    /// eleventh and won the cup. From eleventh and without the cup nothing is lost: eight.
    #[test]
    fn a_holder_takes_its_lower_place_with_it() {
        let ledger = Ledger::opening();
        let rng = WorldRng::new(2);
        let germany = Association::named("Germany").unwrap();
        for (place, cup, clubs, last) in [(4, 0, 7, 6), (10, 10, 7, 5), (10, 0, 8, 6), (1, 0, 7, 6)] {
            let mut all: BTreeMap<Association, Domestic> = associations()
                .filter(|&a| a != Association::russia()).map(|a| (a, domestic(&rng, a, 2030))).collect();
            let order = all[&germany].league.clone();
            all.get_mut(&germany).unwrap().cup = Some(order[cup]);
            let other = |name: &str| { let a = Association::named(name).unwrap(); (all[&a].league[15], a) };
            let summer = Summer {
                ranking: &ledger.access_ranking(2026), domestic: &all,
                holders: [(order[place], germany), other("Spain"), other("Italy")],
                spots: [Association::named("England").unwrap(), Association::named("Spain").unwrap()],
                coefficient: &|club, association| ledger.club_five(club, association, 2026),
            };
            let got = field(&summer);
            fixed(&sizes(&got));
            let ours: Vec<usize> = got.entries.iter().filter(|e| e.association == germany)
                .map(|e| order.iter().position(|&c| c == e.club).unwrap()).filter(|&i| i != place).collect();
            assert_eq!(ours.len() + 1, clubs, "holder {} and cup {}", place + 1, cup + 1);
            assert_eq!(ours.iter().max(), Some(&last), "holder {} and cup {}", place + 1, cup + 1);
        }
    }

    /// Worked example 9: England with both cups won by a club in the top four, a holder of the
    /// Conference League from below and a Performance Spot: nine clubs, down to 8th.
    #[test]
    fn englands_nine_places() {
        let facts = facts();
        let ledger = Ledger::opening();
        let rng = WorldRng::new(1);
        let mut all: BTreeMap<Association, Domestic> = associations()
            .filter(|&a| a != Association::russia()).map(|a| (a, domestic(&rng, a, 2030))).collect();
        let england = Association::named("England").unwrap();
        let id = |n: &str| facts.names[n];
        let league = ["Arsenal", "Manchester City", "Manchester United", "Aston Villa", "Liverpool", "Bournemouth", "Sunderland", "Brighton & Hove Albion"].map(id);
        let mut order = league.to_vec();
        order.extend(clubs_of(england).map(|c| c.id).filter(|c| !league.contains(c) && c.0 > 0));
        all.insert(england, Domestic { league: order, cup: Some(league[1]), league_cup: Some(league[1]) });
        let paris = id("Paris Saint-Germain");
        let got = field(&Summer {
            ranking: &ledger.access_ranking(2026), domestic: &all,
            holders: [(paris, facts.country[&paris]), (league[3], england), (id("Crystal Palace"), england)],
            spots: [england, Association::named("Spain").unwrap()],
            coefficient: &|club, association| ledger.club_five(club, association, 2026),
        });
        let ours: Vec<(TeamId, Competition)> = got.entries.iter().filter(|e| e.association == england).map(|e| (e.club, e.stage.competition)).collect();
        assert_eq!(ours.len(), 9);
        let of = |c: Competition| ours.iter().filter(|o| o.1 == c).map(|o| o.0).collect::<BTreeSet<_>>();
        assert_eq!(of(Champions), league[..5].iter().copied().collect());
        assert_eq!(of(Europa), [league[5], league[6], id("Crystal Palace")].into());
        assert_eq!(of(Conference), [league[7]].into());
        let why = |club: TeamId| got.entries.iter().find(|e| e.club == club).unwrap().to_string();
        assert_eq!(why(league[4]), "5th in the league, on a European Performance Spot");
        assert_eq!(why(id("Crystal Palace")), "Conference League holders");
        assert_eq!(why(league[7]), "8th in the league");
    }
}
