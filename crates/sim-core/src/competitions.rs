//! Competition tables and the qualification function (M4c P0, the
//! [pyramid plan](../../../planning/m4c-national-pyramids-plan.md#steps)).
//!
//! A world's fixtures carry their competition in their event id. Until now the ranges
//! were matched by hand in `league::tier_of`, `playoff_stage` and `cup_stage`. Here each
//! world declares one table instead: for every competition its kind, division, group and
//! local id range in the opening season and in later season blocks. The English table
//! reproduces the old ranges exactly (`the_english_table_reproduces_the_old_ranges`), so
//! every existing career keeps its hashes.
//!
//! Next season's divisions are one pure function, `qualify`, of the final tables, the
//! end-of-season ties and the pool draw, for any number of tiers. Groups, playouts and
//! barrages are part of its input from the start, so a new country declares its format
//! instead of adding code paths.

use std::collections::{BTreeMap, BTreeSet};

use crate::{EventId, TeamId, standings::TieBreak, v2::Level};

/// What a fixture is.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Kind {
    /// A league match: it counts in its division's (and group's) table.
    League,
    /// A promotion playoff: its winner goes up.
    Playoff,
    /// A relegation playout: its loser goes down.
    Playout,
    /// A tie between two divisions: its winner plays in the upper one next season.
    Barrage,
    /// An FA Cup tie.
    Cup,
    /// A tie of the national cups that `crate::cups` declares.
    NationalCup,
    /// A match in one of UEFA's competitions (`europe::Night`).
    Europe,
}

/// One competition of a world and the ids its fixtures take.
#[derive(Clone, Debug)]
pub(crate) struct Competition {
    pub kind: Kind,
    /// The division whose engine profile its matches use (1 the top).
    pub tier: u8,
    /// The group within the division, 0 for a division without groups.
    pub group: u8,
    /// Local ids (within a season block) in the opening season.
    pub opening: std::ops::Range<u64>,
    /// Local ids in every later season.
    pub later: std::ops::Range<u64>,
}

/// A world's competitions, most specific first: the first entry whose range holds a
/// fixture's local id is its competition, and an id in no entry is a top-division league
/// match.
pub(crate) struct Table {
    pub entries: &'static [Competition],
}

/// The local id of an event within its season block.
fn local(id: EventId) -> u64 {
    id.0 % crate::world::SEASON_EVENT_SPACING
}

const TOP: Competition = Competition { kind: Kind::League, tier: 1, group: 0, opening: 0..0, later: 0..0 };

impl Table {
    /// The competition of a fixture id, and its offset within that competition's range.
    pub fn find(&self, id: EventId) -> (&Competition, u64) {
        let local = local(id);
        for entry in self.entries {
            for range in [&entry.opening, &entry.later] {
                if range.contains(&local) {
                    return (entry, local - range.start);
                }
            }
        }
        (&TOP, local)
    }
}

const PLAYOFFS: u64 = crate::league::PLAYOFF_STAGES;
const CUP: u64 = crate::league::CUP_TIES;
const LEGS: u64 = crate::league::BARRAGE_LEGS;
/// The ids a declared bracket takes for each division: 70,000 + 100 a division in the
/// opening season, 8,000 + 100 a division later.
const BRACKET: u64 = 100;

const fn bracket(tier: u8) -> Competition {
    let first = BRACKET * tier as u64;
    Competition {
        kind: Kind::Playoff, tier, group: 0,
        opening: 70_000 + first..70_000 + first + BRACKET, later: 8_000 + first..8_000 + first + BRACKET,
    }
}

/// The first id of division `tier`'s declared bracket within a season's block.
pub(crate) fn bracket_base(tier: u8, opening: bool) -> u64 {
    let range = bracket(tier);
    if opening { range.opening.start } else { range.later.start }
}

/// A division's relegation playouts (Italy, M4c P6): 71,000 + 100 a division in the opening
/// season, 9,000 + 100 a division later.
const fn playouts(tier: u8) -> Competition {
    let first = BRACKET * tier as u64;
    Competition {
        kind: Kind::Playout, tier, group: 0,
        opening: 71_000 + first..71_000 + first + BRACKET, later: 9_000 + first..9_000 + first + BRACKET,
    }
}

/// The first id of division `tier`'s playouts within a season's block.
pub(crate) fn playout_base(tier: u8, opening: bool) -> u64 {
    let range = playouts(tier);
    if opening { range.opening.start } else { range.later.start }
}

/// A group of a division played in groups (M4c P4 on): 60,000 + 1,000 a group in the
/// opening season, 6,000 + 500 a group later.
const fn group(tier: u8, group: u8) -> Competition {
    let (opening, later) = (60_000 + 1_000 * group as u64, 6_000 + 500 * group as u64);
    Competition { kind: Kind::League, tier, group, opening: opening..opening + 1_000, later: later..later + 500 }
}

/// The first league fixture id of a group of the third division, within a season's block.
pub(crate) fn group_base(index: u8, opening: bool) -> u64 {
    let range = group(3, index);
    if opening { range.opening.start } else { range.later.start }
}
/// League One's playoffs: two two-legged semi-finals and a final.
pub(crate) const THIRD_PLAYOFFS: u64 = 5;

/// Every world's competitions. No two countries share a world, so one table serves them
/// all: a country's second and third divisions take the ranges England's first took, and
/// a single-league world only ever finds its top division. In England they are the
/// Championship and its playoffs, the FA Cup and League One (M4a, M4c P1). The second
/// division's league range also holds the ids past its playoffs, as `tier_of` always did.
pub(crate) const WORLD: Table = Table {
    entries: &[
        Competition { kind: Kind::Playoff, tier: 2, group: 0, opening: 29_000..29_000 + PLAYOFFS, later: 2_900..2_900 + PLAYOFFS },
        Competition { kind: Kind::Cup, tier: 1, group: 0, opening: 30_000..30_000 + CUP, later: 3_000..3_000 + CUP },
        Competition { kind: Kind::League, tier: 2, group: 0, opening: 20_000..30_000, later: 2_000..3_000 },
        // League One in a three-tier world (M4c P1). Two-tier worlds never use these ids.
        Competition { kind: Kind::Playoff, tier: 3, group: 0, opening: 49_000..49_000 + THIRD_PLAYOFFS, later: 4_900..4_900 + THIRD_PLAYOFFS },
        Competition { kind: Kind::League, tier: 3, group: 0, opening: 40_000..50_000, later: 4_000..5_000 },
        // Germany's relegation playoffs (M4c P2), each under the upper division's profile.
        Competition { kind: Kind::Barrage, tier: 1, group: 0, opening: 50_000..50_000 + LEGS, later: 5_000..5_000 + LEGS },
        Competition { kind: Kind::Barrage, tier: 2, group: 0, opening: 50_010..50_010 + LEGS, later: 5_010..5_010 + LEGS },
        // Third divisions played in groups (Spain, Turkey, Italy), declared playoff brackets
        // and Italy's playouts.
        group(3, 0), group(3, 1), group(3, 2),
        bracket(2), bracket(3),
        playouts(2), playouts(3),
        // The country's cup, at the same local ids in every season (M8). Second legs, rounds
        // and ties are told apart by `cups::Place`.
        Competition {
            kind: Kind::NationalCup, tier: 1, group: 0,
            opening: crate::cups::FIRST..crate::cups::FIRST + crate::cups::IDS,
            later: crate::cups::FIRST..crate::cups::FIRST + crate::cups::IDS,
        },
        // Our clubs' matches in Europe (M8), at the same local ids in every season too.
        Competition {
            kind: Kind::Europe, tier: 1, group: 0,
            opening: crate::europe::FIRST..crate::europe::FIRST + crate::europe::IDS,
            later: crate::europe::FIRST..crate::europe::FIRST + crate::europe::IDS,
        },
    ],
};

/// How one division (or each of its groups) ends a season.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct TierFormat {
    /// Clubs in each group; one entry for a division without groups.
    pub groups: &'static [usize],
    /// Automatic promotion places at the top of each group.
    pub up: usize,
    /// Clubs that go up through this division's playoffs, in all.
    pub playoff_up: usize,
    /// Automatic relegation places at the bottom of each group.
    pub down: usize,
    /// Clubs that go down through this division's playouts, in all.
    pub playout_down: usize,
    /// The barrage the club just above this division's automatic relegation places plays
    /// against a club of the division below.
    pub barrage: Option<BarrageRule>,
    /// The ties of this division's playoffs, in stage order, for countries that declare
    /// them (England's are in `world/playoffs.rs`).
    pub bracket: &'static [Tie],
    /// The stages of `bracket` whose winners go up.
    pub finals: &'static [u8],
    /// The draws `bracket` takes pairs from (Serie C's).
    pub draws: &'static [Draw],
    /// No playoffs are played when the club just below the automatic places is at least this
    /// many points clear of the next: it goes up as well (Serie B).
    pub clear: Option<i32>,
    /// Two-legged playouts between clubs of a group's foot, a first leg and then a second;
    /// the losers go down.
    pub playouts: &'static [Tie],
    /// A playout is not played when its clubs finished at least this many points apart: the
    /// lower one goes down.
    pub playout_gap: i32,
    /// Whether clubs that finished in the same place of different groups are separated by
    /// wins before goals (Serie C), rather than by goal difference.
    pub by_wins: bool,
    /// Whether the season runs through the international breaks to late April, to leave room
    /// for long playoffs (Serie C).
    pub early: bool,
}

