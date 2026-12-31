use std::hash::{Hash, Hasher};
use std::{
    collections::{BTreeMap, BTreeSet, VecDeque},
    str::FromStr,
};

use chrono::{Datelike, NaiveDate};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use xxhash_rust::xxh3::Xxh3;

use crate::{
    FixtureView, Lineup, MatchdayState, MatchdayView, PersonId, PlayedFixture, Player, Position,
    RNG_ALGORITHM_ID,
    RuleError, RuleId, RuleKind, RulePayload, RuleRow, RuleSet, STUB_COMPETITION, SimInstant,
    SubmittedLineup, Substitution,
    calendar,
    condition::{History, Readiness},
    engine::{HALF_SECONDS, MATCH_SECONDS, STOPS, live_condition, minute},
    league::{ImportedLeague, derbies},
    matchday::{
        Laws, MatchReport, PausedView, PlayerAttributes, PlayerMatchView, PlayerView, Replay,
        ResultView,
        SeasonLine, Shot, InjuryView, MatchInjuryView, ShotView, StaffShape, SubstitutionView,
    },
    medical::Injury,
    report::summarise,
    rng::WorldRng,
    schedule::{self, Requirements, ScheduleReport},
    v2::{
        self, Plan, SetPiece, Takers,
        brief::{self, Brief},
        career::MatchEngine,
        feed::MatchFeed,
        matchup::{self, Usual},
    },
};

const RULE_EVENT_BASE: u64 = 1 << 62;

fn book_members<'a>(
    squad: &'a [(&'a Player, bool, v2::PlayerInput)],
) -> Vec<v2::book::Member<'a>> {
    squad
        .iter()
        .map(|(player, injured, input)| v2::book::Member {
            id: player.id,
            name: &player.name,
            position: player.position,
            skills: input.skills,
            left_footed: input.left_footed,
            injured: *injured,
        })
        .collect()
}
/// Domain-event IDs for published fixture lists, by edition year.
const SCHEDULE_EVENT_BASE: u64 = 1 << 61;
/// Report ids of the manager's sackings: the base plus the review's second.
const SACKING_EVENT_BASE: u64 = 1 << 60;
const WARNING_EVENT_BASE: u64 = SACKING_EVENT_BASE + (1 << 40);
const COST_EVENT_BASE: u64 = SACKING_EVENT_BASE + (2 << 40);
const CASE_EVENT_BASE: u64 = SACKING_EVENT_BASE + (4 << 40);
const SALE_EVENT_BASE: u64 = SACKING_EVENT_BASE + (3 << 40);
/// Event IDs of a generated season start at year × this.
pub(crate) const SEASON_EVENT_SPACING: u64 = 1_000_000;
const KICKOFF_TO_RESULT: i64 = 2 * 60 * 60;
const SHEET_BEFORE_KICKOFF: i64 = 75 * 60;

#[derive(Clone, Copy, Debug, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
pub struct EventId(pub u64);

#[derive(Clone, Copy, Debug, Default, Deserialize, Eq, Ord, PartialEq, PartialOrd, Serialize)]
#[serde(transparent)]
pub struct TeamId(pub u64);

impl TeamId {
    /// No club: a free agent's.
    pub const NONE: TeamId = TeamId(0);
    /// A club from abroad has its number in data/uefa/ and this: no club of a world does.
    const GUESTS: u64 = 1_000_000;

    /// The id in a career of a club that data/uefa/ knows by `club`.
    pub fn guest(club: TeamId) -> Self {
        Self(Self::GUESTS + club.0)
    }

    /// Whether this is a club from abroad, which is in a career only while it plays one of
    /// its clubs (`World::european`). It is never in `MatchdayState::clubs`.
    pub fn is_guest(self) -> bool {
        self.0 >= Self::GUESTS
    }

