//! Read-only access to stores another program owns: their databases, and the
//! checks and bounded reads its files share with them.
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, Instant, SystemTime};

use rusqlite::config::DbConfig;
use rusqlite::{Connection, ErrorCode, OpenFlags, Row};
use url::Url;

use super::{
    plain_directory, to_ms, valid_session_id, FoundSession, FoundSessions, ReadContext,
    SourceFailure, MAX_DIRECTORY_BYTES, MAX_SESSIONS,
};
use crate::sanitize::is_format_control;

/// Most rows taken from a database. Above [`MAX_SESSIONS`] because some are
/// left out only after they were read.
const MAX_ROWS: usize = 2000;
/// Largest text column looked at; a longer one counts as absent.
const MAX_TEXT_BYTES: usize = 1024 * 1024;
/// Most files of a store kept while its newest are looked for.
const MAX_FILES: usize = 20_000;
/// Whole numbers from here on are milliseconds, below it seconds.
const FIRST_MILLISECONDS: i64 = 100_000_000_000;
/// Pause before a database that was changing is tried again.
const RETRY_PAUSE: Duration = Duration::from_millis(25);
/// Looks in a row at a log without its index before the read fails. Its owner
/// opens and closes the two files one after the other.
const LOG_ALONE_LOOKS: usize = 8;
/// Size of the database header that holds the change counter.
const HEADER_BYTES: usize = 100;

/// SQL for a text column cut to what a title can show, so a long prompt never
/// leaves the database whole.
pub(super) fn text(column: &str) -> String {
    format!(
        "CASE WHEN octet_length({column}) <= {MAX_TEXT_BYTES} \
         THEN substr({column}, 1, {}) END",
        super::MAX_TITLE_CHARS + 1
    )
}

/// SQL that leaves out identifiers [`valid_session_id`] refuses, so they
/// cannot crowd valid ones out of the row limit.
pub(super) fn valid_id(column: &str) -> String {
    format!(
        "length({column}) BETWEEN 1 AND {} AND {column} NOT GLOB '-*' \
         AND {column} NOT GLOB '*[^A-Za-z0-9_-]*'",
        super::MAX_ID_BYTES
    )
}

/// SQL that leaves out folders too long to list before they are read.
pub(super) fn listable_directory(column: &str) -> String {
    format!("coalesce(octet_length({column}), 0) <= {MAX_DIRECTORY_BYTES}")
}

/// The first of `texts` that shows something.
pub(super) fn first_text<const N: usize>(texts: [Option<String>; N]) -> Option<String> {
    texts.into_iter().flatten().find(|text| {
        text.chars()
            .any(|c| !c.is_whitespace() && !c.is_control() && !is_format_control(c))
    })
}

/// Milliseconds since the epoch of an RFC 3339 time, also with a space
/// between date and time.
pub(super) fn parse_time(text: &str) -> Option<i64> {
    let time: jiff::Timestamp = text.trim().parse().ok()?;
    Some(time.as_millisecond())
}

/// Milliseconds since the epoch of a time kept in seconds or milliseconds.
pub(super) fn whole_time(time: i64) -> Option<i64> {
    if time >= FIRST_MILLISECONDS {
        Some(time)
    } else {
        time.checked_mul(1000)
    }
}

impl FoundSessions {
    /// Add the next session, newest first, unless it can never be listed.
    /// Returns whether another one is wanted.
    pub(super) fn add(&mut self, mut session: FoundSession) -> bool {
        let Some(directory) = plain_directory(&session.directory) else {
            return true;
        };
        if !valid_session_id(&session.id) {
            return true;
        }
        session.directory = directory;
        if self.sessions.len() == MAX_SESSIONS {
            self.more = true;
            return false;
        }
        self.sessions.push(session);
        true
    }
}

/// `path` resolved, when it exists and links do not lead it out of `root`,
/// which is itself resolved.
pub(super) fn confined(root: &Path, path: &Path) -> io::Result<PathBuf> {
    let resolved = fs::canonicalize(path)?;
    if resolved.starts_with(root) {
        Ok(resolved)
    } else {
        Err(io::ErrorKind::PermissionDenied.into())
    }
}

/// A program's data directory resolved, or `None` when it does not exist.
pub(super) fn data_root(path: &Path) -> Result<Option<PathBuf>, SourceFailure> {
    present(fs::canonicalize(path))
}

/// `None` for something that does not exist, which is no failure.
fn present<T>(result: io::Result<T>) -> Result<Option<T>, SourceFailure> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(_) => Err(SourceFailure::Unreadable),
    }
}