/// A division that sends `up` clubs up from each group and `down` down, and nothing else.
const fn tier(groups: &'static [usize], up: usize, down: usize) -> TierFormat {
    TierFormat {
        groups, up, playoff_up: 0, down, playout_down: 0, barrage: None, bracket: &[], finals: &[],
        draws: &[], clear: None, playouts: &[], playout_gap: i32::MAX, by_wins: false, early: false,
    }
}

/// Who takes one side of a playoff tie.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Slot {
    /// The club in this place of the final table (1 the champions), or of its first group's.
    Place(u8),
    /// The club in this place of this group's final table (groups count from 0).
    Seat(u8, u8),
    /// The winner of the tie settled at this stage.
    Winner(u8),
    /// The better- or worse-placed of two ties' winners.
    Better(u8, u8),
    Worse(u8, u8),
    /// The club ranked here (1 the best) among those that take these slots.
    Rank(&'static [Slot], u8),
    /// The club in this position of a draw (`TierFormat::draws`, `draw`), from 0.
    Drawn(u8, u8),
    /// The national cup's entrant (`cup_berth`).
    Cup,
}

/// A draw for one round of a bracket. The seeds are kept apart and host the second legs;
/// without seeds the draw is free.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Draw {
    pub seeds: &'static [Slot],
    /// How many of `others`, the best placed, are seeded as well.
    pub best: u8,
    pub others: &'static [Slot],
}

/// The order of a draw: positions 0 and 1 meet, 2 and 3, and so on, the host of the second
/// leg first. `others` come best placed first and `unit(k)` is the k-th uniform draw.
pub(crate) fn draw(
    mut seeds: Vec<TeamId>,
    best: u8,
    mut others: Vec<TeamId>,
    unit: impl Fn(u32) -> f64,
) -> Vec<TeamId> {
    seeds.extend(others.drain(..usize::from(best)));
    for i in (1..others.len()).rev() {
        others.swap(i, ((unit(i as u32) * (i + 1) as f64) as usize).min(i));
    }
    if seeds.is_empty() {
        return others;
    }
    seeds.into_iter().zip(others).flat_map(|(seed, other)| [seed, other]).collect()
}

/// Who takes the cup's place in Serie C's playoffs: the winner, then the losing finalist,
/// each only if it finished below 3rd and clear of relegation and the playouts (above
/// `safe` places from the top); failing both, 4th of the winner's group. `tables` are the
/// groups' final orders and `open` says who may go up at all.
pub(crate) fn cup_berth(
    tables: &[Vec<TeamId>],
    safe: usize,
    finalists: &[TeamId],
    open: impl Fn(TeamId) -> bool,
) -> Option<TeamId> {
    let place = |team: TeamId| tables.iter().find_map(|table| table.iter().position(|&t| t == team));
    finalists.iter().copied()
        .find(|&team| open(team) && place(team).is_some_and(|place| (3..safe).contains(&place)))
        .or_else(|| {
            let winner = finalists.first()?;
            let group = tables.iter().find(|table| table.contains(winner))?;
            group.iter().copied().filter(|&team| open(team)).nth(3)
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Leg {
    Single,
    First,
    /// The second leg of the tie whose first is at this stage.
    Second(u8),
}

/// One match of a division's playoffs.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Tie {
    pub name: &'static str,
    pub home: Slot,
    pub away: Slot,
    pub leg: Leg,
    /// What settles it when it is level after 90 minutes.
    pub level: Level,
    /// What does instead when its clubs finished level on league points (Serie B).
    pub equal: Option<Level>,
    pub neutral: bool,
    /// Days after the Sunday on or after the division's last league match.
    pub days: i64,
}

/// The club of the division below that plays a barrage.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Challenger {
    /// The first below its promotion places.
    Place,
    /// The winner of its playoffs, settled at this stage.
    Playoff(u8),
}

/// A two-legged tie between two divisions, settled by extra time and penalties.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct BarrageRule {
    pub challenger: Challenger,
    /// Whether the upper division's club hosts the first leg.
    pub upper_first: bool,
    /// Each leg's days after the Sunday on or after the two divisions' last league match.
    pub days: [i64; 2],
}

impl TierFormat {
    /// Clubs that leave this division downwards each season, before any barrage.
    pub fn leaving_down(&self) -> usize {
        self.down * self.groups.len() + self.playout_down
    }

    /// Clubs that leave this division upwards each season, before any barrage.
    pub fn leaving_up(&self) -> usize {
        self.up * self.groups.len() + self.playoff_up
    }

    /// Clubs in the whole division.
    pub fn size(&self) -> usize {
        self.groups.iter().sum()
    }
}

/// A country without second teams in its divisions.
const NOWHERE: u8 = u8::MAX;

/// A world's divisions, top first, and how many pool clubs come up each season.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Format {
    pub tiers: Vec<TierFormat>,
    pub pool_up: usize,
    /// What separates clubs level on points.
    pub level: crate::standings::TieBreak,
    /// The highest division a second team may play in, always below its first team's.
    pub second_teams: u8,
}

/// The English world under M4a: two played divisions and League One as the pool.
pub(crate) fn english_two_tiers() -> Format {
    Format {
        tiers: vec![
            tier(&[20], 0, 3),
            TierFormat { playoff_up: 1, ..tier(&[24], 2, 3) },
        ],
        pool_up: 3,
        level: TieBreak::GoalDifference,
        second_teams: NOWHERE,
    }
}

impl Format {
    /// Every boundary balances: the clubs a division sends down equal the clubs the one
    /// below sends up (a barrage swaps one for one), and the bottom division sends down as
    /// many as the pool sends up.
    pub fn check(&self) -> Result<(), QualifyError> {
        for (t, pair) in self.tiers.windows(2).enumerate() {
            if pair[0].leaving_down() != pair[1].leaving_up() {
                return Err(QualifyError::Boundary { tier: (t + 1) as u8 });
            }
        }
        match self.tiers.last() {
            Some(bottom) if bottom.leaving_down() == self.pool_up => Ok(()),
            _ => Err(QualifyError::Boundary { tier: self.tiers.len() as u8 }),
        }
    }
}

/// The three-tier English world (M4c P1): League One played, four down from it and
/// four drawn up from League Two.
pub(crate) fn english_three_tiers() -> Format {
    let mut format = english_two_tiers();
    format.tiers.push(TierFormat { playoff_up: 1, ..tier(&[24], 2, 4) });
    format.pool_up = 4;
    format
}

/// The English world's format for its number of played divisions (2 or 3).
pub(crate) fn english(tiers: u8) -> Format {
    if tiers >= 3 { english_three_tiers() } else { english_two_tiers() }
}

/// The German world (M4c P2): 18, 18 and 20 clubs, two straight up and down between the
/// divisions, a barrage below each of the upper two, and four down to the pool. The
/// second leg's host is the club with fewer days off before the first; the Bundesliga
/// club hosts the first leg of its tie and the 3. Liga club of the other, as in
/// 2022/23-2024/25 ([data note](../../../planning/m4c-germany-data.md)).
pub(crate) fn german() -> Format {
    let relegation = |upper_first, days| BarrageRule { challenger: Challenger::Place, upper_first, days };
    Format {
        tiers: vec![
            TierFormat { barrage: Some(relegation(true, [4, 8])), ..tier(&[18], 0, 2) },
            TierFormat { barrage: Some(relegation(false, [5, 9])), ..tier(&[18], 2, 2) },
            tier(&[20], 2, 4),
        ],
        pool_up: 4,
        level: TieBreak::GoalDifference,
        second_teams: 3,
    }
}

/// The French world (M4c P3): three divisions of 18, two straight up and down, and three
/// down to the pool. Ligue 2's and Ligue 3's playoffs send nobody up themselves: each
/// winner plays a barrage against the 16th of the division above, at home first. A
/// playoff match level after 90 minutes goes straight to penalties
/// ([data note](../../../planning/m4c-france-data.md)).
pub(crate) fn french() -> Format {
    const fn tie(name: &'static str, home: Slot, away: Slot, days: i64) -> Tie {
        Tie { name, home, away, leg: Leg::Single, level: Level::Penalties, equal: None, neutral: false, days }
    }
    const SECOND: &[Tie] = &[
        tie("Playoff first round", Slot::Place(4), Slot::Place(5), 2),
        tie("Playoff final", Slot::Place(3), Slot::Winner(0), 5),
    ];
    const THIRD: &[Tie] = &[
        tie("Playoff semi-final", Slot::Place(3), Slot::Place(6), 2),
        tie("Playoff semi-final", Slot::Place(4), Slot::Place(5), 2),
        tie("Playoff final", Slot::Better(0, 1), Slot::Worse(0, 1), 5),
    ];
    let barrage = |stage, days| Some(BarrageRule { challenger: Challenger::Playoff(stage), upper_first: false, days });
    Format {
        tiers: vec![
            TierFormat { barrage: barrage(1, [10, 14]), ..tier(&[18], 0, 2) },
            TierFormat { barrage: barrage(2, [9, 13]), bracket: SECOND, ..tier(&[18], 2, 2) },
            TierFormat { bracket: THIRD, ..tier(&[18], 2, 3) },
        ],
        pool_up: 3,
        level: TieBreak::GoalDifference,
        second_teams: NOWHERE,
    }
}

