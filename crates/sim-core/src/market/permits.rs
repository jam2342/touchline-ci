//! Who may be registered and who may work here (market model 5, `planning/m5-market-plan.md`,
//! step T6): the leagues' squad lists, and the FA's points for a governing body endorsement.
//!
//! The endorsement tables are the FA's for men's players in 2026/27, in force from 15 June
//! 2026 (<https://www.thefa.com/-/media/files/thefaportal/governance-docs/registrations/gbe-2026-27/fa-mens-players-gbe-criteria-202627.ashx>),
//! and later seasons keep them. National teams' ranking bands are approximate.

use crate::fmath::Exact as _;
use serde::Serialize;

// Draw kinds in `SUB_MARKET`.
pub const ARRIVAL: u16 = 40;
pub const CAPS: u16 = 41;
pub const RECORD: u16 = 42;
pub const PANEL: u16 = 43;
pub const OWN: u16 = 44;

/// Points that earn an endorsement, and the fewest an exceptions panel will hear.
pub const ENOUGH: u8 = 15;
pub const HEARD: u8 = 10;
/// The share of hearings that end in one (*prior*, spec 06 §5.12).
pub const PANEL_YES: f64 = 0.35;
/// A player this long in the country is settled here and needs no endorsement.
pub const SETTLED_YEARS: f64 = 5.0;
/// Months registered here, before the end of the season he turns 21, that make a player
/// homegrown.
pub const HOMEGROWN_MONTHS: f64 = 36.0;

/// What a league lets a club register. `usize::MAX` where it has no such limit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Limits {
    /// The most players on its squad list, and the most of those who are not homegrown.
    pub players: usize,
    pub others: usize,
    /// The most players from outside the European Union and its agreements.
    pub outsiders: usize,
    /// The fewest of its own country's players, and the fewest homegrown ones.
    pub natives: usize,
    pub trained: usize,
    /// The most players of other countries on the list; a club may name the last of them
    /// only if this many of them are young (`YOUNG`).
    pub foreigners: usize,
    pub young: usize,
    /// A player born this many years before the season's first year, or later, needs no
    /// place: the country's own, and everyone else.
    pub free: i32,
    pub foreign_free: i32,
}

/// Everyone needs a place, whatever his age.
pub const NEVER: i32 = -1_000;
/// A foreigner counts as young if he was born this many years before the season's first year,
/// or later.
pub const YOUNG: i32 = 23;

impl Limits {
    /// The first birth year that needs no place on the list of `season`.
    pub fn free_from(&self, season: u16, native: bool) -> i32 {
        i32::from(season) - if native { self.free } else { self.foreign_free }
    }

    /// Whether a player born in the year `born` needs a place on the list of `season`.
    pub fn needs_place(&self, season: u16, born: i32, native: bool) -> bool {
        born < self.free_from(season, native)
    }

    /// Whether a list with `held` foreigners, `young` of them young, may name another.
    pub fn takes_foreigner(&self, held: usize, young: usize, he_is_young: bool) -> bool {
        held + 1 < self.foreigners || held + 1 == self.foreigners && young + usize::from(he_is_young) >= self.young
    }
}

/// A division's limits: 25 with eight homegrown in the top two, 22 with eight below.
pub const fn limits(division: u8) -> Limits {
    let players = if division <= 2 { 25 } else { 22 };
    Limits {
        players, others: players - 8, outsiders: usize::MAX, natives: 0, trained: 0,
        foreigners: usize::MAX, young: 0, free: 21, foreign_free: 21,
    }
}

/// The FA's places for players who fall short of an endorsement ("elite significant
/// contribution"), by the share of a club's league minutes its English players had.
pub fn places(division: u8, english: f64) -> u8 {
    let step = [0.35, 0.30, 0.25, 0.20].iter().filter(|&&bar| english >= bar).count() as u8;
    if division <= 2 { step } else { step.saturating_sub(2) }
}

/// The share of his club's minutes in his first year that frees a player's place.
pub fn frees(division: u8, under_21: bool) -> f64 {
    match (division, under_21) {
        (1, true) => 0.15,
        (1, false) => 0.30,
        (2, _) => 0.50,
        (3, _) => 0.60,
        _ => 0.70,
    }
}

