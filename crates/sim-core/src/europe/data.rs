//! The files under data/uefa/ that a career reads: the associations with their seasons, the
//! clubs that can enter, and who really did in 2026/27.

use std::collections::BTreeMap;
use std::sync::OnceLock;

use serde::Deserialize;

use crate::TeamId;

const ASSOCIATIONS: &str = include_str!("../../../../data/uefa/associations.json");
const HISTORY: &str = include_str!("../../../../data/uefa/history-2024-27.json");
const PHASE: &str = include_str!("../../../../data/uefa/league-phase-2026-27.json");
const CLUBS: &str = include_str!("../../../../data/uefa/clubs.json");
const POOLS: &str = include_str!("../../../../data/uefa/pools.json");

/// One of UEFA's 55 member associations.
#[derive(Clone, Copy, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub struct Association(pub(super) u8);

impl Association {
    pub fn named(name: &str) -> Option<Self> {
        data().associations.iter().position(|a| a.name == name).map(|i| Self(i as u8))
    }

    /// The association of one of the six packs, by the pack's name.
    pub fn of_pack(pack: &str) -> Option<Self> {
        let name = match pack {
            "england" | "premier-league" => "England",
            "spain" | "la-liga" => "Spain",
            "italy" | "serie-a" => "Italy",
            "germany" | "bundesliga" => "Germany",
            "france" | "ligue-1" => "France",
            "turkey" | "super-lig" => "Turkey",
            _ => return None,
        };
        Self::named(name)
    }

    pub fn name(self) -> &'static str {
        &data().associations[usize::from(self.0)].name
    }

    pub(crate) fn russia() -> Self {
        data().russia
    }

    pub(crate) fn liechtenstein() -> Self {
        data().liechtenstein
    }
}

/// All 55, in the file's order.
pub fn associations() -> impl Iterator<Item = Association> {
    (0..data().associations.len() as u8).map(Association)
}

/// A club that can play in Europe in a career, as it stood in the summer of 2026.
#[derive(Clone, Debug)]
pub struct KnownClub {
    pub id: TeamId,
    pub name: String,
    pub association: Association,
    /// Its coefficient in 2021/22 to 2025/26, in thousandths.
    pub seasons: [i64; 5],
    /// A club of the six countries: its strength in its own top division, in goals a game
    /// against the average side, if it was in it.
    pub strength: Option<f64>,
    /// Any other club: 0 to 3, how high it usually comes at home (3 for a champion every year).
    pub standing: Option<f64>,
}

pub(super) struct Record {
    pub(super) name: String,
    /// By the year a season began, in thousandths.
    pub(super) seasons: BTreeMap<i32, i64>,
}

pub(super) struct Data {
    pub(super) associations: Vec<Record>,
    pub(super) clubs: Vec<KnownClub>,
    by_id: BTreeMap<TeamId, usize>,
    russia: Association,
    liechtenstein: Association,
}

/// The club with this number, if it was known in 2026.
pub fn club(id: TeamId) -> Option<&'static KnownClub> {
    data().by_id.get(&id).map(|&i| &data().clubs[i])
}

/// An association's clubs, by number.
pub fn clubs_of(association: Association) -> impl Iterator<Item = &'static KnownClub> {
    data().clubs.iter().filter(move |c| c.association == association)
}

/// A decimal in the files as thousandths.
pub(super) fn milli(value: f64) -> i64 {
    (value * 1000.0).round() as i64
}