/// A two-legged tie: the lower-placed club at home first, so the club the rules favour is
/// always at home in the deciding leg.
const fn legs(name: &'static str, low: Slot, high: Slot, first: u8, level: Level, days: [i64; 2]) -> [Tie; 2] {
    [
        Tie { name, home: low, away: high, leg: Leg::First, level, equal: None, neutral: false, days: days[0] },
        Tie { name, home: high, away: low, leg: Leg::Second(first), level, equal: None, neutral: false, days: days[1] },
    ]
}

/// The Spanish world (M4c P4): 20 and 22 clubs, and Primera Federación in two groups of
/// 20. Three go up from the Segunda, the third through the playoffs of 3rd to 6th; each
/// group's winner goes up from Primera Federación with the two winners of a playoff that
/// crosses the groups. Every tie has two legs and extra time, and one still level then
/// goes to the club that finished higher, which is at home second
/// ([data note](../../../planning/m4c-spain-data.md)).
pub(crate) fn spanish() -> Format {
    const LEVEL: Level = Level::HomeAfterExtraTime;
    const SEMI: &str = "Playoff semi-final";
    const FINAL: &str = "Playoff final";
    const A: [Tie; 2] = legs(SEMI, Slot::Place(6), Slot::Place(3), 0, LEVEL, [3, 6]);
    const B: [Tie; 2] = legs(SEMI, Slot::Place(5), Slot::Place(4), 2, LEVEL, [4, 7]);
    const C: [Tie; 2] = legs(FINAL, Slot::Worse(1, 3), Slot::Better(1, 3), 4, LEVEL, [10, 14]);
    const SECOND: &[Tie] = &[A[0], A[1], B[0], B[1], C[0], C[1]];
    const D: [Tie; 2] = legs(SEMI, Slot::Seat(1, 5), Slot::Seat(0, 2), 0, LEVEL, [7, 14]);
    const E: [Tie; 2] = legs(SEMI, Slot::Seat(0, 4), Slot::Seat(1, 3), 2, LEVEL, [7, 14]);
    const F: [Tie; 2] = legs(SEMI, Slot::Seat(0, 5), Slot::Seat(1, 2), 4, LEVEL, [7, 14]);
    const G: [Tie; 2] = legs(SEMI, Slot::Seat(1, 4), Slot::Seat(0, 3), 6, LEVEL, [7, 14]);
    const H: [Tie; 2] = legs(FINAL, Slot::Worse(1, 3), Slot::Better(1, 3), 8, LEVEL, [21, 28]);
    const I: [Tie; 2] = legs(FINAL, Slot::Worse(5, 7), Slot::Better(5, 7), 10, LEVEL, [21, 28]);
    const THIRD: &[Tie] = &[
        D[0], D[1], E[0], E[1], F[0], F[1], G[0], G[1], H[0], H[1], I[0], I[1],
    ];
    Format {
        tiers: vec![
            tier(&[20], 0, 3),
            TierFormat { playoff_up: 1, bracket: SECOND, finals: &[5], ..tier(&[22], 2, 4) },
            TierFormat { playoff_up: 2, bracket: THIRD, finals: &[9, 11], ..tier(&[20, 20], 1, 5) },
        ],
        pool_up: 10,
        level: TieBreak::HeadToHead,
        second_teams: 2,
    }
}

/// The Turkish world (M4c P5): 18 and 20 clubs, and the 2. Lig in groups of 18 and 17
/// (one club has the week off). Three go up from the 1. Lig: 4th to 7th play off for a
/// final on neutral ground against 3rd. Each 2. Lig group sends up its winner and the
/// winner of its own playoffs. Ties end with extra time and penalties. The TFF has not
/// dated the playoffs; these are provisional
/// ([data note](../../../planning/m4c-turkey-data.md)).
pub(crate) fn turkish() -> Format {
    const LEVEL: Level = Level::ExtraTime;
    const fn once(name: &'static str, home: Slot, away: Slot, neutral: bool, days: i64) -> Tie {
        Tie { name, home, away, leg: Leg::Single, level: LEVEL, equal: None, neutral, days }
    }
    const FIRST: &str = "Playoff first round";
    const SEMI: &str = "Playoff semi-final";
    const FINAL: &str = "Playoff final";
    const A: [Tie; 2] = legs(SEMI, Slot::Worse(0, 1), Slot::Better(0, 1), 2, LEVEL, [8, 12]);
    const SECOND: &[Tie] = &[
        once(FIRST, Slot::Place(4), Slot::Place(7), false, 4),
        once(FIRST, Slot::Place(5), Slot::Place(6), false, 4),
        A[0], A[1],
        once(FINAL, Slot::Place(3), Slot::Winner(3), true, 18),
    ];
    const B: [Tie; 2] = legs(SEMI, Slot::Seat(0, 5), Slot::Seat(0, 2), 0, LEVEL, [4, 8]);
    const C: [Tie; 2] = legs(SEMI, Slot::Seat(0, 4), Slot::Seat(0, 3), 2, LEVEL, [4, 8]);
    const D: [Tie; 2] = legs(SEMI, Slot::Seat(1, 5), Slot::Seat(1, 2), 5, LEVEL, [4, 8]);
    const E: [Tie; 2] = legs(SEMI, Slot::Seat(1, 4), Slot::Seat(1, 3), 7, LEVEL, [4, 8]);
    const THIRD: &[Tie] = &[
        B[0], B[1], C[0], C[1], once(FINAL, Slot::Winner(1), Slot::Winner(3), true, 14),
        D[0], D[1], E[0], E[1], once(FINAL, Slot::Winner(6), Slot::Winner(8), true, 14),
    ];
    Format {
        tiers: vec![
            tier(&[18], 0, 3),
            TierFormat { playoff_up: 1, bracket: SECOND, finals: &[4], ..tier(&[20], 2, 4) },
            TierFormat { playoff_up: 2, bracket: THIRD, finals: &[4, 9], ..tier(&[18, 17], 1, 3) },
        ],
        pool_up: 6,
        level: TieBreak::HeadToHead,
        second_teams: NOWHERE,
    }
}

