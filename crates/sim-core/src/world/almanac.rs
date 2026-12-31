//! The almanac (spec 10 §5.15): what every season was won by, each club's seasons, honours,
//! managers and leaders, the records of a club or a division, and a player's career.
//!
//! Nothing is stored and nothing in play reads it. Every line comes from the saved results,
//! team sheets, moves and deals, so an entry about a finished season never changes. It
//! starts where the career does: results from before it count in the tables, but nobody
//! knows who played in them.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::{EventId, EventKind, Fixture, Score, World, WorldError, kickoff, season_of};
use crate::competitions::{Kind, WORLD};
use crate::matchday::Move;
use crate::{PersonId, Position, SimInstant, Standing, TeamId, league};

mod europe;
pub use europe::EuropeanFinal;

/// How many leaders a list names.
const LEADERS: usize = 10;
/// The totals worth a line in a player's story: matches and goals.
pub(super) const MATCHES: [u32; 6] = [100, 200, 300, 400, 500, 600];
pub(super) const GOALS: [u32; 6] = [50, 100, 150, 200, 250, 300];

/// A finished fixture.
pub(super) struct Game {
    pub(super) id: EventId,
    pub(super) at: SimInstant,
    pub(super) season: u16,
    pub(super) kind: Kind,
    /// Its division and group, for a league match.
    pub(super) section: Option<(u8, u8)>,
    pub(super) fixture: Fixture,
    pub(super) score: Score,
}

impl Game {
    /// The goals `team` scored and let in.
    fn goals(&self, team: TeamId) -> (u8, u8) {
        if self.fixture.home == team { (self.score.home, self.score.away) } else { (self.score.away, self.score.home) }
    }

    fn has(&self, team: TeamId) -> bool {
        self.fixture.home == team || self.fixture.away == team
    }
}

/// A division as a season left it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DivisionYear {
    pub division: u8,
    pub name: &'static str,
    /// The winner of each group, in a finished season; of the whole where it has none.
    pub champions: Vec<ClubLine>,
    /// Who came up and went down from it, once the next season is known.
    pub promoted: Vec<String>,
    pub relegated: Vec<String>,
    /// Who scored most, all of them if level.
    pub scorers: Vec<Leader>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClubLine {
    pub team: TeamId,
    pub club: String,
    pub points: i32,
    pub played: u32,
    /// Points clear of the second.
    pub clear: i32,
}

/// A season of the world.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AlmanacYear {
    pub season: u16,
    pub over: bool,
    pub divisions: Vec<DivisionYear>,
    /// The cup's winner, the beaten finalist and the score, once it is won: the FA Cup in
    /// England, the national cup elsewhere.
    pub cup: Option<(String, String, Score)>,
    /// That cup's name, in a world with one, and the EFL Cup in England's.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cup_name: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub league_cup: Option<(String, String, Score)>,
    /// UEFA's trophies, once they are won, in a world with Europe.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub europe: Vec<EuropeanFinal>,
    /// The players who stopped at its end and had played most here, with their last clubs.
    pub retired: Vec<Leader>,
}

/// A player's total.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Leader {
    pub person: PersonId,
    pub name: String,
    pub club: String,
    pub matches: u32,
    pub goals: u32,
}

/// How a club's season went in its league.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClubSeason {
    pub season: u16,
    /// `None` for a season below the divisions the career plays.
    pub division: Option<u8>,
    pub division_name: &'static str,
    pub group: Option<&'static str>,
    pub place: usize,
    pub of: usize,
    pub played: u32,
    pub won: u32,
    pub drawn: u32,
    pub lost: u32,
    pub goals_for: u32,
    pub goals_against: u32,
    pub points: i32,
    pub over: bool,
    /// "Champions", "Promoted", "Relegated", or both of a champion's.
    pub outcome: Vec<&'static str>,
    /// How far it went in the cup.
    pub cup: Option<&'static str>,
    pub cup_won: bool,
    /// The same for the EFL Cup.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub league_cup: Option<&'static str>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub league_cup_won: bool,
    /// The last round it played in Europe, and the trophy it won there.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub europe: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub europe_won: Option<&'static str>,
    pub scorer: Option<Leader>,
}

/// A manager's time at a club. The first is 0; from board model 4 he has a name.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Reign {
    pub number: u32,
    /// `None` for whoever was there when the career opened.
    pub from: Option<SimInstant>,
    pub until: Option<SimInstant>,
    pub yours: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub person: Option<crate::managers::Id>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    /// The club's league matches in the reign, and its points from them.
    pub matches: u32,
    pub points: u32,
}

/// The best or worst of its kind.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub what: &'static str,
    /// Goals, matches, points, whole years or pence: what the record is counted in.
    pub value: i64,
    /// The club or the player that holds it.
    pub holder: String,
    pub person: Option<PersonId>,
    /// The match, the club or the deal behind it.
    pub note: String,
    pub season: u16,
    pub at: Option<SimInstant>,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ClubHistory {
    pub team: TeamId,
    pub club: String,
    /// What it has won: the season and the title.
    pub honours: Vec<(u16, String)>,
    pub seasons: Vec<ClubSeason>,
    pub managers: Vec<Reign>,
    /// Most matches and most goals for the club, in every competition.
    pub appearances: Vec<Leader>,
    pub goals: Vec<Leader>,
    pub records: Vec<Record>,
}

/// A player's season at one club.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerSeason {
    pub season: u16,
    pub club: String,
    pub division: Option<u8>,
    pub league_matches: u32,
    pub league_goals: u32,
    /// Cups and playoffs.
    pub other_matches: u32,
    pub other_goals: u32,
    /// How many of the others were in Europe.
    #[serde(skip_serializing_if = "none")]
    pub europe_matches: u32,
    #[serde(skip_serializing_if = "none")]
    pub europe_goals: u32,
    pub minutes: u32,
}

