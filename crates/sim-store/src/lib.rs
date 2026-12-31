use std::{fs, path::Path, time::Duration};

use rusqlite::{Connection, OpenFlags, OptionalExtension, TransactionBehavior, params};
use sim_core::{
    AdvanceReport, EventId, EventKind, Fixture, FixtureResult, Lineup,
    RNG_ALGORITHM_ID, RuleId, RuleRow, ScheduledEvent, Score, SimInstant, Substitution, TeamId,
    Until, WorkerCount, World, WorldError,
    real_squads::RealSquads,
    v2::{Plan, Takers, career::MatchEngine},
};

mod copies;
mod finance;
mod matchday;
pub mod pages;
mod session;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod cup_tests;
#[cfg(test)]
mod ticket_tests;
#[cfg(test)]
mod facility_tests;
#[cfg(test)]
mod challenge_tests;

pub use copies::{backup, migrate, recovery_point, rotate_backups};
pub use finance::{FinanceCommand, finance, saved_balances};
pub use session::Session;

const APPLICATION_ID: i32 = 0x544f_5543; // TOUC
const SCHEMA_VERSION: i32 = 12;
/// The oldest schema that may play matches. Schema 9 only adds stored attributes for
/// seeded players, which a schema 8 career doesn't have, so schema 8 careers play on
/// without a migration.
const PLAYABLE_SCHEMA: i32 = 8;

#[derive(Debug)]
pub struct Career {
    pub world: World,
    pub revision: u64,
}

#[derive(Clone, Copy, Debug)]
pub struct AdvanceCommand {
    pub id: u64,
    pub until: Until,
    pub seen_revision: Option<u64>,
}

impl AdvanceCommand {
    pub fn new(until: Until) -> Result<Self, StoreError> {
        Ok(Self {
            id: command_id()?,
            until,
            seen_revision: None,
        })
    }
}

#[derive(Debug)]
pub struct LineupCommand {
    pub id: u64,
    pub fixture: EventId,
    pub lineup: Lineup,
    pub seen_revision: Option<u64>,
}

impl LineupCommand {
    pub fn new(fixture: EventId, lineup: Lineup, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self {
            id: command_id()?,
            fixture,
            lineup,
            seen_revision: Some(seen_revision),
        })
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SubstituteCommand {
    pub id: u64,
    pub fixture: EventId,
    pub change: Substitution,
    pub seen_revision: u64,
}

impl SubstituteCommand {
    pub fn new(
        fixture: EventId,
        change: Substitution,
        seen_revision: u64,
    ) -> Result<Self, StoreError> {
        Ok(Self {
            id: command_id()?,
            fixture,
            change,
            seen_revision,
        })
    }
}

#[derive(Debug)]
pub struct PlanCommand {
    pub id: u64,
    pub plan: Plan,
    pub seen_revision: u64,
}

pub struct TakersCommand {
    pub id: u64,
    pub takers: Takers,
    pub seen_revision: u64,
}

pub struct WorkloadCommand {
    pub id: u64,
    pub workload: sim_core::training::Workload,
    pub seen_revision: u64,
}

impl WorkloadCommand {
    pub fn new(workload: sim_core::training::Workload, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, workload, seen_revision })
    }
}

/// A conversation with one of the managed club's players (morale model 3).
pub struct TalkCommand {
    pub id: u64,
    pub person: sim_core::PersonId,
    pub intent: sim_core::talk::Intent,
    pub tone: sim_core::talk::Tone,
    pub promise: Option<sim_core::talk::Promise>,
    pub seen_revision: u64,
}

impl TalkCommand {
    pub fn new(
        person: sim_core::PersonId,
        intent: sim_core::talk::Intent,
        tone: sim_core::talk::Tone,
        promise: Option<sim_core::talk::Promise>,
        seen_revision: u64,
    ) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, person, intent, tone, promise, seen_revision })
    }
}

/// The manager answers a question after his match.
#[derive(Clone, Copy, Debug)]
pub struct PressCommand {
    pub id: u64,
    pub topic: sim_core::press::Topic,
    /// The player it was about.
    pub person: Option<sim_core::PersonId>,
    pub tone: sim_core::press::Tone,
    pub seen_revision: u64,
}

impl PressCommand {
    pub fn new(
        topic: sim_core::press::Topic, person: Option<sim_core::PersonId>, tone: sim_core::press::Tone, seen_revision: u64,
    ) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, topic, person, tone, seen_revision })
    }
}

/// The manager out of work applies for a vacancy or accepts an offer (board model 3).
#[derive(Clone, Debug)]
pub struct JobCommand {
    pub id: u64,
    /// The club's code.
    pub club: String,
    pub accept: bool,
    pub seen_revision: u64,
}

/// The manager appeals an order on his club, or withdraws an appeal still waiting (M4b).
#[derive(Clone, Copy, Debug)]
pub struct AppealCommand {
    pub id: u64,
    pub case: u32,
    /// Whether to ask for the order to wait.
    pub stay: bool,
    pub withdraw: bool,
    pub seen_revision: u64,
}

