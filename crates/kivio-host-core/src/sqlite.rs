//! Unified SQLite connection and maintenance helpers for Kivio-owned and external databases.
//!
//! Design goals:
//! - Keep callers on plain `rusqlite::Connection` (no ORM or wrapper layer).
//! - Enforce consistent `busy_timeout`, `temp_store = MEMORY`, Unix `0600` file permissions
//!   before opening owned stores, and bounded `SQLITE_BUSY` retries on `PRAGMA journal_mode = WAL`.
//! - Keep single-file `JournalMode::Rollback` distinct from `JournalMode::Wal`.
//! - Guarantee strictly read-only, zero-side-effect access for external third-party databases.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use rusqlite::{Connection, ErrorCode, OpenFlags};

/// Default busy timeout for Kivio-owned SQLite connections (5 seconds).
pub const DEFAULT_BUSY_TIMEOUT: Duration = Duration::from_secs(5);

const WAL_MODE_RETRY_INTERVAL: Duration = Duration::from_millis(10);

/// Journaling mode for a Kivio-owned SQLite database.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum JournalMode {
    /// Write-Ahead Logging (`PRAGMA journal_mode = WAL`).
    /// Use for long-lived or concurrently read Kivio-owned databases.
    #[default]
    Wal,
    /// SQLite's default single-file rollback journal mode (does NOT enable WAL).
    /// Use for per-conversation databases and pre-rename `NamedTempFile` initialization
    /// so no `-wal`/`-shm` sidecars are created.
    Rollback,
}

/// Durability level (`PRAGMA synchronous`) for a Kivio-owned SQLite database.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Synchronous {
    /// `PRAGMA synchronous = NORMAL` (default for WAL mode).
    #[default]
    Normal,
    /// `PRAGMA synchronous = FULL` (required for `usage.sqlite3` and `shell_state.sqlite`).
    Full,
}

/// Configuration for [`open_owned_rw`].
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct OwnedSqliteOptions {
    pub journal_mode: JournalMode,
    pub synchronous: Option<Synchronous>,
    pub busy_timeout: Duration,
    pub foreign_keys: bool,
    pub cache_size_kib: Option<u32>,
    pub create_if_missing: bool,
}

impl Default for OwnedSqliteOptions {
    fn default() -> Self {
        Self::wal()
    }
}

impl OwnedSqliteOptions {
    /// Preset for WAL-mode owned databases (`synchronous = NORMAL`, 5s `busy_timeout`,
    /// `foreign_keys = ON`, `temp_store = MEMORY`).
    pub const fn wal() -> Self {
        Self {
            journal_mode: JournalMode::Wal,
            synchronous: Some(Synchronous::Normal),
            busy_timeout: DEFAULT_BUSY_TIMEOUT,
            foreign_keys: true,
            cache_size_kib: None,
            create_if_missing: true,
        }
    }

    /// Preset for single-file rollback-journal owned databases (never enables WAL,
    /// keeps SQLite's default `synchronous` unless explicitly set, 5s `busy_timeout`,
    /// `foreign_keys = ON`, `temp_store = MEMORY`).
    pub const fn rollback() -> Self {
        Self {
            journal_mode: JournalMode::Rollback,
            synchronous: None,
            busy_timeout: DEFAULT_BUSY_TIMEOUT,
            foreign_keys: true,
            cache_size_kib: None,
            create_if_missing: true,
        }
    }

    pub const fn synchronous(mut self, mode: Synchronous) -> Self {
        self.synchronous = Some(mode);
        self
    }

    pub const fn busy_timeout(mut self, timeout: Duration) -> Self {
        self.busy_timeout = timeout;
        self
    }

    pub const fn foreign_keys(mut self, enabled: bool) -> Self {
        self.foreign_keys = enabled;
        self
    }

    pub const fn cache_size_kib(mut self, kib: u32) -> Self {
        self.cache_size_kib = Some(kib);
        self
    }

    pub const fn create_if_missing(mut self, create: bool) -> Self {
        self.create_if_missing = create;
        self
    }
}

fn sqlite_error(code: std::ffi::c_int, message: String) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(rusqlite::ffi::Error::new(code), Some(message))
}