/// The Italian world (M4c P6): 20 and 20 clubs, and Serie C in three groups of 20. A level
/// tie goes to the better-placed club, always at home in the deciding match, after extra time
/// in Serie B's preliminary round. Only Serie C's last four go on to penalties, as Serie B's
/// final and playout do between clubs that finished level on points
/// ([data note](../../../planning/m4c-italy-data.md)). The playoff dates are provisional.
///
/// Serie B sends up two and the winner of a playoff of 3rd to 8th, unless 3rd is 15 points
/// clear of 4th, and sends down three and the loser of 16th v 17th, unless they are five
/// apart. Serie C sends up its group winners and one of 28: 2nd to 10th of each group and the
/// cup's entrant, in two rounds inside the groups, two drawn national rounds, and drawn
/// semi-finals and final. Each group's last goes down with the losers of 16th v 19th and
/// 17th v 18th, unless they are nine apart.
pub(crate) fn italian() -> Format {
    const fn once(name: &'static str, home: Slot, away: Slot, days: i64) -> Tie {
        Tie { name, home, away, leg: Leg::Single, level: Level::Home, equal: None, neutral: false, days }
    }
    /// Level on league points as well: extra time and penalties.
    const fn deciding([first, second]: [Tie; 2]) -> [Tie; 2] {
        [first, Tie { equal: Some(Level::ExtraTime), ..second }]
    }
    const EARLY: &str = "Playoff preliminary round";
    const SEMI: &str = "Playoff semi-final";
    const FINAL: &str = "Playoff final";
    const PLAYOUT: &str = "Relegation playout";
    const A: [Tie; 2] = legs(SEMI, Slot::Winner(1), Slot::Place(3), 2, Level::Home, [5, 9]);
    const B: [Tie; 2] = legs(SEMI, Slot::Winner(0), Slot::Place(4), 4, Level::Home, [6, 10]);
    const C: [Tie; 2] = deciding(legs(FINAL, Slot::Worse(3, 5), Slot::Better(3, 5), 6, Level::Home, [14, 18]));
    const SECOND: &[Tie] = &[
        Tie { level: Level::HomeAfterExtraTime, ..once(EARLY, Slot::Place(5), Slot::Place(8), 2) },
        Tie { level: Level::HomeAfterExtraTime, ..once(EARLY, Slot::Place(6), Slot::Place(7), 2) },
        A[0], A[1], B[0], B[1], C[0], C[1],
    ];
    const SECOND_OUT: &[Tie] = &deciding(legs(PLAYOUT, Slot::Place(17), Slot::Place(16), 0, Level::Home, [5, 12]));

    const FIRST_ROUND: &str = "Playoff group round 1";
    const SECOND_ROUND: &str = "Playoff group round 2";
    const fn first_round(g: u8) -> [Tie; 3] {
        [
            once(FIRST_ROUND, Slot::Seat(g, 5), Slot::Seat(g, 10), 7),
            once(FIRST_ROUND, Slot::Seat(g, 6), Slot::Seat(g, 9), 7),
            once(FIRST_ROUND, Slot::Seat(g, 7), Slot::Seat(g, 8), 7),
        ]
    }
    const fn second_round(field: &'static [Slot]) -> [Tie; 2] {
        [
            once(SECOND_ROUND, Slot::Rank(field, 1), Slot::Rank(field, 4), 10),
            once(SECOND_ROUND, Slot::Rank(field, 2), Slot::Rank(field, 3), 10),
        ]
    }
    const FIELDS: [&[Slot]; 3] = [
        &[Slot::Seat(0, 4), Slot::Winner(0), Slot::Winner(1), Slot::Winner(2)],
        &[Slot::Seat(1, 4), Slot::Winner(3), Slot::Winner(4), Slot::Winner(5)],
        &[Slot::Seat(2, 4), Slot::Winner(6), Slot::Winner(7), Slot::Winner(8)],
    ];
    /// The two legs of pair `pair` of draw `draw`, the first at stage `first`.
    const fn drawn(name: &'static str, draw: u8, pair: u8, first: u8, level: Level, days: [i64; 2]) -> [Tie; 2] {
        legs(name, Slot::Drawn(draw, 2 * pair + 1), Slot::Drawn(draw, 2 * pair), first, level, days)
    }
    const DRAWS: &[Draw] = &[
        Draw {
            seeds: &[Slot::Seat(0, 3), Slot::Seat(1, 3), Slot::Seat(2, 3), Slot::Cup],
            best: 1,
            others: &[
                Slot::Winner(9), Slot::Winner(10), Slot::Winner(11), Slot::Winner(12), Slot::Winner(13), Slot::Winner(14),
            ],
        },
        Draw {
            seeds: &[Slot::Seat(0, 2), Slot::Seat(1, 2), Slot::Seat(2, 2)],
            best: 1,
            others: &[Slot::Winner(16), Slot::Winner(18), Slot::Winner(20), Slot::Winner(22), Slot::Winner(24)],
        },
        Draw { seeds: &[], best: 0, others: &[Slot::Winner(26), Slot::Winner(28), Slot::Winner(30), Slot::Winner(32)] },
        Draw { seeds: &[], best: 0, others: &[Slot::Winner(34), Slot::Winner(36)] },
    ];
    const THIRD: [Tie; 39] = {
        const NATIONAL: [&str; 2] = ["Playoff national round 1", "Playoff national round 2"];
        let mut ties = [once(FIRST_ROUND, Slot::Seat(0, 5), Slot::Seat(0, 10), 7); 39];
        let mut g = 0;
        while g < 3 {
            let (first, second) = (first_round(g as u8), second_round(FIELDS[g]));
            ties[3 * g] = first[0];
            ties[3 * g + 1] = first[1];
            ties[3 * g + 2] = first[2];
            ties[9 + 2 * g] = second[0];
            ties[10 + 2 * g] = second[1];
            g += 1;
        }
        // Five, four, two and one two-legged ties from stage 15.
        let rounds = [
            (NATIONAL[0], 5, Level::Home, [14, 17]),
            (NATIONAL[1], 4, Level::Home, [21, 24]),
            (SEMI, 2, Level::ExtraTime, [28, 31]),
            (FINAL, 1, Level::ExtraTime, [37, 42]),
        ];
        let (mut stage, mut draw) = (15, 0);
        while draw < rounds.len() {
            let (name, pairs, level, days) = rounds[draw];
            let mut pair = 0;
            while pair < pairs {
                let tie = drawn(name, draw as u8, pair, stage as u8, level, days);
                ties[stage] = tie[0];
                ties[stage + 1] = tie[1];
                stage += 2;
                pair += 1;
            }
            draw += 1;
        }
        ties
    };
    const THIRD_OUT: [Tie; 12] = {
        let mut ties = [once(PLAYOUT, Slot::Place(16), Slot::Place(19), 14); 12];
        let mut k = 0;
        while k < 6 {
            let (g, down) = (k / 2, k % 2);
            let tie = legs(PLAYOUT, Slot::Seat(g, 19 - down), Slot::Seat(g, 16 + down), 2 * k, Level::Home, [14, 21]);
            ties[2 * k as usize] = tie[0];
            ties[2 * k as usize + 1] = tie[1];
            k += 1;
        }
        ties
    };
    Format {
        tiers: vec![
            tier(&[20], 0, 3),
            TierFormat {
                playoff_up: 1, bracket: SECOND, finals: &[7], clear: Some(15),
                playout_down: 1, playouts: SECOND_OUT, playout_gap: 5,
                ..tier(&[20], 2, 3)
            },
            TierFormat {
                playoff_up: 1, bracket: &THIRD, finals: &[38], draws: DRAWS, by_wins: true,
                playout_down: 6, playouts: &THIRD_OUT, playout_gap: 9, early: true,
                ..tier(&[20, 20, 20], 1, 1)
            },
        ],
        pool_up: 9,
        level: TieBreak::HeadToHead,
        second_teams: 2,
    }
}

/// A played barrage between division `upper` and the one below it.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Barrage {
    /// The upper division's club (just above its relegation places).
    pub upper: TeamId,
    /// The lower division's club.
    pub lower: TeamId,
    pub winner: TeamId,
}

/// Everything a season decided: final tables and end-of-season ties.
#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub(crate) struct Season {
    /// For each division, each group's final order, first to last.
    pub tables: Vec<Vec<Vec<TeamId>>>,
    /// For each division, its playoff winners (who go up).
    pub playoff_winners: Vec<Vec<TeamId>>,
    /// For each division, its playout losers (who go down).
    pub playout_losers: Vec<Vec<TeamId>>,
    /// For each division but the last, the barrage with the division below, if any.
    pub barrages: Vec<Option<Barrage>>,
    /// Pool clubs drawn up into the bottom division, in draw order.
    pub drawn: Vec<TeamId>,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum Why {
    Champions,
    Promoted,
    PlayoffWinner,
    Relegated,
    PlayoutLoser,
    BarrageWinner,
    BarrageLoser,
    Drawn,
}

/// A club changing division. `to` is `None` for the pool.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) struct Move {
    pub team: TeamId,
    /// The division it played in (1 the top); `None` for the pool.
    pub from: Option<u8>,
    pub to: Option<u8>,
    pub why: Why,
}

/// Next season's divisions, top first, and the pool below them.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(crate) struct Next {
    pub tiers: Vec<BTreeSet<TeamId>>,
    pub pool: BTreeSet<TeamId>,
    /// In a stable order: by division from the top, upward moves (automatic places in
    /// table order, then playoff winners), downward moves (automatic places in table
    /// order, then playout losers), then barrages and the pool draw.
    pub moves: Vec<Move>,
}

