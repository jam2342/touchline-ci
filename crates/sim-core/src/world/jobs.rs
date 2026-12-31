//! The manager's employment (board model 3; `crate::jobs`). His clubs are never stored:
//! he starts at `MatchdayState::managed`, loses the job when the board's replay sacks him
//! (or when his club drops out of the world at a rollover), and takes charge of a new
//! club at the appointment of a vacancy whose offer he accepted. Each vacancy's shortlist
//! is drawn from the seed when it is settled, a week before the appointment, so the only
//! facts kept are his applications and acceptances (`Jobs`).

use serde::{Deserialize, Serialize};

use super::managers::RivalView;
use crate::packages::{PackageView, TermsView};
use super::{EventKind, World, WorldError};
use crate::board::Band;
use crate::matchday::BEFORE;

use crate::{
    SimInstant, TeamId,
    jobs::{self, Act, Parts, Verdict},
    managers::Cause,
};

/// Spec 09's manager market (`MGR_MARKET`): shortlist noise, a rival's answer to an
/// approach, the invitation, and the rivals' parts.
const MGR_MARKET: u16 = 0x0905;
const SHORTLIST_NOISE: u16 = 1;
const APPROACH_ACCEPT: u16 = 2;
const INVITE: u16 = 7;
const RIVAL_PARTS: u16 = 8;

const DAY: i64 = 86_400;
const MONTH: f64 = 30.44 * 86_400.0;

/// A vacancy a sacking opened (board model 2's `Change`).
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Vacancy {
    pub club: TeamId,
    pub opened: SimInstant,
    /// The shortlist is settled and the offer made: a week before the appointment.
    pub decided: SimInstant,
    pub appointed: SimInstant,
}

/// A vacancy as `sim-cli jobs` shows it.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct VacancyView {
    #[serde(flatten)]
    pub vacancy: Vacancy,
    pub code: String,
    pub name: String,
    pub division: u8,
    /// The reputation the club looks for, and whether the manager's is in its range.
    pub target: f64,
    pub eligible: bool,
    pub applied: bool,
    /// Once settled: what the club made of him.
    pub verdict: Option<Verdict>,
    /// His score on the shortlist and his place on it, once settled and considered.
    pub score: Option<f64>,
    pub place: Option<usize>,
    pub accepted: bool,
    /// Board model 4: who left the job and why, and once settled, who else was on the list.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cause: Option<Cause>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub before: Option<String>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub rivals: Vec<RivalView>,
    /// The contract that comes with an offer, where managers have contracts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terms: Option<TermsView>,
}

/// How he can leave the club he has.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct NoticeView {
    /// He has handed in his notice.
    pub given: bool,
    /// When he goes, or would if he handed it in now: the board's next meeting, if it is known.
    pub leaves: Option<SimInstant>,
}

/// One club the manager has had.
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct SpellView {
    pub club: TeamId,
    pub code: String,
    pub from: SimInstant,
    pub to: Option<SimInstant>,
    /// League games in charge and their points per game, with what was expected.
    pub games: usize,
    pub points_per_game: f64,
    pub expected_per_game: f64,
}

/// The manager's career and the job market (`sim-cli jobs`).
#[derive(Clone, Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct JobsView {
    /// His club now, or since when he has been out of work.
    pub club: Option<TeamId>,
    pub out_of_work_since: Option<SimInstant>,
    /// Why, from board model 4.
    pub why: Option<Cause>,
    /// Whether he has handed in his notice, in a career where he can (board model 4) and
    /// while he has a club.
    pub notice: Option<NoticeView>,
    /// The club he has agreed to join, and when he takes charge.
    pub agreed: Option<(TeamId, SimInstant)>,
    /// When he leaves the club he has for it.
    pub leaves: Option<SimInstant>,
    pub reputation: f64,
    /// His contract, and what he has earned in his career, where managers have contracts.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub package: Option<PackageView>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub earned: Option<i64>,
    pub career: Vec<SpellView>,
    pub vacancies: Vec<VacancyView>,
}

/// The manager's league record before a moment.
#[derive(Clone, Copy, Debug, Default)]
struct Record {
    games: usize,
    points: f64,
    expected: f64,
    /// `Σ (points − expected)/σ_game`.
    residual: f64,
}

impl World {
    /// The board model of a career with the sackings rule.
    pub fn board_model(&self) -> u8 {
        self.board_rule().map_or(0, |(_, model)| model)
    }

    /// The club the manager has now: `None` while he is out of work (board model 3).
    pub fn managed_club(&self) -> Option<TeamId> {
        self.matchday.as_ref()?.managed_at(self.now)
    }

    /// The club the manager has now, for a command that needs one.
    pub(crate) fn managed_now(&self) -> Result<TeamId, WorldError> {
        self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        self.managed_club().ok_or(WorldError::Unemployed)
    }

    /// Under board model 3, bring the career to each Monday review in `(after, until]` in
    /// turn, as an advance to that Monday would, and return the first that sacked the
    /// manager or, if `offers`, on which another club has offered him its job.
    pub(crate) fn review_mondays(
        &mut self,
        after: SimInstant,
        until: SimInstant,
        contracts_done: &mut SimInstant,
        history: &mut crate::condition::History,
        warnings: &mut Vec<(SimInstant, TeamId, Band)>,
        offers: bool,
    ) -> Result<Option<SimInstant>, WorldError> {
        if self.board_model() < 3 {
            return Ok(None);
        }
        let Some(club) = self.matchday.as_ref().and_then(|state| state.managed_at(after)) else {
            return Ok(None);
        };
        let band_now = |world: &World| world.managers.as_deref()
            .and_then(|managers| managers.latest.get(&club))
            .map(|week| (week.at, Band::of(week.confidence)));
        let mut band = band_now(self).map(|(_, band)| band);
        let mut monday = super::board::board_monday(SimInstant::from_seconds(after.seconds() + 1));
        while monday <= until {
            self.contracts_until(monday, contracts_done, history)?;
            self.develop_until(monday, history)?;
            self.review_boards_until(monday, history)?;
            if self.matchday.as_ref().and_then(|state| state.managed_at(monday)) != Some(club) {
                return Ok(Some(monday));
            }
            // The board warns him when its mood first falls to under pressure, and again
            // to crisis (spec 07 §5.24's bands).
            if let Some((at, now)) = band_now(self).filter(|&(at, _)| at == monday) {
                if now >= Band::UnderPressure && band.is_none_or(|before| now > before) {
                    warnings.push((at, club, now));
                }
                band = Some(now);
            }
            if offers && self.sought_at(monday) {
                return Ok(Some(monday));
            }
            monday = SimInstant::from_seconds(monday.seconds() + 7 * DAY);
        }
        Ok(None)
    }

