//! Board model 4 in a career: the managers' market (`crate::managers`) and every club's
//! board replayed together, in date order. A sacking at one club can take the manager of
//! another, so the clubs can't be replayed one by one as models 2 and 3 are.
//!
//! What happens at a moment depends only on the results before it and on the acts of yours
//! made by then. So the replay runs on from where it stopped, and one run from the start,
//! as on load, gives the same people. At one instant new managers start first, then a
//! season's ranking, the reviews, the shortlists and a season's end.

use std::borrow::Cow;
use std::collections::BTreeMap;

use serde::Serialize;

use super::board::{self, Change, ClubBoard, Managers, SACK_ROLL, SUB_BOARD, Season, Squads};
use super::{EventId, EventKind, ScheduledEvent, World, WorldError, kickoff};
use crate::board::{Tenure, Week};
use crate::condition::History;
use crate::managers::{Answer, Cause, Id, Market, Person, Rung, Work, YOU, You};
use crate::matchday::MatchdayState;
use crate::names::NameGenerator;
use crate::packages::PackageView;
use crate::v2::career::Hire;
use crate::{SimInstant, TeamId, jobs};

/// Managers' names come from their own corner of the name space.
const NAMES: u64 = 0x4D47 << 48;

const EVER: SimInstant = SimInstant::from_seconds(i64::MAX);

/// The managers and boards as far as they have run.
#[derive(Clone, Debug)]
pub(super) struct Live {
    pub market: Market,
    tenures: BTreeMap<TeamId, Tenure>,
    /// The season running, or the last one.
    round: Round,
    /// The end of the last season finished.
    closed: Option<SimInstant>,
}

/// A season of reviews.
#[derive(Clone, Debug)]
struct Round {
    end: SimInstant,
    /// The next review.
    monday: SimInstant,
    /// Each club's place in the ranking, its target and the points that takes.
    targets: BTreeMap<TeamId, (usize, u8, f64)>,
    /// How many of each club's matches the reviews have seen, and of all matches how many
    /// have been put down to somebody.
    reviewed: BTreeMap<TeamId, usize>,
    counted: usize,
    /// And how many of its trophies.
    given: usize,
    weeks: BTreeMap<TeamId, Vec<Week>>,
}

/// The running season's matches as the boards judge them.
struct Judged {
    seasons: BTreeMap<TeamId, Season>,
    /// Every played match once for each club, in the order they were played.
    games: Vec<(SimInstant, EventId, TeamId, crate::board::Game)>,
    /// The finals won, in the order they were played (board model 5).
    trophies: Vec<(SimInstant, EventId, TeamId)>,
    /// The first and last kick-off of the season.
    span: (SimInstant, SimInstant),
    /// Each club's place in the boards' ranking of its division, and the division's size.
    places: BTreeMap<TeamId, (usize, usize)>,
}

/// What is due next, in the order things happen at one instant.
#[derive(Clone, Copy, Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Due {
    Start(TeamId),
    /// You leave the club for the job you have agreed to take.
    Walk(TeamId),
    Season,
    Review,
    List(TeamId),
    End,
}

/// A manager and what is known of him.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerRow {
    pub person: Id,
    pub name: String,
    pub nation: &'static str,
    pub age: u8,
    pub reputation: f64,
    pub work: Work,
    /// The club he manages or coaches.
    pub club: Option<String>,
    /// Since when he has had his job or been out of work; `None` for a job he had before
    /// the career began.
    pub since: Option<SimInstant>,
    /// League matches he managed before the career.
    pub before: u32,
    pub career: Vec<ManagerSpell>,
}

/// One club he has had, with his league record there.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagerSpell {
    pub club: TeamId,
    pub code: String,
    /// `None` if he was there before the career began.
    pub from: Option<SimInstant>,
    pub to: Option<SimInstant>,
    pub caretaker: bool,
    pub ended: Option<Cause>,
    pub games: u32,
    pub points_per_game: f64,
    pub expected_per_game: f64,
    /// What his club paid him to go, or was paid by the one that took him, in £, where
    /// managers have contracts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub parting: Option<i64>,
}

/// A club's dugout.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DugoutRow {
    pub team: TeamId,
    pub code: String,
    pub name: String,
    /// `None` for a club in no division here.
    pub division: Option<u8>,
    /// Whether you have it.
    pub yours: bool,
    /// The manager, or the caretaker.
    pub manager: Option<ManagerRow>,
    /// While a caretaker has the side: when the next manager starts.
    pub caretaker_until: Option<SimInstant>,
    /// The manager's contract, where they have them.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<PackageView>,
}

/// Who manages whom, and who is looking (`sim-cli managers`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ManagersView {
    pub clubs: Vec<DugoutRow>,
    pub free: Vec<ManagerRow>,
}

/// A name on a settled shortlist.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RivalView {
    pub person: Id,
    pub name: String,
    /// The club he manages or coaches; `None` out of work.
    pub club: Option<String>,
    pub manages: bool,
    pub answer: Answer,
}