impl AppealCommand {
    pub fn new(case: u32, stay: bool, withdraw: bool, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, case, stay, withdraw, seen_revision })
    }
}

/// What the manager tells his scouts (scouting model 1).
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub enum ScoutAction {
    Order { scout: u8, task: sim_core::scouting::Task },
    /// Put a player on the shortlist, or take him off.
    Shortlist { person: sim_core::PersonId, on: bool },
}

#[derive(Clone, Copy, Debug)]
pub struct ScoutCommand {
    pub id: u64,
    pub action: ScoutAction,
    pub seen_revision: u64,
}

impl ScoutCommand {
    pub fn new(action: ScoutAction, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, action, seen_revision })
    }
}

/// The manager takes on a man looking for a staff post (staff model 1).
#[derive(Clone, Copy, Debug)]
pub struct HireCommand {
    pub id: u64,
    pub post: sim_core::staff::Post,
    /// His number among those looking for it.
    pub number: u8,
    pub seasons: u16,
    pub seen_revision: u64,
}

impl HireCommand {
    pub fn new(post: sim_core::staff::Post, number: u8, seasons: u16, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, post, number, seasons, seen_revision })
    }
}

/// The manager sets his club's ticket prices for next season (tickets model 1): changes from
/// this season's in thousandths, and nothing for a price he leaves alone.
#[derive(Clone, Copy, Debug)]
pub struct TicketCommand {
    pub id: u64,
    pub season_ticket: Option<i16>,
    pub walk_up: Option<i16>,
    pub seen_revision: u64,
}

impl TicketCommand {
    pub fn new(season_ticket: Option<i16>, walk_up: Option<i16>, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, season_ticket, walk_up, seen_revision })
    }
}

/// What the manager does about his club's training ground, academy and ground (facilities
/// model 1).
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(rename_all = "camelCase")]
pub enum FacilityAction {
    /// The academy's part of what the board gives the two each September, in thousandths.
    Lean { academy: u16 },
    /// Put this many pounds of the squad budget into one of them now, or by for a stand.
    Build { site: sim_core::finance::works::Site, pounds: i64 },
    /// Order a stand of this many seats out of what the club has put by for its ground.
    Stand { seats: u32 },
}

/// What came of it, where money was spent. Saves from before stands hold the works alone.
#[derive(Clone, Copy, Debug, serde::Deserialize, Eq, PartialEq, serde::Serialize)]
#[serde(untagged)]
pub enum FacilityReceipt {
    Works(sim_core::finance::works::Works),
    Stand(sim_core::finance::works::Stand),
}

#[derive(Clone, Copy, Debug)]
pub struct FacilityCommand {
    pub id: u64,
    pub action: FacilityAction,
    pub seen_revision: u64,
}

impl FacilityCommand {
    pub fn new(action: FacilityAction, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, action, seen_revision })
    }
}

/// The manager's word on a boy of his academy (youth model 1).
#[derive(Clone, Copy, Debug)]
pub struct YouthCommand {
    pub id: u64,
    pub person: sim_core::PersonId,
    pub step: sim_core::youth::Step,
    pub seen_revision: u64,
}

impl YouthCommand {
    pub fn new(person: sim_core::PersonId, step: sim_core::youth::Step, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, person, step, seen_revision })
    }
}

/// The offer the manager takes for a space on his club's shirt (finance model 5).
#[derive(Clone, Copy, Debug)]
pub struct SponsorCommand {
    pub id: u64,
    pub space: sim_core::finance::sponsors::Space,
    /// Its number, from 1.
    pub offer: u8,
    pub seen_revision: u64,
}

impl SponsorCommand {
    pub fn new(space: sim_core::finance::sponsors::Space, offer: u8, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, space, offer, seen_revision })
    }
}

impl JobCommand {
    pub fn new(club: String, accept: bool, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, club, accept, seen_revision })
    }
}

/// A contract offer from the manager (contracts model 2).
#[derive(Clone, Debug)]
pub struct OfferCommand {
    pub id: u64,
    pub person: sim_core::PersonId,
    pub kind: sim_core::contract::OfferKind,
    pub weekly: u32,
    pub seasons: u16,
    pub seen_revision: u64,
}

impl OfferCommand {
    pub fn new(
        person: sim_core::PersonId,
        kind: sim_core::contract::OfferKind,
        weekly: u32,
        seasons: u16,
        seen_revision: u64,
    ) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, person, kind, weekly, seasons, seen_revision })
    }
}

/// The manager's business at the transfer market (market model 1).
#[derive(Clone, Copy, Debug, serde::Serialize)]
pub enum MarketAction {
    /// A fee in £ for another club's player, with his wage a week and seasons.
    /// `sell_on` basis points of the profit on his next sale stay with his club.
    Bid { person: sim_core::PersonId, fee: u64, weekly: u32, seasons: u16, sell_on: u32 },
    /// Offer a man whose contract ends in June one from 1 July.
    Ahead { person: sim_core::PersonId, weekly: u32, seasons: u16 },
    /// Ask to borrow a player: a loan fee in £ and the part of his wage a week to pay.
    Borrow { person: sim_core::PersonId, weekly: u32, fee: u64 },
    /// Put a player up for loan, or take him off that list.
    ForLoan { person: sim_core::PersonId, on: bool },
    /// Leave a player out of the squad list if anyone must be, or put him back.
    LeaveOut { person: sim_core::PersonId, out: bool },
    /// Call a player back from loan in January.
    Recall { person: sim_core::PersonId },
    /// Put a player on the transfer list at a fee in £, or take him off it.
    List { person: sim_core::PersonId, fee: Option<u64> },
    /// Answer the club asking about a player.
    Answer { person: sim_core::PersonId, accept: bool },
    /// Hand the club's transfers to the assistant, or take them over.
    Assistant(bool),
}