impl Next {
    #[cfg(test)]
    pub fn moved(&self, why: Why) -> Vec<TeamId> {
        self.moves.iter().filter(|m| m.why == why).map(|m| m.team).collect()
    }
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub(crate) enum QualifyError {
    #[error("division {tier} should have {expected} clubs in group {group}, found {found}")]
    GroupSize { tier: u8, group: usize, expected: usize, found: usize },
    #[error("division {tier} should have {expected} groups, found {found}")]
    Groups { tier: u8, expected: usize, found: usize },
    #[error("division {tier} should send up {expected} through its playoffs, found {found}")]
    Playoffs { tier: u8, expected: usize, found: usize },
    #[error("division {tier} should send down {expected} through its playouts, found {found}")]
    Playouts { tier: u8, expected: usize, found: usize },
    #[error("{0:?} cannot go up and down, or move twice")]
    MovedTwice(TeamId),
    #[error("{team:?} is not eligible for its division {tier} tie")]
    Ineligible { team: TeamId, tier: u8 },
    #[error("the barrage below division {0} is missing or should not be there")]
    Barrage(u8),
    #[error("the pool should send up {expected}, drew {found}")]
    Draw { expected: usize, found: usize },
    #[error("the format does not balance below division {tier}")]
    Boundary { tier: u8 },
    #[error("{0:?} is in two places")]
    Duplicate(TeamId),
    #[error("division {tier} would have {found} clubs next season, not {expected}")]
    SlotBalance { tier: u8, expected: usize, found: usize },
}

/// Next season's divisions from the season's results. Every input is checked against the
/// format: group sizes, the number of playoff winners and playout losers, who may take
/// part in which tie, and finally that each division keeps its size and every club is in
/// exactly one place (spec 08 §6.5's slot balance).
pub(crate) fn qualify(
    format: &Format,
    season: &Season,
    pool: &BTreeSet<TeamId>,
) -> Result<Next, QualifyError> {
    format.check()?;
    let tiers = format.tiers.len();
    let tier_no = |t: usize| (t + 1) as u8;
    let mut seen: BTreeSet<TeamId> = BTreeSet::new();
    let mut members: Vec<BTreeSet<TeamId>> = Vec::with_capacity(tiers);
    for (t, rule) in format.tiers.iter().enumerate() {
        let groups = season.tables.get(t).map(Vec::as_slice).unwrap_or(&[]);
        if groups.len() != rule.groups.len() {
            return Err(QualifyError::Groups { tier: tier_no(t), expected: rule.groups.len(), found: groups.len() });
        }
        let mut set = BTreeSet::new();
        for (g, table) in groups.iter().enumerate() {
            if table.len() != rule.groups[g] {
                return Err(QualifyError::GroupSize { tier: tier_no(t), group: g, expected: rule.groups[g], found: table.len() });
            }
            for &team in table {
                if !seen.insert(team) || pool.contains(&team) {
                    return Err(QualifyError::Duplicate(team));
                }
                set.insert(team);
            }
        }
        members.push(set);
    }

    let mut moves: Vec<Move> = Vec::new();
    let mut moving: BTreeSet<TeamId> = BTreeSet::new();
    fn add(moves: &mut Vec<Move>, moving: &mut BTreeSet<TeamId>, m: Move) -> Result<(), QualifyError> {
        if !moving.insert(m.team) {
            return Err(QualifyError::MovedTwice(m.team));
        }
        moves.push(m);
        Ok(())
    }
    for (t, rule) in format.tiers.iter().enumerate() {
        let groups = &season.tables[t];
        let up_to = (t > 0).then(|| tier_no(t - 1));
        let down_to = (t + 1 < tiers).then(|| tier_no(t + 1));
        let from = Some(tier_no(t));
        // Automatic places. The top tier has none upwards.
        let auto_up: BTreeSet<TeamId> = groups.iter().flat_map(|g| g[..rule.up].iter().copied()).collect();
        let auto_down: BTreeSet<TeamId> =
            groups.iter().flat_map(|g| g[g.len() - rule.down..].iter().copied()).collect();
        for g in groups {
            for (i, &team) in g[..rule.up].iter().enumerate() {
                let why = if i == 0 { Why::Champions } else { Why::Promoted };
                add(&mut moves, &mut moving, Move { team, from, to: up_to, why })?;
            }
        }
        let winners = season.playoff_winners.get(t).map(Vec::as_slice).unwrap_or(&[]);
        if winners.len() != rule.playoff_up {
            return Err(QualifyError::Playoffs { tier: tier_no(t), expected: rule.playoff_up, found: winners.len() });
        }
        for &team in winners {
            if !members[t].contains(&team) || auto_up.contains(&team) || auto_down.contains(&team) {
                return Err(QualifyError::Ineligible { team, tier: tier_no(t) });
            }
            add(&mut moves, &mut moving, Move { team, from, to: up_to, why: Why::PlayoffWinner })?;
        }
        for g in groups {
            for &team in &g[g.len() - rule.down..] {
                add(&mut moves, &mut moving, Move { team, from, to: down_to, why: Why::Relegated })?;
            }
        }
        let losers = season.playout_losers.get(t).map(Vec::as_slice).unwrap_or(&[]);
        if losers.len() != rule.playout_down {
            return Err(QualifyError::Playouts { tier: tier_no(t), expected: rule.playout_down, found: losers.len() });
        }
        for &team in losers {
            if !members[t].contains(&team) || auto_down.contains(&team) || auto_up.contains(&team) {
                return Err(QualifyError::Ineligible { team, tier: tier_no(t) });
            }
            add(&mut moves, &mut moving, Move { team, from, to: down_to, why: Why::PlayoutLoser })?;
        }
    }
    // Barrages: the upper club must stand just above its division's relegation places
    // (in a single-group division), the lower club must play in the division below and
    // not already be moving.
    for (t, rule) in format.tiers.iter().enumerate() {
        let barrage = season.barrages.get(t).copied().flatten();
        let below = t + 1 < tiers;
        match (rule.barrage.is_some() && below, barrage) {
            (false, None) => {}
            (true, Some(b)) => {
                let table = &season.tables[t][0];
                let spot = table.len() - rule.down - 1;
                if rule.groups.len() != 1 || table[spot] != b.upper {
                    return Err(QualifyError::Ineligible { team: b.upper, tier: tier_no(t) });
                }
                if !members[t + 1].contains(&b.lower) || moving.contains(&b.lower) {
                    return Err(QualifyError::Ineligible { team: b.lower, tier: tier_no(t + 1) });
                }
                if b.winner != b.upper && b.winner != b.lower {
                    return Err(QualifyError::Barrage(tier_no(t)));
                }
                if b.winner == b.lower {
                    add(&mut moves, &mut moving, Move { team: b.lower, from: Some(tier_no(t + 1)), to: Some(tier_no(t)), why: Why::BarrageWinner })?;
                    add(&mut moves, &mut moving, Move { team: b.upper, from: Some(tier_no(t)), to: Some(tier_no(t + 1)), why: Why::BarrageLoser })?;
                }
            }
            _ => return Err(QualifyError::Barrage(tier_no(t))),
        }
    }
    if season.drawn.len() != format.pool_up {
        return Err(QualifyError::Draw { expected: format.pool_up, found: season.drawn.len() });
    }
    for &team in &season.drawn {
        if !pool.contains(&team) {
            return Err(QualifyError::Ineligible { team, tier: tier_no(tiers) });
        }
        add(&mut moves, &mut moving, Move { team, from: None, to: Some(tier_no(tiers - 1)), why: Why::Drawn })?;
    }

    let mut next = members;
    let mut next_pool = pool.clone();
    for m in &moves {
        match m.from {
            Some(f) => next[usize::from(f) - 1].remove(&m.team),
            None => next_pool.remove(&m.team),
        };
        match m.to {
            Some(t) => next[usize::from(t) - 1].insert(m.team),
            None => next_pool.insert(m.team),
        };
    }
    let mut placed: BTreeSet<TeamId> = BTreeSet::new();
    for (t, rule) in format.tiers.iter().enumerate() {
        let expected = rule.size();
        if next[t].len() != expected {
            return Err(QualifyError::SlotBalance { tier: tier_no(t), expected, found: next[t].len() });
        }
        for &team in &next[t] {
            if !placed.insert(team) {
                return Err(QualifyError::Duplicate(team));
            }
        }
    }
    for &team in &next_pool {
        if !placed.insert(team) {
            return Err(QualifyError::Duplicate(team));
        }
    }
    Ok(Next { tiers: next, pool: next_pool, moves })
}

/// Reorder the season's tables, and correct its playoff winners, so that `qualify` moves
/// second teams as their rules say. `seconds` maps each second team to its first. A second
/// team may play only below its first team and no higher than `Format::second_teams`, so
/// one in a promotion place gives it up to the next club allowed to take it, and one whose
/// first team will not play above it next season goes down, saving the last club its group
/// would have relegated. Works from the top, since a second team's place depends on where
/// its first team ends. Returns the clubs that will play above the bottom division.
pub(crate) fn seat_second_teams(
    format: &Format,
    season: &mut Season,
    seconds: &BTreeMap<TeamId, TeamId>,
) -> BTreeSet<TeamId> {
    let mut above: BTreeSet<TeamId> = BTreeSet::new();
    // The clubs coming down into this division from the one above.
    let mut fallen: Vec<TeamId> = Vec::new();
    for t in 0..format.tiers.len() {
        // Into this division from the one below: second teams of clubs above it only.
        let here = t as u8 + 1;
        let may = |team: TeamId, above: &BTreeSet<TeamId>| {
            seconds.get(&team).is_none_or(|first| here >= format.second_teams && above.contains(first))
        };
        let up: Vec<TeamId> = match format.tiers.get(t + 1) {
            Some(below) => {
                let tables = &mut season.tables[t + 1];
                let mut winners = season.playoff_winners.get(t + 1).cloned().unwrap_or_default();
                let mut taken: Vec<TeamId> = Vec::new();
                for table in tables.iter_mut() {
                    let places: Vec<TeamId> = table.iter().copied()
                        .filter(|&team| may(team, &above) && !winners.contains(&team))
                        .take(below.up).collect();
                    table.sort_by_key(|team| !places.contains(team));
                    taken.extend(places);
                }
                // A playoff winner whose first team has come down since: the place goes to
                // the best-placed club left that may take it.
                for k in 0..winners.len() {
                    if !may(winners[k], &above)
                        && let Some(next) = best_placed(tables, |team| {
                            may(team, &above) && !taken.contains(&team) && !winners.contains(&team)
                        })
                    {
                        winners[k] = next;
                    }
                }
                taken.extend(&winners);
                if let Some(place) = season.playoff_winners.get_mut(t + 1) {
                    *place = winners;
                }
                taken
            }
            None => Vec::new(),
        };
        // Second teams of clubs that will not play above this division leave it, unless a
        // playout sends them down already.
        let beaten = season.playout_losers.get(t).cloned().unwrap_or_default();
        sink(&mut season.tables[t], format.tiers[t].down, |team| {
            seconds.get(&team).is_some_and(|first| !above.contains(first)) && !beaten.contains(&team)
        });
        if t + 1 == format.tiers.len() {
            break;
        }
        let down = format.tiers[t].down;
        let mut leaving: Vec<TeamId> = season.tables[t].iter()
            .flat_map(|table| table[table.len() - down..].iter().copied())
            .chain(season.playout_losers.get(t).into_iter().flatten().copied())
            .collect();
        above.extend(up);
        if let Some(tie) = season.barrages.get(t).copied().flatten().filter(|tie| tie.winner == tie.lower) {
            leaving.push(tie.upper);
            above.insert(tie.lower);
        }
        above.extend(season.tables[t].iter().flatten().filter(|team| !leaving.contains(team)));
        above.extend(fallen);
        fallen = leaving;
    }
    above
}

/// Move the clubs `leaves` picks to the foot of their tables, keeping the order otherwise.
/// One that finds its group's `down` places full takes another group's.
fn sink(tables: &mut [Vec<TeamId>], down: usize, leaves: impl Fn(TeamId) -> bool) {
    for table in tables.iter_mut() {
        table.sort_by_key(|&team| leaves(team));
    }
    let seat = |tables: &[Vec<TeamId>], foot: bool| {
        tables.iter().enumerate().find_map(|(g, table)| {
            let place = table.iter().enumerate()
                .position(|(i, &team)| (i + down >= table.len()) == foot && leaves(team) != foot)?;
            Some((g, place))
        })
    };
    while let (Some((g, i)), Some((h, j))) = (seat(tables, false), seat(tables, true)) {
        let (leaver, stayer) = (tables[g][i], tables[h][j]);
        (tables[g][i], tables[h][j]) = (stayer, leaver);
    }
}

/// The first club that `may` holds for, by place across a division's groups.
fn best_placed(tables: &[Vec<TeamId>], may: impl Fn(TeamId) -> bool) -> Option<TeamId> {
    (0..tables.iter().map(Vec::len).max()?)
        .flat_map(|place| tables.iter().filter_map(move |table| table.get(place).copied()))
        .find(|&team| may(team))
}

/// Next season's groups of a division, by travel: clubs keep last season's group where
/// there is room, newcomers fill the others in id order, and then pairs of clubs change
/// places while a swap shortens the total distance within the groups. `places` gives each
/// club's latitude and longitude.
pub(crate) fn regroup(
    members: &BTreeSet<TeamId>,
    sizes: &[usize],
    previous: &BTreeMap<TeamId, u8>,
    places: &BTreeMap<TeamId, [f64; 2]>,
) -> Vec<BTreeSet<TeamId>> {
    let mut groups: Vec<Vec<TeamId>> = sizes.iter().map(|_| Vec::new()).collect();
    let mut left = Vec::new();
    for &team in members {
        match previous.get(&team).map(|&g| usize::from(g)).filter(|&g| g < sizes.len() && groups[g].len() < sizes[g]) {
            Some(g) => groups[g].push(team),
            None => left.push(team),
        }
    }
    for team in left {
        let g = (0..sizes.len()).find(|&g| groups[g].len() < sizes[g]).expect("the groups hold the division");
        groups[g].push(team);
    }
    let km = |a: TeamId, b: TeamId| match (places.get(&a), places.get(&b)) {
        (Some(&a), Some(&b)) => distance(a, b),
        _ => 0.0,
    };
    let travel = |team: TeamId, group: &[TeamId]| group.iter().map(|&other| km(team, other)).sum::<f64>();
    // Each swap shortens the total, so this ends; the bound is a safeguard.
    for _ in 0..10 * members.len() {
        let mut best: Option<(f64, [(usize, usize); 2])> = None;
        for g in 0..groups.len() {
            for h in g + 1..groups.len() {
                for (i, &a) in groups[g].iter().enumerate() {
                    for (j, &b) in groups[h].iter().enumerate() {
                        let now = travel(a, &groups[g]) + travel(b, &groups[h]);
                        let then = travel(a, &groups[h]) + travel(b, &groups[g]) - 2.0 * km(a, b);
                        if then < now - 1.0 && best.as_ref().is_none_or(|(gain, _)| now - then > *gain) {
                            best = Some((now - then, [(g, i), (h, j)]));
                        }
                    }
                }
            }
        }
        let Some((_, [(g, i), (h, j)])) = best else { break };
        let (a, b) = (groups[g][i], groups[h][j]);
        (groups[g][i], groups[h][j]) = (b, a);
    }
    groups.into_iter().map(|group| group.into_iter().collect()).collect()
}

/// Kilometres between two points given as latitude and longitude, close enough at the
/// size of a country.
fn distance([lat, lon]: [f64; 2], [lat2, lon2]: [f64; 2]) -> f64 {
    const KM_A_DEGREE: f64 = 111.2;
    let north = lat2 - lat;
    let east = (lon2 - lon) * libm::cos((lat + lat2) / 2.0 * std::f64::consts::PI / 180.0);
    KM_A_DEGREE * libm::sqrt(north * north + east * east)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::SEASON_EVENT_SPACING;

    /// The ranges `league::tier_of`, `playoff_stage` and `cup_stage` matched by hand
    /// before the table, kept here as the reference.
    fn old_tier(local: u64) -> u8 {
        match local {
            20_000..30_000 | 2_000..3_000 => 2,
            // League One's new ranges, which no two-tier world uses.
            40_000..50_000 | 4_000..5_000 => 3,
            // The barrage below Germany's second division.
            50_010..50_012 | 5_010..5_012 => 2,
            // Groups and declared brackets, which no English world uses.
            60_000..63_000 | 6_000..7_500 | 70_300..70_400 | 8_300..8_400 => 3,
            70_200..70_300 | 8_200..8_300 => 2,
            // Italy's playouts.
            71_300..71_400 | 9_300..9_400 => 3,
            71_200..71_300 | 9_200..9_300 => 2,
            _ => 1,
        }
    }

    fn old_playoff(local: u64) -> Option<u64> {
        [29_000, 2_900].into_iter().find(|s| (*s..s + 7).contains(&local)).map(|s| local - s)
    }

    fn old_cup(local: u64) -> Option<u64> {
        [30_000, 3_000].into_iter().find(|s| (*s..s + 63).contains(&local)).map(|s| local - s)
    }

    #[test]
    fn the_english_table_reproduces_the_old_ranges() {
        for block in [0, SEASON_EVENT_SPACING, 7 * SEASON_EVENT_SPACING] {
            for local in 0..SEASON_EVENT_SPACING {
                let (entry, offset) = WORLD.find(EventId(block + local));
                assert_eq!(entry.tier, old_tier(local), "tier at {local}");
                let playoff = (entry.kind == Kind::Playoff && entry.tier == 2).then_some(offset);
                let declared = [70_200, 8_200].iter().any(|s| (*s..s + 200).contains(&local));
                assert_eq!(playoff.filter(|_| !declared), old_playoff(local), "playoff at {local}");
                let cup = (entry.kind == Kind::Cup).then_some(offset);
                assert_eq!(cup, old_cup(local), "cup at {local}");
                let league = matches!(entry.kind, Kind::League);
                let third_playoff = (49_000..49_005).contains(&local) || (4_900..4_905).contains(&local);
                // Germany's barrages, which no older world uses.
                let barrage = [50_000, 50_010, 5_000, 5_010].iter().any(|s| (*s..s + 2).contains(&local));
                assert_eq!(entry.kind == Kind::Barrage, barrage);
                // The national cups (M8), which no older career has.
                let national = (80_000..82_000).contains(&local);
                assert_eq!(entry.kind == Kind::NationalCup, national);
                // Europe's nights (M8), above them.
                let europe = (82_000..82_000 + crate::europe::IDS).contains(&local);
                assert_eq!(entry.kind == Kind::Europe, europe);
                let playout = [71_200, 9_200].iter().any(|s| (*s..s + 200).contains(&local));
                assert_eq!(entry.kind == Kind::Playout, playout);
                assert_eq!(league, old_playoff(local).is_none() && old_cup(local).is_none()
                    && !third_playoff && !barrage && !declared && !playout && !national && !europe);
            }
        }
    }

    #[test]
    fn the_english_ranges_hold_every_playoff_stage_and_cup_tie() {
        let len = |r: &std::ops::Range<u64>| r.end - r.start;
        let playoff = &WORLD.entries[0];
        let cup = &WORLD.entries[1];
        assert_eq!((len(&playoff.opening), len(&playoff.later)), (crate::league::PLAYOFF_STAGES, crate::league::PLAYOFF_STAGES));
        assert_eq!((len(&cup.opening), len(&cup.later)), (crate::league::CUP_TIES, crate::league::CUP_TIES));
    }

    fn teams(range: std::ops::Range<u64>) -> Vec<TeamId> {
        range.map(TeamId).collect()
    }

    fn english_season() -> (Season, BTreeSet<TeamId>) {
        let premier = teams(101..121);
        let championship = teams(701..725);
        let pool: BTreeSet<TeamId> = teams(801..825).into_iter().collect();
        let season = Season {
            tables: vec![vec![premier], vec![championship.clone()]],
            playoff_winners: vec![vec![], vec![championship[5]]],
            playout_losers: vec![vec![], vec![]],
            barrages: vec![None, None],
            drawn: vec![TeamId(805), TeamId(801), TeamId(820)],
        };
        (season, pool)
    }

    #[test]
    fn the_english_turn_moves_three_each_way() {
        let (season, pool) = english_season();
        let next = qualify(&english_two_tiers(), &season, &pool).unwrap();
        assert_eq!(next.moved(Why::Relegated), teams(118..121).into_iter().chain(teams(722..725)).collect::<Vec<_>>());
        assert_eq!(next.moved(Why::Champions), vec![TeamId(701)]);
        assert_eq!(next.moved(Why::Promoted), vec![TeamId(702)]);
        assert_eq!(next.moved(Why::PlayoffWinner), vec![TeamId(706)]);
        assert_eq!(next.moved(Why::Drawn), vec![TeamId(805), TeamId(801), TeamId(820)]);
        assert!(next.tiers[0].contains(&TeamId(706)) && next.tiers[1].contains(&TeamId(120)));
        assert!(next.tiers[1].contains(&TeamId(820)) && next.pool.contains(&TeamId(724)));
        assert_eq!((next.tiers[0].len(), next.tiers[1].len(), next.pool.len()), (20, 24, 24));
    }

    #[test]
    fn a_bad_season_is_refused() {
        let (season, pool) = english_season();
        let format = english_two_tiers();
        let mut s = season.clone();
        s.playoff_winners[1] = vec![TeamId(701)];
        assert_eq!(qualify(&format, &s, &pool), Err(QualifyError::Ineligible { team: TeamId(701), tier: 2 }));
        let mut s = season.clone();
        s.playoff_winners[1] = vec![TeamId(723)];
        assert!(matches!(qualify(&format, &s, &pool), Err(QualifyError::Ineligible { .. })));
        let mut s = season.clone();
        s.drawn.pop();
        assert_eq!(qualify(&format, &s, &pool), Err(QualifyError::Draw { expected: 3, found: 2 }));
        let mut s = season.clone();
        s.drawn[0] = TeamId(705);
        assert!(matches!(qualify(&format, &s, &pool), Err(QualifyError::Ineligible { .. })));
        let mut s = season.clone();
        s.tables[1][0][3] = TeamId(101);
        assert_eq!(qualify(&format, &s, &pool), Err(QualifyError::Duplicate(TeamId(101))));
        let mut s = season.clone();
        s.tables[0][0].pop();
        assert!(matches!(qualify(&format, &s, &pool), Err(QualifyError::GroupSize { .. })));
        let mut s = season;
        s.barrages[0] = Some(Barrage { upper: TeamId(117), lower: TeamId(703), winner: TeamId(703) });
        assert_eq!(qualify(&format, &s, &pool), Err(QualifyError::Barrage(1)));
    }

    #[test]
    fn a_format_that_loses_clubs_is_refused() {
        let mut format = english_two_tiers();
        assert_eq!(format.check(), Ok(()));
        format.tiers[1].up = 1;
        assert_eq!(format.check(), Err(QualifyError::Boundary { tier: 1 }));
        let mut format = english_two_tiers();
        format.pool_up = 4;
        assert_eq!(format.check(), Err(QualifyError::Boundary { tier: 2 }));
        assert_eq!(german().check(), Ok(()));
        assert_eq!(french().check(), Ok(()));
        assert_eq!(spanish().check(), Ok(()));
        assert_eq!(turkish().check(), Ok(()));
        assert_eq!(italian().check(), Ok(()));
        assert_eq!(english_three_tiers().check(), Ok(()));
    }

    #[test]
    fn a_barrage_winner_from_below_swaps_divisions() {
        let one = teams(401..419);
        let two = teams(4201..4219);
        let three = teams(4301..4321);
        let pool: BTreeSet<TeamId> = teams(4401..4425).into_iter().collect();
        let season = Season {
            tables: vec![vec![one.clone()], vec![two.clone()], vec![three.clone()]],
            playoff_winners: vec![vec![], vec![], vec![]],
            playout_losers: vec![vec![], vec![], vec![]],
            barrages: vec![
                // Bundesliga 16th v 2. Bundesliga 3rd: the 2. Bundesliga club wins.
                Some(Barrage { upper: one[15], lower: two[2], winner: two[2] }),
                // 2. Bundesliga 16th v 3. Liga 3rd: the 2. Bundesliga club stays up.
                Some(Barrage { upper: two[15], lower: three[2], winner: two[15] }),
            ],
            drawn: teams(4401..4405),
        };
        let next = qualify(&german(), &season, &pool).unwrap();
        assert!(next.tiers[0].contains(&two[2]) && next.tiers[1].contains(&one[15]));
        assert!(next.tiers[1].contains(&two[15]) && !next.tiers[1].contains(&three[2]));
        assert_eq!(next.moved(Why::BarrageWinner), vec![two[2]]);
        assert_eq!(next.moved(Why::BarrageLoser), vec![one[15]]);
        assert_eq!(next.tiers.iter().map(BTreeSet::len).collect::<Vec<_>>(), vec![18, 18, 20]);
        assert_eq!(next.pool.len(), 24);

        // The upper club must be the 16th, and the lower club cannot also be promoted.
        let mut wrong = season.clone();
        wrong.barrages[0] = Some(Barrage { upper: one[14], lower: two[2], winner: two[2] });
        assert!(matches!(qualify(&german(), &wrong, &pool), Err(QualifyError::Ineligible { .. })));
        let mut wrong = season;
        wrong.barrages[0] = Some(Barrage { upper: one[15], lower: two[0], winner: two[0] });
        assert!(matches!(qualify(&german(), &wrong, &pool), Err(QualifyError::Ineligible { .. })));
    }

    /// Second teams (M4c P2): one in a promotion place passes it down, and one whose
    /// first team comes down leaves instead of the last relegated club.
    #[test]
    fn second_teams_give_up_places_and_make_way() {
        let (one, two, three) = (teams(401..419), teams(4201..4219), teams(4301..4321));
        // 4301 is the second team of 4218 (relegated straight down); 4305 of 401.
        let seconds = BTreeMap::from([(three[0], two[17]), (three[4], one[0])]);
        let mut season = Season {
            tables: vec![vec![one.clone()], vec![two.clone()], vec![three.clone()]],
            playoff_winners: vec![vec![]; 3],
            playout_losers: vec![vec![]; 3],
            barrages: vec![
                Some(Barrage { upper: one[15], lower: two[2], winner: one[15] }),
                Some(Barrage { upper: two[15], lower: three[3], winner: two[15] }),
                None,
            ],
            drawn: teams(4401..4405),
        };
        let above = seat_second_teams(&german(), &mut season, &seconds);
        assert!(above.contains(&two[15]) && !above.contains(&two[17]));
        let third = &season.tables[2][0];
        assert_eq!(&third[..2], &three[1..3]);
        // 20th to 18th go down with the second team; 17th stays up.
        assert_eq!(&third[16..], &[three[17], three[18], three[19], three[0]]);
        let pool: BTreeSet<TeamId> = teams(4401..4425).into_iter().collect();
        let next = qualify(&german(), &season, &pool).unwrap();
        assert!(next.pool.contains(&three[0]) && next.tiers[2].contains(&three[16]));
        assert!(next.tiers[2].contains(&three[4]), "4305's first team is far above");
        assert!(next.tiers[1].contains(&three[1]) && next.tiers[1].contains(&three[2]));
    }

    /// Spain's second teams (M4c P4), which may play in the Segunda: a group winner goes up
    /// while its first team stays in LaLiga, a first team's relegation sends its second
    /// team down a division or stops it going up, and every division keeps its size.
    #[test]
    fn spanish_second_teams_stay_below_their_first_teams() {
        let (one, two) = (teams(201..221), teams(2201..2223));
        let (a, b) = (teams(2301..2321), teams(2321..2341));
        let pool: BTreeSet<TeamId> = teams(2401..2441).into_iter().collect();
        let season = |winners: [TeamId; 2]| Season {
            tables: vec![vec![one.clone()], vec![two.clone()], vec![a.clone(), b.clone()]],
            playoff_winners: vec![vec![], vec![two[3]], winners.to_vec()],
            playout_losers: vec![vec![]; 3],
            barrages: vec![None; 3],
            drawn: teams(2401..2411),
        };
        // a[0]'s first team stays up; b[0]'s is relegated from LaLiga; two[9]'s too.
        let seconds = BTreeMap::from([(a[0], one[4]), (b[0], one[18]), (two[9], one[19]), (two[0], one[0])]);
        let mut played = season([a[2], b[3]]);
        seat_second_teams(&spanish(), &mut played, &seconds);
        let next = qualify(&spanish(), &played, &pool).unwrap();
        assert_eq!(next.tiers.iter().map(BTreeSet::len).collect::<Vec<_>>(), vec![20, 22, 40]);
        assert!(next.tiers[1].contains(&a[0]), "its first team is still in LaLiga");
        assert!(next.tiers[2].contains(&b[0]) && next.tiers[1].contains(&b[1]), "the place passes down the group");
        assert!(next.tiers[2].contains(&two[9]), "its first team comes down into its division");
        assert!(next.tiers[1].contains(&two[18]), "19th stays up instead");
        assert!(next.tiers[1].contains(&two[0]) && next.tiers[0].contains(&two[1]) && next.tiers[0].contains(&two[2]));
        // A playoff winner whose first team has come down gives the place up as well.
        let seconds = BTreeMap::from([(a[2], one[17])]);
        let mut played = season([a[2], b[3]]);
        seat_second_teams(&spanish(), &mut played, &seconds);
        let next = qualify(&spanish(), &played, &pool).unwrap();
        assert!(next.tiers[2].contains(&a[2]) && next.tiers[1].contains(&a[1]));
    }

    /// Italy's season (M4c P6): `beaten` lost the playouts of Serie B and of Serie C's groups.
    fn italian_season() -> (Season, BTreeSet<TeamId>) {
        let (one, two) = (teams(301..321), teams(3201..3221));
        let groups = vec![teams(3301..3321), teams(3321..3341), teams(3341..3361)];
        let beaten = groups.iter().flat_map(|g| [g[18], g[16]]).collect();
        let season = Season {
            playoff_winners: vec![vec![], vec![two[4]], vec![groups[1][6]]],
            playout_losers: vec![vec![], vec![two[16]], beaten],
            barrages: vec![None; 3],
            tables: vec![vec![one], vec![two], groups],
            drawn: teams(3401..3410),
        };
        (season, teams(3401..3437).into_iter().collect())
    }

    #[test]
    fn the_italian_turn_moves_three_four_and_nine() {
        let (season, pool) = italian_season();
        let next = qualify(&italian(), &season, &pool).unwrap();
        assert_eq!(next.tiers.iter().map(BTreeSet::len).collect::<Vec<_>>(), vec![20, 20, 60]);
        let crossing = |from, to| next.moves.iter().filter(|m| (m.from, m.to) == (from, to)).count();
        assert_eq!([crossing(Some(1), Some(2)), crossing(Some(2), Some(1))], [3, 3]);
        assert_eq!([crossing(Some(2), Some(3)), crossing(Some(3), Some(2))], [4, 4]);
        assert_eq!([crossing(Some(3), None), crossing(None, Some(3))], [9, 9]);
    }

    /// Two second teams of one group make way when only one place there goes straight down:
    /// the other takes another group's, whose last club stays up. One that lost its playout
    /// goes down once, by it.
    #[test]
    fn italian_second_teams_make_way_across_the_groups() {
        let (played, pool) = italian_season();
        let two = &played.tables[1][0];
        let groups = &played.tables[2];
        // First teams relegated from Serie B, whose second teams are 3rd and 9th of one group
        // and beaten in another's playout.
        let seconds = BTreeMap::from([
            (groups[0][2], two[17]), (groups[0][8], two[18]), (groups[1][18], two[19]),
        ]);
        let mut season = played.clone();
        seat_second_teams(&italian(), &mut season, &seconds);
        let next = qualify(&italian(), &season, &pool).unwrap();
        assert_eq!(next.tiers.iter().map(BTreeSet::len).collect::<Vec<_>>(), vec![20, 20, 60]);
        assert!(seconds.keys().all(|second| next.pool.contains(second)));
        // Of the three last-placed clubs two stay up in their stead, whichever two.
        assert_eq!(groups.iter().filter(|g| next.pool.contains(&g[19])).count(), 1);
    }

    /// Every club of Serie C's playoffs enters once, every tie's winner goes on once, and the
    /// 28 clubs of the rules (NOIF art. 49) are those of 27 places and the cup.
    #[test]
    fn serie_c_playoffs_take_28_clubs_and_leave_one() {
        let format = italian();
        let rule = &format.tiers[2];
        fn feeds(slot: Slot, rule: &TierFormat) -> Vec<Slot> {
            match slot {
                Slot::Rank(field, _) => field.to_vec(),
                Slot::Drawn(draw, _) => [rule.draws[usize::from(draw)].seeds, rule.draws[usize::from(draw)].others].concat(),
                slot => vec![slot],
            }
        }
        let ties: Vec<&Tie> = rule.bracket.iter().filter(|tie| tie.leg != Leg::First).collect();
        assert_eq!((rule.bracket.len(), ties.len()), (39, 27), "28 clubs, each tie puts one out");
        let mut entered: BTreeMap<String, usize> = BTreeMap::new();
        for tie in &ties {
            for slot in [tie.home, tie.away] {
                // A slot shared by k clubs is asked for k times, each time for another of them.
                let field = feeds(slot, rule);
                for from in &field {
                    *entered.entry(format!("{from:?}")).or_default() += 360_360 / field.len();
                }
            }
        }
        assert!(entered.values().all(|&share| share == 360_360), "{entered:?}");
        let places = entered.keys().filter(|slot| !slot.starts_with("Winner")).count();
        let winners = entered.len() - places;
        assert_eq!((places, winners), (28, 26), "every winner but the last goes on");
        // Second legs follow their own first legs, with the hosts turned round.
        for tie in rule.bracket.iter().chain(rule.playouts).chain(format.tiers[1].bracket) {
            if let Leg::Second(first) = tie.leg {
                let ties = if rule.playouts.contains(tie) { rule.playouts } else if rule.bracket.contains(tie) { rule.bracket } else { format.tiers[1].bracket };
                let one = ties[usize::from(first)];
                assert_eq!((one.leg, one.home, one.away), (Leg::First, tie.away, tie.home));
                assert!(one.days < tie.days);
            }
        }
    }

    #[test]
    fn a_draw_keeps_the_seeds_apart_and_uses_everyone_once() {
        let unit = |k: u32| f64::from(k * 37 % 100) / 100.0;
        let (seeds, others) = (teams(1..5), teams(11..17));
        let order = draw(seeds.clone(), 1, others.clone(), unit);
        let hosts: Vec<TeamId> = order.iter().copied().step_by(2).collect();
        assert_eq!(hosts, [seeds, vec![others[0]]].concat(), "the best of the others is seeded");
        let mut all = order;
        all.sort_unstable();
        assert_eq!(all, [teams(1..5), teams(11..17)].concat());
        // A free draw of four is fair: over a grid of draws each pairing comes up a third
        // of the time.
        let mut together = 0;
        for i in 0..4 {
            for j in 0..3 {
                for k in 0..2 {
                    let unit = |n: u32| match n {
                        3 => (f64::from(i) + 0.5) / 4.0,
                        2 => (f64::from(j) + 0.5) / 3.0,
                        _ => (f64::from(k) + 0.5) / 2.0,
                    };
                    let order = draw(Vec::new(), 0, teams(1..5), unit);
                    let at = |n: u64| order.iter().position(|t| t.0 == n).unwrap();
                    together += usize::from(at(1) / 2 == at(2) / 2);
                }
            }
        }
        assert_eq!(together, 24 / 3);
    }

    /// C.U. and NOIF art. 49: a finalist in the top three, relegated or in a playout passes
    /// the cup's berth on, in the end to 4th of the winner's group.
    #[test]
    fn the_cup_berth_passes_down() {
        let tables = [teams(1..21), teams(21..41), teams(41..61)];
        let berth = |finalists: [u64; 2]| cup_berth(&tables, 15, &finalists.map(TeamId), |t| t.0 != 24).unwrap().0;
        assert_eq!(berth([4, 30]), 4);
        assert_eq!(berth([15, 30]), 15, "15th is clear of the playouts");
        assert_eq!(berth([3, 30]), 30, "3rd is in the national rounds already");
        assert_eq!(berth([16, 35]), 35);
        assert_eq!(berth([1, 40]), 4, "neither may take it");
        assert_eq!(berth([21, 40]), 25, "the 4th of its group may not go up");
    }

    #[test]
    fn regrouping_shortens_travel_and_keeps_the_sizes() {
        // Seven clubs in the west and six in the east, mixed up last season.
        let members: BTreeSet<TeamId> = teams(1..14).into_iter().collect();
        let places: BTreeMap<TeamId, [f64; 2]> = members.iter()
            .map(|&t| (t, [40.0, if t.0 % 2 == 1 { -5.0 } else { 3.0 } + t.0 as f64 / 100.0])).collect();
        let previous = members.iter().filter(|t| t.0 != 13).map(|&t| (t, u8::from(t.0 > 7))).collect();
        let groups = regroup(&members, &[7, 6], &previous, &places);
        assert_eq!(groups.iter().map(BTreeSet::len).collect::<Vec<_>>(), vec![7, 6]);
        assert!(groups.iter().all(|group| group.iter().all(|t| t.0 % 2 == group.first().unwrap().0 % 2)));
        assert_eq!(groups, regroup(&members, &[7, 6], &previous, &places));
        // Already sorted by travel, nobody moves.
        let settled = groups.iter().enumerate().flat_map(|(g, group)| group.iter().map(move |&t| (t, g as u8))).collect();
        assert_eq!(regroup(&members, &[7, 6], &settled, &places), groups);
        // Madrid to Barcelona is about 505 km.
        assert!((distance([40.4168, -3.7038], [41.3874, 2.1686]) - 505.0).abs() < 8.0);
    }

    #[test]
    fn groups_and_playouts_balance() {
        // Serie C's shape on a small scale: two groups of 6, each sending its winner up
        // and its last down, a playoff winner up and a playout loser per group down.
        let format = Format {
            tiers: vec![
                tier(&[6], 0, 3),
                TierFormat { playoff_up: 1, playout_down: 2, ..tier(&[6, 6], 1, 1) },
            ],
            pool_up: 4,
            level: TieBreak::GoalDifference,
            second_teams: NOWHERE,
        };
        let top = teams(1..7);
        let a = teams(11..17);
        let b = teams(21..27);
        let pool: BTreeSet<TeamId> = teams(31..40).into_iter().collect();
        let season = Season {
            tables: vec![vec![top], vec![a.clone(), b.clone()]],
            playoff_winners: vec![vec![], vec![b[2]]],
            playout_losers: vec![vec![], vec![a[4], b[3]]],
            barrages: vec![None, None],
            drawn: teams(31..35),
        };
        let next = qualify(&format, &season, &pool).unwrap();
        assert_eq!(next.moved(Why::Champions), vec![a[0], b[0]]);
        assert_eq!(next.moved(Why::PlayoutLoser), vec![a[4], b[3]]);
        assert_eq!(next.tiers[0].len(), 6);
        assert_eq!(next.tiers[1].len(), 12);
        assert_eq!(next.pool.len(), 9);
        // A playout loser cannot be one of the automatic relegation places.
        let mut wrong = season;
        wrong.playout_losers[1] = vec![a[5], b[3]];
        assert!(matches!(qualify(&format, &wrong, &pool), Err(QualifyError::MovedTwice(_) | QualifyError::Ineligible { .. })));
    }
}