    /// Its number in data/uefa/, which is a home club's own id.
    pub fn in_europe(self) -> Self {
        if self.is_guest() { Self(self.0 - Self::GUESTS) } else { self }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Fixture {
    pub home: TeamId,
    pub away: TeamId,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum EventKind {
    RuleEffective(RuleId),
    MonthBoundary,
    SeasonEnd,
    RegistrationDeadline,
    Fixture(Fixture),
}

impl EventKind {
    fn phase(self) -> u8 {
        match self {
            Self::RuleEffective(_) => 0,
            Self::MonthBoundary | Self::SeasonEnd => 1,
            Self::RegistrationDeadline => 2,
            Self::Fixture(_) => 5,
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct ScheduledEvent {
    pub id: EventId,
    pub at: SimInstant,
    pub kind: EventKind,
}

impl ScheduledEvent {
    pub(crate) fn at_kickoff(id: EventId, start: SimInstant, fixture: Fixture) -> Self {
        Self {
            id,
            at: SimInstant::from_seconds(start.seconds() + KICKOFF_TO_RESULT),
            kind: EventKind::Fixture(fixture),
        }
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct Score {
    pub home: u8,
    pub away: u8,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct FixtureResult {
    pub score: Score,
    pub laws: RuleId,
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum Until {
    Instant(SimInstant),
    NextStop,
    SeasonEnd,
    FullTime,
}

#[derive(Clone, Copy, Debug)]
pub struct WorkerCount(usize);

impl WorkerCount {
    pub const ONE: Self = Self(1);

    /// One for each of the machine's cores. The workers never change a result.
    pub fn all() -> Self {
        Self(std::thread::available_parallelism().map_or(1, |count| count.get().min(64)))
    }

    /// The number of tasks to run side by side for `tasks` of them, and the workers left
    /// to each.
    pub(crate) fn split(self, tasks: usize) -> (usize, Self) {
        let side_by_side = self.0.min(tasks).max(1);
        (side_by_side, Self((self.0 / side_by_side).max(1)))
    }

    /// Workers for one advance, taken from those left idle by an earlier one if there are
    /// any: fresh threads would have to work out again what the engine keeps between
    /// matches. Careers side by side get their own.
    fn pool(self) -> Result<Workers, rayon::ThreadPoolBuildError> {
        let idle = {
            let mut idle = IDLE_WORKERS.lock().unwrap_or_else(|e| e.into_inner());
            idle.iter().position(|(count, _)| *count == self.0).map(|found| idle.swap_remove(found).1)
        };
        let pool = match idle {
            Some(pool) => pool,
            None => rayon::ThreadPoolBuilder::new().num_threads(self.0).build()?,
        };
        Ok(Workers { count: self.0, pool: Some(pool) })
    }
}

static IDLE_WORKERS: std::sync::Mutex<Vec<(usize, rayon::ThreadPool)>> = std::sync::Mutex::new(Vec::new());

/// A pool on loan from `IDLE_WORKERS`, given back when the advance is over.
struct Workers {
    count: usize,
    pool: Option<rayon::ThreadPool>,
}

impl std::ops::Deref for Workers {
    type Target = rayon::ThreadPool;

    fn deref(&self) -> &rayon::ThreadPool {
        self.pool.as_ref().expect("kept until dropped")
    }
}

impl Drop for Workers {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            IDLE_WORKERS.lock().unwrap_or_else(|e| e.into_inner()).push((self.count, pool));
        }
    }
}

impl std::fmt::Display for WorkerCount {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        self.0.fmt(f)
    }
}

impl FromStr for WorkerCount {
    type Err = &'static str;

    fn from_str(value: &str) -> Result<Self, Self::Err> {
        value
            .parse::<usize>()
            .ok()
            .filter(|count| (1..=64).contains(count))
            .map(Self)
            .ok_or("worker count must be an integer between 1 and 64")
    }
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub enum DomainEventKind {
    RuleEffective(RuleId),
    MonthBoundary,
    SeasonEnded,
    /// The next season's fixtures were generated and published (spec 08 §6.5).
    SeasonScheduled { edition: u16, report: ScheduleReport },
    RegistrationClosed { transfer_rule: RuleId },
    FixturePlayed(FixtureResult),
    /// The manager is out of work (board model 3): his board sacked him, or he resigned
    /// (`World::why_out`).
    ManagerSacked { club: TeamId },
    /// The board's mood at his club fell to under pressure or crisis (board model 3).
    BoardWarning { club: TeamId, band: crate::board::Band },
    /// His league notified a squad-cost order on his club, or decided his challenge to
    /// one (finance plan step F8; `Books::cases`).
    CostOrder { club: TeamId, decided: bool },
    /// The tribunal ruled on an appeal the manager filed (`World::cases`).
    AppealRuling { club: TeamId, case: u32 },
    /// His club's owner is selling it (owners model 1; `World::owners`).
    ClubSale { club: TeamId, news: SaleNews },
}

#[derive(Clone, Copy, Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct DomainEvent {
    pub id: EventId,
    pub at: SimInstant,
    pub kind: DomainEventKind,
}

#[derive(Debug, Deserialize, Eq, PartialEq, Serialize)]
pub struct AdvanceReport {
    pub from: SimInstant,
    pub now: SimInstant,
    pub events: Vec<DomainEvent>,
    pub completed_fixtures: usize,
    pub season_ended: bool,
    /// The managed fixture, if the advance stopped with it paused at a stop.
    #[serde(default, alias = "halftime", skip_serializing_if = "Option::is_none")]
    pub paused: Option<EventId>,
}

impl AdvanceReport {
    pub fn fixtures_played(&self) -> usize {
        self.events
            .iter()
            .filter(|event| matches!(event.kind, DomainEventKind::FixturePlayed(_)))
            .count()
    }
}

#[derive(Debug, thiserror::Error)]
pub enum WorldError {
    #[error("this career has no training model (it was created before it, or with --no-training)")]
    NoTraining,
    #[error("{0}")]
    InvalidTalk(String),
    #[error("{0}")]
    InvalidOffer(String),
    #[error("no club with code {0} in this career")]
    UnknownClub(String),
    #[error("no crowds: the grounds of these clubs are not listed, or that season has not been drawn up")]
    NoCrowds,
    #[error("the calendar must finish with one season boundary")]
    MissingSeasonEnd,
    #[error("duplicate calendar event {0:?}")]
    DuplicateEvent(EventId),
    #[error("event {0:?} has an invalid fixture or result")]
    InvalidFixture(EventId),
    #[error("this match was played on an earlier version of the engine and cannot be replayed")]
    ReplayChanged(EventId),
    #[error("the saved clock is later than the season boundary")]
    ClockAfterSeason,
    #[error("cannot advance backwards from {now} to {target}")]
    AdvanceBackwards { now: SimInstant, target: SimInstant },
    #[error(transparent)]
    Rule(#[from] RuleError),
    #[error("could not start fixture workers: {0}")]
    Workers(#[from] rayon::ThreadPoolBuildError),
    #[error("this career has no playable squad")]
    NoMatchday,
    #[error("this fixture is not the managed club’s next match")]
    WrongFixture,
    #[error("submit the team sheet before advancing beyond the deadline")]
    TeamSheetRequired,
    #[error("the team-sheet deadline has passed")]
    TeamSheetClosed,
    #[error("{0}")]
    InvalidLineup(String),
    #[error("invalid plan: {0}")]
    InvalidPlan(String),
    #[error("invalid set-piece takers: {0}")]
    InvalidTakers(String),
    #[error("substitutions can be made while the managed match is paused")]
    NotPaused,
    #[error("resume the managed match to its next stop or to full time first")]
    ResumeToFullTime,
    #[error("{0}")]
    InvalidSubstitution(String),
    #[error("invalid league calendar: {0}")]
    InvalidLeague(String),
    #[error("cannot seed players: {0}")]
    InvalidSeed(String),
    #[error("this challenge needs {0}")]
    Challenge(&'static str),
    #[error("invalid case file: {0}")]
    InvalidCase(String),
    #[error("you are out of work: find a club with `jobs` first")]
    Unemployed,
    #[error("{0}")]
    Job(String),
    #[error("finance: {0}")]
    Finance(String),
}

#[derive(Debug)]
pub struct World {
    seed: u64,
    rng: WorldRng,
    now: SimInstant,
    season_end: SimInstant,
    calendar: Vec<ScheduledEvent>,
    rules: RuleSet,
    results: BTreeMap<EventId, FixtureResult>,
    matchday: Option<MatchdayState>,
    /// Weekly development's working state, rebuilt on load (`develop`).
    progress: Option<Box<develop::Progress>>,
    /// The managers each club has had under the sackings rule, rebuilt on load (`board`).
    managers: Option<Box<board::Managers>>,
    /// What the clubs make of the idea families under the ideas rule, replayed from the
    /// saved matches (`ideas`).
    ideas: Option<Box<ideas::Spread>>,
    /// The clubs' books under the finance rule, rebuilt on load from their saved commands
    /// (`finance`).
    finance: Option<Box<crate::finance::books::Books>>,
    /// Who took each club over, kept beside the books because the boards' reviews are
    /// replayed on load before the books are there (`owners`).
    seats: crate::finance::takeover::Seats,
    /// What each club has built, which its players' growth reads while a career is loaded.
    facilities: crate::finance::works::Facilities,
    /// The history last built, with its players' training tracks, reused while the world
    /// it was built from is unchanged (`history`).
    history: HistoryCache,
    /// The clubs' standings in pay and quality, as last worked out (`wages`).
    standings: wages::StandingsCache,
    /// The seasons of ticket sales worked out so far under the tickets rule (`tickets`).
    ticket_sales: tickets::SalesCache,
    /// The seasons of Europe worked out so far under the Europe rule (`european`).
    europe: european::Seasons,
    /// The matches the briefs have replayed (`film`).
    films: std::sync::Mutex<BTreeMap<EventId, std::sync::Arc<Film>>>,
    /// Whether advances play ahead past the team-sheet stops (`play_through`), and what
    /// the last one left played.
    through: bool,
    ahead: Option<Ahead>,
    /// How far the running advance has posted the books: every London day before this
    /// instant's (`finance_until`).
    posted: SimInstant,
}

/// Matches played before their turn (`World::played_ahead`), by event.
type Early = BTreeMap<EventId, (DomainEvent, Option<PlayedFixture>)>;

/// Matches an advance played past its stop, for the next one to take in.
#[derive(Debug)]
struct Ahead {
    /// What they were played from (`World::ahead_inputs`).
    inputs: u64,
    played: Early,
    /// The managed club's match among them, and the sheet it was played with.
    managed: Option<(EventId, Lineup)>,
}

/// The shots each side conceded in a match: the route, its xG and where to see it.
type Film = Option<[Vec<(brief::Route, f64, brief::Evidence)>; 2]>;

type HistoryCache = std::sync::Mutex<Option<std::sync::Arc<History>>>;

mod board;
mod cases;
pub use cases::{AppealReceipt, CaseEvent, CaseInput, CasePoints, Decision};
mod develop;
mod discipline;
mod morale;
mod registration;
pub use registration::{PapersRow, RegisteredRow, RegistrationView};
mod squads;
mod contracts;
mod negotiate;
mod training;
mod wages;
mod playoffs;
mod divisions;
mod cup;
mod approve;
pub use approve::MODEL as SPENDING_MODEL;
pub use regulate::{CostView, Lateness, MODEL as REGULATION_MODEL};
pub use market::TransferRow;
pub use news::{Fact, NewsAsk, NewsRow, Streak};
mod press;
pub use press::{PressAnswer, PressQuestion, PressReceipt, PressView, Subject as PressSubject};
pub use fans::{ClubFans, FansRow, FansView, MoodRow, ProtestRow, Survey};
pub use crowds::{ClubCrowds, ClubCrowdsView, Crowd, CrowdsView, Gate};
pub use editions::{Edition, EditionRow, EditionsView};
pub use profile::{Percentile, ProfileView, SeasonStanding};
pub use awards::{AwardFigures, AwardsView, Honour, MonthAwards, Named, NamedManager, PressRow, SeasonAwards, WeekTeam};
pub use sponsors::{SponsorOffer, SponsorRow, SponsorsView};
pub use staff::{CandidateRow, HireReceipt, StaffRow, StaffView};
pub use youth::{YouthRow, YouthView};
pub use owners::{OwnerRow, OwnersView, SaleNews, SaleRow, SoldRow};
pub use scouting::{Difference, NextLook, Prospect, ScoutOpinion, ScoutReport, ScoutRow};
pub use clauses::InterestRow;
pub use loans::{LoanRow, LoanTargetRow};
pub use agreed::{AgreedRow, EndingRow};
pub use dealings::{ApproachRow, BidReceipt, BidRow, DealingsView, ListingRow, TargetRow};
mod finance;
mod sponsors;
mod regulate;
mod market;
mod scouting;
mod staff;
mod packages;
mod youth;
mod owners;
mod ideas;
mod tickets;
mod facilities;
mod cups;
mod european;
pub use cups::{CupClub, CupHonour, CupRoundView, CupTieView, CupView};
pub use european::lists::{EuropeList, EuropePlace};
pub use european::view::{EuropeClub, EuropeCompetition, EuropeMatch, EuropeMoney, EuropePayment, EuropeRound, EuropeRow, EuropeTie, EuropeView};
pub use facilities::{CategoryChange, FacilitiesView, GroundRow, SiteRow, StandOffer, StandRow, WorksRow};
pub use tickets::{TicketOutlook, TicketsView};
pub use ideas::{IdeaChange, IdeaRow, IdeaStanding, IdeasView};
mod awards;
mod crowds;
mod fans;
mod news;
mod challenge;
pub use challenge::ChallengeView;
mod profile;
mod editions;
mod almanac;
mod health;
mod faces;
pub use faces::{Face, Watched};
pub use health::{Check, Football, Health, HealthYear, Market as HealthMarket, Money as HealthMoney};
pub use almanac::{AlmanacYear, ClubHistory, ClubLine, ClubSeason, DivisionYear, EuropeanFinal, Leader, Milestone, PlayerHistory, PlayerSeason, Record, Reign, Whereabouts};
mod abroad;
mod agreed;
mod loans;
mod dealings;
mod clauses;
mod fifa;
pub use finance::{MODEL as FINANCE_MODEL, england_synthetic as england_synthetic_pack, synthetic_pack};
mod forecast;
pub use forecast::{ClubBudget, Scenario as CashScenario};
mod jobs;
pub use jobs::{JobsView, NoticeView, SpellView, Vacancy, VacancyView};
mod managers;
pub use managers::{DugoutRow, ManagerRow, ManagerSpell, ManagersView, RivalView};
pub use training::{PlannedDay, PlayerLoad, TrainingReport};
pub use board::{Aim as EuropeanAim, BoardView, Change as ManagerChange, EuropeAim, ManagerName};
pub use contracts::{ContractRow, ContractsView, FreeAgentRow};
pub use negotiate::{OfferReceipt, OfferRow, OfferStatus};
pub use morale::{MoraleView, TalkReceipt};

/// The M4 systems a new career opts into. Careers without them play as before.
#[derive(Clone, Copy, Debug, Default)]
pub struct Systems {
    /// Weekly player development (spec 04 §5.4).
    pub development: bool,
    /// Cards on the record and suspensions from them (`crate::discipline`).
    pub discipline: bool,
    /// The staff's microcycle and the daily load model (`crate::training`).
    pub training: bool,
    /// Confidence's bounded effect on execution (`crate::morale::exec_shift`). It
    /// plays under rules revision 17, which follows discipline's 16, so it needs
    /// discipline.
    pub morale: bool,
    /// Owners sack managers (`crate::board`): AI clubs' under board model 2, and
    /// the human manager too from model 3, who is then out of work (`crate::jobs`).
    pub sackings: bool,
    /// Contracts: wages and expiry (`crate::contract`; M4, opt-in for now).
    pub contracts: bool,
    /// Academies of named boys (`crate::youth`; M7, opt-in), which need contracts and
    /// development.
    pub youth: bool,
    /// Tactical ideas that clubs take up, answer and drop (`crate::ideas`; M6, opt-in for
    /// now). They play under rules revision 19, so they need discipline and morale.
    pub ideas: bool,
    /// The country's domestic cup, and the EFL Cup in England (`crate::cups`; M8, opt-in).
    pub cups: bool,
    /// UEFA's competitions for the country's clubs (`crate::europe`; M8, opt-in), which
    /// need the cups.
    pub europe: bool,
    /// What the career sets out to do (`crate::challenge`; M9, opt-in). It is installed last,
    /// by `World::enable_challenge`, because two of them ask for a market or a cup.
    pub challenge: Option<crate::challenge::Kind>,
}

impl Systems {
    /// The systems a new career starts with. Cards and suspensions and the training
    /// load model are part of every v2 career; v1 careers keep the M1 model. Development
    /// stays opt-in until squads can renew.
    pub fn new_career(engine: crate::v2::career::MatchEngine) -> Self {
        let v2 = engine == crate::v2::career::MatchEngine::V2;
        Self { development: false, discipline: v2, training: v2, morale: v2, sackings: v2, contracts: false, youth: false, ideas: false, cups: false, europe: false, challenge: None }
    }

    /// Switch the systems on in a career that has not played a match.
    pub fn enable(self, world: &mut World) -> Result<(), WorldError> {
        if self.development {
            world.enable_development()?;
        }
        if self.discipline {
            world.enable_discipline()?;
        }
        if self.training {
            world.enable_training()?;
        }
        if self.morale {
            world.enable_morale()?;
        }
        if self.sackings {
            world.enable_board(if self.cups { crate::board::CUPS_MODEL } else { crate::board::MODEL })?;
        }
        if self.contracts {
            world.enable_contracts()?;
        }
        if self.youth {
            world.enable_youth()?;
        }
        if self.ideas {
            world.enable_ideas()?;
        }
        // Only new English v2 careers get these rules.
        world.enable_fa_cup()?;
        world.enable_english_rule(RulePayload::Environment { model: 1 })?;
        if self.cups {
            world.enable_cups()?;
        }
        if self.europe {
            world.enable_europe()?;
        }
        Ok(())
    }
}
pub use develop::MODEL as DEVELOPMENT_MODEL;

impl World {
    fn enable_english_rule(&mut self, payload: RulePayload) -> Result<(), WorldError> {
        if self.rules.rows().iter().any(|row| row.payload.kind() == payload.kind()) {
            return Ok(());
        }
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let english = crate::league::league_of(&state.clubs).is_ok_and(|pack| pack == crate::league::ENGLAND);
        let v2 = state.engines.get(&season_of(self.now)).copied().unwrap_or_default()
            == MatchEngine::V2;
        if !english || !v2 {
            return Ok(());
        }
        self.enable_rule(payload)
    }

    /// Give a career a competition rule from now on, before its first match.
    fn enable_rule(&mut self, payload: RulePayload) -> Result<(), WorldError> {
        if self.matchday.as_ref().is_some_and(|state| !state.played.is_empty()) {
            return Err(WorldError::InvalidSeed("English competition rules must be set before the first match".into()));
        }
        let id = RuleId(self.rules.rows().iter().map(|r| r.id.0).max().unwrap_or(0) + 1);
        let mut rows = self.rules.rows().to_vec();
        rows.push(RuleRow {
            id,
            competition: None,
            effective_from: self.now,
            effective_to: None,
            public_at: self.now,
            payload,
        });
        self.rules = RuleSet::new(rows).map_err(|e| WorldError::InvalidSeed(e.to_string()))?;
        Ok(())
    }

    pub fn new_stub(seed: u64) -> Self {
        Self::new_test_season(seed, false)
    }

    pub fn new_matchday(seed: u64) -> Self {
        Self::new_test_season(seed, true)
    }

    /// A career at the managed club with its league on `engine` (PLAN §2). Later seasons
    /// keep the engine of the season before.
    pub fn new_premier_league(
        seed: u64,
        managed: TeamId,
        engine: MatchEngine,
    ) -> Result<Self, WorldError> {
        Self::new_league(crate::PREMIER_LEAGUE, seed, managed, engine)
    }

    pub fn new_league(
        pack: &str,
        seed: u64,
        managed: TeamId,
        engine: MatchEngine,
    ) -> Result<Self, WorldError> {
        // A world of one league, or a national world's divisions and pool.
        let (divisions, pool, pool_strengths) = if crate::league::is_world(pack) {
            let world = crate::league::ImportedWorld::for_pack(pack)?;
            (world.divisions, world.pool, world.pool_strengths)
        } else {
            (vec![ImportedLeague::for_pack(pack)?], BTreeMap::new(), BTreeMap::new())
        };
        let mut clubs = pool;
        let mut strengths = pool_strengths;
        let mut fixtures = Vec::new();
        let mut source = None;
        for division in divisions {
            strengths.extend(division.squad_strengths());
            source.get_or_insert(division.source);
            clubs.extend(division.clubs);
            fixtures.extend(division.fixtures);
        }
        let source = source.expect("a world has a division");
        let start = source.start_instant()?;
        let playable = fixtures.iter().any(|(event, _): &(ScheduledEvent, _)| match event.kind {
            EventKind::Fixture(f) => f.home == managed || f.away == managed,
            _ => false,
        });
        if !playable {
            return Err(WorldError::InvalidLeague(
                format!("select a club in {pack}"),
            ));
        }
        let mut rules = Self::legacy_rules();
        rules[0].payload = Self::senior_match_laws();
        let mut results = BTreeMap::new();
        let mut calendar = Vec::new();
        for (event, score) in fixtures {
            if let Some(score) = score {
                results.insert(
                    event.id,
                    FixtureResult {
                        score,
                        laws: rules[0].id,
                    },
                );
            }
            calendar.push(event);
        }
        for (index, (at, kind)) in Self::season_boundaries().enumerate() {
            calendar.push(ScheduledEvent {
                id: EventId(index as u64 + 1),
                at,
                kind,
            });
        }
        let mut state =
            MatchdayState::generated(
                start,
                seed,
                managed,
                clubs,
                Some(source),
                &strengths,
            );
        if engine == MatchEngine::V2 {
            state.engines.insert(season_of(start), MatchEngine::V2);
        }
        Self::restore(seed, start, calendar, rules, results, Some(state))
    }

    fn senior_match_laws() -> RulePayload {
        RulePayload::LawsOfGame {
            named_substitutes: 9,
            substitutions: 5,
            substitution_windows: 3,
        }
    }

    fn month_boundaries() -> impl Iterator<Item = SimInstant> {
        [(2026, 10..=12), (2027, 1..=6)]
            .into_iter()
            .flat_map(|(year, months)| months.map(move |month| london_time(year, month, 1, 0)))
    }

    fn season_boundaries() -> impl Iterator<Item = (SimInstant, EventKind)> {
        Self::month_boundaries()
            .map(|at| (at, EventKind::MonthBoundary))
            .chain([(london_time(2027, 7, 1, 0), EventKind::SeasonEnd)])
    }

    fn new_test_season(seed: u64, has_matchday: bool) -> Self {
        let mut calendar = Vec::new();
        let mut push = |at, kind| {
            calendar.push(ScheduledEvent {
                id: EventId(calendar.len() as u64 + 1),
                at,
                kind,
            });
        };

        let rounds = [
            ((2026, 9, 12), [(1, 4), (2, 3)]),
            ((2026, 10, 17), [(3, 1), (4, 2)]),
            ((2026, 12, 12), [(1, 2), (3, 4)]),
            ((2027, 1, 1), [(4, 1), (3, 2)]),
            ((2027, 4, 10), [(1, 3), (2, 4)]),
            ((2027, 5, 29), [(2, 1), (4, 3)]),
        ];
        for ((year, month, day), fixtures) in rounds {
            for (home, away) in fixtures {
                push(
                    london_time(year, month, day, 17),
                    EventKind::Fixture(Fixture {
                        home: TeamId(home),
                        away: TeamId(away),
                    }),
                );
            }
        }
        for at in Self::month_boundaries() {
            push(at, EventKind::MonthBoundary);
        }
        push(london_time(2027, 1, 1, 17), EventKind::RegistrationDeadline);
        push(london_time(2027, 7, 1, 0), EventKind::SeasonEnd);

        let mut rules = Self::legacy_rules();
        if has_matchday {
            rules[0].payload = Self::senior_match_laws();
        }
        let effective_from = london_time(2027, 1, 1, 17);
        let public_at = london_time(2026, 10, 1, 0);
        rules.extend([
            RuleRow {
                id: RuleId(3),
                competition: Some(STUB_COMPETITION),
                effective_from,
                effective_to: None,
                public_at,
                payload: Self::senior_match_laws(),
            },
            RuleRow {
                id: RuleId(4),
                competition: None,
                effective_from,
                effective_to: None,
                public_at,
                payload: RulePayload::TransferRegulations { clearance_days: 5 },
            },
        ]);
        let start = london_time(2026, 9, 9, 0);
        let matchday = has_matchday.then(|| MatchdayState::new(start, seed));
        Self::restore(seed, start, calendar, rules, BTreeMap::new(), matchday)
            .expect("the built-in test season is valid")
    }

    pub fn legacy_rules() -> Vec<RuleRow> {
        [
            RulePayload::LawsOfGame {
                named_substitutes: 7,
                substitutions: 3,
                substitution_windows: 3,
            },
            RulePayload::TransferRegulations { clearance_days: 7 },
        ]
        .into_iter()
        .enumerate()
        .map(|(index, payload)| RuleRow {
            id: RuleId(index as u64 + 1),
            competition: None,
            effective_from: SimInstant::from_seconds(0),
            effective_to: None,
            public_at: SimInstant::from_seconds(0),
            payload,
        })
        .collect()
    }

    pub fn restore(
        seed: u64,
        now: SimInstant,
        calendar: Vec<ScheduledEvent>,
        rules: Vec<RuleRow>,
        results: BTreeMap<EventId, FixtureResult>,
        matchday: Option<MatchdayState>,
    ) -> Result<Self, WorldError> {
        Self::restore_sold(seed, now, calendar, rules, results, matchday, BTreeMap::new(), Default::default())
    }

    /// `restore` for a career whose clubs have changed hands: `seats` from its saved
    /// commands (`takeover::seats`), which the boards' replay reads, and what clubs have built
    /// (`works::Facilities::read`), which their players' growth does.
    #[allow(clippy::too_many_arguments)]
    pub fn restore_sold(
        seed: u64,
        now: SimInstant,
        mut calendar: Vec<ScheduledEvent>,
        rules: Vec<RuleRow>,
        results: BTreeMap<EventId, FixtureResult>,
        matchday: Option<MatchdayState>,
        seats: crate::finance::takeover::Seats,
        facilities: crate::finance::works::Facilities,
    ) -> Result<Self, WorldError> {
        let rules = RuleSet::new(rules)?;
        let built = rules.rows().iter().find_map(|row| match row.payload {
            RulePayload::Facilities { model } => Some(model),
            _ => None,
        });
        let facilities = built.map_or_else(Default::default, |model| facilities.of_model(model));
        if let Some(event) = calendar.iter().find(|event| event.id.0 >= RULE_EVENT_BASE) {
            return Err(WorldError::DuplicateEvent(event.id));
        }
        // A case may have decisions beyond the seasons published so far: `publish_season`
        // brings them in with theirs.
        let published = calendar.iter().filter(|event| event.kind == EventKind::SeasonEnd).map(|event| event.at).max();
        calendar.extend(rules.rows().iter().map(rule_event).filter(|event| published.is_none_or(|end| event.at <= end)));
        calendar.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        let Some(last) = calendar
            .last()
            .filter(|event| event.kind == EventKind::SeasonEnd)
        else {
            return Err(WorldError::MissingSeasonEnd);
        };
        let season_end = last.at;
        if now > season_end {
            return Err(WorldError::ClockAfterSeason);
        }

        let mut ids = BTreeSet::new();
        for event in &calendar {
            if !ids.insert(event.id) {
                return Err(WorldError::DuplicateEvent(event.id));
            }
            let result = results.get(&event.id);
            match event.kind {
                EventKind::Fixture(fixture) => {
                    let laws_at = if matchday.is_some() {
                        kickoff(event.at)
                    } else {
                        event.at
                    };
                    let laws = rules.at(
                        RuleKind::LawsOfGame,
                        Some(STUB_COMPETITION),
                        laws_at,
                        laws_at,
                    )?;
                    if fixture.home == fixture.away
                        || result.is_some() != (event.at <= now)
                        || result.is_some_and(|result| result.laws != laws.id)
                    {
                        return Err(WorldError::InvalidFixture(event.id));
                    }
                }
                EventKind::RegistrationDeadline => {
                    rules.at(
                        RuleKind::TransferRegulations,
                        Some(STUB_COMPETITION),
                        event.at,
                        event.at,
                    )?;
                }
                _ if result.is_some() => return Err(WorldError::InvalidFixture(event.id)),
                _ => {}
            }
        }
        if let Some(id) = results.keys().find(|id| !ids.contains(id)) {
            return Err(WorldError::InvalidFixture(*id));
        }
        let world = Self {
            seed,
            rng: WorldRng::new(seed),
            now,
            season_end,
            calendar,
            results,
            rules,
            matchday,
            progress: None,
            managers: None,
            ideas: None,
            finance: None,
            seats,
            facilities,
            history: HistoryCache::default(),
            standings: Default::default(),
            ticket_sales: Default::default(),
            europe: Default::default(),
            films: Default::default(),
            through: false,
            ahead: None,
            posted: SimInstant::from_seconds(0),
        };
        let mut world = world;
        if world.europe_rule().is_some() {
            world.meet_guests();
        }
        world.validate_editions()?;
        world.validate_cases(&world.rules)?;
        // Under board model 3 the manager's clubs come from the board's replay, so his
        // sheets are checked after it.
        let employment = world.board_model() >= 3;
        if !employment {
            world.validate_matchday()?;
        }
        world.replay_development()?;
        if world.board_rule().is_some() {
            let history = world.history();
            world.review_boards_until(world.now, &history)?;
        }
        world.review_ideas_until(world.now);
        if employment {
            world.validate_matchday()?;
        }
        Ok(world)
    }

    /// Re-run the load-time checks on this world (lineups, substitutions, shots).
    pub fn check(&self) -> Result<(), WorldError> {
        self.validate_matchday()
    }

    pub fn seed(&self) -> u64 {
        self.seed
    }

    pub fn now(&self) -> SimInstant {
        self.now
    }

    /// Today's date in London, as the books date it.
    pub fn today(&self) -> chrono::NaiveDate {
        self.now.to_london().date()
    }

    pub fn calendar(&self) -> &[ScheduledEvent] {
        &self.calendar
    }

    pub fn completed_fixtures(&self) -> usize {
        self.results.len()
    }

    pub fn results(&self) -> &BTreeMap<EventId, FixtureResult> {
        &self.results
    }

    pub fn rules(&self) -> &RuleSet {
        &self.rules
    }

    pub fn season_ended(&self) -> bool {
        self.now == self.season_end
    }

    fn current_edition(&self) -> &[ScheduledEvent] {
        // The last row closes the current edition. A completed save still shows
        // its final table until the manager starts the next season.
        let first = self.calendar[..self.calendar.len() - 1]
            .iter()
            .rposition(|event| event.kind == EventKind::SeasonEnd)
            .map_or(0, |index| index + 1);
        &self.calendar[first..]
    }

    fn schedule_next_season(&mut self) -> Result<AdvanceReport, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let year = self.season_end.to_london().year();
        let edition = u16::try_from(year)
            .map_err(|_| WorldError::InvalidLeague("edition year out of range".into()))?;
        let previous: Vec<_> = self.current_edition()
            .iter()
            .filter_map(|event| match event.kind {
                EventKind::Fixture(fixture) => Some((kickoff(event.at), fixture.home, fixture.away)),
                _ => None,
            })
            .collect();
        let clubs: Vec<_> = state.clubs.keys().copied().collect();
        let index: BTreeMap<_, _> = clubs.iter().copied().zip(0..).collect();
        let indices = |pairs: Vec<(TeamId, TeamId)>| {
            pairs.into_iter().map(|(a, b)| (index[&a], index[&b])).collect()
        };
        let count = 2 * (clubs.len() - 1);
        let pack = crate::league::league_of(&state.clubs)?;
        if crate::league::is_world(pack) {
            let report = self.schedule_divisions(pack, year, edition)?;
            // The cups' first rounds are drawn as the season turns.
            self.publish_cups(self.now, 0)?;
            self.publish_europe(self.now)?;
            return Ok(report);
        }
        let rounds = if pack == crate::PREMIER_LEAGUE {
            calendar::rounds(year, count)
        } else {
            calendar::domestic_rounds(year, count)
        }.map_err(WorldError::InvalidLeague)?;
        let shared = crate::league::shared_venues(&state.clubs);
        let partners = calendar::partners(&previous, &shared);
        let requirements = Requirements {
            teams: clubs.len(),
            partners: indices(partners),
            derbies: indices(derbies(&state.clubs)),
            festive: rounds.iter().enumerate()
                .filter_map(|(i, round)| round.festive().then_some(i))
                .collect(),
        };
        let (pairings, report) = schedule::generate(&self.rng, edition.into(), &requirements)
            .map_err(|e| WorldError::InvalidLeague(e.to_string()))?;
        let times = calendar::kickoffs(&self.rng, edition.into(), &rounds, &pairings, clubs.len());
        let mut fixtures = Vec::new();
        for (pairs, times) in pairings.iter().zip(times) {
            for (&(home, away), at) in pairs.iter().zip(times) {
                fixtures.push((at, clubs[home], clubs[away]));
            }
        }
        calendar::verify(&fixtures, &clubs.iter().copied().collect()).map_err(WorldError::InvalidLeague)?;
        let base = u64::from(edition) * SEASON_EVENT_SPACING;
        let mut added = Vec::new();
        for (i, (at, home, away)) in fixtures.into_iter().enumerate() {
            added.push(ScheduledEvent::at_kickoff(
                EventId(base + 100 + i as u64),
                calendar::instant(at),
                Fixture { home, away },
            ));
        }
        Ok(self.publish_season(year, edition, added, report))
    }

    /// Publish a new season's fixtures with its month boundaries and season end, keeping
    /// the engine of the season just finished.
    fn publish_season(
        &mut self,
        year: i32,
        edition: u16,
        mut added: Vec<ScheduledEvent>,
        report: crate::schedule::ScheduleReport,
    ) -> AdvanceReport {
        let base = u64::from(edition) * SEASON_EVENT_SPACING;
        for month in 1..=12 {
            if month == 7 {
                continue; // July 1 is the season boundary.
            }
            added.push(ScheduledEvent {
                id: EventId(base + u64::from(month)),
                at: london_time(year + i32::from(month < 7), month, 1, 0),
                kind: EventKind::MonthBoundary,
            });
        }
        let turned = std::mem::replace(&mut self.season_end, london_time(year + 1, 7, 1, 0));
        added.extend(self.rules.rows().iter().map(rule_event).filter(|event| event.at > turned && event.at <= self.season_end));
        // The new season keeps the engine of the one just finished (PLAN §2: one engine
        // per competition-season; no silent switch at rollover).
        let state = self.matchday.as_mut().expect("checked above");
        if let Some(&engine) = state.engines.get(&edition.saturating_sub(1)) {
            state.engines.insert(edition, engine);
        }
        added.push(ScheduledEvent {
            id: EventId(base),
            at: self.season_end,
            kind: EventKind::SeasonEnd,
        });
        added.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        self.calendar.extend(added);
        self.apply_division_clauses();
        // A club that drops out of the world leaves its manager out of work.
        self.refresh_employment();
        AdvanceReport {
            from: self.now,
            now: self.now,
            events: vec![DomainEvent {
                id: EventId(SCHEDULE_EVENT_BASE + u64::from(edition)),
                at: self.now,
                kind: DomainEventKind::SeasonScheduled { edition, report },
            }],
            completed_fixtures: self.completed_fixtures(),
            season_ended: false,
            paused: None,
        }
    }

    pub fn matchday(&self) -> Option<&MatchdayState> {
        self.matchday.as_ref()
    }

    /// This season's fixtures of the club the manager had at each kick-off (his club now
    /// for those to come).
    fn managed_fixtures(&self) -> impl DoubleEndedIterator<Item = (&ScheduledEvent, Fixture)> {
        self.current_edition().iter().filter_map(|event| {
            let managed = self.matchday.as_ref()?.managed_at(kickoff(event.at))?;
            match event.kind {
                EventKind::Fixture(fixture) if [fixture.home, fixture.away].contains(&managed) => {
                    Some((event, fixture))
                }
                _ => None,
            }
        })
    }

    /// Whether a managed match has kicked off by `at` and not yet finished.
    fn managed_in_play(&self, at: SimInstant) -> bool {
        self.managed_fixtures().any(|(event, _)| kickoff(event.at) <= at && at < event.at)
    }

    /// How far the clubs' business may go by `at`: to the kick-off of the first match still
    /// under way. A deal struck while a match is played waits for its end, so that both its
    /// sides are those that kicked off, wherever an advance stops. Italy's Sunday matches at
    /// half past twelve are under way when deadline day's last round comes at noon in London.
    fn settled_to(&self, at: SimInstant) -> SimInstant {
        let next = self.calendar.partition_point(|event| event.at <= at);
        self.calendar[next..].iter()
            .take_while(|event| kickoff(event.at) < at)
            .find(|event| matches!(event.kind, EventKind::Fixture(_)))
            .map_or(at, |event| kickoff(event.at))
    }

    /// Where the clubs' business stands at `from`, the last advance's end: `settled_to`, or
    /// `from` in a save whose last advance still did the deals made since.
    fn dealt_to(&self, from: SimInstant) -> SimInstant {
        let settled = self.settled_to(from);
        let done = |at: SimInstant| at > settled && at <= from && clauses::is_round(at);
        let dealt = self.matchday.as_ref().is_some_and(|state| {
            state.moves.iter().any(|change| done(change.at)) || state.contracts.iter().any(|contract| done(contract.signed))
        });
        if dealt { from } else { settled }
    }

    /// The engine that plays this fixture's season.
    pub fn engine(&self, event: &ScheduledEvent) -> MatchEngine {
        let season = season_of(kickoff(event.at));
        self.matchday
            .as_ref()
            .and_then(|state| state.engines.get(&season).copied())
            .unwrap_or_default()
    }

    pub(crate) fn laws(&self, event: &ScheduledEvent) -> Result<Laws, WorldError> {
        let at = kickoff(event.at);
        let laws = self
            .rules
            .at(RuleKind::LawsOfGame, Some(STUB_COMPETITION), at, at)?;
        match laws.payload {
            RulePayload::LawsOfGame {
                named_substitutes,
                substitutions,
                substitution_windows,
            } => Ok(Laws {
                named: usize::from(named_substitutes),
                substitutions: usize::from(substitutions),
                windows: usize::from(substitution_windows),
                cards: self.discipline().is_some_and(|(from, _)| from <= at),
                loads: self.training().is_some_and(|(from, _)| from <= at),
                confidence: self.morale_rule().is_some_and(|(from, _)| from <= at),
                environment: matches!(
                    self.rules.at(RuleKind::Environment, None, at, at).map(|row| row.payload),
                    Ok(RulePayload::Environment { model: 1 })
                ),
                ideas: match event.kind {
                    EventKind::Fixture(fixture) => self.readied([fixture.home, fixture.away]),
                    _ => None,
                },
                managers: match event.kind {
                    EventKind::Fixture(fixture) => {
                        [fixture.home, fixture.away].map(|team| self.manager_key(team, at))
                    }
                    _ => [0, 0],
                },
                knockout: self.knockout_of(event),
                managed: self.matchday.as_ref().and_then(|state| state.managed_at(at)),
            }),
            _ => unreachable!("only match laws were requested"),
        }
    }

    pub(crate) fn rng(&self) -> &WorldRng {
        &self.rng
    }

    /// The tie a playoff fixture settles (M4a D3, spec 08 §3.3): the eliminators and the
    /// semi-finals' second legs are decided on the day, the second legs on aggregate, and
    /// the final at a neutral venue. A first leg plays 90 minutes. `None` for a league
    /// match.
    pub(crate) fn knockout_of(&self, event: &ScheduledEvent) -> Option<crate::v2::Knockout> {
        let EventKind::Fixture(fixture) = event.kind else { return None };
        if let Some((round, _)) = crate::league::cup_stage(event.id) {
            // FA Cup ties are single matches; the semi-finals and the final at Wembley.
            return Some(crate::v2::Knockout { decide: true, carry: [0, 0], neutral: round >= 4, ..Default::default() });
        }
        if let Some(night) = crate::europe::Night::of(event.id) {
            use crate::europe::Round;
            let second = night.decides() && night.round != Round::Final;
            return (night.round != Round::League).then(|| crate::v2::Knockout {
                decide: night.decides(),
                carry: if second { self.first_leg(EventId(event.id.0 - 1), fixture) } else { [0, 0] },
                neutral: night.round == Round::Final,
                aggregate: second,
                ..Default::default()
            });
        }
        if let Some((place, round)) = self.cup_round(event.id) {
            let second = place.leg == 1;
            return Some(crate::v2::Knockout {
                decide: usize::from(place.leg) + 1 == round.legs.len(),
                carry: if second { self.first_leg(EventId(event.id.0 - 1), fixture) } else { [0, 0] },
                neutral: round.neutral,
                level: round.level,
                aggregate: second,
            });
        }
        let tie = |decide, carry, neutral| crate::v2::Knockout { decide, carry, neutral, ..Default::default() };
        if let Some((_, leg)) = crate::league::barrage_of(event.id) {
            return Some(match leg {
                0 => tie(false, [0, 0], false),
                _ => tie(true, self.first_leg(EventId(event.id.0 - 1), fixture), false),
            });
        }
        if let Some((rule, tier, stage)) = self.declared_tie(event.id) {
            use crate::competitions::Leg;
            let carry = match rule.leg {
                Leg::Second(first) => self.first_leg(EventId(event.id.0 - u64::from(stage - first)), fixture),
                _ => [0, 0],
            };
            let level = rule.equal.filter(|_| self.finished_level(event, tier, fixture)).unwrap_or(rule.level);
            return Some(crate::v2::Knockout { level, ..tie(rule.leg != Leg::First, carry, rule.neutral) });
        }
        let (tier, stage) = crate::league::playoff_of(event.id)?;
        // The Championship: one-leg eliminators (0, 1), first legs (2, 3), second legs
        // (4, 5), the final (6). League One: first legs (0, 1), second legs (2, 3), the
        // final (4).
        let leg = match (tier, stage) {
            (2, 0 | 1) => 0,
            (2, 2 | 3) | (3, 0 | 1) => 1,
            (2, 4 | 5) | (3, 2 | 3) => 2,
            _ => 3,
        };
        Some(match leg {
            0 => tie(true, [0, 0], false),
            1 => tie(false, [0, 0], false),
            // The first leg is two stages back.
            2 => tie(true, self.first_leg(EventId(event.id.0 - 2), fixture), false),
            _ => tie(true, [0, 0], true),
        })
    }

    /// The declared tie of a playoff or playout fixture, its division and its stage, in
    /// countries that declare their brackets.
    fn declared_tie(&self, id: EventId) -> Option<(&'static crate::competitions::Tie, u8, u8)> {
        let (playoff, playout) = (crate::league::playoff_of(id), crate::league::playout_of(id));
        let (tier, stage) = playoff.or(playout)?;
        let clubs = &self.matchday.as_ref()?.clubs;
        let format = crate::league::format_of(crate::league::league_of(clubs).ok()?, clubs)?;
        let rule = format.tiers.get(usize::from(tier) - 1)?;
        let ties = if playoff.is_some() { rule.bracket } else { rule.playouts };
        Some((ties.get(usize::from(stage))?, tier, stage))
    }

    /// Whether the two clubs of an end-of-season tie finished division `tier` that season
    /// level on points, by the table of the day.
    fn finished_level(&self, tie: &ScheduledEvent, tier: u8, clubs: Fixture) -> bool {
        let block = |id: EventId| id.0 / SEASON_EVENT_SPACING;
        let games: Vec<_> = self.calendar.iter()
            .filter(|e| block(e.id) == block(tie.id) && crate::league::division_of(e.id) == Some(tier))
            .filter_map(|e| match e.kind {
                EventKind::Fixture(fixture) => Some((fixture, self.results.get(&e.id)?.score)),
                _ => None,
            })
            .collect();
        let entrants: BTreeSet<TeamId> = games.iter().flat_map(|(f, _)| [f.home, f.away]).collect();
        let at = kickoff(tie.at);
        let table = self.settle_table(entrants, games, season_of(at), at).unwrap_or_default();
        let points = |team| table.iter().find(|row| row.team == team).map(|row| row.points);
        points(clubs.home).is_some() && points(clubs.home) == points(clubs.away)
    }

    /// The name of a fixture's round when it is not a league match.
    pub fn round_of(&self, id: EventId) -> Option<&'static str> {
        self.declared_tie(id).map(|(tie, ..)| tie.name)
            .or_else(|| crate::europe::Night::of(id).map(crate::europe::Night::title))
            .or_else(|| self.cup_round(id).map(|(_, round)| round.title)).or_else(|| crate::league::competition_of(id))
    }

    /// Who was hurt in a finished match, how long the medical staff thought he would be out,
    /// in days, and with what.
    fn diagnosed_in(&self, id: EventId) -> Vec<(PersonId, u16, &'static str)> {
        let played = self.matchday.as_ref().and_then(|state| state.played.get(&id)).filter(|p| !p.injuries.is_empty());
        let Some((played, event)) = played.zip(self.calendar.iter().find(|e| e.id == id)) else { return Vec::new() };
        let history = self.history();
        played.injuries.iter()
            .map(|injury| (injury.person, history.diagnosis(kickoff(event.at), injury, &self.rng)[1] as u16, injury.kind.label()))
            .collect()
    }

    /// The first leg's goals, from the view of the second leg's home side.
    fn first_leg(&self, first: EventId, second: Fixture) -> [u8; 2] {
        let leg = self.calendar.iter().find(|e| e.id == first).and_then(|e| match e.kind {
            EventKind::Fixture(leg) => Some(leg),
            _ => None,
        });
        match (leg, self.results.get(&first)) {
            (Some(leg), Some(result)) if leg.home == second.away => [result.score.away, result.score.home],
            (Some(_), Some(result)) => [result.score.home, result.score.away],
            _ => [0, 0],
        }
    }

    /// Every simulated appearance so far, in kick-off order. Kept between calls: a
    /// rebuild would give the same answers, but runs every player's training track from
    /// pre-season again.
    pub(crate) fn history(&self) -> std::sync::Arc<History> {
        let inputs = self.history_inputs();
        let mut cache = self.history.lock().unwrap_or_else(|e| e.into_inner());
        match cache.as_ref().filter(|history| history.built_from == inputs) {
            Some(history) => history.clone(),
            None => {
                let history = self.rebuild_history(cache.take().and_then(std::sync::Arc::into_inner));
                let history = std::sync::Arc::new(history);
                *cache = Some(history.clone());
                history
            }
        }
    }

    /// `history`, to record more matches into (`keep_history` gives it back).
    pub(crate) fn take_history(&self) -> History {
        let inputs = self.history_inputs();
        let cached = self.history.lock().unwrap_or_else(|e| e.into_inner()).take();
        match cached.and_then(std::sync::Arc::into_inner) {
            Some(history) if history.built_from == inputs => history,
            earlier => self.rebuild_history(earlier),
        }
    }

    /// The history built afresh, keeping what `earlier` had worked out that still holds.
    pub(crate) fn rebuild_history(&self, earlier: Option<History>) -> History {
        // The matches it recorded are these, unless some have been played since.
        let Some(mut earlier) = earlier else { return self.history_before(None) };
        if earlier.built_of != self.history_matches() {
            let mut history = self.history_before(None);
            history.adopt(earlier);
            return history;
        }
        let mut history = self.history_unplayed();
        history.inherit(&mut earlier);
        self.stamp(&mut history);
        history.adopt(earlier);
        history
    }

    /// Keep a history that has recorded every match played. If the world has changed in
    /// anything else since it was built (a man signed for July is a new player, though no
    /// squad has changed), its stamps say so, and whoever asks next has it rebuilt from
    /// this one: started afresh, every player's training runs again from his first day.
    pub(crate) fn keep_history(&self, mut history: History) {
        if history.built_without == self.history_inputs_but_played() {
            self.stamp(&mut history);
        }
        *self.history.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(history));
    }

    /// `finance_until`, for whoever holds the history: posting may ask for it too (what a
    /// squad is worth), and finds it kept.
    pub(crate) fn finance_with(&mut self, at: SimInstant, history: &mut History) -> Result<(), WorldError> {
        if self.finance.is_none() || at <= self.posted {
            return self.finance_until(at);
        }
        // It goes in as it is: its stamps say whether it needs rebuilding first.
        let lent = std::mem::replace(history, History::new(None));
        *self.history.lock().unwrap_or_else(|e| e.into_inner()) = Some(std::sync::Arc::new(lent));
        let posted = self.finance_until(at);
        let back = self.history.lock().unwrap_or_else(|e| e.into_inner()).take();
        *history = back.and_then(std::sync::Arc::into_inner).unwrap_or_else(|| self.rebuild_history(None));
        posted
    }

    /// Note what `history` was built from.
    fn stamp(&self, history: &mut History) {
        history.built_without = self.history_inputs_but_played();
        history.built_of = self.history_matches();
        history.built_from = self.history_inputs();
    }

    /// A fingerprint of everything `history_before` reads.
    fn history_inputs(&self) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        (self.history_inputs_but_played(), self.history_matches()).hash(&mut hasher);
        hasher.finish()
    }

    /// A fingerprint of the matches played.
    fn history_matches(&self) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        if let Some(state) = &self.matchday {
            for id in state.played.keys() {
                id.0.hash(&mut hasher);
            }
        }
        hasher.finish()
    }

    fn history_inputs_but_played(&self) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        let h = &mut hasher;
        self.rules.rows().len().hash(h);
        for event in &self.calendar {
            (event.id.0, event.at.seconds()).hash(h);
            match event.kind {
                EventKind::Fixture(fixture) => (fixture.home.0, fixture.away.0).hash(h),
                EventKind::SeasonEnd => 1_u8.hash(h),
                _ => 0_u8.hash(h),
            }
        }
        let Some(state) = &self.matchday else {
            return hasher.finish();
        };
        for player in state.players.values() {
            (player.id.0, player.team.0, player.origin().0).hash(h);
            player.joined.map(|joined| joined.at.seconds()).hash(h);
            let simulated = player.seeded.as_ref().and_then(|seeded| seeded.simulated.as_ref());
            simulated.map(|hidden| (hidden.susceptibility.to_bits(), hidden.age.map(f64::to_bits))).hash(h);
        }
        for change in &state.moves {
            (change.person.0, change.at.seconds(), change.from.0, change.to.0).hash(h);
        }
        for (club, set) in state.workloads_by_club() {
            club.0.hash(h);
            for (from, workload) in set {
                (from.seconds(), workload as u8).hash(h);
            }
        }
        for hire in &state.staff {
            (hire.team.0, hire.post, hire.person, hire.from.seconds(), hire.until.seconds()).hash(h);
        }
        hasher.finish()
    }

    /// The appearances of every fixture that finished before `before` (all of them for
    /// `None`): what a fixture finishing at `before` was simulated with.
    fn history_before(&self, before: Option<SimInstant>) -> History {
        let mut history = self.history_unplayed();
        if let Some(state) = &self.matchday {
            let due = self
                .calendar
                .iter()
                .take_while(|event| before.is_none_or(|before| event.at < before));
            for event in due {
                if let Some(played) = state.played.get(&event.id) {
                    history.record(kickoff(event.at), played, &self.rng);
                }
            }
        }
        if before.is_none() {
            self.stamp(&mut history);
        }
        history
    }

    /// A history with everything but the matches.
    fn history_unplayed(&self) -> History {
        // Europe's qualifying starts before the leagues, for the clubs in it alone.
        let is_match = |event: &ScheduledEvent| matches!(event.kind, EventKind::Fixture(_));
        let opens = |event: &ScheduledEvent| is_match(event) && crate::europe::Night::of(event.id).is_none();
        let season_start = self
            .calendar
            .iter()
            .find(|event| opens(event))
            .map(|event| kickoff(event.at));
        let openings = self.calendar.split(|event| event.kind == EventKind::SeasonEnd)
            .skip(1)
            .filter_map(|edition| edition.iter().find(|e| opens(e)))
            .map(|event| kickoff(event.at))
            .collect();
        let mut history = History::new(season_start).with_preseasons(openings);
        let europe = self.europe_rule().is_some();
        if europe {
            let ends = self.calendar.iter().filter(|event| event.kind == EventKind::SeasonEnd).map(|event| event.at);
            let count = ends.clone().count();
            history = history.with_turns(ends.take(count.saturating_sub(1)).collect());
        }
        if let Some(state) = &self.matchday {
            history = history.with_joined(state.players.values()
                .filter_map(|player| Some((player.id, player.joined?.at)))
                .collect());
        }
        if let (Some(state), Some((_, model))) = (&self.matchday, self.training()) {
            let mut loads = crate::condition::Loads { model, ..Default::default() };
            for event in &self.calendar {
                if let EventKind::Fixture(fixture) = event.kind {
                    for team in [fixture.home, fixture.away].into_iter().filter(|team| !team.is_guest()) {
                        loads.schedule.entry(team).or_default().push(kickoff(event.at));
                    }
                }
            }
            if europe {
                loads.early = self.early_starts();
            }
            loads.workloads = state.workloads_by_club();
            loads.care = self.care_by_club();
            if self.fa_cup_rule().is_some() || self.cups_rule().is_some() {
                loads.season_ends = self.calendar.split(|event| event.kind == EventKind::SeasonEnd)
                    .filter_map(|edition| edition.iter()
                        .filter(|e| matches!(e.kind, EventKind::Fixture(_)) && crate::league::division_of(e.id).is_some())
                        .map(|e| kickoff(e.at))
                        .max())
                    .collect();
            }
            loads.teams = state.players.values().map(|player| (player.id, player.team)).collect();
            loads.spells = club_spells(state);
            if model >= 3 {
                let (since, _) = self.training().expect("matched above");
                loads.since = Some(since);
                loads.people = state.players.values().map(|player| {
                    let susceptibility = player.seeded.as_ref()
                        .and_then(|s| s.simulated.as_ref())
                        .map_or_else(
                            || crate::hidden::susceptibility(self.seed, player.id),
                            |hidden| hidden.susceptibility,
                        );
                    (player.id, (susceptibility, self.start_age(player)))
                }).collect();
            }
            history = history.with_loads(loads);
        }
        if let (Some(state), Some((_, model))) = (&self.matchday, self.discipline())
            && model >= 2
        {
            if let Some(cup) = self.national_cup() {
                history = history.with_competitions(self.competitions(cup));
            }
            history = history.with_bans_following(club_spells(state).into_iter()
                .filter(|(person, _)| state.moves.iter().any(|change| change.person == *person))
                .collect());
        }
        history
    }

    /// Players of these teams who are out injured for a kick-off at `at`, as the clubs
    /// know it at `known`: only injuries that have already happened count. In an injury
    /// crisis the staff rush back the players closest to returning so that a goalkeeper
    /// and 13 outfielders are available (M1 has no academy to call on).
    fn injured(
        &self,
        state: &MatchdayState,
        teams: &[TeamId],
        at: SimInstant,
        known: SimInstant,
        history: &History,
    ) -> BTreeSet<PersonId> {
        let mut injured = BTreeSet::new();
        // A side from abroad comes with whoever is fit: its squad is only those.
        for &team in teams.iter().filter(|team| !team.is_guest()) {
            let mut out: Vec<(SimInstant, PersonId, bool)> = state
                .players
                .values()
                .filter(|player| player.team == team)
                .filter_map(|player| {
                    let until = history
                        .spells(player.id, known.max(at), &self.rng)
                        .iter()
                        .filter(|spell| spell.from <= known && spell.covers(at))
                        .map(|spell| spell.until)
                        .max()?;
                    Some((until, player.id, player.position == Position::Goalkeeper))
                })
                .collect();
            // Suspended players are out too, and the last to be released in a crisis.
            if self.discipline().is_some() {
                let banned = history.suspended(team, at);
                out.retain(|entry| !banned.contains_key(&entry.1));
                out.extend(banned.keys().filter_map(|id| state.players.get(id)).map(|player| {
                    (SimInstant::from_seconds(i64::MAX), player.id, player.position == Position::Goalkeeper)
                }));
            }
            // Nor may a player on loan face his own club, nor one the squad list leaves out.
            let mut barred = self.barred(state, team, teams, at);
            barred.extend(self.off_list(state, team, at));
            out.retain(|entry| !barred.contains(&entry.1));
            out.extend(barred.iter().filter_map(|id| state.players.get(id)).map(|player| {
                (SimInstant::from_seconds(i64::MAX), player.id, player.position == Position::Goalkeeper)
            }));
            out.sort_unstable();
            for (keeper, needed) in [(true, CRISIS_KEEPERS), (false, CRISIS_OUTFIELD)] {
                let squad = state
                    .players
                    .values()
                    .filter(|player| {
                        player.team == team
                            && (player.position == Position::Goalkeeper) == keeper
                    })
                    .count();
                let unfit = out.iter().filter(|entry| entry.2 == keeper).count();
                let mut short = needed.saturating_sub(squad - unfit);
                out.retain(|entry| {
                    if short > 0 && entry.2 == keeper {
                        short -= 1;
                        false
                    } else {
                        true
                    }
                });
            }
            injured.extend(out.into_iter().map(|(_, id, _)| id));
        }
        injured
    }

    /// Whether the managed club's sheet for this fixture is still valid at `known`.
    fn sheet_ready(&self, event: &ScheduledEvent, known: SimInstant, history: &History) -> bool {
        let Some(state) = &self.matchday else {
            return false;
        };
        let Some(sheet) = state.lineups.get(&event.id) else {
            return false;
        };
        let Some(managed) = state.managed_at(kickoff(event.at)) else {
            return false;
        };
        let injured = self.injured(state, &[managed], kickoff(event.at), known, history);
        !sheet
            .lineup
            .starters
            .iter()
            .chain(&sheet.lineup.bench)
            .any(|id| injured.contains(id) || state.players[id].team != managed)
    }

    /// The assistant's sheet for the managed club's match, on what `readiness` and
    /// `injured` say.
    #[allow(clippy::too_many_arguments)]
    fn suggestion(
        &self,
        state: &MatchdayState,
        club: TeamId,
        event: &ScheduledEvent,
        fixture: Fixture,
        readiness: &BTreeMap<PersonId, Readiness>,
        injured: &BTreeSet<PersonId>,
        history: &History,
    ) -> Result<Lineup, WorldError> {
        let laws = self.laws(event)?;
        // On v2 the assistant picks for the manager's shape, or the club's own until the
        // manager sets one (as the AI picks for it). They pick under the rules revision the
        // match will kick off under.
        let shape = match (self.engine(event), state.plan) {
            (MatchEngine::V2, plan) => StaffShape::Slots(
                plan.map_or_else(
                    || v2::career::house_formation(&self.rng, club),
                    |plan| plan.formation,
                ),
                v2::career::kick_off_rules([fixture.home, fixture.away], laws),
            ),
            _ => StaffShape::Units(crate::matchday::M1_SHAPE),
        };
        state.suggested_lineup(
            club, laws.named, readiness, &history.last_starters(club), injured, shape, &self.rng,
        )
    }

    fn readiness(
        &self,
        state: &MatchdayState,
        teams: &[TeamId],
        at: SimInstant,
        history: &History,
    ) -> BTreeMap<PersonId, Readiness> {
        state
            .players
            .values()
            .filter(|player| teams.contains(&player.team))
            .map(|player| (player.id, if player.team.is_guest() {
                crate::guests::ready()
            } else {
                history.readiness(player.id, player.team, at, &self.rng)
            }))
            .collect()
    }

    /// Each player's confidence shift at kick-off on his readiness (the morale rule).
    fn add_confidence(
        &self,
        readiness: &mut BTreeMap<PersonId, Readiness>,
        state: &MatchdayState,
        teams: &[TeamId],
        at: SimInstant,
        history: &History,
    ) {
        // Nobody follows what a side from abroad does elsewhere.
        let ours: Vec<TeamId> = teams.iter().copied().filter(|team| !team.is_guest()).collect();
        for (id, shift) in self.confidence_shifts(state, &ours, at, history) {
            if let Some(ready) = readiness.get_mut(&id) {
                ready.confidence = shift;
            }
        }
    }

    /// Simulate a fixture to `until` (a stop or full time) from what was known at kick-off.
    fn simulate(
        &self,
        event: &ScheduledEvent,
        fixture: Fixture,
        history: &History,
        until: u32,
    ) -> Result<crate::MatchCheckpoint, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let teams = [fixture.home, fixture.away];
        let at = kickoff(event.at);
        let match_state = state.cast(event.id, fixture, at);
        let laws = self.laws(event)?;
        let mut readiness = self.readiness(&match_state, &teams, at, history);
        if laws.confidence {
            self.add_confidence(&mut readiness, state, &teams, at, history);
        }
        let last = teams.map(|team| history.last_starters(team));
        let injured = self.injured(state, &teams, at, at, history);
        match_state.simulate(
            event.id,
            fixture,
            laws,
            &readiness,
            &last,
            &injured,
            &self.rng,
            self.engine(event),
            until,
        )
    }

    /// A v2 fixture's football with positions for the viewer (spec 11): a played
    /// fixture to the final whistle, or the paused match up to its stop. `None` for a v1
    /// match or one that has not kicked off.
    pub fn match_feed(&self, fixture: EventId) -> Result<Option<MatchFeed>, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some(replay) = self.replay(fixture)? else {
            return Ok(None);
        };
        let recorded = match state.played.get(&fixture) {
            Some(played) => &played.shots,
            None => &state.paused.as_ref().expect("a replay is played or paused").shots,
        };
        if replay.shots != *recorded {
            return Err(WorldError::ReplayChanged(fixture));
        }
        let named = self.calendar.iter().find_map(|event| match event.kind {
            EventKind::Fixture(clubs) if event.id == fixture => Some(state.cast(fixture, clubs, kickoff(event.at))),
            _ => None,
        });
        Ok(Some(replay.feed(named.as_deref().unwrap_or(state))))
    }

    /// The opposition brief for the managed club's next match (spec 03 §5.8 v1), from
    /// the opponent's league matches already played and injuries already known. `None`
    /// when there is no match left this season.
    pub fn brief(&self) -> Result<Option<Brief>, WorldError> {
        self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some((event, fixture)) = self.managed_fixtures().find(|(event, _)| event.at > self.now)
        else {
            return Ok(None);
        };
        let managed = self.managed_now()?;
        let opponent = if fixture.home == managed { fixture.away } else { fixture.home };
        self.brief_on(event, managed, opponent).map(Some)
    }

    /// What each side conceded in a played match, for the briefs: `None` for a v1 match or
    /// one that no longer replays as it was played. A played match never changes, so it is
    /// replayed once.
    fn film(&self, id: EventId, played: &PlayedFixture) -> Result<std::sync::Arc<Film>, WorldError> {
        let films = || self.films.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(film) = films().get(&id) {
            return Ok(film.clone());
        }
        let replay = self.replay(id)?.filter(|replay| replay.shots == played.shots);
        let film = std::sync::Arc::new(replay.map(|replay| {
            [0, 1].map(|side| {
                brief::conceded(&replay.output, side).into_iter().map(|shot| {
                    let clock = replay.output.clock(shot.t);
                    let cap = if clock < f64::from(HALF_SECONDS) { 45 } else { 90 };
                    (shot.route, shot.xg, brief::Evidence {
                        fixture: id,
                        chain: shot.chain,
                        minute: ((clock / 60.0).floor() as u32 + 1).min(cap),
                        xg: shot.xg as f32,
                    })
                }).collect()
            })
        }));
        films().insert(id, film.clone());
        Ok(film)
    }

    /// The brief on `opponent` for the match `event`, from what is known now.
    fn brief_on(&self, event: &ScheduledEvent, managed: TeamId, opponent: TeamId) -> Result<Brief, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let seen: Vec<(&ScheduledEvent, Fixture, &PlayedFixture)> = self
            .calendar
            .iter()
            .rev()
            .filter(|e| e.at <= self.now)
            .filter_map(|e| match e.kind {
                EventKind::Fixture(f) if f.home == opponent || f.away == opponent => {
                    state.played.get(&e.id).map(|played| (e, f, played))
                }
                _ => None,
            })
            .take(self.studied())
            .collect();
        let mut films = seen.par_iter()
            .map(|(e, _, played)| self.film(e.id, played))
            .collect::<Vec<_>>()
            .into_iter();
        // Recency: a match 12 matches back counts half (spec 03 §5.15).
        let weight = |age: usize| libm::pow(0.5, age as f64 / 12.0);
        let side = |f: Fixture| usize::from(f.away == opponent);
        let mut shapes: BTreeMap<&'static str, f64> = BTreeMap::new();
        shapes.insert(v2::Formation::default().label(), 1.0);
        let mut starts: BTreeMap<PersonId, f64> = BTreeMap::new();
        let mut approach: BTreeMap<&'static str, f64> = BTreeMap::new();
        let mut habit = 1.0;
        let mut per_route = vec![Vec::new(); brief::ROUTES.len()];
        let mut shots = Vec::new();
        let mut total = 0.0;
        for (age, (_, f, played)) in seen.iter().enumerate() {
            let w = weight(age);
            total += w;
            let [home_xi, away_xi] = played.starting([f.home, f.away]);
            let xi = if side(*f) == 0 { home_xi } else { away_xi };
            let formation = match &played.v2 {
                Some(plans) => plans.plans[side(*f)].formation,
                None => {
                    let players: Vec<&Player> = xi.iter().filter_map(|id| state.person(*id)).collect();
                    v2::career::formation_for(&players)
                }
            };
            *shapes.entry(formation.label()).or_default() += w;
            if let Some(plans) = &played.v2 {
                let style = plans.plans[side(*f)].approach();
                *approach.entry(style).or_default() += w;
            }
            if age < 8 {
                habit += w;
                for id in xi {
                    *starts.entry(id).or_default() += w;
                }
            }
            let film = films.next().expect("one for each match seen")?;
            let Some(film) = film.as_ref() else { continue };
            let mut xg = [0.0; brief::ROUTES.len()];
            for &(route, value, evidence) in &film[side(*f)] {
                let r = brief::ROUTES.iter().position(|&r| r == route).expect("a route");
                xg[r] += value;
                shots.push((route, evidence));
            }
            for (r, x) in xg.into_iter().enumerate() {
                per_route[r].push((w, x));
            }
        }
        let total_shapes: f64 = shapes.values().sum();
        let mut shapes: Vec<(&'static str, f32)> =
            shapes.into_iter().map(|(label, w)| (label, (w / total_shapes) as f32)).collect();
        shapes.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
        shapes.truncate(2);
        let seen_v2: f64 = approach.values().sum();
        let mut approach: Vec<(&'static str, f32)> =
            approach.into_iter().map(|(name, w)| (name, (w / seen_v2) as f32)).collect();
        approach.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(b.0)));
        let history = self.history();
        let out = self.injured(state, &[opponent], kickoff(event.at), self.now, &history);
        let formation = v2::Formation::parse(shapes[0].0).unwrap_or_default();
        let Some(fixture) = (match event.kind { EventKind::Fixture(fixture) => Some(fixture), _ => None }) else {
            return Err(WorldError::InvalidFixture(event.id));
        };
        let theirs = state.cast(event.id, fixture, kickoff(event.at));
        let likely_xi = likely_xi(&theirs, opponent, formation, &starts, habit, &out, &self.rng);
        let readings: Vec<_> = brief::ROUTES
            .iter()
            .zip(&per_route)
            .map(|(&route, matches)| brief::read(route, matches))
            .collect();
        let weakness = brief::weakness(&readings).map(|reading| {
            let mut evidence: Vec<_> = shots
                .iter()
                .filter(|(route, _)| *route == reading.route)
                .map(|(_, e)| *e)
                .collect();
            evidence.sort_by(|a, b| b.xg.total_cmp(&a.xg));
            evidence.truncate(3);
            brief::Weakness {
                text: format!(
                    "They give up {:.2} xG a match from {} against a league norm of {:.2}, over \
                     {} matches seen. The staff are {:.0}% sure it is real.",
                    reading.seen,
                    reading.route.label(),
                    reading.league,
                    per_route[0].len(),
                    100.0 * reading.probability
                ),
                reading,
                evidence,
                suggestions: brief::suggestions(reading.route),
            }
        });
        let squares: f64 = (0..seen.len()).map(|age| weight(age).powi(2)).sum();
        let n_eff = if squares > 0.0 { total * total / squares } else { 0.0 };
        let new_manager = self.managers.as_ref()
            .and_then(|managers| managers.appointed(opponent, self.now))
            .filter(|&appointed| seen.iter().any(|(e, _, _)| kickoff(e.at) < appointed));
        let changes = if self.ideas_rule().is_some() {
            let mut usual = Usual::default();
            for (age, (e, f, played)) in seen.iter().enumerate() {
                if new_manager.is_none_or(|came| kickoff(e.at) >= came)
                    && let Some(plans) = &played.v2
                {
                    usual.add(&plans.plans[side(*f)], weight(age));
                }
            }
            let ours = state.plan.unwrap_or_else(|| v2::career::staff_plan(&self.rng, managed));
            matchup::suggestions(&ours, &usual)
        } else {
            Vec::new()
        };
        Ok(Brief {
            fixture: event.id,
            opponent,
            name: state.side(opponent).map_or_else(String::new, |club| club.name.clone()),
            seen: seen.iter().map(|(e, _, _)| e.id).collect(),
            confidence: brief::Confidence::of(n_eff),
            shapes,
            approach,
            likely_xi,
            out: out.into_iter().collect(),
            readings,
            weakness,
            changes,
            new_manager,
        })
    }

    /// The matchday state as it stood at `at`: with development, every player's
    /// attributes then; after moves, every squad then. `None` when the state now is the
    /// answer.
    pub(crate) fn view_at(&self, at: SimInstant) -> Result<Option<MatchdayState>, WorldError> {
        if let Some(past) = self.state_at(at)? {
            return Ok(Some(past));
        }
        Ok(self.matchday.as_ref().and_then(|state| state.as_of(at)))
    }

    /// Replay a fixture from what was known at its kick-off.
    pub(crate) fn replay(&self, id: EventId) -> Result<Option<Replay>, WorldError> {
        let now = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let Some((event, fixture)) = self.calendar.iter().find_map(|event| match event.kind {
            EventKind::Fixture(fixture) if event.id == id => Some((event, fixture)),
            _ => None,
        }) else {
            return Err(WorldError::InvalidFixture(id));
        };
        let history = self.history_before(Some(event.at));
        let teams = [fixture.home, fixture.away];
        let at = kickoff(event.at);
        let laws = self.laws(event)?;
        // The players and squads as they were at kick-off.
        let past = self.view_at(at)?;
        let state = past.as_ref().unwrap_or(now);
        let match_state = state.cast(id, fixture, at);
        let mut readiness = self.readiness(&match_state, &teams, at, &history);
        let last = teams.map(|team| history.last_starters(team));
        let injured = self.injured(state, &teams, at, at, &history);
        if laws.confidence {
            self.add_confidence(&mut readiness, state, &teams, at, &history);
        }
        match_state.replay(id, fixture, laws, &readiness, &last, &injured, &self.rng)
    }

    pub fn substitute(&mut self, fixture: EventId, change: Substitution) -> Result<(), WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let paused = state
            .paused
            .as_ref()
            .filter(|paused| paused.fixture == fixture)
            .ok_or(WorldError::NotPaused)?;
        let (event, teams) = self
            .managed_fixtures()
            .find(|(event, _)| event.id == fixture)
            .expect("the paused match is a managed fixture");
        let change = Substitution {
            second: paused.second,
            ..change
        };
        state.validate_substitution(paused, teams, self.laws(event)?, change)?;
        self.matchday
            .as_mut()
            .and_then(|state| state.paused.as_mut())
            .expect("the paused match was validated")
            .substitutions
            .push(change);
        Ok(())
    }

