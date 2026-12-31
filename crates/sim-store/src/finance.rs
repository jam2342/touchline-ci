//! The clubs' books in the save (finance plan step F2, schema 12). A finance command is
//! one transaction: the books change, the command joins `finance_command`, the journals,
//! obligations, movements and closes it made are written for historical queries, and the
//! command log records the outcome for a retry. On load the books are rebuilt from
//! `finance_command` and checked against the derived rows.

use std::{
    collections::{BTreeMap, HashMap},
    path::Path,
};

use rusqlite::{Connection, OpenFlags, params};
use sim_core::finance::{
    books::{Books, Side},
    command::{Command, Outcome},
    ledger::Period,
    FinanceError,
};

use crate::{Career, Session, StoreError, check_revision, command_id, open, record_command, retry_report};

/// The first schema with the finance tables.
pub(crate) const FINANCE_SCHEMA: i32 = 12;

pub struct FinanceCommand {
    pub id: u64,
    pub command: Command,
    pub seen_revision: u64,
}

impl FinanceCommand {
    pub fn new(command: Command, seen_revision: u64) -> Result<Self, StoreError> {
        Ok(Self { id: command_id()?, command, seen_revision })
    }
}

#[cfg(test)]
thread_local! {
    /// Fail a finance command after its rows are written and before it commits.
    pub(crate) static FAIL_BEFORE_COMMIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// Apply a finance command to the career's books. A retried command returns its first
/// outcome; a command that changes nothing (a retry of the same source key under a new
/// command id) still records its receipt.
pub fn finance(path: &Path, command: FinanceCommand) -> Result<(Career, Outcome), StoreError> {
    let mut session = Session::open(path)?;
    let outcome = session.finance(command)?;
    Ok((session.into_career(), outcome))
}

impl Session {
    /// `finance`, in this session.
    pub fn finance(&mut self, command: FinanceCommand) -> Result<Outcome, StoreError> {
        self.transact(|tx, career, _| {
            let request = serde_json::to_string(&("Finance", &command.command, command.seen_revision))?;
            if let Some(report) = retry_report(tx, command.id, &request)? {
                return Ok(serde_json::from_str(&report)?);
            }
            check_revision(Some(command.seen_revision), career.revision)?;
            let before = mark(career.world.books());
            let outcome = career.world.finance(&command.command)?;
            write_since(tx, career.world.books(), before)?;
            record_command(tx, career, command.id, &request, &serde_json::to_string(&outcome)?)?;
            #[cfg(test)]
            if FAIL_BEFORE_COMMIT.with(|fail| fail.replace(false)) {
                return Err(StoreError::InvalidSave("injected failure before commit".into()));
            }
            Ok(outcome)
        })
    }
}

/// How much the books held before a command, so its new rows can be told apart.
#[derive(Clone, Copy)]
struct Counts {
    journals: usize,
    obligations: usize,
}

impl Counts {
    fn of(books: &Books) -> Self {
        Self { journals: books.ledger().journals().len(), obligations: books.obligations().len() }
    }
}

/// An ISO day (a date's `Display` is `2026-07-31`).
fn day(date: impl std::fmt::Display) -> String {
    date.to_string()
}

/// A unit variant's JSON name without its quotes, for a column of its own.
fn text(json: serde_json::Result<String>) -> Result<String, StoreError> {
    Ok(json?.trim_matches('"').to_string())
}

/// Write the rows of every command from `first` on. Each command's journals follow the last
/// one's (`Books::journals_after`), so the journals after `before` belong to them in turn.
fn write(conn: &Connection, books: &Books, before: Counts, first: usize) -> Result<(), StoreError> {
    let log = books.log();
    let journals = books.ledger().journals();
    let mut next = before.journals;
    let mut insert_command = conn.prepare_cached("INSERT INTO finance_command(seq, command) VALUES (?1, ?2)")?;
    let mut insert_close = conn.prepare_cached(
        "INSERT INTO finance_close(club, period_year, period_month, last_journal, digest, command_seq)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    let mut insert_journal = conn.prepare_cached(
        "INSERT INTO finance_journal(id, command_seq, source_key, club, currency, effective,
             period_year, period_month, reason, memo, reverses, adjustment)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
    )?;
    let mut insert_line = conn.prepare_cached(
        "INSERT INTO finance_line(journal_id, ordinal, account, pence, party, player_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
    )?;
    for (seq, command) in log.iter().enumerate().skip(first) {
        insert_command.execute(params![seq as i64, serde_json::to_string(command)?])?;
        if let Command::Close { club, period } = command {
            let close = books
                .ledger()
                .closes(*club)
                .iter()
                .find(|close| close.period == *period)
                .ok_or_else(|| StoreError::InvalidSave(format!("no close of {period} for club {club}")))?;
            insert_close.execute(params![
                close.club,
                close.period.year,
                close.period.month,
                close.last.map(|id| id.0),
                format!("{:016x}", close.digest),
                seq as i64,
            ])?;
            continue;
        }
        // Run-rates, the season turn's figures, reservations and rulings post no journal and
        // stay in the command log; a deal posts several.
        let end = books.journals_after(seq);
        for journal in &journals[next..end] {
            let request = &journal.request;
            insert_journal.execute(params![
                journal.id.0,
                seq as i64,
                request.key,
                request.club,
                text(serde_json::to_string(&request.currency))?,
                day(request.effective),
                journal.period.year,
                journal.period.month,
                text(serde_json::to_string(&request.reason))?,
                request.memo,
                request.reverses.map(|id| id.0),
                journal.adjustment,
            ])?;
            for (ordinal, line) in request.lines.iter().enumerate() {
                insert_line.execute(params![
                    journal.id.0,
                    ordinal as i64,
                    line.account,
                    line.amount.pence(),
                    line.party.map(|party| serde_json::to_string(&party)).transpose()?,
                    line.player.map(i64::try_from).transpose().map_err(|e| StoreError::InvalidSave(e.to_string()))?,
                ])?;
            }
        }
        next = end;
    }
    if next != journals.len() {
        return Err(StoreError::InvalidSave("the finance journals do not follow their commands".into()));
    }
    let mut insert_obligation = conn.prepare_cached(
        "INSERT INTO finance_obligation(id, source_key, club, side, kind, account, party, due, pence, raised)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
    )?;
    for ob in &books.obligations()[before.obligations..] {
        insert_obligation.execute(params![
            ob.id.0,
            ob.key,
            ob.club,
            match ob.side {
                Side::Receivable => "receivable",
                Side::Payable => "payable",
            },
            text(serde_json::to_string(&ob.kind))?,
            ob.account,
            serde_json::to_string(&ob.party)?,
            day(ob.due),
            ob.amount.pence(),
            ob.raised.0,
        ])?;
    }
    // Each movement is keyed by its journal, so only the new journals can have one.
    let mut insert_movement = conn.prepare_cached(
        "INSERT INTO finance_movement(journal_id, obligation_id, kind, day, pence) VALUES (?1, ?2, ?3, ?4, ?5)",
    )?;
    for journal in &journals[before.journals..] {
        let Some(ob) = books.moved_by(journal.id) else { continue };
        let movement = ob
            .settlements
            .iter()
            .map(|m| ("settlement", m))
            .chain(ob.adjustments.iter().map(|m| ("adjustment", m)))
            .find(|(_, m)| m.journal == journal.id);
        let (kind, movement) = movement.ok_or_else(|| StoreError::InvalidSave(format!("{} has no movement", ob.key)))?;
        insert_movement.execute(params![movement.journal.0, ob.id.0, kind, day(movement.date), movement.amount.pence()])?;
    }
    Ok(())
}

/// What the books held before an advance, so the rows of what it posted can be written.
#[derive(Clone, Copy)]
pub(crate) struct Mark {
    counts: Counts,
    log: usize,
}

pub(crate) fn mark(books: Option<&Books>) -> Option<Mark> {
    books.map(|books| Mark { counts: Counts::of(books), log: books.log().len() })
}

/// Write the rows of the commands the world posted since `mark`.
pub(crate) fn write_since(conn: &Connection, books: Option<&Books>, mark: Option<Mark>) -> Result<(), StoreError> {
    match (books, mark) {
        (Some(books), Some(mark)) if books.log().len() > mark.log => write(conn, books, mark.counts, mark.log),
        _ => Ok(()),
    }
}

/// Write the rows of books a new career starts with (its opening pack), command by
/// command, as if each had been sent on its own.
pub(crate) fn write_log(conn: &Connection, books: &Books) -> Result<(), StoreError> {
    write(conn, books, Counts { journals: 0, obligations: 0 }, 0)
}

