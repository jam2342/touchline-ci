//! What the press makes of a match, and who wins the awards (spec 10 §5.4, spec 05 §5.19).
//!
//! A press mark is opinion. It starts from the coarse match grade, believes in it by half,
//! and then lets the result, the goals and the size of the club run away with it. The
//! biases are the ones measured in real marks; the one about skin colour is not here, and
//! cannot be: `Showing` holds no person, name or nation. Awards are votes by people who
//! read those marks. Nothing here feeds a player's level, his form or a match.
//!
//! Pure arithmetic and draws: `world::awards` reads the matches. Every number is a *prior*
//! from the two specs unless it says where it was fitted.

use std::collections::BTreeMap;

use serde::Serialize;

use crate::hidden::normal;
use crate::positions::Pos;
use crate::rng::WorldRng;
use crate::{PersonId, TeamId};

/// Spec 10's subsystem for press marks, and its draw.
const MEDIA_MARKS: u16 = 0x1002;
const MARK_NOISE: u16 = 1;
/// Spec 05's subsystem for awards, and its draws.
const AWARD: u16 = 0x0505;
const VOTER_TASTE: u16 = 1;
const VOTER_EPS: u16 = 2;
const MATCH_PICK: u16 = 4;
const STORY: u16 = 5;

/// A paper, a site or a programme that marks players.
#[derive(Clone, Copy, Debug, Serialize)]
pub struct Outlet {
    pub name: &'static str,
    /// How far the result carries a mark, as a share of `RESULT`.
    pub result: f64,
    /// How far a big club's shirt does.
    pub halo: f64,
}

pub const OUTLETS: [Outlet; 4] = [
    Outlet { name: "Broadsheet", result: 0.8, halo: 0.10 },
    Outlet { name: "Tabloid", result: 1.2, halo: 0.25 },
    Outlet { name: "Local", result: 1.0, halo: 0.15 },
    Outlet { name: "Broadcaster", result: 0.9, halo: 0.20 },
];

/// The two whose marks a match report prints.
pub const PRINTED: [usize; 2] = [0, 1];
/// The one that names a player of the match.
const BROADCASTER: usize = 3;

/// What a win adds to a mark and a defeat takes off. Fitted: winners' marks stand 1.8-2.2
/// above losers' at the same grade, the gap journalists show (`diag_awards`).
const RESULT: f64 = 0.95;
/// How far a mark follows the match grade (Italian marks and match data agree at 0.55).
const FOLLOWS: f64 = 0.55;
/// The spread of one outlet's mark about its own habits.
const NOISE: f64 = 0.40;
/// An ordinary game, for the grade and for the papers.
const PAR_GRADE: f64 = 6.5;
pub const PAR_MARK: f64 = 6.0;
/// Reporters mark a shade kindly. Fitted: starters average 6.2-6.4.
const KIND: f64 = 0.15;

/// Everything about a player's match that a reporter goes by.
#[derive(Clone, Copy, Debug)]
pub struct Showing {
    pub pos: Pos,
    pub grade: f64,
    pub goals: u32,
    /// 1 for a win, 0 for a draw, -1 for a defeat.
    pub result: i8,
    pub sent_off: bool,
    /// He settled it in the last five minutes.
    pub late_winner: bool,
    /// His club's standing in its division, -1 to 1.
    pub halo: f64,
}

/// How much of a player's work the press box sees. A midfielder's goes half unnoticed.
fn visibility(pos: Pos) -> f64 {
    match pos {
        Pos::DM | Pos::CM => 0.5,
        _ => 1.0,
    }
}

/// An outlet's mark, before it is rounded to the half.
fn opinion(seen: &Showing, outlet: &Outlet) -> f64 {
    PAR_MARK + KIND + visibility(seen.pos) * FOLLOWS * (seen.grade - PAR_GRADE)
        + RESULT * outlet.result * f64::from(seen.result)
        + 0.55 * f64::from(seen.goals.min(2))
        + outlet.halo * seen.halo
        + if seen.late_winner { 0.6 } else { 0.0 }
        - if seen.sent_off { 2.0 } else { 0.0 }
}