    /// Set the managed club's plan for v2 matches. While a v2 match is paused it also
    /// applies from this stop, keeping the formation the side kicked off with. The plan's
    /// takers are ignored: the set-piece book is set with `set_takers`.
    pub fn set_plan(&mut self, plan: Plan) -> Result<(), WorldError> {
        if !plan.valid() {
            return Err(WorldError::InvalidPlan(
                "line −1..1, press 0..1, directness −2..2, counter-press 0..10 s, \
                 0..2 players left up or on posts, no shots from wide free kicks".into(),
            ));
        }
        let managed = self.managed_now()?;
        let state = self.matchday.as_mut().ok_or(WorldError::NoMatchday)?;
        let plan = Plan { takers: Takers::default(), ..plan };
        state.plan = Some(plan);
        let takers = state.takers;
        state.change_at_stop(managed, |current| Plan { formation: current.formation, takers, ..plan });
        Ok(())
    }

    /// The managed club's set-piece book: its ranked takers and the staff's ranking of
    /// the squad for each set piece. Players injured for the next match are marked.
    pub fn set_piece_book(&self) -> Result<v2::book::BookView, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let squad = self.book_squad(state);
        let members = book_members(&squad);
        Ok(v2::book::view(&state.takers, &members))
    }

    /// The staff's suggested book for the managed club.
    pub fn suggested_takers(&self) -> Result<Takers, WorldError> {
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let squad = self.book_squad(state);
        Ok(v2::book::suggested(&book_members(&squad)))
    }

    fn book_squad<'a>(&self, state: &'a MatchdayState) -> Vec<(&'a Player, bool, v2::PlayerInput)> {
        let Some(managed) = self.managed_club() else {
            return Vec::new();
        };
        let injured = match self.managed_fixtures().find(|(event, _)| event.at > self.now) {
            Some((event, _)) => {
                let history = self.history();
                self.injured(state, &[managed], kickoff(event.at), self.now, &history)
            }
            None => BTreeSet::new(),
        };
        state
            .players
            .values()
            .filter(|player| player.team == managed)
            .map(|player| {
                let input = v2::career::player_input(&self.rng, player, 1.0);
                (player, injured.contains(&player.id), input)
            })
            .collect()
    }

    /// Set the managed club's ranked set-piece takers (spec 03 §5.5). Each list names
    /// outfield players of the club, each at most once. While a v2 match is paused they
    /// take over from this stop.
    pub fn set_takers(&mut self, takers: Takers) -> Result<(), WorldError> {
        let managed = self.managed_now()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        if !takers.valid() {
            return Err(WorldError::InvalidTakers(
                "each takers list names a player at most once".into(),
            ));
        }
        for id in SetPiece::ALL.into_iter().flat_map(|kind| takers.ranked(kind)) {
            let player = state
                .players
                .get(&id)
                .filter(|player| player.team == managed)
                .ok_or_else(|| {
                    WorldError::InvalidTakers(format!("player {} is not in the squad", id.0))
                })?;
            if player.position == Position::Goalkeeper {
                return Err(WorldError::InvalidTakers(format!(
                    "{} is a goalkeeper and cannot take set pieces",
                    player.name
                )));
            }
        }
        let state = self.matchday.as_mut().expect("checked above");
        state.takers = takers;
        state.change_at_stop(managed, |current| Plan { takers, ..current });
        Ok(())
    }

    pub fn submit_lineup(
        &mut self,
        fixture: EventId,
        mut lineup: Lineup,
    ) -> Result<(), WorldError> {
        let managed = self.managed_now()?;
        let state = self.matchday.as_ref().ok_or(WorldError::NoMatchday)?;
        let (event, _) = self
            .managed_fixtures()
            .find(|(event, _)| event.at > self.now)
            .ok_or(WorldError::WrongFixture)?;
        if event.id != fixture {
            return Err(WorldError::WrongFixture);
        }
        if self.now > sheet_deadline(event.at) {
            return Err(WorldError::TeamSheetClosed);
        }
        state.validate_lineup(managed, self.laws(event)?.named, &lineup)?;
        let injured = self.injured(
            state,
            &[managed],
            kickoff(event.at),
            self.now,
            &self.history(),
        );
        if let Some(id) = lineup.starters.iter().chain(&lineup.bench).find(|id| injured.contains(id)) {
            let why = if self.off_list(state, managed, kickoff(event.at)).contains(id) { "is not on your squad list" } else { "is injured and cannot be named" };
            return Err(WorldError::InvalidLineup(format!("{} {why}", state.players[id].name)));
        }
        lineup.sort_by_player_id();
        self.matchday
            .as_mut()
            .expect("the matchday state was validated")
            .lineups
            .insert(
                fixture,
                SubmittedLineup {
                    at: self.now,
                    lineup,
                },
            );
        Ok(())
    }

    /// Store attributes and positions for players seeded from a source (spec 04 §5.3:
    /// seeded once, when the world is made). Refused once a match has been played, since
    /// those matches were played with the attributes they had.
    pub fn seed_players(
        &mut self,
        records: impl IntoIterator<Item = (PersonId, crate::attributes::SeededPlayer)>,
    ) -> Result<(), WorldError> {
        let state = self.matchday.as_mut().ok_or(WorldError::NoMatchday)?;
        if !state.played.is_empty() || state.paused.is_some() {
            return Err(WorldError::InvalidSeed("matches have been played".into()));
        }
        for (id, record) in records {
            let player = state
                .players
                .get_mut(&id)
                .ok_or_else(|| WorldError::InvalidSeed(format!("no player {}", id.0)))?;
            if (record.primary == crate::positions::Pos::GK) != record.attributes.is_keeper() {
                return Err(WorldError::InvalidSeed(format!(
                    "player {}: keeping attributes must match a keeper's position",
                    id.0
                )));
            }
            player.seeded = Some(Box::new(record));
        }
        Ok(())
    }

    /// Replace clubs' generated squads with real players, before any match is played
    /// (design §B amendment). Clubs not named keep their generated squads.
    pub fn replace_squads(
        &mut self,
        squads: BTreeMap<TeamId, Vec<crate::matchday::RealPlayer>>,
    ) -> Result<(), WorldError> {
        let seed = self.seed;
        let state = self.matchday.as_mut().ok_or(WorldError::NoMatchday)?;
        if !state.played.is_empty() || state.paused.is_some() || !state.lineups.is_empty() {
            return Err(WorldError::InvalidSeed("the season has started".into()));
        }
        // The clubs left with generated squads stand below the real top as far as they did
        // below the generated one.
        let pack = crate::league::league_of(&state.clubs).unwrap_or_default();
        let shift = crate::real_squads::generated_shift(pack);
        if shift != 0.0 {
            let world = crate::league::ImportedWorld::for_pack(pack)?;
            let strengths = world.pool_strengths.into_iter().chain(world.divisions.iter().flat_map(|d| d.squad_strengths()));
            let start = state.players.values().next().map_or(self.now, |p| p.estimated_at);
            state.weaken(seed, start, strengths.filter(|(team, _)| !squads.contains_key(team)).collect(), shift);
        }
        for (team, players) in squads {
            state.replace_squad(seed, team, players)?;
        }
        // The clubs from abroad were made up to meet the generated ones.
        state.guests = Default::default();
        self.meet_guests();
        // The boards ranked the old squads.
        if self.managers.take().is_some() {
            let history = self.history();
            self.review_boards_until(self.now, &history)?;
        }
        if self.contracts_rule().is_some() {
            self.seed_contracts()?;
        }
        Ok(())
    }

    /// Spec 04's attributes for a club's players (the managed club's for `None`), as
    /// hidden truth for testing: what the manager may see comes with scouting (spec 05).
    /// `None` without a matchday career or for a club code the career doesn't have.
    pub fn squad_attributes(&self, club: Option<&str>) -> Option<Vec<PlayerAttributes>> {
        let state = self.matchday.as_ref()?;
        let team = match club {
            None => state.managed_at(self.now).unwrap_or(state.managed),
            Some(code) => {
                state.clubs.values().find(|c| c.code.eq_ignore_ascii_case(code))?.id
            }
        };
        Some(
            state
                .players
                .values()
                .filter(|player| player.team == team)
                .map(|player| {
                    let profile = crate::positions::profile(&self.rng, player);
                    PlayerAttributes {
                        id: player.id,
                        name: player.name.clone(),
                        primary: profile.primary,
                        familiarity: profile.familiarity,
                        attributes: v2::skills::generate(&self.rng, player, v2::RULES),
                        seed: player.seeded.as_ref().map(|s| s.seed.clone()),
                    }
                })
                .collect(),
        )
    }

    /// The matchday screen for the manager's club; `None` without a squad or while he
    /// is out of work.
    pub fn matchday_view(&self) -> Result<Option<MatchdayView>, WorldError> {
        let Some(state) = &self.matchday else {
            return Ok(None);
        };
        let Some(club) = self.managed_club() else {
            return Ok(None);
        };
        let historical_cutoff = state
            .league_source
            .as_ref()
            .map(|source| source.start_instant())
            .transpose()?;
        let (division, group) = self.managed_section();
        let standings = self.group_table(division, group)?;
        let view_fixture = |event: &ScheduledEvent, fixture: Fixture| FixtureView {
            id: event.id,
            home: fixture.home,
            away: fixture.away,
            kickoff: kickoff(event.at).to_string(),
            sheet_deadline: sheet_deadline(event.at).to_string(),
            score: self.results.get(&event.id).map(|result| result.score),
            historical: historical_cutoff.is_some_and(|start| event.at <= start),
            competition: self.round_of(event.id),
            extra_time: state.played.get(&event.id)
                .and_then(|played| played.knockout())
                .is_some_and(|decided| decided.extra_time),
            shootout: state.played.get(&event.id)
                .and_then(|played| played.knockout())
                .and_then(|decided| decided.shootout),
        };
        let next = self
            .managed_fixtures()
            .find(|(event, _)| event.at > self.now);
        let history = self.history();
        let name = |id: &PersonId| state.person(*id).map_or_else(String::new, |player| player.name.clone());
        let shot_views = |shots: &[Shot], until: u32| {
            shots
                .iter()
                .filter(|shot| shot.second < until)
                .map(|shot| ShotView {
                    minute: shot.second / 60 + 1,
                    team: shot.team,
                    player: name(&shot.shooter),
                    goal: shot.goal,
                    on_target: shot.on_target,
                    xg: shot.xg_milli.map(|milli| f64::from(milli) / 1000.0),
                })
                .collect()
        };
        // Each player's club at the kick-off: he may have left it since.
        let substitution_views = |changes: &[Substitution], at: SimInstant| {
            changes
                .iter()
                .map(|change| SubstitutionView {
                    minute: minute(change.second),
                    team: state.team_at(change.off, at),
                    off: change.off,
                    off_name: name(&change.off),
                    on: change.on,
                    on_name: name(&change.on),
                })
                .collect()
        };
        // A report for the events before `until`, with live condition for the managed
        // club's players when the match is paused.
        let report = |teams: [TeamId; 2],
                      starting: &[Vec<PersonId>; 2],
                      changes: &[Substitution],
                      shots: &[Shot],
                      injuries: &[Injury],
                      until: u32,
                      plans: Option<&v2::career::MatchPlans>,
                      live: Option<&BTreeMap<PersonId, Readiness>>,
                      kickoff: SimInstant| {
            let people = state.people(starting.iter().flatten().copied().chain(changes.iter().map(|change| change.on)));
            let summary = summarise(&people, teams, starting, changes, shots, until);
            let diagnosed = |injury: &Injury| history.diagnosis(kickoff, injury, &self.rng).map(|days| days as u16);
            let entered: BTreeMap<_, _> =
                changes.iter().map(|change| (change.on, change.second)).collect();
            let slots = plans.map(|plans| {
                v2::career::slot_positions(&self.rng, &people, starting, changes, plans)
            });
            MatchReport {
                cards: plans.map_or(&[][..], |plans| plans.cards.as_slice())
                    .iter()
                    .filter(|card| card.second < until)
                    .map(|card| crate::matchday::MatchCardView {
                        minute: card.second / 60 + 1,
                        team: state.team_at(card.person, kickoff),
                        person: card.person,
                        name: name(&card.person),
                        kind: card.kind,
                        label: card.kind.label(),
                    })
                    .collect(),
                injuries: injuries
                    .iter()
                    .filter(|injury| injury.second < until)
                    .map(|injury| MatchInjuryView {
                        minute: injury.second / 60 + 1,
                        team: state.team_at(injury.person, kickoff),
                        person: injury.person,
                        name: name(&injury.person),
                        kind: injury.kind,
                        label: injury.kind.label(),
                        days: diagnosed(injury)[1],
                        range: [diagnosed(injury)[0], diagnosed(injury)[2]],
                        removed: injury.removed,
                    })
                    .collect(),
                stats: summary.stats,
                players: summary
                    .players
                    .into_iter()
                    .map(|mut line| {
                        let assessed = plans.and_then(|p| p.assessments.get(&line.person));
                        if let Some(assessment) = assessed {
                            line.grade = assessment.grade();
                            line.assessment = Some(assessment.clone());
                        }
                        let player = &people[&line.person];
                        let condition = live
                            .filter(|_| line.on_pitch && line.team == club)
                            .and_then(|readiness| readiness.get(&line.person))
                            .map(|ready| {
                                let on = entered.get(&line.person).copied().unwrap_or(0);
                                // Keepers do not tire in the v1 engine (spec 02 §5.10).
                                let minutes = if player.position == crate::Position::Goalkeeper {
                                    0.0
                                } else {
                                    f64::from(until.saturating_sub(on)) / 60.0
                                };
                                live_condition(ready, minutes)
                            });
                        PlayerMatchView {
                            name: player.name.clone(),
                            position: player.position,
                            slot: slots.as_ref().and_then(|slots| slots.get(&line.person).copied()),
                            condition,
                            line,
                        }
                    })
                    .collect(),
            }
        };
        let paused = match (next, state.paused.as_ref()) {
            (Some((event, fixture)), Some(paused)) => {
                let teams = [fixture.home, fixture.away];
                let laws = self.laws(event)?;
                let readiness = self.readiness(state, &teams, kickoff(event.at), &history);
                let mut view = view_fixture(event, fixture);
                view.score = Some(Score::from_shots(fixture, &paused.shots));
                let ours: Vec<_> = paused
                    .substitutions
                    .iter()
                    .filter(|change| state.person(change.off).is_some_and(|player| player.team == club))
                    .collect();
                let windows_used = ours
                    .iter()
                    .map(|change| change.second)
                    .filter(|&second| second != HALF_SECONDS)
                    .collect::<BTreeSet<_>>()
                    .len();
                Some(PausedView {
                    fixture: view,
                    minute: paused.second / 60,
                    halftime: paused.second == HALF_SECONDS,
                    shots: shot_views(&paused.shots, paused.second),
                    substitutions: substitution_views(&paused.substitutions, kickoff(event.at)),
                    used: ours.len(),
                    limit: laws.substitutions,
                    windows_used,
                    windows: laws.windows,
                    report: report(
                        teams,
                        &paused.starting,
                        &paused.substitutions,
                        &paused.shots,
                        &paused.injuries,
                        paused.second,
                        paused.v2.as_ref(),
                        Some(&readiness),
                        kickoff(event.at),
                    ),
                })
            }
            _ => None,
        };
        let last_match = self.managed_fixtures().rev().find_map(|(event, fixture)| {
            let played = state.played.get(&event.id)?;
            let teams = [fixture.home, fixture.away];
            Some(ResultView {
                fixture: view_fixture(event, fixture),
                shots: shot_views(&played.shots, played.end()),
                substitutions: substitution_views(&played.substitutions, kickoff(event.at)),
                appearances: played
                    .appearances
                    .iter()
                    .filter(|appearance| Some(appearance.team) == state.managed_at(kickoff(event.at)))
                    .cloned()
                    .collect(),
                report: report(
                    teams,
                    &played.starting(teams),
                    &played.substitutions,
                    &played.shots,
                    &played.injuries,
                    played.end(),
                    played.v2.as_ref(),
                    None,
                    kickoff(event.at),
                ),
            })
        });
        let supplied = next.and_then(|(event, _)| state.lineups.get(&event.id));
        let sheet_ready = next.is_some_and(|(event, _)| self.sheet_ready(event, self.now, &history));
        let ready_at = next.map_or(self.now, |(event, _)| kickoff(event.at));
        let readiness = self.readiness(state, &[club], ready_at, &history);
        let injured = self.injured(state, &[club], ready_at, self.now, &history);
        let lineup = match (supplied, next) {
            (Some(sheet), _) if sheet_ready => Some(sheet.lineup.clone()),
            // No suggestion while the squad can't make a side (it is refilled before the
            // next deadline).
            (_, Some((event, fixture))) => self.suggestion(state, club, event, fixture, &readiness, &injured, &history).ok(),
            _ => None,
        };
        // Where the sheet's XI will play on v2: the manager's shape, or the club's own until
        // he sets one (as kick-off picks it), with each starter in the slot the engine gives
        // him.
        let (formation, slots) = match (next, &lineup) {
            (Some((event, _)), Some(lineup)) if self.engine(event) == MatchEngine::V2 => {
                let xi: Vec<&Player> =
                    lineup.starters.iter().map(|id| &state.players[id]).collect();
                let formation = state.plan.map_or_else(
                    || v2::career::house_formation(&self.rng, club),
                    |p| p.formation,
                );
                let order = v2::career::arrange_under(&self.rng, &xi, formation, v2::RULES);
                let slots = order.into_iter().zip(formation.positions()).collect();
                (Some(formation), slots)
            }
            _ => (None, Vec::new()),
        };
        let mut seasons: BTreeMap<PersonId, SeasonLine> = BTreeMap::new();
        let mut graded: BTreeMap<PersonId, (f64, f64)> = BTreeMap::new();
        for (event, fixture) in self.managed_fixtures() {
            let Some(played) = state.played.get(&event.id) else {
                continue;
            };
            let teams = [fixture.home, fixture.away];
            let people = state.people(played.appearances.iter().map(|a| a.person));
            let summary = summarise(
                &people,
                teams,
                &played.starting(teams),
                &played.substitutions,
                &played.shots,
                played.end(),
            );
            let ours = state.managed_at(kickoff(event.at));
            for line in summary.players.iter().filter(|line| Some(line.team) == ours) {
                let season = seasons.entry(line.person).or_default();
                season.appearances += 1;
                season.starts += u32::from(line.started);
                season.minutes += line.minutes;
                season.goals += line.goals;
                for card in played.v2.iter().flat_map(|p| &p.cards).filter(|c| c.person == line.person) {
                    season.yellows += u32::from(card.kind == crate::discipline::CardKind::Yellow);
                    season.reds += u32::from(card.kind.dismissal());
                }
                let assessment = played.v2.as_ref().and_then(|p| p.assessments.get(&line.person));
                let grade = assessment.map_or(line.grade, v2::assessment::Assessment::grade);
                if let Some(grade) = grade {
                    season.form.push(grade);
                    let sum = graded.entry(line.person).or_default();
                    sum.0 += f64::from(line.minutes) * grade;
                    sum.1 += f64::from(line.minutes);
                }
            }
        }
        for (person, season) in &mut seasons {
            let skip = season.form.len().saturating_sub(5);
            season.form.drain(..skip);
            season.average_grade = graded
                .get(person)
                .map(|(sum, minutes)| (sum / minutes * 100.0).round() / 100.0);
        }
        let suspended = if self.discipline().is_some() {
            history.suspended(club, ready_at)
        } else {
            BTreeMap::new()
        };
        let unlisted = self.off_list(state, club, ready_at);
        let end_year = self.season_end.to_london().year();
        Ok(Some(MatchdayView {
            competition: match self.group_name(division, group) {
                Some(group) => format!("{}, {group}", self.division_name(division)),
                None => self.division_name(division).to_string(),
            },
            season: format!("{}/{:02}", end_year - 1, end_year % 100),
            club,
            clubs: state.clubs.values().cloned().chain({
                let guests: BTreeSet<TeamId> = self.managed_fixtures()
                    .flat_map(|(_, f)| [f.home, f.away]).filter(|team| team.is_guest()).collect();
                guests.into_iter().filter_map(|team| state.side(team).cloned())
            }).collect(),
            players: state
                .players
                .values()
                .filter(|player| player.team == club)
                .map(|player| {
                    let ready = readiness[&player.id];
                    let injury = history
                        .injury(player.id, self.now, &self.rng)
                        .map(|spell| {
                            let [earliest, back, latest] = history.estimate(player.id, &spell, self.now, &self.rng);
                            InjuryView {
                                kind: spell.kind,
                                label: spell.kind.label(),
                                back: back.to_string(),
                                earliest: earliest.to_string(),
                                latest: latest.to_string(),
                                days_left: (back.seconds() - self.now.seconds()).div_euclid(86_400).max(0) as u32,
                                in_match: spell.in_match,
                            }
                        });
                    let positions = crate::positions::profile(&self.rng, player);
                    PlayerView {
                        id: player.id,
                        name: player.name.clone(),
                        position: player.position,
                        primary: positions.primary,
                        alternates: positions.alternates(),
                        familiarity: positions.familiarity,
                        left_footed: crate::positions::left_footed(&self.rng, player, v2::RULES),
                        estimate: player.estimate,
                        estimated_at: player.estimated_at.to_string(),
                        condition: ready.reported.round() as u8,
                        sharpness: ready.sharpness.round() as u8,
                        injury,
                        suspension: suspended.get(&player.id).copied(),
                        unlisted: unlisted.contains(&player.id),
                        season: seasons.remove(&player.id).unwrap_or_default(),
                    }
                })
                .collect(),
            next_fixture: next.map(|(event, fixture)| view_fixture(event, fixture)),
            fixtures: self
                .managed_fixtures()
                .map(|(event, fixture)| view_fixture(event, fixture))
                .collect(),
            lineup,
            formation,
            slots,
            sheet_submitted: supplied.is_some() && sheet_ready,
            sheet_stale: supplied.is_some() && !sheet_ready,
            at_deadline: next.is_some_and(|(event, _)| self.now >= sheet_deadline(event.at)),
            named_substitutes: next
                .map(|(event, _)| self.laws(event))
                .transpose()?
                .map(|laws| laws.named),
            paused,
            last_match,
            standings,
            engine: next.map_or_else(
                || {
                    let season = season_of(self.now);
                    state.engines.get(&season).copied().unwrap_or_default()
                },
                |(event, _)| self.engine(event),
            ),
            plan: state.plan,
            house_plan: crate::v2::career::staff_plan(&self.rng, club),
            identities: state
                .clubs
                .values()
                .filter_map(|club| crate::club_identity(&club.code).cloned())
                .collect(),
            recent_results: {
                // A round's worth (ten matches) of the league's latest results.
                let mut played: Vec<_> = self
                    .current_edition()
                    .iter()
                    .filter_map(|event| match event.kind {
                        EventKind::Fixture(fixture)
                            if self.results.contains_key(&event.id)
                                && crate::league::section_of(event.id) == Some((division, group)) =>
                        {
                            Some(view_fixture(event, fixture))
                        }
                        _ => None,
                    })
                    .collect();
                played.drain(..played.len().saturating_sub(10));
                played
            },
        }))
    }

    /// The division the managed club plays in this season: 1 outside the English world.
    pub fn managed_division(&self) -> u8 {
        self.managed_section().0
    }

    /// The managed club's division and its group there.
    fn managed_section(&self) -> (u8, u8) {
        self.managed_fixtures().find_map(|(event, _)| crate::league::section_of(event.id)).unwrap_or((1, 0))
    }

    /// The clubs below the bottom division (the English world's pool) in the season of
    /// `at`: they have squads but no league fixtures. Each season's divisions come from
    /// its own fixtures, which are published before any of its Mondays are processed, so
    /// the answer never depends on when an advance stopped.
    pub(crate) fn pool_clubs_at(&self, at: SimInstant) -> BTreeSet<TeamId> {
        let Some(state) = &self.matchday else { return BTreeSet::new() };
        let season = season_of(at);
        let mut pool: BTreeSet<TeamId> = state.clubs.keys().copied().collect();
        for event in &self.calendar {
            if let EventKind::Fixture(f) = event.kind
                && crate::league::division_of(event.id).is_some()
                && season_of(kickoff(event.at)) == season
            {
                pool.remove(&f.home);
                pool.remove(&f.away);
            }
        }
        pool
    }

    /// The current season's table of division `tier` (1 = the top), over the clubs in its
    /// fixtures. A division played in groups gives each group's table after the other.
    pub fn division_table(&self, tier: u8) -> Result<Vec<crate::Standing>, WorldError> {
        let mut rows = Vec::new();
        for group in 0..self.groups(tier) {
            rows.extend(self.group_table(tier, group)?);
        }
        Ok(rows)
    }

    /// How many groups division `tier` plays in this season: 1 without groups, 0 for a
    /// division this world does not play.
    pub fn groups(&self, tier: u8) -> u8 {
        self.current_edition().iter()
            .filter(|event| matches!(event.kind, EventKind::Fixture(_)))
            .filter_map(|event| crate::league::section_of(event.id))
            .filter(|&(t, _)| t == tier)
            .map(|(_, group)| group + 1)
            .max().unwrap_or(0)
    }

    /// How many divisions the world plays this season.
    pub fn tiers(&self) -> u8 {
        (1..=9).take_while(|&tier| self.groups(tier) > 0).count() as u8
    }

    /// What people call division `tier`.
    pub fn division_name(&self, tier: u8) -> &'static str {
        self.matchday.as_ref().map_or("", |state| crate::league::division_title(&state.clubs, tier))
    }

    /// The name of a group of division `tier`, if it plays in groups.
    pub fn group_name(&self, tier: u8, group: u8) -> Option<&'static str> {
        let state = self.matchday.as_ref()?;
        (self.groups(tier) > 1)
            .then(|| crate::league::group_name(crate::league::league_of(&state.clubs).ok()?, group))
            .flatten()
    }

    /// The current season's table of one group of a division (group 0 of a division without
    /// groups is the whole of it).
    pub fn group_table(&self, tier: u8, group: u8) -> Result<Vec<crate::Standing>, WorldError> {
        let games = self.current_edition().iter().filter_map(|event| match event.kind {
            EventKind::Fixture(fixture) if crate::league::section_of(event.id) == Some((tier, group)) => {
                Some((event, fixture))
            }
            _ => None,
        });
        let entrants: BTreeSet<TeamId> = games.clone().flat_map(|(_, f)| [f.home, f.away]).collect();
        let played = games.filter_map(|(event, fixture)| Some((fixture, self.results.get(&event.id)?.score))).collect();
        self.settle_table(entrants, played, season_of(self.season_end) - 1, self.now)
    }

    /// A table of `entrants` after `games`, with the points orders of `season` in force at
    /// `at`, ranked by the competition's own rule.
    pub(crate) fn settle_table(
        &self,
        entrants: impl IntoIterator<Item = TeamId>,
        games: Vec<(Fixture, Score)>,
        season: u16,
        at: SimInstant,
    ) -> Result<Vec<crate::Standing>, WorldError> {
        let mut rows = crate::standings::table(entrants, games.iter().copied())?;
        self.adjust_table(&mut rows, season, at);
        let level = self.matchday.as_ref()
            .and_then(|state| crate::league::league_of(&state.clubs).ok())
            .map(crate::league::tie_break).unwrap_or_default();
        if level != crate::standings::TieBreak::GoalDifference {
            crate::standings::rank_by(&mut rows, &games, level);
        }
        Ok(rows)
    }

    fn validate_editions(&self) -> Result<(), WorldError> {
        let ends = self.calendar.iter().filter(|e| e.kind == EventKind::SeasonEnd);
        let Some(state) = self.matchday.as_ref().filter(|s| s.league_source.is_some()) else {
            return if ends.count() == 1 {
                Ok(())
            } else {
                Err(WorldError::MissingSeasonEnd)
            };
        };
        let pack = crate::league::league_of(&state.clubs)?;
        let clubs: BTreeSet<TeamId> = state.clubs.keys().copied().collect();
        let sizes = crate::league::section_sizes(pack, &state.clubs);
        let cups = self.fa_cup_rule().is_some() || self.cups_rule().is_some();
        let europe = self.europe_rule().is_some();
        let mut first = 0;
        for (i, end) in ends.enumerate() {
            let year = 2026 + i as i32;
            let start = london_time(year, 7, 1, 0);
            if end.at != london_time(year + 1, 7, 1, 0) || (i > 0 && self.now < start) {
                return Err(WorldError::MissingSeasonEnd);
            }
            let past_end = self.calendar.partition_point(|e| e.at <= end.at);
            let mut divisions: BTreeMap<(u8, u8), Vec<_>> = BTreeMap::new();
            for event in &self.calendar[first..past_end] {
                if let EventKind::Fixture(f) = event.kind {
                    if event.at <= start {
                        return Err(WorldError::InvalidFixture(event.id));
                    }
                    // Playoff ties are checked against the tables that made them.
                    let Some(section) = crate::league::section_of(event.id) else { continue };
                    divisions.entry(section).or_default()
                        .push((kickoff(event.at).to_london(), f.home, f.away));
                }
            }
            // Each division is a double round robin of its own members, and no club plays
            // in two. A single league's division is every club.
            if !divisions.keys().eq(sizes.keys()) {
                return Err(WorldError::InvalidLeague("a division has no fixtures".into()));
            }
            let mut seen = BTreeSet::new();
            for (fixtures, &size) in divisions.values().zip(sizes.values()) {
                let members: BTreeSet<TeamId> = if sizes.len() == 1 {
                    clubs.clone()
                } else {
                    fixtures.iter().flat_map(|&(_, home, away)| [home, away]).collect()
                };
                if members.len() != size || !members.is_disjoint(&seen) {
                    return Err(WorldError::InvalidLeague("a division has the wrong clubs".into()));
                }
                // The imported opening season was checked as it loaded (`league`).
                // A match that made way for one in Europe may have crossed into the other half.
                calendar::verify_with(fixtures, &members, i > 0 && !europe, cups).map_err(WorldError::InvalidLeague)?;
                seen.extend(members);
            }
            first = past_end;
        }
        Ok(())
    }

    fn validate_matchday(&self) -> Result<(), WorldError> {
        let Some(state) = &self.matchday else {
            return Ok(());
        };
        let historical_cutoff = state
            .league_source
            .as_ref()
            .map(|source| source.start_instant())
            .transpose()?;
        if historical_cutoff.is_some_and(|start| start > self.now) {
            return Err(WorldError::InvalidLeague(
                "the save clock is before the historical results cutoff".into(),
            ));
        }
        if !state.clubs.contains_key(&state.managed)
            || state.clubs.iter().any(|(&id, club)| id != club.id)
            || state.players.iter().any(|(&id, player)| {
                id != player.id
                    || (player.team != TeamId::NONE && !state.clubs.contains_key(&player.team))
                    || !(1..=20).contains(&player.ability)
                    || !(1..=20).contains(&player.estimate)
                    || player.estimated_at > self.now
            })
        {
            return Err(WorldError::InvalidLineup(
                "the saved clubs or players are inconsistent".into(),
            ));
        }
        if let Some(paused) = &state.paused {
            let (event, fixture) = self
                .managed_fixtures()
                .find(|(event, _)| event.at > self.now)
                .filter(|(event, _)| {
                    event.id == paused.fixture && stop(event.at, paused.second) == self.now
                })
                .ok_or(WorldError::InvalidFixture(paused.fixture))?;
            state.cast(event.id, fixture, kickoff(event.at)).validate_checkpoint(paused, fixture, self.laws(event)?)?;
        }
        // The squads at each kick-off: one copy for each stretch between moves.
        let current = state;
        let mut joins: Vec<SimInstant> = current.players.values()
            .filter_map(|player| player.joined.map(|joined| joined.at))
            .collect();
        joins.sort_unstable();
        let epoch_of = |at: SimInstant| {
            current.moves.partition_point(|change| change.at <= at)
                + joins.partition_point(|&joined| joined <= at)
        };
        let latest = current.moves.len() + joins.len();
        let fixtures: Vec<(&ScheduledEvent, Fixture)> = self.calendar.iter()
            .filter_map(|event| match event.kind {
                EventKind::Fixture(fixture) => Some((event, fixture)),
                _ => None,
            })
            .collect();
        let mut views: BTreeMap<usize, MatchdayState> = BTreeMap::new();
        for &(event, _) in &fixtures {
            let at = kickoff(event.at);
            let epoch = epoch_of(at);
            if epoch != latest {
                views.entry(epoch).or_insert_with(|| current.squads_at(at));
            }
        }
        // Each match is checked on its own, side by side; the first fault in calendar
        // order is the one reported.
        let checked: Vec<Result<(bool, bool), WorldError>> = fixtures.par_iter()
            .map(|&(event, fixture)| {
                let state = &*views.get(&epoch_of(kickoff(event.at))).unwrap_or(current)
                    .cast(event.id, fixture, kickoff(event.at));
                if !state.clubs.contains_key(&fixture.home) || !state.clubs.contains_key(&fixture.away) {
                    return Err(WorldError::InvalidFixture(event.id));
                }
                let sheet = current.lineups.get(&event.id);
                if historical_cutoff.is_some_and(|start| event.at <= start) {
                    if sheet.is_some() || current.played.contains_key(&event.id) {
                        return Err(WorldError::InvalidFixture(event.id));
                    }
                    return Ok((false, false));
                }
                if let Some(sheet) = sheet {
                    // A sheet is the club's the manager had when he sent it.
                    let Some(club) = state.managed_at(sheet.at)
                        .filter(|club| [fixture.home, fixture.away].contains(club))
                        .filter(|_| sheet.at <= self.now && sheet.at <= sheet_deadline(event.at))
                    else {
                        return Err(WorldError::InvalidFixture(event.id));
                    };
                    // Until he plays it, a sheet may name a player who has left since.
                    let on_the_day = current.played.contains_key(&event.id)
                        || current.paused.as_ref().is_some_and(|paused| paused.fixture == event.id);
                    let sent;
                    let squads = if on_the_day { state } else { sent = current.squads_at(sheet.at); &sent };
                    squads.validate_lineup(club, self.laws(event)?.named, &sheet.lineup)?;
                }
                let result = self.results.get(&event.id);
                if let Some(result) = result {
                    let played = current.played.get(&event.id)
                        .ok_or(WorldError::InvalidFixture(event.id))?;
                    if played.shots.len() > 128 || played.score(fixture) != result.score {
                        return Err(WorldError::InvalidFixture(event.id));
                    }
                    state.validate_completed(event.id, fixture, played, self.laws(event)?)?;
                }
                Ok((sheet.is_some(), result.is_some()))
            })
            .collect();
        let mut sheet_count = 0;
        let mut played_count = 0;
        for check in checked {
            let (sheet, played) = check?;
            sheet_count += usize::from(sheet);
            played_count += usize::from(played);
        }
        let state = current;
        if sheet_count != state.lineups.len() || played_count != state.played.len() {
            return Err(WorldError::InvalidLineup(
                "the save contains a team sheet or match without a fixture".into(),
            ));
        }
        Ok(())
    }

    /// Where `advance(until)` is heading. It stops sooner for a team sheet, a new round of
    /// fixtures, a sacking or another club's offer of its job.
    pub fn advance_target(&self, until: Until) -> SimInstant {
        // On the day he leaves for another club the side is no longer his.
        let target = self.heading(until);
        self.goes_on().map_or(target, |going| target.min(going))
    }

    fn heading(&self, until: Until) -> SimInstant {
        let from = self.now;
        match until {
            Until::Instant(instant) => instant.min(self.season_end),
            // Out of work, the career moves on to his appointment, the next shortlist or a
            // week on.
            Until::NextStop | Until::FullTime if self.matchday.is_some() && self.managed_club().is_none() => {
                self.job_stop(from)
            }
            Until::NextStop | Until::FullTime if self.matchday.is_some() => {
                self.managed_fixtures().find(|(event, _)| event.at > from).map_or(self.season_end, |(event, _)| {
                    let deadline = sheet_deadline(event.at);
                    if from < deadline {
                        self.market_stop().map_or(deadline, |review| review.min(deadline))
                    } else if until == Until::NextStop {
                        STOPS
                            .iter()
                            .map(|&second| stop(event.at, second))
                            .find(|&at| at > from)
                            .unwrap_or(event.at)
                    } else {
                        event.at
                    }
                })
            }
            Until::NextStop | Until::FullTime => self.calendar.iter()
                .filter(|event| event.at > from)
                .find(|event| matches!(event.kind, EventKind::Fixture(_)))
                .map_or(self.season_end, |event| event.at),
            Until::SeasonEnd => self.season_end,
        }
    }

    pub fn advance(
        &mut self,
        until: Until,
        workers: WorkerCount,
    ) -> Result<AdvanceReport, WorldError> {
        let from = self.now;
        if self.season_ended()
            && matches!(until, Until::NextStop | Until::FullTime)
            && self.matchday.as_ref().is_some_and(|s| s.league_source.is_some())
        {
            return self.schedule_next_season();
        }
        let first = self.calendar.partition_point(|event| event.at <= from);
        let next_managed = self
            .managed_fixtures()
            .find(|(event, _)| event.at > from)
            .map(|(event, fixture)| (*event, fixture));
        let mut target = self.advance_target(until);
        if target < from {
            return Err(WorldError::AdvanceBackwards { now: from, target });
        }
        let history = self.take_history();
        if self.matchday.is_some()
            && let Some((event, _)) = self.managed_fixtures().find(|(event, _)| {
                event.at > from
                    && !self.sheet_ready(event, sheet_deadline(event.at).max(from), &history)
            })
        {
            let deadline = sheet_deadline(event.at);
            if target > deadline {
                if from >= deadline {
                    return Err(WorldError::TeamSheetRequired);
                }
                target = deadline;
            }
        }
        // The managed match pauses only at its stops (spec 02 §5.11 decision epochs).
        let mut pause_at = next_managed.and_then(|(event, fixture)| {
            let second = STOPS
                .iter()
                .copied()
                .find(|&second| stop(event.at, second) == target)?;
            (from < target).then_some((event, fixture, second))
        });
        if self
            .matchday
            .as_ref()
            .is_some_and(|state| state.paused.is_some())
            && next_managed.is_some_and(|(event, _)| from < target && target < event.at)
            && pause_at.is_none()
        {
            return Err(WorldError::ResumeToFullTime);
        }
        let end = self.calendar.partition_point(|event| event.at <= target);
        let due: Vec<ScheduledEvent> = self.calendar[first..end].to_vec();
        let pool = if workers.0 > 1 { Some(workers.pool()?) } else { None };
        let mut history = history;
        // Contract events are processed up to the last advance's end, or the kick-off of
        // a paused match (its development froze there too).
        let mut contracts_done = self.matchday.as_ref()
            .and_then(|state| state.paused.as_ref())
            .and_then(|paused| self.calendar.iter().find(|e| e.id == paused.fixture))
            .map_or_else(|| self.dealt_to(from), |event| kickoff(event.at).min(self.settled_to(from)));
        let mut events = Vec::with_capacity(due.len());
        let mut publish_stop = false;
        // Under board model 3 each Monday is reviewed before the matches after it, and the
        // advance stops at a review that sacks the manager.
        let mut reviewed = from;
        // The books post each London day once the advance passes its end (finance model 2).
        self.posted = from;
        let mut sacked = None;
        let mut warnings = Vec::new();
        // Fixtures at one instant are independent and resolve in parallel. Later ones see
        // the appearances of earlier ones (condition), so the result never depends on how
        // far a single advance reaches. With workers, later matches that nothing can
        // reach in the meantime are played ahead alongside (`played_ahead`) and taken in
        // their turn.
        let groups: Vec<&[ScheduledEvent]> = due.chunk_by(|a, b| a.at == b.at).collect();
        // Playing straight through, those past this advance's stop are played ahead too,
        // the managed match on the assistant's sheet, and kept for the next advance.
        let through = self.through && pool.is_some();
        let beyond: Vec<ScheduledEvent> = if through {
            let week = SimInstant::from_seconds(target.seconds() + 8 * 86_400);
            self.calendar[end..].iter().take_while(|event| event.at < week).copied().collect()
        } else {
            Vec::new()
        };
        let coming: Vec<&[ScheduledEvent]> = groups.iter().copied()
            .chain(beyond.chunk_by(|a, b| a.at == b.at))
            .collect();
        let (mut ahead, mut on_trust) = self.take_ahead();
        // Played a stop at a time, the career waits for his answer to another club.
        let offers = !self.through && matches!(until, Until::NextStop | Until::FullTime);
        // The draws and nights of Europe on the way, after which a match of ours may be known.
        let mut moments: VecDeque<SimInstant> = self.europe_moments(from, target).into();
        'groups: for index in 0..=groups.len() {
            let ends = groups.get(index).map(|group| group[0].at);
            while let Some(moment) = moments.pop_front_if(|moment| ends.is_none_or(|end| *moment < end)) {
                // What the day before it brings comes first, as for a match.
                let at = self.settled_to(moment);
                if let Some(monday) = self.review_mondays(reviewed, at, &mut contracts_done, &mut history, &mut warnings, offers)? {
                    sacked = Some(monday);
                    break 'groups;
                }
                reviewed = reviewed.max(at);
                self.contracts_until(at, &mut contracts_done, &mut history)?;
                self.develop_until(at, &history)?;
                self.review_boards_until(at, &history)?;
                self.review_ideas_until(at);
                self.finance_with(at, &mut history)?;
                if self.publish_europe(moment)? {
                    ahead.clear();
                    history = self.rebuild_history(Some(history));
                    if !self.managed_in_play(moment) {
                        target = moment;
                        pause_at = None;
                        break 'groups;
                    }
                    publish_stop = true;
                }
            }
            let Some(&group) = groups.get(index) else { break };
            // Each Monday's development before the matches after it (spec 04 §5.4).
            let at = match group[0].kind {
                EventKind::Fixture(_) if self.matchday.is_some() => kickoff(group[0].at),
                _ => group[0].at,
            };
            if let Some(monday) = self.review_mondays(reviewed, at, &mut contracts_done, &mut history, &mut warnings, offers)? {
                sacked = Some(monday);
                break;
            }
            reviewed = reviewed.max(at);
            self.contracts_until(at, &mut contracts_done, &mut history)?;
            self.develop_until(at, &history)?;
            // Each Monday's board reviews before the matches after it (the sackings rule).
            self.review_boards_until(at, &history)?;
            self.review_ideas_until(at);
            self.finance_with(at, &mut history)?;
            if let Some(pool) = &pool
                && !group.iter().all(|event| ahead.contains_key(&event.id))
            {
                let mut batch = self.played_ahead(&coming[index..]);
                batch.retain(|event| !ahead.contains_key(&event.id));
                // The managed match's sheet comes in at its own stop: until then it is
                // played on the one the assistant will suggest there.
                let trusted = batch.iter().position(|event| event.at > target && self.is_managed(event));
                if let Some(at) = trusted {
                    let event = batch[at];
                    match self.sheet_on_trust(event, &history) {
                        Some(sheet) => {
                            let state = self.matchday.as_mut().expect("a managed match has matchday state");
                            state.lineups.insert(event.id, SubmittedLineup {
                                at: sheet_deadline(event.at),
                                lineup: sheet.clone(),
                            });
                            on_trust = Some((event.id, sheet));
                        }
                        None => {
                            batch.remove(at);
                        }
                    }
                }
                // A failure is left to be met in its turn.
                ahead.extend(pool.install(|| {
                    batch
                        .par_iter()
                        .filter_map(|event| Some((event.id, self.resolve(event, &history).ok()?)))
                        .collect::<Vec<_>>()
                }));
                if trusted.is_some()
                    && let Some((id, _)) = &on_trust
                {
                    let state = self.matchday.as_mut().expect("a managed match has matchday state");
                    state.lineups.remove(id);
                }
            }
            let resolved = group
                .iter()
                .map(|event| ahead.remove(&event.id).map_or_else(|| self.resolve(event, &history), Ok))
                .collect::<Result<Vec<_>, _>>()?;
            for (event, played) in resolved {
                if let DomainEventKind::FixturePlayed(result) = event.kind {
                    self.results.insert(event.id, result);
                }
                if let Some(played) = played {
                    history.record(kickoff(event.at), &played, &self.rng);
                    let state = self
                        .matchday
                        .as_mut()
                        .expect("a played fixture has matchday state");
                    state.played.insert(event.id, played);
                    if state
                        .paused
                        .as_ref()
                        .is_some_and(|paused| paused.fixture == event.id)
                    {
                        state.paused = None;
                    }
                }
                events.push(event);
            }
            // The history has them too, so a rebuild need not record every match again.
            history.built_of = self.history_matches();
            // A playoff stage or cup round published now ends the advance here: the next one
            // sees its fixtures (and any league match a draw moved), and where an advance
            // stops never changes what is played. A managed match in play finishes first,
            // so the stop never strands a half-time checkpoint; the published fixtures are
            // days away, and the history is rebuilt to include them.
            if self.publish_playoffs()? || self.publish_cup(group[0].at)? || self.publish_cups(group[0].at, cups::NOTICE)? {
                publish_stop = true;
                ahead.clear();
                history = self.rebuild_history(Some(history));
            }
            if publish_stop && !self.managed_in_play(group[0].at) {
                target = group[0].at;
                pause_at = None;
                break;
            }
        }
        if sacked.is_none() {
            let until = pause_at.map_or(target, |(event, _, _)| kickoff(event.at));
            sacked = self.review_mondays(reviewed, until, &mut contracts_done, &mut history, &mut warnings, offers)?;
        }
        events.extend(warnings.into_iter().map(|(at, club, band)| DomainEvent {
            id: EventId(WARNING_EVENT_BASE + at.seconds() as u64),
            at,
            kind: DomainEventKind::BoardWarning { club, band },
        }));
        if let Some(monday) = sacked {
            target = monday;
            pause_at = None;
        }
        let out = |at: SimInstant| self.matchday.as_ref().is_some_and(|state| state.managed_at(at).is_none());
        if out(target) && !out(from) {
            let state = self.matchday.as_mut().expect("a manager has matchday state");
            let club = state.managed_at(SimInstant::from_seconds(target.seconds() - 1)).expect("he had a club");
            // His plan and set-piece book were his club's.
            state.plan = None;
            state.takers = Takers::default();
            events.push(DomainEvent {
                id: EventId(SACKING_EVENT_BASE + target.seconds() as u64),
                at: target,
                kind: DomainEventKind::ManagerSacked { club },
            });
        }
        // A paused match keeps the attributes it kicked off with until it finishes.
        let developed_to = pause_at.map_or(target, |(event, _, _)| kickoff(event.at));
        self.contracts_until(developed_to.min(self.settled_to(target)), &mut contracts_done, &mut history)?;
        self.develop_until(developed_to, &history)?;
        self.review_boards_until(developed_to, &history)?;
        self.review_ideas_until(developed_to);
        self.finance_with(target, &mut history)?;
        events.extend(self.cost_events(from, target));
        events.extend(self.appeal_events(from, target));
        events.extend(self.sale_events(from, target));
        let paused = match pause_at {
            Some((event, fixture, second)) => {
                let checkpoint = self.simulate(&event, fixture, &history, second)?;
                self.matchday
                    .as_mut()
                    .expect("a managed fixture has matchday state")
                    .paused = Some(checkpoint);
                Some(event.id)
            }
            None => None,
        };
        self.now = target;
        self.keep_history(history);
        if through && sacked.is_none() && !ahead.is_empty() {
            self.ahead = Some(Ahead { inputs: self.ahead_inputs(), played: ahead, managed: on_trust });
        }
        Ok(AdvanceReport {
            from,
            now: self.now,
            events,
            completed_fixtures: self.completed_fixtures(),
            season_ended: target == self.season_end,
            paused,
        })
    }

    /// Play straight through: advances then play matches past each team-sheet stop ahead of
    /// their turn, on every worker, for the next advance to take in. The results are the
    /// same; it only pays when the next advance follows at once.
    pub fn play_through(&mut self) {
        self.through = true;
    }

    /// Drop the matches played past the last stop. Every command but a team sheet does.
    pub fn forget_ahead(&mut self) {
        self.ahead = None;
    }

    /// What the last advance played past its stop, if the world is still the one it was
    /// played from. The managed match is kept only if it was played with the sheet that
    /// came in.
    fn take_ahead(&mut self) -> (Early, Option<(EventId, Lineup)>) {
        let Some(mut kept) = self.ahead.take().filter(|kept| kept.inputs == self.ahead_inputs()) else {
            return Default::default();
        };
        if let Some((id, sheet)) = &kept.managed {
            let state = self.matchday.as_ref().expect("a managed match has matchday state");
            let submitted = state.lineups.get(id).is_some_and(|given| given.lineup == *sheet);
            if !submitted || state.paused.is_some() {
                kept.played.remove(id);
                kept.managed = None;
            }
        }
        (kept.played, kept.managed)
    }

    /// A fingerprint of what a match played ahead of its turn reads, but for the managed
    /// club's sheet and for what only a command changes (`forget_ahead`).
    fn ahead_inputs(&self) -> u64 {
        let mut hasher = std::hash::DefaultHasher::new();
        self.history_inputs().hash(&mut hasher);
        self.managed_club().map(|club| club.0).hash(&mut hasher);
        if let Some(state) = &self.matchday {
            format!("{:?} {:?}", state.plan, state.takers).hash(&mut hasher);
        }
        hasher.finish()
    }

    fn is_managed(&self, event: &ScheduledEvent) -> bool {
        let EventKind::Fixture(fixture) = event.kind else { return false };
        let managed = self.matchday.as_ref().and_then(|state| state.managed_at(kickoff(event.at)));
        managed.is_some_and(|club| [fixture.home, fixture.away].contains(&club))
    }

    /// The sheet the assistant will suggest at a managed match's deadline, once every
    /// earlier match of the club is in `history`.
    fn sheet_on_trust(&self, event: &ScheduledEvent, history: &History) -> Option<Lineup> {
        let EventKind::Fixture(fixture) = event.kind else { return None };
        let state = self.matchday.as_ref()?;
        let at = kickoff(event.at);
        let club = state.managed_at(at)?;
        let readiness = self.readiness(state, &[club], at, history);
        let injured = self.injured(state, &[club], at, sheet_deadline(event.at), history);
        self.suggestion(state, club, event, fixture, &readiness, &injured, history).ok()
    }

    /// The fixtures that can be played now: the first group's, and those after it whose
    /// clubs have no match left to play first, up to the next Monday or contract date. A
    /// match reads only its own two clubs' records and what those dates change, so it comes
    /// out the same as in its turn (a newly published round discards them).
    fn played_ahead<'a>(&self, groups: &[&'a [ScheduledEvent]]) -> Vec<&'a ScheduledEvent> {
        let Some((&first, later)) = groups.split_first() else {
            return Vec::new();
        };
        let EventKind::Fixture(_) = first[0].kind else {
            return Vec::new();
        };
        let mut batch: Vec<&ScheduledEvent> = first.iter().collect();
        if self.matchday.is_none() {
            return batch;
        }
        let mut busy: BTreeSet<TeamId> = BTreeSet::new();
        for event in first {
            if let EventKind::Fixture(f) = event.kind {
                busy.extend([f.home, f.away]);
            }
        }
        let from = kickoff(first[0].at);
        let monday = board::board_monday(SimInstant::from_seconds(from.seconds() + 1));
        let develops = self.development().is_some();
        for &group in later {
            // A month's end only marks the date: the books post on their own clock, and no
            // match reads them.
            let fixtures = || group.iter().filter(|event| event.kind != EventKind::MonthBoundary);
            let Some(event) = fixtures().next() else { continue };
            let at = kickoff(event.at);
            if fixtures().any(|event| !matches!(event.kind, EventKind::Fixture(_)))
                || at >= monday
                || (develops && develop::monday_index(at) != develop::monday_index(from))
                || !self.contract_events(from, at).is_empty()
            {
                break;
            }
            for event in fixtures() {
                let EventKind::Fixture(f) = event.kind else { unreachable!("fixtures only") };
                // Both clubs are taken from here on, whether or not this one can be played.
                let free = busy.insert(f.home) & busy.insert(f.away);
                if free {
                    batch.push(event);
                }
            }
        }
        batch
    }

    fn resolve(
        &self,
        event: &ScheduledEvent,
        history: &History,
    ) -> Result<(DomainEvent, Option<PlayedFixture>), WorldError> {
        let rule_id = |kind| {
            self.rules
                .at(kind, Some(STUB_COMPETITION), event.at, event.at)
                .map(|row| row.id)
        };
        let mut played = None;
        let kind = match event.kind {
            EventKind::RuleEffective(id) => DomainEventKind::RuleEffective(id),
            EventKind::MonthBoundary => DomainEventKind::MonthBoundary,
            EventKind::SeasonEnd => DomainEventKind::SeasonEnded,
            EventKind::RegistrationDeadline => DomainEventKind::RegistrationClosed {
                transfer_rule: rule_id(RuleKind::TransferRegulations)?,
            },
            EventKind::Fixture(fixture) => {
                let laws_at = if self.matchday.is_some() {
                    kickoff(event.at)
                } else {
                    event.at
                };
                let laws = self
                    .rules
                    .at(
                        RuleKind::LawsOfGame,
                        Some(STUB_COMPETITION),
                        laws_at,
                        laws_at,
                    )?
                    .id;
                let score = if let Some(state) = &self.matchday {
                    let detail = self
                        .simulate(event, fixture, history, MATCH_SECONDS)?
                        .finish(&state.cast(event.id, fixture, laws_at).players);
                    let score = detail.score(fixture);
                    played = Some(detail);
                    score
                } else {
                    Score {
                        home: self.rng.stub_score(event.id.0, 0),
                        away: self.rng.stub_score(event.id.0, 1),
                    }
                };
                DomainEventKind::FixturePlayed(FixtureResult { laws, score })
            }
        };
        Ok((
            DomainEvent {
                id: event.id,
                at: event.at,
                kind,
            },
            played,
        ))
    }

    pub fn state_hash(&self) -> u128 {
        let mut hash = Xxh3::new();
        hash.update(b"touchline.stub.v2");
        hash.update(&RNG_ALGORITHM_ID.to_le_bytes());
        hash.update(&self.seed.to_le_bytes());
        hash.update(&self.now.seconds().to_le_bytes());
        hash.update(&(self.rules.rows().len() as u64).to_le_bytes());
        for rule in self.rules.rows() {
            hash.update(&rule.id.0.to_le_bytes());
            hash.update(&rule.competition.map_or(0, |id| id.0).to_le_bytes());
            hash.update(&rule.effective_from.seconds().to_le_bytes());
            hash.update(&[u8::from(rule.effective_to.is_some())]);
            if let Some(end) = rule.effective_to {
                hash.update(&end.seconds().to_le_bytes());
            }
            hash.update(&rule.public_at.seconds().to_le_bytes());
            match rule.payload {
                RulePayload::LawsOfGame {
                    named_substitutes,
                    substitutions,
                    substitution_windows,
                } => {
                    hash.update(&[1, named_substitutes, substitutions, substitution_windows]);
                }
                RulePayload::Development { model } => hash.update(&[3, model]),
                RulePayload::Discipline { model } => hash.update(&[4, model]),
                RulePayload::Training { model } => hash.update(&[5, model]),
                RulePayload::Morale { model } => hash.update(&[6, model]),
                RulePayload::Board { model } => hash.update(&[7, model]),
                RulePayload::Contracts { model } => hash.update(&[8, model]),
                RulePayload::FaCup { model } => hash.update(&[9, model]),
                RulePayload::Environment { model } => hash.update(&[10, model]),
                RulePayload::Finance { model } => hash.update(&[12, model]),
                RulePayload::Spending { model } => hash.update(&[13, model]),
                RulePayload::Regulation { model, enforced } => hash.update(&[14, model, u8::from(enforced)]),
                RulePayload::Market { model } => hash.update(&[15, model]),
                RulePayload::Scouting { model } => hash.update(&[16, model]),
                RulePayload::Staff { model } => hash.update(&[17, model]),
                RulePayload::Youth { model } => hash.update(&[20, model]),
                RulePayload::Owners { model } => hash.update(&[21, model]),
                RulePayload::Cases { model } => hash.update(&[18, model]),
                RulePayload::Ideas { model } => hash.update(&[19, model]),
                RulePayload::Tickets { model } => hash.update(&[22, model]),
                RulePayload::Cups { model } => hash.update(&[23, model]),
                RulePayload::Europe { model } => hash.update(&[24, model]),
                RulePayload::Facilities { model } => hash.update(&[25, model]),
                RulePayload::Challenge { model, kind } => hash.update(&[26, model, kind as u8]),
                RulePayload::CaseDecision { id, team, decision } => {
                    hash.update(&[11]);
                    hash.update(&id.to_le_bytes());
                    hash.update(&team.0.to_le_bytes());
                    hash.update(&serde_json::to_vec(&decision).expect("serializable decision"));
                }
                RulePayload::TransferRegulations { clearance_days } => {
                    hash.update(&[2, clearance_days])
                }
            }
        }
        hash.update(&(self.calendar.len() as u64).to_le_bytes());
        for event in &self.calendar {
            hash.update(&event.id.0.to_le_bytes());
            hash.update(&event.at.seconds().to_le_bytes());
            match event.kind {
                EventKind::MonthBoundary => hash.update(&[1]),
                EventKind::SeasonEnd => hash.update(&[2]),
                EventKind::RegistrationDeadline => hash.update(&[4]),
                EventKind::RuleEffective(id) => {
                    hash.update(&[5]);
                    hash.update(&id.0.to_le_bytes());
                }
                EventKind::Fixture(fixture) => {
                    hash.update(&[3]);
                    hash.update(&fixture.home.0.to_le_bytes());
                    hash.update(&fixture.away.0.to_le_bytes());
                    if let Some(result) = self.results.get(&event.id) {
                        hash.update(&[1, result.score.home, result.score.away]);
                        hash.update(&result.laws.0.to_le_bytes());
                    } else {
                        hash.update(&[0]);
                    }
                }
            }
        }
        // Only careers with the finance rule have books, so no other hash moves.
        if let Some(books) = &self.finance {
            hash.update(b"touchline.finance.v1");
            hash_json(&mut hash, books.log());
        }
        if let Some(state) = &self.matchday {
            hash.update(b"touchline.english-test.v1");
            // Canonical integer keys and values, so this cannot fail.
            hash_json(&mut hash, state);
        }
        hash.digest128()
    }
}