#[cfg(unix)]
fn ensure_owner_only_file(path: &Path, create_if_missing: bool) -> rusqlite::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

    // SQLite creates new files with 0644 by default and derived `-journal`/`-wal`/`-shm`
    // sidecars inherit the main DB mode. Atomically pre-create or tighten to 0600 before
    // opening so both new and existing files (including `NamedTempFile`) stay private.
    let file = if create_if_missing {
        match fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(file) => file,
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => fs::File::open(path)
                .map_err(|open_err| {
                    sqlite_error(
                        rusqlite::ffi::SQLITE_CANTOPEN,
                        format!("open existing sqlite file {}: {open_err}", path.display()),
                    )
                })?,
            Err(err) => {
                return Err(sqlite_error(
                    rusqlite::ffi::SQLITE_CANTOPEN,
                    format!("create sqlite file {}: {err}", path.display()),
                ));
            }
        }
    } else {
        fs::File::open(path).map_err(|err| {
            sqlite_error(
                rusqlite::ffi::SQLITE_CANTOPEN,
                format!("open existing sqlite file {}: {err}", path.display()),
            )
        })?
    };

    let metadata = file.metadata().map_err(|err| {
        sqlite_error(
            rusqlite::ffi::SQLITE_CANTOPEN,
            format!("stat sqlite file {}: {err}", path.display()),
        )
    })?;
    if !metadata.is_file() {
        return Err(sqlite_error(
            rusqlite::ffi::SQLITE_CANTOPEN,
            format!("sqlite path is not a regular file: {}", path.display()),
        ));
    }
    if metadata.permissions().mode() & 0o777 != 0o600 {
        file.set_permissions(fs::Permissions::from_mode(0o600))
            .map_err(|err| {
                sqlite_error(
                    rusqlite::ffi::SQLITE_PERM,
                    format!("set 0600 permissions on {}: {err}", path.display()),
                )
            })?;
    }
    Ok(())
}

fn enable_wal_with_retry(conn: &Connection, busy_timeout: Duration) -> rusqlite::Result<()> {
    let deadline = Instant::now() + busy_timeout;
    loop {
        match conn.execute_batch("PRAGMA journal_mode = WAL;") {
            Ok(()) => return Ok(()),
            Err(err)
                if err.sqlite_error_code() == Some(ErrorCode::DatabaseBusy)
                    && Instant::now() < deadline =>
            {
                // Competing journal-mode switches can return SQLITE_BUSY without waiting
                // for sqlite3_busy_timeout.
                let remaining = deadline.saturating_duration_since(Instant::now());
                std::thread::sleep(WAL_MODE_RETRY_INTERVAL.min(remaining));
            }
            Err(err) => return Err(err),
        }
    }
}

/// Opens a Kivio-owned SQLite database for reading and writing.
///
/// Behavior:
/// - Ensures the parent directory exists when `options.create_if_missing` is `true`.
/// - On Unix, atomically pre-creates (mode `0600`) or tightens an existing file to `0600`
///   before opening SQLite so derived `-journal`/`-wal`/`-shm` files inherit `0600`.
///   Works cleanly with already-created `NamedTempFile` paths (use [`OwnedSqliteOptions::rollback`]
///   when initializing a temp file prior to atomic rename).
/// - Opens with `SQLITE_OPEN_READ_WRITE | SQLITE_OPEN_NO_MUTEX` (plus `SQLITE_OPEN_CREATE`
///   when `create_if_missing` is `true`, never `SQLITE_OPEN_URI`).
/// - Applies `busy_timeout`, `PRAGMA temp_store = MEMORY`, `PRAGMA foreign_keys`,
///   optional `PRAGMA cache_size = -<KiB>`, and journaling/synchronous PRAGMAs.
pub fn open_owned_rw(path: &Path, options: OwnedSqliteOptions) -> rusqlite::Result<Connection> {
    if options.create_if_missing {
        if let Some(parent) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent).map_err(|err| {
                sqlite_error(
                    rusqlite::ffi::SQLITE_CANTOPEN,
                    format!("create parent directory for {}: {err}", path.display()),
                )
            })?;
        }
    }

    #[cfg(unix)]
    ensure_owner_only_file(path, options.create_if_missing)?;

    let mut flags = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    if options.create_if_missing {
        flags |= OpenFlags::SQLITE_OPEN_CREATE;
    }
    let conn = Connection::open_with_flags(path, flags)?;
    conn.busy_timeout(options.busy_timeout)?;

    let fk = if options.foreign_keys { "ON" } else { "OFF" };
    conn.execute_batch(&format!(
        "PRAGMA temp_store = MEMORY;\nPRAGMA foreign_keys = {fk};"
    ))?;
    if let Some(kib) = options.cache_size_kib {
        conn.execute_batch(&format!("PRAGMA cache_size = -{};", i64::from(kib)))?;
    }

    let sync_mode = match options.journal_mode {
        JournalMode::Wal => {
            enable_wal_with_retry(&conn, options.busy_timeout)?;
            Some(options.synchronous.unwrap_or(Synchronous::Normal))
        }
        JournalMode::Rollback => options.synchronous,
    };

    if let Some(sync_mode) = sync_mode {
        let sql = match sync_mode {
            Synchronous::Normal => "PRAGMA synchronous = NORMAL;",
            Synchronous::Full => "PRAGMA synchronous = FULL;",
        };
        conn.execute_batch(sql)?;
    }

    Ok(conn)
}