/// The four outlets' marks out of ten for `person` in the match `event`, in halves.
pub(crate) fn marks(rng: &WorldRng, event: u64, person: PersonId, seen: &Showing) -> [f64; 4] {
    let stream = rng.stream(MEDIA_MARKS, person.0, event, MARK_NOISE);
    std::array::from_fn(|k| {
        let raw = opinion(seen, &OUTLETS[k]) + NOISE * normal(stream, k as u32);
        ((2.0 * raw).round() / 2.0).clamp(1.0, 10.0)
    })
}

/// The broadcaster's player of the match: one of `marked` by `exp(1.8 · mark)`, so nearly
/// always one of the best two or three.
pub(crate) fn player_of_the_match(rng: &WorldRng, event: u64, marked: &[(PersonId, [f64; 4])]) -> Option<PersonId> {
    let weight = |marks: &[f64; 4]| libm::exp(1.8 * (marks[BROADCASTER] - 10.0));
    let total: f64 = marked.iter().map(|(_, m)| weight(m)).sum();
    let mut left = total * rng.stream(AWARD, event, 0, MATCH_PICK).unit(0);
    for (person, marks) in marked {
        left -= weight(marks);
        if left < 0.0 {
            return Some(*person);
        }
    }
    marked.last().map(|&(person, _)| person)
}

/// The places in a team of the week or the season.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub enum Slot {
    Goalkeeper,
    FullBack,
    CentreBack,
    Midfield,
    Wide,
    Striker,
}

/// How many of each make eleven: a 4-3-3.
pub const ELEVEN: [(Slot, usize); 6] = [
    (Slot::Goalkeeper, 1), (Slot::FullBack, 2), (Slot::CentreBack, 2), (Slot::Midfield, 3), (Slot::Wide, 2), (Slot::Striker, 1),
];

impl Slot {
    pub fn of(pos: Pos) -> Slot {
        match pos {
            Pos::GK => Slot::Goalkeeper,
            Pos::RB | Pos::LB | Pos::RWB | Pos::LWB => Slot::FullBack,
            Pos::CB => Slot::CentreBack,
            Pos::DM | Pos::CM | Pos::AM => Slot::Midfield,
            Pos::RM | Pos::LM | Pos::RW | Pos::LW => Slot::Wide,
            Pos::CF | Pos::ST => Slot::Striker,
        }
    }

    fn unit(self) -> u8 {
        match self {
            Slot::Goalkeeper => 0,
            Slot::FullBack | Slot::CentreBack => 1,
            Slot::Midfield => 2,
            Slot::Wide | Slot::Striker => 3,
        }
    }

    fn attacks(self) -> bool {
        matches!(self, Slot::Wide | Slot::Striker)
    }
}

/// A player up for an award, and what a voter can know of him: six measures, in
/// `Measure`'s order.
#[derive(Clone, Debug)]
pub struct Candidate {
    pub person: PersonId,
    pub team: TeamId,
    pub slot: Slot,
    pub measures: [f64; 6],
}

#[derive(Clone, Copy, Debug)]
pub enum Measure {
    /// His average press mark, and his average grade.
    Mark,
    Grade,
    Goals,
    /// The level the public puts him at.
    Level,
    /// His club's points a game, and its standing.
    Success,
    Halo,
}

/// A group of voters: what each measure weighs with them, in standard deviations of the
/// field, and how far they differ from one another.
#[derive(Clone, Copy, Debug)]
pub struct Electorate {
    kind: u64,
    weights: [f64; 6],
    /// How far each voter differs, and how far they are all swept along by the same story
    /// about a player, which no number of voters averages away.
    noise: f64,
    story: f64,
}