/// Add `value`'s JSON to the hash, as if it were serialised whole and then added, without
/// building the text first (xxh3 gives the same digest however its input is split).
fn hash_json<T: serde::Serialize + ?Sized>(hash: &mut Xxh3, value: &T) {
    struct Sink<'a>(&'a mut Xxh3);
    impl std::io::Write for Sink<'_> {
        fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
            self.0.update(bytes);
            Ok(bytes.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut out = std::io::BufWriter::with_capacity(64 * 1024, Sink(hash));
    serde_json::to_writer(&mut out, value).expect("the state serialises");
    std::io::Write::flush(&mut out).expect("hashing cannot fail");
}

/// Fit players a club always has in an injury crisis (see `World::injured`).
const CRISIS_KEEPERS: usize = 1;
const CRISIS_OUTFIELD: usize = 13;

/// The opponent's most probable XI (spec 03 §5.8 step 2): each player's habit of
/// starting, `Σ w·started / (Σ w + 1)` over the matches seen, zero if known to be out,
/// then the eleven who fill the formation's positions best by that habit, less the
/// staff's cost of playing a man out of position (`career::best_xi`), in slot order.
fn likely_xi(
    state: &MatchdayState,
    team: TeamId,
    formation: v2::Formation,
    starts: &BTreeMap<PersonId, f64>,
    habit: f64,
    out: &BTreeSet<PersonId>,
    rng: &WorldRng,
) -> Vec<brief::LikelyStarter> {
    let p = |id: &PersonId| starts.get(id).copied().unwrap_or(0.0) / habit;
    let mut squad: Vec<&Player> = state.players.values().filter(|pl| pl.team == team).collect();
    squad.sort_by(|a, b| p(&b.id).total_cmp(&p(&a.id)).then(a.id.cmp(&b.id)));
    let fit: Vec<&Player> = squad.iter().copied().filter(|pl| !out.contains(&pl.id)).collect();
    // The regulars' XI with nobody out: a player who fills in for an absent regular
    // inherits the regular's place, so his slot is at least as likely as theirs.
    // The habit is a share of starts, not ability, so only familiarity is charged.
    let regulars = v2::career::best_xi(rng, &squad, formation, 6, |pl| p(&pl.id));
    let likely = v2::career::best_xi(rng, &fit, formation, 6, |pl| p(&pl.id));
    let slots = formation.positions();
    likely
        .iter()
        .enumerate()
        .map(|(k, id)| {
            let pl = &state.players[id];
            let regular = regulars.get(k).map_or(0.0, p);
            brief::LikelyStarter {
                person: pl.id,
                name: pl.name.clone(),
                position: pl.position,
                slot: slots.get(k).copied(),
                p_start: p(id).max(regular) as f32,
            }
        })
        .collect()
}