/// Open a confined regular file. Anything else, such as a pipe, could block.
pub(super) fn open_file(root: &Path, path: &Path) -> io::Result<File> {
    let path = confined(root, path)?;
    if !fs::metadata(&path)?.is_file() {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    File::open(path)
}

/// The whole of a small file; `None` when it is larger than `limit`.
pub(super) fn read_small(root: &Path, path: &Path, limit: u64) -> io::Result<Option<Vec<u8>>> {
    let mut content = Vec::new();
    open_file(root, path)?
        .take(limit + 1)
        .read_to_end(&mut content)?;
    Ok((content.len() as u64 <= limit).then_some(content))
}

/// A session's file in a store of files.
pub(super) struct StoredFile {
    pub path: PathBuf,
    pub id: String,
    pub modified_ms: i64,
}

/// The session files two levels below `store` in `root`, newest first.
/// `locate` gives the identifier and file for an entry of a project folder.
/// Nothing is opened, and what links lead outside `root` is left out.
pub(super) fn stored_files(
    context: &ReadContext,
    root: &Path,
    store: &str,
    locate: impl Fn(PathBuf) -> Option<(String, PathBuf)>,
) -> Result<Vec<StoredFile>, SourceFailure> {
    let store = root.join(store);
    if present(fs::symlink_metadata(&store))?.is_none() {
        return Ok(Vec::new());
    }
    let store = confined(root, &store).map_err(|_| SourceFailure::Unreadable)?;
    let mut files = Vec::new();
    for project in fs::read_dir(store).map_err(|_| SourceFailure::Unreadable)? {
        context.check_time()?;
        let Ok(project) = project.and_then(|entry| confined(root, &entry.path())) else {
            continue;
        };
        let Ok(entries) = fs::read_dir(project) else {
            continue;
        };
        for entry in entries.flatten() {
            context.check_time()?;
            let Some((id, path)) = locate(entry.path()) else {
                continue;
            };
            if !valid_session_id(&id) {
                continue;
            }
            let Ok(metadata) = confined(root, &path).and_then(fs::metadata) else {
                continue;
            };
            if !metadata.is_file() {
                continue;
            }
            files.push(StoredFile {
                path,
                id,
                modified_ms: metadata.modified().ok().and_then(to_ms).unwrap_or(0),
            });
            if files.len() >= 2 * MAX_FILES {
                keep_newest(&mut files);
            }
        }
    }
    keep_newest(&mut files);
    Ok(files)
}

fn keep_newest(files: &mut Vec<StoredFile>) {
    files.sort_by_key(|file| std::cmp::Reverse(file.modified_ms));
    files.truncate(MAX_FILES);
}

/// How the files of a store turned out, to tell a store in an unknown format
/// from one with a damaged file.
#[derive(Default)]
pub(super) struct FileTally {
    pub recognized: bool,
    pub unreadable: bool,
    pub malformed: bool,
}

impl FileTally {
    /// Fails when files were there and not one could be understood.
    pub(super) fn verdict(&self) -> Result<(), SourceFailure> {
        if self.recognized {
            Ok(())
        } else if self.malformed {
            Err(SourceFailure::UnrecognizedFormat)
        } else if self.unreadable {
            Err(SourceFailure::Unreadable)
        } else {
            Ok(())
        }
    }
}

/// What the first of `queries` whose tables exist selects from database `name`
/// in `directory`, in its order. A query orders its rows newest first; a
/// missing column, or no known table, is an unrecognized format, and so are
/// rows of which none can be decoded.
///
/// The owner may be writing. With its write-ahead log and shared index in
/// place the read joins them without writing either. With neither, the
/// database is read as immutable, without any lock, and the rows count only
/// when nothing changed meanwhile. A log without its index cannot be read
/// without creating that file, so it fails; a rollback journal is waited for.
pub(super) fn read_database<T>(
    context: &ReadContext,
    directory: &Path,
    name: &str,
    queries: &[&str],
    decode: impl Fn(&Row) -> rusqlite::Result<T>,
) -> Result<Rows<T>, SourceFailure> {
    context.check_time()?;
    let Some(root) = data_root(directory)? else {
        return Ok(Rows::none());
    };
    let path = root.join(name);
    let mut log_alone = 0;
    loop {
        context.check_time()?;
        if present(fs::symlink_metadata(&path))?.is_none() {
            return Ok(Rows::none());
        }
        let database = Database {
            path: confined(&root, &path).map_err(|_| SourceFailure::Unreadable)?,
        };
        let beside = database.beside()?;
        if !beside.log || beside.index {
            log_alone = 0;
        }
        let attempt = match beside {
            Beside { journal: true, .. } => Attempt::Again,
            _ if beside.log && !beside.index => {
                log_alone += 1;
                if log_alone == LOG_ALONE_LOOKS {
                    return Err(SourceFailure::Unreadable);
                }
                Attempt::Again
            }
            Beside { log: true, .. } => database.read_shared(context, beside, queries, &decode)?,
            _ => database.read_immutable(context, beside, queries, &decode)?,
        };
        match attempt {
            Attempt::Done(rows) => return Ok(rows),
            Attempt::Again => {
                let left = context.deadline.saturating_duration_since(Instant::now());
                thread::sleep(RETRY_PAUSE.min(left));
            }
        }
    }
}

/// What a query gave.
pub(super) struct Rows<T> {
    pub rows: Vec<T>,
    /// Whether the row limit was reached.
    pub more: bool,
}

impl<T> Rows<T> {
    /// What a store without its database gives.
    fn none() -> Self {
        Self {
            rows: Vec::new(),
            more: false,
        }
    }
}

impl Rows<FoundSession> {
    /// The rows that can be listed, up to a full list.
    pub(super) fn into_found(self) -> FoundSessions {
        let mut found = FoundSessions {
            more: self.more,
            ..FoundSessions::default()
        };
        for session in self.newest_first() {
            if !found.add(session) {
                break;
            }
        }
        found
    }

    /// The rows by the time they give, which one store writes in two forms.
    pub(super) fn newest_first(mut self) -> Vec<FoundSession> {
        self.rows
            .sort_by_key(|session| std::cmp::Reverse(session.updated_ms));
        self.rows
    }
}

enum Attempt<T> {
    Done(Rows<T>),
    /// The database was changing.
    Again,
}

/// The files SQLite keeps beside a database.
#[derive(Clone, Copy, PartialEq, Eq)]
struct Beside {
    log: bool,
    index: bool,
    journal: bool,
}

/// What tells whether a database changed while it was read.
#[derive(PartialEq, Eq)]
struct Fingerprint {
    bytes: u64,
    modified: Option<SystemTime>,
    change_counter: [u8; 4],
}

struct Database {
    path: PathBuf,
}

impl Database {
    fn beside(&self) -> Result<Beside, SourceFailure> {
        let exists = |suffix: &str| {
            let mut path = self.path.clone().into_os_string();
            path.push(suffix);
            match present(fs::symlink_metadata(path))? {
                None => Ok(false),
                Some(metadata) if metadata.is_file() => Ok(true),
                // A link would lead the read elsewhere.
                Some(_) => Err(SourceFailure::Unreadable),
            }
        };
        Ok(Beside {
            log: exists("-wal")?,
            index: exists("-shm")?,
            journal: exists("-journal")?,
        })
    }

    fn fingerprint(&self) -> io::Result<Fingerprint> {
        let metadata = fs::metadata(&self.path)?;
        if !metadata.is_file() {
            return Err(io::ErrorKind::InvalidInput.into());
        }
        let mut header = Vec::with_capacity(HEADER_BYTES);
        File::open(&self.path)?
            .take(HEADER_BYTES as u64)
            .read_to_end(&mut header)?;
        let mut change_counter = [0; 4];
        if let Some(counter) = header.get(24..28) {
            change_counter.copy_from_slice(counter);
        }
        Ok(Fingerprint {
            bytes: metadata.len(),
            modified: metadata.modified().ok(),
            change_counter,
        })
    }

    fn read_immutable<T>(
        &self,
        context: &ReadContext,
        beside: Beside,
        queries: &[&str],
        decode: &impl Fn(&Row) -> rusqlite::Result<T>,
    ) -> Result<Attempt<T>, SourceFailure> {
        let Some(before) = present(self.fingerprint())? else {
            return Ok(Attempt::Again);
        };
        let result = self.run(context, "mode=ro&immutable=1", queries, decode);
        let unchanged =
            present(self.fingerprint())?.as_ref() == Some(&before) && self.beside()? == beside;
        if !unchanged {
            context.check_time()?;
            return Ok(Attempt::Again);
        }
        match result {
            Ok(rows) => rows.map(Attempt::Done),
            Err(error) => Err(failure(&error)),
        }
    }

    /// Read together with the owner. The index is opened read-only too, so
    /// one that a dead owner left is not rebuilt in place.
    fn read_shared<T>(
        &self,
        context: &ReadContext,
        beside: Beside,
        queries: &[&str],
        decode: &impl Fn(&Row) -> rusqlite::Result<T>,
    ) -> Result<Attempt<T>, SourceFailure> {
        match self.run(context, "mode=ro&readonly_shm=1", queries, decode) {
            Ok(rows) => rows.map(Attempt::Done),
            Err(error) => {
                context.check_time()?;
                let passing = matches!(
                    error.sqlite_error_code(),
                    Some(
                        ErrorCode::DatabaseBusy
                            | ErrorCode::DatabaseLocked
                            | ErrorCode::FileLockingProtocolFailed
                            | ErrorCode::ReadOnly
                            | ErrorCode::SchemaChanged
                            | ErrorCode::SystemIoFailure
                    )
                );
                if passing || self.beside()? != beside {
                    Ok(Attempt::Again)
                } else {
                    Err(failure(&error))
                }
            }
        }
    }

    /// Run the query that applies on a connection of its own, stopped at the time limit.
    fn run<T>(
        &self,
        context: &ReadContext,
        options: &str,
        queries: &[&str],
        decode: &impl Fn(&Row) -> rusqlite::Result<T>,
    ) -> rusqlite::Result<Result<Rows<T>, SourceFailure>> {
        let Ok(mut uri) = Url::from_file_path(&self.path) else {
            return Ok(Err(SourceFailure::Unreadable));
        };
        uri.set_query(Some(options));
        let connection = Connection::open_with_flags(
            uri.as_str(),
            OpenFlags::SQLITE_OPEN_READ_ONLY
                | OpenFlags::SQLITE_OPEN_URI
                | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?;
        let interrupt = connection.get_interrupt_handle();
        let left = context.deadline.saturating_duration_since(Instant::now());
        // Dropping `_finished` ends the wait.
        let (_finished, wait) = mpsc::channel::<()>();
        // Without it the caller still stops waiting at the limit.
        let _ = thread::Builder::new()
            .name("made-sessions-limit".to_owned())
            .spawn(move || {
                if wait.recv_timeout(left) == Err(mpsc::RecvTimeoutError::Timeout) {
                    interrupt.interrupt();
                }
            });
        connection.busy_timeout(Duration::ZERO)?;
        // Closing must not try to fold the owner's log into the database, and
        // functions its schema may name are not trusted.
        connection.set_db_config(DbConfig::SQLITE_DBCONFIG_NO_CKPT_ON_CLOSE, true)?;
        connection.set_db_config(DbConfig::SQLITE_DBCONFIG_TRUSTED_SCHEMA, false)?;
        // Sorting never spills titles to a temporary file.
        connection.pragma_update(None, "temp_store", "memory")?;

        let prepare = |query: &str| connection.prepare(&format!("{query} LIMIT {MAX_ROWS}"));
        let mut statement = prepare(queries[0]);
        for query in &queries[1..] {
            let absent = matches!(
                &statement,
                Err(rusqlite::Error::SqliteFailure(_, Some(msg))
                    | rusqlite::Error::SqlInputError { msg, .. })
                    if msg.starts_with("no such table")
            );
            if absent {
                statement = prepare(query);
            }
        }
        let mut statement = statement?;
        let mut rows = statement.query([])?;
        let mut found = Rows::none();
        let mut taken = 0;
        while let Some(row) = rows.next()? {
            taken += 1;
            // A value of another type spoils its row only.
            if let Ok(decoded) = decode(row) {
                found.rows.push(decoded);
            }
        }
        if taken > 0 && found.rows.is_empty() {
            return Ok(Err(SourceFailure::UnrecognizedFormat));
        }
        found.more = taken == MAX_ROWS;
        Ok(Ok(found))
    }
}

/// What an error of a database that was not changing means.
fn failure(error: &rusqlite::Error) -> SourceFailure {
    if matches!(error, rusqlite::Error::SqlInputError { .. }) {
        // A table or column the query names is not there.
        return SourceFailure::UnrecognizedFormat;
    }
    match error.sqlite_error_code() {
        Some(ErrorCode::OperationInterrupted) => SourceFailure::TimedOut,
        Some(ErrorCode::NotADatabase | ErrorCode::DatabaseCorrupt | ErrorCode::Unknown) => {
            SourceFailure::UnrecognizedFormat
        }
        _ => SourceFailure::Unreadable,
    }
}