    /// Rebuild the manager's spells from the board's replay and his acceptances.
    pub(crate) fn refresh_employment(&mut self) {
        if self.board_model() < 3 {
            return;
        }
        let mut spells = if self.board_model() >= 4 { self.your_spells() } else { self.spells() };
        if self.starts_out() {
            spells.insert(0, (BEFORE, None));
        }
        if let Some(state) = self.matchday.as_mut() {
            state.spells = spells;
        }
    }

    /// His clubs from each start (`None` while out of work).
    fn spells(&self) -> Vec<(SimInstant, Option<TeamId>)> {
        let (Some(state), Some(managers)) = (self.matchday.as_ref(), self.managers.as_deref()) else {
            return Vec::new();
        };
        let mut spells = Vec::new();
        let (mut club, mut since) = (state.managed, BEFORE);
        loop {
            let sacked = managers.changes.get(&club)
                .and_then(|changes| changes.iter().find(|change| change.sacked > since))
                .map(|change| change.sacked);
            let ended = match (sacked, self.left_league(club, since)) {
                (Some(a), Some(b)) => a.min(b),
                (a, b) => match a.or(b) {
                    Some(at) => at,
                    None => break,
                },
            };
            spells.push((ended, None));
            let Some((act, appointed)) = state.jobs.accepted.iter()
                .filter(|act| act.at >= ended)
                .find_map(|act| Some((act, self.vacancy(act.club, act.opened)?.appointed)))
            else {
                break;
            };
            spells.push((appointed, Some(act.club)));
            (club, since) = (act.club, appointed);
        }
        spells
    }

    /// The first season end after `since` with `club` in no division the season after
    /// (the English world's pool), once that season is published.
    fn left_league(&self, club: TeamId, since: SimInstant) -> Option<SimInstant> {
        let editions: Vec<_> = self.calendar.split_inclusive(|event| event.kind == EventKind::SeasonEnd).collect();
        editions.windows(2).find_map(|pair| {
            let end = pair[0].last()?.at;
            let league = |event: &&super::ScheduledEvent| {
                matches!(event.kind, EventKind::Fixture(_)) && crate::league::division_of(event.id).is_some()
            };
            // A season is published once it has league fixtures; before that, the
            // events after a season end (the summer's dates) say nothing.
            let published = pair[1].iter().any(|event| league(&event));
            let plays = pair[1].iter().filter(league).any(|event| match event.kind {
                EventKind::Fixture(f) => f.home == club || f.away == club,
                _ => false,
            });
            (end > since && published && !plays).then_some(end)
        })
    }

    /// Whether `club` was certain by `at` to leave the league at its season's end: the
    /// bottom division of a world with a pool had finished its regular season, with the
    /// club in its relegation places (`league::format_of`, `World::next_divisions`; a
    /// second team forced down by its first team's relegation is not foreseen), or it had
    /// lost its playout or finished too far behind to play one (Italy).
    /// Its job is not open to him.
    pub(super) fn dropping_out(&self, club: TeamId, at: SimInstant) -> bool {
        let Some(edition) = self.calendar.split_inclusive(|event| event.kind == EventKind::SeasonEnd)
            .find(|edition| edition.last().is_some_and(|end| end.at >= at))
        else {
            return false;
        };
        let league = |event: &&super::ScheduledEvent| match event.kind {
            EventKind::Fixture(_) => crate::league::section_of(event.id),
            _ => None,
        };
        // The bottom division, or his group of it.
        let Some(lowest) = edition.iter().filter_map(|event| league(&event)).max().filter(|&(tier, _)| tier > 1) else {
            return false;
        };
        let plays = |event: &super::ScheduledEvent| {
            matches!(event.kind, EventKind::Fixture(f) if f.home == club || f.away == club)
        };
        let Some(bottom) = edition.iter().filter(|event| plays(event)).find_map(|event| league(&event))
            .filter(|&(tier, _)| tier == lowest.0)
        else {
            return false;
        };
        let games: Vec<_> = edition.iter()
            .filter(|event| league(event) == Some(bottom))
            .filter_map(|event| match event.kind {
                EventKind::Fixture(fixture) => Some((event, fixture)),
                _ => None,
            })
            .collect();
        if games.iter().any(|(event, _)| super::kickoff(event.at) > at || !self.results.contains_key(&event.id)) {
            return false;
        }
        let entrants: std::collections::BTreeSet<TeamId> = games.iter().flat_map(|(_, f)| [f.home, f.away]).collect();
        let played = games.iter().map(|(event, fixture)| (*fixture, self.results[&event.id].score)).collect();
        let Ok(table) = self.settle_table(entrants, played, super::season_of(games[0].0.at), at) else {
            return false;
        };
        let Some(rule) = self.matchday.as_ref()
            .and_then(|state| crate::league::format_of(crate::league::league_of(&state.clubs).ok()?, &state.clubs))
            .and_then(|format| format.tiers.last().copied())
        else {
            return false;
        };
        let beaten = edition.iter().any(|event| match event.kind {
            EventKind::Fixture(tie) => crate::league::playout_of(event.id).is_some_and(|(tier, _)| tier == bottom.0)
                && plays(event) && super::kickoff(event.at) <= at
                && self.tie_winner(&(event.id, tie)).is_some_and(|winner| winner != club),
            _ => false,
        });
        beaten || table.iter().position(|row| row.team == club).is_some_and(|place| {
            place + rule.down >= table.len()
                || super::playoffs::skipped_playouts(&rule, bottom.1, &table).any(|down| down == club)
        })
    }