/// The band of an English division in the FA's list of leagues.
pub fn band(division: u8) -> usize {
    match division {
        1 => 1,
        2 => 2,
        3 => 5,
        _ => 6,
    }
}

/// The band of the league a player of `level` plays in, in a country clubs here buy from.
pub fn band_abroad(country: &str, level: f64) -> usize {
    let (first, bar, below) = match country {
        "ESP" | "GER" | "FRA" => (1, 11.5, 4),
        "ITA" => (1, 11.5, 5),
        "POR" | "NED" | "BEL" | "BRA" => (2, 10.5, 6),
        "TUR" | "USA" | "SCO" => (3, 9.5, 6),
        _ => (6, 0.0, 6),
    };
    if level >= bar { first } else if level >= bar - 2.5 { below } else { 6 }
}

/// A national team's place among the ranking bands: the first ten, the next ten, to 30,
/// to 50, and the rest.
pub fn ranking(nation: &str) -> usize {
    match nation {
        "ESP" | "ARG" | "FRA" | "ENG" | "BRA" | "POR" | "NED" | "BEL" | "GER" | "CRO" => 0,
        "MAR" | "ITA" | "COL" | "USA" | "MEX" | "URU" | "SUI" | "SEN" | "JPN" | "DEN" => 1,
        "IRN" | "KOR" | "ECU" | "AUT" | "AUS" | "UKR" | "CAN" | "TUR" | "NOR" | "PAN" => 2,
        "POL" | "WAL" | "EGY" | "ALG" | "SWE" | "SRB" | "SCO" | "PAR" | "TUN" | "HUN" | "CIV" | "NGA" | "CZE" | "RUS"
        | "GRE" | "PER" | "CMR" | "VEN" | "ROU" | "SVK" => 3,
        _ => 4,
    }
}

/// The share of his country's competitive matches a player has: half at the level its side
/// is picked from, less before 20. `noise` is a standard normal of his own.
pub fn caps(nation: &str, level: f64, age: f64, noise: f64) -> f64 {
    const BAR: [f64; 5] = [14.5, 13.5, 12.5, 11.5, 10.0];
    let youth = if age < 20.0 { 1.0 } else { 0.0 };
    let share = 1.0 / (1.0 + (-1.6 * (level - BAR[ranking(nation)] - youth + 0.6 * noise)).exact_exp());
    if share < 0.08 { 0.0 } else { share }
}

/// Where his club finished last season.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Finish {
    Champions = 0,
    TopCompetition = 1,
    TopQualifiers = 2,
    SecondCompetition = 3,
    SecondQualifiers = 4,
    MidTable = 5,
    Relegated = 6,
    Promoted = 7,
}

/// How far his club went in a continental competition last season.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Run {
    Final = 0,
    SemiFinal = 1,
    QuarterFinal = 2,
    Last16 = 3,
    Last32 = 4,
    Groups = 5,
}

/// What the FA reads of a player.
#[derive(Clone, Copy, Debug)]
pub struct Record {
    /// `ranking` of his country, and his share of its matches.
    pub ranking: usize,
    pub caps: f64,
    /// His league's band, 1 to 6, and his share of his club's league minutes.
    pub band: usize,
    pub minutes: f64,
    pub finish: Finish,
    /// The competition's band, 1 to 3, how far his club went, and his share of its minutes.
    pub continental: Option<(usize, Run, f64)>,
}

/// Percent as the tables' ten rows, the best first; `None` under 1%.
fn row(share: f64) -> Option<usize> {
    let percent = (100.0 * share).round() as usize;
    (percent > 0).then(|| 9 - (percent / 10).min(9))
}

