//! The orchestrator's SQLite store (SPAWN.md §4.3, §10).
//!
//! - **WAL mode**, foreign keys on, a 5 s busy timeout.
//! - **One writer connection.** SQLite allows a single writer at a time, so
//!   every write transaction goes through [`Db::writer`] (a pool of exactly
//!   one connection). Writes are serialised in the pool's queue instead of
//!   failing with `SQLITE_BUSY`. Code that reads and then writes in one
//!   transaction (the audit hash chain) relies on this.
//! - **Read-only readers.** [`Db::reader`] connections are opened read-only,
//!   so a read path can never write by accident.
//!
//! **Migrations belong to modules.** Each module ships its own append-only
//! `migrations/` directory (versions are `YYYYMMDDhhmmss` timestamps) and
//! exposes it as a [`Migrator`]. [`Db::migrate`] merges them into one ordered
//! set, so sqlx still detects a migration that was applied and later removed
//! or edited. A module only ever touches its own tables.
//!
//! **One process at a time sets the database up.** The service and
//! `spawn admin` commands are separate processes that may open and migrate
//! a new (or newly updated) database at the same moment. SQLite does not
//! serialise that: switching a new file to WAL fails with `SQLITE_BUSY`
//! while another connection has it open, and sqlx takes no lock for SQLite
//! migrations, so two processes could apply the same migration. Opening
//! and migrating therefore hold an exclusive lock on `<database>.lock`.

use std::{
    collections::BTreeMap,
    fs::{File, OpenOptions, TryLockError},
    io,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

pub use sqlx::migrate::Migrator;
use sqlx::{
    SqlitePool,
    migrate::{MigrateError, Migration},
    sqlite::{SqliteConnectOptions, SqliteJournalMode, SqlitePoolOptions, SqliteSynchronous},
};

/// How long a connection waits on a lock held by another connection.
const BUSY_TIMEOUT: Duration = Duration::from_secs(5);
/// Read-only connections kept for concurrent reads.
const READERS: u32 = 8;
/// How long opening or migrating waits for another process doing the same.
const SETUP_LOCK_TIMEOUT: Duration = Duration::from_secs(60);

/// Store errors.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// The database file could not be created or opened.
    #[error("cannot open database {}: {source}", path.display())]
    Open {
        /// Database path.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: sqlx::Error,
    },
    /// Preparing the database file failed.
    #[error("cannot create database file {}: {source}", path.display())]
    CreateFile {
        /// Database path.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// The setup lock could not be taken (see the module documentation).
    #[error("cannot lock {} to set up the database: {source}", path.display())]
    Lock {
        /// Lock file path.
        path: PathBuf,
        /// Underlying error.
        #[source]
        source: std::io::Error,
    },
    /// Two modules ship a migration with the same version.
    #[error("migration version {version} is used twice ({first:?} and {second:?})")]
    DuplicateMigration {
        /// The shared version.
        version: i64,
        /// Description of the first migration.
        first: String,
        /// Description of the second migration.
        second: String,
    },
    /// Applying migrations failed, or an applied migration was removed or edited.
    #[error(transparent)]
    Migrate(#[from] MigrateError),
    /// A query failed.
    #[error(transparent)]
    Query(#[from] sqlx::Error),
}

/// Handle to the store. Cheap to clone (pools are reference-counted).
#[derive(Debug, Clone)]
pub struct Db {
    writer: SqlitePool,
    reader: SqlitePool,
    /// The setup lock file, `<database>.lock`.
    lock: PathBuf,
}

/// The exclusive setup lock (see the module documentation); released when
/// dropped.
struct SetupLock {
    _file: File,
}

impl SetupLock {
    async fn acquire(path: PathBuf) -> Result<Self, DbError> {
        let fail = |path: &Path, source| DbError::Lock {
            path: path.to_owned(),
            source,
        };
        let shown = path.clone();
        tokio::task::spawn_blocking(move || {
            let file = open_lock_file(&path).map_err(|err| fail(&path, err))?;
            let deadline = Instant::now() + SETUP_LOCK_TIMEOUT;
            loop {
                match file.try_lock() {
                    Ok(()) => return Ok(Self { _file: file }),
                    Err(TryLockError::WouldBlock) if Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(20));
                    }
                    Err(TryLockError::WouldBlock) => {
                        return Err(fail(
                            &path,
                            io::Error::new(
                                io::ErrorKind::TimedOut,
                                "another process is still setting up the database",
                            ),
                        ));
                    }
                    Err(TryLockError::Error(err)) => return Err(fail(&path, err)),
                }
            }
        })
        .await
        .map_err(|err| fail(&shown, io::Error::other(err)))?
    }
}

fn lock_path(database: &Path) -> PathBuf {
    let mut name = database.as_os_str().to_owned();
    name.push(".lock");
    PathBuf::from(name)
}

/// Opens (creating if needed) the empty lock file; owner-only on Unix like
/// the database.
fn open_lock_file(path: &Path) -> io::Result<File> {
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true).truncate(false);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    options.open(path)
}