fn none(count: &u32) -> bool {
    *count == 0
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Milestone {
    pub at: SimInstant,
    pub what: String,
    pub club: String,
}

/// Where a player's career has taken him.
#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum Whereabouts {
    AtAClub,
    WithoutAClub,
    Abroad,
    Retired,
    /// Gone from the leagues the career plays.
    Gone,
}

#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct PlayerHistory {
    pub person: PersonId,
    pub name: String,
    pub position: Position,
    pub age: f64,
    pub now: Whereabouts,
    pub club: Option<String>,
    pub seasons: Vec<PlayerSeason>,
    /// Each change of club: the day, from and to (none for no club here).
    pub moves: Vec<(SimInstant, Option<String>, Option<String>)>,
    pub milestones: Vec<Milestone>,
}

/// The longest run of `good` among `games` in order: its length and its last game.
fn longest<'a>(games: impl Iterator<Item = &'a Game>, good: impl Fn(&Game) -> bool) -> Option<(usize, &'a Game)> {
    let (mut run, mut best) = (0, None::<(usize, &Game)>);
    for game in games {
        run = if good(game) { run + 1 } else { 0 };
        if run > best.map_or(0, |(length, _)| length) {
            best = Some((run, game));
        }
    }
    best
}

/// The first of those with the greatest key.
fn greatest<T, K: Ord>(items: impl Iterator<Item = T>, key: impl Fn(&T) -> K) -> Option<T> {
    items.fold(None, |best: Option<T>, item| match best {
        Some(held) if key(&held) >= key(&item) => Some(held),
        _ => Some(item),
    })
}

impl World {
    /// Every finished fixture so far, in order.
    pub(super) fn finished(&self) -> Vec<Game> {
        let mut games: Vec<Game> = self.calendar.iter().filter_map(|event| {
            let EventKind::Fixture(fixture) = event.kind else { return None };
            let score = self.results.get(&event.id)?.score;
            Some(Game {
                id: event.id,
                at: kickoff(event.at),
                season: season_of(event.at),
                kind: WORLD.find(event.id).0.kind,
                section: league::section_of(event.id),
                fixture,
                score,
            })
        }).collect();
        games.sort_by_key(|game| (game.at, game.id));
        games
    }

    /// The seasons with fixtures, and the clubs of each division and group in them.
    pub(super) fn sections(&self) -> BTreeMap<u16, BTreeMap<(u8, u8), BTreeSet<TeamId>>> {
        let mut seasons: BTreeMap<u16, BTreeMap<(u8, u8), BTreeSet<TeamId>>> = BTreeMap::new();
        for event in &self.calendar {
            if let (EventKind::Fixture(f), Some(section)) = (event.kind, league::section_of(event.id)) {
                seasons.entry(season_of(event.at)).or_default().entry(section).or_default().extend([f.home, f.away]);
            }
        }
        seasons
    }

    /// The table of a section as it stands, or as it finished.
    pub(super) fn table_of(&self, games: &[Game], season: u16, section: (u8, u8), clubs: &BTreeSet<TeamId>) -> Result<Vec<Standing>, WorldError> {
        let played = games.iter().filter(|g| g.season == season && g.section == Some(section)).map(|g| (g.fixture, g.score)).collect();
        self.settle_table(clubs.iter().copied(), played, season, self.now)
    }

    pub(super) fn known_as(&self, team: TeamId) -> String {
        self.matchday.as_ref().and_then(|s| s.side(team)).map_or_else(String::new, |club| club.name.clone())
    }