    /// The vacancy a sacking at `club` opened at `opened`.
    fn vacancy(&self, club: TeamId, opened: SimInstant) -> Option<Vacancy> {
        let change = self.managers.as_deref()?.changes.get(&club)?.iter().find(|c| c.sacked == opened)?;
        Some(Vacancy {
            club,
            opened,
            decided: SimInstant::from_seconds(change.appointed.seconds() - jobs::OFFER_DAYS * DAY),
            appointed: change.appointed,
        })
    }

    /// Every vacancy opened by `at` (the board's replay reaches the present), oldest
    /// first, except those the manager's own sackings opened.
    fn vacancies_by(&self, at: SimInstant) -> Vec<Vacancy> {
        self.vacancies(at, SimInstant::from_seconds(i64::MIN))
    }

    /// Those of them whose shortlists are settled after `undecided`.
    fn vacancies(&self, at: SimInstant, undecided: SimInstant) -> Vec<Vacancy> {
        let (Some(state), Some(managers)) = (self.matchday.as_ref(), self.managers.as_deref()) else {
            return Vec::new();
        };
        let mut all: Vec<Vacancy> = managers.changes.iter()
            .flat_map(|(&club, changes)| changes.iter().map(move |change| (club, change.sacked)))
            .filter(|&(club, opened)| {
                opened <= at && state.managed_at(SimInstant::from_seconds(opened.seconds() - 1)) != Some(club)
            })
            .filter_map(|(club, opened)| self.vacancy(club, opened))
            .filter(|vacancy| vacancy.decided > undecided)
            .filter(|vacancy| !self.dropping_out(vacancy.club, vacancy.decided))
            .filter(|vacancy| self.board_model() < 4 || self.plays_on(vacancy.club, vacancy.decided))
            .collect();
        all.sort_by_key(|v| (v.opened, v.club));
        all
    }

    /// The jobs still open are those of every vacancy whose shortlist is not settled.
    #[cfg(test)]
    pub(super) fn check_vacancies(&self, at: SimInstant) {
        let open: Vec<_> = self.vacancies_by(at).into_iter().filter(|v| v.decided > at).map(|v| (v.club, v.opened)).collect();
        assert_eq!(self.vacancies(at, at).iter().map(|v| (v.club, v.opened)).collect::<Vec<_>>(), open);
    }

    /// The club he has agreed to join and when he takes charge, if after `at`.
    fn agreed_at(&self, at: SimInstant) -> Option<(TeamId, SimInstant)> {
        let state = self.matchday.as_ref()?;
        state.spells.iter()
            .find(|&&(from, club)| from > at && club.is_some())
            .map(|&(from, club)| (club.expect("checked"), from))
    }

    /// The manager's league record before `at` (the board's judged games while he was in
    /// charge).
    fn record(&self, at: SimInstant, division: Option<u8>) -> Record {
        let (Some(state), Some(managers)) = (self.matchday.as_ref(), self.managers.as_deref()) else {
            return Record::default();
        };
        let mut record = Record::default();
        let first = self.his_first();
        for (&(event, team), game) in &managers.games {
            if game.kickoff < first || game.kickoff >= at || state.managed_at(game.kickoff) != Some(team) {
                continue;
            }
            if division.is_some_and(|tier| crate::league::division_of(event).is_some_and(|d| d != tier)) {
                continue;
            }
            record.games += 1;
            record.points += game.points;
            record.expected += game.full;
            record.residual += (game.points - game.full) / jobs::GAME_SD;
        }
        record
    }

    /// His first match. Up to board model 3 the results a pack opens with count as his too.
    fn his_first(&self) -> SimInstant {
        let first = if self.board_model() >= 4 { self.first_match() } else { None };
        first.unwrap_or(BEFORE)
    }

    /// Whether `club` has sacked him or lost him: from board model 4 it won't have him back.
    fn done_with_you(&self, club: TeamId) -> bool {
        self.managers.as_deref().and_then(|m| m.live.as_deref()).is_some_and(|live| live.market.people[0].done_with(club))
    }

    /// A club's reputation at `at`: by the board's pre-season rank in its division.
    fn club_reputation(&self, team: TeamId, at: SimInstant) -> f64 {
        let standing = self.board_standing(team, at);
        if self.board_model() >= 4 {
            return standing.map_or(40.0, |(division, rank, n)| jobs::rung(division, Some((rank, n))));
        }
        standing.map_or(40.0, |(division, rank, n)| jobs::club(division, rank, n))
    }