pub(super) fn data() -> &'static Data {
    static DATA: OnceLock<Data> = OnceLock::new();
    DATA.get_or_init(|| {
        #[derive(Deserialize)]
        struct File {
            associations: Vec<Row>,
        }
        #[derive(Deserialize)]
        struct Row {
            association: String,
            seasons: BTreeMap<String, f64>,
        }
        type Six = (u64, String, [i64; 5], u8, Option<f64>);
        type Other = (u64, String, [i64; 5], f64);
        #[derive(Deserialize)]
        struct Pools {
            six: BTreeMap<String, Vec<Six>>,
            others: BTreeMap<String, Vec<Other>>,
        }
        let file: File = serde_json::from_str(ASSOCIATIONS).expect("associations.json is valid");
        let associations: Vec<Record> = file
            .associations
            .into_iter()
            .map(|row| Record {
                name: row.association,
                // "2024/25"; the unfinished "2026/27 to 17 Dec" is not a season.
                seasons: row
                    .seasons
                    .iter()
                    .filter(|(k, _)| k.len() == 7)
                    .map(|(k, &v)| (k[..4].parse().expect("a season's year"), milli(v)))
                    .collect(),
            })
            .collect();
        let find = |name: &str| {
            let at = associations.iter().position(|a| a.name == name);
            Association(at.unwrap_or_else(|| panic!("{name} is an association")) as u8)
        };
        let pools: Pools = serde_json::from_str(POOLS).expect("pools.json is valid");
        let mut clubs = Vec::new();
        for (country, rows) in pools.six {
            clubs.extend(rows.into_iter().map(|(id, name, seasons, _, strength)| KnownClub {
                id: TeamId(id), name, association: find(&country), seasons, strength, standing: None,
            }));
        }
        for (country, rows) in pools.others {
            clubs.extend(rows.into_iter().map(|(id, name, seasons, standing)| KnownClub {
                id: TeamId(id), name, association: find(&country), seasons, strength: None,
                standing: Some(standing),
            }));
        }
        clubs.sort_by_key(|c| c.id);
        let by_id = clubs.iter().enumerate().map(|(i, c)| (c.id, i)).collect();
        let (russia, liechtenstein) = (find("Russia"), find("Liechtenstein"));
        Data { associations, clubs, by_id, russia, liechtenstein }
    })
}

/// How a club really came into 2026/27.
#[derive(Clone, Debug, Eq, PartialEq)]
pub(super) struct Entrant {
    /// The round it started in, as "uel.main_path.Q2" or "ucl.league_phase".
    pub(super) round: String,
    /// CH, N2 on, CW, LC, PW (a play-off for the last place) or holder.
    pub(super) how: String,
    /// "holder" or "EPS" beside it.
    pub(super) also: Option<String>,
}

/// A qualifying tie of 2026/27: the round, the clubs, each leg as the first club's goals and
/// the second's, extra time, and the shoot-out's winner.
#[derive(Clone, Debug)]
pub(super) struct PastTie {
    pub(super) round: String,
    pub(super) clubs: [TeamId; 2],
    pub(super) legs: [[u8; 2]; 2],
    pub(super) extra: bool,
    pub(super) shootout: Option<u8>,
}

pub(super) struct Opening {
    pub(super) entrants: BTreeMap<TeamId, Entrant>,
    pub(super) ties: Vec<PastTie>,
    pub(super) byes: Vec<TeamId>,
}

pub(super) fn entrants() -> &'static BTreeMap<TeamId, Entrant> {
    &opening().entrants
}

/// The summer of 2026 as it was.
pub(super) fn opening() -> &'static Opening {
    static OPENING: OnceLock<Opening> = OnceLock::new();
    OPENING.get_or_init(|| {
        #[derive(Deserialize)]
        struct File {
            #[serde(rename = "2026/27")]
            season: Season,
        }
        #[derive(Deserialize)]
        struct Season {
            entries: Vec<Vec<String>>,
            byes: Vec<(String, String)>,
            ties: Vec<Vec<serde_json::Value>>,
        }
        let file: File = serde_json::from_str(HISTORY).expect("history-2024-27.json is valid");
        let ids: BTreeMap<&str, TeamId> = data().clubs.iter().map(|c| (c.name.as_str(), c.id)).collect();
        let id = |name: &str| *ids.get(name).unwrap_or_else(|| panic!("{name} is in pools.json"));
        let goals = |v: &serde_json::Value| [0, 1].map(|i| v[i].as_u64().expect("goals") as u8);
        let text = |v: &serde_json::Value| v.as_str().expect("a name").to_owned();
        Opening {
            entrants: file
                .season
                .entries
                .iter()
                .map(|e| (id(&e[0]), Entrant { round: e[2].clone(), how: e[3].clone(), also: e.get(4).cloned() }))
                .collect(),
            ties: file
                .season
                .ties
                .iter()
                .map(|t| PastTie {
                    round: text(&t[0]),
                    clubs: [id(&text(&t[1])), id(&text(&t[2]))],
                    legs: [goals(&t[3]), goals(&t[4])],
                    extra: t.len() > 5,
                    shootout: t.get(6).map(|w| w.as_u64().expect("0 or 1") as u8),
                })
                .collect(),
            byes: file.season.byes.iter().map(|b| id(&b.1)).collect(),
        }
    })
}

