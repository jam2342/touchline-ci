//! The board in a career (spec 07 §5.23-§5.25; `crate::board`). Replayed from the saved
//! matches whenever it is asked for, so nothing new is stored. Board model 1 is display
//! only. Under the sackings rule (board model 2) owners sack AI clubs' managers: a
//! review's decision depends only on the results before it, so the managers each club
//! has had are a pure function of the saved results, rebuilt on load and extended as the
//! career advances.

use std::collections::{BTreeMap, BTreeSet};

use serde::Serialize;

use super::{EventId, EventKind, ScheduledEvent, World, WorldError, kickoff};
use crate::{
    PersonId, Player, Position, SimInstant, TeamId,
    board::{self, Band, Fixture, Game, Owner, Tenure, Week},
    condition::History,
    matchday::{MatchdayState, PlayedFixture},
    rules::{RuleId, RulePayload, RuleRow},
    v2::career::Hire,
};

/// Spec 07's owner stream (`SUB_OWNER`): kinds 5-7 draw the simple M4 owner's patience
/// (0.2-0.8), meddling (0-0.5) and ambition (0-1, so half of owners move the target a place).
const SUB_OWNER: u16 = 0x0740;
/// Spec 07's board stream (`SUB_BOARD`): kind 1 is the weekly sacking roll.
const SUB_BOARD: u16 = 0x0730;
const SACK_ROLL: u16 = 1;
/// Spec 09's manager market (`MGR_MARKET`): kind 4 (`CARETAKER_PICK`) draws how long the
/// caretaker has the side.
const MGR_MARKET: u16 = 0x0905;
const CARETAKER_SPELL: u16 = 4;
/// The caretaker's spell: two to five weeks (spec 07 §5.25's 2-4 weeks, spec 09 §5.20's
/// 21-30 day median from vacancy to announcement).
const CARETAKER_DAYS: (i64, i64) = (14, 35);

/// One club's board as `sim-cli board` shows it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BoardView {
    pub team: TeamId,
    pub name: String,
    pub code: String,
    pub owner: Owner,
    /// The board's ranking of the squad (1 = strongest), and the target from it.
    pub rank: usize,
    pub target: u8,
    pub target_points: f64,
    /// Points now and projected (points plus expected points still to play).
    pub points: i32,
    pub projected: f64,
    pub position: usize,
    pub confidence: f64,
    pub band: Band,
    pub results: f64,
    pub objective: f64,
    /// The chance he would be sacked at this week's review.
    pub sack: f64,
    /// The season's weekly reviews so far.
    pub weeks: Vec<Week>,
    /// The chance he would have been sacked by now this season, had the board acted.
    pub sacked_by_now: f64,
    /// The manager in charge (0 = the club's first) and his league games in charge.
    pub hire: Hire,
    pub games: u32,
    /// A caretaker has the side until this appointment.
    pub caretaker_until: Option<SimInstant>,
    /// Every manager the club has sacked, oldest first.
    pub changes: Vec<Change>,
}

/// A manager sacked, and his successor's appointment (board model 2).
#[derive(Clone, Copy, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Change {
    pub sacked: SimInstant,
    /// When the sacked manager had taken charge (`None` for the club's first).
    pub since: Option<SimInstant>,
    /// League games in charge, and the confidence the owner sacked him at.
    pub games: u32,
    pub confidence: f64,
    pub appointed: SimInstant,
    /// The successor (`career::Hire`).
    pub hire: Hire,
}

/// The managers every club has had under the sackings rule, replayed from the results,
/// with what a replay can reuse: the judged games, each season's ranking once its first
/// review has passed, and every club's board at the end of each finished season (derived;
/// rebuilt on load).
#[derive(Clone, Debug, Default)]
pub(crate) struct Managers {
    pub(super) changes: BTreeMap<TeamId, Vec<Change>>,
    pub(super) games: BTreeMap<(EventId, TeamId), Game>,
    editions: BTreeMap<SimInstant, Edition>,
    /// By the season's end, and for the sackings flag the replay ran with.
    closed: BTreeMap<(SimInstant, bool), Vec<ClubBoard>>,
    /// Each club's newest review in the last replay.
    pub(super) latest: BTreeMap<TeamId, Week>,
    /// How far the reviews have run.
    seen: Option<SimInstant>,
}

impl Managers {
    /// When `team`'s manager in charge at `at` was appointed, if not its first.
    pub(crate) fn appointed(&self, team: TeamId, at: SimInstant) -> Option<SimInstant> {
        self.changes.get(&team)?.iter().rev().find(|change| change.appointed <= at).map(|change| change.appointed)
    }
}

/// A season as the board ranked it at its start, from the staff's estimates then.
#[derive(Clone, Debug)]
struct Edition {
    levels: BTreeMap<PersonId, f64>,
    quality: BTreeMap<TeamId, f64>,
}

/// A club's league season as the board reads it: its fixtures in calendar order and the
/// reviews due by then.
#[derive(Clone, Debug)]
struct Season {
    fixtures: Vec<Fixture>,
    mondays: Vec<SimInstant>,
}

