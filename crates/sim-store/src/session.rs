//! A career held open: the connection and the loaded world, for a caller that runs many
//! commands (the desktop app, a batch run). Each command is one IMMEDIATE transaction,
//! exactly as the free functions run it (they open a session, run one and close). Before
//! it runs, the session makes sure memory still is the save: it reloads if another
//! connection has committed, the file was replaced, or its last command failed.

use std::path::{Path, PathBuf};

use rusqlite::{Connection, OpenFlags, Transaction, TransactionBehavior};
use sim_core::{AdvanceReport, DomainEventKind, ScheduledEvent, WorkerCount};

use crate::{FacilityAction, FacilityCommand, FacilityReceipt};
use crate::{
    AdvanceCommand, AppealCommand, Career, ContractAssistantCommand, HireCommand, JobCommand, LineupCommand, MarketAction, MarketCommand, MarketReceipt, OfferCommand, ScoutAction, ScoutCommand, PLAYABLE_SCHEMA,
    PlanCommand, PressCommand, SponsorCommand, StoreError, SubstituteCommand, TakersCommand, TalkCommand, TicketCommand, WorkloadCommand, YouthCommand, check_revision, copies,
    enable_wal, finance, matchday, open, read_world, record_command, retry_report, schema_version, write_calendar,
    write_result,
};
use rusqlite::params;

pub struct Session {
    path: PathBuf,
    conn: Connection,
    career: Career,
    /// `PRAGMA data_version` when `career` was read: it moves when anyone else commits.
    version: i64,
    /// Memory may not be the save: a command failed part way.
    stale: bool,
    /// Which file `conn` has open.
    file: Option<(u64, u64)>,
    /// A long advance backs the save up first (not again after `play_through`).
    backs_up: bool,
}

fn file_id(path: &Path) -> Result<Option<(u64, u64)>, StoreError> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        let data = std::fs::metadata(path)?;
        Ok(Some((data.dev(), data.ino())))
    }
    #[cfg(not(unix))]
    {
        let _ = path;
        Ok(None)
    }
}

fn data_version(conn: &Connection) -> Result<i64, StoreError> {
    Ok(conn.pragma_query_value(None, "data_version", |row| row.get(0))?)
}

impl Session {
    /// Open a career and load it.
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        let file = file_id(path).ok().flatten();
        let mut conn = open(path, OpenFlags::SQLITE_OPEN_READ_WRITE)?;
        enable_wal(&conn)?;
        let tx = conn.transaction()?;
        let career = read_world(&tx)?;
        let version = data_version(&tx)?;
        tx.commit()?;
        Ok(Self { path: path.to_owned(), conn, career, version, stale: false, file, backs_up: true })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The career as the save holds it now, reloaded first if it has changed.
    pub fn career(&mut self) -> Result<&Career, StoreError> {
        if self.replaced()? {
            self.reopen()?;
        } else if self.stale || data_version(&self.conn)? != self.version {
            let tx = self.conn.transaction()?;
            self.career = read_world(&tx)?;
            self.version = data_version(&tx)?;
            tx.commit()?;
            self.stale = false;
        }
        Ok(&self.career)
    }

    /// Close the save, keeping what was loaded.
    pub fn into_career(self) -> Career {
        self.career
    }

    /// Play straight through from here. The save is backed up now, and not again before this
    /// session's advances: they are one run the caller could start again from here, and only
    /// three backups are kept. Matches are played past each team-sheet stop
    /// (`World::play_through`).
    pub fn play_through(&mut self) -> Result<(), StoreError> {
        crate::rotate_backups(&self.path)?;
        self.backs_up = false;
        self.career()?;
        self.career.world.play_through();
        Ok(())
    }

    /// Whether the path now names another file (a restore moved one over it).
    fn replaced(&self) -> Result<bool, StoreError> {
        Ok(self.file.is_some() && file_id(&self.path)? != self.file)
    }

