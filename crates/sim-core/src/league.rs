use std::collections::{BTreeMap, BTreeSet};

use chrono::{NaiveDate, NaiveDateTime};
use serde::{Deserialize, Serialize};

use crate::{
    Club, EventId, competitions, Fixture, ScheduledEvent, Score, SimInstant, TeamId, WorldError, calendar,
};

const SNAPSHOT: &str = include_str!("../../../data/premier_league_2026_27.json");
/// Pre-season strength priors built by `data/club_strength.py` from pinned openfootball
/// results public before the Fresh start. Generated squads use them to set club quality.
const STRENGTH: &str = include_str!("../../../data/club_strength_2026_27.json");

pub const PREMIER_LEAGUE: &str = "premier-league";
/// The English world: the Premier League and the Championship, both played, and the
/// League One clubs below them as a pool without fixtures (M4a divisions plan).
pub const ENGLAND: &str = "england";
/// The three-tier English world while it is opt-in (M4c P1): `new --pack england
/// --divisions 3`. A creation-time name only: a saved world is English by its clubs, and
/// three-tier when League Two's clubs are in it (`english_tiers`).
pub const ENGLAND_THREE: &str = "england-3";
pub(crate) const CHAMPIONSHIP: &str = "championship";
/// The German world (M4c P2): the Bundesliga, the 2. Bundesliga and the 3. Liga, all
/// played, over a pool of Regionalliga clubs.
pub const GERMANY: &str = "germany";
/// The French world (M4c P3): Ligues 1, 2 and 3 over a pool of National 1 clubs.
pub const FRANCE: &str = "france";
/// The Spanish world (M4c P4): LaLiga, the Segunda and Primera Federación's two groups,
/// over a pool of Segunda Federación clubs.
pub const SPAIN: &str = "spain";
/// The Turkish world (M4c P5): the Süper Lig, the 1. Lig and the 2. Lig's two groups, over
/// a pool of 3. Lig clubs.
pub const TURKEY: &str = "turkey";
/// The Italian world (M4c P6): Serie A, Serie B and Serie C's three groups, over a pool of
/// Serie D clubs.
pub const ITALY: &str = "italy";
const LEAGUE_ONE: &str = include_str!("../../../data/leagues/league-one.json");
const LEAGUE_ONE_FIRST: u64 = 801;
const LEAGUE_ONE_COUNT: usize = 24;
/// League Two, the pool below a three-tier English world (M4c P1).
const LEAGUE_TWO: &str = include_str!("../../../data/leagues/league-two.json");
const LEAGUE_TWO_FIRST: u64 = 901;
const LEAGUE_TWO_COUNT: usize = 24;

struct League {
    name: &'static str,
    json: &'static str,
    first: u64,
    count: usize,
    opening: usize,
    /// The first opening-season fixture id: one range per division of a world.
    ids: u64,
    /// Whether the imported list keeps each pairing to one meeting a half.
    halves: bool,
    /// The sizes of its groups, whose clubs' ids run on from one another; empty for a
    /// division without groups. A group's fixture ids are `competitions::group_base`'s.
    groups: &'static [usize],
}

impl League {
    /// The group a club's id opens in, and the group's first club id and size.
    fn group_of(&self, team: TeamId) -> (u8, u64, usize) {
        let mut first = self.first;
        for (g, &size) in (0..).zip(self.groups) {
            if team.0 < first + size as u64 {
                return (g, first, size);
            }
            first += size as u64;
        }
        (0, self.first, self.count)
    }
}

const HALVES: bool = true;

const LEAGUES: &[League] = &[
    League { name: PREMIER_LEAGUE, json: SNAPSHOT, first: 101, count: 20, opening: 30, ids: 10_000, halves: HALVES, groups: &[] },
    League {
        name: "la-liga", json: include_str!("../../../data/leagues/la-liga.json"),
        first: 201, count: 20, opening: 41, ids: 10_000, halves: HALVES, groups: &[],
    },
    League {
        name: "serie-a", json: include_str!("../../../data/leagues/serie-a.json"),
        first: 301, count: 20, opening: 30, ids: 10_000, halves: HALVES, groups: &[],
    },
    League {
        name: "bundesliga", json: include_str!("../../../data/leagues/bundesliga.json"),
        first: 401, count: 18, opening: 18, ids: 10_000, halves: HALVES, groups: &[],
    },
    League {
        name: "ligue-1", json: include_str!("../../../data/leagues/ligue-1.json"),
        first: 501, count: 18, opening: 27, ids: 10_000, halves: HALVES, groups: &[],
    },
    League {
        name: "super-lig", json: include_str!("../../../data/leagues/super-lig.json"),
        first: 601, count: 18, opening: 36, ids: 10_000, halves: HALVES, groups: &[],
    },
];

/// The Championship, the second division of the English world. It is not a pack of its
/// own: its strengths are on the Premier League's scale, not centred.
const SECOND_DIVISION: League = League {
    name: CHAMPIONSHIP, json: include_str!("../../../data/leagues/championship.json"),
    first: 701, count: 24, opening: 66, ids: 20_000, halves: HALVES, groups: &[],
};

/// League One played as the third division of a three-tier English world (M4c P1):
/// opening-season fixtures from 40,000, later ones from 4,000 in each season's block.
const THIRD_DIVISION: League = League {
    name: "league-one", json: LEAGUE_ONE,
    first: LEAGUE_ONE_FIRST, count: LEAGUE_ONE_COUNT, opening: 59, ids: 40_000, halves: false, groups: &[],
};

/// A national world outside England (M4c): its top division's own pack, the divisions
/// below it and the pool. Its clubs keep their ids whatever division they play in.
pub(crate) struct Nation {
    pub pack: &'static str,
    pub top: &'static str,
    lower: [League; 2],
    /// How far each lower division's generated squads spread for its clubs' strengths. A
    /// strength is an expected goal difference a game, and a low-scoring division turns the
    /// same gap in quality into fewer goals: this brings the slope back to one.
    stretch: [f64; 2],
    pool: &'static str,
    pool_first: u64,
    pool_count: usize,
    format: fn() -> competitions::Format,
    /// Where the clubs play, for a country whose third division is regrouped each summer.
    places: Option<&'static str>,
    /// The names of the third division's groups.
    group_names: &'static [&'static str],
}