/// A club's board replayed to a moment: its newest season and the manager in charge.
#[derive(Clone, Debug)]
struct ClubBoard {
    team: TeamId,
    owner: Owner,
    rank: usize,
    target: u8,
    target_points: f64,
    season: Season,
    weeks: Vec<Week>,
    tenure: Tenure,
    changes: Vec<Change>,
}

impl World {
    /// The owner `team` opened with (spec 07 §4.4's simple M4 owner), drawn from the seed.
    pub(crate) fn owner(&self, team: TeamId) -> Owner {
        self.drawn_owner(team, 0)
    }

    /// The `nth` owner of `team`, from 0.
    pub(super) fn drawn_owner(&self, team: TeamId, nth: u64) -> Owner {
        let draw = |kind: u16| self.rng.stream(SUB_OWNER, team.0, nth, kind).unit(0);
        Owner { patience: 0.2 + 0.6 * draw(5), meddling: 0.5 * draw(6), ambition: draw(7) }
    }

    /// When the sackings rule (board model 2) took effect and its model, for careers
    /// created with it.
    pub fn board_rule(&self) -> Option<(SimInstant, u8)> {
        self.rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Board { model } => Some((row.effective_from, model)),
            _ => None,
        })
    }

    /// Let owners sack AI clubs' managers in a new career, before its first match.
    pub fn enable_sackings(&mut self) -> Result<(), WorldError> {
        if self.board_rule().is_some() {
            return Ok(());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if !state.played.is_empty() {
            return Err(WorldError::InvalidSeed(
                "the sackings rule can only be switched on for a new career".into(),
            ));
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload: RulePayload::Board { model: board::MODEL },
        });
        self.rules = crate::rules::RuleSet::new(rows)
            .map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    /// The manager in charge of `team` at `at`: 0 for its first, `n` after its `n`th
    /// appointment.
    pub(crate) fn hire_at(&self, team: TeamId, at: SimInstant) -> Hire {
        self.managers.as_ref().and_then(|managers| managers.changes.get(&team)).map_or(0, |changes| {
            changes.iter().filter(|change| change.appointed <= at).count() as Hire
        })
    }

    /// Replay every review before `at` under the sackings rule, so the matches from `at`
    /// on kick off with the managers then in charge.
    pub(crate) fn review_boards_until(&mut self, at: SimInstant, history: &History) -> Result<(), WorldError> {
        if self.board_rule().is_none() {
            return Ok(());
        }
        let Some(state) = self.matchday.as_ref() else {
            return Ok(());
        };
        let mut managers = self.managers.take().map_or_else(Managers::default, |boxed| *boxed);
        let boards = self.replay_boards(state, at, history, &mut managers, true);
        managers.latest = boards.iter().filter_map(|club| Some((club.team, *club.weeks.last()?))).collect();
        managers.changes = boards.into_iter().map(|club| (club.team, club.changes)).collect();
        managers.seen = managers.seen.max(Some(at));
        self.managers = Some(Box::new(managers));
        self.refresh_employment();
        Ok(())
    }

    /// With the staff rule: have the reviews before `at` run, for whoever came to a club by
    /// then with his own staff. Development asks each week, so a loaded career, which
    /// replays it from the start, knows as much each week as it did in play.
    pub(super) fn settle_managers(&mut self, at: SimInstant, history: &History) -> Result<(), WorldError> {
        if self.staff_rule().is_none() || self.managers.as_ref().is_some_and(|m| m.seen >= Some(at)) {
            return Ok(());
        }
        self.review_boards_until(at, history)
    }

    /// A club's division, its board's pre-season rank there (1 = strongest) and the
    /// division's size, in the newest season the board had ranked by `at`.
    pub(crate) fn board_standing(&self, team: TeamId, at: SimInstant) -> Option<(u8, usize, usize)> {
        let managers = self.managers.as_deref()?;
        let editions = editions(&self.calendar);
        let (edition, ranking) = editions.iter().rev().find_map(|edition| {
            let opener = edition.iter().find(|event| matches!(event.kind, EventKind::Fixture(_)))?;
            let start = board_monday(SimInstant::from_seconds(kickoff(opener.at).seconds() - 7 * 86_400));
            if start > at {
                return None;
            }
            managers.editions.get(&start).map(|ranking| (*edition, ranking))
        })?;
        let divisions = divisions_of(edition);
        let division = *divisions.get(&team)?;
        let mut clubs: Vec<TeamId> = divisions.iter().filter(|&(_, &d)| d == division).map(|(&t, _)| t).collect();
        clubs.sort_by(|a, b| ranking.quality[b].total_cmp(&ranking.quality[a]).then(a.cmp(b)));
        Some((division.0, clubs.iter().position(|&t| t == team)? + 1, clubs.len()))
    }

    /// Every club's board now, in table order.
    pub fn board(&self) -> Result<Vec<BoardView>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        Ok(self.boards_at(state, self.now))
    }

    pub(crate) fn boards_at(&self, state: &MatchdayState, at: SimInstant) -> Vec<BoardView> {
        let history = self.history();
        let mut managers = self.managers.as_deref().cloned().unwrap_or_default();
        let boards = self.replay_boards(state, at, &history, &mut managers, self.board_rule().is_some());
        let mut views: Vec<BoardView> = boards
            .into_iter()
            .map(|club| {
                let now = club.weeks.last().copied();
                let survive: f64 = club.weeks.iter().map(|week| 1.0 - week.sack).product();
                let name = state.clubs.get(&club.team).map(|c| (c.name.clone(), c.code.clone()));
                let (name, code) = name.unwrap_or_default();
                // The manager in charge now, and his league games in charge by now.
                let since = club.changes.iter().rev().find(|change| change.appointed <= at).map(|change| change.appointed);
                let caretaker_until = club.changes.last().map(|change| change.appointed).filter(|&appointed| appointed > at);
                let games = if caretaker_until.is_some() {
                    0
                } else {
                    managers.games.iter()
                        .filter(|((_, team), game)| {
                            *team == club.team && game.kickoff < at && since.is_none_or(|since| game.kickoff >= since)
                        })
                        .count() as u32
                };
                let played = club.season.fixtures.iter().filter_map(|fixture| fixture.game).filter(|game| game.kickoff < at);
                BoardView {
                    team: club.team,
                    name,
                    code,
                    owner: club.owner,
                    rank: club.rank,
                    target: club.target,
                    target_points: club.target_points,
                    points: played.map(|game| game.points as i32).sum(),
                    projected: board::projection(&club.season.fixtures, at),
                    position: 0,
                    confidence: club.tenure.confidence,
                    band: Band::of(club.tenure.confidence),
                    results: now.map_or(0.0, |week| week.results),
                    objective: now.map_or(0.0, |week| week.objective),
                    sack: now.map_or(0.0, |week| week.sack),
                    weeks: club.weeks,
                    sacked_by_now: 1.0 - survive,
                    hire: club.changes.iter().filter(|change| change.appointed <= at).count() as Hire,
                    games,
                    caretaker_until,
                    changes: club.changes,
                }
            })
            .collect();
        // Table order: points, then the club's goal difference and goals from the table.
        let editions = editions(&self.calendar);
        // Division by division, each in its table's order.
        let order: BTreeMap<TeamId, ((u8, u8), usize, i32)> = editions.last()
            .map(|edition| {
                let divisions = divisions_of(edition);
                let tiers: BTreeSet<(u8, u8)> = divisions.values().copied().collect();
                tiers.into_iter()
                    .filter_map(|tier| Some((tier, self.season_table(edition, tier, at).ok()?)))
                    .flat_map(|(tier, table)| {
                        table.into_iter().enumerate().map(move |(index, row)| (row.team, (tier, index, row.adjustment)))
                    })
                    .collect()
            })
            .unwrap_or_default();
        views.sort_by_key(|view| (order.get(&view.team).copied().unwrap_or(((u8::MAX, 0), 0, 0)), view.team));
        // A club in no division this season (the English world's pool) has no board season.
        if !order.is_empty() {
            views.retain(|view| order.contains_key(&view.team));
        }
        for (index, view) in views.iter_mut().enumerate() {
            let (_, place, adjustment) = order.get(&view.team).copied().unwrap_or(((0, 0), index, 0));
            view.position = place + 1;
            view.points += adjustment;
            view.projected += f64::from(adjustment);
        }
        views
    }

    /// Every club's board replayed to `at`, season by season, from the newest finished
    /// season's boards already replayed. With `sackings`, an AI club's owner rolls at each
    /// review with a sacking chance (the managed club's manager is never sacked yet).
    fn replay_boards(
        &self,
        state: &MatchdayState,
        at: SimInstant,
        history: &History,
        managers: &mut Managers,
        sackings: bool,
    ) -> Vec<ClubBoard> {
        let editions = editions(&self.calendar);
        let teams: Vec<TeamId> = state.clubs.keys().copied().collect();
        // Board model 3 judges the manager's club too.
        let everyone = self.board_model() >= 3;
        let end_of = |edition: &[ScheduledEvent]| edition.last().map_or(at, |event| event.at);
        // Resume from the newest season finished by `at` that has been replayed.
        let resume = (0..editions.len()).rev().find(|&k| {
            let end = end_of(editions[k]);
            end <= at && managers.closed.contains_key(&(end, sackings))
        });
        let mut clubs: BTreeMap<TeamId, ClubBoard> = match resume {
            Some(k) => managers.closed[&(end_of(editions[k]), sackings)]
                .iter()
                .map(|club| (club.team, club.clone()))
                .collect(),
            None => teams.iter().map(|&team| (team, ClubBoard {
                team, owner: self.owner(team), rank: 0, target: 0, target_points: 0.0,
                season: Season { fixtures: Vec::new(), mondays: Vec::new() },
                weeks: Vec::new(),
                // Board model 3: the manager arrives with the career, at his club's first
                // match after the pack's opening results.
                tenure: match self.first_match() {
                    Some(at) if everyone && team == state.managed => Tenure::appointed(at),
                    _ => Tenure::first(),
                },
                changes: Vec::new(),
            })).collect(),
        };
        let first = resume.map_or(0, |k| k + 1);
        let squads = Squads::new(state);
        // Judging a match asks who was fit for it: run the players' tracks side by side
        // first, to the last match still to be judged.
        let unjudged = editions[first..].iter()
            .flat_map(|edition| edition.iter())
            .filter(|event| kickoff(event.at) < at && self.results.contains_key(&event.id))
            .filter(|event| match event.kind {
                EventKind::Fixture(f) => crate::league::cup_stage(event.id).is_none()
                    && [f.home, f.away].iter().any(|&team| !managers.games.contains_key(&(event.id, team))),
                _ => false,
            })
            .map(|event| kickoff(event.at))
            .max();
        if let Some(last) = unjudged {
            let people: Vec<PersonId> = state.players.keys().copied().collect();
            history.prepare(&people, last, &self.rng);
        }
        for edition in &editions[first..] {
            // The season's first review: a week before its first league match.
            let Some(opener) = edition.iter().find(|event| matches!(event.kind, EventKind::Fixture(_))) else {
                continue;
            };
            let start = board_monday(SimInstant::from_seconds(kickoff(opener.at).seconds() - 7 * 86_400));
            // A season is ranked on the estimates at its first review, and kept only once
            // the career has reached it: before then development may still move them.
            let ranking = match managers.editions.get(&start) {
                Some(ranking) => ranking.clone(),
                None => {
                    let levels: BTreeMap<PersonId, f64> = state.players.values()
                        .map(|player| (player.id, level(self.estimate_at(player, start))))
                        .collect();
                    let quality = teams.iter()
                        .map(|&team| (team, usual_side(&squads, &levels, team, start, |player| level(player.estimate), |_| false)))
                        .collect();
                    let ranking = Edition { levels, quality };
                    if start <= at {
                        managers.editions.insert(start, ranking.clone());
                    }
                    ranking
                }
            };
            // Each club is ranked within its own division this season (a single league is
            // one division); a club with no league fixtures has no board season.
            let divisions = divisions_of(edition);
            let mut ranked: BTreeMap<(u8, u8), Vec<TeamId>> = BTreeMap::new();
            for &team in &teams {
                if let Some(&tier) = divisions.get(&team) {
                    ranked.entry(tier).or_default().push(team);
                }
            }
            for division in ranked.values_mut() {
                division.sort_by(|a, b| ranking.quality[b].total_cmp(&ranking.quality[a]).then(a.cmp(b)));
            }
            for &team in &teams {
                let season = self.board_season(&squads, team, edition, start, &ranking, history, managers, at);
                let Some(season) = season else { continue };
                let club = clubs.get_mut(&team).expect("listed above");
                let division = &ranked[&divisions[&team]];
                let n = division.len();
                let rank = division.iter().position(|&t| t == team).unwrap_or(0) + 1;
                club.owner = self.owner_at(team, start);
                let target = board::target_position(rank, club.owner, n);
                let games = season.fixtures.len();
                let target_points = board::season_target(board::expected(&season.fixtures), rank, target, n, games);
                let judged = sackings && (everyone || team != state.managed);
                let mut sacked: Vec<Change> = Vec::new();
                let (base, mut since) = (club.changes.len(), club.changes.last().map(|change| change.appointed));
                let weeks = board::reviews(
                    |monday| self.owner_at(team, monday), target_points, &mut club.tenure, &season.fixtures, &season.mondays,
                    |monday, chance, manager| {
                        if !judged {
                            return None;
                        }
                        let event = monday.seconds() as u64;
                        let roll = self.rng.stream(SUB_BOARD, team.0, event, SACK_ROLL).unit(0);
                        if roll >= chance {
                            return None;
                        }
                        let (low, high) = CARETAKER_DAYS;
                        let spell = self.rng.stream(MGR_MARKET, team.0, event, CARETAKER_SPELL).unit(0);
                        let days = (low + (spell * (high - low + 1) as f64).floor() as i64).min(high);
                        let appointed = SimInstant::from_seconds(monday.seconds() + days * 86_400);
                        sacked.push(Change {
                            sacked: monday,
                            since,
                            games: manager.games,
                            confidence: manager.confidence,
                            appointed,
                            hire: (base + sacked.len() + 1) as Hire,
                        });
                        since = Some(appointed);
                        Some(appointed)
                    },
                );
                club.changes.extend(sacked);
                club.rank = rank;
                club.target = target;
                club.target_points = target_points;
                club.season = season;
                club.weeks = weeks;
                club.owner = self.owner_at(team, at.min(end_of(edition)));
            }
            let end = end_of(edition);
            if end <= at {
                managers.closed.entry((end, sackings)).or_insert_with(|| clubs.values().cloned().collect());
            }
        }
        clubs.into_values().collect()
    }

    /// `team`'s league season in `edition` up to `at`, or `None` if it has no fixtures.
    #[allow(clippy::too_many_arguments)]
    fn board_season(
        &self,
        squads: &Squads,
        team: TeamId,
        edition: &[ScheduledEvent],
        start: SimInstant,
        ranking: &Edition,
        history: &History,
        managers: &mut Managers,
        at: SimInstant,
    ) -> Option<Season> {
        let fixtures: Vec<_> = edition
            .iter()
            .filter_map(|event| match event.kind {
                // The board judges the league (and its playoffs), not the FA Cup.
                EventKind::Fixture(fixture)
                    if (fixture.home == team || fixture.away == team)
                        && crate::league::cup_stage(event.id).is_none() =>
                {
                    Some((event, fixture))
                }
                _ => None,
            })
            .collect();
        fixtures.first()?;
        // A season published but not begun has no reviews yet, and is still the one shown.
        let end = edition.last().map_or(at, |event| event.at).min(at);
        let mut mondays = Vec::new();
        let mut monday = start;
        while monday <= end {
            mondays.push(monday);
            monday = SimInstant::from_seconds(monday.seconds() + 7 * 86_400);
        }
        let state = squads.state;
        let quality = &ranking.quality;
        let mut planned = Vec::with_capacity(fixtures.len());
        for (event, fixture) in fixtures {
            let home = fixture.home == team;
            let opponent = if home { fixture.away } else { fixture.home };
            let full = crate::morale::expected_points(quality[&team], quality[&opponent], home);
            let at_kickoff = kickoff(event.at);
            // Results include the pack's historical opening results, which carry no shots:
            // their chances count as the result.
            let game = match self.results.get(&event.id).filter(|_| at_kickoff < at) {
                None => None,
                Some(_) if managers.games.contains_key(&(event.id, team)) => {
                    Some(managers.games[&(event.id, team)])
                }
                Some(result) => {
                    let score = result.score;
                    let (scored, conceded) = if home { (score.home, score.away) } else { (score.away, score.home) };
                    let points = f64::from(crate::standings::points(scored, conceded));
                    let xpoints = state.played.get(&event.id)
                        .map_or(points, |played| xpoints(played, team, opponent));
                    let ours = self.available(squads, (&ranking.levels, start), history, team, at_kickoff);
                    let theirs = self.available(squads, (&ranking.levels, start), history, opponent, at_kickoff);
                    let available = crate::morale::expected_points(ours, theirs, home);
                    let game = Game { kickoff: at_kickoff, points, xpoints, full, available };
                    managers.games.insert((event.id, team), game);
                    Some(game)
                }
            };
            planned.push(Fixture { kickoff: at_kickoff, full, game });
        }
        Some(Season { fixtures: planned, mondays })
    }

    /// The table of one division's group in `edition` (the season the board shows, the
    /// newest published one) up to `at`, over the clubs in its fixtures.
    fn season_table(
        &self,
        edition: &[ScheduledEvent],
        section: (u8, u8),
        at: SimInstant,
    ) -> Result<Vec<crate::Standing>, WorldError> {
        let fixtures = edition.iter().filter_map(|event| match event.kind {
            EventKind::Fixture(f) if crate::league::section_of(event.id) == Some(section) => Some((event, f)),
            _ => None,
        });
        let entrants: BTreeSet<TeamId> = fixtures.clone().flat_map(|(_, f)| [f.home, f.away]).collect();
        let games = fixtures.filter_map(|(event, fixture)| {
            let result = self.results.get(&event.id).filter(|_| kickoff(event.at) < at)?;
            Some((fixture, result.score))
        }).collect();
        self.settle_table(entrants, games, super::season_of(self.season_end) - 1, at)
    }

    /// The side `team` had available at a kick-off (spec 07 §5.24 `E_avail`): its usual
    /// side without the players injured or suspended then. Selection is the manager's
    /// choice, so rotation is not forgiven as absences are.
    fn available(
        &self,
        squads: &Squads,
        (levels, ranked): (&BTreeMap<PersonId, f64>, SimInstant),
        history: &History,
        team: TeamId,
        at: SimInstant,
    ) -> f64 {
        let suspended = history.suspended(team, at);
        // A man who joined since counts as he was when he came, which is what the ranking
        // has for him if a career is loaded now: his estimate today is not.
        let joiner = |player: &Player| level(self.estimate_at(player, ranked));
        usual_side(squads, levels, team, at, joiner, |player| {
            suspended.contains_key(&player.id) || history.injury(player.id, at, &self.rng).is_some()
        })
    }
}

