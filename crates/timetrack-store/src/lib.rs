/* store/lib.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! SQLite persistence for TimeTrack (REQUIREMENTS §17, ADR 0014).
//!
//! The service is the only process that opens this database. Clients keep
//! talking to the service exactly as they did when the store was a JSON
//! checkpoint plus journal; what changed is only where the bytes live.
//! The core stays pure: its rules keep operating on the in-memory model,
//! and this crate translates between that model and rows.
//!
//! # Shape
//!
//! `projects` and `entries` mirror the model one row per record, plus the
//! sync metadata §20 asks for (`created_at`, `updated_at`, the writing
//! `device_id`) and a `tombstones` table so a deletion can later be said
//! out loud to a sync peer instead of merely being absent. A `seq`
//! autoincrement preserves the store's record order, which snapshot and
//! picker order have always followed.
//!
//! # Migration from JSON
//!
//! [`SqliteStore::open_at`] derives the database path from the legacy
//! `store.json` path (`store.db` beside it). When the database is newly
//! created and the JSON store exists, it is imported once -- replaying
//! the journal through the core's own loader, ids preserved, so the
//! result is verifiable entry-for-entry -- and the JSON files are left
//! untouched as backup and rollback. The core's `storage` module
//! therefore stays as the legacy import reader; nothing writes JSON any
//! more.

mod entries;
mod schema;
mod sources;
mod sync;
#[cfg(test)]
mod tests;

pub use entries::Tombstone;
pub use schema::{SCHEMA_VERSION, is_uuid, remint_store_ids};
pub use sources::{CaldavResource, CaldavSyncState, ExternalSource, ReconcileCounts, Suggestion};
pub use sync::{
    EntryRow, ExternalSourceRow, ProjectRow, RestoredRecord, SyncConfig, SyncConflictRow,
    SyncMergeWrite, SyncPeerRow, SyncRows,
};

use rusqlite::{Connection, params};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use timetrack_core::JsonStore;

/// Why a store operation failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("could not use the database at {path}: {source}")]
    Sqlite {
        path: String,
        #[source]
        source: rusqlite::Error,
    },
    #[error("{path} could not be read as a TimeTrack database: {reason}")]
    Invalid { path: String, reason: String },
    #[error(transparent)]
    Legacy(#[from] timetrack_core::StorageError),
    #[error("could not create {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
}

pub type StoreResult<T> = Result<T, StoreError>;

pub(crate) fn sqlite(path: &Path, source: rusqlite::Error) -> StoreError {
    StoreError::Sqlite {
        path: path.display().to_string(),
        source,
    }
}

/// Wall-clock now, for the one-time import stamp only.
fn system_now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub(crate) fn read_revision_in(conn: &Connection, path: &Path) -> StoreResult<u64> {
    match SqliteStore::get_meta_in(conn, path, "revision")? {
        Some(raw) => raw.parse::<u64>().map_err(|_| StoreError::Invalid {
            path: path.display().to_string(),
            reason: format!("invalid revision counter {raw:?}"),
        }),
        None => Ok(1),
    }
}

pub(crate) fn bump_revision_in(tx: &Connection, path: &Path) -> StoreResult<u64> {
    let next = read_revision_in(tx, path)? + 1;
    SqliteStore::set_meta_in(tx, path, "revision", &next.to_string())?;
    Ok(next)
}

/// The service's store: one SQLite database behind a mutex, mirroring the
/// persist-before-acknowledge contract the JSON journal had. A mutation
/// is one transaction; it is durable (`synchronous = FULL`) before the
/// service tells any client it happened.
pub struct SqliteStore {
    pub(crate) conn: Mutex<Connection>,
    pub(crate) path: PathBuf,
    pub(crate) device_id: String,
}

impl std::fmt::Debug for SqliteStore {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SqliteStore")
            .field("path", &self.path)
            .finish_non_exhaustive()
    }
}

impl SqliteStore {
    /// The database path belonging to a legacy JSON store path:
    /// `store.json` -> `store.db` beside it.
    pub fn db_path_for(json_path: &Path) -> PathBuf {
        json_path.with_extension("db")
    }

    /// Open (creating if needed) the store for the service.
    ///
    /// `json_path` names the legacy store location exactly as before
    /// this crate existed, so the service's own argument and the test
    /// rigs keep their meaning; the database lives beside it. On the
    /// first open -- no database file yet, JSON store present -- the
    /// JSON history is imported once (§17) and left untouched on disk.
    /// The import's metadata stamp reads the system clock here, at the
    /// persistence boundary; mutation stamps stay caller-supplied
    /// (`apply`/`save_all` take `now_ms`) so service tests stay exact.
    pub fn open_at(json_path: &Path) -> StoreResult<Self> {
        Self::open_at_with(json_path, &mut || Ok(uuid::Uuid::new_v4().to_string()))
    }

    pub(crate) fn open_at_with(
        json_path: &Path,
        mint: &mut dyn FnMut() -> StoreResult<String>,
    ) -> StoreResult<Self> {
        let db_path = Self::db_path_for(json_path);
        let existed = db_path.exists();
        if !existed && json_path.exists() {
            let mut legacy = JsonStore::new(json_path.to_path_buf()).load()?;
            // The JSON ids are sequential, but this database is v3+: remint
            // before opening/writing SQLite so a generator failure aborts cleanly
            // with neither a partial database nor modified JSON files (ADR 0018, #172).
            remint_store_ids(&mut legacy, mint)?;
            let store = Self::open_file(&db_path)?;
            store.save_all(&legacy, system_now_ms())?;
            store.set_meta("migrated_from", "store.json")?;
            return Ok(store);
        }
        Self::open_file(&db_path)
    }

    /// Open (creating if needed) a database at an explicit path, with no
    /// legacy import. Applies schema migrations; a database written by
    /// a newer build is refused.
    pub fn open_file(db_path: &Path) -> StoreResult<Self> {
        if let Some(parent) = db_path.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent).map_err(|source| StoreError::Io {
                path: parent.display().to_string(),
                source,
            })?;
        }
        let mut conn = Connection::open(db_path).map_err(|e| sqlite(db_path, e))?;
        conn.pragma_update(None, "journal_mode", "WAL")
            .map_err(|e| sqlite(db_path, e))?;
        conn.pragma_update(None, "synchronous", "FULL")
            .map_err(|e| sqlite(db_path, e))?;
        schema::migrate(&mut conn, db_path)?;
        let device_id = schema::ensure_device_id(&conn, db_path)?;
        Ok(SqliteStore {
            conn: Mutex::new(conn),
            path: db_path.to_path_buf(),
            device_id,
        })
    }

    /// Where the database lives.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// This installation's stable device id (§20), minted on first open.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    /// Monotonic local revision counter kept in `meta`, starting at 1.
    pub fn revision(&self) -> StoreResult<u64> {
        let conn = self.lock();
        read_revision_in(&conn, &self.path)
    }

    pub(crate) fn lock(&self) -> std::sync::MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(crate) fn set_meta(&self, key: &str, value: &str) -> StoreResult<()> {
        self.lock()
            .execute(
                "INSERT INTO meta(key, value) VALUES (?1, ?2)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                params![key, value],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        Ok(())
    }

    pub(crate) fn get_meta_in(
        conn: &Connection,
        path: &Path,
        key: &str,
    ) -> StoreResult<Option<String>> {
        use rusqlite::OptionalExtension;
        conn.query_row("SELECT value FROM meta WHERE key = ?1", params![key], |r| {
            r.get(0)
        })
        .optional()
        .map_err(|e| sqlite(path, e))
    }

    pub(crate) fn set_meta_in(
        conn: &Connection,
        path: &Path,
        key: &str,
        value: &str,
    ) -> StoreResult<()> {
        conn.execute(
            "INSERT INTO meta(key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            params![key, value],
        )
        .map_err(|e| sqlite(path, e))?;
        Ok(())
    }

    pub(crate) fn delete_meta_in(conn: &Connection, path: &Path, key: &str) -> StoreResult<()> {
        conn.execute("DELETE FROM meta WHERE key = ?1", params![key])
            .map_err(|e| sqlite(path, e))?;
        Ok(())
    }
}
