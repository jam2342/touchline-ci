//! One season of the three competitions, worked out from the seed, who entered and what our
//! own clubs have played.
//!
//! Nothing here is kept. Give it the results our clubs have so far and a moment, and it draws
//! what has been drawn by then, plays every match abroad that is over, and says which of ours
//! are due. Give it one more result and it goes on from there: a draw or a match depends on
//! nothing but its own stream and the clubs in it, so nothing already told can change.
//!
//! A draw is made on its day with ties still open, as UEFA does: whoever comes through takes
//! the place, and the better coefficient of the two counts (14.01).

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::Rc;

use chrono::NaiveDate;

use super::access::{Field, Stage};
use super::calendar::{self, Calendar};
use super::coefficients::{LeagueRun, Ledger, Run};
use super::draw::{self, Dice};
use super::table::{Row, table};
use super::{Association, Competition, OPENING, Played, Round, abroad, data};
use crate::rng::{Stream, WorldRng};
use crate::{SimInstant, TeamId};

/// The draws' subsystem and its kinds (spec 08 §8.5).
const DRAW: u16 = 0x0802;
const PAIRS: u16 = 1;
const LEAGUE_DRAW: u16 = 2;
const BYES: u16 = 3;
const FIRST_LEG: u16 = 4;
const NIGHTS: u16 = 5;
const PLAY_OFFS: u16 = 6;
const SIXTEEN: u16 = 7;

/// A match abroad is known this long after it starts, extra time or not: a minute short of
/// three hours, so that the last of a night are by `SETTLED_AT`.
const OVER: i64 = 3 * 3_600 - 60;
/// Draws are at one in the afternoon in Nyon.
const DRAWN_AT: (u32, u32) = (13, 0);
/// By this hour in Nyon every match of a night is over, ours too, at two hours each: the last
/// kick off at nine.
const SETTLED_AT: (u32, u32) = (23, 59);
/// Careers begin on 9 September 2026, a day after the first Champions League night.
const BEGINS: (i32, u32, u32) = (2026, 9, 9);

/// The name of a match. Two clubs meet at one ground once in a round, so it is enough, and it
/// never changes.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
pub struct MatchKey {
    pub competition: Competition,
    pub round: Round,
    pub home: TeamId,
    pub away: TeamId,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Fixture {
    pub key: MatchKey,
    /// The matchday from 1, or the leg.
    pub number: u8,
    pub at: SimInstant,
    pub neutral: bool,
    /// Only the last match of a tie: how far its home side leads from the first leg. If it
    /// is level after ninety minutes with that, there is extra time and then penalties. Empty
    /// until the first leg is over.
    pub ahead: Option<i32>,
    /// The tie it belongs to, in `Edition::ties`.
    pub tie: Option<usize>,
    pub result: Option<Played>,
}

/// Who takes a place in a tie.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum Side {
    Club(TeamId),
    /// Of the tie with this number.
    Winner(usize),
    Loser(usize),
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Tie {
    pub stage: Stage,
    /// The first is at home first.
    pub sides: [Side; 2],
    /// Which of its round's ties it is, for its night.
    slot: usize,
    of: usize,
    pub clubs: [Option<TeamId>; 2],
    /// 0 or 1.
    pub winner: Option<usize>,
}

impl Tie {
    pub fn won_by(&self) -> Option<TeamId> {
        self.clubs[self.winner?]
    }

