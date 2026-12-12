/* store/entries.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use rusqlite::{Connection, params};
use timetrack_core::{Entry, EntrySource, Journal, Project, STORE_VERSION, Store};

use crate::{SqliteStore, StoreError, StoreResult, bump_revision_in, sqlite};

/// A record a deletion removed, kept so a future sync can say "gone"
/// (§20) instead of the record simply not being there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tombstone {
    pub id: String,
    /// `"entry"`, `"project"`, or `"source"`.
    pub kind: String,
    pub deleted_at: i64,
    pub device_id: String,
}

impl SqliteStore {
    /// Read the whole store, in record order. The service holds the
    /// model in memory exactly as it did over JSON; partial SQL queries
    /// for search/ranges arrive with the features that need them (§19).
    pub fn load(&self) -> StoreResult<Store> {
        let conn = self.lock();
        let mut projects = Vec::new();
        {
            let mut stmt = conn
                .prepare("SELECT id, name, colour, archived FROM projects ORDER BY seq")
                .map_err(|e| sqlite(&self.path, e))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(Project {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        colour: row.get::<_, Option<i64>>(2)?.map(|c| c as u32),
                        archived: row.get::<_, i64>(3)? != 0,
                    })
                })
                .map_err(|e| sqlite(&self.path, e))?;
            for row in rows {
                projects.push(row.map_err(|e| sqlite(&self.path, e))?);
            }
        }
        let mut entries = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT id, project_id, description, started_at, ended_at, source, note
                     FROM entries ORDER BY seq",
                )
                .map_err(|e| sqlite(&self.path, e))?;
            let rows = stmt
                .query_map([], |row| {
                    let source: i64 = row.get(5)?;
                    Ok((
                        Entry {
                            id: row.get(0)?,
                            project_id: row.get(1)?,
                            description: row.get(2)?,
                            started_at: row.get(3)?,
                            ended_at: row.get(4)?,
                            source: EntrySource::Manual,
                            note: row.get(6)?,
                        },
                        source,
                    ))
                })
                .map_err(|e| sqlite(&self.path, e))?;
            for row in rows {
                let (mut entry, source) = row.map_err(|e| sqlite(&self.path, e))?;
                entry.source = match source {
                    0 => EntrySource::Manual,
                    1 => EntrySource::QuickAdd,
                    2 => EntrySource::External,
                    other => {
                        return Err(StoreError::Invalid {
                            path: self.path.display().to_string(),
                            reason: format!("entry {} has unknown source {other}", entry.id),
                        });
                    }
                };
                entries.push(entry);
            }
        }
        Ok(Store {
            version: STORE_VERSION,
            projects,
            entries,
        })
    }

    /// Replace the whole contents with `store`, in one transaction.
    /// Used by the legacy import and the service's seed write; the
    /// mutation path uses [`apply`](Self::apply) so a tap stays one
    /// small transaction, like the journal line it replaces.
    pub fn save_all(&self, store: &Store, now_ms: i64) -> StoreResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        tx.execute("DELETE FROM entries", [])
            .and_then(|_| tx.execute("DELETE FROM projects", []))
            .map_err(|e| sqlite(&self.path, e))?;
        for project in &store.projects {
            upsert_project(&tx, project, now_ms, &self.device_id)
                .map_err(|e| sqlite(&self.path, e))?;
        }
        for entry in &store.entries {
            upsert_entry(&tx, entry, now_ms, &self.device_id).map_err(|e| sqlite(&self.path, e))?;
        }
        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))
    }

    /// Persist one mutation's diff (§17: persist before acknowledge).
    ///
    /// Upserts stamp `updated_at`/`device_id` (and `created_at` on
    /// insert); removals delete the row and leave a tombstone (§20).
    /// An empty diff writes nothing and returns the current revision.
    pub fn apply(&self, diff: &Journal, now_ms: i64) -> StoreResult<u64> {
        if diff.is_empty() {
            return self.revision();
        }
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        for id in &diff.removed_entries {
            tx.execute("DELETE FROM entries WHERE id = ?1", params![id])
                .map_err(|e| sqlite(&self.path, e))?;
            tombstone(&tx, id, "entry", now_ms, &self.device_id)
                .map_err(|e| sqlite(&self.path, e))?;
        }
        for entry in &diff.entries {
            upsert_entry(&tx, entry, now_ms, &self.device_id).map_err(|e| sqlite(&self.path, e))?;
        }
        for id in &diff.removed_projects {
            tx.execute("DELETE FROM projects WHERE id = ?1", params![id])
                .map_err(|e| sqlite(&self.path, e))?;
            tombstone(&tx, id, "project", now_ms, &self.device_id)
                .map_err(|e| sqlite(&self.path, e))?;
        }
        for project in &diff.projects {
            upsert_project(&tx, project, now_ms, &self.device_id)
                .map_err(|e| sqlite(&self.path, e))?;
        }
        let rev = bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(rev)
    }

    /// Every tombstone, oldest deletion first (§20).
    pub fn tombstones(&self) -> StoreResult<Vec<Tombstone>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, deleted_at, device_id FROM tombstones
                 ORDER BY deleted_at, id",
            )
            .map_err(|e| sqlite(&self.path, e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Tombstone {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    deleted_at: row.get(2)?,
                    device_id: row.get(3)?,
                })
            })
            .map_err(|e| sqlite(&self.path, e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| sqlite(&self.path, e))?);
        }
        Ok(out)
    }
}

pub(crate) fn source_code(source: EntrySource) -> i64 {
    match source {
        EntrySource::Manual => 0,
        EntrySource::QuickAdd => 1,
        EntrySource::External => 2,
    }
}

pub(crate) fn upsert_project(
    conn: &Connection,
    p: &Project,
    now_ms: i64,
    device_id: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO projects(id, name, colour, archived, created_at, updated_at, device_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?5, ?6)
         ON CONFLICT(id) DO UPDATE SET name = excluded.name, colour = excluded.colour,
             archived = excluded.archived, updated_at = excluded.updated_at,
             device_id = excluded.device_id",
        params![
            p.id,
            p.name,
            p.colour.map(|c| c as i64),
            p.archived as i64,
            now_ms,
            device_id
        ],
    )?;
    Ok(())
}

pub(crate) fn upsert_entry(
    conn: &Connection,
    e: &Entry,
    now_ms: i64,
    device_id: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO entries(id, project_id, description, started_at, ended_at, source, note,
             created_at, updated_at, device_id)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?8, ?9)
         ON CONFLICT(id) DO UPDATE SET project_id = excluded.project_id,
             description = excluded.description, started_at = excluded.started_at,
             ended_at = excluded.ended_at, source = excluded.source, note = excluded.note,
             updated_at = excluded.updated_at, device_id = excluded.device_id",
        params![
            e.id,
            e.project_id,
            e.description,
            e.started_at,
            e.ended_at,
            source_code(e.source),
            e.note,
            now_ms,
            device_id
        ],
    )?;
    Ok(())
}

pub(crate) fn tombstone(
    conn: &Connection,
    id: &str,
    kind: &str,
    now_ms: i64,
    device_id: &str,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO tombstones(id, kind, deleted_at, device_id) VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(id, kind) DO UPDATE SET deleted_at = excluded.deleted_at,
             device_id = excluded.device_id",
        params![id, kind, now_ms, device_id],
    )?;
    Ok(())
}