    /// The manager's reputation at `at` (spec 09 §5.17): moved at each season's end by his
    /// results against expectation at his club's level, and fading out of work.
    pub fn reputation_at(&self, at: SimInstant) -> f64 {
        let Some(state) = self.matchday.as_ref() else {
            return jobs::START;
        };
        if self.board_model() < 3 {
            return jobs::START;
        }
        // The moments that move it: changes of employment and season ends.
        let mut moments: Vec<(SimInstant, Option<Option<TeamId>>)> = state.spells.iter()
            .filter(|(from, _)| *from <= at)
            .map(|&(from, club)| (from, Some(club)))
            .collect();
        let mut season_start = BEFORE;
        let mut seasons = Vec::new();
        for event in self.calendar.iter().filter(|e| e.kind == EventKind::SeasonEnd && e.at <= at) {
            seasons.push((season_start, event.at));
            moments.push((event.at, None));
            season_start = event.at;
        }
        moments.sort_by_key(|&(time, kind)| (time, kind.is_none()));
        let (mut r, mut peak) = (jobs::START, jobs::START);
        let (mut employed, mut last) = (true, BEFORE);
        let mut season = seasons.into_iter();
        // How much of the time from `from` to `to` it faded, out of work since `since`.
        let most = if self.board_model() >= 4 { jobs::FADES_MONTHS } else { f64::INFINITY };
        let mut since = last;
        let faded = |since: SimInstant, from: SimInstant, to: SimInstant| {
            let out = |at: SimInstant| ((at.seconds() - since.seconds()) as f64 / MONTH).min(most);
            if most.is_finite() { out(to) - out(from) } else { (to.seconds() - from.seconds()) as f64 / MONTH }
        };
        for (time, kind) in moments {
            if !employed {
                r = jobs::idle(r, peak, faded(since, last, time));
            }
            last = time;
            match kind {
                Some(club) => {
                    if employed && club.is_none() {
                        // One who started without a club has been out since the boards first met.
                        since = if time > BEFORE { time } else { self.boards_first_met().unwrap_or(at) };
                        last = since;
                    }
                    employed = club.is_some();
                }
                None => {
                    let (from, to) = season.next().expect("one per season end");
                    let (record, last) = self.season_record(from, to);
                    if let Some((kickoff, club)) = last {
                        let n = record.games as f64;
                        let level = self.club_reputation(club, kickoff);
                        r = jobs::season(r, level, record.games as u32, record.points / n, record.expected / n, 0);
                        peak = peak.max(r);
                    }
                }
            }
        }
        if !employed {
            r = jobs::idle(r, peak, faded(since, last, at));
        }
        r
    }

    /// The manager's league games in a season, and the last of them with his club then.
    fn season_record(&self, from: SimInstant, to: SimInstant) -> (Record, Option<(SimInstant, TeamId)>) {
        let (Some(state), Some(managers)) = (self.matchday.as_ref(), self.managers.as_deref()) else {
            return (Record::default(), None);
        };
        let mut record = Record::default();
        let mut last: Option<(SimInstant, TeamId)> = None;
        let first = self.his_first();
        for (&(_, team), game) in &managers.games {
            if game.kickoff < from.max(first) || game.kickoff >= to || state.managed_at(game.kickoff) != Some(team) {
                continue;
            }
            record.games += 1;
            record.points += game.points;
            record.expected += game.full;
            if last.is_none_or(|(at, _)| game.kickoff > at) {
                last = Some((game.kickoff, team));
            }
        }
        (record, last)
    }

    /// What `vacancy`'s club made of the manager when it settled its shortlist, with his
    /// score and place.
    fn verdict(&self, vacancy: Vacancy) -> (Verdict, Option<f64>, Option<usize>) {
        let Some(state) = self.matchday.as_ref() else {
            return (Verdict::Unavailable, None, None);
        };
        let at = vacancy.decided;
        if self.board_model() >= 4 {
            let yours = self.your_verdict(vacancy.club, vacancy.opened);
            return yours.map_or((Verdict::Unavailable, None, None), |yours| (yours.verdict, yours.score, yours.place));
        }
        if state.managed_at(at).is_some() || self.accepted_before(at) {
            return (Verdict::Unavailable, None, None);
        }
        let target = self.club_reputation(vacancy.club, vacancy.opened);
        let r = self.reputation_at(at);
        if !jobs::eligible(r, target) {
            return (Verdict::Ineligible, None, None);
        }
        let applied = state.jobs.applications.iter()
            .any(|act| act.club == vacancy.club && act.opened == vacancy.opened && act.at <= at);
        let division = self.board_standing(vacancy.club, vacancy.opened).map(|(d, _, _)| d);
        let record = self.record(at, None);
        let level = self.record(at, division);
        let ours = Parts {
            fit: 0.5,
            reputation: jobs::reputation_fit(r, target),
            performance: jobs::performance(record.residual, record.games),
            experience: jobs::experience(level.games),
            availability: 1.0,
        };
        let event = vacancy.opened.seconds() as u64;
        let stream = |kind: u16| self.rng.stream(MGR_MARKET, vacancy.club.0, event, kind);
        let noise = |k: u32| {
            let (u, v) = (stream(SHORTLIST_NOISE).draw(2 * k), stream(SHORTLIST_NOISE).draw(2 * k + 1));
            jobs::NOISE * crate::engine::standard_normal(u, v)
        };
        let score = ours.score() + noise(0) - if applied { jobs::UNSOLICITED } else { 0.0 };
        // The rivals: generated candidates until managers are people in the world.
        let rivals: Vec<(f64, f64)> = (0..jobs::RIVALS as u32).map(|k| {
            let draw = |part: u32| stream(RIVAL_PARTS).unit(8 * k + part);
            let reputation = target + 40.0 * (draw(0) - 0.5);
            let availability = match draw(1) {
                u if u < 0.4 => 1.0,
                u if u < 0.6 => 0.6,
                _ => 0.3,
            };
            let parts = Parts {
                fit: 0.25 + 0.5 * draw(2),
                reputation: jobs::reputation_fit(reputation, target),
                performance: 0.3 + 0.4 * draw(3),
                experience: draw(4),
                availability,
            };
            (parts.score() + noise(k + 1), jobs::rival_accepts(availability))
        }).collect();
        let above: Vec<f64> = rivals.iter().filter(|&&(rival, _)| rival > score).map(|&(_, accepts)| accepts).collect();
        let place = above.len() + 1;
        if !applied && (place > jobs::RIVALS || stream(INVITE).unit(0) >= jobs::invited(score)) {
            return (Verdict::NotConsidered, Some(score), Some(place));
        }
        // The club approaches its shortlist in order: the first to say yes gets the job.
        let taken = above.iter().zip(0u32..).any(|(&accepts, k)| stream(APPROACH_ACCEPT).unit(k) < accepts);
        let verdict = if taken { Verdict::Missed } else { Verdict::Offered };
        (verdict, Some(score), Some(place))
    }

    /// Whether he accepted an offer since his last sacking, before `at`.
    fn accepted_before(&self, at: SimInstant) -> bool {
        let Some(state) = self.matchday.as_ref() else { return false };
        let sacked = state.spells.iter().rev().find(|(from, club)| club.is_none() && *from <= at).map(|(from, _)| *from);
        sacked.is_some_and(|sacked| state.jobs.accepted.iter().any(|act| act.at >= sacked && act.at < at))
    }