    pub fn lost_by(&self) -> Option<TeamId> {
        self.clubs[1 - self.winner?]
    }
}

/// A league phase.
#[derive(Clone, Debug, PartialEq)]
pub struct League {
    /// The 36 in pot order.
    pub clubs: Vec<TeamId>,
    /// How far the draw's rules on associations gave way (`LeagueDraw::eased`).
    pub eased: u8,
    pub table: Vec<Row>,
    pub finished: bool,
}

/// What an edition is worked out from.
pub(crate) struct Season<'a> {
    pub(crate) rng: &'a WorldRng,
    /// The year it begins in.
    pub(crate) year: i32,
    /// The association whose clubs are in the world.
    pub(crate) own: Association,
    pub(crate) field: &'a Field,
    pub(crate) ledger: &'a Ledger,
    /// The Champions League's holder: first in pot 1, and at home in the opening match.
    pub(crate) holder: TeamId,
    /// Our own clubs' results so far.
    pub(crate) played: &'a BTreeMap<MatchKey, Played>,
    pub(crate) now: SimInstant,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edition {
    pub year: i32,
    pub own: Association,
    pub calendar: Calendar,
    /// Everyone who entered.
    pub entered: BTreeMap<TeamId, Association>,
    /// In the order they were drawn.
    pub ties: Vec<Tie>,
    pub fixtures: Vec<Fixture>,
    pub leagues: [Option<League>; 3],
    /// When something more will be drawn or played, if it is not over.
    pub next: Option<SimInstant>,
    /// A draw that waits for one of our matches.
    pub waiting: bool,
}

/// Works the season out.
pub(crate) fn edition(season: &Season) -> Edition {
    let entered: BTreeMap<TeamId, Association> = season.field.entries.iter().map(|e| (e.club, e.association)).collect();
    let clubs: Vec<(TeamId, Association)> = season.field.entries.iter().map(|e| (e.club, e.association)).collect();
    let seeding = season.ledger.seeding(&clubs, season.year);
    let mut maker = Maker {
        season,
        rank: seeding.into_iter().enumerate().map(|(i, c)| (c, i)).collect(),
        levels: entered.keys().map(|&c| (c, abroad::level(season.rng, c, season.year))).collect(),
        legs: Vec::new(),
        league_of: [const { Vec::new() }; 3],
        next: None,
        out: Edition {
            year: season.year, own: season.own, calendar: calendar::calendar(season.year), entered,
            ties: Vec::new(), fixtures: Vec::new(), leagues: [None, None, None], next: None, waiting: false,
        },
    };
    maker.run();
    let mut out = maker.out;
    let unplayed = out.fixtures.iter().filter(|f| f.result.is_none()).map(|f| f.at);
    out.next = unplayed.chain(maker.next).min();
    out
}

struct Maker<'a> {
    season: &'a Season<'a>,
    /// Seeding order of everyone who entered.
    rank: BTreeMap<TeamId, usize>,
    levels: BTreeMap<TeamId, f64>,
    /// Each tie's fixtures, once its clubs are known.
    legs: Vec<Vec<usize>>,
    /// Each league phase's fixtures.
    league_of: [Vec<usize>; 3],
    /// The day of the next draw, if that is what it waits for.
    next: Option<SimInstant>,
    out: Edition,
}

/// Why the season cannot go on.
struct Stop;

const fn stage(competition: Competition, champions: bool, round: Round) -> Stage {
    Stage::new(competition, champions, round)
}