    /// Each player's matches and goals for each club in `games`.
    fn totals<'a>(&self, games: impl Iterator<Item = &'a Game>) -> BTreeMap<(PersonId, TeamId), (u32, u32)> {
        let mut totals: BTreeMap<(PersonId, TeamId), (u32, u32)> = BTreeMap::new();
        let Some(state) = self.matchday.as_ref() else { return totals };
        for played in games.filter_map(|game| state.played.get(&game.id)) {
            for a in &played.appearances {
                totals.entry((a.person, a.team)).or_default().0 += 1;
            }
            for shot in played.shots.iter().filter(|s| s.goal) {
                totals.entry((shot.shooter, shot.team)).or_default().1 += 1;
            }
        }
        totals
    }

    fn leader(&self, person: PersonId, club: TeamId, (matches, goals): (u32, u32)) -> Leader {
        let name = self.matchday.as_ref().and_then(|s| s.person(person)).map_or_else(String::new, |p| p.name.clone());
        Leader { person, name, club: self.known_as(club), matches, goals }
    }

    /// A division's top scorers in a season: everyone level at the top. A player who
    /// moved within it keeps his goals, under the club he scored the last of them for.
    fn top_scorers(&self, games: &[Game], season: u16, division: u8) -> Vec<Leader> {
        let league = games.iter().filter(|g| g.season == season && g.section.is_some_and(|(d, _)| d == division));
        let mut all: BTreeMap<PersonId, (TeamId, u32, u32)> = BTreeMap::new();
        for game in league {
            for ((person, team), (matches, goals)) in self.totals(std::iter::once(game)) {
                let his = all.entry(person).or_insert((team, 0, 0));
                *his = (team, his.1 + matches, his.2 + goals);
            }
        }
        let most = all.values().map(|t| t.2).max().filter(|&most| most > 0);
        all.into_iter().filter(|(_, t)| Some(t.2) == most)
            .map(|(person, (team, matches, goals))| self.leader(person, team, (matches, goals)))
            .collect()
    }

    /// The kinds of tie its cup has, the FA Cup's where there is one, and of the second cup
    /// beside it, with their names.
    pub(super) fn cup_kinds(&self) -> [Option<(Kind, &'static str)>; 2] {
        let national = self.national_cup().map(|cup| (Kind::NationalCup, cup.name));
        if self.fa_cup_rule().is_some() { [Some((Kind::Cup, "FA Cup")), national] } else { [national, None] }
    }

    /// A cup's final of the season, if it has been played: the winner, the loser and the
    /// score.
    fn cup_final(&self, games: &[Game], season: u16, kind: Option<(Kind, &str)>) -> Option<(TeamId, TeamId, Score)> {
        let (kind, _) = kind?;
        let last = games.iter().find(|g| {
            let over = league::cup_stage(g.id).map(|(round, _)| round == 5)
                .or_else(|| Some(self.cup_round(g.id)?.1.left == 1));
            g.season == season && g.kind == kind && over == Some(true)
        })?;
        let winner = self.tie_winner(&(last.id, last.fixture))?;
        let loser = if last.fixture.home == winner { last.fixture.away } else { last.fixture.home };
        Some((winner, loser, last.score))
    }

    /// The clubs of this world that won a cup in `season`, at home or in Europe, when, and
    /// its name.
    pub(super) fn cups_won(&self, games: &[Game], season: u16) -> Vec<(TeamId, SimInstant, &'static str)> {
        let home = self.cup_kinds().into_iter().filter_map(|kind| {
            let (winner, loser, _) = self.cup_final(games, season, kind)?;
            let last = games.iter().rev().find(|g| {
                g.season == season && Some(g.kind) == kind.map(|(kind, _)| kind)
                    && [(winner, loser), (loser, winner)].contains(&(g.fixture.home, g.fixture.away))
            })?;
            Some((winner, last.at, kind?.1))
        });
        let mut won: Vec<(TeamId, SimInstant, &'static str)> = home.collect();
        if let Ok(Some(edition)) = self.european_season(season) {
            won.extend(self.european_winners(&edition));
        }
        won
    }

    /// Every season of the world so far, oldest first.
    pub fn almanac(&self) -> Result<Vec<AlmanacYear>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let games = self.finished();
        let seasons = self.sections();
        let goodbyes = &state.farewells;
        let careers = if goodbyes.is_empty() { BTreeMap::new() } else { self.totals(games.iter()) };
        let last: BTreeMap<PersonId, TeamId> = goodbyes.iter().map(|f| (f.person, state.team_at(f.person, f.at))).collect();
        let names = |clubs: &mut dyn Iterator<Item = TeamId>| clubs.map(|team| self.known_as(team)).collect::<Vec<_>>();
        seasons.iter().map(|(&season, sections)| {
            let over = self.season_over(season);
            let next = seasons.get(&(season + 1));
            let tiers: BTreeSet<u8> = sections.keys().map(|&(tier, _)| tier).collect();
            let divisions = tiers.into_iter().map(|division| {
                let mut champions = Vec::new();
                for (&section, clubs) in sections.iter().filter(|(section, _)| over && section.0 == division) {
                    let table = self.table_of(&games, season, section, clubs)?;
                    champions.push(ClubLine {
                        team: table[0].team,
                        club: self.known_as(table[0].team),
                        points: table[0].points.into(),
                        played: table[0].played.into(),
                        clear: i32::from(table[0].points) - i32::from(table[1].points),
                    });
                }
                let went = |up: bool| -> Vec<String> {
                    let Some(next) = next else { return Vec::new() };
                    let here = sections.iter().filter(|(s, _)| s.0 == division).flat_map(|(_, clubs)| clubs);
                    names(&mut here.copied().filter(|team| {
                        let then = tier_in(next, *team);
                        if up { then < division } else { then > division }
                    }))
                };
                Ok(DivisionYear {
                    division,
                    name: self.division_name(division),
                    champions,
                    promoted: went(true),
                    relegated: went(false),
                    scorers: self.top_scorers(&games, season, division),
                })
            }).collect::<Result<_, WorldError>>()?;
            let [first, second] = self.cup_kinds();
            let [cup, league_cup] = [first, second].map(|kind| {
                let (winner, loser, score) = self.cup_final(&games, season, kind)?;
                Some((self.known_as(winner), self.known_as(loser), score))
            });
            let mut retired: Vec<Leader> = goodbyes.iter().filter(|f| season_of(f.at) == season && self.retired(f.person, self.now)).map(|f| {
                let theirs = careers.range((f.person, TeamId(0))..=(f.person, TeamId(u64::MAX)));
                let total = theirs.fold((0, 0), |sum, (_, t)| (sum.0 + t.0, sum.1 + t.1));
                self.leader(f.person, last[&f.person], total)
            }).collect();
            retired.sort_by_key(|l| (std::cmp::Reverse((l.matches, l.goals)), l.person));
            retired.truncate(LEADERS);
            let europe = self.european_season(season)?.map(|edition| self.european_finals(&edition)).unwrap_or_default();
            Ok(AlmanacYear { season, over, divisions, cup, cup_name: first.map(|(_, name)| name), league_cup, europe, retired })
        }).collect()
    }

    /// Whether every fixture `season` published has been played and its turn has come.
    pub(super) fn season_over(&self, season: u16) -> bool {
        self.calendar.iter().filter(|e| matches!(e.kind, EventKind::Fixture(_)) && season_of(e.at) == season)
            .all(|e| self.results.contains_key(&e.id))
            && (season_of(self.now) > season || self.season_ended())
    }

    /// Everything the career knows of a club's past.
    pub fn club_history(&self, team: TeamId) -> Result<ClubHistory, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let club = state.clubs.get(&team).ok_or_else(|| WorldError::Finance(format!("no club {}", team.0)))?;
        let games = self.finished();
        let sections = self.sections();
        let mut honours = Vec::new();
        let mut seasons = Vec::new();
        for (&season, divisions) in &sections {
            let over = self.season_over(season);
            let cups = self.cup_kinds();
            let [cup, league_cup] = cups.map(|kind| {
                let (kind, _) = kind?;
                self.round_of(games.iter().rfind(|g| g.season == season && g.kind == kind && g.has(team))?.id)
            });
            let [cup_won, league_cup_won] = cups.map(|kind| self.cup_final(&games, season, kind).is_some_and(|(winner, ..)| winner == team));
            let (europe, europe_won) = self.european_season(season)?
                .map(|edition| self.european_run(&games, &edition, season, team)).unwrap_or_default();
            let totals = self.totals(games.iter().filter(|g| g.season == season && g.has(team)));
            let scorer = greatest(totals.into_iter().filter(|((_, at), t)| *at == team && t.1 > 0), |(_, t)| (t.1, std::cmp::Reverse(t.0)))
                .map(|((person, at), t)| self.leader(person, at, t));
            let mut row = ClubSeason {
                season, division: None, division_name: "", group: None, place: 0, of: 0, played: 0, won: 0, drawn: 0, lost: 0,
                goals_for: 0, goals_against: 0, points: 0, over, outcome: Vec::new(),
                cup, cup_won, league_cup, league_cup_won, europe, europe_won, scorer,
            };
            if let Some((&section, clubs)) = divisions.iter().find(|(_, clubs)| clubs.contains(&team)) {
                let table = self.table_of(&games, season, section, clubs)?;
                let place = table.iter().position(|row| row.team == team).expect("it plays there");
                let his = &table[place];
                let grouped = divisions.keys().filter(|(tier, _)| *tier == section.0).count() > 1;
                row = ClubSeason {
                    division: Some(section.0),
                    division_name: self.division_name(section.0),
                    group: grouped.then(|| league::group_name(league::league_of(&state.clubs).ok()?, section.1)).flatten(),
                    place: place + 1,
                    of: table.len(),
                    played: his.played.into(),
                    won: his.won.into(),
                    drawn: his.drawn.into(),
                    lost: his.lost.into(),
                    goals_for: his.goals_for.into(),
                    goals_against: his.goals_against.into(),
                    points: his.points.into(),
                    ..row
                };
                if over && place == 0 {
                    row.outcome.push("Champions");
                    honours.push((season, match row.group {
                        Some(group) => format!("{} champions, {group}", row.division_name),
                        None => format!("{} champions", row.division_name),
                    }));
                }
                if let Some(next) = sections.get(&(season + 1)) {
                    match tier_in(next, team).cmp(&section.0) {
                        std::cmp::Ordering::Less => row.outcome.push("Promoted"),
                        std::cmp::Ordering::Greater => row.outcome.push("Relegated"),
                        std::cmp::Ordering::Equal => {}
                    }
                }
            } else if sections.get(&(season + 1)).is_some_and(|next| tier_in(next, team) < u8::MAX) {
                row.outcome.push("Promoted");
            }
            for ((_, name), _) in cups.into_iter().flatten().zip([cup_won, league_cup_won]).filter(|(_, won)| *won) {
                honours.push((season, format!("{name} winners")));
            }
            if let Some(name) = europe_won {
                honours.push((season, format!("{name} winners")));
            }
            seasons.push(row);
        }
        let own: Vec<&Game> = games.iter().filter(|g| g.has(team)).collect();
        let totals: Vec<_> = self.totals(own.iter().copied()).into_iter().filter(|((_, at), _)| *at == team).collect();
        let leaders = |key: fn((u32, u32)) -> (u32, u32)| {
            let mut best: Vec<_> = totals.iter().filter(|(_, t)| key(*t).0 > 0).collect();
            best.sort_by_key(|((person, _), t)| (std::cmp::Reverse(key(*t).0), key(*t).1, *person));
            best.iter().take(LEADERS).map(|((person, at), t)| self.leader(*person, *at, *t)).collect::<Vec<_>>()
        };
        let (appearances, goals) = (leaders(|(matches, goals)| (matches, u32::MAX - goals)), leaders(|(matches, goals)| (goals, matches)));
        Ok(ClubHistory {
            team,
            club: club.name.clone(),
            honours,
            seasons,
            managers: self.reigns(team, &own),
            appearances,
            goals,
            records: self.records_of(&own, Some(team))?,
        })
    }

    /// The managers of a club, one after another, with the caretaker's matches in nobody's
    /// reign.
    fn reigns(&self, team: TeamId, own: &[&Game]) -> Vec<Reign> {
        let changes = self.managers.as_ref().and_then(|m| m.changes.get(&team)).cloned().unwrap_or_default();
        let starts = std::iter::once(None).chain(changes.iter().map(|c| Some(c.appointed)));
        let ends = changes.iter().map(|c| Some(c.sacked)).chain(std::iter::once(None));
        (0..).zip(starts.zip(ends)).filter(|(_, (from, _))| from.is_none_or(|from| from <= self.now)).map(|(number, (from, until))| {
            let games = own.iter().filter(|g| {
                g.section.is_some() && from.is_none_or(|from| g.at >= from) && until.is_none_or(|until| g.at < until)
            });
            let (mut matches, mut points) = (0, 0);
            for game in games {
                let (scored, let_in) = game.goals(team);
                matches += 1;
                points += match scored.cmp(&let_in) {
                    std::cmp::Ordering::Greater => 3,
                    std::cmp::Ordering::Equal => 1,
                    std::cmp::Ordering::Less => 0,
                };
            }
            let while_there = from.unwrap_or_else(|| self.career_start());
            let yours = self.matchday.as_ref().is_some_and(|s| s.managed_at(while_there) == Some(team));
            let who = if yours { None } else { self.manager_name(team, while_there) };
            let (person, name) = who.unzip();
            Reign { number, from, until, yours, person, name, matches, points }
        }).collect()
    }

    /// The records of a division, or of every division this world plays.
    pub fn records(&self, division: Option<u8>) -> Result<Vec<Record>, WorldError> {
        self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let games = self.finished();
        let league: Vec<&Game> = games.iter()
            .filter(|g| g.section.is_some_and(|(tier, _)| division.is_none_or(|d| d == tier)))
            .collect();
        self.records_of(&league, None)
    }

    /// The records in `games`, held by `club` if one is given and by anybody otherwise.
    fn records_of(&self, games: &[&Game], club: Option<TeamId>) -> Result<Vec<Record>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let mut records = Vec::new();
        let sides = |g: &Game| club.map_or(vec![g.fixture.home, g.fixture.away], |team| vec![team]);
        let told = |g: &Game| format!("{} {}-{} {}", self.known_as(g.fixture.home), g.score.home, g.score.away, self.known_as(g.fixture.away));
        let margin = |g: &Game, team| {
            let (scored, let_in) = g.goals(team);
            (i64::from(scored) - i64::from(let_in), i64::from(scored) + i64::from(let_in))
        };
        let mut of_match = |what, best: Option<(&Game, TeamId)>, value: &dyn Fn(&Game, TeamId) -> i64| {
            if let Some((game, team)) = best.filter(|(game, team)| value(game, *team) > 0) {
                records.push(Record {
                    what, value: value(game, team), holder: self.known_as(team), person: None, note: told(game),
                    season: game.season, at: Some(game.at),
                });
            }
        };
        let all = || games.iter().flat_map(|&g| sides(g).into_iter().map(move |team| (g, team)));
        of_match("Biggest win", greatest(all(), |(g, team)| margin(g, *team)), &|g, team| margin(g, team).0);
        if club.is_some() {
            of_match("Heaviest defeat", greatest(all(), |(g, team)| { let (m, n) = margin(g, *team); (-m, n) }), &|g, team| -margin(g, team).0);
        }
        of_match("Most goals in a match", greatest(all(), |(g, _)| margin(g, g.fixture.home).1), &|g, _| margin(g, g.fixture.home).1);
        // Runs and seasons are the league's.
        let teams: BTreeSet<TeamId> = games.iter().flat_map(|g| sides(g)).collect();
        type Good = fn(&Game, TeamId) -> bool;
        let runs: [(&'static str, Good); 3] = [
            ("Longest winning run", |g, team| g.goals(team).0 > g.goals(team).1),
            ("Longest unbeaten run", |g, team| g.goals(team).0 >= g.goals(team).1),
            ("Longest run without a win", |g, team| g.goals(team).0 <= g.goals(team).1),
        ];
        for (what, good) in runs {
            let best = greatest(teams.iter().filter_map(|&team| {
                let his = games.iter().copied().filter(|g| g.section.is_some() && g.has(team));
                longest(his, |g| good(g, team)).map(|(length, last)| (length, last, team))
            }), |&(length, last, _)| (length, std::cmp::Reverse(last.at)));
            if let Some((length, last, team)) = best {
                records.push(Record {
                    what, value: length as i64, holder: self.known_as(team), person: None,
                    note: format!("to {}", told(last)), season: last.season, at: Some(last.at),
                });
            }
        }
        let mut years: Vec<(u16, u8, Standing)> = Vec::new();
        let wanted: BTreeSet<(u16, (u8, u8))> = games.iter().filter_map(|g| Some((g.season, g.section?))).collect();
        let every = self.finished();
        for (season, sections) in self.sections().iter().filter(|(season, _)| self.season_over(**season)) {
            for (&section, clubs) in sections.iter().filter(|(section, _)| wanted.contains(&(*season, **section))) {
                let table = self.table_of(&every, *season, section, clubs)?;
                years.extend(table.into_iter().filter(|row| club.is_none_or(|team| team == row.team)).map(|row| (*season, section.0, row)));
            }
        }
        type Count = fn(&Standing) -> i64;
        // Divisions play different numbers of matches, so the fewest are of the longest season.
        let longest_season = years.iter().map(|(_, _, row)| row.played).max();
        let counts: [(&'static str, bool, Count); 4] = [
            ("Most points in a season", true, |row| row.points.into()),
            ("Fewest points in a season", false, |row| row.points.into()),
            ("Most goals in a season", true, |row| row.goals_for.into()),
            ("Fewest goals against in a season", false, |row| row.goals_against.into()),
        ];
        for (what, most, count) in counts {
            let field = years.iter().filter(|(_, _, row)| most || Some(row.played) == longest_season);
            if let Some((season, division, row)) = greatest(field, |(_, _, row)| if most { count(row) } else { -count(row) }) {
                records.push(Record {
                    what, value: count(row), holder: self.known_as(row.team), person: None,
                    note: format!("{} matches in the {}", row.played, self.division_name(*division)), season: *season, at: None,
                });
            }
        }
        // Players: a match, a season and a career.
        let name = |person: PersonId| state.players.get(&person).map_or_else(String::new, |p| p.name.clone());
        let here = |team: TeamId| !team.is_guest() && club.is_none_or(|club| club == team);
        let hauls = games.iter().flat_map(|&g| {
            self.totals(std::iter::once(g)).into_iter().filter(|((_, team), _)| here(*team)).map(move |((person, team), t)| (g, person, team, t.1))
        });
        if let Some((game, person, team, goals)) = greatest(hauls, |h| h.3).filter(|h| h.3 > 0) {
            records.push(Record {
                what: "Most goals by a player in a match", value: goals.into(), holder: name(person), person: Some(person),
                note: format!("{}, for {}", told(game), self.known_as(team)), season: game.season, at: Some(game.at),
            });
        }
        let seasons: BTreeSet<u16> = games.iter().map(|g| g.season).collect();
        let yearly = seasons.iter().flat_map(|&season| {
            let his = self.totals(games.iter().copied().filter(|g| g.season == season && g.section.is_some()));
            his.into_iter().filter(|((_, team), _)| here(*team)).map(move |((person, team), t)| (season, person, team, t))
        });
        if let Some((season, person, team, (matches, goals))) = greatest(yearly, |(_, _, _, t)| t.1).filter(|y| y.3.1 > 0) {
            records.push(Record {
                what: "Most league goals by a player in a season", value: goals.into(), holder: name(person), person: Some(person),
                note: format!("in {matches} matches for {}", self.known_as(team)), season, at: None,
            });
        }
        let mut careers: BTreeMap<PersonId, (u32, u32)> = BTreeMap::new();
        for ((person, team), t) in self.totals(games.iter().copied()) {
            if here(team) {
                let his = careers.entry(person).or_default();
                *his = (his.0 + t.0, his.1 + t.1);
            }
        }
        let latest = games.last().map_or(0, |g| g.season);
        for (what, count) in [("Most matches", (|t| t.0) as fn((u32, u32)) -> u32), ("Most goals", |t| t.1)] {
            if let Some((person, t)) = greatest(careers.iter(), |(_, t)| count(**t)).filter(|(_, t)| count(**t) > 0) {
                records.push(Record {
                    what, value: count(*t).into(), holder: name(*person), person: Some(*person),
                    note: format!("{} matches, {} goals", t.0, t.1), season: latest, at: None,
                });
            }
        }
        // Ages: a player gets older with every match, so his first and last are enough.
        let mut spans: BTreeMap<PersonId, [&Game; 2]> = BTreeMap::new();
        for &game in games {
            for a in state.played.get(&game.id).iter().flat_map(|p| &p.appearances).filter(|a| here(a.team)) {
                spans.entry(a.person).and_modify(|span| span[1] = game).or_insert([game, game]);
            }
        }
        let aged = |person: PersonId, game: &Game| self.age_at(&state.players[&person], game.at);
        for (what, end, sign) in [("Youngest player", 0, -1.0), ("Oldest player", 1, 1.0)] {
            let best = spans.iter().map(|(&person, span)| (person, span[end]))
                .max_by(|a, b| (sign * aged(a.0, a.1)).total_cmp(&(sign * aged(b.0, b.1))).then(b.0.cmp(&a.0)));
            if let Some((person, game)) = best {
                let age = aged(person, game);
                records.push(Record {
                    what, value: age.floor() as i64, holder: name(person), person: Some(person),
                    note: format!("{} years and {} days, {}", age.floor(), (age.fract() * 365.25).floor(), told(game)),
                    season: game.season, at: Some(game.at),
                });
            }
        }
        // Fees belong to the world and to its clubs, not to a division.
        let code = club.and_then(|team| state.clubs.get(&team)).map(|club| club.code.clone());
        let deals = self.transfers()?;
        let mut fee = |what, wanted: &dyn Fn(&super::TransferRow) -> bool| {
            if let Some(deal) = greatest(deals.iter().filter(|d| d.fee > 0 && wanted(d)), |d| d.fee) {
                records.push(Record {
                    what, value: deal.fee, holder: deal.name.clone(), person: Some(deal.person),
                    note: format!("{} to {}, {}", deal.from, deal.to, deal.date), season: deal.window.0 as u16 - u16::from(!deal.window.1), at: None,
                });
            }
        };
        match code {
            Some(code) => {
                fee("Record signing", &|d| d.to == code);
                fee("Record sale", &|d| d.from == code);
            }
            None => fee("Record fee", &|_| true),
        }
        Ok(records)
    }

    /// A player's career since this one opened.
    pub fn player_history(&self, person: PersonId) -> Result<PlayerHistory, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let player = state.players.get(&person).ok_or_else(|| WorldError::Finance(format!("no player {}", person.0)))?;
        let mut seasons: Vec<PlayerSeason> = Vec::new();
        let mut milestones = Vec::new();
        let (mut matches, mut goals) = (0_u32, 0_u32);
        let sections = self.sections();
        for game in self.finished() {
            let Some(played) = state.played.get(&game.id) else { continue };
            let Some(his) = played.appearances.iter().find(|a| a.person == person) else { continue };
            let scored = played.shots.iter().filter(|s| s.goal && s.shooter == person).count() as u32;
            let club = self.known_as(his.team);
            let division = Some(tier_in(&sections[&game.season], his.team)).filter(|&tier| tier < u8::MAX);
            if seasons.last().is_none_or(|row| row.season != game.season || row.club != club) {
                seasons.push(PlayerSeason {
                    season: game.season, club: club.clone(), division, league_matches: 0, league_goals: 0, other_matches: 0, other_goals: 0,
                    europe_matches: 0, europe_goals: 0, minutes: 0,
                });
            }
            let row = seasons.last_mut().expect("just added");
            row.minutes += u32::from(his.minutes);
            if game.section.is_some() {
                row.league_matches += 1;
                row.league_goals += scored;
            } else {
                row.other_matches += 1;
                row.other_goals += scored;
            }
            if game.kind == Kind::Europe {
                row.europe_matches += 1;
                row.europe_goals += scored;
            }
            let mut mark = |what: String| milestones.push(Milestone { at: game.at, what, club: club.clone() });
            if matches == 0 {
                mark("First match".into());
            }
            matches += 1;
            if MATCHES.contains(&matches) {
                mark(format!("{matches} matches"));
            }
            if goals == 0 && scored > 0 {
                mark("First goal".into());
            }
            for total in GOALS.into_iter().filter(|total| (goals + 1..=goals + scored).contains(total)) {
                mark(format!("{total} goals"));
            }
            if scored >= 3 {
                mark(format!("{scored} goals in a match"));
            }
            goals += scored;
        }
        let named = |team: TeamId| state.clubs.get(&team).map(|club| club.name.clone());
        let moves = state.moves.iter().filter(|m| m.person == person)
            .map(|&Move { at, from, to, .. }| (at, named(from), named(to))).collect();
        let now = if player.team != TeamId::NONE {
            Whereabouts::AtAClub
        } else if self.retired(person, self.now) {
            Whereabouts::Retired
        } else if self.abroad(person) {
            Whereabouts::Abroad
        } else if self.free_agents()?.iter().any(|row| row.person == person && !row.gone) {
            Whereabouts::WithoutAClub
        } else {
            Whereabouts::Gone
        };
        Ok(PlayerHistory {
            person,
            name: player.name.clone(),
            position: player.position,
            age: self.age_at(player, self.now),
            now,
            club: named(player.team),
            seasons,
            moves,
            milestones,
        })
    }
}