    /// Another file has the path now, so it is backed up as its own.
    fn reopen(&mut self) -> Result<(), StoreError> {
        *self = Self::open(&self.path)?;
        Ok(())
    }

    fn require_playable(&mut self) -> Result<(), StoreError> {
        self.career()?;
        if schema_version(&self.conn, &self.path)? < PLAYABLE_SCHEMA {
            return Err(StoreError::MatchMigrationRequired);
        }
        Ok(())
    }

    /// `transact_on`, for a command that may change what a match played ahead has read.
    pub(crate) fn transact<T>(
        &mut self,
        command: impl FnOnce(&Transaction, &mut Career, &Path) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        self.career.world.forget_ahead();
        self.transact_on(command)
    }

    /// Run one command in an IMMEDIATE transaction over the loaded career. Memory counts
    /// as stale until the commit, so a failure (or a panic) reloads it.
    fn transact_on<T>(
        &mut self,
        command: impl FnOnce(&Transaction, &mut Career, &Path) -> Result<T, StoreError>,
    ) -> Result<T, StoreError> {
        if self.replaced()? {
            self.reopen()?;
        }
        let tx = self.conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        // Under the write lock nobody else can commit, so this check holds to the end.
        let version = data_version(&tx)?;
        if self.stale || version != self.version {
            self.stale = true;
            self.career = read_world(&tx)?;
            self.version = version;
        }
        self.stale = true;
        let out = command(&tx, &mut self.career, &self.path)?;
        tx.commit()?;
        self.stale = false;
        Ok(out)
    }

    /// Play on until `command.until`, in one transaction.
    pub fn advance(&mut self, command: AdvanceCommand, workers: WorkerCount) -> Result<AdvanceReport, StoreError> {
        let backs_up = self.backs_up;
        self.transact_on(|tx, career, path| {
    let request = serde_json::to_string(&(command.until, command.seen_revision))?;
    if let Some(previous_report) = retry_report(tx, command.id, &request)? {
        return Ok(serde_json::from_str(&previous_report)?);
    }
    check_revision(command.seen_revision, career.revision)?;

    let previous_checkpoint = career
        .world
        .matchday()
        .is_some_and(|state| state.paused.is_some());
    // New events: a published season, or a playoff stage or cup round, which lands
    // inside the calendar's order rather than at its end. A cup draw can also move a
    // league match of a club still in the cup.
    let old_times: std::collections::BTreeMap<_, _> =
        career.world.calendar().iter().map(|event| (event.id, event.at)).collect();
    let books = finance::mark(career.world.books());
    let schema = schema_version(tx, path)?;
    let backs_up = backs_up && schema >= PLAYABLE_SCHEMA && career.world.matchday().is_some();
    let report = copies::advance_with_checkpoint(path, &mut career.world, command.until, backs_up, |world| {
        Ok(world.advance(command.until, workers)?)
    })?;
    finance::write_since(tx, career.world.books(), books)?;
    let added: Vec<ScheduledEvent> = career.world.calendar().iter()
        .filter(|event| !old_times.contains_key(&event.id))
        .copied()
        .collect();
    let moved: Vec<ScheduledEvent> = career.world.calendar().iter()
        .filter(|event| old_times.get(&event.id).is_some_and(|&at| at != event.at))
        .copied()
        .collect();
    let added = added.as_slice();
    let played = !added.is_empty() || !moved.is_empty() || report.fixtures_played() > 0;
    if schema < PLAYABLE_SCHEMA && played && career.world.matchday().is_some() {
        return Err(StoreError::MatchMigrationRequired);
    }
    write_calendar(tx, added)?;
    for event in &moved {
        tx.execute(
            "UPDATE world_event_queue SET at = ?1 WHERE id = ?2",
            params![event.at.seconds(), event.id.0],
        )?;
    }
    if report.paused.is_some() {
        if schema < 5 {
            return Err(StoreError::HalftimeMigrationRequired);
        }
        let checkpoint = career
            .world
            .matchday()
            .and_then(|state| state.paused.as_ref());
        matchday::write_checkpoint(tx, checkpoint)?;
    } else if previous_checkpoint
        && career
            .world
            .matchday()
            .is_some_and(|state| state.paused.is_none())
    {
        matchday::write_checkpoint(tx, None)?;
    }
    if let Some(state) = career.world.matchday() {
        matchday::write_joiners(tx, state, schema)?;
        matchday::write_moves(tx, state, schema)?;
        matchday::write_contracts(tx, state, schema)?;
        // The clubs' replies to the manager's bids, their approaches for his players and
        // the players who say they will stop.
        if !state.market.is_empty() || !state.farewells.is_empty() {
            matchday::write_plan(tx, state)?;
        }
    }
    for event in &report.events {
        if let DomainEventKind::SeasonScheduled { edition, .. } = event.kind
            && let Some(state) = career.world.matchday()
        {
            matchday::write_engine(tx, edition, state.engines.get(&edition).copied())?;
        }
        // A sacked manager's plan and set-piece book go with the job.
        if let DomainEventKind::ManagerSacked { .. } = event.kind
            && let Some(state) = career.world.matchday()
        {
            matchday::write_plan(tx, state)?;
        }
        if let DomainEventKind::FixturePlayed(result) = event.kind {
            write_result(tx, event.id, result)?;
            if let Some(state) = career.world.matchday() {
                matchday::write_match(tx, event.id, state)?;
            }
        }
        tx.execute(
            "INSERT INTO world_domain_event(id, occurred_at, payload) VALUES (?1, ?2, ?3)",
            params![
                event.id.0,
                event.at.seconds(),
                serde_json::to_string(&event.kind)?
            ],
        )?;
    }
    record_command(
        tx,
        career,
        command.id,
        &request,
        &serde_json::to_string(&report)?,
    )?;
        Ok(report)
        })
    }