/// The saved finance commands' JSON, in order (none before schema 12); `replay` parses
/// them and rebuilds the books.
pub(crate) fn read_commands(conn: &Connection, version: i32) -> Result<Vec<String>, StoreError> {
    if version < FINANCE_SCHEMA {
        return Ok(Vec::new());
    }
    let mut stmt = conn.prepare("SELECT seq, command FROM finance_command ORDER BY seq")?;
    let mut rows = stmt.query([])?;
    let mut saved: Vec<String> = Vec::new();
    while let Some(row) = rows.next()? {
        let seq: i64 = row.get(0)?;
        if seq != saved.len() as i64 {
            return Err(StoreError::InvalidSave(format!("finance command {seq} is out of sequence")));
        }
        saved.push(row.get(1)?);
    }
    Ok(saved)
}

pub(crate) fn replay(saved: &[String]) -> Result<Result<Books, FinanceError>, StoreError> {
    Ok(Books::replay_owned(crate::parse_all(saved)?))
}

/// Who took each club over, from the saved commands (`takeover::seats`): the world's boards
/// read it while the books are still being rebuilt. Few of the commands say so.
pub(crate) fn seats(saved: &[String]) -> Result<sim_core::finance::takeover::Seats, StoreError> {
    let about: Vec<String> = saved.iter()
        .filter(|text| ["ownership", "takeover"].iter().any(|name| text.starts_with(&format!("{{\"{name}\""))))
        .cloned().collect();
    Ok(sim_core::finance::takeover::seats(&crate::parse_all(&about)?))
}

/// What each club has built, from the saved commands: the world's players grow by it before
/// the books are rebuilt.
pub(crate) fn facilities(saved: &[String]) -> Result<sim_core::finance::works::Facilities, StoreError> {
    let about: Vec<String> = saved.iter()
        .filter(|text| ["schedule", "works", "stand"].iter().any(|name| text.starts_with(&format!("{{\"{name}\""))))
        .cloned().collect();
    Ok(sim_core::finance::works::Facilities::read(&crate::parse_all(&about)?))
}

/// Check the derived rows against books rebuilt from the commands: the counts on every
/// load, and every journal line, obligation, movement and close when `full`.
pub(crate) fn verify(conn: &Connection, books: &Books, full: bool) -> Result<(), StoreError> {
    let count = |table: &str| -> Result<usize, StoreError> {
        Ok(conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| row.get::<_, i64>(0))? as usize)
    };
    let movements: usize = books.obligations().iter().map(|o| o.settlements.len() + o.adjustments.len()).sum();
    let lines: usize = books.ledger().journals().iter().map(|j| j.request.lines.len()).sum();
    let clubs: std::collections::BTreeSet<u32> = books.ledger().journals().iter().map(|j| j.request.club).collect();
    let closes: usize = clubs.iter().map(|&club| books.ledger().closes(club).len()).sum();
    let expected = [
        ("finance_journal", books.ledger().journals().len()),
        ("finance_line", lines),
        ("finance_obligation", books.obligations().len()),
        ("finance_movement", movements),
        ("finance_close", closes),
    ];
    for (table, rows) in expected {
        if count(table)? != rows {
            return Err(StoreError::InvalidSave(format!("{table} does not match the saved finance commands")));
        }
    }
    if !full {
        return Ok(());
    }
    let mut stmt = conn.prepare(
        "SELECT j.id, j.source_key, j.club, j.period_year, j.period_month, j.adjustment, l.ordinal, l.account, l.pence
         FROM finance_journal j JOIN finance_line l ON l.journal_id = j.id ORDER BY j.id, l.ordinal",
    )?;
    let saved: Vec<(u32, String, u32, i32, u32, bool, usize, u16, i64)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?, r.get(7)?, r.get(8)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let rebuilt: Vec<_> = books
        .ledger()
        .journals()
        .iter()
        .flat_map(|j| {
            j.request.lines.iter().enumerate().map(move |(ordinal, line)| {
                (j.id.0, j.request.key.clone(), j.request.club, j.period.year, j.period.month, j.adjustment, ordinal, line.account, line.amount.pence())
            })
        })
        .collect();
    if saved != rebuilt {
        return Err(StoreError::InvalidSave("finance journals do not match the saved finance commands".into()));
    }
    let mut stmt = conn.prepare("SELECT obligation_id, sum(pence) FROM finance_movement GROUP BY obligation_id")?;
    let paid: HashMap<u32, i64> = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?.collect::<rusqlite::Result<_>>()?;
    for ob in books.obligations() {
        if paid.get(&ob.id.0).copied().unwrap_or(0) != ob.amount.pence() - ob.outstanding().pence() {
            return Err(StoreError::InvalidSave(format!("obligation {} does not match its movements", ob.key)));
        }
    }
    let mut stmt = conn.prepare("SELECT club, period_year, period_month, digest FROM finance_close")?;
    let digests: HashMap<(u32, i32, u32), String> = stmt
        .query_map([], |r| Ok(((r.get(0)?, r.get(1)?, r.get(2)?), r.get(3)?)))?
        .collect::<rusqlite::Result<_>>()?;
    for &club in &clubs {
        for close in books.ledger().closes(club) {
            if digests.get(&(club, close.period.year, close.period.month)) != Some(&format!("{:016x}", close.digest)) {
                return Err(StoreError::InvalidSave(format!("the close of {} does not match", close.period)));
            }
        }
    }
    Ok(())
}