fn edition_end(edition: &[ScheduledEvent]) -> SimInstant {
    edition.last().expect("an edition ends").at
}

/// Each club's place in its division and the division's size, from the order they rank in.
fn places(order: &BTreeMap<(u8, u8), Vec<TeamId>>) -> BTreeMap<TeamId, (usize, usize)> {
    order.values().flat_map(|clubs| clubs.iter().enumerate().map(|(k, &team)| (team, (k + 1, clubs.len())))).collect()
}

fn earliest(a: &mut Option<(SimInstant, Due)>, b: (SimInstant, Due)) {
    if a.is_none_or(|a| b < a) {
        *a = Some(b);
    }
}

impl World {
    /// Run the managers and boards on to `at`.
    pub(super) fn run_managers(&self, state: &MatchdayState, at: SimInstant, history: &History, managers: &mut Managers) {
        let editions = board::editions(&self.calendar);
        let mut live = managers.live.take();
        let mut judged: Option<(SimInstant, Judged)> = None;
        loop {
            // The season running, or the next one published.
            let closed = live.as_ref().and_then(|live| live.closed);
            let edition = editions.iter().copied()
                .find(|edition| closed.is_none_or(|closed| edition_end(edition) > closed))
                .and_then(|edition| Some((edition, board::first_review(edition)?)));
            let mut due = None;
            let running = live.as_ref().is_some_and(|live| Some(live.round.end) != live.closed);
            if let Some((_, start)) = edition.filter(|_| !running) {
                earliest(&mut due, (start, Due::Season));
            }
            if let Some(live) = &mut live {
                if let Some((edition, _)) = edition.filter(|_| !running) {
                    self.drop_you(live, edition, managers);
                }
                if running {
                    earliest(&mut due, (live.round.end, Due::End));
                    if live.round.monday <= live.round.end {
                        earliest(&mut due, (live.round.monday, Due::Review));
                    }
                }
                if let Some((when, team)) = live.market.next_start() {
                    earliest(&mut due, (when, Due::Start(team)));
                }
                if let Some((when, team)) = self.you_walk(live) {
                    earliest(&mut due, (when, Due::Walk(team)));
                }
                if let Some((when, team)) = live.market.next_list() {
                    earliest(&mut due, (when, Due::List(team)));
                }
            }
            let Some((when, what)) = due.filter(|&(when, _)| when <= at) else { break };
            if what == Due::Season {
                let (edition, start) = edition.expect("a season to start");
                live = Some(self.start_season(state, live, edition, start, at, managers));
                continue;
            }
            let live = live.as_deref_mut().expect("nothing else is due before the first season");
            if running {
                let (edition, start) = edition.expect("the season running");
                if judged.as_ref().is_none_or(|(end, _)| *end != live.round.end) {
                    judged = Some((live.round.end, self.judge(state, edition, start, at, history, managers)));
                }
            }
            let season = judged.as_ref().map(|(_, judged)| judged).filter(|_| running);
            // The matches before this moment are put down to whoever had each side.
            let played = live.round.counted;
            for (kickoff, _, team, game) in season.iter().flat_map(|s| &s.games[played..]).take_while(|g| g.0 < when) {
                live.market.play(*team, *kickoff, game.points, game.full);
                live.round.counted += 1;
            }
            let given = live.round.given;
            for (kickoff, _, team) in season.iter().flat_map(|s| &s.trophies[given..]).take_while(|t| t.0 < when) {
                live.market.trophy(*team, *kickoff);
                live.round.given += 1;
            }
            match what {
                Due::Start(team) => self.start_manager(live, team, when, managers),
                Due::Walk(team) => self.lose_manager(live, team, when, Cause::Poached, managers),
                Due::Review => self.review_clubs(live, season.expect("a season runs"), when, managers),
                Due::List(team) => {
                    let you = self.you_at(live, team, when);
                    let playing = season.is_some_and(|s| s.span.0 <= when && when < s.span.1);
                    live.market.settle(&self.rng, team, when, you, playing);
                    let settled = live.market.clubs[&team].opening.as_ref().and_then(|o| o.settled.as_ref());
                    let next = settled.map(|settled| settled.next);
                    managers.changes.get_mut(&team).and_then(|c| c.last_mut()).expect("his going").next = next;
                }
                Due::End => {
                    let season = season.expect("a season runs");
                    for (team, tenure) in &mut live.tenures {
                        if let Some(club) = season.seasons.get(team) {
                            let games: Vec<_> = club.fixtures.iter().filter_map(|f| f.game).collect();
                            crate::board::carry(tenure, &games, live.round.reviewed.get(team).copied().unwrap_or(0));
                        }
                    }
                    live.closed = Some(when);
                    for team in live.market.season_over(&self.rng, when) {
                        self.lose_manager(live, team, when, Cause::Retired, managers);
                    }
                }
                Due::Season => unreachable!("handled above"),
            }
        }
        managers.live = live;
    }