impl Maker<'_> {
    fn stream(&self, competition: Competition, champions: bool, round: Round, kind: u16) -> Stream {
        let entity = self.season.year as u64;
        let event = 100 * competition as u64 + 50 * u64::from(champions) + round as u64;
        self.season.rng.stream(DRAW, entity, event, kind)
    }

    fn association(&self, club: TeamId) -> Association {
        self.out.entered[&club]
    }

    fn ours(&self, key: &MatchKey) -> bool {
        self.association(key.home) == self.season.own || self.association(key.away) == self.season.own
    }

    fn run(&mut self) {
        // Each part stops where a draw is still to come or waits for a match of ours. What
        // it had drawn by then is played on.
        let qualified = self.qualifying();
        self.play();
        if qualified.is_err() {
            return;
        }
        for c in Competition::ALL {
            if self.draw_league(c).is_err() {
                continue;
            }
            self.play();
            if self.draw_play_offs(c).is_ok() {
                self.play();
                if self.draw_sixteen(c).is_ok() {
                    self.play();
                }
            }
        }
    }

    /// Whether a draw has been made by now; if not, it may be the next thing to happen.
    fn made(&mut self, day: NaiveDate) -> Result<(), Stop> {
        let at = calendar::at(day, DRAWN_AT);
        if at <= self.season.now {
            return Ok(());
        }
        self.next = Some(self.next.map_or(at, |n| n.min(at)));
        Err(Stop)
    }

    fn known(&mut self, known: bool) -> Result<(), Stop> {
        self.out.waiting |= !known;
        if known { Ok(()) } else { Err(Stop) }
    }

    fn club(&self, side: Side) -> Option<TeamId> {
        match side {
            Side::Club(club) => Some(club),
            Side::Winner(t) => self.out.ties[t].won_by(),
            Side::Loser(t) => self.out.ties[t].lost_by(),
        }
    }

    /// The clubs that may turn up.
    fn candidates(&self, side: Side) -> Option<Vec<TeamId>> {
        match side {
            Side::Club(club) => Some(vec![club]),
            Side::Winner(t) | Side::Loser(t) => self.out.ties[t].clubs.into_iter().collect(),
        }
    }

    /// Who enters a stage: from the list, and from the ties before that lead or drop there.
    fn sides(&self, to: Stage, byes: &BTreeSet<usize>) -> Vec<Side> {
        let mut sides: Vec<Side> =
            self.season.field.entries.iter().filter(|e| e.stage == to).map(|e| Side::Club(e.club)).collect();
        for (t, tie) in self.out.ties.iter().enumerate() {
            if tie.stage.leads_to() == Some(to) {
                sides.push(Side::Winner(t));
            }
            let drops = if byes.contains(&t) { Some(Stage { round: Round::Q3, ..BYE_FROM }) } else { tie.stage.drops_to() };
            if drops == Some(to) {
                sides.push(Side::Loser(t));
            }
        }
        sides
    }

    fn qualifying(&mut self) -> Result<(), Stop> {
        if self.season.year == OPENING {
            self.history();
            return Ok(());
        }
        let mut byes = BTreeSet::new();
        for (i, round) in Round::QUALIFYING.into_iter().enumerate() {
            self.made(self.out.calendar.draws.qualifying[i])?;
            self.play();
            if round == Round::Q2 {
                let mut out: Vec<usize> = (0..self.out.ties.len())
                    .filter(|&t| self.out.ties[t].stage.drops_to() == Some(BYE_FROM)).collect();
                Dice::new(self.stream(Competition::Conference, true, round, BYES)).shuffle(&mut out);
                byes.extend(out.into_iter().take(self.season.field.byes));
            }
            let mut drawn = Vec::new();
            for competition in Competition::ALL {
                for champions in [true, false] {
                    let at = stage(competition, champions, round);
                    let sides = self.sides(at, &byes);
                    let unknown = sides.iter().any(|&s| self.candidates(s).is_none());
                    self.known(!unknown)?;
                    drawn.extend(self.pair(at, sides));
                }
            }
            self.add(drawn);
        }
        Ok(())
    }

    /// Draws the ties of one stage: the better half by coefficient against the rest.
    fn pair(&self, at: Stage, sides: Vec<Side>) -> Vec<Tie> {
        let mut rows: Vec<(usize, Side, Vec<Association>)> = sides
            .into_iter()
            .map(|side| {
                let clubs = self.candidates(side).expect("checked before the draw");
                let best = clubs.iter().map(|c| self.rank[c]).min().expect("a side has a club");
                (best, side, clubs.iter().map(|&c| self.association(c)).collect())
            })
            .collect();
        rows.sort_by_key(|r| r.0);
        let half = rows.len() / 2;
        let countries: Vec<Vec<Association>> = rows.iter().map(|r| r.2.clone()).collect();
        let against = draw::pairs(&countries[..half], &countries[half..], self.stream(at.competition, at.champions, at.round, PAIRS));
        let coin = self.stream(at.competition, at.champions, at.round, FIRST_LEG);
        let mut ties: Vec<Tie> = (0..half)
            .map(|i| {
                let mut sides = [rows[i].1, rows[half + against[i]].1];
                if coin.below(i as u32, 2) == 1 {
                    sides.swap(0, 1);
                }
                Tie { stage: at, sides, slot: 0, of: half, clubs: [None; 2], winner: None }
            })
            .collect();
        // Which tie is on which night is no matter of seeding.
        Dice::new(self.stream(at.competition, at.champions, at.round, NIGHTS)).shuffle(&mut ties);
        for (slot, tie) in ties.iter_mut().enumerate() {
            tie.slot = slot;
        }
        ties
    }

    fn add(&mut self, ties: Vec<Tie>) {
        for tie in ties {
            self.out.ties.push(tie);
            self.legs.push(Vec::new());
        }
    }

    /// The summer of 2026 as it was, own clubs and all.
    fn history(&mut self) {
        let mut slots: BTreeMap<Stage, usize> = BTreeMap::new();
        let past = &data::opening().ties;
        let count = |s: Stage| past.iter().filter(|t| Stage::from_key(&t.round) == Some(s)).count();
        for old in past {
            let at = Stage::from_key(&old.round).expect("a round of access-list.json");
            let slot = slots.entry(at).or_default();
            let goals = [old.legs[0][0] + old.legs[1][0], old.legs[0][1] + old.legs[1][1]];
            let winner = old.shootout.map_or(usize::from(goals[1] > goals[0]), usize::from);
            let tie = Tie {
                stage: at, sides: old.clubs.map(Side::Club), slot: *slot, of: count(at),
                clubs: old.clubs.map(Some), winner: Some(winner),
            };
            *slot += 1;
            let number = self.out.ties.len();
            self.add(vec![tie]);
            for leg in 0..2 {
                let (home, away) = (old.clubs[leg], old.clubs[1 - leg]);
                let [first, second] = old.legs[leg];
                let goals = if leg == 0 { [first, second] } else { [second, first] };
                let last = leg == 1;
                self.legs[number].push(self.out.fixtures.len());
                self.out.fixtures.push(Fixture {
                    key: MatchKey { competition: at.competition, round: at.round, home, away },
                    number: leg as u8 + 1,
                    at: calendar::tie(&self.out.calendar, at.competition, at.round, tie.slot, tie.of, leg),
                    neutral: false,
                    ahead: last.then(|| i32::from(old.legs[0][1]) - i32::from(old.legs[0][0])),
                    tie: Some(number),
                    // The page has no cards, and gives the shoot-out by the first leg's host.
                    result: Some(Played {
                        goals, extra: last && old.extra,
                        shootout: old.shootout.filter(|_| last).map(|w| 1 - w), cards: [0; 2],
                    }),
                });
            }
        }
    }

    /// Dates the ties whose clubs are known and plays what is over. Ties are in the order of
    /// their rounds, so going through them once is enough.
    fn play(&mut self) {
        for t in 0..self.out.ties.len() {
            let mut tie = self.out.ties[t];
            if tie.winner.is_some() {
                continue;
            }
            for i in 0..2 {
                tie.clubs[i] = tie.clubs[i].or(self.club(tie.sides[i]));
            }
            self.out.ties[t] = tie;
            let [Some(first), Some(second)] = tie.clubs else { continue };
            if self.legs[t].is_empty() {
                let last = tie.stage.round == Round::Final;
                for leg in 0..if last { 1 } else { 2 } {
                    let (home, away) = if leg == 0 { (first, second) } else { (second, first) };
                    self.legs[t].push(self.out.fixtures.len());
                    self.out.fixtures.push(Fixture {
                        key: MatchKey { competition: tie.stage.competition, round: tie.stage.round, home, away },
                        number: leg as u8 + 1,
                        at: calendar::tie(&self.out.calendar, tie.stage.competition, tie.stage.round, tie.slot, tie.of, leg),
                        neutral: last, ahead: last.then_some(0), tie: Some(t), result: None,
                    });
                }
            }
            for leg in 0..self.legs[t].len() {
                let f = self.legs[t][leg];
                if leg == 1 {
                    let before = self.out.fixtures[self.legs[t][0]].result;
                    self.out.fixtures[f].ahead = before.map(|p| i32::from(p.goals[1]) - i32::from(p.goals[0]));
                }
                self.play_one(f);
            }
            let last = self.out.fixtures[*self.legs[t].last().expect("it has a match")];
            if let (Some(ahead), Some(result)) = (last.ahead, last.result) {
                let lead = ahead + i32::from(result.goals[0]) - i32::from(result.goals[1]);
                let home_won = match (lead, result.shootout) {
                    (0, Some(side)) => side == 0,
                    (0, None) => panic!("{:?} was level and needs a shoot-out", last.key),
                    _ => lead > 0,
                };
                // The last match is at the second club's ground, and the final's first.
                self.out.ties[t].winner = Some(usize::from(home_won == (self.legs[t].len() == 2)));
            }
        }
        for c in Competition::ALL {
            for i in 0..self.league_of[c as usize].len() {
                self.play_one(self.league_of[c as usize][i]);
            }
            self.standings(c);
        }
    }

    fn play_one(&mut self, f: usize) {
        let fixture = self.out.fixtures[f];
        if fixture.result.is_some() {
            return;
        }
        let key = fixture.key;
        let result = if self.ours(&key) {
            self.season.played.get(&key).copied()
        } else if fixture.at.seconds() + OVER <= self.season.now.seconds() {
            let stream = abroad::match_stream(self.season.rng, self.season.year, key.competition, key.round, key.home, key.away);
            let levels = [self.levels[&key.home], self.levels[&key.away]];
            let ninety = abroad::quick(stream, levels, fixture.neutral);
            match (fixture.tie, fixture.ahead) {
                // A first leg, or a league-phase match, ends when it ends.
                (None, _) | (Some(_), None) => Some(ninety),
                (Some(_), Some(ahead)) => Some(abroad::settle(stream, levels, fixture.neutral, ahead, ninety)),
            }
        } else {
            None
        };
        self.out.fixtures[f].result = result;
    }

    fn standings(&mut self, c: Competition) {
        let Some(league) = &mut self.out.leagues[c as usize] else { return };
        let matches: Vec<(TeamId, TeamId, Played)> = self.league_of[c as usize]
            .iter()
            .filter_map(|&f| {
                let f = &self.out.fixtures[f];
                Some((f.key.home, f.key.away, f.result?))
            })
            .collect();
        let clubs: Vec<(TeamId, i64)> = league
            .clubs
            .iter()
            .map(|&t| (t, self.season.ledger.club_five(t, self.out.entered[&t], self.season.year)))
            .collect();
        league.finished = matches.len() == clubs.len() / 2 * c.matchdays();
        league.table = table(&clubs, &matches, league.finished);
    }

    fn draw_league(&mut self, c: Competition) -> Result<(), Stop> {
        let to = stage(c, false, Round::League);
        self.made(self.out.calendar.draws.league[c as usize])?;
        let mut clubs = Vec::new();
        for side in self.sides(to, &BTreeSet::new()) {
            let club = self.club(side);
            self.known(club.is_some())?;
            clubs.extend(club);
        }
        // Seeding order, with the Champions League's holder ahead of everyone (16.01).
        clubs.sort_by_key(|t| (*t != self.season.holder, self.rank[t]));
        let mut eased = 0;
        let begins = NaiveDate::from_ymd_opt(BEGINS.0, BEGINS.1, BEGINS.2).expect("a date");
        let matches: Vec<(usize, MatchKey, SimInstant, Option<Played>)> = if self.season.year == OPENING {
            assert_eq!(clubs.iter().collect::<BTreeSet<_>>(), data::league_field(c).iter().collect(), "the field as it was");
            clubs = data::league_field(c).to_vec();
            data::league_fixtures(c)
                .iter()
                .map(|m| {
                    let key = MatchKey { competition: c, round: Round::League, home: m.home, away: m.away };
                    let time = (chrono::Timelike::hour(&m.at), chrono::Timelike::minute(&m.at));
                    let at = calendar::at(m.at.date(), time);
                    let over = m.at.date() < begins && at.seconds() + OVER <= self.season.now.seconds();
                    let past = m.score.filter(|_| over).map(|[home, away]| Played::score(home, away));
                    (usize::from(m.matchday), key, at, past)
                })
                .collect()
        } else {
            let countries: Vec<(TeamId, Association)> = clubs.iter().map(|&t| (t, self.association(t))).collect();
            let pots = if c == Competition::Conference { 6 } else { 4 };
            let mut drawn = draw::league_phase(&countries, pots, self.stream(c, false, Round::League, LEAGUE_DRAW));
            eased = drawn.eased;
            // From 2027/28 the holder is at home alone on the first Tuesday. Every club is at
            // home on one of the first two matchdays, and they may change places: any two of
            // a couple can (`draw::order`).
            let opens = c == Competition::Champions;
            if opens && !drawn.matchdays[0].iter().any(|m| m.0 == self.season.holder) {
                drawn.matchdays.swap(0, 1);
            }
            let mut all = Vec::new();
            for (n, day) in drawn.matchdays.iter().enumerate() {
                let opener = (opens && n == 0).then_some(self.season.holder);
                let nights = self.stream(c, false, Round::League, NIGHTS + 16 * n as u16);
                let times = calendar::matchday(&self.out.calendar, c, n, day, &|t| self.association(t), opener, nights);
                all.extend(day.iter().zip(times).map(|(&(home, away), at)| {
                    (n + 1, MatchKey { competition: c, round: Round::League, home, away }, at, None)
                }));
            }
            all
        };
        self.out.leagues[c as usize] = Some(League { clubs, eased, table: Vec::new(), finished: false });
        for (matchday, key, at, result) in matches {
            self.league_of[c as usize].push(self.out.fixtures.len());
            self.out.fixtures.push(Fixture {
                key, number: matchday as u8, at, neutral: false, ahead: None, tie: None, result,
            });
        }
        Ok(())
    }

    fn draw_play_offs(&mut self, c: Competition) -> Result<(), Stop> {
        self.made(self.out.calendar.draws.play_offs[c as usize])?;
        let league = self.out.leagues[c as usize].as_ref().expect("it was drawn");
        let (finished, order) = (league.finished, league.table.iter().map(|r| r.club).collect::<Vec<_>>());
        self.known(finished)?;
        let drawn = draw::play_offs(self.stream(c, false, Round::KnockoutPlayOff, PLAY_OFFS));
        let at = |place: u8| Side::Club(order[usize::from(place) - 1]);
        self.add(drawn.iter().enumerate().map(|(slot, &[high, low])| Tie {
            stage: stage(c, false, Round::KnockoutPlayOff),
            // The better place is at home second.
            sides: [at(low), at(high)], slot, of: 8, clubs: [None; 2], winner: None,
        }).collect());
        Ok(())
    }

    /// The round of 16 and the whole bracket after it (Annex B).
    fn draw_sixteen(&mut self, c: Competition) -> Result<(), Stop> {
        self.made(self.out.calendar.draws.sixteen)?;
        let of = |t: &Tie| t.stage == stage(c, false, Round::KnockoutPlayOff);
        let offs: Vec<usize> = (0..self.out.ties.len()).filter(|&t| of(&self.out.ties[t])).collect();
        self.known(offs.iter().all(|&t| self.out.ties[t].winner.is_some()))?;
        let order: Vec<TeamId> = self.out.leagues[c as usize].as_ref().expect("it was drawn").table.iter().map(|r| r.club).collect();
        let drawn = draw::sixteen(self.stream(c, false, Round::Sixteen, SIXTEEN));
        let round = |r: Round, slot: usize, of: usize, sides: [Side; 2]| Tie {
            stage: stage(c, false, r), sides, slot, of, clubs: [None; 2], winner: None,
        };
        // In each half: 1/2 and 7/8 above, 3/4 and 5/6 below. Whoever beats a seed takes its
        // seeding, so the better one, second here and at home second, is known beforehand.
        let first = self.out.ties.len();
        let mut ties = Vec::new();
        for half in 0..2 {
            for couple in [3, 0, 2, 1] {
                let place = (2 * couple..2 * couple + 2).find(|&p| drawn[p][1] == half).expect("one in each half");
                let off = offs[usize::from(drawn[place][0])];
                ties.push(round(Round::Sixteen, ties.len(), 8, [Side::Winner(off), Side::Club(order[place])]));
            }
        }
        for q in 0..4 {
            ties.push(round(Round::Quarter, q, 4, [Side::Winner(first + 2 * q), Side::Winner(first + 2 * q + 1)]));
        }
        for s in 0..2 {
            // The 3/4 side below, then the 1/2 side.
            ties.push(round(Round::Semi, s, 2, [Side::Winner(first + 8 + 2 * s + 1), Side::Winner(first + 8 + 2 * s)]));
        }
        ties.push(round(Round::Final, 0, 1, [Side::Winner(first + 12), Side::Winner(first + 13)]));
        self.add(ties);
        Ok(())
    }
}