/// The calendar's editions, each closed by its season end.
fn editions(calendar: &[ScheduledEvent]) -> Vec<&[ScheduledEvent]> {
    let mut editions = Vec::new();
    let mut first = 0;
    for (index, event) in calendar.iter().enumerate() {
        if event.kind == EventKind::SeasonEnd {
            editions.push(&calendar[first..=index]);
            first = index + 1;
        }
    }
    editions
}

/// Each club's division and group in `edition`, from its league fixtures.
fn divisions_of(edition: &[ScheduledEvent]) -> BTreeMap<TeamId, (u8, u8)> {
    edition.iter()
        .filter_map(|event| match event.kind {
            EventKind::Fixture(f) => Some((f, crate::league::section_of(event.id)?)),
            _ => None,
        })
        .flat_map(|(f, tier)| [(f.home, tier), (f.away, tier)])
        .collect()
}

/// The board's weekly review at or after `t`: Monday 06:00 UTC (spec 07 §6.1).
pub(super) fn board_monday(t: SimInstant) -> SimInstant {
    // Simulation time counts from 2000-01-01, a Saturday.
    let offset = 6 * 3_600;
    let days = (t.seconds() - offset).div_euclid(86_400);
    let monday = days - (days + 5).rem_euclid(7);
    let next = if monday * 86_400 + offset < t.seconds() { monday + 7 } else { monday };
    SimInstant::from_seconds(next * 86_400 + offset)
}

