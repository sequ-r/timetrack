/* store/sync.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use rusqlite::{Connection, params};
use timetrack_core::{Entry, EntrySource, Project};

use crate::entries::{Tombstone, source_code, tombstone, upsert_entry, upsert_project};
use crate::sources::ExternalSource;
use crate::{SqliteStore, StoreError, StoreResult, bump_revision_in, sqlite};

/// Sync configuration and watermarks persisted in `meta` (#173).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncConfig {
    pub folder: Option<String>,
    pub merged_through: i64,
    pub compacted_through: i64,
    pub last_sync_at: Option<i64>,
    pub last_error: Option<String>,
    pub needs_repair: bool,
}

/// A project row with full sync metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectRow {
    pub project: Project,
    pub created_at: i64,
    pub updated_at: i64,
    pub device_id: String,
}

/// An entry row with full sync metadata and optional external UID carriage (#174).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EntryRow {
    pub entry: Entry,
    pub external_source_id: Option<String>,
    pub external_uid: Option<String>,
    pub external_started_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub device_id: String,
}

/// An external-source row with full sync metadata.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalSourceRow {
    pub source: ExternalSource,
    pub created_at: i64,
    pub updated_at: i64,
    pub device_id: String,
}

/// All syncable local store state read in one snapshot.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncRows {
    pub projects: Vec<ProjectRow>,
    pub entries: Vec<EntryRow>,
    pub sources: Vec<ExternalSourceRow>,
    pub tombstones: Vec<Tombstone>,
}

/// A local losing record recorded by LWW conflict resolution (#173).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncConflictRow {
    pub id: String,
    pub kind: String,
    pub record_id: String,
    pub recorded_at: i64,
    pub loser_updated_at: i64,
    pub loser_device_id: String,
    pub winner_updated_at: i64,
    pub winner_device_id: String,
    pub loser_payload: String,
    pub restored_at: Option<i64>,
}

/// A tracked peer device seen in the sync folder (#173, #175).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SyncPeerRow {
    pub device_id: String,
    pub last_published_at: i64,
    pub last_merged_through: i64,
    pub last_seen_at: i64,
    pub quarantined: bool,
    pub last_warning: Option<String>,
}

/// The payload restored into the store when a conflict loser is re-saved (#173).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoredRecord {
    Project(Project),
    Entry {
        entry: Entry,
        external_source_id: Option<String>,
        external_uid: Option<String>,
        external_started_at: Option<i64>,
    },
    Source {
        id: String,
        kind: String,
        locator: String,
        project_id: Option<String>,
        label: String,
    },
}

/// Transactional write plan produced by a sync merge round (#173, #175).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SyncMergeWrite {
    pub upsert_projects: Vec<ProjectRow>,
    pub delete_projects: Vec<String>,
    pub upsert_entries: Vec<EntryRow>,
    pub delete_entries: Vec<String>,
    pub upsert_sources: Vec<ExternalSourceRow>,
    pub delete_sources: Vec<String>,
    pub upsert_tombstones: Vec<Tombstone>,
    pub delete_tombstones: Vec<(String, String)>,
    pub new_conflicts: Vec<SyncConflictRow>,
    pub upsert_peers: Vec<SyncPeerRow>,
    pub delete_peers: Vec<String>,
    pub merged_through: Option<i64>,
    pub compacted_through: Option<i64>,
    pub last_sync_at: Option<i64>,
    pub last_error: Option<Option<String>>,
    pub needs_repair: Option<bool>,
}

pub(crate) fn is_confirmed_in_entries(
    tx: &Connection,
    source_id: &str,
    external_uid: &str,
    started_at: i64,
) -> rusqlite::Result<bool> {
    use rusqlite::OptionalExtension as _;
    let found: Option<i64> = tx
        .query_row(
            "SELECT 1 FROM entries
             WHERE external_source_id = ?1
               AND external_uid = ?2
               AND COALESCE(external_started_at, started_at) = ?3
             LIMIT 1",
            params![source_id, external_uid, started_at],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub(crate) fn delete_source_rows(tx: &Connection, id: &str) -> rusqlite::Result<()> {
    tx.execute(
        "DELETE FROM suggestions WHERE source_id = ?1 AND status = 'pending'",
        params![id],
    )?;
    tx.execute("DELETE FROM caldav_sync WHERE source_id = ?1", params![id])?;
    tx.execute(
        "DELETE FROM caldav_resources WHERE source_id = ?1",
        params![id],
    )?;
    Ok(())
}

pub(crate) fn mint_id(conn: &Connection, prefix: &str) -> rusqlite::Result<String> {
    let hex: String = conn.query_row("SELECT lower(hex(randomblob(8)))", [], |r| r.get(0))?;
    Ok(format!("{prefix}{hex}"))
}

impl SqliteStore {
    // --- folder sync state, merge persistence, and conflict journal (#173) ---

    /// Current sync configuration and watermarks kept in `meta`.
    pub fn sync_config(&self) -> StoreResult<SyncConfig> {
        let conn = self.lock();
        let parse_i64 = |key: &str| -> StoreResult<Option<i64>> {
            Ok(Self::get_meta_in(&conn, &self.path, key)?.and_then(|v| v.parse::<i64>().ok()))
        };
        Ok(SyncConfig {
            folder: Self::get_meta_in(&conn, &self.path, "sync_folder")?,
            merged_through: parse_i64("sync_merged_through")?.unwrap_or(0),
            compacted_through: parse_i64("sync_compacted_through")?.unwrap_or(0),
            last_sync_at: parse_i64("sync_last_sync_at")?,
            last_error: Self::get_meta_in(&conn, &self.path, "sync_last_error")?,
            needs_repair: Self::get_meta_in(&conn, &self.path, "sync_needs_repair")?.as_deref()
                == Some("1"),
        })
    }

    /// Enable sync against `folder` (clearing any stale error/repair state).
    pub fn set_sync_folder(&self, folder: &str) -> StoreResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        Self::set_meta_in(&tx, &self.path, "sync_folder", folder)?;
        Self::delete_meta_in(&tx, &self.path, "sync_last_error")?;
        Self::delete_meta_in(&tx, &self.path, "sync_needs_repair")?;
        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))
    }

    /// Record or clear `sync_last_error`, `sync_last_sync_at`, or `sync_needs_repair`.
    pub fn record_sync_status(
        &self,
        last_sync_at: Option<i64>,
        last_error: Option<Option<&str>>,
        needs_repair: Option<bool>,
    ) -> StoreResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        if let Some(ts) = last_sync_at {
            Self::set_meta_in(&tx, &self.path, "sync_last_sync_at", &ts.to_string())?;
        }
        if let Some(err_opt) = last_error {
            match err_opt {
                Some(msg) => Self::set_meta_in(&tx, &self.path, "sync_last_error", msg)?,
                None => Self::delete_meta_in(&tx, &self.path, "sync_last_error")?,
            }
        }
        if let Some(flag) = needs_repair {
            if flag {
                Self::set_meta_in(&tx, &self.path, "sync_needs_repair", "1")?;
            } else {
                Self::delete_meta_in(&tx, &self.path, "sync_needs_repair")?;
            }
        }
        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))
    }

    /// Unpair sync configuration and peer table without touching local
    /// entries, projects, sources, tombstones, or the conflict journal.
    pub fn clear_sync_config(&self) -> StoreResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        for key in [
            "sync_folder",
            "sync_merged_through",
            "sync_compacted_through",
            "sync_last_sync_at",
            "sync_last_error",
            "sync_needs_repair",
        ] {
            Self::delete_meta_in(&tx, &self.path, key)?;
        }
        tx.execute("DELETE FROM sync_peers", [])
            .map_err(|e| sqlite(&self.path, e))?;
        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))
    }

    /// Read all syncable rows (projects, entries, sources, tombstones)
    /// with their full `(created_at, updated_at, device_id)` metadata.
    pub fn load_sync_rows(&self) -> StoreResult<SyncRows> {
        let conn = self.lock();
        let mut projects = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT id, name, colour, archived, created_at, updated_at, device_id
                     FROM projects ORDER BY seq",
                )
                .map_err(|e| sqlite(&self.path, e))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(ProjectRow {
                        project: Project {
                            id: row.get(0)?,
                            name: row.get(1)?,
                            colour: row.get::<_, Option<i64>>(2)?.map(|c| c as u32),
                            archived: row.get::<_, i64>(3)? != 0,
                        },
                        created_at: row.get(4)?,
                        updated_at: row.get(5)?,
                        device_id: row.get(6)?,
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
                    "SELECT id, project_id, description, started_at, ended_at, source, note,
                            external_source_id, external_uid, external_started_at,
                            created_at, updated_at, device_id
                     FROM entries ORDER BY seq",
                )
                .map_err(|e| sqlite(&self.path, e))?;
            let rows = stmt
                .query_map([], |row| {
                    let source_code: i64 = row.get(5)?;
                    Ok((
                        EntryRow {
                            entry: Entry {
                                id: row.get(0)?,
                                project_id: row.get(1)?,
                                description: row.get(2)?,
                                started_at: row.get(3)?,
                                ended_at: row.get(4)?,
                                source: EntrySource::Manual,
                                note: row.get(6)?,
                            },
                            external_source_id: row.get(7)?,
                            external_uid: row.get(8)?,
                            external_started_at: row.get(9)?,
                            created_at: row.get(10)?,
                            updated_at: row.get(11)?,
                            device_id: row.get(12)?,
                        },
                        source_code,
                    ))
                })
                .map_err(|e| sqlite(&self.path, e))?;
            for row in rows {
                let (mut er, code) = row.map_err(|e| sqlite(&self.path, e))?;
                er.entry.source = match code {
                    0 => EntrySource::Manual,
                    1 => EntrySource::QuickAdd,
                    2 => EntrySource::External,
                    other => {
                        return Err(StoreError::Invalid {
                            path: self.path.display().to_string(),
                            reason: format!("entry {} has unknown source {other}", er.entry.id),
                        });
                    }
                };
                entries.push(er);
            }
        }
        let mut sources = Vec::new();
        {
            let mut stmt = conn
                .prepare(
                    "SELECT id, kind, locator, project_id, label, cred_ref, cred_username,
                            created_at, updated_at, device_id
                     FROM external_sources ORDER BY seq",
                )
                .map_err(|e| sqlite(&self.path, e))?;
            let rows = stmt
                .query_map([], |row| {
                    Ok(ExternalSourceRow {
                        source: ExternalSource {
                            id: row.get(0)?,
                            kind: row.get(1)?,
                            locator: row.get(2)?,
                            project_id: row.get(3)?,
                            label: row.get(4)?,
                            cred_ref: row.get(5)?,
                            cred_username: row.get(6)?,
                        },
                        created_at: row.get(7)?,
                        updated_at: row.get(8)?,
                        device_id: row.get(9)?,
                    })
                })
                .map_err(|e| sqlite(&self.path, e))?;
            for row in rows {
                sources.push(row.map_err(|e| sqlite(&self.path, e))?);
            }
        }
        drop(conn);
        let tombstones = self.tombstones()?;
        Ok(SyncRows {
            projects,
            entries,
            sources,
            tombstones,
        })
    }

    /// Apply an entire sync merge atomically in a single SQLite transaction.
    /// Returns any local OS credential references (`cred_ref`) belonging to
    /// deleted sources so the service can purge them best-effort off-lock.
    pub fn apply_sync_merge(&self, write: &SyncMergeWrite) -> StoreResult<Vec<String>> {
        use rusqlite::OptionalExtension;
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let mut purged_cred_refs = Vec::new();

        for id in &write.delete_sources {
            let cred_ref: Option<String> = tx
                .query_row(
                    "SELECT cred_ref FROM external_sources WHERE id = ?1",
                    params![id],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|e| sqlite(&self.path, e))?
                .flatten();
            if let Some(reference) = cred_ref {
                purged_cred_refs.push(reference);
            }
            delete_source_rows(&tx, id).map_err(|e| sqlite(&self.path, e))?;
            tx.execute("DELETE FROM external_sources WHERE id = ?1", params![id])
                .map_err(|e| sqlite(&self.path, e))?;
        }
        for id in &write.delete_entries {
            tx.execute("DELETE FROM entries WHERE id = ?1", params![id])
                .map_err(|e| sqlite(&self.path, e))?;
        }
        for id in &write.delete_projects {
            tx.execute("DELETE FROM projects WHERE id = ?1", params![id])
                .map_err(|e| sqlite(&self.path, e))?;
        }

        for pr in &write.upsert_projects {
            tx.execute(
                "INSERT INTO projects(id, name, colour, archived, created_at, updated_at, device_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
                 ON CONFLICT(id) DO UPDATE SET name = excluded.name, colour = excluded.colour,
                     archived = excluded.archived,
                     created_at = CASE WHEN projects.created_at > 0 AND projects.created_at < excluded.created_at THEN projects.created_at ELSE excluded.created_at END,
                     updated_at = excluded.updated_at, device_id = excluded.device_id",
                params![
                    pr.project.id,
                    pr.project.name,
                    pr.project.colour.map(|c| c as i64),
                    pr.project.archived as i64,
                    pr.created_at,
                    pr.updated_at,
                    pr.device_id
                ],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        }

        for er in &write.upsert_entries {
            tx.execute(
                "INSERT INTO entries(id, project_id, description, started_at, ended_at, source, note,
                     external_source_id, external_uid, external_started_at,
                     created_at, updated_at, device_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
                 ON CONFLICT(id) DO UPDATE SET project_id = excluded.project_id,
                     description = excluded.description, started_at = excluded.started_at,
                     ended_at = excluded.ended_at, source = excluded.source, note = excluded.note,
                     external_source_id = excluded.external_source_id,
                     external_uid = excluded.external_uid,
                     external_started_at = excluded.external_started_at,
                     created_at = CASE WHEN entries.created_at > 0 AND entries.created_at < excluded.created_at THEN entries.created_at ELSE excluded.created_at END,
                     updated_at = excluded.updated_at, device_id = excluded.device_id",
                params![
                    er.entry.id,
                    er.entry.project_id,
                    er.entry.description,
                    er.entry.started_at,
                    er.entry.ended_at,
                    source_code(er.entry.source),
                    er.entry.note,
                    er.external_source_id,
                    er.external_uid,
                    er.external_started_at,
                    er.created_at,
                    er.updated_at,
                    er.device_id
                ],
            )
            .map_err(|e| sqlite(&self.path, e))?;
            if let (Some(src_id), Some(uid)) = (&er.external_source_id, &er.external_uid) {
                let match_started = er.external_started_at.unwrap_or(er.entry.started_at);
                tx.execute(
                    "UPDATE suggestions SET status = 'confirmed', entry_id = ?1, decided_at = ?2
                     WHERE source_id = ?3 AND external_uid = ?4 AND started_at = ?5 AND status = 'pending'",
                    params![er.entry.id, er.updated_at, src_id, uid, match_started],
                )
                .map_err(|e| sqlite(&self.path, e))?;
            }
        }

        // Park any existing source whose `(kind, locator)` is changing in
        // this batch so a two-source swap cannot trip `UNIQUE(kind, locator)`
        // mid-loop; clear its CalDAV cache while we still see the old key.
        for sr in &write.upsert_sources {
            let prev: Option<(String, String)> = tx
                .query_row(
                    "SELECT kind, locator FROM external_sources WHERE id = ?1",
                    params![sr.source.id],
                    |row| Ok((row.get(0)?, row.get(1)?)),
                )
                .optional()
                .map_err(|e| sqlite(&self.path, e))?;
            if let Some((old_kind, old_locator)) = prev
                && (old_kind != sr.source.kind || old_locator != sr.source.locator)
            {
                tx.execute(
                    "DELETE FROM caldav_sync WHERE source_id = ?1",
                    params![sr.source.id],
                )
                .map_err(|e| sqlite(&self.path, e))?;
                tx.execute(
                    "DELETE FROM caldav_resources WHERE source_id = ?1",
                    params![sr.source.id],
                )
                .map_err(|e| sqlite(&self.path, e))?;
                let swap_locator = format!("__timetrack_sync_swap_{}", sr.source.id);
                tx.execute(
                    "UPDATE external_sources SET locator = ?1 WHERE id = ?2",
                    params![swap_locator, sr.source.id],
                )
                .map_err(|e| sqlite(&self.path, e))?;
            }
        }

        for sr in &write.upsert_sources {
            // Note: `cred_ref` and `cred_username` are deliberately omitted
            // from the upsert so local OS credential pointers never overwrite
            // or travel across devices.
            tx.execute(
                "INSERT INTO external_sources(id, kind, locator, project_id, label,
                     created_at, updated_at, device_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                 ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, locator = excluded.locator,
                     project_id = excluded.project_id, label = excluded.label,
                     created_at = CASE WHEN external_sources.created_at > 0 AND external_sources.created_at < excluded.created_at THEN external_sources.created_at ELSE excluded.created_at END,
                     updated_at = excluded.updated_at, device_id = excluded.device_id",
                params![
                    sr.source.id,
                    sr.source.kind,
                    sr.source.locator,
                    sr.source.project_id,
                    sr.source.label,
                    sr.created_at,
                    sr.updated_at,
                    sr.device_id
                ],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        }

        for t in &write.upsert_tombstones {
            tombstone(&tx, &t.id, &t.kind, t.deleted_at, &t.device_id)
                .map_err(|e| sqlite(&self.path, e))?;
        }
        for (id, kind) in &write.delete_tombstones {
            tx.execute(
                "DELETE FROM tombstones WHERE id = ?1 AND kind = ?2",
                params![id, kind],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        }

        for c in &write.new_conflicts {
            tx.execute(
                "INSERT INTO sync_conflicts(id, kind, record_id, recorded_at,
                     loser_updated_at, loser_device_id, winner_updated_at,
                     winner_device_id, loser_payload, restored_at)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)
                 ON CONFLICT(kind, record_id, loser_updated_at, loser_device_id) DO NOTHING",
                params![
                    c.id,
                    c.kind,
                    c.record_id,
                    c.recorded_at,
                    c.loser_updated_at,
                    c.loser_device_id,
                    c.winner_updated_at,
                    c.winner_device_id,
                    c.loser_payload,
                    c.restored_at
                ],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        }

        for p in &write.upsert_peers {
            tx.execute(
                "INSERT INTO sync_peers(device_id, last_published_at, last_merged_through,
                     last_seen_at, quarantined, last_warning)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(device_id) DO UPDATE SET last_published_at = excluded.last_published_at,
                     last_merged_through = excluded.last_merged_through,
                     last_seen_at = excluded.last_seen_at,
                     quarantined = excluded.quarantined,
                     last_warning = excluded.last_warning",
                params![
                    p.device_id,
                    p.last_published_at,
                    p.last_merged_through,
                    p.last_seen_at,
                    p.quarantined as i64,
                    p.last_warning
                ],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        }
        for device_id in &write.delete_peers {
            tx.execute(
                "DELETE FROM sync_peers WHERE device_id = ?1",
                params![device_id],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        }

        if let Some(mt) = write.merged_through {
            Self::set_meta_in(&tx, &self.path, "sync_merged_through", &mt.to_string())?;
        }
        if let Some(ct) = write.compacted_through {
            Self::set_meta_in(&tx, &self.path, "sync_compacted_through", &ct.to_string())?;
        }
        if let Some(ts) = write.last_sync_at {
            Self::set_meta_in(&tx, &self.path, "sync_last_sync_at", &ts.to_string())?;
        }
        if let Some(ref err_opt) = write.last_error {
            match err_opt {
                Some(msg) => Self::set_meta_in(&tx, &self.path, "sync_last_error", msg)?,
                None => Self::delete_meta_in(&tx, &self.path, "sync_last_error")?,
            }
        }
        if let Some(flag) = write.needs_repair {
            if flag {
                Self::set_meta_in(&tx, &self.path, "sync_needs_repair", "1")?;
            } else {
                Self::delete_meta_in(&tx, &self.path, "sync_needs_repair")?;
            }
        }

        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(purged_cred_refs)
    }

    /// Every conflict journal row, newest recorded first.
    pub fn sync_conflicts(&self, include_restored: bool) -> StoreResult<Vec<SyncConflictRow>> {
        let conn = self.lock();
        let sql = if include_restored {
            "SELECT id, kind, record_id, recorded_at, loser_updated_at, loser_device_id,
                    winner_updated_at, winner_device_id, loser_payload, restored_at
             FROM sync_conflicts ORDER BY recorded_at DESC, id"
        } else {
            "SELECT id, kind, record_id, recorded_at, loser_updated_at, loser_device_id,
                    winner_updated_at, winner_device_id, loser_payload, restored_at
             FROM sync_conflicts WHERE restored_at IS NULL ORDER BY recorded_at DESC, id"
        };
        let mut stmt = conn.prepare(sql).map_err(|e| sqlite(&self.path, e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SyncConflictRow {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    record_id: row.get(2)?,
                    recorded_at: row.get(3)?,
                    loser_updated_at: row.get(4)?,
                    loser_device_id: row.get(5)?,
                    winner_updated_at: row.get(6)?,
                    winner_device_id: row.get(7)?,
                    loser_payload: row.get(8)?,
                    restored_at: row.get(9)?,
                })
            })
            .map_err(|e| sqlite(&self.path, e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| sqlite(&self.path, e))?);
        }
        Ok(out)
    }

    /// Re-save a losing record from the conflict journal with fresh
    /// `(updated_at = now_ms, device_id = self.device_id)` so it wins the
    /// next merge, remove any superseded local tombstone, and mark the
    /// journal entry restored.
    pub fn restore_sync_conflict(
        &self,
        conflict_id: &str,
        now_ms: i64,
        restored: &RestoredRecord,
    ) -> StoreResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let (kind, record_id): (String, String) = tx
            .query_row(
                "SELECT kind, record_id FROM sync_conflicts
                 WHERE id = ?1 AND restored_at IS NULL",
                params![conflict_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .map_err(|e| sqlite(&self.path, e))?;
        match restored {
            RestoredRecord::Project(p) => {
                upsert_project(&tx, p, now_ms, &self.device_id)
                    .map_err(|e| sqlite(&self.path, e))?;
            }
            RestoredRecord::Entry {
                entry,
                external_source_id,
                external_uid,
                external_started_at,
            } => {
                upsert_entry(&tx, entry, now_ms, &self.device_id)
                    .map_err(|e| sqlite(&self.path, e))?;
                if external_source_id.is_some()
                    || external_uid.is_some()
                    || external_started_at.is_some()
                {
                    tx.execute(
                        "UPDATE entries
                         SET external_source_id = ?2, external_uid = ?3, external_started_at = ?4
                         WHERE id = ?1",
                        params![
                            entry.id,
                            external_source_id,
                            external_uid,
                            external_started_at
                        ],
                    )
                    .map_err(|e| sqlite(&self.path, e))?;
                }
            }
            RestoredRecord::Source {
                id,
                kind: src_kind,
                locator,
                project_id,
                label,
            } => {
                tx.execute(
                    "INSERT INTO external_sources(id, kind, locator, project_id, label,
                         created_at, updated_at, device_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)
                     ON CONFLICT(id) DO UPDATE SET kind = excluded.kind, locator = excluded.locator,
                         project_id = excluded.project_id, label = excluded.label,
                         updated_at = excluded.updated_at, device_id = excluded.device_id",
                    params![
                        id,
                        src_kind,
                        locator,
                        project_id,
                        label,
                        now_ms,
                        self.device_id
                    ],
                )
                .map_err(|e| sqlite(&self.path, e))?;
            }
        }
        tx.execute(
            "DELETE FROM tombstones WHERE id = ?1 AND kind = ?2 AND deleted_at < ?3",
            params![record_id, kind, now_ms],
        )
        .map_err(|e| sqlite(&self.path, e))?;
        tx.execute(
            "UPDATE sync_conflicts SET restored_at = ?2 WHERE id = ?1",
            params![conflict_id, now_ms],
        )
        .map_err(|e| sqlite(&self.path, e))?;
        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))
    }

    /// Tracked peer devices in `sync_peers`, ordered by `device_id`.
    pub fn sync_peers(&self) -> StoreResult<Vec<SyncPeerRow>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT device_id, last_published_at, last_merged_through,
                        last_seen_at, quarantined, last_warning
                 FROM sync_peers ORDER BY device_id",
            )
            .map_err(|e| sqlite(&self.path, e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(SyncPeerRow {
                    device_id: row.get(0)?,
                    last_published_at: row.get(1)?,
                    last_merged_through: row.get(2)?,
                    last_seen_at: row.get(3)?,
                    quarantined: row.get::<_, i64>(4)? != 0,
                    last_warning: row.get(5)?,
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