impl Db {
    /// Opens (creating if needed) the database at `path`.
    ///
    /// On Unix a new file is created with mode `0600`; SQLite gives the
    /// `-wal` and `-shm` files the same permissions.
    ///
    /// # Errors
    /// [`DbError::CreateFile`], [`DbError::Lock`] or [`DbError::Open`].
    pub async fn open(path: &Path) -> Result<Self, DbError> {
        create_owner_only(path)?;
        let lock = lock_path(path);
        let _setup = SetupLock::acquire(lock.clone()).await?;
        let open_err = |source| DbError::Open {
            path: path.to_owned(),
            source,
        };

        let options = SqliteConnectOptions::new()
            .filename(path)
            .foreign_keys(true)
            .busy_timeout(BUSY_TIMEOUT)
            .synchronous(SqliteSynchronous::Normal);

        // The writer is opened first: it switches the file to WAL (a
        // persistent setting). It keeps its connection open, so the `-wal`
        // and `-shm` files that read-only connections need always exist.
        let writer = SqlitePoolOptions::new()
            .min_connections(1)
            .max_connections(1)
            .idle_timeout(None)
            .max_lifetime(None)
            .connect_with(
                options
                    .clone()
                    .create_if_missing(true)
                    .journal_mode(SqliteJournalMode::Wal),
            )
            .await
            .map_err(open_err)?;
        let reader = SqlitePoolOptions::new()
            .max_connections(READERS)
            .connect_with(options.read_only(true))
            .await
            .map_err(open_err)?;

        Ok(Self {
            writer,
            reader,
            lock,
        })
    }

    /// The single write connection. Begin every write transaction here.
    #[must_use]
    pub fn writer(&self) -> &SqlitePool {
        &self.writer
    }

    /// Read-only connections.
    #[must_use]
    pub fn reader(&self) -> &SqlitePool {
        &self.reader
    }

    /// Applies every module's migrations that are not applied yet, in version
    /// order, each in its own transaction.
    ///
    /// # Errors
    /// [`DbError::DuplicateMigration`] if two migrations share a version, and
    /// [`DbError::Migrate`] if one fails or an applied migration was removed
    /// or changed (migrations are append-only).
    pub async fn migrate(&self, sets: impl IntoIterator<Item = Migrator>) -> Result<(), DbError> {
        let mut all: Vec<Migration> = Vec::new();
        let mut seen: BTreeMap<i64, String> = BTreeMap::new();
        for set in sets {
            for migration in set.iter() {
                if let Some(first) =
                    seen.insert(migration.version, migration.description.to_string())
                {
                    return Err(DbError::DuplicateMigration {
                        version: migration.version,
                        first,
                        second: migration.description.to_string(),
                    });
                }
                all.push(migration.clone());
            }
        }
        let _setup = SetupLock::acquire(self.lock.clone()).await?;
        Migrator::with_migrations(all).run(&self.writer).await?;
        Ok(())
    }

    /// Runs a trivial query (for `/readyz`).
    ///
    /// # Errors
    /// [`DbError::Query`] if the database cannot answer.
    pub async fn ping(&self) -> Result<(), DbError> {
        sqlx::query("SELECT 1").execute(&self.reader).await?;
        Ok(())
    }

    /// Closes all connections, checkpointing the WAL.
    pub async fn close(&self) {
        self.reader.close().await;
        self.writer.close().await;
    }
}

#[cfg(unix)]
fn create_owner_only(path: &Path) -> Result<(), DbError> {
    use std::os::unix::fs::OpenOptionsExt;

    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
    {
        Ok(_) => Ok(()),
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => Ok(()),
        Err(source) => Err(DbError::CreateFile {
            path: path.to_owned(),
            source,
        }),
    }
}