/// Each player who joined during the career or has changed club, with each club from the
/// date he joined it, oldest first (the first from the start of time): a player who
/// joined during the career was nowhere before it.
fn club_spells(state: &MatchdayState) -> BTreeMap<PersonId, Vec<(SimInstant, TeamId)>> {
    let mut spells = BTreeMap::new();
    for player in state.players.values() {
        if let Some(joined) = player.joined {
            spells.insert(player.id, vec![
                (SimInstant::from_seconds(i64::MIN / 2), TeamId::NONE),
                (joined.at, player.origin()),
            ]);
        }
    }
    for change in &state.moves {
        let person = spells.entry(change.person)
            .or_insert_with(|| vec![(SimInstant::from_seconds(i64::MIN / 2), change.from)]);
        person.push((change.at, change.to));
    }
    spells
}

pub(crate) fn kickoff(result_at: SimInstant) -> SimInstant {
    SimInstant::from_seconds(result_at.seconds() - KICKOFF_TO_RESULT)
}

/// The instant a managed match reaches `second` (one of the stops).
fn stop(result_at: SimInstant, second: u32) -> SimInstant {
    SimInstant::from_seconds(kickoff(result_at).seconds() + i64::from(second))
}

/// The calendar's note of a dated rule.
fn rule_event(row: &RuleRow) -> ScheduledEvent {
    ScheduledEvent {
        id: EventId(RULE_EVENT_BASE + row.id.0),
        at: row.effective_from,
        kind: EventKind::RuleEffective(row.id),
    }
}

