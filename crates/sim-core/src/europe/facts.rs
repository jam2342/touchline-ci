//! Real answers for the tests: the results of 2024/25 and 2025/26 and who entered.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::OnceLock;

use serde::Deserialize;
use serde_json::Value;

use super::coefficients::{LeagueRun, Run};
use super::{Association, Competition, Played, Round};
use crate::TeamId;

pub(super) type Match = (Round, TeamId, TeamId, Played);

/// One competition's season as it happened.
pub(super) struct Phase {
    /// In the order of the final table.
    pub(super) clubs: Vec<TeamId>,
    pub(super) league: Vec<(TeamId, TeamId, Played)>,
    pub(super) knockouts: Vec<Match>,
}

/// Names as numbers, for the tests only.
pub(super) struct Facts {
    pub(super) names: BTreeMap<String, TeamId>,
    pub(super) country: BTreeMap<TeamId, Association>,
    /// By the year the season began.
    pub(super) phases: BTreeMap<i32, [Phase; 3]>,
    pub(super) entries: BTreeMap<i32, Vec<Entered>>,
    pub(super) rankings: BTreeMap<i32, Vec<Association>>,
    pub(super) ties: BTreeMap<i32, Vec<Tie>>,
    pub(super) byes: BTreeMap<i32, Vec<TeamId>>,
    /// The coefficients of 2024/25's and 2025/26's Champions League clubs in thousandths, as
    /// published: our own sums only begin in 2021/22.
    pub(super) seeding: BTreeMap<(i32, TeamId), i64>,
}

pub(super) struct Entered {
    pub(super) club: TeamId,
    /// "ucl.league_path.Q3".
    pub(super) round: String,
    pub(super) how: String,
}

/// One qualifying tie: the round's name, the clubs, both legs as (first's, second's) goals,
/// and who went through.
pub(super) struct Tie {
    pub(super) round: String,
    pub(super) clubs: [TeamId; 2],
    pub(super) legs: [[u8; 2]; 2],
    pub(super) winner: usize,
}

pub(super) fn facts() -> &'static Facts {
    static FACTS: OnceLock<Facts> = OnceLock::new();
    FACTS.get_or_init(load)
}

#[derive(Deserialize)]
struct RawPhase {
    clubs: InOrder,
    league_phase: Vec<(u8, String, String, u8, u8)>,
    knockouts: Vec<Value>,
}

/// Read straight from the text: `Value` would sort the clubs by name.
#[derive(Deserialize)]
struct Results {
    #[serde(rename = "2024/25")]
    first: BTreeMap<String, RawPhase>,
    #[serde(rename = "2025/26")]
    second: BTreeMap<String, RawPhase>,
}

/// The keys of an object as the file has them.
struct InOrder(Vec<String>);

impl<'de> Deserialize<'de> for InOrder {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Keys;
        impl<'de> serde::de::Visitor<'de> for Keys {
            type Value = InOrder;
            fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: serde::de::MapAccess<'de>>(self, mut map: A) -> Result<InOrder, A::Error> {
                let mut keys = Vec::new();
                while let Some((key, _)) = map.next_entry::<String, Value>()? {
                    keys.push(key);
                }
                Ok(InOrder(keys))
            }
        }
        from.deserialize_map(Keys)
    }
}

