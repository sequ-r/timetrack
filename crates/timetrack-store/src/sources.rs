/* store/sources.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

use rusqlite::params;
use timetrack_core::{ExternalItem, ExternalKind};

use crate::entries::tombstone;
use crate::sync::{delete_source_rows, is_confirmed_in_entries, mint_id};
use crate::{SqliteStore, StoreError, StoreResult, bump_revision_in, sqlite};

/// A registered external calendar/task source (§19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExternalSource {
    pub id: String,
    /// `ics_file` or `ics_url` (CalDAV kinds join later).
    pub kind: String,
    /// The file path or URL the service fetches, read-only.
    pub locator: String,
    /// The project suggestions from this source land on, if mapped.
    pub project_id: Option<String>,
    pub label: String,
    /// The OS credential store entry holding this source's secret
    /// (#149, schema v4): `Some` exactly when a credential was set.
    /// A reference only — the secret itself lives in the OS store,
    /// never in this database.
    pub cred_ref: Option<String>,
    /// The non-secret login name the credential authenticates as.
    pub cred_username: Option<String>,
}

/// A source's CalDAV sync state (#151): the sync token from the
/// last `sync-collection` REPORT, and/or the collection CTag from the
/// last `PROPFIND`, depending on what the server speaks. Either may be
/// absent; both absent (or no row at all) means "never synced".
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct CaldavSyncState {
    pub sync_token: Option<String>,
    pub ctag: Option<String>,
}

/// One known CalDAV resource with the validators its last fetch left
/// behind: the server ETag when it sends one, always a content hash.
/// The hash is the fallback comparator for servers without ETags.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CaldavResource {
    pub href: String,
    pub etag: Option<String>,
    pub content_hash: Option<String>,
}

/// What reconciling one resource did to its pending suggestions.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct ReconcileCounts {
    pub inserted: usize,
    pub updated: usize,
    pub withdrawn: usize,
}

/// One pending suggestion row as the CalDAV reconcile reads it:
/// the identity, the visible fields, and the resource attribution.
struct PendingRow {
    id: String,
    uid: String,
    kind: String,
    title: String,
    started_at: i64,
    ended_at: i64,
    href: Option<String>,
}

/// A fetched event/task awaiting (or past) the user's decision (§19).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suggestion {
    pub id: String,
    pub source_id: String,
    pub external_uid: String,
    /// `event` or `task`.
    pub kind: String,
    pub title: String,
    pub started_at: i64,
    pub ended_at: i64,
    /// `pending`, `confirmed`, or `dismissed`.
    pub status: String,
    pub entry_id: Option<String>,
}

impl SqliteStore {
    // --- external sources and suggestions (§19) ---

    /// Register an external source, or return the existing one for the
    /// same `(kind, locator)`: adding a calendar twice is one source.
    pub fn add_source(
        &self,
        kind: &str,
        locator: &str,
        project_id: Option<&str>,
        label: &str,
        now_ms: i64,
    ) -> StoreResult<ExternalSource> {
        use rusqlite::OptionalExtension as _;
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let id = uuid::Uuid::new_v4().to_string();
        let inserted = tx
            .execute(
                "INSERT INTO external_sources(id, kind, locator, project_id, label, created_at, updated_at, device_id)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?6, ?7)
                 ON CONFLICT(kind, locator) DO NOTHING",
                params![id, kind, locator, project_id, label, now_ms, self.device_id],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        if inserted > 0 {
            bump_revision_in(&tx, &self.path)?;
        }
        let source = tx
            .query_row(
                "SELECT id, kind, locator, project_id, label, cred_ref, cred_username
                 FROM external_sources WHERE kind = ?1 AND locator = ?2",
                params![kind, locator],
                |row| {
                    Ok(ExternalSource {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                        locator: row.get(2)?,
                        project_id: row.get(3)?,
                        label: row.get(4)?,
                        cred_ref: row.get(5)?,
                        cred_username: row.get(6)?,
                    })
                },
            )
            .optional()
            .map_err(|e| sqlite(&self.path, e))?
            .ok_or_else(|| StoreError::Invalid {
                path: self.path.display().to_string(),
                reason: "source vanished during insert".into(),
            })?;
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(source)
    }

    /// Every registered external source, in registration order.
    pub fn sources(&self) -> StoreResult<Vec<ExternalSource>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT id, kind, locator, project_id, label, cred_ref, cred_username
                 FROM external_sources ORDER BY seq",
            )
            .map_err(|e| sqlite(&self.path, e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(ExternalSource {
                    id: row.get(0)?,
                    kind: row.get(1)?,
                    locator: row.get(2)?,
                    project_id: row.get(3)?,
                    label: row.get(4)?,
                    cred_ref: row.get(5)?,
                    cred_username: row.get(6)?,
                })
            })
            .map_err(|e| sqlite(&self.path, e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| sqlite(&self.path, e))?);
        }
        Ok(out)
    }

    /// One source by id.
    pub fn source(&self, id: &str) -> StoreResult<Option<ExternalSource>> {
        Ok(self.sources()?.into_iter().find(|s| s.id == id))
    }

    /// Record a source's credential reference and login name (#149).
    /// The reference names the OS store entry; the username is
    /// non-secret display data. Neither is the secret, which never
    /// reaches this database. Returns false when the source is unknown.
    pub fn set_source_credential_ref(
        &self,
        id: &str,
        cred_ref: &str,
        username: &str,
    ) -> StoreResult<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let changed = tx
            .execute(
                "UPDATE external_sources SET cred_ref = ?2, cred_username = ?3 WHERE id = ?1",
                params![id, cred_ref, username],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        if changed == 1 {
            bump_revision_in(&tx, &self.path)?;
        }
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(changed == 1)
    }

    /// Forget a source's credential reference (#149). Only the
    /// reference row goes; deleting the secret itself from the OS
    /// store is the service's job, done before this is called.
    /// Returns false when the source is unknown.
    pub fn clear_source_credential_ref(&self, id: &str) -> StoreResult<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let changed = tx
            .execute(
                "UPDATE external_sources SET cred_ref = NULL, cred_username = NULL WHERE id = ?1",
                params![id],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        if changed == 1 {
            bump_revision_in(&tx, &self.path)?;
        }
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(changed == 1)
    }

    /// Rewrite a source's identity, mapping, and label (#153): kind,
    /// locator, project mapping, and label are all replaced wholesale —
    /// the caller (service, then GUI/CLI) sends the full new state, so
    /// there is no keep-vs-clear encoding on this seam.
    ///
    /// Still-pending and decided suggestions are untouched: the items
    /// stay actionable whatever the source is renamed to, and a
    /// dismissal stays a dismissal. Only the CalDAV sync state (#151)
    /// is conditional — a changed kind or locator invalidates the sync
    /// token and resource validators, so those go with the edit (the
    /// next refresh re-fetches whole), while a label/mapping-only edit
    /// keeps them. All in one transaction. Returns `None` when the
    /// source is unknown.
    pub fn update_source(
        &self,
        id: &str,
        kind: &str,
        locator: &str,
        project_id: Option<&str>,
        label: &str,
        now_ms: i64,
    ) -> StoreResult<Option<ExternalSource>> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let old: Option<(String, String)> = tx
            .query_row(
                "SELECT kind, locator FROM external_sources WHERE id = ?1",
                params![id],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .ok();
        let Some((old_kind, old_locator)) = old else {
            return Ok(None);
        };
        tx.execute(
            "UPDATE external_sources
             SET kind = ?2, locator = ?3, project_id = ?4, label = ?5,
                 updated_at = ?6, device_id = ?7
             WHERE id = ?1",
            params![id, kind, locator, project_id, label, now_ms, self.device_id],
        )
        .map_err(|e| sqlite(&self.path, e))?;
        if old_kind != kind || old_locator != locator {
            tx.execute("DELETE FROM caldav_sync WHERE source_id = ?1", params![id])
                .map_err(|e| sqlite(&self.path, e))?;
            tx.execute(
                "DELETE FROM caldav_resources WHERE source_id = ?1",
                params![id],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        }
        let updated: ExternalSource = tx
            .query_row(
                "SELECT id, kind, locator, project_id, label, cred_ref, cred_username
                 FROM external_sources WHERE id = ?1",
                params![id],
                |row| {
                    Ok(ExternalSource {
                        id: row.get(0)?,
                        kind: row.get(1)?,
                        locator: row.get(2)?,
                        project_id: row.get(3)?,
                        label: row.get(4)?,
                        cred_ref: row.get(5)?,
                        cred_username: row.get(6)?,
                    })
                },
            )
            .map_err(|e| sqlite(&self.path, e))?;
        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(Some(updated))
    }

    /// Delete a source (#149, refined by #153, tombstoned in #172): its
    /// still-pending suggestions go with it, in the same transaction.
    /// Decided rows (confirmed/dismissed) stay as history, and confirmed
    /// entries stay — they are real tracked time now, not suggestions. The
    /// CalDAV sync state (#151) goes with the source, so a
    /// re-registered collection starts from a full fetch, not a stale
    /// token. When deleted, writes a `kind="source"` tombstone joining
    /// the same `(deleted_at, device_id)` ordering as entry/project
    /// tombstones. Returns false when the source was already unknown.
    pub fn remove_source(&self, id: &str, now_ms: i64) -> StoreResult<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        delete_source_rows(&tx, id).map_err(|e| sqlite(&self.path, e))?;
        let removed = tx
            .execute("DELETE FROM external_sources WHERE id = ?1", params![id])
            .map_err(|e| sqlite(&self.path, e))?;
        if removed == 1 {
            tombstone(&tx, id, "source", now_ms, &self.device_id)
                .map_err(|e| sqlite(&self.path, e))?;
            bump_revision_in(&tx, &self.path)?;
        }
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(removed == 1)
    }

    /// Store freshly fetched items as pending suggestions. An item
    /// already known (same source, UID, and start) is left exactly as
    /// it was — a dismissed suggestion stays dismissed across fetches.
    /// Returns how many were newly inserted.
    pub fn upsert_suggestions(
        &self,
        source_id: &str,
        items: &[ExternalItem],
        now_ms: i64,
    ) -> StoreResult<usize> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let mut inserted = 0;
        for item in items {
            if is_confirmed_in_entries(&tx, source_id, &item.uid, item.started_at)
                .map_err(|e| sqlite(&self.path, e))?
            {
                continue;
            }
            let id = mint_id(&tx, "sg-").map_err(|e| sqlite(&self.path, e))?;
            let kind = match item.kind {
                ExternalKind::Event => "event",
                ExternalKind::Task => "task",
            };
            inserted += tx
                .execute(
                    "INSERT INTO suggestions(id, source_id, external_uid, kind, title, started_at, ended_at, fetched_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                     ON CONFLICT(source_id, external_uid, started_at) DO NOTHING",
                    params![
                        id,
                        source_id,
                        item.uid,
                        kind,
                        item.title,
                        item.started_at,
                        item.ended_at,
                        now_ms
                    ],
                )
                .map_err(|e| sqlite(&self.path, e))?;
        }
        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(inserted)
    }

    /// Suggestions oldest first; `pending_only` is the ordinary view.
    pub fn suggestions(&self, pending_only: bool) -> StoreResult<Vec<Suggestion>> {
        let conn = self.lock();
        let sql = if pending_only {
            "SELECT id, source_id, external_uid, kind, title, started_at, ended_at, status, entry_id
             FROM suggestions WHERE status = 'pending' ORDER BY started_at, seq"
        } else {
            "SELECT id, source_id, external_uid, kind, title, started_at, ended_at, status, entry_id
             FROM suggestions ORDER BY started_at, seq"
        };
        let mut stmt = conn.prepare(sql).map_err(|e| sqlite(&self.path, e))?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Suggestion {
                    id: row.get(0)?,
                    source_id: row.get(1)?,
                    external_uid: row.get(2)?,
                    kind: row.get(3)?,
                    title: row.get(4)?,
                    started_at: row.get(5)?,
                    ended_at: row.get(6)?,
                    status: row.get(7)?,
                    entry_id: row.get(8)?,
                })
            })
            .map_err(|e| sqlite(&self.path, e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| sqlite(&self.path, e))?);
        }
        Ok(out)
    }

    /// One suggestion by id.
    pub fn suggestion(&self, id: &str) -> StoreResult<Option<Suggestion>> {
        Ok(self.suggestions(false)?.into_iter().find(|s| s.id == id))
    }

    /// Attach the created entry to a confirmed suggestion and stamp the
    /// entry with `(source_id, external_uid, external_started_at)` so sync
    /// carries confirmation attribution across devices (#174). The service
    /// claims the suggestion first, then creates the entry, then links it —
    /// so a racing second confirm can never create a duplicate.
    pub fn link_confirmed_entry(
        &self,
        suggestion_id: &str,
        entry_id: &str,
        source_id: &str,
        external_uid: &str,
        external_started_at: i64,
    ) -> StoreResult<()> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        tx.execute(
            "UPDATE suggestions SET entry_id = ?2 WHERE id = ?1",
            params![suggestion_id, entry_id],
        )
        .map_err(|e| sqlite(&self.path, e))?;
        tx.execute(
            "UPDATE entries
             SET external_source_id = ?2, external_uid = ?3, external_started_at = ?4
             WHERE id = ?1",
            params![entry_id, source_id, external_uid, external_started_at],
        )
        .map_err(|e| sqlite(&self.path, e))?;
        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))
    }

    pub fn decide_suggestion(
        &self,
        id: &str,
        status: &str,
        entry_id: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<bool> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let changed = tx
            .execute(
                "UPDATE suggestions SET status = ?2, entry_id = ?3, decided_at = ?4
                 WHERE id = ?1 AND status = 'pending'",
                params![id, status, entry_id, now_ms],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        if changed == 1 {
            bump_revision_in(&tx, &self.path)?;
        }
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(changed == 1)
    }

    // --- CalDAV incremental sync state (#151, schema v5) ---
    //
    // What a refresh needs to avoid re-downloading an unchanged
    // collection: per-source sync state (the sync token and/or CTag)
    // and per-resource validators (the ETag, or a content hash when the
    // server sends none). Suggestions fetched from CalDAV also carry
    // the resource they came from, so a changed or deleted resource
    // reconciles exactly its own suggestions.

    /// The stored sync state for a source: `None` when it never synced.
    pub fn caldav_sync_state(&self, source_id: &str) -> StoreResult<Option<CaldavSyncState>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare("SELECT sync_token, ctag FROM caldav_sync WHERE source_id = ?1")
            .map_err(|e| sqlite(&self.path, e))?;
        let mut rows = stmt
            .query_map(params![source_id], |row| {
                Ok(CaldavSyncState {
                    sync_token: row.get(0)?,
                    ctag: row.get(1)?,
                })
            })
            .map_err(|e| sqlite(&self.path, e))?;
        match rows.next() {
            Some(row) => Ok(Some(row.map_err(|e| sqlite(&self.path, e))?)),
            None => Ok(None),
        }
    }

    /// Record a source's sync state after a refresh applied its data.
    /// The service calls this last, once every resource reconciliation
    /// and withdrawal is stored: the token/CTag claims "seen it all",
    /// so it must never get ahead of the suggestions it describes.
    pub fn set_caldav_sync_state(
        &self,
        source_id: &str,
        sync_token: Option<&str>,
        ctag: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.lock()
            .execute(
                "INSERT INTO caldav_sync(source_id, sync_token, ctag, updated_at)
                 VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(source_id) DO UPDATE SET sync_token = excluded.sync_token,
                     ctag = excluded.ctag, updated_at = excluded.updated_at",
                params![source_id, sync_token, ctag, now_ms],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        Ok(())
    }

    /// Every known resource of a source with its validators, in href
    /// order. Empty for a source that never synced.
    pub fn caldav_resources(&self, source_id: &str) -> StoreResult<Vec<CaldavResource>> {
        let conn = self.lock();
        let mut stmt = conn
            .prepare(
                "SELECT href, etag, content_hash FROM caldav_resources
                 WHERE source_id = ?1 ORDER BY href",
            )
            .map_err(|e| sqlite(&self.path, e))?;
        let rows = stmt
            .query_map(params![source_id], |row| {
                Ok(CaldavResource {
                    href: row.get(0)?,
                    etag: row.get(1)?,
                    content_hash: row.get(2)?,
                })
            })
            .map_err(|e| sqlite(&self.path, e))?;
        let mut out = Vec::new();
        for row in rows {
            out.push(row.map_err(|e| sqlite(&self.path, e))?);
        }
        Ok(out)
    }

    /// Remember a resource's validators after its body was applied.
    pub fn upsert_caldav_resource(
        &self,
        source_id: &str,
        href: &str,
        etag: Option<&str>,
        content_hash: Option<&str>,
        now_ms: i64,
    ) -> StoreResult<()> {
        self.lock()
            .execute(
                "INSERT INTO caldav_resources(source_id, href, etag, content_hash, seen_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(source_id, href) DO UPDATE SET etag = excluded.etag,
                     content_hash = excluded.content_hash, seen_at = excluded.seen_at",
                params![source_id, href, etag, content_hash, now_ms],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        Ok(())
    }

    /// Reconcile one freshly fetched resource against its pending
    /// suggestions, in one transaction:
    ///
    /// - new occurrences are inserted — unless a decided row already
    ///   holds their identity, which keeps a dismissed suggestion
    ///   dismissed (and a confirmed one confirmed) across re-fetches;
    /// - a still-pending occurrence whose visible fields changed is
    ///   updated in place;
    /// - still-pending suggestions attributed to this resource but no
    ///   longer in it are withdrawn (deleted: they were never decided,
    ///   so no decision history goes with them).
    ///
    /// Confirmed and dismissed rows are never touched, and pending
    /// rows that cannot be attributed to any resource (fetched before
    /// v5, or from a `.ics` file) are never withdrawn — only rows this
    /// resource can prove are its own. Unattributed pending rows that
    /// match a fetched occurrence gain the attribution silently, so one
    /// full refresh after the upgrade converges them.
    pub fn reconcile_caldav_resource(
        &self,
        source_id: &str,
        href: &str,
        items: &[ExternalItem],
        now_ms: i64,
    ) -> StoreResult<ReconcileCounts> {
        use std::collections::HashSet;
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let pending: Vec<PendingRow> = {
            let mut stmt = tx
                .prepare(
                    "SELECT id, external_uid, kind, title, started_at, ended_at, resource_href
                     FROM suggestions WHERE source_id = ?1 AND status = 'pending'",
                )
                .map_err(|e| sqlite(&self.path, e))?;
            let rows = stmt
                .query_map(params![source_id], |row| {
                    Ok(PendingRow {
                        id: row.get(0)?,
                        uid: row.get(1)?,
                        kind: row.get(2)?,
                        title: row.get(3)?,
                        started_at: row.get(4)?,
                        ended_at: row.get(5)?,
                        href: row.get(6)?,
                    })
                })
                .map_err(|e| sqlite(&self.path, e))?;
            rows.collect::<rusqlite::Result<_>>()
                .map_err(|e| sqlite(&self.path, e))?
        };
        let mut counts = ReconcileCounts::default();
        let mut seen: HashSet<(&str, i64)> = HashSet::new();
        for item in items {
            seen.insert((item.uid.as_str(), item.started_at));
            let kind = match item.kind {
                ExternalKind::Event => "event",
                ExternalKind::Task => "task",
            };
            match pending
                .iter()
                .find(|p| p.uid == item.uid && p.started_at == item.started_at)
            {
                Some(row) => {
                    let visible_changed = row.kind != kind
                        || row.title != item.title
                        || row.ended_at != item.ended_at;
                    if visible_changed || row.href.as_deref() != Some(href) {
                        tx.execute(
                            "UPDATE suggestions SET kind = ?2, title = ?3, ended_at = ?4,
                                 fetched_at = ?5, resource_href = ?6 WHERE id = ?1",
                            params![row.id, kind, item.title, item.ended_at, now_ms, href],
                        )
                        .map_err(|e| sqlite(&self.path, e))?;
                        if visible_changed {
                            counts.updated += 1;
                        }
                    }
                }
                None => {
                    if is_confirmed_in_entries(&tx, source_id, &item.uid, item.started_at)
                        .map_err(|e| sqlite(&self.path, e))?
                    {
                        continue;
                    }
                    let id = mint_id(&tx, "sg-").map_err(|e| sqlite(&self.path, e))?;
                    counts.inserted += tx
                        .execute(
                            "INSERT INTO suggestions(id, source_id, external_uid, kind, title,
                                 started_at, ended_at, fetched_at, resource_href)
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
                             ON CONFLICT(source_id, external_uid, started_at) DO NOTHING",
                            params![
                                id,
                                source_id,
                                item.uid,
                                kind,
                                item.title,
                                item.started_at,
                                item.ended_at,
                                now_ms,
                                href
                            ],
                        )
                        .map_err(|e| sqlite(&self.path, e))?;
                }
            }
        }
        for row in &pending {
            if row.href.as_deref() == Some(href)
                && !seen.contains(&(row.uid.as_str(), row.started_at))
            {
                tx.execute("DELETE FROM suggestions WHERE id = ?1", params![row.id])
                    .map_err(|e| sqlite(&self.path, e))?;
                counts.withdrawn += 1;
            }
        }
        bump_revision_in(&tx, &self.path)?;
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(counts)
    }

    /// Withdraw a remotely deleted resource: its still-pending
    /// suggestions go, and its validator row with them. Confirmed and
    /// dismissed rows stay — entries are tracked time now, and a
    /// dismissal must survive the event coming back. Returns how many
    /// pending suggestions were withdrawn.
    pub fn withdraw_caldav_resource(&self, source_id: &str, href: &str) -> StoreResult<usize> {
        let mut conn = self.lock();
        let tx = conn.transaction().map_err(|e| sqlite(&self.path, e))?;
        let withdrawn = tx
            .execute(
                "DELETE FROM suggestions
                 WHERE source_id = ?1 AND resource_href = ?2 AND status = 'pending'",
                params![source_id, href],
            )
            .map_err(|e| sqlite(&self.path, e))?;
        tx.execute(
            "DELETE FROM caldav_resources WHERE source_id = ?1 AND href = ?2",
            params![source_id, href],
        )
        .map_err(|e| sqlite(&self.path, e))?;
        if withdrawn > 0 {
            bump_revision_in(&tx, &self.path)?;
        }
        tx.commit().map_err(|e| sqlite(&self.path, e))?;
        Ok(withdrawn)
    }
}