/// What the manager is told.
#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub enum MarketReceipt {
    Bid(sim_core::BidReceipt),
    Answered(sim_core::ApproachRow),
    Noted,
}

#[derive(Clone, Copy, Debug)]
pub struct MarketCommand {
    pub id: u64,
    pub action: MarketAction,
    pub seen_revision: u64,
}

impl MarketCommand {
    pub fn new(action: MarketAction, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, action, seen_revision })
    }
}

/// Hand the managed club's contracts to the assistant, or take them over.
#[derive(Clone, Debug)]
pub struct ContractAssistantCommand {
    pub id: u64,
    pub on: bool,
    pub seen_revision: u64,
}

impl ContractAssistantCommand {
    pub fn new(on: bool, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, on, seen_revision })
    }
}

impl TakersCommand {
    pub fn new(takers: Takers, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self {
            id: command_id()?,
            takers,
            seen_revision,
        })
    }
}

impl PlanCommand {
    pub fn new(plan: Plan, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self {
            id: command_id()?,
            plan,
            seen_revision,
        })
    }
}

/// Parse each JSON text, on every core, in order; the first failure in order is returned.
fn parse_all<T: serde::de::DeserializeOwned + Send>(json: &[String]) -> Result<Vec<T>, StoreError> {
    use rayon::prelude::*;
    let parsed: Vec<serde_json::Result<T>> = json.par_iter().map(|text| serde_json::from_str(text)).collect();
    Ok(parsed.into_iter().collect::<serde_json::Result<_>>()?)
}

fn command_id() -> Result<u64, StoreError> {
    let mut bytes = [0; 8];
    getrandom::fill(&mut bytes).map_err(|error| StoreError::CommandId(error.to_string()))?;
    Ok(u64::from_le_bytes(bytes))
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Sqlite(#[from] rusqlite::Error),
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
    #[error(transparent)]
    World(#[from] WorldError),
    #[error("could not create {path}: {source}")]
    Create {
        path: String,
        source: std::io::Error,
    },
    #[error("{0} is not a Touchline career")]
    WrongApplication(String),
    #[error("unsupported Touchline save schema {0}")]
    UnsupportedSchema(i32),
    #[error("this career is from schema 1; use sim-cli migrate to upgrade a copy")]
    MigrationRequired,
    #[error(
        "this save needs a halftime checkpoint table; use sim-cli migrate to upgrade a copy, or use --until full-time to skip halftime"
    )]
    HalftimeMigrationRequired,
    #[error(
        "this save predates the current match engine (v2 seasons, injuries, shot detail and in-play substitutions); use sim-cli migrate to upgrade a copy before playing on"
    )]
    MatchMigrationRequired,
    #[error("unsupported Touchline RNG algorithm {0}")]
    UnsupportedRng(i64),
    #[error("invalid Touchline save: {0}")]
    InvalidSave(String),
    #[error("could not allocate a command ID: {0}")]
    CommandId(String),
    #[error("command ID {0} was already used for a different request")]
    CommandConflict(u64),
    #[error("the career changed from revision {expected} to {actual}; reload and try again")]
    StaleRevision { expected: u64, actual: u64 },
}

pub fn create(path: &Path, seed: u64) -> Result<Career, StoreError> {
    create_world(path, World::new_stub(seed))
}

pub fn create_matchday(path: &Path, seed: u64) -> Result<Career, StoreError> {
    create_world(path, World::new_matchday(seed))
}

pub fn create_premier_league(
    path: &Path,
    seed: u64,
    club: TeamId,
    engine: MatchEngine,
    squads: Option<RealSquads>,
) -> Result<Career, StoreError> {
    create_league(path, sim_core::PREMIER_LEAGUE, seed, club, engine, squads)
}

pub fn create_league(
    path: &Path,
    pack: &str,
    seed: u64,
    club: TeamId,
    engine: MatchEngine,
    squads: Option<RealSquads>,
) -> Result<Career, StoreError> {
    create_league_with(path, pack, seed, club, engine, squads, Default::default())
}

/// As `create_league`, with the M4 systems in `systems` switched on.
pub fn create_league_with(
    path: &Path,
    pack: &str,
    seed: u64,
    club: TeamId,
    engine: MatchEngine,
    squads: Option<RealSquads>,
    systems: sim_core::Systems,
) -> Result<Career, StoreError> {
    create_league_with_cases(path, pack, seed, club, engine, squads, systems, Vec::new())
}

