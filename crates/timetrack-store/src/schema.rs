/* store/schema.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use rusqlite::{Connection, params};
use std::path::Path;
use timetrack_core::Store;

use crate::{StoreError, StoreResult, sqlite};

/// The schema version this build writes, kept in `PRAGMA user_version`.
/// Bump with a numbered migration in [`migrate`]; a newer database is
/// refused, never silently reset (§17, the §2 rule).
pub const SCHEMA_VERSION: i64 = 8;

/// Whether `id` is already a UUID in hyphenated shape (ADR 0018):
/// 8-4-4-4-12 hex with hyphens in place. Either hex case counts — a
/// UUID by any case is still a UUID, and the remint leaves it alone
/// rather than rewriting an identity some peer may already hold.
pub fn is_uuid(id: &str) -> bool {
    let bytes = id.as_bytes();
    if bytes.len() != 36 {
        return false;
    }
    for (i, c) in bytes.iter().enumerate() {
        let hyphen = i == 8 || i == 13 || i == 18 || i == 23;
        if hyphen {
            if *c != b'-' {
                return false;
            }
        } else if !c.is_ascii_hexdigit() {
            return false;
        }
    }
    true
}

/// Remint every non-UUID id in an in-memory store (the legacy JSON
/// import path, ADR 0018), so an imported store lands in the same
/// UUID-only state the v2→v3 migration produces.
///
/// References follow the mapping (entry→project); already-UUID ids
/// are left untouched, so mixed states converge without rewriting
/// identities that need no rewriting.
pub fn remint_store_ids(
    store: &mut Store,
    mint: &mut dyn FnMut() -> StoreResult<String>,
) -> StoreResult<()> {
    use std::collections::HashMap;
    let mut projects = HashMap::new();
    for p in &store.projects {
        if !is_uuid(&p.id) && !projects.contains_key(&p.id) {
            projects.insert(p.id.clone(), mint()?);
        }
    }
    let mut entries = HashMap::new();
    for e in &store.entries {
        if !is_uuid(&e.id) && !entries.contains_key(&e.id) {
            entries.insert(e.id.clone(), mint()?);
        }
    }
    for p in &mut store.projects {
        if let Some(new) = projects.get(&p.id) {
            p.id = new.clone();
        }
    }
    for e in &mut store.entries {
        if let Some(new) = entries.get(&e.id) {
            e.id = new.clone();
        }
        if let Some(new) = projects.get(&e.project_id) {
            e.project_id = new.clone();
        }
    }
    Ok(())
}

/// The v1 schema plus its `user_version` bump, run inside one
/// transaction by the migration step. Tests build v2 databases from
/// these same statements, so the migration under test can only ever
/// run against the real historical shape.
pub(crate) const SCHEMA_V1: &str = "CREATE TABLE meta (
                 key TEXT PRIMARY KEY,
                 value TEXT NOT NULL
             );
             CREATE TABLE projects (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 id TEXT NOT NULL UNIQUE,
                 name TEXT NOT NULL,
                 colour INTEGER,
                 archived INTEGER NOT NULL DEFAULT 0,
                 created_at INTEGER NOT NULL DEFAULT 0,
                 updated_at INTEGER NOT NULL DEFAULT 0,
                 device_id TEXT NOT NULL DEFAULT ''
             );
             CREATE TABLE entries (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 id TEXT NOT NULL UNIQUE,
                 project_id TEXT NOT NULL,
                 description TEXT NOT NULL DEFAULT '',
                 started_at INTEGER NOT NULL,
                 ended_at INTEGER NOT NULL,
                 source INTEGER NOT NULL DEFAULT 0,
                 note TEXT,
                 created_at INTEGER NOT NULL DEFAULT 0,
                 updated_at INTEGER NOT NULL DEFAULT 0,
                 device_id TEXT NOT NULL DEFAULT ''
             );
             CREATE INDEX idx_entries_started ON entries(started_at);
             CREATE INDEX idx_entries_project ON entries(project_id);
             CREATE TABLE tombstones (
                 id TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 deleted_at INTEGER NOT NULL,
                 device_id TEXT NOT NULL DEFAULT '',
                 PRIMARY KEY (id, kind)
             );
             PRAGMA user_version = 1;";

/// The v2 addition (§19) plus its bump. See [`SCHEMA_V1`].
pub(crate) const SCHEMA_V2: &str = "CREATE TABLE external_sources (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 id TEXT NOT NULL UNIQUE,
                 kind TEXT NOT NULL,
                 locator TEXT NOT NULL,
                 project_id TEXT,
                 label TEXT NOT NULL DEFAULT '',
                 created_at INTEGER NOT NULL DEFAULT 0,
                 updated_at INTEGER NOT NULL DEFAULT 0,
                 device_id TEXT NOT NULL DEFAULT '',
                 UNIQUE(kind, locator)
             );
             CREATE TABLE suggestions (
                 seq INTEGER PRIMARY KEY AUTOINCREMENT,
                 id TEXT NOT NULL UNIQUE,
                 source_id TEXT NOT NULL,
                 external_uid TEXT NOT NULL,
                 kind TEXT NOT NULL,
                 title TEXT NOT NULL DEFAULT '',
                 started_at INTEGER NOT NULL,
                 ended_at INTEGER NOT NULL,
                 status TEXT NOT NULL DEFAULT 'pending',
                 entry_id TEXT,
                 fetched_at INTEGER NOT NULL DEFAULT 0,
                 decided_at INTEGER,
                 UNIQUE(source_id, external_uid, started_at)
             );
             CREATE INDEX idx_suggestions_status ON suggestions(status, started_at);
             PRAGMA user_version = 2;";

/// The v4 addition (#149) plus its bump: each external source gains
/// an OS credential-store reference and a non-secret login name. Pure
/// additions — existing rows read back with both unset. See [`SCHEMA_V1`].
pub(crate) const SCHEMA_V4: &str = "ALTER TABLE external_sources ADD COLUMN cred_ref TEXT;
             ALTER TABLE external_sources ADD COLUMN cred_username TEXT;
             PRAGMA user_version = 4;";

/// The v5 addition (#151) plus its bump: CalDAV incremental sync
/// state. `caldav_sync` holds one row per synced source (sync token
/// and/or CTag), `caldav_resources` holds one row per fetched
/// resource (ETag and/or content hash), and every suggestion gains
/// the resource it was fetched from — `NULL` for `.ics` sources and
/// for rows fetched before this migration, which is exactly the
/// "cannot attribute, never withdraw" state. Pure additions, like v4.
/// See [`SCHEMA_V1`].
pub(crate) const SCHEMA_V5: &str = "CREATE TABLE caldav_sync (
                 source_id TEXT PRIMARY KEY,
                 sync_token TEXT,
                 ctag TEXT,
                 updated_at INTEGER NOT NULL DEFAULT 0
             );
             CREATE TABLE caldav_resources (
                 source_id TEXT NOT NULL,
                 href TEXT NOT NULL,
                 etag TEXT,
                 content_hash TEXT,
                 seen_at INTEGER NOT NULL DEFAULT 0,
                 PRIMARY KEY (source_id, href)
             );
             CREATE INDEX idx_caldav_resources_source ON caldav_resources(source_id);
             ALTER TABLE suggestions ADD COLUMN resource_href TEXT;
             PRAGMA user_version = 5;";

/// The v7 addition (#173) plus its bump: local sync conflict journal
/// (never synced, never auto-deleted) and tracked sync peers. Pure
/// additions — no existing row moves. See [`SCHEMA_V1`].
pub(crate) const SCHEMA_V7: &str = "CREATE TABLE sync_conflicts (
                 id TEXT PRIMARY KEY,
                 kind TEXT NOT NULL,
                 record_id TEXT NOT NULL,
                 recorded_at INTEGER NOT NULL,
                 loser_updated_at INTEGER NOT NULL,
                 loser_device_id TEXT NOT NULL,
                 winner_updated_at INTEGER NOT NULL,
                 winner_device_id TEXT NOT NULL,
                 loser_payload TEXT NOT NULL,
                 restored_at INTEGER,
                 UNIQUE(kind, record_id, loser_updated_at, loser_device_id)
             );
             CREATE TABLE sync_peers (
                 device_id TEXT PRIMARY KEY,
                 last_published_at INTEGER NOT NULL,
                 last_merged_through INTEGER NOT NULL,
                 last_seen_at INTEGER NOT NULL,
                 quarantined INTEGER NOT NULL DEFAULT 0,
                 last_warning TEXT
             );
             PRAGMA user_version = 7;";

/// The v8 addition (#174, ADR 0020) plus its bump: confirmed `External` entries
/// carry `(external_source_id, external_uid, external_started_at)` across sync
/// so peer fetches dedup against synced confirmed entries even when local
/// suggestion rows live on another machine. Backfills existing confirmed rows.
pub(crate) const SCHEMA_V8: &str = "ALTER TABLE entries ADD COLUMN external_source_id TEXT;
             ALTER TABLE entries ADD COLUMN external_uid TEXT;
             ALTER TABLE entries ADD COLUMN external_started_at INTEGER;
             CREATE INDEX idx_entries_external_uid ON entries(external_source_id, external_uid)
                 WHERE external_source_id IS NOT NULL AND external_uid IS NOT NULL;
             UPDATE entries SET
                 external_source_id = (
                     SELECT s.source_id FROM suggestions s
                     WHERE s.entry_id = entries.id AND s.status = 'confirmed'
                     LIMIT 1
                 ),
                 external_uid = (
                     SELECT s.external_uid FROM suggestions s
                     WHERE s.entry_id = entries.id AND s.status = 'confirmed'
                     LIMIT 1
                 ),
                 external_started_at = (
                     SELECT s.started_at FROM suggestions s
                     WHERE s.entry_id = entries.id AND s.status = 'confirmed'
                     LIMIT 1
                 )
             WHERE source = 2 AND external_source_id IS NULL
               AND EXISTS (
                   SELECT 1 FROM suggestions s
                   WHERE s.entry_id = entries.id AND s.status = 'confirmed'
               );
             PRAGMA user_version = 8;";

/// Numbered schema migrations, applied in order on open. Each step runs
/// in its own transaction with the `user_version` bump inside it, so a
/// crash mid-migration leaves the previous version whole.
pub(crate) fn migrate(conn: &mut Connection, path: &Path) -> StoreResult<()> {
    migrate_with(conn, path, &mut || Ok(uuid::Uuid::new_v4().to_string()))
}

/// [`migrate`] with the UUID generator injected, so the rollback test
/// can fail the remint mid-step and prove the database stays v2.
pub(crate) fn migrate_with(
    conn: &mut Connection,
    path: &Path,
    mint: &mut dyn FnMut() -> StoreResult<String>,
) -> StoreResult<()> {
    let mut version: i64 = conn
        .query_row("PRAGMA user_version", [], |r| r.get(0))
        .map_err(|e| sqlite(path, e))?;
    if version > SCHEMA_VERSION {
        return Err(StoreError::Invalid {
            path: path.display().to_string(),
            reason: format!(
                "written by a newer TimeTrack (schema v{version}, this build reads v{SCHEMA_VERSION})"
            ),
        });
    }
    if version < 1 {
        let tx = conn.transaction().map_err(|e| sqlite(path, e))?;
        tx.execute_batch(SCHEMA_V1).map_err(|e| sqlite(path, e))?;
        tx.commit().map_err(|e| sqlite(path, e))?;
        version = 1;
    }
    if version < 2 {
        // §19: external sources and their suggestions. Pure additions —
        // no existing row moves, so a v1 database gains two empty tables.
        let tx = conn.transaction().map_err(|e| sqlite(path, e))?;
        tx.execute_batch(SCHEMA_V2).map_err(|e| sqlite(path, e))?;
        tx.commit().map_err(|e| sqlite(path, e))?;
        version = 2;
    }
    if version < 3 {
        // ADR 0018: remint every sequential id as a UUID, rewriting all
        // references. One transaction: a generator failure aborts the
        // whole step and the database stays v2, untouched.
        let tx = conn.transaction().map_err(|e| sqlite(path, e))?;
        remint_v2_ids(&tx, path, mint)?;
        tx.execute_batch("PRAGMA user_version = 3;")
            .map_err(|e| sqlite(path, e))?;
        tx.commit().map_err(|e| sqlite(path, e))?;
        version = 3;
    }
    if version < 4 {
        // #149: credential references on external sources. Pure
        // additions — no existing row moves.
        let tx = conn.transaction().map_err(|e| sqlite(path, e))?;
        tx.execute_batch(SCHEMA_V4).map_err(|e| sqlite(path, e))?;
        tx.commit().map_err(|e| sqlite(path, e))?;
        version = 4;
    }
    if version < 5 {
        // #151: CalDAV sync state and resource attribution. Pure
        // additions — no existing row moves.
        let tx = conn.transaction().map_err(|e| sqlite(path, e))?;
        tx.execute_batch(SCHEMA_V5).map_err(|e| sqlite(path, e))?;
        tx.commit().map_err(|e| sqlite(path, e))?;
        version = 5;
    }
    if version < 6 {
        // #172 (ADR 0020): remint `src-{rand}` source ids to UUIDv4,
        // preserving `cred_ref` as a per-device OS keyring pointer.
        let tx = conn.transaction().map_err(|e| sqlite(path, e))?;
        remint_v5_source_ids(&tx, path, mint)?;
        tx.execute_batch("PRAGMA user_version = 6;")
            .map_err(|e| sqlite(path, e))?;
        tx.commit().map_err(|e| sqlite(path, e))?;
        version = 6;
    }
    if version < 7 {
        // #173 (ADR 0020): local conflict journal and tracked peer watermarks.
        let tx = conn.transaction().map_err(|e| sqlite(path, e))?;
        tx.execute_batch(SCHEMA_V7).map_err(|e| sqlite(path, e))?;
        tx.commit().map_err(|e| sqlite(path, e))?;
        version = 7;
    }
    if version < 8 {
        // #174 (ADR 0020): confirmed External entry UID carriage + backfill.
        let tx = conn.transaction().map_err(|e| sqlite(path, e))?;
        tx.execute_batch(SCHEMA_V8).map_err(|e| sqlite(path, e))?;
        tx.commit().map_err(|e| sqlite(path, e))?;
    }
    Ok(())
}

/// Remint every non-UUID entry/project id a v2 database holds (ADR 0018).
///
/// Projects and entries gain fresh ids from `mint`, and every reference
/// follows the mapping: entry→project links, source→project links, and
/// suggestion→entry links. Tombstones remint by kind through the same
/// mapping — or gain a fresh id when their record is already gone and
/// there is no live row to map from. Ids already in UUID shape are left
/// untouched, so the step converges mixed states without rewriting
/// identities that need no rewriting.
pub(crate) fn remint_v2_ids(
    conn: &Connection,
    path: &Path,
    mint: &mut dyn FnMut() -> StoreResult<String>,
) -> StoreResult<()> {
    use std::collections::HashMap;
    let mut projects: HashMap<String, String> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id FROM projects ORDER BY seq")
            .map_err(|e| sqlite(path, e))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| sqlite(path, e))?;
        for row in rows {
            let old = row.map_err(|e| sqlite(path, e))?;
            if !is_uuid(&old) {
                projects.insert(old, mint()?);
            }
        }
    }
    let mut entries: HashMap<String, String> = HashMap::new();
    {
        let mut stmt = conn
            .prepare("SELECT id FROM entries ORDER BY seq")
            .map_err(|e| sqlite(path, e))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| sqlite(path, e))?;
        for row in rows {
            let old = row.map_err(|e| sqlite(path, e))?;
            if !is_uuid(&old) {
                entries.insert(old, mint()?);
            }
        }
    }
    for (old, new) in &projects {
        conn.execute(
            "UPDATE projects SET id = ?1 WHERE id = ?2",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
    }
    for (old, new) in &entries {
        conn.execute(
            "UPDATE entries SET id = ?1 WHERE id = ?2",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
    }
    for (old, new) in &projects {
        conn.execute(
            "UPDATE entries SET project_id = ?1 WHERE project_id = ?2",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
        conn.execute(
            "UPDATE external_sources SET project_id = ?1 WHERE project_id = ?2",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
    }
    for (old, new) in &entries {
        conn.execute(
            "UPDATE suggestions SET entry_id = ?1 WHERE entry_id = ?2",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
    }
    let stones: Vec<(String, String)> = {
        let mut stmt = conn
            .prepare("SELECT id, kind FROM tombstones")
            .map_err(|e| sqlite(path, e))?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(|e| sqlite(path, e))?;
        rows.collect::<rusqlite::Result<_>>()
            .map_err(|e| sqlite(path, e))?
    };
    for (old, kind) in &stones {
        if is_uuid(old) {
            continue;
        }
        let mapped: Option<&String> = match kind.as_str() {
            "entry" => entries.get(old),
            "project" => projects.get(old),
            _ => None,
        };
        let new = match mapped {
            Some(id) => id.clone(),
            None => mint()?,
        };
        conn.execute(
            "UPDATE tombstones SET id = ?1 WHERE id = ?2 AND kind = ?3",
            params![new, old, kind],
        )
        .map_err(|e| sqlite(path, e))?;
    }
    Ok(())
}

/// Remint every non-UUID external-source id a v5 database holds (#172).
///
/// External sources and any orphaned `suggestions` / `caldav_*` source
/// references gain fresh UUIDs from `mint`, and `suggestions.source_id`,
/// `caldav_sync.source_id`, `caldav_resources.source_id`, plus any
/// `kind='source'` tombstones follow. `cred_ref` is deliberately left
/// untouched because it is a per-device OS credential store pointer.
pub(crate) fn remint_v5_source_ids(
    conn: &Connection,
    path: &Path,
    mint: &mut dyn FnMut() -> StoreResult<String>,
) -> StoreResult<()> {
    use std::collections::HashMap;
    let mut sources: HashMap<String, String> = HashMap::new();
    for query in [
        "SELECT id FROM external_sources ORDER BY seq",
        "SELECT DISTINCT source_id FROM suggestions ORDER BY source_id",
        "SELECT DISTINCT source_id FROM caldav_sync ORDER BY source_id",
        "SELECT DISTINCT source_id FROM caldav_resources ORDER BY source_id",
    ] {
        let mut stmt = conn.prepare(query).map_err(|e| sqlite(path, e))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| sqlite(path, e))?;
        for row in rows {
            let old = row.map_err(|e| sqlite(path, e))?;
            if !is_uuid(&old) && !sources.contains_key(&old) {
                sources.insert(old, mint()?);
            }
        }
    }
    for (old, new) in &sources {
        conn.execute(
            "UPDATE external_sources SET id = ?1 WHERE id = ?2",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
        conn.execute(
            "UPDATE suggestions SET source_id = ?1 WHERE source_id = ?2",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
        conn.execute(
            "UPDATE caldav_sync SET source_id = ?1 WHERE source_id = ?2",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
        conn.execute(
            "UPDATE caldav_resources SET source_id = ?1 WHERE source_id = ?2",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
    }
    let stones: Vec<String> = {
        let mut stmt = conn
            .prepare("SELECT id FROM tombstones WHERE kind = 'source' ORDER BY deleted_at, id")
            .map_err(|e| sqlite(path, e))?;
        let rows = stmt
            .query_map([], |row| row.get::<_, String>(0))
            .map_err(|e| sqlite(path, e))?;
        rows.collect::<rusqlite::Result<_>>()
            .map_err(|e| sqlite(path, e))?
    };
    for old in &stones {
        if is_uuid(old) {
            continue;
        }
        let new = match sources.get(old) {
            Some(id) => id.clone(),
            None => mint()?,
        };
        conn.execute(
            "UPDATE tombstones SET id = ?1 WHERE id = ?2 AND kind = 'source'",
            params![new, old],
        )
        .map_err(|e| sqlite(path, e))?;
    }
    Ok(())
}

/// This installation's device id, minted once with SQLite's own
/// randomness (no OS or clock dependency) and kept in `meta`.
pub(crate) fn ensure_device_id(conn: &Connection, path: &Path) -> StoreResult<String> {
    let existing: Option<String> = conn
        .query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| {
            r.get(0)
        })
        .ok();
    if let Some(id) = existing.filter(|s| !s.is_empty()) {
        return Ok(id);
    }
    let id: String = conn
        .query_row("SELECT lower(hex(randomblob(16)))", [], |r| r.get(0))
        .map_err(|e| sqlite(path, e))?;
    conn.execute(
        "INSERT INTO meta(key, value) VALUES ('device_id', ?1)
         ON CONFLICT(key) DO NOTHING",
        params![id],
    )
    .map_err(|e| sqlite(path, e))?;
    // Re-read: a racing opener may have minted first; the stored value wins.
    conn.query_row("SELECT value FROM meta WHERE key = 'device_id'", [], |r| {
        r.get(0)
    })
    .map_err(|e| sqlite(path, e))
}