/// The moments of a season at which a match of ours may come to be known, in order: the draws
/// and the end of every night that settles ties. Between two of them nothing new is ever told.
pub(crate) fn moments(year: i32) -> Rc<[SimInstant]> {
    // A market asks for a season's thousands of times in a review, and they never change.
    thread_local! {
        static KNOWN: RefCell<BTreeMap<i32, Rc<[SimInstant]>>> = const { RefCell::new(BTreeMap::new()) };
    }
    KNOWN.with_borrow_mut(|known| known.entry(year).or_insert_with(|| moments_of(year).into()).clone())
}

fn moments_of(year: i32) -> Vec<SimInstant> {
    let calendar = calendar::calendar(year);
    let draws = &calendar.draws;
    let mut all: Vec<SimInstant> = draws.qualifying.iter().chain(&draws.league).chain(&draws.play_offs)
        .chain([&draws.sixteen]).map(|&day| calendar::at(day, DRAWN_AT)).collect();
    let settles = |round: Round| !matches!(round, Round::League | Round::Final);
    all.extend(calendar.all_days().into_iter().filter(|&(_, _, round)| settles(round)).map(|(day, ..)| calendar::at(day, SETTLED_AT)));
    all.sort_unstable();
    all.dedup();
    all
}

/// Where the losers of the champions path's first round go, but for the few drawn to skip it.
const BYE_FROM: Stage = Stage::new(Competition::Conference, true, Round::Q2);