/// Opens a Kivio-owned SQLite database read-only (`SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX`).
///
/// Sets `busy_timeout` and `PRAGMA temp_store = MEMORY`. Never creates files or runs write PRAGMAs.
pub fn open_owned_readonly(path: &Path, busy_timeout: Duration) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(busy_timeout)?;
    conn.execute_batch("PRAGMA temp_store = MEMORY;")?;
    Ok(conn)
}

/// Opens a Kivio-owned regular SQLite file read-only without following symlinks.
///
/// Security & safety checks:
/// - Verifies `path` is a regular, non-symlink file via `symlink_metadata`.
/// - Canonicalizes `path` and opens with
///   `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX | SQLITE_OPEN_NOFOLLOW`.
/// - Sets `busy_timeout` and `PRAGMA temp_store = MEMORY`. Never creates files or runs write PRAGMAs.
pub fn open_owned_readonly_nofollow(
    path: &Path,
    busy_timeout: Duration,
) -> rusqlite::Result<Connection> {
    let metadata = fs::symlink_metadata(path).map_err(|err| {
        sqlite_error(
            rusqlite::ffi::SQLITE_CANTOPEN,
            format!("stat sqlite source {}: {err}", path.display()),
        )
    })?;
    if !metadata.file_type().is_file() {
        return Err(sqlite_error(
            rusqlite::ffi::SQLITE_CANTOPEN,
            format!(
                "sqlite source must be a regular non-symlink file: {}",
                path.display()
            ),
        ));
    }
    let canonical = path.canonicalize().map_err(|err| {
        sqlite_error(
            rusqlite::ffi::SQLITE_CANTOPEN,
            format!("canonicalize sqlite source {}: {err}", path.display()),
        )
    })?;
    let conn = Connection::open_with_flags(
        canonical,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    conn.busy_timeout(busy_timeout)?;
    conn.execute_batch("PRAGMA temp_store = MEMORY;")?;
    Ok(conn)
}

/// Opens a Kivio-owned WAL database for crash-recovery reads.
///
/// Tries `SQLITE_OPEN_READ_WRITE | SQLITE_OPEN_NO_MUTEX` (without `CREATE`) first so SQLite can
/// run `walIndexRecover` on an orphaned `-wal` file when `-shm` is absent after a crash/reboot.
/// Falls back to `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX` if the file or filesystem is
/// read-only. Always sets `busy_timeout` and `PRAGMA temp_store = MEMORY`.
pub fn open_owned_wal_for_recovery_read(
    path: &Path,
    busy_timeout: Duration,
) -> rusqlite::Result<Connection> {
    let conn = match Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    ) {
        Ok(conn) => conn,
        Err(_) => Connection::open_with_flags(
            path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )?,
    };
    conn.busy_timeout(busy_timeout)?;
    conn.execute_batch("PRAGMA temp_store = MEMORY;")?;
    Ok(conn)
}

/// Opens an external (non-Kivio-owned) SQLite database strictly read-only.
///
/// Iron rules:
/// - Strictly `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX` (never `CREATE`, never `URI`).
/// - Never creates files or directories.
/// - Never changes file permissions (`chmod`).
/// - Never executes write PRAGMAs.
/// - Always configures `busy_timeout`.
pub fn open_external_readonly(path: &Path, busy_timeout: Duration) -> rusqlite::Result<Connection> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(busy_timeout)?;
    Ok(conn)
}