    /// Rank the clubs for the season whose first review is at `start`, and at the first of
    /// all fill the world with managers.
    fn start_season(
        &self, state: &MatchdayState, live: Option<Box<Live>>, edition: &[ScheduledEvent], start: SimInstant, at: SimInstant, managers: &mut Managers,
    ) -> Box<Live> {
        let squads = Squads::new(state);
        let ranking = self.ranking(&squads, start, at, managers);
        let divisions = board::divisions_of(edition);
        let places = places(&ranking.order(&divisions));
        let below = divisions.values().map(|&(tier, _)| tier).max().unwrap_or(1) + 1;
        let rungs: BTreeMap<TeamId, Rung> = state.clubs.keys().map(|&team| {
            let division = divisions.get(&team).map_or(below, |&(tier, _)| tier);
            let place = places.get(&team).copied();
            (team, Rung { division, reputation: jobs::rung(division, place), plays: place.is_some() })
        }).collect();
        let round = Round {
            end: edition_end(edition), monday: start, targets: BTreeMap::new(), reviewed: BTreeMap::new(), counted: 0, given: 0,
            weeks: BTreeMap::new(),
        };
        managers.latest.clear();
        match live {
            Some(mut live) => {
                live.market.promote(&rungs);
                live.market.renew(&self.rng, start);
                live.round = round;
                live
            }
            None => {
                let yours = self.first_match().filter(|_| !self.starts_out()).map(|from| (state.managed, from));
                let tenures = state.clubs.keys().map(|&team| (team, match yours {
                    Some((club, from)) if club == team => Tenure::appointed(from),
                    _ => Tenure::first(),
                })).collect();
                Box::new(Live { market: Market::open(&self.rng, &rungs, start, yours), tenures, round, closed: None })
            }
        }
    }

    /// Judge the season's matches played before `at`.
    fn judge(
        &self, state: &MatchdayState, edition: &[ScheduledEvent], start: SimInstant, at: SimInstant, history: &History, managers: &mut Managers,
    ) -> Judged {
        let squads = Squads::new(state);
        let ranking = self.ranking(&squads, start, at, managers);
        self.prepare_judging(state, &[edition], at, history, managers);
        let mut ties = self.board_ties(state, edition, &ranking, at);
        let mut trophies: Vec<_> = ties.iter()
            .flat_map(|(&team, ties)| ties.iter().filter(|tie| tie.trophy()).map(move |tie| (tie.at, tie.event, team)))
            .collect();
        trophies.sort_unstable();
        let seasons: BTreeMap<TeamId, Season> = state.clubs.keys()
            .filter_map(|&team| {
                let season = self.board_season(&squads, team, edition, start, &ranking, history, managers, at)?;
                Some((team, Season { ties: ties.remove(&team).unwrap_or_default(), ..season }))
            })
            .collect();
        let mut games: Vec<_> = seasons.iter()
            .flat_map(|(&team, season)| season.ids.iter().zip(&season.fixtures).filter_map(move |(&id, f)| Some((f.kickoff, id, team, f.game?))))
            .collect();
        games.sort_by_key(|&(kickoff, id, team, _)| (kickoff, id, team));
        let kickoffs = || edition.iter()
            .filter(|e| matches!(e.kind, EventKind::Fixture(_)) && crate::league::division_of(e.id).is_some())
            .map(|e| kickoff(e.at));
        let span = (kickoffs().min().unwrap_or(start), kickoffs().max().unwrap_or(start));
        Judged { seasons, games, trophies, span, places: places(&ranking.order(&board::divisions_of(edition))) }
    }

    /// Every board's review on `monday`.
    fn review_clubs(&self, live: &mut Live, season: &Judged, monday: SimInstant, managers: &mut Managers) {
        let mut going = Vec::new();
        let said = self.said_to_boards();
        let quit = self.you_quit(live, monday);
        let packages = self.has_packages();
        for (&team, club) in &season.seasons {
            let owner = self.owner_at(team, monday);
            let round = &mut live.round;
            let &mut (_, _, target) = round.targets.entry(team).or_insert_with(|| {
                let (rank, n) = season.places[&team];
                let target = crate::board::target_position(rank, owner, n);
                (rank, target, crate::board::season_target(club.expected(), rank, target, n, club.matches()))
            });
            let games: Vec<_> = club.fixtures.iter().filter_map(|f| f.game).collect();
            let tenure = live.tenures.get_mut(&team).expect("every club has a board");
            // A manager on his way to a bigger club is not sacked first.
            let leaving = live.market.leaving(team) || quit == Some(team);
            let mut because = None;
            // What sacking him would cost, once managers have contracts.
            let dear = live.market.clubs[&team].packages.last().filter(|_| packages)
                .map_or(crate::board::SEVERANCE_TERM, |package| package.dearness(monday));
            let week = crate::board::review(
                owner, target, tenure, &games, &club.ties, round.reviewed.entry(team).or_insert(0), club.projected(monday), monday,
                said.get(&(team, monday)).copied().unwrap_or(0.0), dear,
                |monday, chance, _| {
                    let roll = self.rng.stream(SUB_BOARD, team.0, monday.seconds() as u64, SACK_ROLL).unit(0);
                    if leaving || roll >= chance {
                        return None;
                    }
                    because = Some(());
                    Some(Market::starts(&self.rng, team, monday))
                },
            );
            round.weeks.entry(team).or_default().push(week);
            managers.latest.insert(team, week);
            if because.is_some() {
                going.push((team, Cause::Sacked));
            } else if quit == Some(team) {
                going.push((team, Cause::Resigned));
            }
        }
        live.round.monday = SimInstant::from_seconds(monday.seconds() + 7 * 86_400);
        for (team, cause) in going {
            self.lose_manager(live, team, monday, cause, managers);
        }
    }