    pub fn submit_lineup(&mut self, mut command: LineupCommand) -> Result<(), StoreError> {
        self.transact_on(|tx, career, _| {
    command.lineup.sort_by_player_id();
    let request = serde_json::to_string(&(
        "SetLineup",
        command.fixture,
        &command.lineup,
        command.seen_revision,
    ))?;
    if retry_report(tx, command.id, &request)?.is_some() {
        return Ok(());
    }
    check_revision(command.seen_revision, career.revision)?;
    career
        .world
        .submit_lineup(command.fixture, command.lineup)?;
    let sheet = &career
        .world
        .matchday()
        .expect("accepted lineup requires a playable squad")
        .lineups[&command.fixture];
    matchday::write_sheet(tx, command.fixture, sheet.at, &sheet.lineup)?;
    record_command(tx, career, command.id, &request, "null")?;
        Ok(())
        })
    }

    pub fn substitute(&mut self, command: SubstituteCommand) -> Result<(), StoreError> {
        self.transact(|tx, career, _| {
    let request = serde_json::to_string(&(
        "Substitution",
        command.fixture,
        command.change,
        command.seen_revision,
    ))?;
    if retry_report(tx, command.id, &request)?.is_none() {
        check_revision(Some(command.seen_revision), career.revision)?;
        career.world.substitute(command.fixture, command.change)?;
        let checkpoint = career
            .world
            .matchday()
            .and_then(|state| state.paused.as_ref());
        matchday::write_checkpoint(tx, checkpoint)?;
        record_command(tx, career, command.id, &request, "null")?;
    }
        Ok(())
        })
    }

