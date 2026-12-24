use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OpenFlags, TransactionBehavior, backup::Backup, types::ValueRef};
use sim_core::{DomainEventKind as Kind, EventKind, SimInstant, World};
use xxhash_rust::xxh3::Xxh3;

use crate::{
    SCHEMA_VERSION, StoreError, check_sqlite, connect, read_world, schema_version, upgrade_v1,
    upgrade_v2, upgrade_v3, upgrade_v4, upgrade_v5, upgrade_v6, upgrade_v7, upgrade_v8, upgrade_v9, upgrade_v10, upgrade_v11,
};

pub fn backup(source: &Path, destination: &Path) -> Result<(), StoreError> {
    copy(source, destination, false)
}

pub fn migrate(source: &Path, destination: &Path) -> Result<(), StoreError> {
    copy(source, destination, true)
}

fn backup_dir(source: &Path) -> PathBuf {
    let mut dir = source.as_os_str().to_owned();
    dir.push(".backups");
    PathBuf::from(dir)
}

fn backups(source: &Path) -> Result<Vec<PathBuf>, StoreError> {
    let dir = backup_dir(source);
    if !dir.try_exists()? {
        return Ok(Vec::new());
    }
    let mut backups = Vec::new();
    for entry in fs::read_dir(&dir)? {
        let entry = entry?;
        if entry.file_type()?.is_file()
            && entry
                .path()
                .extension()
                .is_some_and(|extension| extension == "sqlite")
            && entry
                .path()
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| {
                    stem.len() == 39 && stem.bytes().all(|byte| byte.is_ascii_digit())
                })
        {
            backups.push(entry.path());
        }
    }
    backups.sort_unstable();
    Ok(backups)
}

/// Return a verified point, trying earlier snapshots if a newer one is damaged.
pub fn recovery_point(source: &Path) -> Result<Option<(PathBuf, crate::Career)>, StoreError> {
    let paths = backups(source)?;
    let mut failure = None;
    for path in paths.into_iter().rev() {
        match crate::check_integrity(&path).and_then(|_| crate::load(&path)) {
            Ok(career) => return Ok(Some((path, career))),
            Err(error) => failure = Some(error),
        }
    }
    match failure {
        Some(error) => Err(StoreError::InvalidSave(format!("no readable backup: {error}"))),
        None => Ok(None),
    }
}

pub fn rotate_backups(source: &Path) -> Result<PathBuf, StoreError> {
    let destination = next_backup(source)?;
    backup(source, &destination)?;
    expire(source)?;
    Ok(destination)
}

fn next_backup(source: &Path) -> Result<PathBuf, StoreError> {
    let dir = backup_dir(source);
    fs::create_dir_all(&dir)?;
    let timestamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| StoreError::InvalidSave(error.to_string()))?;
    Ok(dir.join(format!("{:039}.sqlite", timestamp.as_nanos())))
}