/// Twelve former players and journalists.
pub const PANEL: Electorate = Electorate { kind: 1, weights: [0.50, 0.10, 0.40, 0.0, 0.0, 0.0], noise: 0.55, story: 1.6 };
pub const PANELLISTS: u64 = 12;
/// The club captains.
pub const CAPTAINS: Electorate = Electorate { kind: 2, weights: [0.50, 0.10, 0.40, 0.0, 0.0, 0.0], noise: 0.65, story: 1.6 };
/// The players' own award: the ability other players recognise.
pub const PEERS: Electorate = Electorate { kind: 3, weights: [0.0, 0.45, 0.10, 0.55, 0.0, 0.0], noise: 0.45, story: 0.6 };
pub const PEERS_PER_CLUB: u64 = 20;
/// The football writers.
pub const WRITERS: Electorate = Electorate { kind: 4, weights: [0.40, 0.0, 0.30, 0.0, 0.20, 0.10], noise: 0.45, story: 0.6 };
pub const WRITERS_VOTING: u64 = 300;

/// The fewest players of a unit that make a field of their own.
const UNIT: usize = 8;

/// One voter: his number in his electorate, and his club if he plays for one.
#[derive(Clone, Copy, Debug)]
pub struct Voter {
    pub number: u64,
    pub club: Option<TeamId>,
}

/// Each measure as standard deviations from the field's mean; nought where all are alike.
/// A grade is set against others in the same unit, if there are `UNIT` of them: a
/// defender's best season is as good as a forward's, though it never looks it.
pub fn standardised(field: &[Candidate]) -> Vec<[f64; 6]> {
    let moments = |k: usize, with: &dyn Fn(&Candidate) -> bool| {
        let there: Vec<f64> = field.iter().filter(|c| with(c)).map(|c| c.measures[k]).collect();
        let n = there.len().max(1) as f64;
        let mean = there.iter().sum::<f64>() / n;
        (there.len(), mean, (there.iter().map(|x| (x - mean).powi(2)).sum::<f64>() / n).sqrt())
    };
    let all: [_; 6] = std::array::from_fn(|k| moments(k, &|_| true));
    let units: BTreeMap<u8, _> = field.iter().map(|c| c.slot.unit())
        .map(|unit| (unit, moments(Measure::Grade as usize, &|c| c.slot.unit() == unit))).collect();
    field.iter()
        .map(|c| std::array::from_fn(|k| {
            let unit = units[&c.slot.unit()];
            let (_, mean, sd) = if k == Measure::Grade as usize && unit.0 >= UNIT { unit } else { all[k] };
            if sd > 1e-9 { (c.measures[k] - mean) / sd } else { 0.0 }
        }))
        .collect()
}

/// What is being said about a player when the votes of a month or a season are cast: one
/// draw for all its awards.
fn told(rng: &WorldRng, round: u64, person: PersonId) -> f64 {
    normal(rng.stream(AWARD, person.0, round & !0xff00, STORY), 0)
}

impl Electorate {
    /// What each of the `field` is worth to `voter`; `None` for a man at his own club,
    /// whom he may not vote for. His leanings go with him from one award to the next: some
    /// see only forwards, some only the big clubs.
    fn likes(&self, rng: &WorldRng, round: u64, voter: Voter, field: &[Candidate], z: &[[f64; 6]]) -> Vec<Option<f64>> {
        let id = self.kind << 32 | voter.number;
        let taste = rng.stream(AWARD, id, 0, VOTER_TASTE);
        let (forwards, halo) = (0.25 * normal(taste, 0), 0.10 * normal(taste, 1));
        let eps = rng.stream(AWARD, id, round, VOTER_EPS);
        field.iter().enumerate().map(|(k, c)| {
            if voter.club == Some(c.team) {
                return None;
            }
            let worth: f64 = (0..6).map(|m| self.weights[m] * z[k][m]).sum();
            Some(worth + if c.slot.attacks() { forwards } else { 0.0 } + halo * z[k][Measure::Halo as usize]
                + self.story * told(rng, round, c.person) + self.noise * normal(eps, k as u32))
        }).collect()
    }