    /// The club you have given notice at by the review on `monday`, since you came to it.
    fn you_quit(&self, live: &Live, monday: SimInstant) -> Option<TeamId> {
        let you = &live.market.people[YOU as usize];
        let Work::Manages(team) = you.work else { return None };
        let free = you.stints.iter().filter_map(|stint| stint.to).max();
        let notices = &self.matchday.as_ref()?.jobs.notices;
        notices.iter().any(|n| n.club == team && n.at < monday && free.is_none_or(|free| n.at >= free)).then_some(team)
    }

    /// When the boards next meet, if the season that falls in is published.
    pub(super) fn next_review(&self) -> Option<SimInstant> {
        let live = self.managers.as_deref().and_then(|managers| managers.live.as_deref());
        if let Some(live) = live.filter(|live| live.closed != Some(live.round.end) && live.round.monday <= live.round.end) {
            return Some(live.round.monday);
        }
        let over = live.map(|live| live.round.end);
        board::editions(&self.calendar).into_iter().filter(|edition| over.is_none_or(|over| edition_end(edition) > over))
            .find_map(board::first_review)
            // A pack may open with some of its season behind it, and the reviews of it to catch up on.
            .map(|start| start.max(board::board_monday(SimInstant::from_seconds(self.now.seconds() + 1))))
    }

    /// `team`'s manager goes at `at`: his club's job is open.
    fn lose_manager(&self, live: &mut Live, team: TeamId, at: SimInstant, cause: Cause, managers: &mut Managers) {
        let who = live.market.clubs[&team].manager;
        let appointed = live.market.leaves(&self.rng, team, at, cause);
        self.note_going(live, team, who, at, appointed, cause, managers);
    }

    #[allow(clippy::too_many_arguments)]
    fn note_going(&self, live: &mut Live, team: TeamId, who: Id, at: SimInstant, appointed: SimInstant, cause: Cause, managers: &mut Managers) {
        let tenure = live.tenures.get_mut(&team).expect("every club has a board");
        let changes = managers.changes.entry(team).or_default();
        changes.push(Change {
            sacked: at,
            since: changes.last().map(|change| change.appointed),
            games: tenure.games,
            confidence: tenure.confidence,
            appointed,
            hire: changes.len() as Hire + 1,
            cause: Some(cause),
            who: Some(who),
            next: None,
        });
        tenure.caretaker_until = Some(appointed);
        (tenure.streak, tenure.run_rule) = (0, false);
    }

    /// `team`'s new manager starts.
    fn start_manager(&self, live: &mut Live, team: TeamId, at: SimInstant, managers: &mut Managers) {
        let opened = live.market.clubs[&team].opening.as_ref().expect("no manager").opened;
        let yours = self.you_took(live, team, opened, at);
        let (who, left) = live.market.start(&self.rng, team, at, yours);
        managers.changes.get_mut(&team).and_then(|c| c.last_mut()).expect("his predecessor's going").next = Some(who);
        live.tenures.insert(team, Tenure::of_name(at, live.market.people[who as usize].reputation(at)));
        if let Some((theirs, appointed)) = left {
            self.note_going(live, theirs, who, at, appointed, Cause::Poached, managers);
        }
    }

    /// Whether `club` plays in a league in the season `at` falls in.
    pub(super) fn plays_on(&self, club: TeamId, at: SimInstant) -> bool {
        board::editions(&self.calendar).into_iter().find(|edition| edition_end(edition) >= at)
            .is_none_or(|edition| edition.iter().any(|event| {
                matches!(event.kind, super::EventKind::Fixture(f) if f.home == club || f.away == club)
                    && crate::league::section_of(event.id).is_some()
            }))
    }

    /// Whether you said yes, before `by`, to `team`'s offer for the job opened at `opened`.
    /// The offer is void if the club has dropped out of the leagues since.
    fn you_took(&self, live: &Live, team: TeamId, opened: SimInstant, by: SimInstant) -> bool {
        let Some(opening) = live.market.clubs[&team].opening.as_ref().filter(|o| o.opened == opened) else { return false };
        self.matchday.as_ref().is_some_and(|state| state.jobs.accepted.iter().any(|a| a.club == team && a.opened == opened && a.at < by))
            && self.plays_on(team, opening.appointed)
    }

    /// The job you had agreed to take before `by`, and when you start.
    fn you_agreed(&self, live: &Live, by: SimInstant) -> Option<(TeamId, SimInstant)> {
        live.market.clubs.iter()
            .filter_map(|(&team, club)| Some((team, club.opening.as_ref()?)))
            .find(|(team, opening)| self.you_took(live, *team, opening.opened, by))
            .map(|(team, opening)| (team, opening.appointed))
    }