/// A staff estimate on the board's scale (standardised as the morale model's expected
/// points read it).
fn level(estimate: u8) -> f64 {
    (f64::from(estimate) - 10.5) / 3.0
}

/// Each club's squad at any moment (`MatchdayState::team_at`), indexed once: the board
/// asks twice a match, and walking every player's moves each time grows with the career.
struct Squads<'a> {
    state: &'a MatchdayState,
    /// Everyone who has ever been at each club.
    ever: BTreeMap<TeamId, Vec<&'a Player>>,
    /// Each moved player's club before each move, in time order.
    moves: BTreeMap<PersonId, Vec<(SimInstant, TeamId)>>,
}

impl<'a> Squads<'a> {
    fn new(state: &'a MatchdayState) -> Self {
        let mut moves: BTreeMap<PersonId, Vec<(SimInstant, TeamId)>> = BTreeMap::new();
        for change in &state.moves {
            moves.entry(change.person).or_default().push((change.at, change.from));
        }
        let mut ever: BTreeMap<TeamId, Vec<&Player>> = BTreeMap::new();
        for player in state.players.values() {
            let mut clubs = vec![player.team];
            clubs.extend(moves.get(&player.id).into_iter().flatten().map(|&(_, from)| from));
            clubs.sort_unstable();
            clubs.dedup();
            for club in clubs {
                ever.entry(club).or_default().push(player);
            }
        }
        Self { state, ever, moves }
    }