    /// Each candidate's share of one vote apiece. `field` is in order of person, so the
    /// same field gives the same count; `z` is where each stands in the field he was
    /// chosen from.
    pub(crate) fn vote(&self, rng: &WorldRng, round: u64, voters: &[Voter], field: &[Candidate], z: &[[f64; 6]]) -> Vec<f64> {
        let mut votes = vec![0.0; field.len()];
        for &voter in voters {
            let likes = self.likes(rng, round, voter, field, z);
            if let Some(k) = first(&likes) {
                votes[k] += 1.0;
            }
        }
        let cast: f64 = votes.iter().sum();
        if cast > 0.0 {
            votes.iter_mut().for_each(|v| *v /= cast);
        }
        votes
    }

    /// The eleven most often named when every voter names a full side: indices into `field`
    /// in `ELEVEN`'s order, with the share of ballots each was on.
    pub(crate) fn side(&self, rng: &WorldRng, round: u64, voters: &[Voter], field: &[Candidate], z: &[[f64; 6]]) -> Vec<(usize, f64)> {
        let mut votes = vec![0.0; field.len()];
        for &voter in voters {
            let mut likes = self.likes(rng, round, voter, field, z);
            for (slot, places) in ELEVEN {
                for _ in 0..places {
                    let there: Vec<Option<f64>> = likes.iter().zip(field).map(|(like, c)| like.filter(|_| c.slot == slot)).collect();
                    let Some(k) = first(&there) else { break };
                    votes[k] += 1.0 / voters.len() as f64;
                    likes[k] = None;
                }
            }
        }
        eleven(field, &votes).into_iter().map(|k| (k, votes[k])).collect()
    }
}

/// The best liked, the earlier on a tie.
fn first(likes: &[Option<f64>]) -> Option<usize> {
    let mut best: Option<(usize, f64)> = None;
    for (k, like) in likes.iter().enumerate() {
        if let Some(like) = *like && best.is_none_or(|(_, most)| like > most) {
            best = Some((k, like));
        }
    }
    best.map(|(k, _)| k)
}

/// The best eleven by `score`, slot by slot; a slot nobody plays stays empty.
pub(crate) fn eleven(field: &[Candidate], score: &[f64]) -> Vec<usize> {
    ELEVEN.iter().flat_map(|&(slot, places)| {
        let mut there: Vec<usize> = (0..field.len()).filter(|&k| field[k].slot == slot).collect();
        there.sort_by(|&a, &b| score[b].total_cmp(&score[a]).then(field[a].person.cmp(&field[b].person)));
        there.truncate(places);
        there
    }).collect()
}

/// The monthly award's shortlist: the eight best by marks, with half as much for goals.
pub(crate) const SHORTLIST: usize = 8;

pub(crate) fn shortlist(z: &[[f64; 6]]) -> Vec<usize> {
    let score = |k: usize| z[k][Measure::Mark as usize] + 0.5 * z[k][Measure::Goals as usize];
    let mut order: Vec<usize> = (0..z.len()).collect();
    order.sort_by(|&a, &b| score(b).total_cmp(&score(a)).then(a.cmp(&b)));
    order.truncate(SHORTLIST);
    order.sort_unstable();
    order
}

/// What the panel, the captains and the public each count for in the monthly award.
pub(crate) const MONTHLY: [f64; 3] = [0.45, 0.45, 0.10];

/// The public's vote: a share each by `exp` of the goals, the marks and the shirt.
pub(crate) fn public_vote(z: &[[f64; 6]]) -> Vec<f64> {
    let pull = |z: &[f64; 6]| libm::exp(z[Measure::Goals as usize] + 0.5 * z[Measure::Mark as usize] + 0.3 * z[Measure::Halo as usize]);
    let all: f64 = z.iter().map(pull).sum();
    z.iter().map(|z| pull(z) / all).collect()
}

/// A number for one award of one season, so no two share a draw.
pub(crate) fn round(season: u16, division: u8, award: u8, month: u8) -> u64 {
    u64::from(season) << 24 | u64::from(division) << 16 | u64::from(award) << 8 | u64::from(month)
}

/// The candidates that share the most of a count, largest first.
pub(crate) fn placed(shares: &[f64]) -> Vec<(usize, f64)> {
    let mut order: Vec<(usize, f64)> = shares.iter().copied().enumerate().filter(|(_, s)| *s > 0.0).collect();
    order.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    order
}