/// Flushes WAL frames into the main SQLite database file and truncates the `-wal` file.
///
/// Opens without `SQLITE_OPEN_CREATE`. Fails with [`ErrorCode::DatabaseBusy`] if another
/// connection prevents a complete `TRUNCATE` checkpoint (`busy != 0` or
/// `log >= 0 && checkpointed != log`).
pub fn checkpoint_wal_truncate(path: &Path, busy_timeout: Duration) -> rusqlite::Result<()> {
    let conn = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX,
    )?;
    conn.busy_timeout(busy_timeout)?;
    let (busy, log, checkpointed): (i64, i64, i64) =
        conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?))
        })?;
    if busy != 0 || (log >= 0 && checkpointed != log) {
        return Err(sqlite_error(
            rusqlite::ffi::SQLITE_BUSY,
            format!(
                "WAL TRUNCATE checkpoint incomplete (database is busy) for {}: busy={busy}, log={log}, checkpointed={checkpointed}",
                path.display()
            ),
        ));
    }
    Ok(())
}

/// Creates a consistent, standalone SQLite copy of `source` at `destination` via `VACUUM INTO`.
///
/// Security & safety checks:
/// - Verifies `source` is a regular, non-symlink file via `symlink_metadata`.
/// - Canonicalizes `source` and opens with
///   `SQLITE_OPEN_READ_ONLY | SQLITE_OPEN_NO_MUTEX | SQLITE_OPEN_NOFOLLOW`.
/// - Configures `busy_timeout` before running `VACUUM INTO ?1`.
/// - On Unix, tightens `destination` permissions to `0600` after creation.
pub fn vacuum_into(
    source: &Path,
    destination: &Path,
    busy_timeout: Duration,
) -> rusqlite::Result<()> {
    let dest_str = destination
        .to_str()
        .ok_or_else(|| rusqlite::Error::InvalidPath(destination.to_path_buf()))?;

    let conn = open_owned_readonly_nofollow(source, busy_timeout)?;
    conn.execute("VACUUM INTO ?1", [dest_str])?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = fs::set_permissions(destination, fs::Permissions::from_mode(0o600));
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, Barrier};

    fn pragma_string(conn: &Connection, pragma: &str) -> String {
        conn.query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0))
            .unwrap()
    }

    fn pragma_i64(conn: &Connection, pragma: &str) -> i64 {
        conn.query_row(&format!("PRAGMA {pragma}"), [], |row| row.get(0))
            .unwrap()
    }

    fn sidecar_path(base: &Path, suffix: &str) -> std::path::PathBuf {
        let mut os = base.as_os_str().to_os_string();
        os.push(suffix);
        std::path::PathBuf::from(os)
    }

    #[test]
    fn wal_open_retries_busy_during_journal_mode_switch_and_applies_pragmas() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("nested").join("wal_retry.sqlite3");

        // Seed a rollback-mode DB first.
        {
            let seed = open_owned_rw(&db_path, OwnedSqliteOptions::rollback()).unwrap();
            seed.execute_batch("CREATE TABLE kv (k TEXT PRIMARY KEY, v TEXT NOT NULL);")
                .unwrap();
        }

        // Hold an EXCLUSIVE lock on another connection so `PRAGMA journal_mode = WAL` hits SQLITE_BUSY.
        let blocker = open_owned_rw(&db_path, OwnedSqliteOptions::rollback()).unwrap();
        blocker.execute_batch("BEGIN EXCLUSIVE;").unwrap();

        // Tiny timeout must fail with DatabaseBusy instead of hanging.
        let busy_err = open_owned_rw(
            &db_path,
            OwnedSqliteOptions::wal().busy_timeout(Duration::from_millis(35)),
        )
        .unwrap_err();
        assert_eq!(busy_err.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));

        // Now release the exclusive lock from a background thread while WAL open retries.
        let ready = Arc::new(Barrier::new(2));
        let ready_bg = Arc::clone(&ready);
        let handle = std::thread::spawn(move || {
            ready_bg.wait();
            std::thread::sleep(Duration::from_millis(60));
            blocker.execute_batch("ROLLBACK;").unwrap();
            drop(blocker);
        });

        ready.wait();
        let conn = open_owned_rw(
            &db_path,
            OwnedSqliteOptions::wal()
                .synchronous(Synchronous::Full)
                .cache_size_kib(16_000)
                .busy_timeout(Duration::from_secs(2)),
        )
        .unwrap();
        handle.join().unwrap();

        assert_eq!(pragma_string(&conn, "journal_mode").to_lowercase(), "wal");
        assert_eq!(pragma_i64(&conn, "synchronous"), 2); // FULL
        assert_eq!(pragma_i64(&conn, "foreign_keys"), 1);
        assert_eq!(pragma_i64(&conn, "temp_store"), 2); // MEMORY
        assert_eq!(pragma_i64(&conn, "cache_size"), -16_000);
    }

    #[test]
    fn rollback_mode_leaves_no_wal_or_shm_sidecars_and_works_with_named_tempfile() {
        let dir = tempfile::tempdir().unwrap();
        let final_path = dir.path().join("conv_1.sqlite3");

        let temp = tempfile::NamedTempFile::new_in(dir.path()).unwrap();
        {
            let conn = open_owned_rw(
                temp.path(),
                OwnedSqliteOptions::rollback().cache_size_kib(4_000),
            )
            .unwrap();
            assert_ne!(pragma_string(&conn, "journal_mode").to_lowercase(), "wal");
            assert_eq!(pragma_i64(&conn, "temp_store"), 2);
            assert_eq!(pragma_i64(&conn, "foreign_keys"), 1);
            assert_eq!(pragma_i64(&conn, "cache_size"), -4_000);
            conn.execute_batch(
                "CREATE TABLE items (id INTEGER PRIMARY KEY, body TEXT NOT NULL);
                 INSERT INTO items VALUES (1, 'hello');",
            )
            .unwrap();
            assert!(!sidecar_path(temp.path(), "-wal").exists());
            assert!(!sidecar_path(temp.path(), "-shm").exists());
        }
        temp.persist_noclobber(&final_path).unwrap();

        // Subsequent writes in rollback mode must also leave zero -wal/-shm sidecars.
        let conn = open_owned_rw(&final_path, OwnedSqliteOptions::rollback()).unwrap();
        conn.execute("INSERT INTO items VALUES (2, 'world')", [])
            .unwrap();
        assert_ne!(pragma_string(&conn, "journal_mode").to_lowercase(), "wal");
        assert!(!sidecar_path(&final_path, "-wal").exists());
        assert!(!sidecar_path(&final_path, "-shm").exists());
        drop(conn);
        assert!(!sidecar_path(&final_path, "-wal").exists());
        assert!(!sidecar_path(&final_path, "-shm").exists());
    }

    #[test]
    fn wal_recovery_read_recovers_uncheckpointed_wal_without_shm() {
        let dir = tempfile::tempdir().unwrap();
        let live_path = dir.path().join("live.sqlite3");
        let live_wal = sidecar_path(&live_path, "-wal");

        let writer = open_owned_rw(&live_path, OwnedSqliteOptions::wal()).unwrap();
        writer
            .execute_batch(
                "CREATE TABLE entries (id INTEGER PRIMARY KEY, body TEXT NOT NULL);
                 INSERT INTO entries VALUES (1, 'checkpointed');",
            )
            .unwrap();
        writer
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();

        // Prevent automatic checkpoint so the next commit lives solely inside `-wal`.
        writer
            .execute_batch("PRAGMA wal_autocheckpoint = 0;")
            .unwrap();
        writer
            .execute("INSERT INTO entries VALUES (2, 'wal-only-after-crash')", [])
            .unwrap();
        assert!(
            fs::metadata(&live_wal).unwrap().len() > 0,
            "expected uncheckpointed WAL frames on disk"
        );

        // Simulate abrupt crash/reboot: copy main DB + `-wal`, intentionally omitting `-shm`.
        let crash_dir = tempfile::tempdir().unwrap();
        let crashed_db = crash_dir.path().join("recovered.sqlite3");
        let crashed_wal = sidecar_path(&crashed_db, "-wal");
        let crashed_shm = sidecar_path(&crashed_db, "-shm");
        fs::copy(&live_path, &crashed_db).unwrap();
        fs::copy(&live_wal, &crashed_wal).unwrap();
        assert!(!crashed_shm.exists());

        // Control check: main DB alone (without `-wal`) does NOT contain row 2.
        let main_only_db = crash_dir.path().join("main_only.sqlite3");
        fs::copy(&live_path, &main_only_db).unwrap();
        drop(writer);
        {
            let control = open_owned_readonly(&main_only_db, DEFAULT_BUSY_TIMEOUT).unwrap();
            let count: i64 = control
                .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))
                .unwrap();
            assert_eq!(count, 1);
        }

        // Recovery read must run walIndexRecover and see both rows.
        let recovered =
            open_owned_wal_for_recovery_read(&crashed_db, DEFAULT_BUSY_TIMEOUT).unwrap();
        assert_eq!(pragma_i64(&recovered, "temp_store"), 2);
        let rows: Vec<(i64, String)> = recovered
            .prepare("SELECT id, body FROM entries ORDER BY id")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(
            rows,
            vec![
                (1, "checkpointed".to_string()),
                (2, "wal-only-after-crash".to_string()),
            ]
        );
        drop(recovered);

        // Missing file must fail without creating anything.
        let missing = crash_dir.path().join("does_not_exist.sqlite3");
        assert!(open_owned_wal_for_recovery_read(&missing, DEFAULT_BUSY_TIMEOUT).is_err());
        assert!(!missing.exists());

        // Read-only file must fall back cleanly to READ_ONLY open.
        checkpoint_wal_truncate(&crashed_db, DEFAULT_BUSY_TIMEOUT).unwrap();
        let mut perms = fs::metadata(&crashed_db).unwrap().permissions();
        perms.set_readonly(true);
        fs::set_permissions(&crashed_db, perms).unwrap();
        let ro_recovered =
            open_owned_wal_for_recovery_read(&crashed_db, DEFAULT_BUSY_TIMEOUT).unwrap();
        let count: i64 = ro_recovered
            .query_row("SELECT COUNT(*) FROM entries", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
        drop(ro_recovered);

        // Restore writable bit so tempdir cleanup succeeds on Windows.
        let mut restore = fs::metadata(&crashed_db).unwrap().permissions();
        #[allow(clippy::permissions_set_readonly_false)]
        restore.set_readonly(false);
        let _ = fs::set_permissions(&crashed_db, restore);
    }

    #[test]
    fn owned_readonly_reads_data_and_rejects_writes_and_missing_files() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.sqlite3");
        assert!(open_owned_readonly(&missing, DEFAULT_BUSY_TIMEOUT).is_err());
        assert!(!missing.exists());

        let db_path = dir.path().join("owned.sqlite3");
        {
            let rw = open_owned_rw(&db_path, OwnedSqliteOptions::wal()).unwrap();
            rw.execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (42);")
                .unwrap();
        }
        let ro = open_owned_readonly(&db_path, DEFAULT_BUSY_TIMEOUT).unwrap();
        assert_eq!(pragma_i64(&ro, "temp_store"), 2);
        let val: i64 = ro.query_row("SELECT x FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(val, 42);
        let write_err = ro.execute("INSERT INTO t VALUES (99)", []).unwrap_err();
        assert_eq!(write_err.sqlite_error_code(), Some(ErrorCode::ReadOnly));
    }

    #[test]
    fn owned_readonly_nofollow_reads_regular_file_and_rejects_non_regular_sources() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("missing.sqlite3");
        assert!(open_owned_readonly_nofollow(&missing, DEFAULT_BUSY_TIMEOUT).is_err());
        assert!(!missing.exists());

        let db_path = dir.path().join("regular.sqlite3");
        {
            let rw = open_owned_rw(&db_path, OwnedSqliteOptions::wal()).unwrap();
            rw.execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (7);")
                .unwrap();
        }
        let ro = open_owned_readonly_nofollow(&db_path, DEFAULT_BUSY_TIMEOUT).unwrap();
        assert_eq!(pragma_i64(&ro, "temp_store"), 2);
        let val: i64 = ro.query_row("SELECT x FROM t", [], |r| r.get(0)).unwrap();
        assert_eq!(val, 7);
        let write_err = ro.execute("INSERT INTO t VALUES (8)", []).unwrap_err();
        assert_eq!(write_err.sqlite_error_code(), Some(ErrorCode::ReadOnly));
        drop(ro);

        // Reject directory source.
        assert!(open_owned_readonly_nofollow(dir.path(), DEFAULT_BUSY_TIMEOUT).is_err());

        // Reject symlink source.
        let link = dir.path().join("regular_link.sqlite3");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&db_path, &link).unwrap();
            let err = open_owned_readonly_nofollow(&link, DEFAULT_BUSY_TIMEOUT).unwrap_err();
            assert!(
                err.to_string().contains("non-symlink"),
                "unexpected symlink error: {err}"
            );
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(&db_path, &link).is_ok() {
                let err = open_owned_readonly_nofollow(&link, DEFAULT_BUSY_TIMEOUT).unwrap_err();
                assert!(
                    err.to_string().contains("non-symlink"),
                    "unexpected symlink error: {err}"
                );
            }
        }
    }

    #[cfg(unix)]
    #[test]
    fn unix_owned_rw_enforces_0600_on_new_existing_and_wal_sidecars() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();

        // 1. Fresh WAL DB + derived -wal/-shm sidecars inherit 0600.
        let fresh = dir.path().join("fresh.sqlite3");
        let conn = open_owned_rw(&fresh, OwnedSqliteOptions::wal()).unwrap();
        conn.execute_batch("CREATE TABLE t (x INTEGER); INSERT INTO t VALUES (1);")
            .unwrap();
        assert_eq!(
            fs::metadata(&fresh).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let wal = sidecar_path(&fresh, "-wal");
        if wal.exists() {
            assert_eq!(
                fs::metadata(&wal).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let shm = sidecar_path(&fresh, "-shm");
        if shm.exists() {
            assert_eq!(
                fs::metadata(&shm).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        drop(conn);

        // 2. Existing file with loose 0644 permissions is tightened to 0600 before opening.
        let legacy = dir.path().join("legacy.sqlite3");
        fs::write(&legacy, b"").unwrap();
        fs::set_permissions(&legacy, fs::Permissions::from_mode(0o644)).unwrap();
        assert_eq!(
            fs::metadata(&legacy).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let conn = open_owned_rw(&legacy, OwnedSqliteOptions::rollback()).unwrap();
        conn.execute_batch("CREATE TABLE t (x INTEGER);").unwrap();
        assert_eq!(
            fs::metadata(&legacy).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }

    #[test]
    fn external_readonly_fails_without_creating_missing_file_and_rejects_writes() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("external_missing.db");
        assert!(open_external_readonly(&missing, Duration::from_millis(100)).is_err());
        assert!(!missing.exists());

        let ext = dir.path().join("external.db");
        {
            let seed = Connection::open(&ext).unwrap();
            seed.execute_batch("CREATE TABLE providers (id TEXT PRIMARY KEY); INSERT INTO providers VALUES ('p1');")
                .unwrap();
        }
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&ext, fs::Permissions::from_mode(0o644)).unwrap();
        }

        let ro = open_external_readonly(&ext, Duration::from_millis(100)).unwrap();
        let id: String = ro
            .query_row("SELECT id FROM providers", [], |r| r.get(0))
            .unwrap();
        assert_eq!(id, "p1");

        // Must reject writes.
        let err = ro
            .execute("INSERT INTO providers VALUES ('p2')", [])
            .unwrap_err();
        assert_eq!(err.sqlite_error_code(), Some(ErrorCode::ReadOnly));

        // Must not chmod external files on Unix.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                fs::metadata(&ext).unwrap().permissions().mode() & 0o777,
                0o644
            );
        }
    }

    #[test]
    fn checkpoint_wal_truncate_flushes_wal_and_errors_when_blocked() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("kb.db");
        let wal_path = sidecar_path(&db_path, "-wal");

        let writer = open_owned_rw(&db_path, OwnedSqliteOptions::wal()).unwrap();
        writer
            .execute_batch(
                "CREATE TABLE docs (id TEXT PRIMARY KEY);
                 INSERT INTO docs VALUES ('d1');",
            )
            .unwrap();
        writer
            .query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(()))
            .unwrap();

        // Hold an active read transaction so a subsequent WAL write cannot be truncated.
        let reader = open_owned_readonly(&db_path, Duration::from_millis(50)).unwrap();
        reader.execute_batch("BEGIN;").unwrap();
        let initial: i64 = reader
            .query_row("SELECT COUNT(*) FROM docs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(initial, 1);

        writer
            .execute_batch("PRAGMA wal_autocheckpoint = 0;")
            .unwrap();
        writer
            .execute("INSERT INTO docs VALUES ('d2')", [])
            .unwrap();
        assert!(fs::metadata(&wal_path).unwrap().len() > 0);

        // Blocked checkpoint must fail clearly with DatabaseBusy.
        let err = checkpoint_wal_truncate(&db_path, Duration::from_millis(50)).unwrap_err();
        assert_eq!(err.sqlite_error_code(), Some(ErrorCode::DatabaseBusy));
        assert!(
            err.to_string().to_lowercase().contains("busy"),
            "unexpected error: {err}"
        );

        // Once the blocking reader finishes, TRUNCATE succeeds and clears WAL.
        drop(reader);
        checkpoint_wal_truncate(&db_path, DEFAULT_BUSY_TIMEOUT).unwrap();
        drop(writer);

        if wal_path.exists() {
            assert_eq!(fs::metadata(&wal_path).unwrap().len(), 0);
        }

        // Copying the main DB file alone preserves all committed rows.
        let copy_path = dir.path().join("copy.db");
        fs::copy(&db_path, &copy_path).unwrap();
        let verify = open_external_readonly(&copy_path, DEFAULT_BUSY_TIMEOUT).unwrap();
        let count: i64 = verify
            .query_row("SELECT COUNT(*) FROM docs", [], |r| r.get(0))
            .unwrap();
        assert_eq!(count, 2);
    }

    #[test]
    fn vacuum_into_creates_standalone_copy_and_rejects_non_regular_sources() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("bots.sqlite");
        let dest = dir.path().join("bots_snapshot.sqlite");

        let writer = open_owned_rw(&src, OwnedSqliteOptions::wal()).unwrap();
        writer
            .execute_batch(
                "CREATE TABLE bots (id TEXT PRIMARY KEY, name TEXT NOT NULL);
                 INSERT INTO bots VALUES ('b1', 'Alpha');",
            )
            .unwrap();
        // Keep a second row strictly in the WAL while VACUUM INTO runs.
        writer
            .execute_batch("PRAGMA wal_autocheckpoint = 0;")
            .unwrap();
        writer
            .execute("INSERT INTO bots VALUES ('b2', 'Beta')", [])
            .unwrap();

        vacuum_into(&src, &dest, DEFAULT_BUSY_TIMEOUT).unwrap();
        drop(writer);

        assert!(dest.is_file());
        assert!(!sidecar_path(&dest, "-wal").exists());
        assert!(!sidecar_path(&dest, "-shm").exists());

        let snap = open_external_readonly(&dest, DEFAULT_BUSY_TIMEOUT).unwrap();
        let names: Vec<String> = snap
            .prepare("SELECT name FROM bots ORDER BY id")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        assert_eq!(names, vec!["Alpha", "Beta"]);

        // Reject directory source.
        let dir_dest = dir.path().join("dir_snap.sqlite");
        assert!(vacuum_into(dir.path(), &dir_dest, DEFAULT_BUSY_TIMEOUT).is_err());
        assert!(!dir_dest.exists());

        // Reject symlink source.
        let link = dir.path().join("bots_link.sqlite");
        let link_dest = dir.path().join("link_snap.sqlite");
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(&src, &link).unwrap();
            let err = vacuum_into(&link, &link_dest, DEFAULT_BUSY_TIMEOUT).unwrap_err();
            assert!(
                err.to_string().contains("non-symlink"),
                "unexpected symlink error: {err}"
            );
            assert!(!link_dest.exists());
        }
        #[cfg(windows)]
        {
            if std::os::windows::fs::symlink_file(&src, &link).is_ok() {
                let err = vacuum_into(&link, &link_dest, DEFAULT_BUSY_TIMEOUT).unwrap_err();
                assert!(
                    err.to_string().contains("non-symlink"),
                    "unexpected symlink error: {err}"
                );
                assert!(!link_dest.exists());
            }
        }
    }
}