    fn at(&self, team: TeamId, at: SimInstant) -> impl Iterator<Item = &'a Player> + '_ {
        self.ever.get(&team).into_iter().flatten().copied().filter(move |player| {
            if player.joined.is_some_and(|joined| joined.at > at) {
                return team == TeamId::NONE;
            }
            let then = self.moves.get(&player.id).and_then(|moves| {
                moves.get(moves.partition_point(|&(when, _)| when <= at))
            });
            then.map_or(player.team, |&(_, from)| from) == team
        })
    }
}

/// The side the board expects the club to field: its best keeper and, for the ten
/// outfield places, the mean of its `DEPTH` best outfielders by estimate (`levels`).
/// Rotation, slot fit and absences mean the ten best rarely play together: the best-ten
/// XI expected 0.09 points a match more than clubs took, and set every target 3 points
/// too high. `joiner` is the level of a man who came since the season was ranked.
fn usual_side(
    squads: &Squads,
    levels: &BTreeMap<PersonId, f64>,
    team: TeamId,
    at: SimInstant,
    joiner: impl Fn(&Player) -> f64,
    out: impl Fn(&Player) -> bool,
) -> f64 {
    let squad: Vec<&Player> = squads.at(team, at).filter(|player| !out(player)).collect();
    let best = |keeper: bool, n: usize| {
        let mut levels: Vec<f64> = squad.iter()
            .filter(|player| (player.position == Position::Goalkeeper) == keeper)
            .map(|player| levels.get(&player.id).copied().unwrap_or_else(|| joiner(player)))
            .collect();
        levels.sort_by(|a, b| b.total_cmp(a));
        levels.into_iter().take(n).collect::<Vec<_>>()
    };
    let keeper = best(true, 1).first().copied().unwrap_or(0.0);
    let outfield = best(false, DEPTH);
    let outfield = outfield.iter().sum::<f64>() / outfield.len().max(1) as f64;
    (keeper + 10.0 * outfield) / 11.0
}