/// A historical query straight from the saved rows: each account's balance for `club`
/// over every journal recorded in `through` or earlier (the trial balance at that
/// month's close), zero balances left out.
pub fn saved_balances(path: &Path, club: u32, through: Period) -> Result<BTreeMap<u16, i64>, StoreError> {
    let conn = open(path, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let mut stmt = conn.prepare(
        "SELECT l.account, sum(l.pence) FROM finance_line l JOIN finance_journal j ON j.id = l.journal_id
         WHERE j.club = ?1 AND (j.period_year < ?2 OR (j.period_year = ?2 AND j.period_month <= ?3))
         GROUP BY l.account HAVING sum(l.pence) <> 0 ORDER BY l.account",
    )?;
    let rows = stmt
        .query_map(params![club, through.year, through.month], |row| Ok((row.get(0)?, row.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use rusqlite::Connection;
    use sim_core::finance::{
        command::Command,
        fixture::{self, Branch},
        statements,
    };
    use sim_core::{ENGLAND, TeamId, WorldError, v2::career::MatchEngine};

    use super::*;
    use crate::{backup, check_integrity, create_league_with_finance, load};

    const CLUB: u32 = 102;

    fn career(dir: &Path, name: &str, finance: bool) -> PathBuf {
        let save = dir.join(name);
        let opening = finance.then_some(crate::Opening::Empty);
        create_league_with_finance(&save, ENGLAND, 4, TeamId(u64::from(CLUB)), MatchEngine::V2, None, Default::default(), Vec::new(), opening)
            .unwrap();
        save
    }

    /// Finance model 2 posts as the career advances: stop by stop, every reload rebuilds
    /// the same world and the rows pass the full check, and skipping to full time on four
    /// workers closes September and October with the same digests.
    #[test]
    fn posted_months_reload_exactly_and_skipping_posts_the_same() {
        use crate::{AdvanceCommand, LineupCommand, advance, submit_lineup};
        use sim_core::{Until, WorkerCount};
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("posting.sqlite");
        let opening = Some(crate::Opening::Pack(Box::new(sim_core::england_synthetic_pack())));
        let systems = sim_core::Systems { contracts: true, ..sim_core::Systems::new_career(MatchEngine::V2) };
        create_league_with_finance(&save, ENGLAND, 4, TeamId(u64::from(CLUB)), MatchEngine::V2, None, systems, Vec::new(), opening)
            .unwrap();
        let skipped = dir.path().join("skipped.sqlite");
        backup(&save, &skipped).unwrap();
        let step = |save: &Path, until: Until, workers: WorkerCount| -> Career {
            let career = load(save).unwrap();
            if let Some(view) = career.world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                && view.at_deadline
                && !view.sheet_submitted
            {
                submit_lineup(save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
            }
            advance(save, AdvanceCommand::new(until).unwrap(), workers).unwrap().0
        };
        let november = |career: &Career| career.world.now().to_string() >= "2026-11-02".to_string();
        loop {
            let live = step(&save, Until::NextStop, WorkerCount::ONE);
            assert_eq!(load(&save).unwrap().world.state_hash(), live.world.state_hash());
            if november(&live) {
                break;
            }
        }
        check_integrity(&save).unwrap();
        let four = "4".parse::<WorkerCount>().unwrap();
        while !november(&step(&skipped, Until::FullTime, four)) {}
        check_integrity(&skipped).unwrap();
        let (a, b) = (load(&save).unwrap(), load(&skipped).unwrap());
        let clubs: Vec<u32> = a.world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32).collect();
        for club in clubs {
            let closes = a.world.books().unwrap().ledger().closes(club);
            assert_eq!(closes.len(), 2, "club {club}");
            assert_eq!(closes, b.world.books().unwrap().ledger().closes(club), "club {club}");
        }
        let conn = Connection::open(&save).unwrap();
        let closes: i64 = conn.query_row("SELECT count(*) FROM finance_close", [], |r| r.get(0)).unwrap();
        assert_eq!(closes, 2 * 68);
    }

    /// Under enforced budgets and cost rules the boards' rulings and the leagues' filings are commands like any other: every stop
    /// reloads to the same world with the same rulings, and the rows pass the full check.
    #[test]
    fn enforced_rulings_reload_exactly() {
        // The Premier League looks at its 20 clubs on 1 October, the DFL at its 36 on the
        // 10th, LaLiga at its 42 on 10 September and the DNCG at its 36 on 31 October.
        rulings_reload(ENGLAND, TeamId(u64::from(CLUB)), "2026-10-03", 20);
        rulings_reload(sim_core::GERMANY, sim_core::league_clubs(sim_core::GERMANY).unwrap()[0].id, "2026-10-12", 36);
        rulings_reload(sim_core::SPAIN, sim_core::league_clubs(sim_core::SPAIN).unwrap()[0].id, "2026-09-14", 42);
        rulings_reload(sim_core::FRANCE, sim_core::league_clubs(sim_core::FRANCE).unwrap()[0].id, "2026-11-02", 36);
    }

    /// The TFF announces its 73 clubs' limits the day the books open.
    #[test]
    fn turkish_rulings_reload_exactly() {
        rulings_reload(sim_core::TURKEY, sim_core::league_clubs(sim_core::TURKEY).unwrap()[0].id, "2026-09-28", 73);
    }

    /// On 30 November the FIGC looks at Serie A's 20 clubs and Lega Pro at Serie C's 60.
    #[test]
    #[ignore = "three months of a country: run in release"]
    fn italian_rulings_reload_exactly() {
        rulings_reload(sim_core::ITALY, sim_core::league_clubs(sim_core::ITALY).unwrap()[0].id, "2026-12-02", 80);
    }

    fn rulings_reload(pack: &str, managed: TeamId, until: &str, filings: usize) {
        use crate::{AdvanceCommand, LineupCommand, advance, submit_lineup};
        use sim_core::{Until, WorkerCount};
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("enforced.sqlite");
        let opening = Some(crate::Opening::Controlled(
            Box::new(sim_core::synthetic_pack(pack).unwrap()),
            crate::Controls { budgets: true, cost_rules: Some(crate::CostRules::Enforce), ..Default::default() },
        ));
        let systems = sim_core::Systems { contracts: true, ..sim_core::Systems::new_career(MatchEngine::V2) };
        create_league_with_finance(&save, pack, 4, managed, MatchEngine::V2, None, systems, Vec::new(), opening)
            .unwrap();
        let mut career = load(&save).unwrap();
        while career.world.now().to_string().as_str() < until {
            if let Some(view) = career.world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                && view.at_deadline
                && !view.sheet_submitted
            {
                submit_lineup(&save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
            }
            let live = advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap().0;
            career = load(&save).unwrap();
            assert_eq!(career.world.state_hash(), live.world.state_hash());
            assert_eq!(career.world.books().unwrap().rulings(), live.world.books().unwrap().rulings());
            assert_eq!(career.world.books().unwrap().filings(), live.world.books().unwrap().filings());
        }
        assert!(!career.world.books().unwrap().rulings().is_empty());
        // A club that pays late is another matter.
        use sim_core::finance::regulator::Check;
        let tests = career.world.books().unwrap().filings().iter().filter(|f| !matches!(f.check, Check::Late | Check::Administration));
        assert_eq!(tests.count(), filings);
        assert!(career.world.spending_rule().is_some());
        check_integrity(&save).unwrap();
    }

    /// Four Championship clubs are left with no money, an owner who has none and a tax bill.
    /// At every stop from there, before, during and after their time in administration, the
    /// saved career reloads to the same world; and one skipped through on four workers has
    /// the same books. The manager's own club is one of the four, and his money page says so.
    #[test]
    #[ignore = "a season with a reload at every stop: run in release"]
    fn administrations_reload_exactly_and_skipping_gives_the_same() {
        use crate::{AdvanceCommand, LineupCommand, advance, submit_lineup};
        use sim_core::finance::books::{Kind, Raise};
        use sim_core::finance::ledger::{Currency, Line, Party, Reason, Request};
        use sim_core::finance::money::Pence;
        use sim_core::finance::owner::{Owner, OwnerKind};
        use sim_core::{Until, WorkerCount};
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("administration.sqlite");
        let opening = Some(crate::Opening::Controlled(
            Box::new(sim_core::england_synthetic_pack()),
            crate::Controls { budgets: true, cost_rules: Some(crate::CostRules::Enforce), transfers: true, ..Default::default() },
        ));
        let systems = sim_core::Systems {
            contracts: true, development: true, sackings: false, ..sim_core::Systems::new_career(MatchEngine::V2)
        };
        let ruined: Vec<u32> = sim_core::league_divisions(ENGLAND).unwrap()[1].1[..4].iter().map(|c| c.id.0 as u32).collect();
        // The manager's own club is one of them.
        create_league_with_finance(&save, ENGLAND, 4, TeamId(u64::from(ruined[0])), MatchEngine::V2, None, systems, Vec::new(), opening)
            .unwrap();
        for &club in &ruined {
            let world = load(&save).unwrap().world;
            let (today, cash) = (world.today(), Pence::new(world.books().unwrap().ledger().balance(club, 1000) as i64));
            let owner = Owner { kind: OwnerKind::FanTrust, wealth: Pence::ZERO, stance: 7_800, ambition: 0 };
            let gone = Request {
                key: format!("test/{club}"), club, currency: Currency::Gbp, effective: today, reason: Reason::Payment, memo: String::new(),
                lines: vec![Line::debit(5450, cash), Line::credit(1000, cash)], reverses: None,
            };
            let tax = Raise {
                key: format!("test/{club}/tax"), club, side: Side::Payable, kind: Kind::Tax, account: 2000, party: Party::Authority(1),
                counter: 5110, amount: Pence::new(4_000_000_000), effective: today, due: today, reason: Reason::Payroll, memo: String::new(),
            };
            for command in [Command::Owner { club, owner }, Command::Post { request: gone }, Command::Raise { raise: tax }] {
                let revision = load(&save).unwrap().revision;
                finance(&save, FinanceCommand::new(command, revision).unwrap()).unwrap();
            }
        }
        let skipped = dir.path().join("skipped.sqlite");
        backup(&save, &skipped).unwrap();
        let run = |save: &Path, until: Until, workers: WorkerCount, check: &mut dyn FnMut(&Career)| {
            loop {
                let career = load(save).unwrap();
                if career.world.now().to_string().as_str() >= "2027-04-02" {
                    return career;
                }
                if let Some(view) = career.world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    submit_lineup(save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
                }
                check(&advance(save, AdvanceCommand::new(until).unwrap(), workers).unwrap().0);
            }
        };
        let (mut inside, mut lent) = (0, 0);
        let career = run(&save, Until::NextStop, WorkerCount::ONE, &mut |live| {
            let again = load(&save).unwrap();
            assert_eq!(again.world.state_hash(), live.world.state_hash());
            let processes = again.world.books().unwrap().administrations();
            assert_eq!(processes, live.world.books().unwrap().administrations());
            inside += usize::from(processes.iter().any(|p| p.sale.is_none()));
            lent += usize::from(processes.iter().any(|p| p.sale.is_none() && p.lent.is_positive()));
        });
        check_integrity(&save).unwrap();
        let books = career.world.books().unwrap();
        assert!(inside > 0 && lent > 0, "{inside} stops with a club in administration, {lent} with one borrowing");
        assert!(books.administrations().iter().any(|p| p.sale.is_some()), "{:?}", books.administrations());
        // The money page tells the manager of his own club's in whole pounds.
        let own: Vec<_> = books.administrations().iter().rev().filter(|p| p.club == ruined[0]).collect();
        let page = crate::pages::answer(&career, &crate::pages::Ask::Money).unwrap();
        let shown = page["administration"].as_array().unwrap();
        assert!(!own.is_empty() && shown.len() == own.len());
        for (row, process) in shown.iter().zip(own) {
            let owed = process.owed;
            assert_eq!(row["since"], process.entered.to_string());
            assert_eq!(row["owed"], serde_json::json!([owed.football.pence() / 100, owed.bank.pence() / 100, owed.rest.pence() / 100]));
            assert_eq!(row["sold"]["date"].as_str().map(str::to_string), process.sale.map(|s| s.date.to_string()));
        }
        let other = run(&skipped, Until::FullTime, "4".parse().unwrap(), &mut |_| {});
        check_integrity(&skipped).unwrap();
        let end = career.world.today().min(other.world.today());
        let log = |career: &Career| {
            let log = career.world.books().unwrap().log();
            log.iter().filter(|c| c.latest_day() < end).cloned().collect::<Vec<_>>()
        };
        assert_eq!(log(&career), log(&other));
    }

    /// A January and a July of transfers: at every stop the saved career reloads to the
    /// same squads, contracts and books, and the rows pass the full check.
    #[test]
    #[ignore = "a season: run in release"]
    fn transfers_reload_exactly_through_a_january_and_a_july() {
        use crate::{AdvanceCommand, LineupCommand, MarketAction, MarketCommand, advance, market, submit_lineup};
        use sim_core::{Until, WorkerCount};
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("transfers.sqlite");
        let opening = Some(crate::Opening::Controlled(
            Box::new(sim_core::england_synthetic_pack()),
            crate::Controls { budgets: true, transfers: true, ..Default::default() },
        ));
        let systems = sim_core::Systems {
            contracts: true, development: true, sackings: false, ..sim_core::Systems::new_career(MatchEngine::V2)
        };
        create_league_with_finance(&save, ENGLAND, 2, TeamId(u64::from(CLUB)), MatchEngine::V2, None, systems, Vec::new(), opening)
            .unwrap();
        let mut career = load(&save).unwrap();
        // The manager lists three players, and says yes to whoever asks about the others.
        let act = |action: MarketAction, revision: u64| {
            let command = MarketCommand::new(action, revision).unwrap();
            let (career, receipt) = market(&save, command).unwrap();
            // A retried command changes nothing and says the same.
            let (again, repeated) = market(&save, command).unwrap();
            assert_eq!(again.revision, career.revision);
            assert_eq!(format!("{receipt:?}"), format!("{repeated:?}"));
            career
        };
        let ours: Vec<_> = career.world.matchday().unwrap().players.values()
            .filter(|p| p.team == TeamId(u64::from(CLUB))).map(|p| p.id).take(3).collect();
        for person in ours {
            career = act(MarketAction::List { person, fee: Some(50_000) }, career.revision);
        }
        // He offers everybody else round on loan, borrows when he can and calls one back.
        let rest: Vec<_> = career.world.matchday().unwrap().players.values()
            .filter(|p| p.team == TeamId(u64::from(CLUB))).map(|p| p.id).skip(3).collect();
        for &person in rest.iter().take(2) {
            career = act(MarketAction::LeaveOut { person, out: true }, career.revision);
        }
        for person in rest {
            career = act(MarketAction::ForLoan { person, on: true }, career.revision);
        }
        let mut recalled = false;
        let mut windows = [0; 2];
        while career.world.now().to_string() < "2027-07-20".to_string() {
            if let Some(view) = career.world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                && view.at_deadline
                && !view.sheet_submitted
            {
                submit_lineup(&save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
            }
            let live = advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap().0;
            let deals = live.world.transfers().unwrap();
            let now = [false, true].map(|summer| deals.iter().filter(|d| d.window.1 == summer).count());
            career = load(&save).unwrap();
            assert_eq!(career.world.state_hash(), live.world.state_hash());
            assert_eq!(career.world.matchday().unwrap().market, live.world.matchday().unwrap().market);
            if let Some(asked) = career.world.dealings().unwrap().approaches.iter().find(|a| a.open) {
                career = act(MarketAction::Answer { person: asked.person, accept: true }, career.revision);
            }
            if let Some(t) = career.world.loan_targets().unwrap().first() {
                // His board has the last word.
                let ask = MarketAction::Borrow { person: t.person, weekly: t.weekly, fee: t.fee };
                if let Ok((asked, _)) = market(&save, MarketCommand::new(ask, career.revision).unwrap()) {
                    career = asked;
                }
            }
            // In May and June he offers next season's contract to the first man his board backs.
            for r in career.world.ending_contracts().unwrap().into_iter().take(5) {
                let ask = MarketAction::Ahead { person: r.person, weekly: 2 * r.weekly.max(r.fair), seasons: 1 };
                if let Ok((asked, _)) = market(&save, MarketCommand::new(ask, career.revision).unwrap()) {
                    career = asked;
                    break;
                }
            }
            // And bids for one young player a stop, with a share of the next profit.
            let young = career.world.targets().unwrap().into_iter()
                .find(|t| t.person.0 < 100_000 && t.age < 23.0 && t.usual < 1_500_000);
            if let Some(t) = young {
                let ask = MarketAction::Bid { person: t.person, fee: 2 * t.usual, weekly: 3 * t.weekly, seasons: 3, sell_on: 1_000 };
                if let Ok((asked, _)) = market(&save, MarketCommand::new(ask, career.revision).unwrap()) {
                    career = asked;
                }
            }
            let us = career.world.matchday().unwrap().clubs[&TeamId(u64::from(CLUB))].code.clone();
            let out = career.world.loans().unwrap().into_iter().find(|l| l.running && l.parent == us);
            if let Some(loan) = out.filter(|_| !recalled) {
                career = act(MarketAction::Recall { person: loan.person }, career.revision);
                recalled = true;
            }
            if now != windows {
                assert_eq!(serde_json::to_value(career.world.loans().unwrap()).unwrap(), serde_json::to_value(live.world.loans().unwrap()).unwrap());
                assert_eq!(career.world.books().unwrap().log(), live.world.books().unwrap().log());
                assert_eq!(serde_json::to_value(career.world.agreements().unwrap()).unwrap(), serde_json::to_value(live.world.agreements().unwrap()).unwrap());
                assert_eq!(serde_json::to_value(career.world.transfers().unwrap()).unwrap(), serde_json::to_value(&deals).unwrap());
                windows = now;
            }
        }
        assert!(windows[0] > 20 && windows[1] > 20, "{windows:?} deals");
        let bids = career.world.dealings().unwrap().bids;
        assert!(bids.iter().any(|b| b.sell_on > 0 && b.reply == Some(sim_core::market::Reply::Done)), "{bids:?}");
        // The men who signed ahead came on 1 July.
        assert!(bids.iter().any(|b| b.ahead && b.reply == Some(sim_core::market::Reply::Done)),
            "{:?}", bids.iter().filter(|b| b.ahead).collect::<Vec<_>>());
        let agreed = career.world.agreements().unwrap();
        assert!(agreed.len() > 20 && agreed.iter().all(|a| !a.waits && a.starts == "2027-07-01"));
        assert!(recalled && career.world.loans().unwrap().iter().filter(|l| !l.running).count() > 20);
        assert!(!career.world.matchday().unwrap().market.replies.is_empty(), "no club asked");
        assert!(career.world.market_rule().is_some());
        check_integrity(&save).unwrap();
    }

    /// What the scouts saw is the same however a career is played: in one go, or a week at
    /// a time with a reload at each stop. A retried order is given once.
    #[test]
    #[ignore = "a third of a season twice: run in release"]
    fn scouts_reload_exactly_and_skipping_sees_the_same() {
        use crate::{AdvanceCommand, LineupCommand, ScoutAction, ScoutCommand, advance, scout, submit_lineup};
        use sim_core::scouting::Task;
        use sim_core::{SimInstant, Until, WorkerCount};
        const WEEK: i64 = 7 * 86_400;
        let dir = tempfile::tempdir().unwrap();
        let play = |name: &str, step: i64| {
            let save = dir.path().join(name);
            let opening = Some(crate::Opening::Controlled(
                Box::new(sim_core::england_synthetic_pack()),
                crate::Controls { budgets: true, transfers: true, scouting: true, ..Default::default() },
            ));
            let systems = sim_core::Systems {
                contracts: true, development: true, sackings: false, ..sim_core::Systems::new_career(MatchEngine::V2)
            };
            let club = TeamId(u64::from(CLUB));
            let mut career = create_league_with_finance(&save, ENGLAND, 2, club, MatchEngine::V2, None, systems, Vec::new(), opening).unwrap();
            let start = career.world.now().seconds();
            let mut people: Vec<_> = career.world.matchday().unwrap().players.values().filter(|p| p.team != club).map(|p| p.id).collect();
            people.truncate(400);
            for (number, person) in [(1, people[0]), (2, people[399])] {
                let command = ScoutCommand::new(ScoutAction::Order { scout: number, task: Task::Player { person, matches: 6 } }, career.revision).unwrap();
                career = scout(&save, command).unwrap();
                assert_eq!(scout(&save, command).unwrap().revision, career.revision);
            }
            career = scout(&save, ScoutCommand::new(ScoutAction::Shortlist { person: people[0], on: true }, career.revision).unwrap()).unwrap();
            assert_eq!(career.world.matchday().unwrap().scouting.orders.len(), 2);
            let end = start + 20 * WEEK;
            while career.world.now().seconds() < end {
                if let Some(view) = career.world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    submit_lineup(&save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
                }
                let next = (career.world.now().seconds() + step).min(end);
                let live = advance(&save, AdvanceCommand::new(Until::Instant(SimInstant::from_seconds(next))).unwrap(), WorkerCount::ONE).unwrap().0;
                career = load(&save).unwrap();
                assert_eq!(career.world.state_hash(), live.world.state_hash());
            }
            check_integrity(&save).unwrap();
            let world = &career.world;
            let reports: Vec<_> = people.iter().filter_map(|&person| world.scout_report(person).ok()).collect();
            assert!(reports.len() > 350, "{} still at other clubs", reports.len());
            let seen = reports.iter().filter(|r| !r.scouts.is_empty()).count();
            let said = serde_json::to_string(&(&reports, world.scouts().unwrap(), world.recommended().unwrap(), world.shortlisted().unwrap())).unwrap();
            (world.state_hash(), said, seen)
        };
        let (long, short) = (play("long.sqlite", 20 * WEEK), play("short.sqlite", WEEK));
        assert!(long.2 > 20, "{} players seen", long.2);
        assert_eq!(long, short);
    }

    /// Staff the manager took on, and those who came with other clubs' managers, are the
    /// same however a career is played: in one go, or four weeks at a time with a reload
    /// between. A retried hire is made once.
    #[test]
    #[ignore = "a season and a half twice: run in release"]
    fn staff_reload_exactly_and_skipping_gives_the_same() {
        use crate::{AdvanceCommand, HireCommand, LineupCommand, Session, hire};
        use sim_core::staff::Post;
        use sim_core::{SimInstant, Until, WorkerCount};
        const WEEK: i64 = 7 * 86_400;
        let dir = tempfile::tempdir().unwrap();
        let play = |name: &str, step: i64| {
            let save = dir.path().join(name);
            let opening = Some(crate::Opening::Controlled(
                Box::new(sim_core::england_synthetic_pack()),
                crate::Controls { budgets: true, transfers: true, scouting: true, staff: true, ..Default::default() },
            ));
            let systems = sim_core::Systems {
                contracts: true, development: true, ..sim_core::Systems::new_career(MatchEngine::V2)
            };
            let club = TeamId(u64::from(CLUB));
            let mut career = create_league_with_finance(&save, ENGLAND, 6, club, MatchEngine::V2, None, systems, Vec::new(), opening).unwrap();
            for post in Post::ALL {
                let looking = career.world.staff_candidates().unwrap();
                let Some(who) = looking.iter().find(|c| c.post == post && c.comes) else { continue };
                let command = HireCommand::new(post, who.number, 1, career.revision).unwrap();
                let Ok((after, receipt)) = hire(&save, command) else { continue };
                let (again, same) = hire(&save, command).unwrap();
                assert_eq!((again.revision, same.name, same.payoff), (after.revision, receipt.name, receipt.payoff));
                career = after;
            }
            assert!(career.world.matchday().unwrap().staff.len() >= 4);
            let end = career.world.now().seconds() + 74 * WEEK;
            let mut open = Session::open(&save).unwrap();
            let mut reload_at = career.world.now().seconds() + step;
            let mut stopped = i64::MIN;
            loop {
                let career = open.career().unwrap();
                let (now, managed) = (career.world.now().seconds(), career.world.managed_club());
                if now >= end || managed != Some(club) {
                    break;
                }
                if now >= reload_at {
                    let before = career.world.state_hash();
                    open = Session::open(&save).unwrap();
                    assert_eq!(open.career().unwrap().world.state_hash(), before);
                    reload_at += step;
                    continue;
                }
                if let Some(view) = career.world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    let command = LineupCommand::new(fixture.id, lineup, career.revision).unwrap();
                    open.submit_lineup(command).unwrap();
                }
                // Only the next stop opens a new season: a date stops at its door.
                let next = Until::Instant(SimInstant::from_seconds(reload_at.min(end)));
                let until = if now == stopped { Until::NextStop } else { next };
                stopped = now;
                open.advance(AdvanceCommand::new(until).unwrap(), WorkerCount::all()).unwrap();
            }
            career = load(&save).unwrap();
            check_integrity(&save).unwrap();
            assert!(career.world.board().unwrap().iter().map(|b| b.hire as usize).sum::<usize>() > 5);
            (career.world.now(), career.world.state_hash(), serde_json::to_string(&career.world.staff().ok()).unwrap())
        };
        assert_eq!(play("long.sqlite", 74 * WEEK), play("short.sqlite", 4 * WEEK));
    }

    /// Clubs change hands over a season and a half, and a career loaded every four weeks has
    /// the same owners, managers and books as one played through.
    #[test]
    #[ignore = "plays three seasons"]
    fn sales_of_clubs_reload_exactly_and_skipping_gives_the_same() {
        use crate::{AdvanceCommand, LineupCommand, Session};
        use sim_core::{SimInstant, Until, WorkerCount};
        const WEEK: i64 = 7 * 86_400;
        let dir = tempfile::tempdir().unwrap();
        let play = |name: &str, step: i64| {
            let save = dir.path().join(name);
            let opening = Some(crate::Opening::Controlled(
                Box::new(sim_core::england_synthetic_pack()),
                crate::Controls { budgets: true, transfers: true, scouting: true, staff: true, owners: true, ..Default::default() },
            ));
            let systems = sim_core::Systems {
                contracts: true, development: true, ..sim_core::Systems::new_career(MatchEngine::V2)
            };
            let club = TeamId(u64::from(CLUB));
            let mut career = create_league_with_finance(&save, ENGLAND, 6, club, MatchEngine::V2, None, systems, Vec::new(), opening).unwrap();
            let end = career.world.now().seconds() + 74 * WEEK;
            let mut open = Session::open(&save).unwrap();
            let mut reload_at = career.world.now().seconds() + step;
            let mut stopped = i64::MIN;
            loop {
                let career = open.career().unwrap();
                let (now, managed) = (career.world.now().seconds(), career.world.managed_club());
                if now >= end || managed != Some(club) {
                    break;
                }
                if now >= reload_at {
                    let before = career.world.state_hash();
                    open = Session::open(&save).unwrap();
                    assert_eq!(open.career().unwrap().world.state_hash(), before);
                    reload_at += step;
                    continue;
                }
                if let Some(view) = career.world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    let command = LineupCommand::new(fixture.id, lineup, career.revision).unwrap();
                    open.submit_lineup(command).unwrap();
                }
                // Only the next stop opens a new season: a date stops at its door.
                let next = Until::Instant(SimInstant::from_seconds(reload_at.min(end)));
                let until = if now == stopped { Until::NextStop } else { next };
                stopped = now;
                open.advance(AdvanceCommand::new(until).unwrap(), WorkerCount::all()).unwrap();
            }
            career = load(&save).unwrap();
            check_integrity(&save).unwrap();
            // A sale old enough for the new owner to have sat in judgement.
            let owners = career.world.owners().unwrap();
            assert!(owners.sold.iter().any(|s| s.price.is_some() && (career.world.today() - s.date).num_days() > 60));
            (career.world.now(), career.world.state_hash(), serde_json::to_string(&owners).unwrap())
        };
        assert_eq!(play("long.sqlite", 74 * WEEK), play("short.sqlite", 4 * WEEK));
    }

    /// Boys who sign, boys who go and the manager's word on his own are the same however a
    /// career is played: in one go, or four weeks at a time with a reload between. A
    /// retried word is one word.
    #[test]
    #[ignore = "a season and a half twice: run in release"]
    fn youth_reload_exactly_and_skipping_gives_the_same() {
        use crate::{AdvanceCommand, LineupCommand, Session, YouthCommand, youth};
        use sim_core::youth::Step;
        use sim_core::{SimInstant, Until, WorkerCount};
        const WEEK: i64 = 7 * 86_400;
        let dir = tempfile::tempdir().unwrap();
        let play = |name: &str, step: i64| {
            let save = dir.path().join(name);
            let opening = Some(crate::Opening::Controlled(
                Box::new(sim_core::england_synthetic_pack()),
                crate::Controls { budgets: true, transfers: true, scouting: true, staff: true, ..Default::default() },
            ));
            let systems = sim_core::Systems {
                contracts: true, development: true, youth: true, sackings: false, ..sim_core::Systems::new_career(MatchEngine::V2)
            };
            let club = TeamId(u64::from(CLUB));
            let mut career = create_league_with_finance(&save, ENGLAND, 7, club, MatchEngine::V2, None, systems, Vec::new(), opening).unwrap();
            // One the head of the academy would let go, of each year, and one he would keep.
            let boys = career.world.youth(None).unwrap().boys;
            let pick = |under: u8, advice: Step| boys.iter().rfind(|b| b.under == under && b.advice == Some(advice)).unwrap().person;
            let words = [(pick(16, Step::Offer), Step::Release), (pick(16, Step::Release), Step::Offer), (pick(17, Step::Extend), Step::Release), (pick(18, Step::Release), Step::Offer)];
            for (person, step) in words {
                let command = YouthCommand::new(person, step, career.revision).unwrap();
                career = youth(&save, command).unwrap();
                let again = youth(&save, command).unwrap();
                assert_eq!((again.revision, again.world.state_hash()), (career.revision, career.world.state_hash()));
            }
            assert_eq!(career.world.matchday().unwrap().youth.len(), 4);
            let end = career.world.now().seconds() + 74 * WEEK;
            let mut open = Session::open(&save).unwrap();
            let mut reload_at = career.world.now().seconds() + step;
            let mut stopped = i64::MIN;
            loop {
                let career = open.career().unwrap();
                let now = career.world.now().seconds();
                if now >= end {
                    break;
                }
                if now >= reload_at {
                    let said = |world: &sim_core::World| (world.state_hash(), serde_json::to_string(&world.youth(None).unwrap()).unwrap());
                    let before = said(&career.world);
                    open = Session::open(&save).unwrap();
                    assert_eq!(said(&open.career().unwrap().world), before);
                    reload_at += step;
                    continue;
                }
                if let Some(view) = career.world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    let command = LineupCommand::new(fixture.id, lineup, career.revision).unwrap();
                    open.submit_lineup(command).unwrap();
                }
                // Only the next stop opens a new season: a date stops at its door.
                let next = Until::Instant(SimInstant::from_seconds(reload_at.min(end)));
                let until = if now == stopped { Until::NextStop } else { next };
                stopped = now;
                open.advance(AdvanceCommand::new(until).unwrap(), WorkerCount::all()).unwrap();
            }
            career = load(&save).unwrap();
            check_integrity(&save).unwrap();
            let state = career.world.matchday().unwrap();
            // The manager's boy signed (his board pays, or has said why not), and the one
            // he let go did not.
            assert!(state.players.get(&words[2].0).is_none_or(|p| p.team == TeamId::NONE));
            let joined = state.players.values().filter(|p| p.joined.is_some() && sim_core::contract::joined_from_outside(p.id) == Some(false)).count();
            assert!(joined > 100, "{joined} came through");
            (career.world.now(), career.world.state_hash(), serde_json::to_string(&career.world.youth(None).unwrap()).unwrap())
        };
        assert_eq!(play("long.sqlite", 74 * WEEK), play("short.sqlite", 4 * WEEK));
    }

    /// The manager's sponsors are the same however a career is played: in one go, or four
    /// weeks at a time with a reload between, from its first September to its second. He
    /// takes the offers the assistant would not, on the day the season ends, and a retried
    /// word is one word.
    #[test]
    #[ignore = "a season twice: run in release"]
    fn sponsors_reload_exactly_and_skipping_gives_the_same() {
        use crate::{AdvanceCommand, LineupCommand, Session, SponsorCommand};
        use sim_core::{SimInstant, Until, WorkerCount};
        const WEEK: i64 = 7 * 86_400;
        let dir = tempfile::tempdir().unwrap();
        let play = |name: &str, step: i64| {
            let save = dir.path().join(name);
            let opening = Some(crate::Opening::Controlled(
                Box::new(sim_core::england_synthetic_pack()),
                crate::Controls { budgets: true, transfers: true, ..Default::default() },
            ));
            let systems = sim_core::Systems { contracts: true, sackings: false, ..sim_core::Systems::new_career(MatchEngine::V2) };
            let club = TeamId(u64::from(CLUB));
            let career = create_league_with_finance(&save, ENGLAND, 7, club, MatchEngine::V2, None, systems, Vec::new(), opening).unwrap();
            let end = career.world.now().seconds() + 56 * WEEK;
            let mut open = Session::open(&save).unwrap();
            let mut reload_at = career.world.now().seconds() + step;
            let mut stopped = i64::MIN;
            let mut wanted: Vec<(sim_core::finance::sponsors::Space, String, u16, sim_core::finance::money::Pence)> = Vec::new();
            loop {
                let career = open.career().unwrap();
                let now = career.world.now().seconds();
                if now >= end {
                    break;
                }
                let view = career.world.sponsors(None).unwrap();
                if career.world.season_ended() && wanted.is_empty() {
                    let mut revision = career.revision;
                    for pick in view.offers.iter().filter(|o| !o.assistant) {
                        if wanted.iter().any(|(space, ..)| *space == pick.deal.space) {
                            continue;
                        }
                        let command = SponsorCommand::new(pick.deal.space, pick.offer, revision).unwrap();
                        open.sponsor(command).unwrap();
                        let after = (open.career().unwrap().revision, open.career().unwrap().world.state_hash());
                        open.sponsor(command).unwrap();
                        assert_eq!((open.career().unwrap().revision, open.career().unwrap().world.state_hash()), after);
                        wanted.push((pick.deal.space, pick.deal.sponsor.clone(), pick.deal.until, pick.deal.annual));
                        revision = after.0;
                    }
                    assert!(!wanted.is_empty(), "no deal ran out");
                    continue;
                }
                if now >= reload_at {
                    let before = (career.world.state_hash(), view);
                    open = Session::open(&save).unwrap();
                    let world = &open.career().unwrap().world;
                    assert_eq!((world.state_hash(), world.sponsors(None).unwrap()), before);
                    reload_at += step;
                    continue;
                }
                if let Some(view) = career.world.matchday_view().unwrap()
                    && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                    && view.at_deadline
                    && !view.sheet_submitted
                {
                    let command = LineupCommand::new(fixture.id, lineup, career.revision).unwrap();
                    open.submit_lineup(command).unwrap();
                }
                // Only the next stop opens a new season: a date stops at its door.
                let next = Until::Instant(SimInstant::from_seconds(reload_at.min(end)));
                let until = if now == stopped { Until::NextStop } else { next };
                stopped = now;
                open.advance(AdvanceCommand::new(until).unwrap(), WorkerCount::all()).unwrap();
            }
            let career = load(&save).unwrap();
            check_integrity(&save).unwrap();
            // What he took is what he has, if his club kept its division.
            let view = career.world.sponsors(None).unwrap();
            assert_eq!(view.division, 1);
            for (space, sponsor, until, annual) in wanted {
                let deal = view.deals.iter().find(|d| d.space == space).unwrap();
                assert_eq!((&deal.sponsor, deal.until, deal.annual), (&sponsor, until, annual));
            }
            (career.world.now(), career.world.state_hash(), view)
        };
        assert_eq!(play("long.sqlite", 56 * WEEK), play("short.sqlite", 4 * WEEK));
    }

    /// A deal settles both clubs' books in one saved command: its bid's hold gives way, the
    /// later instalment is paid once by both sides as the career plays on, the registration
    /// amortises by itself beside the opening's pool, and every row reloads.
    #[test]
    fn a_deal_settles_both_clubs_through_the_save() {
        use crate::{AdvanceCommand, LineupCommand, advance, submit_lineup};
        use sim_core::finance::{deal::{Deal, Instalment}, money::Pence};
        use sim_core::{Until, WorkerCount};
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("deal.sqlite");
        let opening = Some(crate::Opening::Pack(Box::new(sim_core::england_synthetic_pack())));
        let systems = sim_core::Systems { contracts: true, ..sim_core::Systems::new_career(MatchEngine::V2) };
        create_league_with_finance(&save, ENGLAND, 4, TeamId(u64::from(CLUB)), MatchEngine::V2, None, systems, Vec::new(), opening)
            .unwrap();
        let send = |command: Command| {
            let revision = load(&save).unwrap().revision;
            finance(&save, FinanceCommand::new(command, revision).unwrap())
        };
        let career = load(&save).unwrap();
        let clubs: Vec<u32> = career.world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32).collect();
        // The deepest pocket with a bottom (a state fund's owner covers any fee).
        let fee_of = |c: u32| career.world.budget(c).unwrap().fee_by_cash;
        let buyer = clubs.iter().copied().filter(|&c| fee_of(c) < 50_000_000_000).max_by_key(|&c| fee_of(c)).unwrap();
        let seller = *clubs.iter().find(|&&c| c != buyer).unwrap();
        // A graduate's id needs 41 bits: the ledger keeps all of them.
        let person = sim_core::contract::joiner_id(false, 2026, TeamId(u64::from(seller)), 0).0;
        let today = career.world.forecast(buyer, sim_core::CashScenario::Base).unwrap().start;
        let on = |days: usize| (0..days).fold(today, |d, _| d.succ_opt().unwrap());
        let later = on(24);
        let deal = |pounds: i64| Deal {
            key: "deal-1".into(),
            buyer,
            seller,
            person,
            registered: today,
            contract_end: on(3 * 365),
            instalments: vec![
                Instalment { date: today, amount: Pence::new(pounds * 50) },
                Instalment { date: later, amount: Pence::new(pounds * 50) },
            ],
            direct: None,
            seller_asset: None,
            sell_ons: Vec::new(),
            training: Vec::new(),
            player_share: 0,
        };
        // Too dear for the buyer, and a club nobody knows: refused, and nothing is written.
        let before = load(&save).unwrap().world.state_hash();
        let error = send(Command::Deal { deal: Box::new(deal(5_000_000_000)) }).unwrap_err().to_string();
        assert!(error.contains("below the floor"), "{error}");
        let stranger = Deal { seller: 9_999, ..deal(1_000_000) };
        assert!(send(Command::Deal { deal: Box::new(stranger) }).unwrap_err().to_string().contains("not in this career"));
        assert_eq!(load(&save).unwrap().world.state_hash(), before);
        let cash = |career: &Career, club: u32| career.world.books().unwrap().ledger().balance(club, 1000);
        let held = deal(1_200_000);
        send(Command::Reserve { reservation: held.hold() }).unwrap();
        let start = load(&save).unwrap();
        send(Command::Deal { deal: Box::new(held.clone()) }).unwrap();
        let career = load(&save).unwrap();
        assert_eq!(career.world.books().unwrap().reservations(buyer).count(), 0);
        assert_eq!(cash(&career, buyer) - cash(&start, buyer), -60_000_000);
        assert_eq!(cash(&career, seller) - cash(&start, seller), 60_000_000);
        assert_eq!(career.world.books().unwrap().registered(buyer), (120_000_000, 0));
        // The same deal again changes nothing.
        let (_, outcome) = send(Command::Deal { deal: Box::new(held) }).unwrap();
        assert!(!outcome.changed());
        check_integrity(&save).unwrap();
        let mut career = load(&save).unwrap();
        while career.world.now().to_string() < "2026-11-02".to_string() {
            if let Some(view) = career.world.matchday_view().unwrap()
                && let (Some(fixture), Some(lineup)) = (view.next_fixture.as_ref(), view.lineup.clone())
                && view.at_deadline
                && !view.sheet_submitted
            {
                submit_lineup(&save, LineupCommand::new(fixture.id, lineup, career.revision).unwrap()).unwrap();
            }
            let live = advance(&save, AdvanceCommand::new(Until::FullTime).unwrap(), WorkerCount::ONE).unwrap().0;
            career = load(&save).unwrap();
            assert_eq!(career.world.state_hash(), live.world.state_hash());
        }
        let books = career.world.books().unwrap();
        for half in ["payable", "receivable"] {
            let paid = books.obligation_by_key(&format!("deal/deal-1/instalment/2/{half}")).unwrap();
            assert!(paid.outstanding().is_zero());
            assert_eq!(paid.settlements.len(), 1);
            assert_eq!(paid.settlements[0].date, later);
        }
        // Two months of the pool, and the registration's own share of three years beside it.
        let journals: Vec<_> = books.ledger().journals_of(buyer).filter(|j| j.request.key.starts_with("amortisation/")).collect();
        let own: i128 = journals.iter().flat_map(|j| &j.request.lines).filter(|l| l.account == 1210 && l.player == Some(person))
            .map(|l| -i128::from(l.amount.pence())).sum();
        assert_eq!(books.registered(buyer), (120_000_000, own));
        assert!((4_000_000..7_000_000).contains(&own), "{own} amortised");
        assert_eq!(journals.len(), 4);
        for club in [buyer, seller] {
            assert!(books.reconcile(club).is_empty());
        }
        check_integrity(&save).unwrap();
        let conn = Connection::open(&save).unwrap();
        let named: i64 = conn.query_row("SELECT count(*) FROM finance_line WHERE player_id = ?1", [person as i64], |r| r.get(0)).unwrap();
        assert!(named >= 2);
    }

    /// Holds go through the save like any command: one that fits is kept, one that would
    /// take the club's cash below its floor is refused with the day, a counteroffer
    /// replaces its hold, and a release frees it, every step surviving a reload.
    #[test]
    fn reservations_are_quoted_kept_and_released_through_the_save() {
        use sim_core::finance::forecast::{Payment, Reservation};
        use sim_core::finance::money::Pence;
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("held.sqlite");
        let opening = Some(crate::Opening::Pack(Box::new(sim_core::england_synthetic_pack())));
        let systems = sim_core::Systems { contracts: true, ..Default::default() };
        create_league_with_finance(&save, ENGLAND, 4, TeamId(u64::from(CLUB)), MatchEngine::V2, None, systems, Vec::new(), opening)
            .unwrap();
        let career = load(&save).unwrap();
        // The club with the most room over its floor (many forecasts dip below it before
        // owners fund anything).
        let clubs: Vec<u32> = career.world.matchday().unwrap().clubs.keys().map(|id| id.0 as u32).collect();
        let room_of = |club: u32| {
            let forecast = career.world.forecast(club, sim_core::CashScenario::Base).unwrap();
            forecast.low(&[]).1 - career.world.cash_floor(club)
        };
        let club = clubs.into_iter().max_by_key(|&c| room_of(c)).unwrap();
        assert!(room_of(club) > 100_000_000, "no club has £1m of room");
        let forecast = career.world.forecast(club, sim_core::CashScenario::Base).unwrap();
        let day = (0..30).fold(forecast.start, |d, _| d.succ_opt().unwrap());
        let hold = |key: &str, pounds: i64| Reservation {
            key: key.into(),
            club,
            memo: "fee".into(),
            payments: vec![Payment { date: day, amount: Pence::new(pounds * 100) }],
            wage: None,
        };
        let send = |command: Command| {
            let revision = load(&save).unwrap().revision;
            finance(&save, FinanceCommand::new(command, revision).unwrap())
        };
        send(Command::Reserve { reservation: hold("bid/a", 1_000_000) }).unwrap();
        // The most a second hold can take, with A held and what the owner would put in,
        // as the forecast quotes it: one pound more is refused through the save.
        assert!(forecast.support.is_some(), "the club has an owner");
        let floor = career.world.cash_floor(club);
        let pay = sim_core::finance::forecast::PayCalendar { wages_day: 28, tax_day: 22, tax_percent: 14 };
        let fits = |pounds: i64| {
            matches!(forecast.quote(&[hold("bid/a", 1_000_000)], &hold("bid/b", pounds), floor, &pay),
                sim_core::finance::forecast::Verdict::Fits { .. })
        };
        let (mut lo, mut hi) = (1i64, 10_000_000_000i64);
        assert!(fits(lo) && !fits(hi));
        while hi - lo > 1 {
            let mid = (lo + hi) / 2;
            if fits(mid) { lo = mid } else { hi = mid }
        }
        let err = send(Command::Reserve { reservation: hold("bid/b", hi) }).unwrap_err().to_string();
        assert!(err.contains("refused") && err.contains("below the floor"), "{err}");
        send(Command::Reserve { reservation: hold("bid/b", lo) }).unwrap();
        let loaded = load(&save).unwrap();
        assert_eq!(loaded.world.books().unwrap().reservations(club).count(), 2);
        check_integrity(&save).unwrap();
        // A counteroffer for A replaces its hold rather than adding one.
        send(Command::Reserve { reservation: hold("bid/a", 500_000) }).unwrap();
        let loaded = load(&save).unwrap();
        let held: Vec<_> = loaded.world.books().unwrap().reservations(club).cloned().collect();
        assert_eq!(held.len(), 2);
        assert_eq!(held[0].payments[0].amount, Pence::new(50_000_000));
        send(Command::Release { key: "bid/b".into() }).unwrap();
        assert!(send(Command::Release { key: "bid/b".into() }).is_err());
        let loaded = load(&save).unwrap();
        assert_eq!(loaded.world.books().unwrap().reservations(club).count(), 1);
        check_integrity(&save).unwrap();
    }

    #[test]
    fn a_career_opened_from_the_synthetic_pack_saves_and_reloads_its_books() {
        let dir = tempfile::tempdir().unwrap();
        let save = dir.path().join("opened.sqlite");
        let pack = sim_core::england_synthetic_pack();
        let opening = Some(crate::Opening::Pack(Box::new(pack.clone())));
        let systems = sim_core::Systems { contracts: true, ..Default::default() };
        let career = create_league_with_finance(&save, ENGLAND, 4, TeamId(u64::from(CLUB)), MatchEngine::V2, None, systems, Vec::new(), opening)
            .unwrap();
        assert_eq!(career.world.books().unwrap().ledger().clubs().count(), 68);
        // An opening, a schedule and an owner for each club, and the season turn.
        assert_eq!(career.world.books().unwrap().log().len(), 3 * 68 + 1);
        let loaded = load(&save).unwrap();
        assert_eq!(loaded.world.state_hash(), career.world.state_hash());
        check_integrity(&save).unwrap();
        let conn = Connection::open(&save).unwrap();
        let count = |table: &str| -> i64 { conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |r| r.get(0)).unwrap() };
        assert_eq!(count("finance_command"), 3 * 68 + 1);
        assert_eq!(count("finance_journal"), 68);
        let obligations = loaded.world.books().unwrap().obligations().len() as i64;
        assert_eq!(count("finance_obligation"), obligations);
        // The rows answer a historical query with the pack's own figures.
        let september = sim_core::finance::ledger::Period { year: 2026, month: 9 };
        let saved = saved_balances(&save, CLUB, september).unwrap();
        let ours = pack.club(CLUB).unwrap();
        let cash = ours.balances.iter().find(|f| f.account == 1000).unwrap().amount.pence();
        assert_eq!(saved.get(&1000), Some(&cash));
        let wages = ours.year_to_date.iter().find(|f| f.account == 5100).unwrap().amount.pence();
        assert_eq!(saved.get(&5100), Some(&wages));
        // A club outside this two-division world is not opened.
        assert!(saved_balances(&save, 901, september).unwrap().is_empty());
    }

    fn send(save: &Path, command: &Command) -> Result<(Career, Outcome), StoreError> {
        let revision = load(save)?.revision;
        finance(save, FinanceCommand::new(command.clone(), revision)?)
    }

    #[test]
    fn the_fixture_persists_and_every_reload_and_query_reads_it_back() {
        let dir = tempfile::tempdir().unwrap();
        let save = career(dir.path(), "books.sqlite", true);
        for command in fixture::commands(Branch::Correction, CLUB) {
            let (career, _) = send(&save, &command).unwrap();
            assert_eq!(load(&save).unwrap().world.state_hash(), career.world.state_hash());
        }
        check_integrity(&save).unwrap();
        let career = load(&save).unwrap();
        let books = career.world.books().unwrap();
        let pure = fixture::run(Branch::Correction).unwrap();
        for period in [fixture::JULY, fixture::AUGUST] {
            let mut ours = fixture::month(books, CLUB, period).unwrap();
            let theirs = fixture::month(&pure.books, fixture::CLUB, period).unwrap();
            ours.digest = theirs.digest;
            assert_eq!(ours, theirs, "{period}");
            let derived: BTreeMap<u16, i64> = statements::trial_balance(books.ledger(), CLUB, period)
                .into_iter()
                .filter(|(_, pence)| *pence != 0)
                .map(|(account, pence)| (account, pence as i64))
                .collect();
            assert_eq!(saved_balances(&save, CLUB, period).unwrap(), derived, "{period}");
        }
        // July's balances in the save are as July closed: the credit note is in August.
        assert_eq!(saved_balances(&save, CLUB, fixture::JULY).unwrap()[&1100], 120_000_00);
    }

    #[test]
    fn a_retried_command_returns_its_outcome_and_a_reused_id_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        let save = career(dir.path(), "retry.sqlite", true);
        let commands = fixture::commands(Branch::Main, CLUB);
        let revision = load(&save).unwrap().revision;
        let first = FinanceCommand::new(commands[0].clone(), revision).unwrap();
        let id = first.id;
        let again = FinanceCommand { id, command: commands[0].clone(), seen_revision: revision };
        let (career, outcome) = finance(&save, first).unwrap();
        let (retried, repeat) = finance(&save, again).unwrap();
        assert_eq!((repeat, retried.revision), (outcome, career.revision));
        let reused = FinanceCommand { id, command: commands[1].clone(), seen_revision: career.revision };
        assert!(matches!(finance(&save, reused), Err(StoreError::CommandConflict(_))));
        // The same source key under a new command id changes nothing in the books.
        let (_, same) = send(&save, &commands[0]).unwrap();
        assert!(!same.changed());
        assert_eq!(load(&save).unwrap().world.books().unwrap().log().len(), 1);
        let stale = FinanceCommand::new(commands[1].clone(), revision).unwrap();
        assert!(matches!(finance(&save, stale), Err(StoreError::StaleRevision { .. })));
    }

    #[test]
    fn a_failure_before_commit_leaves_the_save_as_it_was() {
        let dir = tempfile::tempdir().unwrap();
        let save = career(dir.path(), "crash.sqlite", true);
        let commands = fixture::commands(Branch::Main, CLUB);
        send(&save, &commands[0]).unwrap();
        let before = load(&save).unwrap();
        FAIL_BEFORE_COMMIT.with(|fail| fail.set(true));
        assert!(send(&save, &commands[1]).is_err());
        let after = load(&save).unwrap();
        assert_eq!((after.world.state_hash(), after.revision), (before.world.state_hash(), before.revision));
        let rows: i64 = Connection::open(&save).unwrap().query_row("SELECT count(*) FROM finance_journal", [], |r| r.get(0)).unwrap();
        assert_eq!(rows, 1);
        send(&save, &commands[1]).unwrap();
        check_integrity(&save).unwrap();
    }

    #[test]
    fn a_backup_carries_the_books_and_tampering_is_caught() {
        let dir = tempfile::tempdir().unwrap();
        let save = career(dir.path(), "backup.sqlite", true);
        for command in fixture::commands(Branch::Main, CLUB) {
            send(&save, &command).unwrap();
        }
        let copy = dir.path().join("copy.sqlite");
        backup(&save, &copy).unwrap();
        assert_eq!(load(&copy).unwrap().world.state_hash(), load(&save).unwrap().world.state_hash());
        check_integrity(&copy).unwrap();
        let conn = Connection::open(&copy).unwrap();
        conn.execute("UPDATE finance_line SET pence = pence + 1 WHERE journal_id = 0 AND ordinal = 0", []).unwrap();
        drop(conn);
        assert!(load(&copy).is_ok(), "a load checks counts only");
        assert!(check_integrity(&copy).is_err());
        let conn = Connection::open(&copy).unwrap();
        conn.execute("DELETE FROM finance_movement WHERE journal_id = (SELECT max(journal_id) FROM finance_movement)", []).unwrap();
        drop(conn);
        assert!(load(&copy).is_err());
    }

    #[test]
    fn careers_without_books_refuse_finance_and_keep_their_state() {
        let dir = tempfile::tempdir().unwrap();
        let save = career(dir.path(), "plain.sqlite", false);
        let before = load(&save).unwrap();
        assert!(before.world.books().is_none());
        let refused = send(&save, &fixture::commands(Branch::Main, CLUB)[0]);
        assert!(matches!(refused, Err(StoreError::World(WorldError::Finance(_)))));
        let after = load(&save).unwrap();
        assert_eq!((after.world.state_hash(), after.revision), (before.world.state_hash(), before.revision));
    }
}