/// Seed simulated case decisions in the same transaction as the opening squads.
#[allow(clippy::too_many_arguments)]
pub fn create_league_with_cases(
    path: &Path,
    pack: &str,
    seed: u64,
    club: TeamId,
    engine: MatchEngine,
    squads: Option<RealSquads>,
    systems: sim_core::Systems,
    cases: Vec<sim_core::CaseInput>,
) -> Result<Career, StoreError> {
    create_league_with_finance(path, pack, seed, club, engine, squads, systems, cases, None)
}

/// How a new career's books start (finance plan steps F2 and F3).
pub enum Opening {
    /// The finance rule and no balances: for the acceptance fixture and tests.
    Empty,
    /// Every club opened from an opening pack.
    Pack(Box<sim_core::finance::pack::Pack>),
    /// The same, with controls on what clubs may spend.
    Controlled(Box<sim_core::finance::pack::Pack>, Controls),
}

/// What reads the books and acts on them.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Controls {
    /// The boards approve every wage (finance plan step F7).
    pub budgets: bool,
    /// The leagues' squad-cost tests (F8): filed only, or enforced.
    pub cost_rules: Option<CostRules>,
    /// The clubs buy and sell players (M5); needs `budgets`.
    pub transfers: bool,
    /// Other clubs' players are known by what has been seen of them; needs `transfers`.
    pub scouting: bool,
    /// Every club has named staff.
    pub staff: bool,
    /// Every club sets its ticket prices, and its gates follow its crowds.
    pub tickets: bool,
    /// Clubs change hands; needs `budgets`.
    pub owners: bool,
    /// What clubs put into their training grounds and academies counts; needs `transfers`
    /// and careers with development.
    pub facilities: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum CostRules {
    Observe,
    Enforce,
}

/// A new career in one country's world with every system on, as the desktop starts one:
/// books opened from the bundled synthetic pack, boards that approve every wage, a transfer
/// market, scouting, named staff, ticket prices, owners who sell, facilities, academies, tactical ideas
/// that spread, the domestic cups and UEFA's competitions. `enforce` lets the cost rules make
/// orders; without it they file and decide nothing.
pub fn create_country(
    path: &Path, pack: &str, seed: u64, club: TeamId, squads: Option<RealSquads>, enforce: bool,
    challenge: Option<sim_core::challenge::Kind>,
) -> Result<Career, StoreError> {
    create_whole_country(path, pack, seed, club, squads, enforce, true, challenge)
}

/// `create_country`, with UEFA's competitions or not.
#[allow(clippy::too_many_arguments)]
fn create_whole_country(
    path: &Path, pack: &str, seed: u64, club: TeamId, squads: Option<RealSquads>, enforce: bool, europe: bool,
    challenge: Option<sim_core::challenge::Kind>,
) -> Result<Career, StoreError> {
    let engine = MatchEngine::V2;
    let opening = sim_core::synthetic_pack(pack)
        .ok_or_else(|| StoreError::InvalidSave(format!("no opening books cover {pack}")))?;
    let controls = Controls {
        budgets: true,
        cost_rules: Some(if enforce { CostRules::Enforce } else { CostRules::Observe }),
        transfers: true,
        scouting: true,
        staff: true,
        tickets: true,
        owners: true,
        facilities: true,
    };
    let systems = sim_core::Systems { development: true, contracts: true, youth: true, ideas: true, cups: true, europe, challenge, ..sim_core::Systems::new_career(engine) };
    create_league_with_finance(
        path, pack, seed, club, engine, squads, systems, Vec::new(),
        Some(Opening::Controlled(Box::new(opening), controls)),
    )
}

/// As `create_league_with_cases`, and with books (the finance rule) when `finance` is
/// set: only new English v2 careers can have them.
#[allow(clippy::too_many_arguments)]
pub fn create_league_with_finance(
    path: &Path,
    pack: &str,
    seed: u64,
    club: TeamId,
    engine: MatchEngine,
    squads: Option<RealSquads>,
    systems: sim_core::Systems,
    cases: Vec<sim_core::CaseInput>,
    finance: Option<Opening>,
) -> Result<Career, StoreError> {
    let mut world = World::new_league(pack, seed, club, engine)?;
    if let Some(squads) = squads {
        world.replace_squads(squads)?;
    }
    systems.enable(&mut world)?;
    if !cases.is_empty() {
        world.seed_cases(cases)?;
    }
    if let Some(opening) = finance {
        world.enable_finance()?;
        match opening {
            Opening::Empty => {}
            Opening::Pack(pack) => {
                world.open_books(&pack)?;
            }
            Opening::Controlled(pack, controls) => {
                world.open_books(&pack)?;
                if controls.budgets {
                    world.enable_spending()?;
                }
                if let Some(rules) = controls.cost_rules {
                    world.enable_regulation(rules == CostRules::Enforce)?;
                }
                if controls.transfers {
                    world.enable_market()?;
                }
                if controls.scouting {
                    world.enable_scouting()?;
                }
                if controls.staff {
                    world.enable_staff()?;
                }
                if controls.tickets {
                    world.enable_tickets()?;
                }
                if controls.owners {
                    world.enable_owners()?;
                }
                if controls.facilities {
                    world.enable_facilities()?;
                }
            }
        }
    }
    if let Some(kind) = systems.challenge {
        world.enable_challenge(kind)?;
    }
    create_world(path, world)
}