    /// When you leave the club you manage for the job you have agreed to take, and which.
    fn you_walk(&self, live: &Live) -> Option<(SimInstant, TeamId)> {
        let Work::Manages(theirs) = live.market.people[YOU as usize].work else { return None };
        let (team, _) = self.you_agreed(live, EVER)?;
        let opened = live.market.clubs[&team].opening.as_ref()?.opened;
        let act = self.matchday.as_ref()?.jobs.accepted.iter().find(|a| a.club == team && a.opened == opened)?;
        Some((jobs::leaves(act.at), theirs))
    }

    /// How you stand when `team` settles its shortlist.
    fn you_at(&self, live: &Live, team: TeamId, at: SimInstant) -> You {
        let state = self.matchday.as_ref().expect("a career");
        let opened = live.market.clubs[&team].opening.as_ref().expect("no manager").opened;
        if self.you_agreed(live, at).is_some() || !self.plays_on(team, at) || self.dropping_out(team, at) {
            return You::Out;
        }
        You::In { applied: state.jobs.applications.iter().any(|a| a.club == team && a.opened == opened && a.at <= at) }
    }

    /// You lose the job when your club plays in no league of the season just published.
    fn drop_you(&self, live: &mut Live, edition: &[ScheduledEvent], managers: &mut Managers) {
        let Some(closed) = live.closed else { return };
        let you = &live.market.people[YOU as usize];
        let Work::Manages(team) = you.work else { return };
        if you.since < closed && !board::divisions_of(edition).contains_key(&team) {
            self.lose_manager(live, team, closed, Cause::Dropped, managers);
        }
    }

    /// Your clubs from each start, `None` while out of work, with the one you have agreed
    /// to join; and first, whether the season just published has you out of a job.
    pub(super) fn your_spells(&mut self) -> Vec<(SimInstant, Option<TeamId>)> {
        let Some(mut managers) = self.managers.take() else { return Vec::new() };
        let mut spells = Vec::new();
        if let Some(mut live) = managers.live.take() {
            if live.closed == Some(live.round.end) {
                let next = board::editions(&self.calendar).into_iter()
                    .find(|e| edition_end(e) > live.round.end && board::first_review(e).is_some());
                if let Some(edition) = next {
                    self.drop_you(&mut live, edition, &mut managers);
                }
            }
            for (k, stint) in live.market.people[YOU as usize].stints.iter().enumerate() {
                if k > 0 || self.starts_out() {
                    spells.push((stint.from, Some(stint.club)));
                }
                if let Some(to) = stint.to {
                    spells.push((to, None));
                }
            }
            if let Some((team, from)) = self.you_agreed(&live, EVER) {
                if let Some((at, _)) = self.you_walk(&live) {
                    spells.push((at, None));
                }
                spells.push((from, Some(team)));
            }
            managers.live = Some(live);
        }
        self.managers = Some(managers);
        spells
    }

    /// What `club` made of you when it settled the shortlist for the job opened at `opened`.
    pub(super) fn your_verdict(&self, club: TeamId, opened: SimInstant) -> Option<crate::managers::Yours> {
        let live = self.managers.as_deref()?.live.as_deref()?;
        let opening = live.market.clubs.get(&club)?.opening.as_ref().filter(|o| o.opened == opened)?;
        Some(opening.settled.as_ref()?.yours)
    }

    /// Whether you have an offer at `at` that you could still say yes to with a club of
    /// your own.
    pub(super) fn sought_at(&self, at: SimInstant) -> bool {
        let Some(live) = self.managers.as_deref().and_then(|managers| managers.live.as_deref()) else { return false };
        self.you_agreed(live, EVER).is_none() && live.market.clubs.values().filter_map(|club| club.opening.as_ref()).any(|opening| {
            jobs::leaves(at) < opening.appointed
                && opening.settled.as_ref().is_some_and(|settled| settled.yours.verdict == jobs::Verdict::Offered)
        })
    }

    /// Everyone's name by number, none twice; yours is not among them.
    pub(super) fn manager_names(&self, market: &Market) -> Vec<String> {
        let mut names = NameGenerator::new(&self.rng, self.home()).with_double(true);
        market.people.iter().map(|p| if p.id == YOU { "You".into() } else { names.name(NAMES | p.key) }).collect()
    }

    pub(super) fn market(&self) -> Option<&Market> {
        Some(&self.managers.as_deref()?.live.as_deref()?.market)
    }

    /// The name of whoever had `team` at `at`: board model 4, and not you.
    pub(super) fn manager_name(&self, team: TeamId, at: SimInstant) -> Option<(Id, String)> {
        let market = self.market()?;
        let person = market.people[1..].iter()
            .find(|p| p.stints.iter().any(|s| s.club == team && s.from <= at && s.to.is_none_or(|to| at < to)))?;
        Some((person.id, self.manager_names(market).swap_remove(person.id as usize)))
    }