/// Table 1: `None` is an automatic pass.
fn international(ranking: usize, share: f64) -> Option<u8> {
    const A: u8 = u8::MAX;
    const TABLE: [[u8; 5]; 10] = [
        [A, A, A, A, 2],
        [A, A, A, A, 1],
        [A, A, A, A, 0],
        [A, A, A, 10, 0],
        [A, A, 10, 8, 0],
        [A, A, 9, 7, 0],
        [A, 10, 8, 6, 0],
        [10, 9, 7, 0, 0],
        [9, 8, 0, 0, 0],
        [8, 7, 0, 0, 0],
    ];
    let points = row(share).map_or(0, |row| TABLE[row][ranking]);
    (points != A).then_some(points)
}

/// Table 2, a player's league minutes: 12 down to 6 in the first band and two fewer in
/// each band below, nothing under 30%.
fn domestic(band: usize, share: f64) -> u8 {
    row(share).filter(|&row| row <= 6).map_or(0, |row| (12 - row as u8).saturating_sub(2 * (band as u8 - 1)))
}

/// Table 3, his continental minutes.
fn continental(band: usize, share: f64) -> u8 {
    let Some(row) = row(share).filter(|&row| row <= 6) else { return 0 };
    let row = row as u8;
    match band {
        1 => 10 - row,
        2 => 5_u8.saturating_sub(row),
        _ => 2_u8.saturating_sub(row),
    }
}

/// Table 4, his club's finish.
fn finish(band: usize, finish: Finish) -> u8 {
    match finish {
        Finish::Relegated => 0,
        Finish::Promoted => u8::from(band > 1),
        // The last band gives champions a point and nobody else.
        place => (6 - place as u8).saturating_sub(band as u8 - 1),
    }
}

/// Table 5, his club's continental run.
fn run(band: usize, run: Run) -> u8 {
    const TABLE: [[u8; 3]; 6] = [[10, 7, 2], [9, 6, 1], [8, 5, 0], [7, 4, 0], [6, 3, 0], [5, 2, 0]];
    TABLE[run as usize][band - 1]
}

/// His points, or `None` for an automatic pass.
pub fn points(record: &Record) -> Option<u8> {
    let caps = international(record.ranking, record.caps)?;
    let europe = record.continental.map_or(0, |(band, went, share)| run(band, went) + continental(band, share));
    // Table 6: 12 for a club in the first band, two fewer in each below.
    let league = 14 - 2 * record.band as u8;
    Some(caps + domestic(record.band, record.minutes) + finish(record.band, record.finish) + europe + league)
}

/// How a player from outside Britain and Ireland may come to a club.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case", tag = "route", content = "points")]
pub enum Permit {
    /// British, Irish or settled here.
    Free,
    /// His country picks him often enough.
    Caps,
    Points(u8),
    /// An exceptions panel let him in.
    Panel(u8),
    /// Only in one of a club's few places for players short of an endorsement.
    Place(u8),
    No(u8),
}

impl Permit {
    /// What `record` earns: `hearing` is the panel's draw, and `young` whether he may take
    /// one of the places.
    pub fn of(record: &Record, hearing: f64, young: bool) -> Permit {
        match points(record) {
            None => Permit::Caps,
            Some(points) if points >= ENOUGH => Permit::Points(points),
            Some(points) if points >= HEARD && hearing < PANEL_YES => Permit::Panel(points),
            Some(points) if young => Permit::Place(points),
            Some(points) => Permit::No(points),
        }
    }

    /// Whether he may join a club with `places` free.
    pub fn allows(self, places: usize) -> bool {
        match self {
            Permit::No(_) => false,
            Permit::Place(_) => places > 0,
            _ => true,
        }
    }
}