    /// Set the managed club's plan; while a v2 match is paused it also applies from this stop.
    pub fn set_plan(&mut self, command: PlanCommand) -> Result<(), StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
    let request = serde_json::to_string(&("SetPlan", command.plan, command.seen_revision))?;
    if retry_report(tx, command.id, &request)?.is_none() {
        check_revision(Some(command.seen_revision), career.revision)?;
        career.world.set_plan(command.plan)?;
        let state = career.world.matchday().expect("a plan needs a squad");
        matchday::write_plan(tx, state)?;
        if state.paused.is_some() {
            matchday::write_checkpoint(tx, state.paused.as_ref())?;
        }
        record_command(tx, career, command.id, &request, "null")?;
    }
        Ok(())
        })
    }

    /// Set the managed club's ranked set-piece takers; while a v2 match is paused they take
    /// over from this stop.
    pub fn set_takers(&mut self, command: TakersCommand) -> Result<(), StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
    let request = serde_json::to_string(&("SetTakers", command.takers, command.seen_revision))?;
    if retry_report(tx, command.id, &request)?.is_none() {
        check_revision(Some(command.seen_revision), career.revision)?;
        career.world.set_takers(command.takers)?;
        let state = career.world.matchday().expect("takers need a squad");
        matchday::write_plan(tx, state)?;
        if state.paused.is_some() {
            matchday::write_checkpoint(tx, state.paused.as_ref())?;
        }
        record_command(tx, career, command.id, &request, "null")?;
    }
        Ok(())
        })
    }

    /// Set the managed club's training workload from the next day (careers with the
    /// training rule).
    pub fn set_workload(&mut self, command: WorkloadCommand) -> Result<(), StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
    let request = serde_json::to_string(&("SetWorkload", command.workload, command.seen_revision))?;
    if retry_report(tx, command.id, &request)?.is_none() {
        check_revision(Some(command.seen_revision), career.revision)?;
        career.world.set_workload(command.workload)?;
        let state = career.world.matchday().expect("a workload needs a squad");
        matchday::write_plan(tx, state)?;
        record_command(tx, career, command.id, &request, "null")?;
    }
        Ok(())
        })
    }

    /// Hand the managed club's contracts to the assistant, or take them over.
    pub fn set_contract_assistant(&mut self, command: ContractAssistantCommand) -> Result<(), StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
    let request = serde_json::to_string(&("ContractAssistant", command.on, command.seen_revision))?;
    if retry_report(tx, command.id, &request)?.is_none() {
        check_revision(Some(command.seen_revision), career.revision)?;
        career.world.set_contract_assistant(command.on)?;
        let state = career.world.matchday().expect("contracts need a squad");
        matchday::write_plan(tx, state)?;
        record_command(tx, career, command.id, &request, "null")?;
    }
        Ok(())
        })
    }

    /// Talk to one of the managed club's players (morale model 3). The conversation is saved
    /// with the managed club's settings and lands at his next weekly review; the receipt is
    /// what he says back.
    pub fn talk(&mut self, command: TalkCommand) -> Result<sim_core::TalkReceipt, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
    let request = serde_json::to_string(&(
        "Talk",
        command.person,
        command.intent,
        command.tone,
        command.promise,
        command.seen_revision,
    ))?;
    let receipt = match retry_report(tx, command.id, &request)? {
        Some(report) => serde_json::from_str(&report)?,
        None => {
            check_revision(Some(command.seen_revision), career.revision)?;
            let receipt = career.world.talk(command.person, command.intent, command.tone, command.promise)?;
            let state = career.world.matchday().expect("a conversation needs a squad");
            matchday::write_plan(tx, state)?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&receipt)?)?;
            receipt
        }
    };
        Ok(receipt)
        })
    }

    /// Apply for a vacancy, or accept a club's offer. The command log keeps the receipt, so
    /// a retried command returns it unchanged.
    pub fn job(&mut self, command: JobCommand) -> Result<sim_core::Vacancy, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
    let request = serde_json::to_string(&("Job", &command.club, command.accept, command.seen_revision))?;
    let receipt = match retry_report(tx, command.id, &request)? {
        Some(report) => serde_json::from_str(&report)?,
        None => {
            check_revision(Some(command.seen_revision), career.revision)?;
            let receipt = if command.accept {
                career.world.accept_job(&command.club)?
            } else {
                career.world.apply_for_job(&command.club)?
            };
            let state = career.world.matchday().expect("a job market needs a squad");
            matchday::write_plan(tx, state)?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&receipt)?)?;
            receipt
        }
    };
        Ok(receipt)
        })
    }

    /// Hand in the manager's notice, or take it back. A retried command returns the same.
    pub fn resign(&mut self, id: u64, going: bool, seen_revision: u64) -> Result<sim_core::NoticeView, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Resign", going, seen_revision))?;
            if let Some(report) = retry_report(tx, id, &request)? {
                return Ok(serde_json::from_str(&report)?);
            }
            check_revision(Some(seen_revision), career.revision)?;
            let notice = career.world.resign(going)?;
            matchday::write_plan(tx, career.world.matchday().expect("a manager has a club"))?;
            record_command(tx, career, id, &request, &serde_json::to_string(&notice)?)?;
            Ok(notice)
        })
    }

    /// File or withdraw an appeal against an order on the manager's club. The command log
    /// keeps the receipt, so a retried command returns it unchanged.
    pub fn appeal(&mut self, command: AppealCommand) -> Result<sim_core::AppealReceipt, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let seen = command.seen_revision;
            let request = serde_json::to_string(&("Appeal", command.case, command.stay, command.withdraw, seen))?;
            if let Some(report) = retry_report(tx, command.id, &request)? {
                return Ok(serde_json::from_str(&report)?);
            }
            check_revision(Some(seen), career.revision)?;
            let receipt = if command.withdraw {
                career.world.withdraw_appeal(command.case)?
            } else {
                career.world.appeal(command.case, command.stay)?
            };
            matchday::write_plan(tx, career.world.matchday().expect("a case needs a club"))?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&receipt)?)?;
            Ok(receipt)
        })
    }

    /// Answer a question of the press conference. The command log keeps the receipt, so a
    /// retried command returns it unchanged.
    pub fn press(&mut self, command: PressCommand) -> Result<sim_core::PressReceipt, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Press", command.topic, command.person, command.tone, command.seen_revision))?;
            if let Some(report) = retry_report(tx, command.id, &request)? {
                return Ok(serde_json::from_str(&report)?);
            }
            check_revision(Some(command.seen_revision), career.revision)?;
            let receipt = career.world.answer_press(command.topic, command.person, command.tone)?;
            matchday::write_plan(tx, career.world.matchday().expect("a manager has a club"))?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&receipt)?)?;
            Ok(receipt)
        })
    }

    /// Give a scout his orders, or change the shortlist. A retried command does nothing.
    pub fn scout(&mut self, command: ScoutCommand) -> Result<(), StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Scout", command.action, command.seen_revision))?;
            if retry_report(tx, command.id, &request)?.is_some() {
                return Ok(());
            }
            check_revision(Some(command.seen_revision), career.revision)?;
            match command.action {
                ScoutAction::Order { scout, task } => career.world.order_scout(scout, task)?,
                ScoutAction::Shortlist { person, on } => career.world.shortlist(person, on)?,
            }
            matchday::write_plan(tx, career.world.matchday().expect("scouts work for a club"))?;
            record_command(tx, career, command.id, &request, "null")
        })
    }

    /// Take on a new man for a staff post. The command log keeps the receipt, so a retried
    /// command returns it unchanged.
    pub fn hire(&mut self, command: HireCommand) -> Result<sim_core::HireReceipt, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Hire", command.post, command.number, command.seasons, command.seen_revision))?;
            if let Some(report) = retry_report(tx, command.id, &request)? {
                return Ok(serde_json::from_str(&report)?);
            }
            check_revision(Some(command.seen_revision), career.revision)?;
            let receipt = career.world.hire_staff(command.post, command.number, command.seasons)?;
            matchday::write_plan(tx, career.world.matchday().expect("staff work for a club"))?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&receipt)?)?;
            Ok(receipt)
        })
    }

    /// Set next season's ticket prices, which the books keep. The command log keeps the
    /// receipt, so a retried command returns it unchanged.
    pub fn tickets(&mut self, command: TicketCommand) -> Result<sim_core::finance::tickets::Policy, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Tickets", command.season_ticket, command.walk_up, command.seen_revision))?;
            if let Some(report) = retry_report(tx, command.id, &request)? {
                return Ok(serde_json::from_str(&report)?);
            }
            check_revision(Some(command.seen_revision), career.revision)?;
            let before = finance::mark(career.world.books());
            let policy = career.world.set_ticket_prices(command.season_ticket, command.walk_up)?;
            finance::write_since(tx, career.world.books(), before)?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&policy)?)?;
            Ok(policy)
        })
    }

    /// Share the board's money between the training ground and the academy, build one of them
    /// up now, or order a stand. The command log keeps the receipt, so a retried command returns it.
    pub fn facilities(&mut self, command: FacilityCommand) -> Result<Option<FacilityReceipt>, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Facilities", command.action, command.seen_revision))?;
            if let Some(report) = retry_report(tx, command.id, &request)? {
                return Ok(serde_json::from_str(&report)?);
            }
            check_revision(Some(command.seen_revision), career.revision)?;
            let before = finance::mark(career.world.books());
            let receipt = match command.action {
                FacilityAction::Lean { academy } => career.world.lean(academy).map(|()| None)?,
                FacilityAction::Build { site, pounds } => Some(FacilityReceipt::Works(career.world.build_now(site, pounds)?)),
                FacilityAction::Stand { seats } => Some(FacilityReceipt::Stand(career.world.order_stand(seats)?)),
            };
            finance::write_since(tx, career.world.books(), before)?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&receipt)?)?;
            Ok(receipt)
        })
    }

    /// Say what is to be done with a boy at his next review. A retried command does nothing.
    pub fn youth(&mut self, command: YouthCommand) -> Result<(), StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Youth", command.person, command.step, command.seen_revision))?;
            if retry_report(tx, command.id, &request)?.is_some() {
                return Ok(());
            }
            check_revision(Some(command.seen_revision), career.revision)?;
            career.world.order_youth(command.person, command.step)?;
            matchday::write_plan(tx, career.world.matchday().expect("an academy is a club's"))?;
            record_command(tx, career, command.id, &request, "null")
        })
    }

    /// Take a sponsor's offer for the season to come. A retried command does nothing.
    pub fn sponsor(&mut self, command: SponsorCommand) -> Result<(), StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Sponsor", command.space, command.offer, command.seen_revision))?;
            if retry_report(tx, command.id, &request)?.is_some() {
                return Ok(());
            }
            check_revision(Some(command.seen_revision), career.revision)?;
            career.world.order_sponsor(command.space, command.offer)?;
            matchday::write_plan(tx, career.world.matchday().expect("a sponsor is a club's"))?;
            record_command(tx, career, command.id, &request, "null")
        })
    }

    /// The manager's business at the transfer market. The command log keeps the receipt, so
    /// a retried command returns it unchanged.
    pub fn market(&mut self, command: MarketCommand) -> Result<MarketReceipt, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Market", command.action, command.seen_revision))?;
            if let Some(report) = retry_report(tx, command.id, &request)? {
                return Ok(serde_json::from_str(&report)?);
            }
            check_revision(Some(command.seen_revision), career.revision)?;
            let world = &mut career.world;
            let receipt = match command.action {
                MarketAction::Bid { person, fee, weekly, seasons, sell_on } => {
                    MarketReceipt::Bid(world.bid_with(person, fee, weekly, seasons, sell_on)?)
                },
                MarketAction::Ahead { person, weekly, seasons } => MarketReceipt::Bid(world.sign_from_july(person, weekly, seasons)?),
                MarketAction::Borrow { person, weekly, fee } => MarketReceipt::Bid(world.borrow_player(person, weekly, fee)?),
                MarketAction::ForLoan { person, on } => {
                    world.list_for_loan(person, on)?;
                    MarketReceipt::Noted
                }
                MarketAction::LeaveOut { person, out } => {
                    world.leave_out(person, out)?;
                    MarketReceipt::Noted
                }
                MarketAction::Recall { person } => {
                    world.recall(person)?;
                    MarketReceipt::Noted
                }
                MarketAction::Answer { person, accept } => MarketReceipt::Answered(world.answer_approach(person, accept)?),
                MarketAction::List { person, fee } => {
                    world.list_player(person, fee)?;
                    MarketReceipt::Noted
                }
                MarketAction::Assistant(on) => {
                    world.set_market_assistant(on)?;
                    MarketReceipt::Noted
                }
            };
            matchday::write_plan(tx, career.world.matchday().expect("a market needs squads"))?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&receipt)?)?;
            Ok(receipt)
        })
    }

    /// Make a contract offer. The command log keeps the receipt, so a retried command
    /// returns it unchanged.
    pub fn offer(&mut self, command: OfferCommand) -> Result<sim_core::OfferReceipt, StoreError> {
        self.require_playable()?;
        self.transact(|tx, career, _| {
    let request = serde_json::to_string(&(
        "Offer",
        command.person,
        command.kind,
        command.weekly,
        command.seasons,
        command.seen_revision,
    ))?;
    let receipt = match retry_report(tx, command.id, &request)? {
        Some(report) => serde_json::from_str(&report)?,
        None => {
            check_revision(Some(command.seen_revision), career.revision)?;
            let receipt = career.world.offer(command.person, command.kind, command.weekly, command.seasons)?;
            let state = career.world.matchday().expect("an offer needs a squad");
            matchday::write_plan(tx, state)?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&receipt)?)?;
            receipt
        }
    };
        Ok(receipt)
        })
    }
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use rusqlite::Connection;
    use sim_core::{ENGLAND, TeamId, Until, v2::career::MatchEngine};

    use super::*;
    use crate::{Opening, advance, backup, check_integrity, create_league_with_finance, load, submit_lineup};

    fn career(dir: &Path) -> PathBuf {
        let save = dir.join("career.sqlite");
        let opening = Some(Opening::Pack(Box::new(sim_core::england_synthetic_pack())));
        let systems = sim_core::Systems { contracts: true, ..sim_core::Systems::new_career(MatchEngine::V2) };
        create_league_with_finance(&save, ENGLAND, 4, TeamId(102), MatchEngine::V2, None, systems, Vec::new(), opening).unwrap();
        save
    }

    /// Every row but the command log's random ids, table by table.
    fn rows(save: &Path) -> Vec<String> {
        let conn = Connection::open(save).unwrap();
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_schema WHERE type = 'table' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        let mut out = Vec::new();
        for table in tables {
            let sql = if table == "world_command_log" {
                "SELECT request, report FROM world_command_log".to_string()
            } else {
                format!("SELECT * FROM \"{table}\"")
            };
            let mut statement = conn.prepare(&sql).unwrap();
            let columns = statement.column_count();
            let mut found = statement.query([]).unwrap();
            while let Some(row) = found.next().unwrap() {
                let values: Vec<String> = (0..columns).map(|i| format!("{:?}", row.get_ref(i).unwrap())).collect();
                out.push(format!("{table}: {}", values.join("|")));
            }
        }
        out.sort();
        out
    }

    fn lineup(career: &Career) -> Option<LineupCommand> {
        let view = career.world.matchday_view().unwrap()?;
        let (fixture, lineup) = (view.next_fixture?, view.lineup?);
        (view.at_deadline && !view.sheet_submitted).then(|| LineupCommand {
            id: career.revision + 1,
            fixture: fixture.id,
            lineup,
            seen_revision: Some(career.revision),
        })
    }

    /// Running commands in one session leaves the save, and the world, exactly as running
    /// each on its own, across two month ends.
    #[test]
    fn a_session_leaves_the_same_save_as_separate_commands() {
        let dir = tempfile::tempdir().unwrap();
        let apart = career(dir.path());
        let held = dir.path().join("held.sqlite");
        backup(&apart, &held).unwrap();
        let mut session = Session::open(&held).unwrap();
        let workers = WorkerCount::ONE;
        let command = |career: &Career| AdvanceCommand { id: 1_000 + career.revision, until: Until::FullTime, seen_revision: Some(career.revision) };
        loop {
            let live = load(&apart).unwrap();
            if let Some(sheet) = lineup(&live) {
                submit_lineup(&apart, sheet).unwrap();
            }
            if let Some(sheet) = lineup(session.career().unwrap()) {
                session.submit_lineup(sheet).unwrap();
            }
            let live = load(&apart).unwrap();
            let (live, report) = advance(&apart, command(&live), workers).unwrap();
            let step = command(session.career().unwrap());
            let ours = session.advance(step, workers).unwrap();
            assert_eq!(ours, report);
            assert_eq!(session.career().unwrap().world.state_hash(), live.world.state_hash());
            if live.world.now().to_string().as_str() >= "2026-11-02" {
                break;
            }
        }
        let reloaded = load(&held).unwrap();
        assert_eq!(reloaded.world.state_hash(), session.career().unwrap().world.state_hash());
        assert_eq!(rows(&held), rows(&apart));
        check_integrity(&held).unwrap();
    }

    /// A commit by anyone else, a file moved over the save and a failed command each make
    /// the session read the save again before it goes on.
    #[test]
    fn a_session_notices_a_change_from_outside() {
        let dir = tempfile::tempdir().unwrap();
        let save = career(dir.path());
        let older = dir.path().join("older.sqlite");
        backup(&save, &older).unwrap();
        let mut session = Session::open(&save).unwrap();
        let opened = (session.career().unwrap().revision, session.career().unwrap().world.state_hash());

        // Another caller advances.
        let (other, _) = advance(&save, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
        let stale = AdvanceCommand { id: 7, until: Until::NextStop, seen_revision: Some(opened.0) };
        assert!(matches!(session.advance(stale, WorkerCount::ONE), Err(StoreError::StaleRevision { .. })));
        let seen = session.career().unwrap();
        assert_eq!((seen.revision, seen.world.state_hash()), (other.revision, other.world.state_hash()));

        // A command that fails after changing memory is forgotten.
        let failed: Result<(), StoreError> = session.transact(|_, career, _| {
            career.world.advance(Until::NextStop, WorkerCount::ONE)?;
            career.revision += 1;
            Err(StoreError::InvalidSave("injected".into()))
        });
        assert!(failed.is_err());
        let after = session.career().unwrap();
        assert_eq!((after.revision, after.world.state_hash()), (other.revision, other.world.state_hash()));

        // An edit that leaves the revision alone is still seen.
        let conn = Connection::open(&save).unwrap();
        conn.execute("UPDATE club SET name = 'Renamed' WHERE id = 102", []).unwrap();
        drop(conn);
        assert_eq!(session.career().unwrap().world.state_hash(), load(&save).unwrap().world.state_hash());

        // A restore moved over the save.
        #[cfg(unix)]
        {
            std::fs::rename(&older, &save).unwrap();
            for suffix in ["-wal", "-shm"] {
                let mut side = save.clone().into_os_string();
                side.push(suffix);
                let _ = std::fs::remove_file(side);
            }
            assert_eq!(session.career().unwrap().world.state_hash(), opened.1);
            session.advance(AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
            let live = session.career().unwrap().world.state_hash();
            assert_eq!(load(&save).unwrap().world.state_hash(), live);
        }
    }

    /// The snapshot an advance takes holds every row of the save.
    #[test]
    fn an_advance_snapshot_holds_what_the_save_held() {
        let dir = tempfile::tempdir().unwrap();
        let save = career(dir.path());
        let before = rows(&save);
        advance(&save, AdvanceCommand::new(Until::NextStop).unwrap(), WorkerCount::ONE).unwrap();
        let (point, _) = crate::recovery_point(&save).unwrap().unwrap();
        assert_eq!(rows(&point), before);
    }
}