/// A tally of whole numbers with its leaders: the golden boot and glove. All who share the
/// most win.
pub(crate) fn leaders(tally: &BTreeMap<PersonId, u32>, places: usize) -> Vec<(PersonId, u32)> {
    let mut order: Vec<(PersonId, u32)> = tally.iter().map(|(&p, &n)| (p, n)).filter(|(_, n)| *n > 0).collect();
    order.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let cut = order.get(places.saturating_sub(1)).map_or(0, |(_, n)| *n);
    order.retain(|(_, n)| *n >= cut);
    order
}

#[cfg(test)]
mod tests {
    use super::*;

    fn showing(grade: f64, result: i8) -> Showing {
        Showing { pos: Pos::CB, grade, goals: 0, result, sent_off: false, late_winner: false, halo: 0.0 }
    }

    /// Worked by hand from spec 10 §5.4's formula with the fitted result term.
    #[test]
    fn a_mark_is_the_papers_arithmetic() {
        let local = &OUTLETS[2];
        assert!((opinion(&showing(6.5, 0), local) - 6.15).abs() < 1e-12, "an ordinary game in a draw");
        // 6.15 + 0.55·1 + 0.95.
        assert!((opinion(&showing(7.5, 1), local) - 7.65).abs() < 1e-12);
        // The same game by a midfielder in a defeat: 6.15 + 0.5·0.55 − 0.95.
        let quiet = Showing { pos: Pos::DM, ..showing(7.5, -1) };
        assert!((opinion(&quiet, local) - 5.475).abs() < 1e-12);
        // Two goals count and a third does not; a red card costs two.
        let goals = |n| Showing { goals: n, ..showing(6.5, 0) };
        assert!((opinion(&goals(2), local) - 7.25).abs() < 1e-12);
        assert_eq!(opinion(&goals(3), local), opinion(&goals(2), local));
        assert!((opinion(&Showing { sent_off: true, ..showing(6.5, 0) }, local) - 4.15).abs() < 1e-12);
        // The gap between winner and loser at one grade is twice the result term.
        for outlet in &OUTLETS {
            let gap = opinion(&showing(7.0, 1), outlet) - opinion(&showing(7.0, -1), outlet);
            assert!((gap - 2.0 * RESULT * outlet.result).abs() < 1e-12);
        }
    }

    /// Marks are halves from 1 to 10, the same for the same draw, and spread about the
    /// opinion by the noise and the rounding: variance 0.40² + 0.5²/12.
    #[test]
    fn marks_are_halves_and_spread_as_they_should() {
        let rng = WorldRng::new(9);
        let seen = showing(7.0, 0);
        let mean = opinion(&seen, &OUTLETS[0]);
        let n = 20_000;
        let (mut sum, mut square) = (0.0, 0.0);
        for k in 0..n {
            let m = marks(&rng, 7, PersonId(k), &seen);
            assert_eq!(m, marks(&rng, 7, PersonId(k), &seen));
            assert!(m.iter().all(|m| (2.0 * m).fract() == 0.0 && (1.0..=10.0).contains(m)));
            sum += m[0];
            square += (m[0] - mean).powi(2);
        }
        let (average, variance) = (sum / n as f64, square / n as f64);
        let expected: f64 = 0.16 + 0.25 / 12.0;
        assert!((average - mean).abs() < 4.0 * (expected / n as f64).sqrt(), "{average} against {mean}");
        assert!((variance - expected).abs() < 4.0 * expected * (2.0 / n as f64).sqrt(), "{variance}");
    }

    fn field(n: u64) -> Vec<Candidate> {
        (0..n).map(|k| Candidate {
            person: PersonId(k + 1),
            team: TeamId(k % 20),
            slot: ELEVEN[(k % 6) as usize].0,
            measures: std::array::from_fn(|m| ((k * 7 + m as u64 * 3) % 11) as f64),
        }).collect()
    }