/// The season an instant falls in, named by the year it starts (seasons turn on 1 July).
pub(crate) fn season_of(at: SimInstant) -> u16 {
    let date = at.to_london();
    (date.year() - i32::from(date.month() < 7)) as u16
}

fn sheet_deadline(result_at: SimInstant) -> SimInstant {
    SimInstant::from_seconds(kickoff(result_at).seconds() - SHEET_BEFORE_KICKOFF)
}

fn london_time(year: i32, month: u32, day: u32, hour: u32) -> SimInstant {
    let local = NaiveDate::from_ymd_opt(year, month, day)
        .and_then(|date| date.and_hms_opt(hour, 0, 0))
        .expect("stub dates are valid");
    SimInstant::from_london(local)
        .single()
        .expect("stub dates are unambiguous")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::calibration::play_out;

    /// Matches played ahead on workers, and the history kept and carried over between
    /// calls, give what playing in turn from a fresh history does.
    #[test]
    fn playing_ahead_and_keeping_the_history_change_nothing() {
        let run = |workers: WorkerCount| {
            let mut world = World::new_league(crate::ENGLAND, 4, TeamId(102), MatchEngine::V2).unwrap();
            Systems { contracts: true, ..Systems::new_career(MatchEngine::V2) }.enable(&mut world).unwrap();
            let end = SimInstant::from_seconds(world.now.seconds() + 75 * 86_400);
            while world.now <= end {
                if let Some(view) = world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    world.submit_lineup(fixture.id, lineup).unwrap();
                }
                world.advance(Until::FullTime, workers).unwrap();
            }
            world
        };
        let (one, many) = (run(WorkerCount::ONE), run("8".parse().unwrap()));
        assert_eq!(one.state_hash(), many.state_hash());
        let (kept, fresh) = (many.history(), many.history_before(None));
        let at = SimInstant::from_seconds(many.now.seconds() + 3 * 86_400);
        for player in many.matchday.as_ref().unwrap().players.values() {
            assert_eq!(kept.spells(player.id, at, &many.rng), fresh.spells(player.id, at, &many.rng));
            assert_eq!(
                kept.readiness(player.id, player.team, at, &many.rng),
                fresh.readiness(player.id, player.team, at, &many.rng),
            );
        }
    }

    /// Playing straight through takes in what each advance played past its stop, or plays it
    /// again when the manager changed something, and never changes a result.
    #[test]
    fn playing_through_the_stops_changes_nothing() {
        // The career after ten managed matches, and how many of them the advance before had
        // already played on the sheet that came in.
        let run = |systems: Systems, workers: WorkerCount, through: bool| {
            let mut world = World::new_league(crate::ENGLAND, 8, TeamId(101), MatchEngine::V2).unwrap();
            systems.enable(&mut world).unwrap();
            if through {
                world.play_through();
            }
            let (mut taken, mut sheets) = (0, 0);
            while sheets < 10 {
                if let Some(view) = world.matchday_view().unwrap()
                    && view.at_deadline
                    && !view.sheet_submitted
                    && let (Some(fixture), Some(mut lineup)) = (view.next_fixture, view.lineup)
                {
                    sheets += 1;
                    let trusted = world.ahead.as_ref().and_then(|ahead| ahead.managed.clone());
                    if let Some((id, sheet)) = &trusted {
                        assert_eq!((*id, sheet), (fixture.id, &lineup), "the assistant's own sheet");
                    }
                    // Every third sheet is the manager's own: his last substitute stays home.
                    // Every fourth match he picks another plan.
                    let own = sheets % 3 == 0;
                    if own {
                        lineup.bench.pop();
                    }
                    world.submit_lineup(fixture.id, lineup).unwrap();
                    let replanned = sheets % 4 == 0;
                    if replanned {
                        let press = if sheets % 8 == 0 { 0.9 } else { 0.2 };
                        world.set_plan(Plan { press, ..Plan::default() }).unwrap();
                    }
                    let kept = world.take_ahead();
                    let used = kept.1.is_some();
                    assert!(!used || !(own || replanned), "played on another sheet or plan");
                    assert_eq!(used, kept.0.contains_key(&fixture.id));
                    taken += usize::from(used);
                    if !kept.0.is_empty() {
                        world.ahead = Some(Ahead { inputs: world.ahead_inputs(), played: kept.0, managed: kept.1 });
                    }
                }
                world.advance(Until::FullTime, workers).unwrap();
            }
            (world.state_hash(), taken)
        };
        let career = Systems::new_career(MatchEngine::V2);
        for systems in [career, Systems { contracts: true, development: true, ..career }] {
            let (stepped, none) = run(systems, WorkerCount::ONE, false);
            let (through, taken) = run(systems, "8".parse().unwrap(), true);
            assert_eq!(stepped, through);
            assert_eq!(none, 0);
            assert!(taken >= 3, "{taken} managed matches were played ahead");
        }
    }

    #[test]
    fn english_environment_requires_new_v2_rules_and_confidence() {
        let new = |pack, engine| {
            let mut world = World::new_league(pack, 5, TeamId(101), engine).unwrap();
            Systems::new_career(engine).enable(&mut world).unwrap();
            world
        };
        let revision = |world: &World| {
            world.calendar.iter().find_map(|event| {
                let EventKind::Fixture(f) = event.kind else { return None };
                // The calendar also holds results imported before the career started.
                if kickoff(event.at) < world.now() {
                    return None;
                }
                let laws = world.laws(event).unwrap();
                Some(v2::career::kick_off_rules([f.home, f.away], laws))
            }).unwrap()
        };
        let mut world = new(crate::ENGLAND, MatchEngine::V2);
        assert_eq!(revision(&world), 18);
        let hash = world.state_hash();
        let mut rows = world.rules.rows().to_vec();
        rows.retain(|row| row.payload.kind() != RuleKind::Environment);
        world.rules = RuleSet::new(rows).unwrap();
        assert_ne!(world.state_hash(), hash);
        assert_eq!(revision(&world), 17);
        assert_eq!(revision(&new(crate::PREMIER_LEAGUE, MatchEngine::V2)), 17);
        let v1 = new(crate::ENGLAND, MatchEngine::V1);
        assert!(v1.rules.rows().iter().all(|row| row.payload.kind() != RuleKind::Environment));

        let mut world = World::new_league(crate::ENGLAND, 5, TeamId(101), MatchEngine::V2).unwrap();
        let mut systems = Systems::new_career(MatchEngine::V2);
        systems.morale = false;
        systems.enable(&mut world).unwrap();
        assert_eq!(revision(&world), 16);
    }

    /// A full season: nobody injured at kick-off plays (outside an injury crisis), every
    /// player who cannot continue is replaced at the next whole minute when the laws allow,
    /// and injuries keep their players out until they are due back.
    #[test]
    fn injuries_keep_players_out_and_force_changes() {
        let mut world = World::new_premier_league(21, TeamId(102), MatchEngine::V1).unwrap();
        play_out(&mut world, WorkerCount::ONE).unwrap();
        world.check().unwrap();
        let state = world.matchday().unwrap();
        let history = world.history();
        let (mut injuries, mut forced, mut limping) = (0, 0, 0);
        for event in &world.calendar {
            let (EventKind::Fixture(fixture), Some(played)) =
                (event.kind, state.played.get(&event.id))
            else {
                continue;
            };
            let at = kickoff(event.at);
            let teams = [fixture.home, fixture.away];
            let injured = world.injured(state, &teams, at, at, &history);
            for appearance in &played.appearances {
                assert!(!injured.contains(&appearance.person), "{event:?} {appearance:?}");
            }
            let laws = world.laws(event).unwrap();
            for injury in played.injuries.iter().filter(|injury| injury.removed) {
                injuries += 1;
                let team = state.players[&injury.person].team;
                let change = played.substitutions.iter().find(|c| c.off == injury.person);
                let next_minute = (injury.second / 60 + 1) * 60;
                match change {
                    Some(change) => {
                        assert!(change.second <= next_minute.max(STOPS[0]), "{injury:?}");
                        forced += 1;
                    }
                    None => {
                        // He stayed on only if the laws ruled a change out or time ran out.
                        let ours: Vec<_> = played
                            .substitutions
                            .iter()
                            .filter(|c| state.players[&c.off].team == team)
                            .collect();
                        let windows: BTreeSet<_> = ours
                            .iter()
                            .map(|c| c.second)
                            .filter(|&s| s != HALF_SECONDS)
                            .collect();
                        assert!(
                            next_minute > 89 * 60
                                || ours.len() >= laws.substitutions
                                || windows.len() >= laws.windows,
                            "{event:?} {injury:?}"
                        );
                        limping += 1;
                    }
                }
            }
        }
        assert!(injuries > 50, "{injuries} injuries that stopped play");
        assert!(forced > limping, "{forced} forced changes, {limping} played on");
    }

    /// The brief over a season: how often it names a weakness against each club, and
    /// whether the named clubs truly concede more on that route (their full-season rate
    /// from replays, which the brief only sampled).
    #[test]
    #[ignore]
    fn diag_brief_over_a_season() {
        let mut world = World::new_premier_league(21, TeamId(102), MatchEngine::V2).unwrap();
        while world.completed_fixtures() < 300 {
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
        let (event, _) = world.managed_fixtures().find(|(e, _)| e.at > world.now).unwrap();
        let (mut named, mut hits) = (0, 0);
        for &club in state.clubs.keys() {
            if club == state.managed {
                continue;
            }
            let brief = world.brief_on(event, club, club).unwrap();
            // The club's rate over every v2 match it has played.
            let mut rates = [0.0; brief::ROUTES.len()];
            let mut n = 0.0;
            for e in &world.calendar {
                let EventKind::Fixture(f) = e.kind else { continue };
                if (f.home != club && f.away != club) || !state.played.contains_key(&e.id) {
                    continue;
                }
                let Some(replay) = world.replay(e.id).unwrap() else { continue };
                n += 1.0;
                for shot in brief::conceded(&replay.output, usize::from(f.away == club)) {
                    rates[brief::ROUTES.iter().position(|&r| r == shot.route).unwrap()] += shot.xg;
                }
            }
            let line: Vec<String> = brief
                .readings
                .iter()
                .zip(rates)
                .map(|(r, total)| format!("{:.2}/{:.2}/{:.0}%", r.seen, total / n, 100.0 * r.probability))
                .collect();
            if let Some(w) = &brief.weakness {
                named += 1;
                let r = brief::ROUTES.iter().position(|&x| x == w.reading.route).unwrap();
                if rates[r] / n > w.reading.league {
                    hits += 1;
                }
            }
            eprintln!(
                "{:<26} {:?} {} weakness {:?}",
                brief.name,
                brief.confidence,
                line.join("  "),
                brief.weakness.as_ref().map(|w| w.reading.route)
            );
        }
        eprintln!("named {named}, above the league over the season {hits}");
    }

    /// Spec 11 on v2 careers: a fixture replayed from what was known at its kick-off
    /// gives the record's shots (V-DET); the paused match shows nothing past its stop
    /// (V-PEEK); and a change made there leaves everything already shown as it was
    /// (V-ROLLBACK).
    #[test]
    fn replays_reproduce_v2_fixtures() {
        let mut world = World::new_premier_league(21, TeamId(102), MatchEngine::V2).unwrap();
        let (mut managed, mut stops, mut speeds, mut stray) = (0, 0, Vec::new(), 0);
        while managed < 3 {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            let report = world.advance(Until::NextStop, WorkerCount::ONE).unwrap();
            let Some(id) = report.paused else {
                if world.matchday().unwrap().played.keys().any(|id| {
                    world.managed_fixtures().any(|(event, _)| event.id == *id)
                }) {
                    managed = world
                        .managed_fixtures()
                        .filter(|(event, _)| world.matchday().unwrap().played.contains_key(&event.id))
                        .count();
                }
                continue;
            };
            let second = world.matchday().unwrap().paused.as_ref().unwrap().second;
            let feed = world.match_feed(id).unwrap().expect("a v2 match");
            assert!(!feed.finished);
            assert_eq!(feed.until, second);
            assert_eq!(feed.added_min[1], None);
            let clock = |t| crate::v2::feed::clock(feed.second_half_at, t);
            assert!(feed.frames.iter().all(|f| clock(f.t) < second as f32));
            assert!(feed.events.iter().all(|e| clock(e.t) < second as f32));
            // One reading a minute, none past the stop. Legs only go before halftime.
            assert_eq!(feed.energy.len(), (feed.frames.last().unwrap().t / 60.0) as usize + 1);
            assert!(feed.energy.iter().all(|m| m.len() == 22 && m.iter().all(|e| (20..=100).contains(e))));
            for minutes in feed.energy[..45].windows(2) {
                assert!(minutes[0].iter().zip(&minutes[1]).all(|(a, b)| a >= b || feed.events.iter().any(|e| {
                    e.kind == crate::v2::EventKind::Sub && e.t < 2_700.0
                })));
            }
            let sum = |m: &[u8]| m.iter().map(|&e| u32::from(e)).sum::<u32>();
            assert!(sum(&feed.energy[44]) < sum(&feed.energy[0]));
            if second == 60 * 60 {
                stops += 1;
                let mut plan = world.matchday().unwrap().plan.unwrap_or_default();
                plan.press = 0.9;
                plan.line = 0.6;
                world.set_plan(plan).unwrap();
                world.advance(Until::NextStop, WorkerCount::ONE).unwrap();
                let later = world.match_feed(id).unwrap().unwrap();
                assert!(later.frames.len() > feed.frames.len());
                for (a, b) in feed.frames.iter().zip(&later.frames) {
                    assert_eq!((a.t, &a.players, a.ball), (b.t, &b.players, b.ball));
                }
                assert_eq!(later.energy[..feed.energy.len()], feed.energy);
                let n = feed.events.len();
                assert_eq!(
                    feed.events.iter().map(|e| (e.t, e.kind, e.actor)).collect::<Vec<_>>(),
                    later.events[..n].iter().map(|e| (e.t, e.kind, e.actor)).collect::<Vec<_>>()
                );
            }
        }
        assert_eq!(stops, 3);
        let state = world.matchday().unwrap();
        let mut replayed = 0;
        for (id, played) in &state.played {
            let replay = world.replay(*id).unwrap().expect("a v2 fixture");
            assert_eq!(replay.shots, played.shots, "{id:?}");
            let feed = replay.feed(state);
            assert!(feed.finished);
            assert_eq!(feed.added_min[1], Some(replay.output.added_min[1]));
            let goals = [0, 1].map(|side| {
                played.shots.iter().filter(|s| s.goal && s.team == feed.teams[side].team).count()
            });
            assert_eq!(feed.score.map(usize::from), goals, "{id:?}");
            for pair in feed.frames.windows(2) {
                let dt = f64::from(pair[1].t - pair[0].t);
                // Half-time is a cut: the viewer shows its panel, not the walk back.
                if dt <= 0.0 || (pair[0].t < feed.second_half_at) != (pair[1].t < feed.second_half_at) {
                    continue;
                }
                for k in 0..22 {
                    let (a, b) = (&pair[0].players[2 * k..2 * k + 2], &pair[1].players[2 * k..2 * k + 2]);
                    if a[0] < 0 || b[0] < 0 {
                        continue;
                    }
                    let d = f64::from(a[0] - b[0]).hypot(f64::from(a[1] - b[1])) / 10.0;
                    speeds.push(d / dt);
                    // Only the player taking the ball may outrun a sprinter: the engine
                    // puts a receiver or a loose ball's winner on it, and the viewer's
                    // speed cap has him arrive a moment after it.
                    if d / dt > 10.5 && pair[1].carrier != Some(k as u8) {
                        stray += 1;
                    }
                }
            }
            replayed += 1;
        }
        assert!(replayed >= 20, "{replayed}");
        // The brief for the next match reads only matches already played.
        let brief = world.brief().unwrap().expect("a next match");
        assert!(!brief.seen.is_empty() && brief.seen.len() <= 12);
        assert!(brief.seen.iter().all(|id| state.played.contains_key(id)));
        assert_eq!(brief.likely_xi.len(), 11);
        let keepers = brief.likely_xi.iter().filter(|s| s.position == Position::Goalkeeper);
        assert_eq!(keepers.count(), 1);
        assert!(brief.likely_xi.iter().all(|s| !brief.out.contains(&s.person)));
        assert!(brief.likely_xi.iter().all(|s| state.players[&s.person].team == brief.opponent));
        let shapes: f32 = brief.shapes.iter().map(|(_, p)| p).sum();
        assert!(shapes > 0.5 && shapes <= 1.0 + 1e-6);
        assert_eq!(brief.readings.len(), brief::ROUTES.len());
        speeds.sort_by(f64::total_cmp);
        let q = |p: f64| speeds[((speeds.len() - 1) as f64 * p) as usize];
        // Restarts are staged over their dead time, so dots move at football speeds.
        assert!((2.0..4.5).contains(&q(0.5)) && q(0.99) < 8.0, "{} {}", q(0.5), q(0.99));
        assert!(stray * 10_000 <= speeds.len(), "{stray} of {}", speeds.len());
    }

    /// Knockout fixtures in a career (M4a D3a): a tie level after 90 minutes plays extra
    /// time on the record as well as in v2, every decided tie has a winner, appearances
    /// run to 120 minutes, and the replay reproduces the saved shots.
    #[test]
    fn career_knockouts_play_extra_time_and_penalties() {
        let mut world =
            World::new_league(crate::league::ENGLAND, 5, TeamId(102), MatchEngine::V2).unwrap();
        // Decided ties between pool clubs on consecutive evenings: the eliminators and
        // the final of ten seasons' playoff blocks, all in the Championship's range.
        let first = kickoff(
            world.calendar.iter().find(|e| matches!(e.kind, EventKind::Fixture(_)) && e.at > world.now).unwrap().at,
        );
        let mut ties = Vec::new();
        for n in 0..24_u64 {
            let edition = 1 + n / 3;
            let stage = [0, 1, 6][(n % 3) as usize];
            let id = EventId(edition * SEASON_EVENT_SPACING + 2_900 + stage);
            let home = TeamId(801 + (n % 12) * 2);
            let away = TeamId(802 + (n % 12) * 2);
            let start = SimInstant::from_seconds(first.seconds() + (n as i64 + 1) * 86_400);
            ties.push(id);
            world.calendar.push(ScheduledEvent::at_kickoff(id, start, Fixture { home, away }));
        }
        world.calendar.sort_by_key(|event| (event.at, event.kind.phase(), event.id));
        let last = world.calendar.iter().filter(|e| ties.contains(&e.id)).map(|e| e.at).max().unwrap();
        while world.now < last {
            if let Some(view) = world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup)
                && view.at_deadline
                && !view.sheet_submitted
            {
                world.submit_lineup(fixture.id, lineup).unwrap();
            }
            world.advance(Until::Instant(last), WorkerCount::ONE).unwrap();
        }
        let state = world.matchday().unwrap();
        let mut extra = 0;
        for id in &ties {
            let event = *world.calendar.iter().find(|e| e.id == *id).unwrap();
            let EventKind::Fixture(fixture) = event.kind else { unreachable!() };
            let played = &state.played[id];
            let score = world.results[id].score;
            assert_eq!(score, played.score(fixture));
            let decided = played.knockout().expect("a decided tie");
            let minutes = |team| {
                played.appearances.iter().filter(|a| a.team == team).map(|a| u32::from(a.minutes)).sum::<u32>()
            };
            if decided.extra_time {
                extra += 1;
                assert_eq!((minutes(fixture.home), minutes(fixture.away)), (1320, 1320));
                assert_eq!(played.end(), crate::engine::EXTRA_END);
                match decided.shootout {
                    Some([h, a]) => {
                        assert_eq!(score.home, score.away);
                        assert_eq!(decided.winner, u8::from(a > h));
                    }
                    None => assert_eq!(decided.winner, u8::from(score.away > score.home)),
                }
                let late = played.shots.iter().filter(|shot| shot.second >= MATCH_SECONDS).count();
                let subs_late = played.substitutions.iter().filter(|c| c.second >= MATCH_SECONDS).count();
                assert!(played.shots.iter().all(|shot| shot.second < crate::engine::EXTRA_END));
                eprintln!("{id:?} {score:?} {decided:?}: {late} shots and {subs_late} changes in extra time");
            } else {
                assert_ne!(score.home, score.away);
                assert_eq!(decided.winner, u8::from(score.away > score.home));
                assert_eq!((minutes(fixture.home), minutes(fixture.away)), (990, 990));
            }
            // The settlement rides in the saved plans: it reads back as written.
            let json = serde_json::to_string(played).unwrap();
            let back: crate::matchday::PlayedFixture = serde_json::from_str(&json).unwrap();
            assert_eq!(back.knockout(), Some(decided));
            assert_eq!(back.end(), played.end());
            // The replay is the saved match, extra time and all.
            let replay = world.replay(*id).unwrap().expect("a v2 fixture");
            assert_eq!(replay.shots, played.shots, "{id:?}");
            assert_eq!(replay.output.knockout.and_then(|k| k.winner), Some(decided.winner));
        }
        assert!(extra > 0, "some tie went to extra time");
        world.check().unwrap();
    }
}