fn create_world(path: &Path, world: World) -> Result<Career, StoreError> {
    fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(|source| StoreError::Create {
            path: path.display().to_string(),
            source,
        })?;

    if let Err(error) = initialize(path, &world) {
        let _ = fs::remove_file(path);
        return Err(error);
    }
    // The career as every later command reads it (loading adds the rules' calendar
    // events), so creating and reloading give the same state.
    drop(world);
    load(path)
}

pub fn load(path: &Path) -> Result<Career, StoreError> {
    let mut conn = open(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = conn.transaction()?;
    let world = read_world(&tx)?;
    tx.commit()?;
    Ok(world)
}

/// Read the managed club and in-game date for the save picker.
pub fn career_summary(path: &Path) -> Result<(String, SimInstant), StoreError> {
    let conn = open(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let (club, now) = conn.query_row(
        "SELECT club.name, world_clock.now
         FROM managed_club JOIN club ON club.id = managed_club.club_id
         JOIN world_clock ON world_clock.id = 1
         WHERE managed_club.id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    Ok((club, SimInstant::from_seconds(now)))
}

pub fn advance(
    path: &Path,
    command: AdvanceCommand,
    workers: WorkerCount,
) -> Result<(Career, AdvanceReport), StoreError> {
    let mut session = Session::open(path)?;
    let report = session.advance(command, workers)?;
    Ok((session.into_career(), report))
}

pub fn submit_lineup(path: &Path, command: LineupCommand) -> Result<Career, StoreError> {
    let mut session = Session::open(path)?;
    session.submit_lineup(command)?;
    Ok(session.into_career())
}

pub fn substitute(path: &Path, command: SubstituteCommand) -> Result<Career, StoreError> {
    let mut session = Session::open(path)?;
    session.substitute(command)?;
    Ok(session.into_career())
}

/// Set the managed club's plan; while a v2 match is paused it also applies from this stop.
pub fn set_plan(path: &Path, command: PlanCommand) -> Result<Career, StoreError> {
    let mut session = Session::open(path)?;
    session.set_plan(command)?;
    Ok(session.into_career())
}

/// Set the managed club's ranked set-piece takers; while a v2 match is paused they take
/// over from this stop.
pub fn set_takers(path: &Path, command: TakersCommand) -> Result<Career, StoreError> {
    let mut session = Session::open(path)?;
    session.set_takers(command)?;
    Ok(session.into_career())
}

/// Set the managed club's training workload from the next day (careers with the
/// training rule).
pub fn set_workload(path: &Path, command: WorkloadCommand) -> Result<Career, StoreError> {
    let mut session = Session::open(path)?;
    session.set_workload(command)?;
    Ok(session.into_career())
}

/// Hand the managed club's contracts to the assistant, or take them over.
pub fn set_contract_assistant(path: &Path, command: ContractAssistantCommand) -> Result<Career, StoreError> {
    let mut session = Session::open(path)?;
    session.set_contract_assistant(command)?;
    Ok(session.into_career())
}

/// Talk to one of the managed club's players (morale model 3). The conversation is saved
/// with the managed club's settings and lands at his next weekly review; the receipt is
/// what he says back.
pub fn talk(path: &Path, command: TalkCommand) -> Result<(Career, sim_core::TalkReceipt), StoreError> {
    let mut session = Session::open(path)?;
    let receipt = session.talk(command)?;
    Ok((session.into_career(), receipt))
}

/// Answer a question of the press conference. A retried command returns its receipt.
pub fn press(path: &Path, command: PressCommand) -> Result<(Career, sim_core::PressReceipt), StoreError> {
    let mut session = Session::open(path)?;
    let receipt = session.press(command)?;
    Ok((session.into_career(), receipt))
}

/// Apply for a vacancy, or accept a club's offer. The command log keeps the receipt, so
/// a retried command returns it unchanged.
pub fn job(path: &Path, command: JobCommand) -> Result<(Career, sim_core::Vacancy), StoreError> {
    let mut session = Session::open(path)?;
    let receipt = session.job(command)?;
    Ok((session.into_career(), receipt))
}

/// File or withdraw an appeal. The command log keeps the receipt, so a retried command
/// returns it unchanged.
pub fn appeal(path: &Path, command: AppealCommand) -> Result<(Career, sim_core::AppealReceipt), StoreError> {
    let mut session = Session::open(path)?;
    let receipt = session.appeal(command)?;
    Ok((session.into_career(), receipt))
}

/// Give a scout his orders, or change the shortlist.
pub fn scout(path: &Path, command: ScoutCommand) -> Result<Career, StoreError> {
    let mut session = Session::open(path)?;
    session.scout(command)?;
    Ok(session.into_career())
}

/// Take on a new man for a staff post. The command log keeps the receipt, so a retried
/// command returns it unchanged.
pub fn hire(path: &Path, command: HireCommand) -> Result<(Career, sim_core::HireReceipt), StoreError> {
    let mut session = Session::open(path)?;
    let receipt = session.hire(command)?;
    Ok((session.into_career(), receipt))
}

/// Set next season's ticket prices. The command log keeps the receipt, so a retried command
/// returns it unchanged.
pub fn tickets(path: &Path, command: TicketCommand) -> Result<(Career, sim_core::finance::tickets::Policy), StoreError> {
    let mut session = Session::open(path)?;
    let policy = session.tickets(command)?;
    Ok((session.into_career(), policy))
}

/// Share the board's money between the training ground and the academy, or build one of them
/// up now, or order a stand; the project comes back if there is one. A retried command does
/// nothing more.
pub fn facilities(path: &Path, command: FacilityCommand) -> Result<(Career, Option<FacilityReceipt>), StoreError> {
    let mut session = Session::open(path)?;
    let receipt = session.facilities(command)?;
    Ok((session.into_career(), receipt))
}

/// Say what is to be done with a boy at his next review. A retried command does nothing.
pub fn youth(path: &Path, command: YouthCommand) -> Result<Career, StoreError> {
    let mut session = Session::open(path)?;
    session.youth(command)?;
    Ok(session.into_career())
}

/// Take a sponsor's offer. A retried command does nothing.
pub fn sponsor(path: &Path, command: SponsorCommand) -> Result<Career, StoreError> {
    let mut session = Session::open(path)?;
    session.sponsor(command)?;
    Ok(session.into_career())
}

/// Make a contract offer. The command log keeps the receipt, so a retried command
/// returns it unchanged.
pub fn offer(path: &Path, command: OfferCommand) -> Result<(Career, sim_core::OfferReceipt), StoreError> {
    let mut session = Session::open(path)?;
    let receipt = session.offer(command)?;
    Ok((session.into_career(), receipt))
}

/// Bid for a player, list one, answer a club or hand the market to the assistant. The
/// command log keeps the receipt, so a retried command returns it unchanged.
pub fn market(path: &Path, command: MarketCommand) -> Result<(Career, MarketReceipt), StoreError> {
    let mut session = Session::open(path)?;
    let receipt = session.market(command)?;
    Ok((session.into_career(), receipt))
}

fn write_result(conn: &Connection, id: EventId, result: FixtureResult) -> Result<(), StoreError> {
    conn.prepare_cached(
        "INSERT INTO fixture_result(event_id, home_goals, away_goals, law_id)
         VALUES (?1, ?2, ?3, ?4)",
    )?
    .execute(params![id.0, result.score.home, result.score.away, result.laws.0])?;
    Ok(())
}

fn retry_report(conn: &Connection, id: u64, request: &str) -> Result<Option<String>, StoreError> {
    let previous: Option<(String, String)> = conn
        .query_row(
            "SELECT request, report FROM world_command_log WHERE id = ?1",
            [id.to_le_bytes().as_slice()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    match previous {
        Some((previous_request, report)) if previous_request == request || legacy_lineup_matches(&previous_request, request) => Ok(Some(report)),
        Some(_) => Err(StoreError::CommandConflict(id)),
        None => Ok(None),
    }
}

// Older saves logged the submitted order before the team sheet was sorted.
fn legacy_lineup_matches(previous: &str, request: &str) -> bool {
    let Ok((kind, fixture, mut lineup, revision)) =
        serde_json::from_str::<(String, EventId, Lineup, Option<u64>)>(previous)
    else {
        return false;
    };
    if kind != "SetLineup" {
        return false;
    }
    lineup.sort_by_player_id();
    serde_json::to_string(&(kind, fixture, lineup, revision)).is_ok_and(|old| old == request)
}

fn check_revision(expected: Option<u64>, actual: u64) -> Result<(), StoreError> {
    if let Some(expected) = expected
        && expected != actual
    {
        return Err(StoreError::StaleRevision { expected, actual });
    }
    Ok(())
}

fn record_command(
    conn: &Connection,
    career: &mut Career,
    id: u64,
    request: &str,
    report: &str,
) -> Result<(), StoreError> {
    career.revision += 1;
    conn.execute(
        "UPDATE world_clock SET now = ?1, revision = ?2 WHERE id = 1",
        params![career.world.now().seconds(), career.revision],
    )?;
    conn.execute(
        "INSERT INTO world_command_log(id, request, report) VALUES (?1, ?2, ?3)",
        params![id.to_le_bytes().as_slice(), request, report],
    )?;
    Ok(())
}

pub fn check_integrity(path: &Path) -> Result<(), StoreError> {
    let mut conn = open(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let tx = conn.transaction()?;
    check_sqlite(&tx)?;
    let career = read_world(&tx)?;
    if let Some(books) = career.world.books() {
        finance::verify(&tx, books, true)?;
    }
    tx.commit()?;
    Ok(())
}

fn initialize(path: &Path, world: &World) -> Result<(), StoreError> {
    let mut conn = connect(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    conn.pragma_update(None, "page_size", 8192)?;
    enable_wal(&conn)?;
    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    tx.pragma_update(None, "application_id", APPLICATION_ID)?;
    tx.execute_batch(include_str!("schema.sql"))?;
    upgrade_v1(&tx, world.rules().rows())?;
    upgrade_v2(&tx)?;
    upgrade_v3(&tx)?;
    upgrade_v4(&tx)?;
    upgrade_v5(&tx)?;
    upgrade_v6(&tx)?;
    upgrade_v7(&tx)?;
    upgrade_v8(&tx)?;
    upgrade_v9(&tx)?;
    upgrade_v10(&tx)?;
    upgrade_v11(&tx)?;
    tx.execute(
        "INSERT INTO world_meta(id, seed, rng_alg_id) VALUES (1, ?1, ?2)",
        params![world.seed().to_le_bytes().as_slice(), RNG_ALGORITHM_ID],
    )?;
    tx.execute(
        "INSERT INTO world_clock(id, now) VALUES (1, ?1)",
        [world.now().seconds()],
    )?;
    write_calendar(&tx, world.calendar())?;
    if let Some(state) = world.matchday() {
        matchday::write_pack(&tx, state)?;
    }
    for (&id, &result) in world.results() {
        write_result(&tx, id, result)?;
    }
    if let Some(books) = world.books() {
        finance::write_log(&tx, books)?;
    }
    tx.commit()?;
    Ok(())
}

fn write_calendar(conn: &Connection, events: &[ScheduledEvent]) -> Result<(), StoreError> {
    for event in events {
        let (kind, home, away) = match event.kind {
            EventKind::MonthBoundary => ("month", None, None),
            EventKind::SeasonEnd => ("season_end", None, None),
            EventKind::RegistrationDeadline => ("registration_deadline", None, None),
            EventKind::RuleEffective(_) => continue,
            EventKind::Fixture(fixture) => ("fixture", Some(fixture.home.0), Some(fixture.away.0)),
        };
        conn.execute(
            "INSERT INTO world_event_queue(id, at, kind, home_team, away_team)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![event.id.0, event.at.seconds(), kind, home, away],
        )?;
    }
    Ok(())
}

fn enable_wal(conn: &Connection) -> Result<(), StoreError> {
    let mode: String = conn.query_row("PRAGMA journal_mode = WAL", [], |row| row.get(0))?;
    if mode != "wal" {
        return Err(StoreError::InvalidSave(format!(
            "SQLite could not enable WAL mode ({mode})"
        )));
    }
    Ok(())
}

fn upgrade_v1(conn: &Connection, rules: &[RuleRow]) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0002_commands_and_rules.sql"))?;
    for rule in rules {
        conn.execute(
            "INSERT INTO rule_def(id, definition) VALUES (?1, ?2)",
            params![rule.id.0, serde_json::to_string(rule)?],
        )?;
    }
    conn.execute_batch(
        "INSERT INTO fixture_result SELECT event_id, home_goals, away_goals, 1 FROM fixture_result_v1;
         DROP TABLE fixture_result_v1;
         DROP TABLE world_event_queue_v1;",
    )?;
    conn.pragma_update(None, "user_version", 2)?;
    Ok(())
}

fn upgrade_v2(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0003_matchday.sql"))?;
    conn.pragma_update(None, "user_version", 3)?;
    Ok(())
}

fn upgrade_v3(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0004_league_source.sql"))?;
    conn.pragma_update(None, "user_version", 4)?;
    Ok(())
}

fn upgrade_v4(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0005_halftime.sql"))?;
    conn.pragma_update(None, "user_version", 5)?;
    Ok(())
}

fn upgrade_v5(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0006_shot_detail.sql"))?;
    conn.pragma_update(None, "user_version", 6)?;
    Ok(())
}

fn upgrade_v6(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0007_injuries.sql"))?;
    conn.pragma_update(None, "user_version", 7)?;
    Ok(())
}

fn upgrade_v7(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0008_v2.sql"))?;
    conn.pragma_update(None, "user_version", 8)?;
    Ok(())
}

fn upgrade_v8(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0009_player_attributes.sql"))?;
    conn.pragma_update(None, "user_version", 9)?;
    Ok(())
}

pub(crate) fn upgrade_v9(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0010_player_moves.sql"))?;
    conn.pragma_update(None, "user_version", 10)?;
    Ok(())
}

pub(crate) fn upgrade_v10(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0011_contracts.sql"))?;
    conn.pragma_update(None, "user_version", 11)?;
    Ok(())
}

/// Schema 12: the finance tables (finance plan step F2). They stay empty in every career
/// without the finance rule, so a schema 11 career plays on unmigrated.
pub(crate) fn upgrade_v11(conn: &Connection) -> Result<(), StoreError> {
    conn.execute_batch(include_str!("migrations/0012_finance.sql"))?;
    conn.pragma_update(None, "user_version", SCHEMA_VERSION)?;
    Ok(())
}

fn connect(path: &Path, flags: OpenFlags) -> Result<Connection, StoreError> {
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(Duration::from_secs(5))?;
    // Memory only: how much of the save is cached, and where sorts go. Neither changes
    // what reaches the disk or when.
    conn.pragma_update(None, "cache_size", -65_536)?;
    conn.pragma_update(None, "temp_store", "MEMORY")?;
    conn.set_prepared_statement_cache_capacity(64);
    conn.pragma_update(None, "foreign_keys", true)?;
    Ok(conn)
}

fn open(path: &Path, flags: OpenFlags) -> Result<Connection, StoreError> {
    let conn = connect(path, flags)?;
    match schema_version(&conn, path)? {
        2..=SCHEMA_VERSION => Ok(conn),
        1 => Err(StoreError::MigrationRequired),
        version => Err(StoreError::UnsupportedSchema(version)),
    }
}

fn schema_version(conn: &Connection, path: &Path) -> Result<i32, StoreError> {
    let application_id: i32 = conn.pragma_query_value(None, "application_id", |row| row.get(0))?;
    if application_id != APPLICATION_ID {
        return Err(StoreError::WrongApplication(path.display().to_string()));
    }
    Ok(conn.pragma_query_value(None, "user_version", |row| row.get(0))?)
}

fn check_sqlite(conn: &Connection) -> Result<(), StoreError> {
    let check: String = conn.query_row("PRAGMA quick_check", [], |row| row.get(0))?;
    if check != "ok" {
        return Err(StoreError::InvalidSave(check));
    }
    if conn.prepare("PRAGMA foreign_key_check")?.exists([])? {
        return Err(StoreError::InvalidSave(
            "a database reference is missing".into(),
        ));
    }
    Ok(())
}

fn read_world(conn: &Connection) -> Result<Career, StoreError> {
    let (seed, algorithm): (Vec<u8>, i64) = conn.query_row(
        "SELECT seed, rng_alg_id FROM world_meta WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;
    if algorithm != i64::from(RNG_ALGORITHM_ID) {
        return Err(StoreError::UnsupportedRng(algorithm));
    }
    let seed = u64::from_le_bytes(
        seed.try_into()
            .map_err(|_| StoreError::InvalidSave("invalid seed length".into()))?,
    );
    let (now, revision) = conn.query_row(
        "SELECT now, revision FROM world_clock WHERE id = 1",
        [],
        |row| Ok((row.get(0)?, row.get(1)?)),
    )?;

    let mut events =
        conn.prepare("SELECT id, at, kind, home_team, away_team FROM world_event_queue")?;
    let mut rows = events.query([])?;
    let mut calendar = Vec::new();
    while let Some(row) = rows.next()? {
        let id = EventId(row.get(0)?);
        let kind: String = row.get(2)?;
        let kind = match kind.as_str() {
            "month" => EventKind::MonthBoundary,
            "season_end" => EventKind::SeasonEnd,
            "registration_deadline" => EventKind::RegistrationDeadline,
            "fixture" => EventKind::Fixture(Fixture {
                home: TeamId(row.get(3)?),
                away: TeamId(row.get(4)?),
            }),
            _ => {
                return Err(StoreError::InvalidSave(format!(
                    "unknown event kind {kind}"
                )));
            }
        };
        calendar.push(ScheduledEvent {
            id,
            at: SimInstant::from_seconds(row.get(1)?),
            kind,
        });
    }

    let mut results =
        conn.prepare("SELECT event_id, home_goals, away_goals, law_id FROM fixture_result")?;
    let results = results
        .query_map([], |row| {
            Ok((
                EventId(row.get(0)?),
                FixtureResult {
                    laws: RuleId(row.get(3)?),
                    score: Score {
                        home: row.get(1)?,
                        away: row.get(2)?,
                    },
                },
            ))
        })?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = conn.prepare("SELECT id, definition FROM rule_def")?;
    let mut rows = stmt.query([])?;
    let mut rules = Vec::new();
    while let Some(row) = rows.next()? {
        let rule: RuleRow = serde_json::from_str(
            row.get_ref(1)?
                .as_str()
                .map_err(|error| StoreError::InvalidSave(error.to_string()))?,
        )?;
        if rule.id.0 != row.get::<_, u64>(0)? {
            return Err(StoreError::InvalidSave(
                "rule ID does not match its definition".into(),
            ));
        }
        rules.push(rule);
    }
    let version: i32 = conn.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let commands = finance::read_commands(conn, version)?;
    // The books rebuild from their own commands alone, so they can be rebuilt while the
    // squads are read and the world is put together.
    let (world, books) = std::thread::scope(|scope| {
        let books = (!commands.is_empty()).then(|| scope.spawn(|| finance::replay(&commands)));
        let world = (|| -> Result<World, StoreError> {
            let squad = if version >= 3 {
                matchday::read_pack(conn, version)?
            } else {
                None
            };
            Ok(World::restore_sold(
                seed,
                SimInstant::from_seconds(now),
                calendar,
                rules,
                results,
                squad,
                finance::seats(&commands)?,
                finance::facilities(&commands)?,
            )?)
        })();
        let books = books.map(|books| books.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        (world, books)
    });
    let mut world = world?;
    match books {
        Some(books) => world.restore_books(books?)?,
        None => world.restore_finance(Vec::new())?,
    }
    if let Some(books) = world.books() {
        finance::verify(conn, books, false)?;
    }
    Ok(Career { world, revision })
}