const NATIONS: &[Nation] = &[
    Nation {
        pack: GERMANY, top: "bundesliga",
        lower: [
            League {
                name: "2-bundesliga", json: include_str!("../../../data/leagues/2-bundesliga.json"),
                first: 4201, count: 18, opening: 36, ids: 20_000, halves: HALVES, groups: &[],
            },
            League {
                name: "3-liga", json: include_str!("../../../data/leagues/3-liga.json"),
                first: 4301, count: 20, opening: 40, ids: 40_000, halves: HALVES, groups: &[],
            },
        ],
        stretch: [1.0, 0.95],
        pool: include_str!("../../../data/leagues/regionalliga.json"), pool_first: 4401, pool_count: 24,
        format: competitions::german, places: None, group_names: &[],
    },
    Nation {
        pack: FRANCE, top: "ligue-1",
        lower: [
            League {
                name: "ligue-2", json: include_str!("../../../data/leagues/ligue-2.json"),
                first: 5201, count: 18, opening: 45, ids: 20_000, halves: HALVES, groups: &[],
            },
            League {
                name: "ligue-3", json: include_str!("../../../data/leagues/ligue-3.json"),
                first: 5301, count: 18, opening: 45, ids: 40_000, halves: HALVES, groups: &[],
            },
        ],
        stretch: [1.0, 1.0],
        pool: include_str!("../../../data/leagues/national-1.json"), pool_first: 5401, pool_count: 24,
        format: competitions::french, places: None, group_names: &[],
    },
    Nation {
        pack: SPAIN, top: "la-liga",
        lower: [
            League {
                name: "segunda", json: include_str!("../../../data/leagues/segunda.json"),
                first: 2201, count: 22, opening: 44, ids: 20_000, halves: HALVES, groups: &[],
            },
            League {
                name: "primera-federacion", json: include_str!("../../../data/leagues/primera-federacion.json"),
                first: 2301, count: 40, opening: 40, ids: 0, halves: HALVES, groups: &[20, 20],
            },
        ],
        stretch: [1.0, 1.0],
        pool: include_str!("../../../data/leagues/segunda-federacion.json"), pool_first: 2401, pool_count: 40,
        format: competitions::spanish,
        places: Some(include_str!("../../../data/leagues/coordinates-spain.json")),
        group_names: &["Group 1", "Group 2"],
    },
    Nation {
        pack: TURKEY, top: "super-lig",
        lower: [
            League {
                name: "1-lig", json: include_str!("../../../data/leagues/1-lig.json"),
                first: 6201, count: 20, opening: 60, ids: 20_000, halves: HALVES, groups: &[],
            },
            League {
                name: "2-lig", json: include_str!("../../../data/leagues/2-lig.json"),
                first: 6301, count: 35, opening: 17, ids: 0, halves: HALVES, groups: &[18, 17],
            },
        ],
        stretch: [1.2, 1.12],
        pool: include_str!("../../../data/leagues/3-lig.json"), pool_first: 6401, pool_count: 24,
        format: competitions::turkish,
        places: Some(include_str!("../../../data/leagues/coordinates-turkey.json")),
        group_names: &["Beyaz", "Kırmızı"],
    },
    Nation {
        pack: ITALY, top: "serie-a",
        lower: [
            League {
                name: "serie-b", json: include_str!("../../../data/leagues/serie-b.json"),
                first: 3201, count: 20, opening: 30, ids: 20_000, halves: HALVES, groups: &[],
            },
            League {
                name: "serie-c", json: include_str!("../../../data/leagues/serie-c.json"),
                first: 3301, count: 60, opening: 90, ids: 0, halves: HALVES, groups: &[20, 20, 20],
            },
        ],
        stretch: [1.13, 1.15],
        pool: include_str!("../../../data/leagues/serie-d.json"), pool_first: 3401, pool_count: 36,
        format: competitions::italian,
        places: Some(include_str!("../../../data/leagues/coordinates-italy.json")),
        group_names: &["Girone A", "Girone B", "Girone C"],
    },
];

/// A country's club coordinates (`data/leagues/coordinates-*.json`).
#[derive(Deserialize)]
struct Places {
    clubs: BTreeMap<String, Place>,
}

#[derive(Deserialize)]
struct Place {
    lat: f64,
    lon: f64,
}

/// Each club's latitude and longitude, in a world whose third division has groups.
pub(crate) fn places_of(pack: &str) -> Result<BTreeMap<TeamId, [f64; 2]>, WorldError> {
    let Some(json) = nation(pack).and_then(|nation| nation.places) else { return Ok(BTreeMap::new()) };
    let invalid = |what: String| WorldError::InvalidLeague(format!("{pack}'s coordinates: {what}"));
    let places: Places = serde_json::from_str(json).map_err(|error| invalid(error.to_string()))?;
    places.clubs.into_iter()
        .map(|(id, place)| Ok((TeamId(id.parse().map_err(|_| invalid(format!("club {id}")))?), [place.lat, place.lon])))
        .collect()
}

/// The name of a group of `pack`'s third division.
pub(crate) fn group_name(pack: &str, group: u8) -> Option<&'static str> {
    nation(pack)?.group_names.get(usize::from(group)).copied()
}

impl Nation {
    fn top(&self) -> &'static League {
        LEAGUES.iter().find(|l| l.name == self.top).expect("a nation's top division has a pack")
    }

    /// Its clubs' ids, division by division from the top and then the pool.
    fn ids(&self) -> impl Iterator<Item = std::ops::Range<u64>> {
        std::iter::once(self.top()).chain(&self.lower).map(|l| range(l.first, l.count))
            .chain([range(self.pool_first, self.pool_count)])
    }

    fn has(&self, team: TeamId) -> bool {
        self.ids().any(|ids| ids.contains(&team.0))
    }

    /// The name of a division, which is also its engine profile's.
    pub fn division(&self, tier: u8) -> &'static str {
        if tier <= 1 { self.top } else { self.lower[usize::from(tier) - 2].name }
    }
}