impl std::fmt::Display for Permit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Permit::Free => write!(f, "needs none"),
            Permit::Caps => write!(f, "caps"),
            Permit::Points(points) => write!(f, "{points} points"),
            Permit::Panel(points) => write!(f, "panel, {points} points"),
            Permit::Place(points) => write!(f, "needs a place, {points} points"),
            Permit::No(points) => write!(f, "refused, {points} points"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGULAR: Record =
        Record { ranking: 4, caps: 0.0, band: 1, minutes: 0.75, finish: Finish::MidTable, continental: None };

    /// Rows and columns read off the FA's document.
    #[test]
    fn the_tables_are_the_fas() {
        assert_eq!((international(0, 0.30), international(0, 0.29), international(0, 0.01)), (None, Some(10), Some(8)));
        assert_eq!((international(1, 0.40), international(1, 0.39), international(1, 0.05)), (None, Some(10), Some(7)));
        assert_eq!((international(2, 0.60), international(2, 0.25), international(2, 0.19)), (None, Some(7), Some(0)));
        assert_eq!((international(3, 0.70), international(3, 0.65), international(3, 0.30)), (None, Some(10), Some(6)));
        assert_eq!((international(4, 1.0), international(4, 0.80), international(4, 0.79)), (Some(2), Some(1), Some(0)));
        let column = |band| [0.95, 0.85, 0.75, 0.65, 0.55, 0.45, 0.35, 0.25].map(|share| domestic(band, share));
        assert_eq!(column(1), [12, 11, 10, 9, 8, 7, 6, 0]);
        assert_eq!(column(2), [10, 9, 8, 7, 6, 5, 4, 0]);
        assert_eq!(column(4), [6, 5, 4, 3, 2, 1, 0, 0]);
        assert_eq!(column(6), [2, 1, 0, 0, 0, 0, 0, 0]);
        let column = |band| [0.95, 0.85, 0.75, 0.65, 0.55, 0.45, 0.35, 0.25].map(|share| continental(band, share));
        assert_eq!((column(1), column(2), column(3)), ([10, 9, 8, 7, 6, 5, 4, 0], [5, 4, 3, 2, 1, 0, 0, 0], [2, 1, 0, 0, 0, 0, 0, 0]));
        use Finish::*;
        let row = |place| [1, 2, 3, 4, 5, 6].map(|band| finish(band, place));
        assert_eq!((row(Champions), row(TopCompetition)), ([6, 5, 4, 3, 2, 1], [5, 4, 3, 2, 1, 0]));
        assert_eq!((row(TopQualifiers), row(SecondCompetition)), ([4, 3, 2, 1, 0, 0], [3, 2, 1, 0, 0, 0]));
        assert_eq!((row(SecondQualifiers), row(MidTable)), ([2, 1, 0, 0, 0, 0], [1, 0, 0, 0, 0, 0]));
        assert_eq!((row(Relegated), row(Promoted)), ([0; 6], [0, 1, 1, 1, 1, 1]));
        assert_eq!((run(1, Run::Final), run(2, Run::QuarterFinal), run(3, Run::SemiFinal)), (10, 5, 1));
    }

    #[test]
    fn a_regular_in_a_big_league_gets_in_and_one_below_it_needs_more() {
        // 12 for the league, 10 for his minutes and one for mid-table.
        assert_eq!(points(&REGULAR), Some(23));
        // The Scottish league: 8 and 6. A few caps for a country in the top fifty settle it.
        let scotland = Record { band: 3, ..REGULAR };
        assert_eq!(points(&scotland), Some(14));
        assert_eq!(Permit::of(&scotland, 0.9, true), Permit::Place(14));
        assert_eq!(Permit::of(&scotland, 0.1, false), Permit::Panel(14));
        assert_eq!(Permit::of(&scotland, 0.9, false), Permit::No(14));
        assert_eq!(Permit::of(&Record { ranking: 3, caps: 0.35, ..scotland }, 0.9, false), Permit::Points(20));
        assert_eq!(Permit::of(&Record { ranking: 1, caps: 0.45, band: 6, ..REGULAR }, 0.9, false), Permit::Caps);
        // Nine points do not even earn a hearing.
        let small = Record { band: 5, minutes: 0.95, ..REGULAR };
        assert_eq!((points(&small), Permit::of(&small, 0.0, false)), (Some(8), Permit::No(8)));
        assert!(Permit::Place(14).allows(1) && !Permit::Place(14).allows(0) && !Permit::No(9).allows(4));
        assert_eq!([0.5, 0.34, 0.29, 0.2, 0.1].map(|share| places(1, share)), [4, 3, 2, 1, 0]);
        assert_eq!([0.5, 0.34, 0.29, 0.2, 0.1].map(|share| places(3, share)), [2, 1, 0, 0, 0]);
    }
}