fn load() -> Facts {
    let history: Value = serde_json::from_str(include_str!("../../../../data/uefa/history-2024-27.json")).unwrap();
    let mut results: Results = serde_json::from_str(include_str!("../../../../data/uefa/results-2024-26.json")).unwrap();
    let mut names: BTreeMap<String, TeamId> =
        super::associations().flat_map(super::clubs_of).map(|c| (c.name.clone(), c.id)).collect();
    let mut country: BTreeMap<TeamId, Association> =
        super::associations().flat_map(super::clubs_of).map(|c| (c.id, c.association)).collect();
    let (mut entries, mut rankings, mut ties, mut byes) = <(BTreeMap<_, _>, BTreeMap<_, _>, BTreeMap<_, _>, BTreeMap<_, _>)>::default();
    let mut next = 9_000;
    for year in 2024..=2026 {
        let season = &history[format!("{year}/{}", year - 1999)];
        let text = |v: &Value| v.as_str().unwrap().to_owned();
        let mut list = Vec::new();
        for e in season["entries"].as_array().unwrap() {
            let id = *names.entry(text(&e[0])).or_insert_with(|| {
                next += 1;
                TeamId(next)
            });
            country.insert(id, Association::named(e[1].as_str().unwrap()).unwrap());
            list.push(Entered { club: id, round: text(&e[2]), how: text(&e[3]) });
        }
        entries.insert(year, list);
        rankings.insert(
            year,
            season["ranking"].as_array().unwrap().iter()
                .map(|r| Association::named(r[0].as_str().unwrap()).unwrap()).collect::<Vec<_>>(),
        );
        byes.insert(year, season["byes"].as_array().unwrap().iter().map(|b| names[b[1].as_str().unwrap()]).collect());
        let goals = |v: &Value| [0, 1].map(|i| v[i].as_u64().unwrap() as u8);
        ties.insert(
            year,
            season["ties"].as_array().unwrap().iter()
                .map(|t| {
                    let legs = [goals(&t[3]), goals(&t[4])];
                    let ahead = |i: usize| legs[0][i] + legs[1][i];
                    let winner = match t.get(6).and_then(Value::as_u64) {
                        Some(w) => w as usize,
                        None => usize::from(ahead(1) > ahead(0)),
                    };
                    Tie { round: text(&t[0]), clubs: [names[t[1].as_str().unwrap()], names[t[2].as_str().unwrap()]], legs, winner }
                })
                .collect::<Vec<_>>(),
        );
    }
    let seeding = [2024, 2025].into_iter()
        .flat_map(|y| history[format!("{y}/{}", y - 1999)]["seeding"].as_array().unwrap().iter().map(move |r| (y, r)))
        .map(|(y, r)| ((y, names[r[0].as_str().unwrap()]), super::data::milli(r[1].as_f64().unwrap()))).collect();
    let mut phases = BTreeMap::new();
    for (year, season) in [(2024, &mut results.first), (2025, &mut results.second)] {
        phases.insert(year, Competition::ALL.map(|c| {
            let raw = season.remove(c.key()).unwrap();
            Phase {
                clubs: raw.clubs.0.iter().map(|k| names[k]).collect(),
                league: raw.league_phase.iter()
                    .map(|(_, h, a, x, y)| (names[h], names[a], Played::score(*x, *y))).collect(),
                knockouts: raw.knockouts.iter()
                    .map(|k| {
                        let score = Played { extra: k.get(4).is_some(), ..Played::score(k[3][0].as_u64().unwrap() as u8, k[3][1].as_u64().unwrap() as u8) };
                        (Round::from_key(k[0].as_str().unwrap()).unwrap(), names[k[1].as_str().unwrap()], names[k[2].as_str().unwrap()], score)
                    })
                    .collect(),
            }
        }));
    }
    Facts { names, country, phases, entries, rankings, ties, byes, seeding }
}

/// Every club's season, from the results.
pub(super) fn runs(year: i32) -> Vec<(TeamId, Association, Run)> {
    let facts = facts();
    let mut runs: BTreeMap<TeamId, Run> = facts.entries[&year].iter().map(|e| (e.club, Run::default())).collect();
    let mut add = |slot: &dyn Fn(&mut Run) -> &mut [u32; 2], home: TeamId, away: TeamId, [x, y]: [u8; 2]| {
        for (club, own, other) in [(home, x, y), (away, y, x)] {
            let count = slot(runs.get_mut(&club).unwrap());
            count[0] += u32::from(own > other);
            count[1] += u32::from(own == other);
        }
    };
    for tie in &facts.ties[&year] {
        for leg in tie.legs {
            add(&|r| &mut r.qualifying, tie.clubs[0], tie.clubs[1], leg);
        }
    }
    for tie in facts.ties[&year].iter().filter(|t| t.round.starts_with("uecl")) {
        runs.get_mut(&tie.clubs[1 - tie.winner]).unwrap().out = Round::from_key(tie.round.rsplit('.').next().unwrap());
    }
    for (competition, phase) in Competition::ALL.into_iter().zip(&facts.phases[&year]) {
        for (place, club) in phase.clubs.iter().enumerate() {
            runs.get_mut(club).unwrap().league =
                Some(LeagueRun { competition, place, matches: [0; 2], play_offs: [0; 2], rounds: 0 });
        }
        let mut seen = BTreeSet::new();
        let league = phase.league.iter().map(|&(h, a, s)| (Round::League, h, a, s));
        for (round, home, away, score) in league.chain(phase.knockouts.iter().copied()) {
            for (club, own, other) in [(home, 0, 1), (away, 1, 0)] {
                let run = runs.get_mut(&club).unwrap().league.as_mut().unwrap();
                let count = if round == Round::KnockoutPlayOff { &mut run.play_offs } else { &mut run.matches };
                count[0] += u32::from(score.goals[own] > score.goals[other]);
                count[1] += u32::from(score.goals[own] == score.goals[other]);
                if round >= Round::Sixteen && seen.insert((round, club)) {
                    run.rounds += 1;
                }
            }
        }
    }
    runs.into_iter().map(|(club, run)| (club, facts.country[&club], run)).collect()
}