/// What people call a division, for display.
pub(crate) fn division_title(clubs: &BTreeMap<TeamId, Club>, tier: u8) -> &'static str {
    league_of(clubs).map_or("Premier Division", |pack| title(pack, tier))
}

fn title(pack: &'static str, tier: u8) -> &'static str {
    let name = match (nation(pack), tier) {
        (Some(nation), _) => nation.division(tier),
        (None, 0 | 1) if pack == ENGLAND || pack == ENGLAND_THREE => PREMIER_LEAGUE,
        (None, 2) => CHAMPIONSHIP,
        (None, 3) => THIRD_DIVISION.name,
        (None, _) => pack,
    };
    match name {
        PREMIER_LEAGUE => "Premier League",
        CHAMPIONSHIP => "Championship",
        "league-one" => "League One",
        "bundesliga" => "Bundesliga",
        "2-bundesliga" => "2. Bundesliga",
        "3-liga" => "3. Liga",
        "ligue-1" => "Ligue 1",
        "ligue-2" => "Ligue 2",
        "ligue-3" => "Ligue 3",
        "la-liga" => "LaLiga",
        "segunda" => "Segunda División",
        "primera-federacion" => "Primera Federación",
        "super-lig" => "Süper Lig",
        "1-lig" => "1. Lig",
        "2-lig" => "2. Lig",
        "serie-a" => "Serie A",
        "serie-b" => "Serie B",
        "serie-c" => "Serie C",
        other => other,
    }
}

/// Points a club starts a season without: the season, the club and how many. FIFA took 24
/// from Adana Demirspor over four unpaid debts, and the TFF announced it on 2 September
/// 2026, three days before the 2. Lig began (`planning/m4c-turkey-data.md`). Every later
/// deduction came after the career opens, so it belongs to life and not to the sim.
const STARTS_BEHIND: &[(u16, u64, i32)] = &[(2026, 6302, 24)];

/// The points `team` starts `season` without.
pub(crate) fn starts_behind(season: u16, team: TeamId) -> i32 {
    STARTS_BEHIND.iter().find(|(s, t, _)| (*s, *t) == (season, team.0)).map_or(0, |(_, _, points)| *points)
}

/// The country whose world these clubs are, outside England: not a single league's.
pub(crate) fn home(clubs: &BTreeMap<TeamId, Club>) -> Option<&'static crate::names::Home> {
    let nation = NATIONS.iter().find(|nation| clubs.contains_key(&TeamId(nation.lower[0].first)))?;
    crate::names::HOMES.iter().find(|home| home.pack == nation.pack)
}

/// The division a country world's club opened in, the pool below the third.
pub(crate) fn opening_division(team: TeamId) -> u8 {
    let tier = NATIONS.iter().find_map(|nation| nation.ids().position(|ids| ids.contains(&team.0)));
    tier.map_or(4, |tier| tier as u8 + 1)
}

/// The nation both clubs play in, if it has a world of its own outside England.
pub(crate) fn nation_of(teams: [TeamId; 2]) -> Option<&'static Nation> {
    NATIONS.iter().find(|nation| teams.iter().all(|&team| nation.has(team)))
}

fn nation(pack: &str) -> Option<&'static Nation> {
    NATIONS.iter().find(|nation| nation.pack == pack)
}

/// How many divisions an English world plays: three once League Two's clubs are in it
/// as its pool, otherwise two (M4a).
pub(crate) fn english_tiers(clubs: &BTreeMap<TeamId, Club>) -> u8 {
    if clubs.contains_key(&TeamId(LEAGUE_TWO_FIRST)) { 3 } else { 2 }
}

/// Whether a club opens the English world in the Championship (its squad pack division).
pub(crate) fn opens_in_championship(team: TeamId) -> bool {
    (SECOND_DIVISION.first..SECOND_DIVISION.first + SECOND_DIVISION.count as u64).contains(&team.0)
}

/// The division of the English world a fixture belongs to, from its event id: the
/// Championship's opening-season fixtures take ids from 20,000 and its later ones from
/// 2,000 in each season's block; every other league fixture is the top division.
pub(crate) fn tier_of(id: EventId) -> u8 {
    competitions::WORLD.find(id).0.tier
}

/// The legs of a barrage: the first and the second.
pub(crate) const BARRAGE_LEGS: u64 = 2;

/// The upper division and the leg (0 or 1) of a barrage fixture: Germany's relegation
/// playoffs, 16th against 3rd of the division below, over two legs (M4c P2).
pub(crate) fn barrage_of(id: EventId) -> Option<(u8, u8)> {
    let (competition, offset) = competitions::WORLD.find(id);
    (competition.kind == competitions::Kind::Barrage).then_some((competition.tier, offset as u8))
}

/// The division and leg of a relegation playout (Italy, M4c P6): legs count on over the
/// division's playouts, two each.
pub(crate) fn playout_of(id: EventId) -> Option<(u8, u8)> {
    let (competition, offset) = competitions::WORLD.find(id);
    (competition.kind == competitions::Kind::Playout).then_some((competition.tier, offset as u8))
}

/// The Championship playoffs' seven fixtures (M4a D3) take fixed ids in the
/// Championship's range: from 29,000 in the opening season and 2,900 in each later
/// season's block. Stage `k`: 0 and 1 the eliminators (5th v 8th, 6th v 7th), 2 and 3
/// the semi-final first legs, 4 and 5 their second legs (4 follows 2), 6 the final.
pub(crate) const PLAYOFF_STAGES: u64 = 7;

/// How many fixtures a division's playoffs take.
pub(crate) fn playoff_stages(tier: u8) -> u64 {
    if tier == 2 { PLAYOFF_STAGES } else { competitions::THIRD_PLAYOFFS }
}