/// On Windows the data directory's ACL protects the file (set by the S5
/// installer); SQLite creates the file itself.
#[cfg(not(unix))]
#[allow(
    clippy::unnecessary_wraps,
    reason = "same signature as the Unix version"
)]
fn create_owner_only(_path: &Path) -> Result<(), DbError> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::borrow::Cow;

    use sqlx::{AssertSqlSafe, SqlSafeStr, migrate::MigrationType};

    use super::*;

    fn migration(version: i64, sql: &'static str) -> Migration {
        Migration::new(
            version,
            Cow::Owned(format!("m{version}")),
            MigrationType::Simple,
            AssertSqlSafe(sql).into_sql_str(),
            false,
        )
    }

    fn set(migrations: Vec<Migration>) -> Migrator {
        Migrator::with_migrations(migrations)
    }

    async fn temp_db() -> (tempfile::TempDir, Db) {
        let dir = tempfile::tempdir().unwrap();
        let db = Db::open(&dir.path().join("spawn.db")).await.unwrap();
        (dir, db)
    }

    async fn pragma(pool: &SqlitePool, name: &'static str) -> String {
        let sql = match name {
            "journal_mode" => "PRAGMA journal_mode",
            "foreign_keys" => "SELECT CAST(foreign_keys AS TEXT) FROM pragma_foreign_keys",
            _ => unreachable!(),
        };
        sqlx::query_scalar(sql).fetch_one(pool).await.unwrap()
    }

    #[tokio::test]
    async fn opens_in_wal_mode_with_foreign_keys() {
        let (_dir, db) = temp_db().await;
        assert_eq!(pragma(db.writer(), "journal_mode").await, "wal");
        assert_eq!(pragma(db.reader(), "journal_mode").await, "wal");
        assert_eq!(pragma(db.writer(), "foreign_keys").await, "1");
        assert_eq!(pragma(db.reader(), "foreign_keys").await, "1");
        db.ping().await.unwrap();
    }

    #[tokio::test]
    async fn readers_cannot_write() {
        let (_dir, db) = temp_db().await;
        sqlx::query("CREATE TABLE t (x INTEGER) STRICT")
            .execute(db.writer())
            .await
            .unwrap();
        assert!(
            sqlx::query("INSERT INTO t VALUES (1)")
                .execute(db.reader())
                .await
                .is_err()
        );
        sqlx::query("INSERT INTO t VALUES (1)")
            .execute(db.writer())
            .await
            .unwrap();
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM t")
            .fetch_one(db.reader())
            .await
            .unwrap();
        assert_eq!(count, 1);
    }

    #[tokio::test]
    async fn migrations_from_several_modules_apply_in_version_order_once() {
        let (_dir, db) = temp_db().await;
        let sets = || {
            [
                set(vec![migration(2, "INSERT INTO log VALUES ('b')")]),
                set(vec![
                    migration(1, "CREATE TABLE log (x TEXT NOT NULL) STRICT"),
                    migration(3, "INSERT INTO log VALUES ('c')"),
                ]),
            ]
        };
        db.migrate(sets()).await.unwrap();
        db.migrate(sets()).await.unwrap();
        let rows: Vec<String> = sqlx::query_scalar("SELECT x FROM log ORDER BY rowid")
            .fetch_all(db.reader())
            .await
            .unwrap();
        assert_eq!(rows, ["b", "c"]);
    }

    /// The service and `spawn admin` commands are separate processes that
    /// may open and migrate a new database at the same moment. Separate
    /// `Db`s have separate connections, exactly as separate processes do.
    #[tokio::test]
    async fn concurrent_opens_and_migrations_do_not_collide() {
        let sets = || {
            [set(vec![
                migration(1, "CREATE TABLE a (x INTEGER) STRICT"),
                migration(2, "ALTER TABLE a ADD COLUMN y INTEGER"),
                migration(3, "CREATE TABLE b (x INTEGER) STRICT"),
                migration(4, "ALTER TABLE b ADD COLUMN y INTEGER"),
                migration(5, "CREATE TABLE c (x INTEGER) STRICT"),
            ])]
        };
        for round in 0..10 {
            let dir = tempfile::tempdir().unwrap();
            let path = dir.path().join("spawn.db");
            let setup = |path: PathBuf| async move {
                let db = Db::open(&path).await?;
                db.migrate(sets()).await?;
                db.close().await;
                Ok::<_, DbError>(())
            };
            let (a, b, c, d) = tokio::join!(
                setup(path.clone()),
                setup(path.clone()),
                setup(path.clone()),
                setup(path.clone())
            );
            for result in [a, b, c, d] {
                if let Err(err) = result {
                    panic!("round {round}: {err}");
                }
            }
        }
    }

    #[tokio::test]
    async fn duplicate_versions_are_refused() {
        let (_dir, db) = temp_db().await;
        let err = db
            .migrate([
                set(vec![migration(7, "SELECT 1")]),
                set(vec![migration(7, "SELECT 2")]),
            ])
            .await
            .unwrap_err();
        assert!(matches!(
            err,
            DbError::DuplicateMigration { version: 7, .. }
        ));
    }

    #[tokio::test]
    async fn removed_or_edited_migrations_are_detected() {
        let (_dir, db) = temp_db().await;
        db.migrate([set(vec![
            migration(1, "CREATE TABLE a (x INTEGER) STRICT"),
            migration(2, "CREATE TABLE b (x INTEGER) STRICT"),
        ])])
        .await
        .unwrap();

        let removed = db
            .migrate([set(vec![migration(1, "CREATE TABLE a (x INTEGER) STRICT")])])
            .await
            .unwrap_err();
        assert!(matches!(
            removed,
            DbError::Migrate(MigrateError::VersionMissing(2))
        ));

        let edited = db
            .migrate([set(vec![
                migration(1, "CREATE TABLE a (y INTEGER) STRICT"),
                migration(2, "CREATE TABLE b (x INTEGER) STRICT"),
            ])])
            .await
            .unwrap_err();
        assert!(matches!(
            edited,
            DbError::Migrate(MigrateError::VersionMismatch(1))
        ));
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn database_file_is_owner_only() {
        use std::os::unix::fs::PermissionsExt;

        let (dir, _db) = temp_db().await;
        let mode = std::fs::metadata(dir.path().join("spawn.db"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
}