impl Edition {
    /// Matches of ours that are drawn and dated and have no result yet, in order.
    pub fn due(&self) -> Vec<&Fixture> {
        let mut due: Vec<&Fixture> = self.fixtures.iter().filter(|f| f.result.is_none() && self.ours(f)).collect();
        due.sort_by_key(|f| (f.at, f.key));
        due
    }

    /// Whether one of our clubs plays in it.
    pub fn ours(&self, fixture: &Fixture) -> bool {
        self.entered[&fixture.key.home] == self.own || self.entered[&fixture.key.away] == self.own
    }

    pub fn winner(&self, competition: Competition) -> Option<TeamId> {
        let last = |t: &&Tie| t.stage.competition == competition && t.stage.round == Round::Final;
        self.ties.iter().find(last)?.won_by()
    }

    /// All three finals are played.
    pub fn is_over(&self) -> bool {
        Competition::ALL.iter().all(|&c| self.winner(c).is_some())
    }

    /// What every club has done so far, for the coefficients and the money.
    pub fn runs(&self) -> BTreeMap<TeamId, Run> {
        let mut runs: BTreeMap<TeamId, Run> = self.entered.keys().map(|&c| (c, Run::default())).collect();
        for (i, league) in self.leagues.iter().enumerate() {
            for (place, row) in league.iter().filter(|l| l.finished).flat_map(|l| l.table.iter().enumerate()) {
                runs.get_mut(&row.club).expect("it entered").league = Some(LeagueRun {
                    competition: Competition::ALL[i], place, matches: [row.won, row.drawn], play_offs: [0; 2], rounds: 0,
                });
            }
        }
        for tie in &self.ties {
            let round = tie.stage.round;
            for (i, club) in tie.clubs.into_iter().enumerate() {
                let Some(club) = club else { continue };
                let run = runs.get_mut(&club).expect("it entered");
                if round >= Round::Sixteen {
                    run.league.as_mut().expect("it came through a league phase").rounds += 1;
                } else if round.is_qualifying() && tie.stage.competition == Competition::Conference && tie.winner == Some(1 - i) {
                    run.out = Some(round);
                }
            }
        }
        for fixture in self.fixtures.iter().filter(|f| f.tie.is_some()) {
            let Some(result) = fixture.result else { continue };
            for (side, club) in [fixture.key.home, fixture.key.away].into_iter().enumerate() {
                let run = runs.get_mut(&club).expect("it entered");
                let count = match (fixture.key.round, &mut run.league) {
                    (r, _) if r.is_qualifying() => &mut run.qualifying,
                    (Round::KnockoutPlayOff, Some(league)) => &mut league.play_offs,
                    (_, Some(league)) => &mut league.matches,
                    _ => unreachable!("a knockout comes after a league phase"),
                };
                count[0] += u32::from(result.goals[side] > result.goals[1 - side]);
                count[1] += u32::from(result.goals[side] == result.goals[1 - side]);
            }
        }
        runs
    }
}