/// The Championship playoff stage of a fixture id, if it is one.
#[cfg(test)]
pub(crate) fn playoff_stage(id: EventId) -> Option<u8> {
    playoff_of(id).and_then(|(tier, stage)| (tier == 2).then_some(stage))
}

/// The division and stage of a playoff fixture (League One's from M4c P1).
pub(crate) fn playoff_of(id: EventId) -> Option<(u8, u8)> {
    let (competition, offset) = competitions::WORLD.find(id);
    (competition.kind == competitions::Kind::Playoff).then_some((competition.tier, offset as u8))
}

/// The FA Cup's 63 ties (M4a D5) take ids from 30,000 in the opening season and 3,000 in
/// each later season's block: round three 0-31, round four 32-47, round five 48-55, the
/// quarter-finals 56-59, the semi-finals 60-61 and the final 62. Their engine profile is
/// the top division's (`tier_of` gives 1).
pub(crate) const CUP_TIES: u64 = 63;

/// The first tie of each FA Cup round, and one past the last.
pub(crate) const CUP_ROUNDS: [u64; 7] = [0, 32, 48, 56, 60, 62, 63];

/// The FA Cup round (0 for round three, 5 for the final) and the tie's offset, if the
/// id is a cup tie.
pub(crate) fn cup_stage(id: EventId) -> Option<(u8, u64)> {
    let (competition, offset) = competitions::WORLD.find(id);
    if competition.kind != competitions::Kind::Cup {
        return None;
    }
    let round = CUP_ROUNDS.windows(2).position(|w| (w[0]..w[1]).contains(&offset)).expect("in range");
    Some((round as u8, offset))
}

/// Whether a fixture is a cup's: the FA Cup's, a national cup's or one of UEFA's.
pub(crate) fn is_cup(id: EventId) -> bool {
    use competitions::Kind::{Cup, Europe, NationalCup};
    matches!(competitions::WORLD.find(id).0.kind, Cup | NationalCup | Europe)
}

/// The name of an English fixture's round, or a barrage's, when it is not a league match
/// (other countries' playoff ties name themselves: `World::round_of`).
pub(crate) fn competition_of(id: EventId) -> Option<&'static str> {
    if let Some((round, _)) = cup_stage(id) {
        return Some(["FA Cup round 3", "FA Cup round 4", "FA Cup round 5", "FA Cup quarter-final",
            "FA Cup semi-final", "FA Cup final"][usize::from(round)]);
    }
    if barrage_of(id).is_some() {
        return Some("Relegation playoff");
    }
    playoff_of(id).map(|stage| match stage {
        (2, 0 | 1) => "Playoff eliminator",
        (2, 2..=5) | (3, 0..=3) => "Playoff semi-final",
        _ => "Playoff final",
    })
}

/// A league fixture's division; `None` for a playoff, playout, barrage or cup tie, which
/// counts in no table.
pub(crate) fn division_of(id: EventId) -> Option<u8> {
    let competition = competitions::WORLD.find(id).0;
    (competition.kind == competitions::Kind::League).then_some(competition.tier)
}

/// A league fixture's division and its group there (0 in a division without groups).
pub(crate) fn section_of(id: EventId) -> Option<(u8, u8)> {
    let competition = competitions::WORLD.find(id).0;
    (competition.kind == competitions::Kind::League).then_some((competition.tier, competition.group))
}

/// What separates clubs level on points in `pack`'s competitions.
pub(crate) fn tie_break(pack: &str) -> crate::standings::TieBreak {
    nation(pack).map_or_else(Default::default, |nation| (nation.format)().level)
}

/// Whether `pack` is a world of several divisions over a pool.
pub fn is_world(pack: &str) -> bool {
    [ENGLAND, ENGLAND_THREE].contains(&pack) || nation(pack).is_some()
}

/// How the divisions of `pack`'s world end a season; `None` for a single league.
pub(crate) fn format_of(pack: &str, clubs: &BTreeMap<TeamId, Club>) -> Option<competitions::Format> {
    match pack {
        ENGLAND => Some(competitions::english(english_tiers(clubs))),
        _ => nation(pack).map(|nation| (nation.format)()),
    }
}

/// The places at the foot of a division of `pack`'s world (of each group, if it has them)
/// that go straight down, before any playoff.
pub fn relegation_places(pack: &str, division: u8) -> usize {
    let format = match pack {
        ENGLAND_THREE => Some(competitions::english(3)),
        _ => format_of(pack, &BTreeMap::new()),
    };
    format.and_then(|format| format.tiers.get(usize::from(division) - 1).map(|tier| tier.down)).unwrap_or(3)
}

/// Second teams and their first teams, by club code. They never play in their first team's
/// division or above it, and `Format::second_teams` says how high they may go: Germany's
/// no higher than the 3. Liga.
const SECOND_TEAMS: &[(&str, &str)] = &[
    ("TS2", "TSG"), ("VB2", "VFB"), ("HA2", "H96"), ("S42", "S04"), ("BV2", "BVB"), ("BM2", "BMG"), ("FN2", "FCN"),
    // Spain's may play as high as the Segunda (M4c P4).
    ("CFO", "CEL"), ("RSB", "RSO"), ("BAT", "ATH"), ("FAB", "DEP"), ("ATB", "ATM"), ("RMC", "RMA"), ("VLB", "VIL"),
    ("DAB", "ALA"), ("OVV", "ROV"), ("EIV", "EIB"), ("RYC", "RAC"), ("OSP", "OSA"), ("BAC", "BAR"), ("GIB", "GIR"),
    ("VAM", "VAL"), ("BTD", "BET"), ("SVA", "SEV"), ("TFB", "TFE"), ("GTF", "GET"),
    // Italy's may play as high as Serie B (M4c P6).
    ("JNG", "JUV"), ("AT2", "ATA"), ("IN2", "INT"),
];