/// Keep the newest three.
fn expire(source: &Path) -> Result<(), StoreError> {
    let backups = backups(source)?;
    let expired = backups.len().saturating_sub(3);
    for old in backups.into_iter().take(expired) {
        match fs::remove_file(old) {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(())
}

fn copy(source: &Path, destination: &Path, migrate: bool) -> Result<(), StoreError> {
    let mut source_conn = connect(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let source_tx = source_conn.transaction()?;
    let version = schema_version(&source_tx, source)?;
    if !matches!(
        (migrate, version),
        (true, 1..=11) | (false, 2..=SCHEMA_VERSION)
    ) {
        return Err(StoreError::UnsupportedSchema(version));
    }
    check_sqlite(&source_tx)?;
    let expected_hash = if version >= 2 {
        Some(read_world(&source_tx)?.world.state_hash())
    } else {
        None
    };

    let (temp, mut target) = page_copy(&source_tx, destination)?;
    source_tx.commit()?;

    if migrate {
        let tx = target.transaction_with_behavior(TransactionBehavior::Immediate)?;
        if version == 1 {
            upgrade_v1(&tx, &World::legacy_rules())?;
        }
        if version <= 2 {
            upgrade_v2(&tx)?;
        }
        if version <= 3 {
            upgrade_v3(&tx)?;
        }
        if version <= 4 {
            upgrade_v4(&tx)?;
        }
        if version <= 5 {
            upgrade_v5(&tx)?;
        }
        if version <= 6 {
            upgrade_v6(&tx)?;
        }
        if version <= 7 {
            upgrade_v7(&tx)?;
        }
        if version <= 8 {
            upgrade_v8(&tx)?;
        }
        if version <= 9 {
            upgrade_v9(&tx)?;
        }
        if version <= 10 {
            upgrade_v10(&tx)?;
        }
        upgrade_v11(&tx)?;
        tx.commit()?;
    }
    check_sqlite(&target)?;
    let actual_hash = read_world(&target)?.world.state_hash();
    if expected_hash.is_some_and(|hash| hash != actual_hash) {
        return Err(StoreError::InvalidSave("backup hash mismatch".into()));
    }
    publish(close(temp, target)?, destination)
}

/// A page-for-page copy of the save into a new temporary file beside `destination`.
fn page_copy(source: &Connection, destination: &Path) -> Result<(tempfile::NamedTempFile, Connection), StoreError> {
    let parent = destination
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temp = tempfile::NamedTempFile::new_in(parent)?;
    let mut target = connect(temp.path(), OpenFlags::SQLITE_OPEN_READ_WRITE)?;
    // The file is new and is thrown away unless it is finished, synced once and then
    // renamed (`publish`), so it needs no journal or syncs while it is written.
    target.pragma_update(None, "synchronous", "OFF")?;
    Backup::new(source, &mut target)?.run_to_completion(i32::MAX, Duration::ZERO, None)?;
    Ok((temp, target))
}

/// Close the copy's journal and sync it.
fn close(temp: tempfile::NamedTempFile, target: Connection) -> Result<tempfile::NamedTempFile, StoreError> {
    let journal_mode: String =
        target.query_row("PRAGMA journal_mode = DELETE", [], |row| row.get(0))?;
    if journal_mode != "delete" {
        return Err(StoreError::InvalidSave(
            "could not close the backup journal".into(),
        ));
    }
    target.close().map_err(|(_, error)| error)?;
    temp.as_file().sync_all()?;
    Ok(temp)
}

/// Move a finished copy into place, never over another file.
fn publish(temp: tempfile::NamedTempFile, destination: &Path) -> Result<(), StoreError> {
    temp.persist_noclobber(destination)
        .map_err(|error| StoreError::Create {
            path: destination.display().to_string(),
            source: error.error,
        })?;
    Ok(())
}

/// The snapshot an advance takes: the last committed revision, which the advance has
/// already loaded (or holds loaded, unchanged, in its session). So loading it again to
/// prove it loads, and loading the copy to compare, would prove nothing new: the copy
/// passes the integrity check and must hold row for row what the source holds, which
/// loads to the same world. It is finished but not yet in place (`Snapshot::keep`).
fn snapshot(source: &Path) -> Result<Snapshot, StoreError> {
    let destination = next_backup(source)?;
    let mut source_conn = connect(source, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    let source_tx = source_conn.transaction()?;
    let version = schema_version(&source_tx, source)?;
    if !(2..=SCHEMA_VERSION).contains(&version) {
        return Err(StoreError::UnsupportedSchema(version));
    }
    let (temp, target) = page_copy(&source_tx, &destination)?;
    // The two sides are read at once.
    let (ours, checked) = std::thread::scope(|scope| {
        let checked = scope.spawn(move || -> Result<(u128, Connection), StoreError> {
            check_sqlite(&target)?;
            Ok((contents(&target)?, target))
        });
        (contents(&source_tx), checked.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)))
    });
    let (copied, target) = checked?;
    if ours? != copied {
        return Err(StoreError::InvalidSave("backup contents mismatch".into()));
    }
    source_tx.commit()?;
    Ok(Snapshot { temp: close(temp, target)?, destination })
}

/// A checked copy of the save, deleted again unless it is kept.
struct Snapshot {
    temp: tempfile::NamedTempFile,
    destination: PathBuf,
}

impl Snapshot {
    fn keep(self, source: &Path) -> Result<(), StoreError> {
        publish(self.temp, &self.destination)?;
        expire(source)
    }
}

/// A digest of the header's marks, the schema and every row of every table.
fn contents(conn: &Connection) -> Result<u128, StoreError> {
    let mut hash = Xxh3::new();
    for pragma in ["application_id", "user_version"] {
        let value: i64 = conn.pragma_query_value(None, pragma, |row| row.get(0))?;
        hash.update(&value.to_le_bytes());
    }
    let mut schema = conn.prepare("SELECT type, name, coalesce(sql, '') FROM sqlite_schema ORDER BY type, name")?;
    let mut rows = schema.query([])?;
    let mut tables = Vec::new();
    while let Some(row) = rows.next()? {
        let (kind, name, sql): (String, String, String) = (row.get(0)?, row.get(1)?, row.get(2)?);
        for text in [&kind, &name, &sql] {
            hash.update(&(text.len() as u64).to_le_bytes());
            hash.update(text.as_bytes());
        }
        if kind == "table" {
            tables.push(name);
        }
    }
    for table in tables {
        let mut statement = conn.prepare(&format!("SELECT * FROM \"{table}\""))?;
        let columns = statement.column_count();
        let mut rows = statement.query([])?;
        hash.update(table.as_bytes());
        while let Some(row) = rows.next()? {
            hash.update(&[1]);
            for i in 0..columns {
                match row.get_ref(i)? {
                    ValueRef::Null => hash.update(&[0]),
                    ValueRef::Integer(v) => {
                        hash.update(&[1]);
                        hash.update(&v.to_le_bytes());
                    }
                    ValueRef::Real(v) => {
                        hash.update(&[2]);
                        hash.update(&v.to_bits().to_le_bytes());
                    }
                    ValueRef::Text(bytes) | ValueRef::Blob(bytes) => {
                        hash.update(&[3]);
                        hash.update(&(bytes.len() as u64).to_le_bytes());
                        hash.update(bytes);
                    }
                }
            }
        }
        hash.update(&[0xff]);
    }
    Ok(hash.digest128())
}

/// Run an advance and, if it goes far enough to need one, capture the last committed
/// revision first. The caller holds the writer lock and has written nothing yet, and must
/// not write until this returns. A copy the advance is expected to need is made while it
/// plays, and thrown away if it turns out not to.
pub(crate) fn advance_with_checkpoint(
    source: &Path,
    world: &mut World,
    until: sim_core::Until,
    backs_up: bool,
    advance: impl FnOnce(&mut World) -> Result<sim_core::AdvanceReport, StoreError>,
) -> Result<sim_core::AdvanceReport, StoreError> {
    if !backs_up {
        return advance(world);
    }
    let none_yet = backups(source)?.is_empty();
    let target = world.advance_target(until);
    let expected = none_yet
        || needs_checkpoint(world.now(), target, world.calendar().iter()
            .filter(|event| event.at > world.now() && event.at <= target)
            .any(|event| matches!(event.kind, EventKind::MonthBoundary | EventKind::SeasonEnd)));
    std::thread::scope(|scope| {
        let ahead = expected.then(|| scope.spawn(|| snapshot(source)));
        let report = advance(world)?;
        let crosses_boundary = report.events.iter().any(|e| {
            matches!(
                e.kind,
                Kind::MonthBoundary | Kind::SeasonEnded | Kind::SeasonScheduled { .. }
            )
        });
        let taken = ahead.map(|copy| copy.join().unwrap_or_else(|panic| std::panic::resume_unwind(panic)));
        if none_yet || needs_checkpoint(report.from, report.now, crosses_boundary) {
            taken.unwrap_or_else(|| snapshot(source))?.keep(source)?;
        }
        Ok(report)
    })
}

fn needs_checkpoint(from: SimInstant, to: SimInstant, crosses_boundary: bool) -> bool {
    to.seconds() - from.seconds() > 7 * 86_400 || crosses_boundary
}