/// A league-phase match of 2026/27 as UEFA dated it: day and Central European time.
#[derive(Clone, Copy, Debug)]
pub(super) struct PastFixture {
    pub(super) matchday: u8,
    pub(super) at: chrono::NaiveDateTime,
    pub(super) home: TeamId,
    pub(super) away: TeamId,
    /// The real score, where the file has it.
    pub(super) score: Option<[u8; 2]>,
}

struct LeaguePhase {
    /// The 36 of each competition in pot order.
    fields: [Vec<TeamId>; 3],
    fixtures: [Vec<PastFixture>; 3],
}

fn league_phase() -> &'static LeaguePhase {
    static PHASES: OnceLock<LeaguePhase> = OnceLock::new();
    PHASES.get_or_init(|| {
        #[derive(Deserialize)]
        struct Clubs {
            entrants_2026_27: Vec<Entrant>,
        }
        #[derive(Deserialize)]
        struct Entrant {
            club: String,
            league_phase: Option<String>,
            pot: Option<u8>,
        }
        #[derive(Deserialize)]
        struct Phases {
            ucl: Phase,
            uel: Phase,
            uecl: Phase,
        }
        #[derive(Deserialize)]
        struct Phase {
            matches: Vec<(u8, String, String, String, String, Option<[u8; 2]>)>,
        }
        let ids: BTreeMap<&str, TeamId> = data().clubs.iter().map(|c| (c.name.as_str(), c.id)).collect();
        let id = |name: &str| *ids.get(name).unwrap_or_else(|| panic!("{name} is in pools.json"));
        let clubs: Clubs = serde_json::from_str(CLUBS).expect("clubs.json is valid");
        let phases: Phases = serde_json::from_str(PHASE).expect("league-phase-2026-27.json is valid");
        let fields = super::Competition::ALL.map(|c| {
            // The file has them by coefficient, so only the pots are still to be put in order.
            let mut rows: Vec<(u8, TeamId)> = clubs
                .entrants_2026_27
                .iter()
                .filter(|e| e.league_phase.as_deref() == Some(c.key()))
                .map(|e| (e.pot.expect("a league-phase club has a pot"), id(&e.club)))
                .collect();
            rows.sort_by_key(|r| r.0);
            rows.into_iter().map(|r| r.1).collect()
        });
        let fixtures = [phases.ucl, phases.uel, phases.uecl].map(|phase| {
            phase
                .matches
                .iter()
                .map(|(matchday, day, time, home, away, score)| PastFixture {
                    matchday: *matchday,
                    at: chrono::NaiveDateTime::parse_from_str(&format!("{day} {time}"), "%Y-%m-%d %H:%M")
                        .expect("a date and a time"),
                    home: id(home),
                    away: id(away),
                    score: *score,
                })
                .collect()
        });
        LeaguePhase { fields, fixtures }
    })
}

/// The 36 clubs of a competition in 2026/27, in pot order.
pub(super) fn league_field(competition: super::Competition) -> &'static [TeamId] {
    &league_phase().fields[competition as usize]
}

pub(super) fn league_fixtures(competition: super::Competition) -> &'static [PastFixture] {
    &league_phase().fixtures[competition as usize]
}