/// Each second team in the world and its first team (M4c P2).
pub(crate) fn first_teams(clubs: &BTreeMap<TeamId, Club>) -> BTreeMap<TeamId, TeamId> {
    let find = |code: &str| clubs.values().find(|c| c.code == code).map(|c| c.id);
    SECOND_TEAMS.iter().filter_map(|(second, first)| Some((find(second)?, find(first)?))).collect()
}

/// The number of clubs in each division of `pack`'s world, group by group, top first.
pub(crate) fn section_sizes(pack: &str, clubs: &BTreeMap<TeamId, Club>) -> BTreeMap<(u8, u8), usize> {
    match format_of(pack, clubs) {
        Some(format) => (1..).zip(&format.tiers)
            .flat_map(|(tier, rule)| (0..).zip(rule.groups).map(move |(group, &size)| ((tier, group), size)))
            .collect(),
        None => BTreeMap::from([((1, 0), LEAGUES.iter().find(|l| l.name == pack).map_or(20, |l| l.count))]),
    }
}

fn range(first: u64, count: usize) -> std::ops::Range<u64> {
    first..first + count as u64
}

// One domestic competition per career until M6. Never apply a domestic profile
// to a friendly between clubs in different packs.
pub(crate) fn domestic_pack(teams: [TeamId; 2]) -> Option<&'static str> {
    // Clubs change division, so any two of a nation's play under its top division's name.
    if let Some(nation) = nation_of(teams) {
        return Some(nation.top);
    }
    LEAGUES.iter().find(|league| {
        let ids = league.first..league.first + league.count as u64;
        teams.iter().all(|team| ids.contains(&team.0))
    }).map(|league| league.name)
}

pub fn league_names() -> impl Iterator<Item = &'static str> {
    LEAGUES.iter().map(|league| league.name)
}

/// The world packs a career can start in: each single league, and the national worlds.
pub fn world_packs() -> impl Iterator<Item = &'static str> {
    league_names().chain([ENGLAND]).chain(NATIONS.iter().map(|nation| nation.pack))
}

pub(crate) fn league_of(clubs: &BTreeMap<TeamId, Club>) -> Result<&'static str, WorldError> {
    let ids = || clubs.keys().map(|id| id.0);
    let english = || range(101, 20).chain(range(SECOND_DIVISION.first, SECOND_DIVISION.count))
        .chain(range(LEAGUE_ONE_FIRST, LEAGUE_ONE_COUNT));
    if ids().eq(english()) || ids().eq(english().chain(range(LEAGUE_TWO_FIRST, LEAGUE_TWO_COUNT))) {
        return Ok(ENGLAND);
    }
    if let Some(nation) = NATIONS.iter().find(|nation| ids().eq(nation.ids().flatten())) {
        return Ok(nation.pack);
    }
    LEAGUES.iter()
        .find(|l| ids().eq(range(l.first, l.count)))
        .map(|l| l.name)
        .ok_or_else(|| WorldError::InvalidLeague("unrecognised league membership".into()))
}

/// Rivalries kept out of the opening round (spec 08 §5.2). Spec 10 owns the full list.
const DERBIES: &[(&str, &str)] = &[
    ("ARS", "TOT"),
    ("LIV", "EVE"),
    ("MCI", "MUN"),
    ("NEW", "SUN"),
    ("ARS", "CHE"),
    ("CHE", "TOT"),
    ("CHE", "FUL"),
    ("BRE", "FUL"),
    ("CRY", "BHA"),
    ("BAR", "RMA"), ("BAR", "ESP"), ("RMA", "ATM"), ("BET", "SEV"), ("ATH", "RSO"),
    ("MIL", "INT"), ("ROM", "LAZ"), ("JUV", "TOR"),
    ("BVB", "S04"), ("HSV", "SVW"), ("KOE", "BMG"),
    ("PSG", "OMC"), ("LIL", "LEN"), ("PSG", "PFC"),
    ("GAL", "FEN"), ("BES", "FEN"), ("GAL", "BES"),
];

/// Milan and Inter share San Siro. Roma and Lazio share the Olimpico.
pub(crate) fn shared_venues(clubs: &BTreeMap<TeamId, Club>) -> Vec<(TeamId, TeamId)> {
    let find = |code: &str| clubs.values().find(|c| c.code == code).map(|c| c.id);
    [("MIL", "INT"), ("ROM", "LAZ")].into_iter()
        .filter_map(|(a, b)| Some((find(a)?, find(b)?)))
        .collect()
}