    fn code_of(&self, team: TeamId) -> String {
        self.matchday.as_ref().and_then(|s| s.clubs.get(&team)).map_or_else(String::new, |club| club.code.clone())
    }

    fn manager_row(&self, person: &Person, name: &str) -> ManagerRow {
        let opened = self.board_rule().map_or(self.now, |(at, _)| at);
        let known = |at: SimInstant| (at >= opened).then_some(at);
        let club = match person.work {
            Work::Manages(team) | Work::Coaches(team) => Some(self.code_of(team)),
            _ => None,
        };
        let career = person.stints.iter().map(|s| {
            let n = f64::from(s.games.max(1));
            ManagerSpell {
                club: s.club, code: self.code_of(s.club), from: known(s.from), to: s.to, caretaker: s.caretaker, ended: s.ended,
                games: s.games, points_per_game: hundredths(s.points / n), expected_per_game: hundredths(s.expected / n),
                parting: s.to.filter(|_| !s.caretaker).and_then(|to| self.parting(s.club, to)),
            }
        }).collect();
        ManagerRow {
            person: person.id,
            name: name.into(),
            nation: crate::names::nation(&self.rng, self.home(), NAMES | person.key, None),
            age: person.age(self.now) as u8,
            reputation: (person.reputation(self.now) * 10.0).round() / 10.0,
            work: person.work,
            club,
            since: known(person.since),
            before: person.before.iter().sum(),
            career,
        }
    }

    /// The people of `managers`, or before the first review of a career, those it will
    /// open with.
    pub(super) fn people_of<'a>(&self, state: &MatchdayState, history: &History, managers: &'a Managers) -> Option<Cow<'a, Market>> {
        if let Some(live) = managers.live.as_deref() {
            return Some(Cow::Borrowed(&live.market));
        }
        let start = board::editions(&self.calendar).into_iter().find_map(board::first_review)?;
        let mut managers = managers.clone();
        self.run_managers(state, start, history, &mut managers);
        Some(Cow::Owned(managers.live?.market))
    }

    fn known_managers(&self) -> Result<Cow<'_, Market>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if self.board_model() < 4 {
            return Err(WorldError::Job("this career's managers have no names (board model 4)".into()));
        }
        let none = || WorldError::Job("nobody is known before the first season is published".into());
        if let Some(market) = self.market() {
            return Ok(Cow::Borrowed(market));
        }
        let managers = self.managers.as_deref().cloned().unwrap_or_default();
        Ok(Cow::Owned(self.people_of(state, &self.history(), &managers).ok_or_else(none)?.into_owned()))
    }

    /// Who manages every club, and who is out of work, the biggest names first.
    pub fn managers(&self) -> Result<ManagersView, WorldError> {
        let known = self.known_managers()?;
        let market: &Market = &known;
        let names = self.manager_names(market);
        let row = |id: Id| (id != YOU).then(|| self.manager_row(&market.people[id as usize], &names[id as usize]));
        let state = self.matchday.as_ref().expect("checked");
        let mut clubs: Vec<DugoutRow> = market.clubs.iter().map(|(&team, club)| DugoutRow {
            team,
            code: self.code_of(team),
            name: state.clubs[&team].name.clone(),
            division: club.rung.plays.then_some(club.rung.division),
            yours: club.in_charge() == YOU,
            manager: row(club.in_charge()),
            caretaker_until: club.opening.as_ref().map(|o| o.appointed),
            package: self.package_view(market, team),
        }).collect();
        clubs.sort_by(|a, b| (a.division.unwrap_or(u8::MAX), &a.name).cmp(&(b.division.unwrap_or(u8::MAX), &b.name)));
        let mut free: Vec<ManagerRow> = market.free().filter_map(|p| row(p.id)).collect();
        free.sort_by(|a, b| b.reputation.total_cmp(&a.reputation).then(a.person.cmp(&b.person)));
        Ok(ManagersView { clubs, free })
    }

    /// The name of manager `person`, `None` for you or where they have none.
    pub fn manager_called(&self, person: Id) -> Option<String> {
        let market = self.market().filter(|market| person != YOU && (person as usize) < market.people.len())?;
        Some(self.manager_names(market).swap_remove(person as usize))
    }

    /// One manager or coach by his number.
    pub fn manager(&self, person: Id) -> Result<ManagerRow, WorldError> {
        let market = self.known_managers()?;
        let found = market.people.get(person as usize).filter(|p| p.id != YOU)
            .ok_or_else(|| WorldError::Job(format!("no manager {person}")))?;
        Ok(self.manager_row(found, &self.manager_names(&market)[person as usize]))
    }

    /// The names on `club`'s shortlist for the job opened at `opened`, once it is settled.
    pub(super) fn rivals(&self, club: TeamId, opened: SimInstant) -> Vec<RivalView> {
        let Some(market) = self.market() else { return Vec::new() };
        let opening = market.clubs.get(&club).and_then(|c| c.opening.as_ref()).filter(|o| o.opened == opened);
        let Some(settled) = opening.and_then(|o| o.settled.as_ref()) else { return Vec::new() };
        let names = self.manager_names(market);
        settled.list.iter().map(|c| {
            let person = &market.people[c.who as usize];
            let club = match person.work {
                Work::Manages(team) | Work::Coaches(team) => Some(self.code_of(team)),
                _ => None,
            };
            RivalView {
                person: c.who, name: names[c.who as usize].clone(), club, manages: matches!(person.work, Work::Manages(_)), answer: c.answer,
            }
        }).collect()
    }

    /// Who went from `club` at `opened`, by name (`None` for you), and why.
    pub(super) fn went(&self, club: TeamId, opened: SimInstant) -> Option<(Option<String>, Cause)> {
        let change = self.managers.as_deref()?.changes.get(&club)?.iter().find(|c| c.sacked == opened)?;
        let who = change.who.filter(|&who| who != YOU);
        let name = who.and_then(|who| Some(self.manager_names(self.market()?).swap_remove(who as usize)));
        Some((name, change.cause?))
    }

    /// Every club's board at `at`, which `managers` has been run to: the newest season
    /// published, and the reviews of it so far.
    pub(super) fn live_boards(&self, state: &MatchdayState, at: SimInstant, history: &History, managers: &mut Managers) -> Vec<ClubBoard> {
        let live = managers.live.take();
        let editions = board::editions(&self.calendar);
        let newest = editions.last().and_then(|edition| Some((*edition, board::first_review(edition)?)));
        let judged = newest.map(|(edition, start)| self.judge(state, edition, start, at, history, managers));
        // The target is the owner's who had the club at the season's first review.
        let (first, last) = newest.map_or((at, at), |(edition, start)| (start, at.min(edition_end(edition))));
        let clubs = state.clubs.keys().map(|&team| {
            let owner = self.owner_at(team, last);
            let season = judged.as_ref().and_then(|j| Some((j.seasons.get(&team)?.clone(), j.places[&team])));
            let (season, (rank, n)) = season.unwrap_or_else(|| (Season::default(), (1, 1)));
            let target = crate::board::target_position(rank, self.owner_at(team, first), n);
            let weeks = live.as_ref().filter(|live| newest.is_some_and(|(e, _)| edition_end(e) == live.round.end))
                .and_then(|live| live.round.weeks.get(&team).cloned()).unwrap_or_default();
            let tenure = live.as_ref().map_or_else(Tenure::first, |live| live.tenures[&team].clone());
            ClubBoard {
                team, owner, rank, target,
                target_points: crate::board::season_target(season.expected(), rank, target, n, season.matches()),
                season, weeks, tenure,
                changes: managers.changes.get(&team).cloned().unwrap_or_default(),
            }
        }).collect();
        managers.live = live;
        clubs
    }
}