    /// The vacancies open now or offered to the manager and not yet filled.
    pub fn jobs(&self) -> Result<JobsView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if self.board_model() < 3 {
            return Err(WorldError::Job("this career has no job market (board model 3)".into()));
        }
        let now = self.now;
        let r = self.reputation_at(now);
        let employed = self.managed_club().is_some();
        let vacancies = self.vacancies_by(now).into_iter()
            .filter(|v| v.appointed > now)
            .map(|vacancy| {
                let club = &state.clubs[&vacancy.club];
                let target = self.club_reputation(vacancy.club, vacancy.opened);
                let (verdict, score, place) = if vacancy.decided <= now {
                    let (verdict, score, place) = self.verdict(vacancy);
                    (Some(verdict), score, place)
                } else {
                    (None, None, None)
                };
                let (before, cause) = self.went(vacancy.club, vacancy.opened).unzip();
                let takes = jobs::eligible(r, target) && !self.done_with_you(vacancy.club) && (!employed || cause != Some(Cause::Poached));
                VacancyView {
                    vacancy,
                    terms: verdict.filter(|v| *v == Verdict::Offered).and_then(|_| self.terms_offered(vacancy.club)),
                    cause,
                    before: before.flatten(),
                    rivals: if vacancy.decided <= now { self.rivals(vacancy.club, vacancy.opened) } else { Vec::new() },
                    code: club.code.clone(),
                    name: club.name.clone(),
                    division: self.board_standing(vacancy.club, vacancy.opened).map_or(1, |(d, _, _)| d),
                    target: (target * 10.0).round() / 10.0,
                    eligible: takes,
                    applied: state.jobs.applications.iter().any(|a| a.club == vacancy.club && a.opened == vacancy.opened),
                    verdict,
                    score,
                    place,
                    accepted: state.jobs.accepted.iter().any(|a| a.club == vacancy.club && a.opened == vacancy.opened),
                }
            })
            .collect();
        // His career: each spell at a club, with its league record.
        let mut career = Vec::new();
        let opening = state.career_spells();
        let judged = self.judged_by(now, opening.iter().filter_map(|&(_, club)| club).collect());
        for (k, &(from, club)) in opening.iter().enumerate() {
            let Some(club) = club else { continue };
            let to = opening.get(k + 1).map(|&(at, _)| at);
            if from > now {
                continue;
            }
            let mut record = Record::default();
            for (&(_, team), game) in &judged {
                if team == club && game.kickoff >= from && to.is_none_or(|to| game.kickoff < to) && game.kickoff < now {
                    record.games += 1;
                    record.points += game.points;
                    record.expected += game.full;
                }
            }
            let n = record.games.max(1) as f64;
            career.push(SpellView {
                club,
                code: state.clubs[&club].code.clone(),
                from: if k == 0 { self.career_start() } else { from },
                to: to.filter(|&to| to <= now),
                games: record.games,
                points_per_game: (record.points / n * 100.0).round() / 100.0,
                expected_per_game: (record.expected / n * 100.0).round() / 100.0,
            });
        }
        let out_of_work_since = self.out_since();
        Ok(JobsView {
            club: state.managed_at(now),
            out_of_work_since,
            why: self.why_out(),
            notice: self.notice_view(),
            agreed: self.agreed_at(now),
            leaves: self.goes_on(),
            reputation: (r * 10.0).round() / 10.0,
            package: state.managed_at(now).and_then(|club| self.package_view(self.market()?, club)),
            earned: self.earned(),
            career,
            vacancies,
        })
    }

    /// When the career began: its first fixture's season start, or now for a new one.
    /// The kick-off of the manager's first match: his opening club's first fixture that is
    /// not one of the pack's historical opening results (those have no saved match).
    pub(crate) fn first_match(&self) -> Option<SimInstant> {
        let state = self.matchday.as_ref()?;
        self.calendar.iter()
            .filter(|event| match event.kind {
                EventKind::Fixture(f) => f.home == state.managed || f.away == state.managed,
                _ => false,
            })
            .find(|event| !self.results.contains_key(&event.id) || state.played.contains_key(&event.id))
            .map(|event| super::kickoff(event.at))
    }

    pub(super) fn career_start(&self) -> SimInstant {
        self.first_match().unwrap_or(self.now)
    }

    fn open_vacancy(&self, code: &str) -> Result<Vacancy, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let club = state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))
            .ok_or_else(|| WorldError::Job(format!("no club {code}")))?;
        self.vacancies_by(self.now).into_iter().rev()
            .find(|v| v.club == club.id && v.appointed > self.now)
            .ok_or_else(|| WorldError::Job(format!("{} has no vacancy", club.name)))
    }

    /// Whether he can go for a job: he is out of work, or from board model 4 has a club that
    /// another may take him from.
    fn may_move(&self) -> Result<(), WorldError> {
        if self.board_model() < 3 {
            return Err(WorldError::Job("this career has no job market (board model 3)".into()));
        }
        if self.managed_club().is_some() && self.board_model() < 4 {
            return Err(WorldError::Job("you already have a club".into()));
        }
        if self.agreed_at(self.now).is_some() {
            return Err(WorldError::Job("you have already agreed to join a club".into()));
        }
        Ok(())
    }

    /// Apply for the vacancy at the club with `code` (spec 09 §5.23), before its
    /// shortlist is settled.
    pub fn apply_for_job(&mut self, code: &str) -> Result<Vacancy, WorldError> {
        self.may_move()?;
        let vacancy = self.open_vacancy(code)?;
        if self.managed_club().is_some() && self.went(vacancy.club, vacancy.opened).is_some_and(|(_, cause)| cause == Cause::Poached) {
            return Err(WorldError::Job("they lost their manager to another club and won't take another's: they want someone out of work".into()));
        }
        if self.now >= vacancy.decided {
            return Err(WorldError::Job("the shortlist has been settled".into()));
        }
        let target = self.club_reputation(vacancy.club, vacancy.opened);
        if !jobs::eligible(self.reputation_at(self.now), target) {
            return Err(WorldError::Job("your reputation is outside the club's range".into()));
        }
        if self.done_with_you(vacancy.club) {
            return Err(WorldError::Job("you have worked for them before, and it ended badly".into()));
        }
        let state = self.matchday.as_mut().expect("checked");
        if state.jobs.applications.iter().any(|a| a.club == vacancy.club && a.opened == vacancy.opened) {
            return Err(WorldError::Job("you have already applied".into()));
        }
        state.jobs.applications.push(Act { at: self.now, club: vacancy.club, opened: vacancy.opened });
        Ok(vacancy)
    }

    /// Accept the offer of the club with `code`. He takes charge at its appointment, and
    /// leaves any club he has the morning after he says yes (`jobs::leaves`).
    pub fn accept_job(&mut self, code: &str) -> Result<Vacancy, WorldError> {
        self.may_move()?;
        let vacancy = self.open_vacancy(code)?;
        if self.managed_club().is_some() {
            if self.managed_in_play(self.now) {
                return Err(WorldError::Job("finish the match first".into()));
            }
            if jobs::leaves(self.now) >= vacancy.appointed {
                return Err(WorldError::Job("it is too late: they start with someone else in the morning".into()));
            }
        }
        if self.now < vacancy.decided || self.verdict(vacancy).0 != Verdict::Offered {
            return Err(WorldError::Job("the club has not offered you the job".into()));
        }
        let state = self.matchday.as_mut().expect("checked");
        state.jobs.accepted.push(Act { at: self.now, club: vacancy.club, opened: vacancy.opened });
        self.refresh_employment();
        Ok(vacancy)
    }

    /// Where his notice is among those he has handed in, if he has at the club he is at.
    fn notice(&self) -> Option<usize> {
        let state = self.matchday.as_ref()?;
        let (club, since) = (state.managed_at(self.now)?, state.spell_start(self.now));
        state.jobs.notices.iter().position(|notice| notice.club == club && notice.at >= since)
    }

    /// Whether the career started him without a club.
    pub(super) fn starts_out(&self) -> bool {
        self.challenge_rule() == Some(crate::challenge::Kind::Jobless)
    }

    fn boards_first_met(&self) -> Option<SimInstant> {
        super::board::editions(&self.calendar).into_iter().find_map(super::board::first_review)
    }

    /// Since when he has been out of work, if he is and once had a club.
    fn out_since(&self) -> Option<SimInstant> {
        let state = self.matchday.as_ref().filter(|state| state.managed_at(self.now).is_none())?;
        state.spells.iter().rev().find(|(from, club)| club.is_none() && *from <= self.now).map(|(from, _)| *from).filter(|&from| from > BEFORE)
    }

    /// Why he is out of work, if he is (board model 4).
    pub fn why_out(&self) -> Option<Cause> {
        let since = self.out_since()?;
        let club = self.matchday.as_ref()?.managed_at(SimInstant::from_seconds(since.seconds() - 1))?;
        Some(self.went(club, since)?.1)
    }

    pub fn notice_view(&self) -> Option<NoticeView> {
        (self.board_model() >= 4 && self.managed_club().is_some() && self.agreed_at(self.now).is_none())
            .then(|| NoticeView { given: self.notice().is_some(), leaves: self.next_review() })
    }

    /// Hand in his notice, or take it back. He goes when the board next meets, and until
    /// then the side is his.
    pub fn resign(&mut self, going: bool) -> Result<NoticeView, WorldError> {
        if self.board_model() < 4 {
            return Err(WorldError::Job("this career has no managers to take your place (board model 4)".into()));
        }
        let club = self.managed_now()?;
        if self.agreed_at(self.now).is_some() {
            return Err(WorldError::Job("you are already leaving for another club".into()));
        }
        let (at, given) = (self.now, self.notice());
        let state = self.matchday.as_mut().expect("he has a club");
        match (given, going) {
            (None, true) => state.jobs.notices.push(jobs::Notice { at, club }),
            (Some(k), false) => drop(state.jobs.notices.remove(k)),
            (Some(_), true) => return Err(WorldError::Job("you have already handed in your notice".into())),
            (None, false) => return Err(WorldError::Job("you have not handed in your notice".into())),
        }
        Ok(NoticeView { given: going, leaves: self.next_review() })
    }

    /// When he leaves the club he has, if he has agreed to join another.
    pub fn goes_on(&self) -> Option<SimInstant> {
        self.managed_club()?;
        self.agreed_at(self.now)?;
        self.matchday.as_ref()?.spells.iter().map(|&(from, _)| from).find(|&from| from > self.now)
    }

    /// Where an advance stops while the manager is out of work: his appointment, the next
    /// shortlist to be settled, or a week on.
    pub(crate) fn job_stop(&self, from: SimInstant) -> SimInstant {
        let stop = SimInstant::from_seconds(from.seconds() + 7 * DAY).min(self.season_end);
        if let Some((_, appointed)) = self.agreed_at(from) {
            return stop.min(appointed);
        }
        self.vacancies(from, from).into_iter().map(|vacancy| vacancy.decided).fold(stop, SimInstant::min)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{DomainEventKind, Lineup, PersonId, Position, Systems, Until, WorkerCount, v2::career::MatchEngine};

    /// A notice is served at the board's next meeting. Taken back, it leaves nothing behind.
    #[test]
    fn a_notice_is_served_when_the_board_meets() {
        let club = crate::league_clubs("premier-league").unwrap()[0].id;
        let mut world = World::new_league("premier-league", 1, club, MatchEngine::V2).unwrap();
        assert_eq!(world.notice_view(), None);
        assert!(world.resign(true).is_err(), "nobody to take his place");
        world.enable_board(crate::board::MODEL).unwrap();
        Systems::new_career(MatchEngine::V2).enable(&mut world).unwrap();
        assert!(world.resign(false).is_err(), "nothing to take back");
        let notice = world.resign(true).unwrap();
        let leaves = notice.leaves.unwrap();
        assert!(notice.given && leaves > world.now() && super::super::board::board_monday(leaves) == leaves);
        assert!(world.resign(true).is_err(), "one notice is enough");
        assert_eq!(world.resign(false).unwrap(), NoticeView { given: false, ..notice });
        assert!(world.matchday().unwrap().jobs.is_empty());
        world.resign(true).unwrap();
        while world.managed_club().is_some() {
            assert!(world.now() < leaves);
            let sheet = world.matchday_view().unwrap().filter(|view| view.at_deadline && !view.sheet_submitted);
            if let Some((fixture, lineup)) = sheet.and_then(|view| Some((view.next_fixture?.id, view.lineup?))) {
                world.submit_lineup(fixture, lineup).unwrap();
            }
            world.advance(Until::NextStop, WorkerCount::ONE).unwrap();
        }
        assert_eq!((world.now(), world.why_out()), (leaves, Some(Cause::Resigned)));
        let jobs = world.jobs().unwrap();
        assert_eq!((jobs.out_of_work_since, jobs.notice, jobs.vacancies.len()), (Some(leaves), None, 0));
        assert!(world.done_with_you(club) && world.resign(true).is_err());
    }

    /// The weakest side the manager can name: his worst fit keeper and ten worst fit
    /// outfielders, nobody on the bench.
    fn worst_side(world: &World) -> Option<(crate::EventId, Lineup)> {
        let view = world.matchday_view().unwrap()?;
        let fixture = view.next_fixture.as_ref()?;
        if !view.at_deadline || view.sheet_submitted {
            return None;
        }
        let mut fit: Vec<_> = view.players.iter()
            .filter(|p| p.injury.is_none() && p.suspension.is_none())
            .collect();
        fit.sort_by_key(|p| (p.estimate, p.id));
        let keeper = fit.iter().find(|p| p.position == Position::Goalkeeper)?.id;
        let mut starters: Vec<PersonId> = fit.iter()
            .filter(|p| p.position != Position::Goalkeeper)
            .take(10)
            .map(|p| p.id)
            .collect();
        starters.push(keeper);
        Some((fixture.id, Lineup { starters, bench: Vec::new() }))
    }

    /// Board model 3 in the English world, at the weakest Premier League club. The
    /// manager picks the staff's side (`SABOTAGE=1`: his worst) until the board sacks
    /// him at a Monday review, where the advance stops; out of work the career moves on
    /// a week at a time, he applies for every vacancy in his range, accepts the first
    /// offer and takes charge at its appointment. Checks that his clubs replay from the
    /// results and his acceptances alone and that his old club's later matches were its
    /// staff's, and reports how long he was out of work (spec 09: a median within 18
    /// months). `BOARD=3` plays the older market, `CUPS=1` adds the cups and Europe. `N` seeds from `SEED` (default 1), `SEASONS` to be sacked in (default 2).
    #[test]
    #[ignore = "plays seasons of the English world; run in release"]
    fn diag_human_employment() {
        let env = |key: &str, default: u64| std::env::var(key).ok().and_then(|v| v.parse().ok()).unwrap_or(default);
        let (seeds, seasons, sabotage) = (env("N", 1), env("SEASONS", 2), env("SABOTAGE", 0) == 1);
        let england = crate::league::ImportedWorld::england().unwrap();
        let managed = *england.divisions[0].strengths.iter()
            .min_by(|a, b| a.1.total_cmp(b.1).then(a.0.cmp(b.0)))
            .unwrap().0;
        let mut out_of_work = Vec::new();
        let mut never = 0;
        let mut offers = (0, 0);
        for seed in env("SEED", 1)..env("SEED", 1) + seeds {
            let mut world = World::new_league(crate::league::ENGLAND, seed, managed, MatchEngine::V2).unwrap();
            let cups = env("CUPS", 0) == 1;
            let model = env("BOARD", u64::from(if cups { crate::board::CUPS_MODEL } else { crate::board::MODEL })) as u8;
            world.enable_board(model).unwrap();
            Systems { cups, europe: cups, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
            assert_eq!(world.board_model(), model);
            let mut sacked = None;
            let mut warnings = Vec::new();
            let mut ended = 0;
            while ended < seasons {
                if world.season_ended() {
                    ended += 1;
                    if ended == seasons {
                        break;
                    }
                }
                if sabotage {
                    if let Some((fixture, lineup)) = worst_side(&world) {
                        world.submit_lineup(fixture, lineup).unwrap();
                    }
                } else if let Some(view) = world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    world.submit_lineup(fixture.id, lineup).unwrap();
                }
                let report = world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
                for event in &report.events {
                    if let DomainEventKind::BoardWarning { club, band } = event.kind {
                        assert_eq!(club, managed);
                        assert!(band >= crate::board::Band::UnderPressure);
                        warnings.push(band);
                        println!("seed {seed}: {} board mood {}", day(event.at), band.label());
                    }
                }
                if let Some(event) = report.events.iter().find(|e| matches!(e.kind, DomainEventKind::ManagerSacked { .. })) {
                    assert_eq!(event.kind, DomainEventKind::ManagerSacked { club: managed });
                    assert_eq!(report.now, event.at, "the advance stops at the review");
                    sacked = Some(event.at);
                    break;
                }
            }
            let Some(sacked) = sacked else {
                println!("seed {seed}: not sacked in {seasons} seasons");
                continue;
            };
            let state = world.matchday().unwrap();
            assert_eq!(world.managed_club(), None);
            assert!(state.plan.is_none());
            assert!(world.matchday_view().unwrap().is_none());
            assert!(matches!(world.set_workload(crate::training::Workload::Light), Err(WorldError::Unemployed)));
            let change = world.managers.as_ref().unwrap().changes[&managed][0];
            assert_eq!(change.sacked, sacked);
            // He was warned at least once, unless a run of defeats took the board from
            // above the threshold to a sacking in one week.
            if warnings.is_empty() {
                println!("seed {seed}: sacked without a warning");
            }
            assert!(change.games > crate::board::HONEYMOON);
            println!(
                "seed {seed}: sacked {} after {} games at confidence {:.0}, reputation {:.1}",
                day(sacked), change.games, change.confidence, world.reputation_at(sacked)
            );
            // Out of work: apply for everything in range, accept the first offer.
            let mut joined = None;
            let mut seen = std::collections::BTreeSet::new();
            for _ in 0..env("STOPS", 120) {
                let jobs = world.jobs().unwrap();
                for v in &jobs.vacancies {
                    if let Some(verdict) = v.verdict
                        && seen.insert((v.vacancy.club, v.vacancy.opened))
                    {
                        println!(
                            "  {} {} target {:.0} rep {:.0} score {:.2} place {:?}: {verdict:?}",
                            day(v.vacancy.decided), v.code, v.target, jobs.reputation, v.score.unwrap_or(0.0), v.place
                        );
                    }
                }
                // `HOLD=1`: he turns every offer down, to count them by how long he is out.
                if env("HOLD", 0) == 0
                    && let Some(offer) = jobs.vacancies.iter().find(|v| v.verdict == Some(Verdict::Offered))
                {
                    let vacancy = world.accept_job(&offer.code.clone()).unwrap();
                    assert_eq!(world.managed_club(), None, "he takes charge at the appointment");
                    joined = Some(vacancy);
                    break;
                }
                for v in jobs.vacancies.iter().filter(|v| v.verdict.is_none() && v.eligible && !v.applied) {
                    world.apply_for_job(&v.code).unwrap();
                }
                let before = world.now();
                let report = world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
                let published = report.events.iter().any(|e| matches!(e.kind, DomainEventKind::SeasonScheduled { .. }));
                assert!(world.now() > before || published);
            }
            let Some(vacancy) = joined else {
                never += 1;
                offers.0 += seen.len();
                println!("seed {seed}: no offer in 120 weeks");
                continue;
            };
            let days = (vacancy.appointed.seconds() - sacked.seconds()) / 86_400;
            out_of_work.push(days);
            println!("seed {seed}: joins {} on {}, {days} days out of work", state_code(&world, vacancy.club), day(vacancy.appointed));
            // The advance stops at the appointment (and at any stop before it, such as a
            // playoff stage); he manages the new club from then.
            while world.now() < vacancy.appointed {
                world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
            }
            assert_eq!(world.now(), vacancy.appointed);
            assert_eq!(world.managed_club(), Some(vacancy.club));
            assert_eq!(world.matchday_view().unwrap().expect("a club again").club, vacancy.club);
            // On until his new club has played twice under him (an appointment after its
            // last league match waits for next season's).
            let played_under = |world: &World| world.calendar.iter().filter(|event| match event.kind {
                EventKind::Fixture(f) => (f.home == vacancy.club || f.away == vacancy.club)
                    && event.at > vacancy.appointed
                    && world.results.contains_key(&event.id),
                _ => false,
            }).count();
            for _ in 0..80 {
                // Or until the job ends: a club relegated into the pool after he agreed to
                // join ends it at the season's end.
                if played_under(&world) >= 2 || world.managed_club() != Some(vacancy.club) {
                    break;
                }
                if let Some(view) = world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    world.submit_lineup(fixture.id, lineup).unwrap();
                }
                world.advance(Until::FullTime, WorkerCount::ONE).unwrap();
            }
            let state = world.matchday().unwrap();
            let sheets_there = state.lineups.iter().filter(|(id, sheet)| {
                state.played.contains_key(id) && state.managed_at(sheet.at) == Some(vacancy.club)
            }).count();
            let managed_there = state.played.keys().filter(|id| {
                world.calendar.iter().find(|e| e.id == **id).is_some_and(|event| match event.kind {
                    EventKind::Fixture(f) => (f.home == vacancy.club || f.away == vacancy.club)
                        && state.managed_at(super::super::kickoff(event.at)) == Some(vacancy.club),
                    _ => false,
                })
            }).count();
            if managed_there == 0 {
                println!("seed {seed}: the job at {} ended before a match", state_code(&world, vacancy.club));
            } else {
                assert_eq!(sheets_there, managed_there, "he picked every side at his new club");
            }
            // His old club's matches after the sacking were picked by its staff.
            let mut staff_picked = 0;
            for event in world.calendar.iter().filter(|e| e.at > sacked && e.at <= world.now()) {
                if let EventKind::Fixture(f) = event.kind
                    && (f.home == managed || f.away == managed)
                    && ![f.home, f.away].contains(&vacancy.club)
                {
                    assert!(!state.lineups.contains_key(&event.id));
                    staff_picked += usize::from(state.played.contains_key(&event.id));
                }
            }
            assert!(staff_picked > 0);
            // Replayed from scratch, as on load: the same clubs, and the checks pass.
            let spells = state.spells.clone();
            world.managers = None;
            let history = world.history();
            world.review_boards_until(world.now(), &history).unwrap();
            assert_eq!(world.matchday().unwrap().spells, spells);
            world.check().unwrap();
            if let Some(live) = world.managers.as_ref().unwrap().live.as_ref() {
                live.market.check().unwrap();
                // The market and the jobs page put the same name to you.
                let you = live.market.people[0].reputation(world.now());
                assert!((you - world.reputation_at(world.now())).abs() < 1e-9, "{you}");
            }
            offers.0 += seen.len();
            offers.1 += 1;
        }
        println!("{} shortlists settled while he was out of work, {} of them with an offer he took", offers.0, offers.1);
        out_of_work.sort_unstable();
        println!(
            "{} re-employed, {never} not within 120 weeks; days out of work {:?} (median {:?})",
            out_of_work.len(), out_of_work, out_of_work.get(out_of_work.len() / 2)
        );
    }

    fn state_code(world: &World, team: TeamId) -> String {
        world.matchday().unwrap().clubs[&team].code.clone()
    }

    fn day(at: SimInstant) -> String {
        at.to_string().chars().take(10).collect()
    }
}