/// The derbies among these clubs.
pub(crate) fn derbies(clubs: &BTreeMap<TeamId, Club>) -> Vec<(TeamId, TeamId)> {
    let by_code: BTreeMap<_, _> =
        clubs.values().map(|club| (club.code.as_str(), club.id)).collect();
    DERBIES
        .iter()
        .filter_map(|(a, b)| Some((*by_code.get(a)?, *by_code.get(b)?)))
        .collect()
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct LeagueSource {
    pub start: String,
    pub fixtures_url: String,
    pub fixtures_sha256: String,
    pub amendment_url: String,
    pub results_url: String,
    pub results_sha256: String,
}

impl LeagueSource {
    pub(crate) fn start_instant(&self) -> Result<SimInstant, WorldError> {
        NaiveDate::parse_from_str(&self.start, "%Y-%m-%d")
            .ok()
            .and_then(|date| date.and_hms_opt(0, 0, 0))
            .and_then(|start| SimInstant::from_london(start).single())
            .ok_or_else(|| WorldError::InvalidLeague(format!("invalid start date {}", self.start)))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Snapshot {
    source: LeagueSource,
    clubs: Vec<Club>,
    fixtures: Vec<FixtureRow>,
    #[serde(default)]
    strengths: BTreeMap<String, f64>,
    targets: Option<[f64; 7]>,
    #[serde(default)]
    provisional: Vec<(TeamId, TeamId)>,
    /// The clubs of each group, checked against `League::groups`.
    #[serde(default)]
    groups: Vec<BTreeSet<TeamId>>,
    #[serde(rename = "history")]
    _history: Option<serde::de::IgnoredAny>,
    #[serde(rename = "method")]
    _method: Option<serde::de::IgnoredAny>,
}

/// The pool below the bottom division: clubs and strengths, no fixtures.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct PoolSnapshot {
    clubs: Vec<Club>,
    strengths: BTreeMap<String, f64>,
    #[serde(rename = "history")]
    _history: serde::de::IgnoredAny,
    #[serde(rename = "method")]
    _method: serde::de::IgnoredAny,
    // League One's file also holds its season for the three-tier world (M4c P1); a
    // two-tier world reads it as a pool and takes only its clubs and strengths.
    #[serde(rename = "source", default)]
    _source: Option<serde::de::IgnoredAny>,
    #[serde(rename = "targets", default)]
    _targets: Option<serde::de::IgnoredAny>,
    #[serde(rename = "provisional", default)]
    _provisional: Option<serde::de::IgnoredAny>,
    #[serde(rename = "fixtures", default)]
    _fixtures: Option<serde::de::IgnoredAny>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FixtureRow {
    home: TeamId,
    away: TeamId,
    kickoff: String,
    score: Option<Score>,
}

#[derive(Deserialize)]
struct StrengthFile {
    clubs: Vec<StrengthRow>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StrengthRow {
    code: String,
    expected_goal_difference_per_game: f64,
}

pub(crate) struct ImportedLeague {
    pub source: LeagueSource,
    pub targets: Option<[f64; 7]>,
    pub provisional: usize,
    pub clubs: BTreeMap<TeamId, Club>,
    /// Expected goal difference per game for the season, by club (sums to zero).
    pub strengths: BTreeMap<TeamId, f64>,
    /// How far generated squads spread for those (`Nation::stretch`).
    stretch: f64,
    pub fixtures: Vec<(ScheduledEvent, Option<Score>)>,
}

pub fn premier_league_clubs() -> Result<Vec<Club>, WorldError> {
    league_clubs(PREMIER_LEAGUE)
}

/// The top division of a national world, whose squad-pack calibration the whole country
/// takes; any other pack is its own.
pub(crate) fn top_of(pack: &str) -> &str {
    nation(pack).map_or(pack, |nation| nation.top)
}

/// The clubs of `pack`, division by division from the top. A single league is one.
pub(crate) fn divisions_of(pack: &str) -> Result<Vec<Vec<Club>>, WorldError> {
    if is_world(pack) {
        let world = ImportedWorld::for_pack(pack)?;
        return Ok(world.divisions.into_iter().map(|d| d.clubs.into_values().collect()).collect());
    }
    Ok(vec![ImportedLeague::for_pack(pack)?.clubs.into_values().collect()])
}

/// The divisions a pack plays, each with its name and the clubs that open in it.
pub fn league_divisions(pack: &str) -> Result<Vec<(&'static str, Vec<Club>)>, WorldError> {
    let name = world_packs().chain([ENGLAND_THREE]).find(|name| *name == pack);
    let name = name.ok_or_else(|| WorldError::InvalidLeague(format!("no pack {pack}")))?;
    Ok(divisions_of(pack)?.into_iter().zip(1..).map(|(clubs, tier)| (title(name, tier), clubs)).collect())
}

/// The clubs a career in `pack` can manage: for a national world, every division.
pub fn league_clubs(pack: &str) -> Result<Vec<Club>, WorldError> {
    if is_world(pack) {
        let world = ImportedWorld::for_pack(pack)?;
        return Ok(world.divisions.into_iter().flat_map(|d| d.clubs.into_values()).collect());
    }
    Ok(ImportedLeague::for_pack(pack)?.clubs.into_values().collect())
}

pub fn provisional_kickoffs(pack: &str) -> Result<usize, WorldError> {
    if is_world(pack) {
        return Ok(ImportedWorld::for_pack(pack)?.divisions.iter().map(|d| d.provisional).sum());
    }
    Ok(ImportedLeague::for_pack(pack)?.provisional)
}

/// A world of several divisions and a pool: its divisions top first.
pub(crate) struct ImportedWorld {
    pub divisions: Vec<ImportedLeague>,
    pub pool: BTreeMap<TeamId, Club>,
    /// The pool's strengths, on the top division's scale.
    pub pool_strengths: BTreeMap<TeamId, f64>,
}

impl ImportedWorld {
    pub fn for_pack(pack: &str) -> Result<Self, WorldError> {
        match pack {
            ENGLAND_THREE => Self::england_three(),
            _ => match nation(pack) {
                Some(nation) => Self::national(nation),
                None => Self::england(),
            },
        }
    }

    pub fn england() -> Result<Self, WorldError> {
        let top = ImportedLeague::for_pack(PREMIER_LEAGUE)?;
        let second = ImportedLeague::from_league(&SECOND_DIVISION)?;
        if second.source.start != top.source.start {
            return Err(WorldError::InvalidLeague("the divisions start on different days".into()));
        }
        let snapshot: PoolSnapshot = serde_json::from_str(LEAGUE_ONE)
            .map_err(|error| WorldError::InvalidLeague(error.to_string()))?;
        let pool: BTreeMap<_, _> = snapshot.clubs.into_iter().map(|club| (club.id, club)).collect();
        if !pool.keys().map(|id| id.0).eq(range(LEAGUE_ONE_FIRST, LEAGUE_ONE_COUNT)) {
            return Err(WorldError::InvalidLeague("wrong clubs for the pool".into()));
        }
        let pool_strengths = club_strengths(&pool, CHAMPIONSHIP, snapshot.strengths)?;
        let codes: BTreeSet<&str> = top.clubs.values().chain(second.clubs.values())
            .chain(pool.values()).map(|club| club.code.as_str()).collect();
        if codes.len() != 20 + SECOND_DIVISION.count + LEAGUE_ONE_COUNT {
            return Err(WorldError::InvalidLeague("duplicate club codes in england".into()));
        }
        Ok(Self { divisions: vec![top, second], pool, pool_strengths })
    }

    /// A nation's three divisions over its pool (M4c P2 on).
    fn national(nation: &Nation) -> Result<Self, WorldError> {
        let mut divisions = vec![ImportedLeague::for_pack(nation.top)?];
        for (league, stretch) in nation.lower.iter().zip(nation.stretch) {
            divisions.push(ImportedLeague { stretch, ..ImportedLeague::from_league(league)? });
        }
        if divisions.iter().any(|d| d.source.start != divisions[0].source.start) {
            return Err(WorldError::InvalidLeague("the divisions start on different days".into()));
        }
        let snapshot: PoolSnapshot = serde_json::from_str(nation.pool)
            .map_err(|error| WorldError::InvalidLeague(error.to_string()))?;
        let pool: BTreeMap<_, _> = snapshot.clubs.into_iter().map(|club| (club.id, club)).collect();
        if !pool.keys().map(|id| id.0).eq(range(nation.pool_first, nation.pool_count)) {
            return Err(WorldError::InvalidLeague("wrong clubs for the pool".into()));
        }
        let pool_strengths = club_strengths(&pool, nation.pack, snapshot.strengths)?;
        let clubs = || divisions.iter().flat_map(|d| d.clubs.values()).chain(pool.values());
        let codes: BTreeSet<&str> = clubs().map(|club| club.code.as_str()).collect();
        if codes.len() != clubs().count() {
            return Err(WorldError::InvalidLeague(format!("duplicate club codes in {}", nation.pack)));
        }
        Ok(Self { divisions, pool, pool_strengths })
    }

    /// The three-tier English world (M4c P1): League One played, League Two the pool.
    pub fn england_three() -> Result<Self, WorldError> {
        let top = ImportedLeague::for_pack(PREMIER_LEAGUE)?;
        let second = ImportedLeague::from_league(&SECOND_DIVISION)?;
        let third = ImportedLeague::from_league(&THIRD_DIVISION)?;
        if second.source.start != top.source.start || third.source.start != top.source.start {
            return Err(WorldError::InvalidLeague("the divisions start on different days".into()));
        }
        let snapshot: PoolSnapshot = serde_json::from_str(LEAGUE_TWO)
            .map_err(|error| WorldError::InvalidLeague(error.to_string()))?;
        let pool: BTreeMap<_, _> = snapshot.clubs.into_iter().map(|club| (club.id, club)).collect();
        if !pool.keys().map(|id| id.0).eq(range(LEAGUE_TWO_FIRST, LEAGUE_TWO_COUNT)) {
            return Err(WorldError::InvalidLeague("wrong clubs for the pool".into()));
        }
        let pool_strengths = club_strengths(&pool, CHAMPIONSHIP, snapshot.strengths)?;
        let codes: BTreeSet<&str> = top.clubs.values().chain(second.clubs.values())
            .chain(third.clubs.values()).chain(pool.values())
            .map(|club| club.code.as_str()).collect();
        if codes.len() != 20 + SECOND_DIVISION.count + LEAGUE_ONE_COUNT + LEAGUE_TWO_COUNT {
            return Err(WorldError::InvalidLeague("duplicate club codes in england".into()));
        }
        Ok(Self { divisions: vec![top, second, third], pool, pool_strengths })
    }
}

impl ImportedLeague {
    /// The strengths its generated squads are built to: the same mean, spread by `stretch`.
    pub fn squad_strengths(&self) -> BTreeMap<TeamId, f64> {
        let mean = self.strengths.values().sum::<f64>() / self.strengths.len() as f64;
        self.strengths.iter().map(|(&team, s)| (team, mean + (s - mean) * self.stretch)).collect()
    }

    pub fn load() -> Result<Self, WorldError> {
        Self::for_pack(PREMIER_LEAGUE)
    }

    pub fn for_pack(pack: &str) -> Result<Self, WorldError> {
        let league = LEAGUES.iter().find(|l| l.name == pack).ok_or_else(|| {
            WorldError::InvalidLeague(format!("unknown league {pack}"))
        })?;
        Self::from_league(league)
    }

    fn from_league(league: &League) -> Result<Self, WorldError> {
        let pack = league.name;
        let snapshot: Snapshot = serde_json::from_str(league.json)
            .map_err(|error| WorldError::InvalidLeague(error.to_string()))?;
        let clubs: BTreeMap<_, _> = snapshot
            .clubs
            .into_iter()
            .map(|club| (club.id, club))
            .collect();
        let codes: BTreeSet<_> = clubs.values().map(|club| club.code.as_str()).collect();
        let ids_match = clubs.keys().map(|id| id.0).eq(range(league.first, league.count));
        if !ids_match || codes.len() != league.count {
            return Err(WorldError::InvalidLeague(format!("wrong clubs for {pack}")));
        }
        let mut first = league.first;
        let groups: Vec<BTreeSet<TeamId>> = league.groups.iter()
            .map(|&size| {
                let group = range(first, size).map(TeamId).collect();
                first += size as u64;
                group
            })
            .collect();
        if snapshot.groups != groups {
            return Err(WorldError::InvalidLeague(format!("wrong groups for {pack}")));
        }
        let start = snapshot.source.start_instant()?;
        let mut pairs = BTreeSet::new();
        let mut fixtures = Vec::with_capacity(snapshot.fixtures.len());
        let mut historical_counts = BTreeMap::new();
        let mut locals = Vec::with_capacity(snapshot.fixtures.len());
        for row in snapshot.fixtures {
            let local =
                NaiveDateTime::parse_from_str(&row.kickoff, "%Y-%m-%dT%H:%M").map_err(|error| {
                    WorldError::InvalidLeague(format!("invalid kickoff {}: {error}", row.kickoff))
                })?;
            let kickoff = SimInstant::from_london(local).single().ok_or_else(|| {
                WorldError::InvalidLeague(format!("ambiguous or skipped kickoff {}", row.kickoff))
            })?;
            if row.home == row.away
                || !clubs.contains_key(&row.home)
                || !clubs.contains_key(&row.away)
                || !pairs.insert((row.home, row.away))
            {
                return Err(WorldError::InvalidLeague(format!(
                    "invalid fixture {} v {} at {}",
                    row.home.0, row.away.0, row.kickoff
                )));
            }
            let (group, first, size) = league.group_of(row.home);
            if league.group_of(row.away).0 != group {
                return Err(WorldError::InvalidLeague(format!("{pack} has a fixture between two groups")));
            }
            let ids = if groups.is_empty() { league.ids } else { competitions::group_base(group, true) };
            let event = ScheduledEvent::at_kickoff(
                EventId(ids + (row.home.0 - first) * size as u64 + row.away.0 - first),
                kickoff,
                Fixture {
                    home: row.home,
                    away: row.away,
                },
            );
            if (event.at <= start) != row.score.is_some() {
                return Err(WorldError::InvalidLeague(format!(
                    "incorrect historical score coverage for fixture {}",
                    event.id.0
                )));
            }
            locals.push((local, row.home, row.away));
            for club in [row.home, row.away] {
                if row.score.is_some() {
                    *historical_counts.entry(club).or_insert(0) += 1;
                }
            }
            fixtures.push((event, row.score));
        }
        // A club of an odd-sized group can still be waiting for its first match.
        let waiting = league.groups.iter().filter(|&&size| size % 2 == 1).count();
        if fixtures.iter().filter(|(_, score)| score.is_some()).count() != league.opening
            || historical_counts.len() + waiting < league.count
            || (pack == PREMIER_LEAGUE && historical_counts.values().any(|&n| n != 3))
            || snapshot.provisional.iter().any(|pair| !pairs.contains(pair))
        {
            return Err(WorldError::InvalidLeague(format!("invalid opening data for {pack}")));
        }
        let whole = [clubs.keys().copied().collect::<BTreeSet<TeamId>>()];
        for members in if groups.is_empty() { &whole[..] } else { &groups[..] } {
            let locals: Vec<_> = locals.iter().filter(|(_, home, _)| members.contains(home)).copied().collect();
            calendar::verify_with(&locals, members, league.halves, false).map_err(WorldError::InvalidLeague)?;
        }
        let strengths = club_strengths(&clubs, pack, snapshot.strengths)?;
        Ok(Self {
            source: snapshot.source,
            targets: snapshot.targets,
            provisional: snapshot.provisional.len(),
            clubs,
            strengths,
            stretch: 1.0,
            fixtures,
        })
    }
}

fn club_strengths(
    clubs: &BTreeMap<TeamId, Club>,
    pack: &str,
    priors: BTreeMap<String, f64>,
) -> Result<BTreeMap<TeamId, f64>, WorldError> {
    let rows = if pack == PREMIER_LEAGUE {
        serde_json::from_str::<StrengthFile>(STRENGTH)
            .map_err(|error| WorldError::InvalidLeague(format!("club strength: {error}")))?
            .clubs
    } else {
        priors.into_iter().map(|(code, value)| StrengthRow {
            code, expected_goal_difference_per_game: value,
        }).collect()
    };
    let by_code: BTreeMap<_, _> =
        clubs.values().map(|club| (club.code.as_str(), club.id)).collect();
    let mut strengths = BTreeMap::new();
    for row in rows {
        let team = by_code.get(row.code.as_str()).copied().ok_or_else(|| {
            WorldError::InvalidLeague(format!("club strength for unknown club {}", row.code))
        })?;
        let value = row.expected_goal_difference_per_game;
        if !value.is_finite() || value.abs() > 3.0 || strengths.insert(team, value).is_some() {
            return Err(WorldError::InvalidLeague(format!(
                "invalid or duplicate club strength for {}",
                row.code
            )));
        }
    }
    // A league's own priors are centred; the lower divisions of a world sit on the top
    // division's scale.
    let total: f64 = strengths.values().sum();
    let lower = !LEAGUES.iter().any(|league| league.name == pack);
    if strengths.len() != clubs.len() || (!lower && total.abs() > 0.01) {
        return Err(WorldError::InvalidLeague(
            "club strengths must cover every club and sum to zero".into(),
        ));
    }
    Ok(strengths)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stretched division keeps its mean strength and every pair of clubs keeps its order,
    /// with each gap the stretch times what it was.
    #[test]
    fn a_stretch_spreads_a_division_about_its_mean() {
        for nation in NATIONS {
            for division in ImportedWorld::national(nation).unwrap().divisions {
                let squads = division.squad_strengths();
                let mean = |s: &BTreeMap<TeamId, f64>| s.values().sum::<f64>() / s.len() as f64;
                assert!((mean(&squads) - mean(&division.strengths)).abs() < 1e-12);
                for (a, b) in division.strengths.iter().zip(division.strengths.iter().skip(1)) {
                    let (was, now) = (a.1 - b.1, squads[a.0] - squads[b.0]);
                    assert!((now - division.stretch * was).abs() < 1e-12, "{}", nation.pack);
                }
            }
        }
    }

    /// Every second team and its first team are clubs of one national world.
    #[test]
    fn every_second_team_has_its_first_team_in_the_same_world() {
        let mut found = 0;
        for nation in NATIONS {
            let world = ImportedWorld::national(nation).unwrap();
            let clubs: BTreeMap<TeamId, Club> = world.divisions.into_iter().flat_map(|d| d.clubs).chain(world.pool).collect();
            let teams = first_teams(&clubs);
            assert!(teams.iter().all(|(second, first)| second != first));
            found += teams.len();
            // Regrouping needs to know where every club plays.
            let places = places_of(nation.pack).unwrap();
            if nation.places.is_some() {
                assert!(clubs.keys().all(|id| places.contains_key(id)), "{}", nation.pack);
                assert_eq!(nation.group_names.len(), (nation.format)().tiers[2].groups.len());
            }
        }
        assert_eq!(found, SECOND_TEAMS.len());
    }
}