/// Outfielders in the board's view of the usual side.
const DEPTH: usize = 13;

/// Expected points from the chances: each side's goals Poisson on its xG.
fn xpoints(played: &PlayedFixture, team: TeamId, opponent: TeamId) -> f64 {
    let xg = |side: TeamId| -> f64 {
        played.shots.iter()
            .filter(|shot| shot.team == side)
            .map(|shot| shot.xg_milli.map_or(0.1, |milli| f64::from(milli) / 1000.0))
            .sum()
    };
    let poisson = |mean: f64| -> Vec<f64> {
        let mut p = vec![libm::exp(-mean)];
        for k in 1..=30 {
            let next = p[k - 1] * mean / k as f64;
            p.push(next);
        }
        p
    };
    let (ours, theirs) = (poisson(xg(team)), poisson(xg(opponent)));
    let (mut win, mut draw) = (0.0, 0.0);
    for (i, a) in ours.iter().enumerate() {
        for (j, b) in theirs.iter().enumerate() {
            match i.cmp(&j) {
                std::cmp::Ordering::Greater => win += a * b,
                std::cmp::Ordering::Equal => draw += a * b,
                std::cmp::Ordering::Less => {}
            }
        }
    }
    3.0 * win + draw
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn board_reviews_are_on_monday_mornings() {
        // 2026-08-17 is a Monday: 9,725 days after 2000-01-01.
        let monday = SimInstant::from_seconds(9_725 * 86_400 + 6 * 3_600);
        assert_eq!(board_monday(monday), monday);
        assert_eq!(board_monday(SimInstant::from_seconds(monday.seconds() - 3_600)), monday);
        let after = SimInstant::from_seconds(monday.seconds() + 1);
        assert_eq!(board_monday(after).seconds(), monday.seconds() + 7 * 86_400);
    }

    /// Every club has a board, in table order, counting the pack's historical opening
    /// results; its targets are distinct rankings and its replay is a pure function.
    #[test]
    fn every_club_has_a_board_in_table_order() {
        use crate::{Systems, Until, WorkerCount, v2::career::MatchEngine};
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 2, managed, MatchEngine::V2).unwrap();
        Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
        for _ in 0..4 {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
        }
        let views = world.board().unwrap();
        assert_eq!(views.len(), 20);
        let table = world.matchday_view().unwrap().unwrap().standings;
        for (view, row) in views.iter().zip(&table) {
            assert_eq!(view.points, row.points, "{} against the table", view.code);
        }
        let mut ranks: Vec<usize> = views.iter().map(|view| view.rank).collect();
        ranks.sort_unstable();
        assert_eq!(ranks, (1..=20).collect::<Vec<_>>());
        assert!(views.iter().all(|view| (0.0..=100.0).contains(&view.confidence) && !view.weeks.is_empty()));
        let again = world.board().unwrap();
        assert_eq!(serde_json::to_string(&views).unwrap(), serde_json::to_string(&again).unwrap());
    }

    /// Under the sackings rule AI clubs change managers during a season, the managers
    /// replayed from the saved results match those the career played with, and every
    /// match a new manager's side played still replays to its saved shots.
    #[test]
    fn sackings_replay_from_the_results_and_keep_matches_watchable() {
        use crate::{Systems, WorkerCount, v2::career::MatchEngine};
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 1, managed, MatchEngine::V2).unwrap();
        let systems = Systems::new_career(MatchEngine::V2);
        assert!(systems.sackings);
        systems.enable(&mut world).unwrap();
        crate::calibration::play_out(&mut world, WorkerCount::ONE).unwrap();
        let played = world.managers.as_ref().unwrap().changes.clone();
        let total: usize = played.values().map(Vec::len).sum();
        assert!(total >= 3, "{total} changes");
        assert!(!played.contains_key(&managed) || played[&managed].is_empty());
        // Replayed from scratch, as on load.
        world.managers = None;
        let history = world.history();
        world.review_boards_until(world.now(), &history).unwrap();
        assert_eq!(world.managers.as_ref().unwrap().changes, played);
        // Each change happened inside a season, after the honeymoon, and the successor
        // arrived two to five weeks later.
        for change in played.values().flatten() {
            assert!(change.games > board::HONEYMOON, "{change:?}");
            let days = (change.appointed.seconds() - change.sacked.seconds()) / 86_400;
            assert!((14..=35).contains(&days), "{change:?}");
        }
        // Matches played under a new manager replay to their saved shots.
        let fixtures: Vec<_> = world.calendar.iter()
            .filter_map(|event| match event.kind {
                EventKind::Fixture(fixture) => Some((event.id, kickoff(event.at), fixture)),
                _ => None,
            })
            .filter(|(_, at, fixture)| world.hire_at(fixture.home, *at) + world.hire_at(fixture.away, *at) > 0)
            .collect();
        assert!(!fixtures.is_empty());
        for (id, _, _) in fixtures.iter().step_by(7) {
            assert!(world.match_feed(*id).unwrap().is_some(), "{id:?}");
        }
        // The brief on a club warns when its last twelve matches span a new appointment.
        let event = world.calendar.iter().rev()
            .find(|event| matches!(event.kind, EventKind::Fixture(_)))
            .unwrap()
            .clone();
        let mut warned = 0;
        for (&team, changes) in &played {
            let brief = world.brief_on(&event, team, team).unwrap();
            warned += usize::from(brief.new_manager.is_some());
            let appointed = changes.last().map(|change| change.appointed);
            let spans = appointed.is_some_and(|at| {
                brief.seen.iter().any(|id| {
                    world.calendar.iter().any(|e| e.id == *id && kickoff(e.at) < at)
                })
            });
            assert_eq!(brief.new_manager, appointed.filter(|_| spans), "{team:?}");
        }
        assert!(warned > 0);
        // A new manager brings his own philosophy.
        let (team, changes) = played.iter().find(|(_, changes)| !changes.is_empty()).unwrap();
        let rng = world.rng();
        assert_ne!(
            crate::v2::career::philosophy_of(rng, *team, 0),
            crate::v2::career::philosophy_of(rng, *team, changes[0].hire)
        );
    }

    /// With development moving the estimates, the managers replayed from scratch after a
    /// rollover equal those the career played with: each season is ranked on the
    /// estimates at its first review, never on a preview taken before it.
    #[test]
    fn sackings_replay_across_a_rollover_with_development() {
        use crate::{Systems, Until, WorkerCount, v2::career::MatchEngine};
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 5, managed, MatchEngine::V2).unwrap();
        Systems { development: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        crate::calibration::play_out(&mut world, WorkerCount::ONE).unwrap();
        // Into the next season: its preview is replayed before its first review.
        world.advance(Until::NextStop, WorkerCount::ONE).unwrap();
        for _ in 0..14 {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
        }
        let played = world.managers.as_ref().unwrap().changes.clone();
        let rankings: Vec<(SimInstant, Vec<u64>)> = world.managers.as_ref().unwrap().editions.iter()
            .map(|(&start, edition)| (start, edition.quality.values().map(|q| q.to_bits()).collect()))
            .collect();
        assert_eq!(rankings.len(), 2);
        world.managers = None;
        let history = world.history();
        world.review_boards_until(world.now(), &history).unwrap();
        let rebuilt = world.managers.as_ref().unwrap();
        assert_eq!(rebuilt.changes, played);
        let again: Vec<(SimInstant, Vec<u64>)> = rebuilt.editions.iter()
            .map(|(&start, edition)| (start, edition.quality.values().map(|q| q.to_bits()).collect()))
            .collect();
        assert_eq!(again, rankings);
        // The second season's ranking differs from the first: development moved it.
        assert_ne!(rankings[0].1, rankings[1].1);
    }

    /// Plays `N` careers (default 4) for `SEASONS` seasons (default 5) under the
    /// sackings rule and prints the turnover: sackings a season, and the years in charge
    /// of the managers sacked who were appointed during the career (ignored diagnostic).
    #[test]
    #[ignore]
    fn diag_sackings_career() {
        use rayon::prelude::*;
        use crate::{Systems, Until, WorkerCount, v2::career::MatchEngine};
        let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let (worlds, seasons) = (env("N", 4), env("SEASONS", 5) as usize);
        let rows: Vec<(Vec<usize>, Vec<f64>, Vec<f64>)> = (1..=worlds).into_par_iter().map(|seed| {
            let managed = crate::premier_league_clubs().unwrap()[0].id;
            let mut world = World::new_league(crate::PREMIER_LEAGUE, seed, managed, MatchEngine::V2).unwrap();
            Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
            let start = world.now();
            for season in 0..seasons {
                crate::calibration::play_out(&mut world, WorkerCount::ONE).unwrap();
                if season + 1 < seasons {
                    world.advance(Until::NextStop, WorkerCount::ONE).unwrap();
                }
            }
            let year = 365.25 * 86_400.0;
            let changes: Vec<Change> = world.managers.as_ref().unwrap().changes.values().flatten().copied().collect();
            let mut by_season = vec![0; seasons];
            for change in &changes {
                let k = ((change.sacked.seconds() - start.seconds()) as f64 / year) as usize;
                by_season[k.min(seasons - 1)] += 1;
            }
            let appointed: Vec<f64> = changes.iter()
                .filter_map(|change| change.since.map(|since| (change.sacked.seconds() - since.seconds()) as f64 / year))
                .collect();
            // Every manager in post at the end who was appointed during the career.
            let now = world.now();
            let in_post: Vec<f64> = world.managers.as_ref().unwrap().changes.values()
                .filter_map(|changes| changes.last())
                .map(|change| (now.seconds() - change.appointed.seconds()) as f64 / year)
                .collect();
            (by_season, appointed, in_post)
        }).collect();
        for season in 0..seasons {
            let mean = rows.iter().map(|r| r.0[season] as f64).sum::<f64>() / rows.len() as f64;
            eprintln!("season {}: {mean:.2} sackings", season + 1);
        }
        let tenures: Vec<f64> = rows.iter().flat_map(|r| r.1.iter().copied()).collect();
        let mut sorted = tenures.clone();
        sorted.sort_by(f64::total_cmp);
        eprintln!(
            "sacked managers appointed in the career: {}, mean {:.2} years in charge, median {:.2}",
            tenures.len(),
            tenures.iter().sum::<f64>() / tenures.len().max(1) as f64,
            sorted.get(sorted.len() / 2).copied().unwrap_or(0.0)
        );
        let in_post: Vec<f64> = rows.iter().flat_map(|r| r.2.iter().copied()).collect();
        eprintln!(
            "appointed managers still in post at the end: {}, mean {:.2} years so far",
            in_post.len(),
            in_post.iter().sum::<f64>() / in_post.len().max(1) as f64
        );
    }

    /// Prints each club's season against the board's view (ignored diagnostic).
    #[test]
    #[ignore]
    fn diag_board_season() {
        use crate::{Systems, WorkerCount, v2::career::MatchEngine};
        let managed = crate::premier_league_clubs().unwrap()[0].id;
        let mut world = World::new_league(crate::PREMIER_LEAGUE, 3, managed, MatchEngine::V2).unwrap();
        Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
        crate::calibration::play_out(&mut world, WorkerCount::ONE).unwrap();
        let state = world.matchday().unwrap();
        let views = world.boards_at(state, world.now());
        for pair in views.windows(2) {
            assert!(pair[0].points >= pair[1].points, "table order");
        }
        for view in views {
            let full: f64 = view.weeks.first().map_or(0.0, |week| week.projected);
            println!(
                "{:>2} {:<4} rank {:>2} target {:>2} expected {:>5.1} target pts {:>5.1} points {:>3} c {:>5.1}",
                view.position, view.code, view.rank, view.target, full, view.target_points, view.points,
                view.confidence
            );
        }
    }
}