fn hundredths(x: f64) -> f64 {
    (x * 100.0).round() / 100.0
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::managers::Record;
    use crate::{Systems, Until, WorkerCount, v2::career::MatchEngine};

    fn career(pack: &str, seed: u64, model: u8) -> World {
        let (league, managed) = match pack {
            "england" => (crate::league::ENGLAND, crate::league::ImportedWorld::england().unwrap().divisions[0].strengths.keys().next().copied().unwrap()),
            _ => (crate::PREMIER_LEAGUE, crate::premier_league_clubs().unwrap()[0].id),
        };
        let mut world = World::new_league(league, seed, managed, MatchEngine::V2).unwrap();
        world.enable_board(model).unwrap();
        let cups = model >= crate::board::CUPS_MODEL;
        Systems { cups, europe: cups, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
        world
    }

    /// Managers with names change nothing until one of them is appointed: the sackings,
    /// reviews and results up to then are board model 3's, and only later ones differ.
    #[test]
    fn a_season_differs_only_once_somebody_is_appointed() {
        let play = |model| {
            let mut world = career("premier-league", 1, model);
            crate::calibration::play_out(&mut world, WorkerCount::all()).unwrap();
            world
        };
        let (old, new) = (play(3), play(4));
        let changes = |world: &World| {
            let mut changes: Vec<(SimInstant, TeamId, SimInstant, u32, u64)> = world.managers.as_ref().unwrap().changes.iter()
                .flat_map(|(&team, changes)| changes.iter().map(move |c| (c.sacked, team, c.appointed, c.games, (c.confidence * 1e6).round() as u64)))
                .collect();
            changes.sort_unstable_by_key(|c| (c.0, c.1));
            changes
        };
        let (was, is) = (changes(&old), changes(&new));
        let first = is.iter().map(|c| c.2).min().expect("somebody was appointed");
        assert_eq!(was.iter().map(|c| c.2).min(), Some(first));
        let before = |all: &[(SimInstant, TeamId, SimInstant, u32, u64)]| all.iter().copied().filter(|c| c.0 <= first).collect::<Vec<_>>();
        assert_eq!(before(&was), before(&is));
        let (old, new) = (old.matchday().unwrap(), new.matchday().unwrap());
        let kicked_off: BTreeMap<EventId, SimInstant> = career("premier-league", 1, 4).calendar.iter()
            .map(|e| (e.id, kickoff(e.at)))
            .collect();
        let mut differ = 0;
        for (id, played) in &new.played {
            let theirs = &old.played[id];
            if format!("{played:?}") != format!("{theirs:?}") {
                differ += 1;
                assert!(kicked_off[id] >= first, "{id:?} kicked off before anybody was appointed");
            }
        }
        assert!(differ > 0, "a new manager plays his own way");
    }

    /// Nobody shares a name, a manager keeps his wherever he works, and the page shows
    /// every club with one man and each man at one club.
    #[test]
    fn everyone_has_a_name_of_his_own() {
        let mut world = career("premier-league", 2, 4);
        crate::calibration::play_out(&mut world, WorkerCount::all()).unwrap();
        let market = world.market().unwrap();
        let mut names = world.manager_names(market);
        assert!(names.len() > 60);
        let first = names.clone();
        names.sort();
        names.dedup();
        assert_eq!(names.len(), market.people.len());
        let view = world.managers().unwrap();
        assert_eq!(view.clubs.len(), 20);
        let yours: Vec<TeamId> = view.clubs.iter().filter(|c| c.yours).map(|c| c.team).collect();
        assert_eq!(yours, Vec::from_iter(world.managed_club()));
        let mut seen = std::collections::BTreeSet::new();
        for row in view.clubs.iter().filter_map(|c| c.manager.as_ref()).chain(&view.free) {
            assert!(seen.insert(row.person), "{} is there twice", row.name);
            assert_eq!(row.name, first[row.person as usize]);
            assert_eq!(world.manager(row.person).unwrap().career.len(), row.career.len());
        }
        // Every league match was somebody's: twice 380 less the opening results the pack
        // came with, which nobody here had a part in.
        let games: u32 = market.people.iter().flat_map(|p| &p.stints).map(|s| s.games).sum();
        let played = world.matchday().unwrap().played.len() as u32;
        assert!(games >= 2 * played.min(380) - 60 && games <= 760, "{games} of {played}");
    }

    /// Plays `N` careers for `SEASONS` seasons in `PACK` (`premier-league` or `england`,
    /// where `CUPS=1` adds the cups and Europe) and prints what the managers' market did (ignored diagnostic).
    #[test]
    #[ignore]
    fn diag_manager_careers() {
        use rayon::prelude::*;
        let env = |k: &str, d: u64| std::env::var(k).ok().and_then(|v| v.parse().ok()).unwrap_or(d);
        let pack = std::env::var("PACK").unwrap_or_else(|_| "premier-league".into());
        let (worlds, seasons) = (env("N", 4), env("SEASONS", 5));
        let first = env("SEED", 1);
        let rows: Vec<(Record, Vec<usize>, Vec<usize>)> = (first..first + worlds).into_par_iter().map(|seed| {
            let mut world = career(&pack, seed, if env("CUPS", 0) == 1 { crate::board::CUPS_MODEL } else { crate::board::MODEL });
            let opened = world.now();
            let (mut free, mut top) = (Vec::new(), Vec::new());
            for season in 0..seasons {
                let from = world.now();
                crate::calibration::play_out(&mut world, WorkerCount::ONE).unwrap();
                let managers = world.managers.as_ref().unwrap();
                let market = &managers.live.as_ref().unwrap().market;
                market.check().unwrap();
                free.push(market.free().filter(|p| p.has_managed()).count());
                let divisions = board::divisions_of(board::editions(&world.calendar).last().unwrap());
                top.push(managers.changes.iter()
                    .filter(|(team, _)| divisions.get(team).is_some_and(|d| d.0 == 1))
                    .flat_map(|(_, changes)| changes)
                    .filter(|c| c.sacked > from && c.cause == Some(Cause::Sacked)).count());
                if season + 1 < seasons {
                    world.advance(Until::NextStop, WorkerCount::ONE).unwrap();
                }
            }
            (Record::of(world.market().unwrap(), opened, world.now()), free, top)
        }).collect();
        let mut record = Record::default();
        let mean = |k: usize, f: fn(&(Record, Vec<usize>, Vec<usize>)) -> &Vec<usize>| {
            rows.iter().map(|r| f(r)[k] as f64).sum::<f64>() / rows.len() as f64
        };
        for k in 0..seasons as usize {
            eprintln!("season {}: {:.1} sacked in the top division, {:.1} managers out of work at its end", k + 1, mean(k, |r| &r.2), mean(k, |r| &r.1));
        }
        let total = (worlds * seasons) as f64;
        let least = rows.iter().flat_map(|r| &r.1).min().unwrap();
        let top = rows.iter().flat_map(|r| &r.2).sum::<usize>() as f64 / total;
        for (one, _, _) in rows.iter().cloned() {
            record.add(one);
        }
        record.print(total);
        let yearly = record.vacancies() as f64 / total;
        eprintln!("{pack}: {top:.2} sacked a season in the top division; {yearly:.1} vacancies a season; at the least {least} out of work ({:.2} times)", *least as f64 / yearly);
    }
}