/// The division `team` plays in, or `u8::MAX` for none of them.
fn tier_in(sections: &BTreeMap<(u8, u8), BTreeSet<TeamId>>, team: TeamId) -> u8 {
    sections.iter().find(|(_, clubs)| clubs.contains(&team)).map_or(u8::MAX, |(&(tier, _), _)| tier)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Systems, Until, WorkerCount, calibration::play_out, v2::career::MatchEngine};

    fn game(id: u64, home: u64, away: u64, score: (u8, u8)) -> Game {
        Game {
            id: EventId(id), at: SimInstant::from_seconds(id as i64), season: 2026, kind: Kind::League, section: Some((1, 0)),
            fixture: Fixture { home: TeamId(home), away: TeamId(away) }, score: Score { home: score.0, away: score.1 },
        }
    }

    /// Against the definition, on every series of ten results: the longest run is the
    /// longest stretch with nothing else in it, and the first such.
    #[test]
    fn a_run_is_the_longest_stretch() {
        for bits in 0_u32..1 << 10 {
            let games: Vec<Game> = (0..10).map(|k| game(k, 1, 2, ((bits >> k & 1) as u8, 0))).collect();
            let brute = (0..10).flat_map(|from| (from..10).map(move |to| (from, to)))
                .filter(|&(from, to)| (from..=to).all(|k| bits >> k & 1 == 1))
                .map(|(from, to)| (to - from + 1, std::cmp::Reverse(to)))
                .max();
            let found = longest(games.iter(), |g| g.score.home == 1).map(|(length, last)| (length as u64, std::cmp::Reverse(last.id.0)));
            assert_eq!(found, brute, "{bits:010b}");
        }
    }

    /// Everything two books of one career must agree on. Each identity is counted from the
    /// saved matches another way.
    fn adds_up(world: &World) {
        let state = world.matchday.as_ref().unwrap();
        let histories: Vec<ClubHistory> = state.clubs.keys().map(|&team| world.club_history(team).unwrap()).collect();
        let games = world.finished();
        for (&season, sections) in &world.sections() {
            for (&(tier, _), clubs) in sections {
                let rows: Vec<&ClubSeason> = histories.iter().filter(|h| clubs.contains(&h.team))
                    .map(|h| h.seasons.iter().find(|s| s.season == season).unwrap()).collect();
                let sum = |f: fn(&ClubSeason) -> u32| rows.iter().map(|r| f(r)).sum::<u32>();
                assert_eq!(sum(|r| r.won), sum(|r| r.lost));
                assert_eq!(sum(|r| r.drawn) % 2, 0);
                assert_eq!(sum(|r| r.goals_for), sum(|r| r.goals_against));
                let mut places: Vec<usize> = rows.iter().map(|r| r.place).collect();
                places.sort_unstable();
                assert_eq!(places, (1..=clubs.len()).collect::<Vec<_>>());
                assert!(rows.iter().all(|r| r.division == Some(tier) && r.played == r.won + r.drawn + r.lost));
            }
        }
        // A first manager and his successors share the league matches with the caretakers.
        for h in &histories {
            let matches = games.iter().filter(|g| g.section.is_some() && g.has(h.team)).count() as u32;
            let reigns: u32 = h.managers.iter().map(|r| r.matches).sum();
            assert!(reigns <= matches && (h.managers.len() > 1 || reigns == matches), "{}: {reigns} of {matches}", h.club);
            // One reign is running, or none while a caretaker has the side: a manager can
            // retire on the season's last day.
            let changes = world.managers.as_ref().and_then(|m| m.changes.get(&h.team));
            let caretaker = changes.and_then(|c| c.last()).is_some_and(|c| c.appointed > world.now);
            assert_eq!(h.managers.iter().filter(|r| r.until.is_none()).count(), usize::from(!caretaker), "{}", h.club);
            assert_eq!(h.honours.len(), h.seasons.iter().map(|s| usize::from(s.outcome.contains(&"Champions")) + usize::from(s.cup_won) + usize::from(s.league_cup_won)
                + usize::from(s.europe_won.is_some())).sum::<usize>());
        }
        // Goals: the players' totals are the scores of the matches played here.
        let here: u32 = games.iter().filter(|g| state.played.contains_key(&g.id))
            .map(|g| u32::from(g.score.home) + u32::from(g.score.away)).sum();
        let totals = world.totals(games.iter());
        assert_eq!(totals.values().map(|t| t.1).sum::<u32>(), here);
        // Each player's story is the same matches again.
        for person in state.players.keys().copied().step_by(37) {
            let his = world.player_history(person).unwrap();
            let theirs = totals.iter().filter(|((p, _), _)| *p == person).fold((0, 0), |sum, (_, t)| (sum.0 + t.0, sum.1 + t.1));
            let told = his.seasons.iter().fold((0, 0), |sum, s| {
                (sum.0 + s.league_matches + s.other_matches, sum.1 + s.league_goals + s.other_goals)
            });
            assert_eq!(told, theirs, "{}", his.name);
            assert_eq!(his.milestones.iter().filter(|m| m.what == "First match").count(), usize::from(theirs.0 > 0));
            assert_eq!(his.milestones.iter().filter(|m| m.what == "First goal").count(), usize::from(theirs.1 > 0));
        }
        // No match beats a record, and one matches it.
        let records = world.records(None).unwrap();
        let value = |what: &str| records.iter().find(|r| r.what == what).unwrap_or_else(|| panic!("no {what}")).value;
        let league: Vec<&Game> = games.iter().filter(|g| g.section.is_some()).collect();
        assert_eq!(value("Biggest win"), league.iter().map(|g| i64::from(g.score.home.abs_diff(g.score.away))).max().unwrap());
        assert_eq!(value("Most goals in a match"), league.iter().map(|g| i64::from(g.score.home + g.score.away)).max().unwrap());
        // The world's records are the best of the clubs'.
        for what in ["Longest winning run", "Longest unbeaten run", "Longest run without a win", "Most points in a season", "Most goals in a season"] {
            let best = histories.iter().flat_map(|h| &h.records).filter(|r| r.what == what).map(|r| r.value).max();
            assert_eq!(records.iter().find(|r| r.what == what).map(|r| r.value), best, "{what}");
        }
        assert!(value("Longest winning run") <= value("Longest unbeaten run"));
        assert!(value("Youngest player") <= value("Oldest player"));
    }

    fn story(world: &World) -> Vec<String> {
        world.almanac().unwrap().iter().map(|year| serde_json::to_string(year).unwrap()).collect()
    }

    #[test]
    fn two_months_add_up() {
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 4, TeamId(102), MatchEngine::V2).unwrap();
        Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
        let end = SimInstant::from_seconds(world.now.seconds() + 60 * 86_400);
        while world.now < end {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(Until::FullTime, WorkerCount::all()).unwrap();
        }
        adds_up(&world);
        // Nothing is won in October, and half a season sets no season's record.
        let year = &world.almanac().unwrap()[0];
        assert!(!year.over && year.divisions[0].champions.is_empty() && year.cup.is_none());
        assert_eq!(year.divisions[0].scorers[0].goals, world.awards(None, 1).unwrap().scorers[0].figures.goals);
        assert!(world.records(None).unwrap().iter().all(|r| !r.what.ends_with("in a season") || r.what.contains("player")));
    }

    /// A season with the cups and Europe: the books agree, UEFA's three trophies are there,
    /// and every European match of ours is in its two clubs' and its players' books once.
    #[test]
    fn a_season_in_europe_is_written_down() {
        let mut world = World::new_league(crate::ENGLAND, 3, TeamId(102), MatchEngine::V2).unwrap();
        Systems { cups: true, europe: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        play_out(&mut world, WorkerCount::all()).unwrap();
        adds_up(&world);
        let year = &world.almanac().unwrap()[0];
        let view = world.europe_view(Some(2026)).unwrap().unwrap();
        assert_eq!(year.europe.len(), 3);
        for (told, shown) in year.europe.iter().zip(&view.competitions) {
            let winner = shown.winner.as_ref().unwrap();
            assert_eq!((told.competition, &told.winner, told.ours), (shown.name, &winner.club, winner.ours));
            assert!(told.score.home > told.score.away || told.penalties && told.score.home == told.score.away);
        }
        let (state, games) = (world.matchday().unwrap(), world.finished());
        let nights: Vec<&Game> = games.iter().filter(|g| g.kind == Kind::Europe).collect();
        let mut trophies = 0;
        for team in state.clubs.keys().copied() {
            let season = &world.club_history(team).unwrap().seasons[0];
            assert_eq!(season.europe.is_some(), nights.iter().any(|g| g.has(team)));
            let round = |g: &&&Game| crate::europe::Night::of(g.id).unwrap().round;
            let furthest = nights.iter().filter(|g| g.has(team)).max_by_key(round);
            assert_eq!(season.europe, furthest.and_then(|g| world.round_of(g.id)));
            trophies += usize::from(season.europe_won.is_some());
        }
        assert_eq!(trophies, year.europe.iter().filter(|f| f.ours).count());
        let ours = nights.iter().filter_map(|g| state.played.get(&g.id)).flat_map(|p| &p.appearances).filter(|a| !a.team.is_guest()).count();
        let told: u32 = state.players.keys().map(|&person| {
            world.player_history(person).unwrap().seasons.iter().map(|s| {
                assert!(s.europe_matches <= s.other_matches && s.europe_goals <= s.other_goals);
                s.europe_matches
            }).sum::<u32>()
        }).sum();
        assert_eq!(told as usize, ours);
    }

    /// England's two divisions and the cup over three years: the books agree, clubs change
    /// places one for one, and a finished season's page never changes.
    #[test]
    #[ignore = "three seasons of England, in release"]
    fn three_seasons_of_england_stay_written() {
        let managed = crate::league_clubs(crate::ENGLAND).unwrap()[0].id;
        let mut world = World::new_league(crate::ENGLAND, 1, managed, MatchEngine::V2).unwrap();
        let systems = Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) };
        systems.enable(&mut world).unwrap();
        let mut before: Vec<String> = Vec::new();
        for season in 0..3 {
            play_out(&mut world, WorkerCount::all()).unwrap();
            adds_up(&world);
            let years = world.almanac().unwrap();
            assert_eq!(years.len(), season + 1);
            assert!(years.iter().all(|y| y.over && y.cup.is_some() && y.divisions.iter().all(|d| d.champions.len() == 1)));
            for year in &years[..season] {
                let [top, second] = &year.divisions[..] else { panic!("two divisions") };
                assert!(top.promoted.is_empty() && top.relegated.len() == 3);
                assert_eq!((second.promoted.len(), second.relegated.len()), (3, 3));
                assert!(second.promoted.contains(&second.champions[0].club));
            }
            let now = story(&world);
            assert_eq!(now[..season.saturating_sub(1)], before[..season.saturating_sub(1)]);
            let first = world.now;
            while world.now == first {
                world.advance(Until::FullTime, WorkerCount::all()).unwrap();
            }
            before = story(&world);
            assert_eq!(before[..season], now[..season]);
        }
    }
}