    #[test]
    fn a_vote_is_a_share_of_one_and_nobody_votes_at_home() {
        let rng = WorldRng::new(3);
        let field = field(60);
        let z = standardised(&field);
        let club = TeamId(4);
        let captain = [Voter { number: 1, club: Some(club) }];
        for round in 0..200 {
            let votes = CAPTAINS.vote(&rng, round, &captain, &field, &z);
            assert!((votes.iter().sum::<f64>() - 1.0).abs() < 1e-12);
            assert!(field.iter().zip(&votes).all(|(c, v)| c.team != club || *v == 0.0));
        }
        let alone: Vec<Candidate> = field.iter().filter(|c| c.team == club).cloned().collect();
        let z = standardised(&alone);
        assert_eq!(CAPTAINS.vote(&rng, 1, &captain, &alone, &z).iter().sum::<f64>(), 0.0, "nobody he may name");
        assert!((public_vote(&z).iter().sum::<f64>() - 1.0).abs() < 1e-12);
        assert!((MONTHLY.iter().sum::<f64>() - 1.0).abs() < 1e-12);
    }

    /// Two candidates `d` apart to every voter, whose tastes cancel between men in the same
    /// kind of place: each votes for the better by Φ(d / (σ√2)).
    #[test]
    fn a_better_man_wins_as_often_as_the_noise_lets_him() {
        let rng = WorldRng::new(5);
        let man = |k: u64, grade: f64| Candidate {
            person: PersonId(k), team: TeamId(k), slot: Slot::Midfield, measures: [0.0, grade, 0.0, 0.0, 0.0, 0.0],
        };
        let two = [man(1, 0.0), man(2, 1.0)];
        // Two men stand one standard deviation either side of their mean.
        let z = standardised(&two);
        assert_eq!((z[0][1], z[1][1]), (-1.0, 1.0));
        let n = 20_000;
        let voters: Vec<Voter> = (0..n).map(|number| Voter { number, club: None }).collect();
        let share = CAPTAINS.vote(&rng, 1, &voters, &two, &z)[1];
        let d = 2.0 * CAPTAINS.weights[Measure::Grade as usize]
            + CAPTAINS.story * (told(&rng, 1, PersonId(2)) - told(&rng, 1, PersonId(1)));
        let expected = crate::medical::normal_cdf(d / (CAPTAINS.noise * std::f64::consts::SQRT_2));
        let error = (expected * (1.0 - expected) / n as f64).sqrt();
        assert!((share - expected).abs() < 4.0 * error, "{share} against {expected}");
    }

    #[test]
    fn a_side_fills_every_place_once() {
        assert_eq!(ELEVEN.iter().map(|(_, n)| n).sum::<usize>(), 11);
        let rng = WorldRng::new(3);
        let field = field(60);
        let z = standardised(&field);
        let voters: Vec<Voter> = (0..50).map(|number| Voter { number, club: Some(TeamId(number % 20)) }).collect();
        let side = PEERS.side(&rng, 1, &voters, &field, &z);
        assert_eq!(side.len(), 11);
        for (slot, places) in ELEVEN {
            assert_eq!(side.iter().filter(|(k, _)| field[*k].slot == slot).count(), places);
        }
        let mut people: Vec<_> = side.iter().map(|(k, _)| *k).collect();
        people.sort_unstable();
        people.dedup();
        assert_eq!(people.len(), 11);
    }

    #[test]
    fn level_leaders_share_it() {
        let tally: BTreeMap<_, _> = [(1, 20), (2, 23), (3, 23), (4, 0), (5, 12), (6, 20)].map(|(p, n)| (PersonId(p), n)).into();
        assert_eq!(leaders(&tally, 3), [(PersonId(2), 23), (PersonId(3), 23), (PersonId(1), 20), (PersonId(6), 20)]);
    }

    #[test]
    fn no_two_awards_share_a_number() {
        let mut seen = std::collections::BTreeSet::new();
        for season in 2026..2030 {
            for division in 1..=3 {
                for award in 1..=8 {
                    for month in 0..=12 {
                        assert!(seen.insert(round(season, division, award, month)));
                    }
                }
            }
        }
    }
}
