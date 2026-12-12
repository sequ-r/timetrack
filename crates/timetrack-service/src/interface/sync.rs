/* service/interface/sync.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Folder sync orchestration and conflict resolution (#173, ADR 0020).

use timetrack_proto::{self as protocol, ServiceError};
use timetrack_store::SqliteStore;

use super::{EntryService, lock};

impl EntryService {
    fn sync_status_with_has_key(
        &self,
        has_key: bool,
    ) -> Result<protocol::SyncStatusView, ServiceError> {
        let g = lock(&self.inner);
        let cfg = g
            .store
            .sync_config()
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        let now = g.now_ms();
        let unresolved_conflicts = g
            .store
            .sync_conflicts(false)
            .map_err(|e| ServiceError::Storage(e.to_string()))?
            .len();
        let peers = g
            .store
            .sync_peers()
            .map_err(|e| ServiceError::Storage(e.to_string()))?
            .into_iter()
            .map(|p| peer_to_view(p, now))
            .collect();
        Ok(protocol::SyncStatusView {
            enabled: cfg.folder.is_some(),
            device_id: g.store.device_id().to_string(),
            folder: cfg.folder,
            has_key,
            merged_through: cfg.merged_through,
            compacted_through: cfg.compacted_through,
            last_sync_at: cfg.last_sync_at,
            last_error: cfg.last_error,
            needs_repair: cfg.needs_repair,
            unresolved_conflicts,
            peers,
        })
    }

    pub fn sync_status(&self) -> Result<protocol::SyncStatusView, ServiceError> {
        let credentials = lock(&self.inner).credentials.clone();
        let has_key = matches!(credentials.get(crate::sync::key::SYNC_KEY_REF), Ok(Some(_)));
        self.sync_status_with_has_key(has_key)
    }

    pub fn sync_enable(
        &self,
        folder: &str,
        pairing_code: Option<&str>,
    ) -> Result<protocol::SyncEnableResult, ServiceError> {
        let trimmed = folder.trim();
        if trimmed.is_empty() {
            return Err(ServiceError::Other(
                "sync folder path must not be empty".into(),
            ));
        }
        let _sync_guard = self.lock_sync();
        let (credentials, device_id) = {
            let g = lock(&self.inner);
            let cfg = g
                .store
                .sync_config()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            if cfg.folder.is_some() {
                return Err(ServiceError::Other(
                    "sync is already enabled; run `timetrack sync unpair` first".into(),
                ));
            }
            (g.credentials.clone(), g.store.device_id().to_string())
        };

        let ensured = crate::sync::folder::ensure_sync_folder(std::path::Path::new(trimmed))
            .map_err(|e| ServiceError::Other(e.to_string()))?;
        let folder_str = ensured
            .canonicalize()
            .unwrap_or(ensured)
            .to_string_lossy()
            .into_owned();

        let (key, created_code) = match pairing_code {
            Some(code) => {
                let parsed = crate::sync::key::SyncKey::from_pairing_code(code)
                    .map_err(|e| ServiceError::Other(e.to_string()))?;
                crate::sync::key::store_sync_key(&*credentials, &parsed)
                    .map_err(|e| ServiceError::Other(e.to_string()))?;
                (parsed, None)
            }
            None => {
                let key = crate::sync::key::generate_and_store_sync_key(&*credentials)
                    .map_err(|e| ServiceError::Other(e.to_string()))?;
                let code = key.to_pairing_code().to_string();
                (key, Some(code))
            }
        };

        let read = match crate::sync::folder::read_peer_envelopes(
            std::path::Path::new(&folder_str),
            &device_id,
            &key,
        ) {
            Ok(res) => res,
            Err(e) => {
                let _ = crate::sync::key::delete_sync_key(&*credentials);
                return Err(ServiceError::Other(e.to_string()));
            }
        };

        if pairing_code.is_some()
            && read.total_peer_files > 0
            && read.envelopes.is_empty()
            && read.decrypt_failed_count == read.total_peer_files
        {
            let _ = crate::sync::key::delete_sync_key(&*credentials);
            return Err(ServiceError::Other(
                "could not decrypt any peer envelope in sync folder: check the pairing code and try again"
                    .into(),
            ));
        }

        let (mut outcome, envelope, purged_creds, seed_dropped) = {
            let mut g = lock(&self.inner);
            g.store
                .set_sync_folder(&folder_str)
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let rows = g
                .store
                .load_sync_rows()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let cfg = g
                .store
                .sync_config()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let prev_peers = g
                .store
                .sync_peers()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let now = g.now_ms();

            let mut rows_for_merge = rows.clone();
            let mut dropped_seed: Option<String> = None;
            if pairing_code.is_some()
                && read.envelopes.iter().any(|e| !e.projects.is_empty())
                && is_untouched_seed(&rows_for_merge)
            {
                dropped_seed = Some(rows_for_merge.projects[0].project.id.clone());
                rows_for_merge.projects.clear();
            }

            let mut outcome = crate::sync::merge::merge_snapshots(
                &device_id,
                &rows_for_merge,
                &cfg,
                &prev_peers,
                &read.envelopes,
                &read.warnings,
                now,
                false,
            );
            if let Some(ref seed_id) = dropped_seed
                && !outcome
                    .write
                    .upsert_projects
                    .iter()
                    .any(|p| &p.project.id == seed_id)
                && !outcome.write.delete_projects.contains(seed_id)
            {
                outcome.write.delete_projects.push(seed_id.clone());
            }

            let purged_creds = g
                .store
                .apply_sync_merge(&outcome.write)
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let fresh_data = g
                .store
                .load()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            g.data = fresh_data;
            let post_rows = g
                .store
                .load_sync_rows()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let post_cfg = g
                .store
                .sync_config()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let pub_ts = publish_timestamp(&device_id, &post_rows, now);
            let env = crate::sync::merge::build_envelope(&device_id, &post_rows, &post_cfg, pub_ts);
            (outcome, env, purged_creds, dropped_seed.is_some())
        };

        for cred_ref in purged_creds {
            let _ = credentials.delete(&cred_ref);
        }

        if let Err(err) = crate::sync::folder::publish_envelope(
            std::path::Path::new(&folder_str),
            &envelope,
            &key,
        ) {
            let _ = lock(&self.inner).store.clear_sync_config();
            let _ = crate::sync::key::delete_sync_key(&*credentials);
            return Err(ServiceError::Other(err.to_string()));
        }

        if outcome.applied_changes > 0 || outcome.new_conflicts > 0 || seed_dropped {
            self.notify_current_revision();
        }
        let status = self.sync_status_with_has_key(true)?;
        Ok(protocol::SyncEnableResult {
            status,
            pairing_code: created_code,
            warnings: std::mem::take(&mut outcome.warnings),
        })
    }

    pub fn sync_now(&self) -> Result<protocol::SyncNowView, ServiceError> {
        self.sync_round(false)
    }

    /// Recover a departed or pre-compaction device (#175, ADR 0020): drop any
    /// stale device file, pull-merge against active peers preserving local-only
    /// writes made since departure, and re-publish a fresh envelope.
    pub fn sync_repair(&self) -> Result<protocol::SyncNowView, ServiceError> {
        self.sync_round(true)
    }

    fn sync_round(&self, repair_mode: bool) -> Result<protocol::SyncNowView, ServiceError> {
        let _sync_guard = self.lock_sync();
        let (folder_str, credentials, device_id) = {
            let g = lock(&self.inner);
            let cfg = g
                .store
                .sync_config()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let Some(folder) = cfg.folder else {
                return Err(ServiceError::Other(
                    "sync is not enabled; run `timetrack sync enable <folder>` first".into(),
                ));
            };
            (
                folder,
                g.credentials.clone(),
                g.store.device_id().to_string(),
            )
        };

        let key = match crate::sync::key::load_sync_key(&*credentials) {
            Ok(Some(k)) => k,
            Ok(None) => {
                let msg =
                    "sync key is missing from the OS credential store; unpair and re-pair this device"
                        .to_string();
                let _ = lock(&self.inner)
                    .store
                    .record_sync_status(None, Some(Some(&msg)), None);
                return Err(ServiceError::Other(msg));
            }
            Err(e) => {
                let msg = e.to_string();
                let _ = lock(&self.inner)
                    .store
                    .record_sync_status(None, Some(Some(&msg)), None);
                return Err(ServiceError::Other(msg));
            }
        };

        if repair_mode
            && let Err(e) = crate::sync::folder::delete_device_file(
                std::path::Path::new(&folder_str),
                &device_id,
            )
        {
            let msg = e.to_string();
            let _ = lock(&self.inner)
                .store
                .record_sync_status(None, Some(Some(&msg)), None);
            return Err(ServiceError::Other(msg));
        }

        let read = match crate::sync::folder::read_peer_envelopes(
            std::path::Path::new(&folder_str),
            &device_id,
            &key,
        ) {
            Ok(res) => res,
            Err(e) => {
                let msg = e.to_string();
                let _ = lock(&self.inner)
                    .store
                    .record_sync_status(None, Some(Some(&msg)), None);
                return Err(ServiceError::Other(msg));
            }
        };

        let (outcome, envelope, purged_creds) = {
            let mut g = lock(&self.inner);
            let rows = g
                .store
                .load_sync_rows()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let cfg = g
                .store
                .sync_config()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let prev_peers = g
                .store
                .sync_peers()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let now = g.now_ms();
            let outcome = crate::sync::merge::merge_snapshots(
                &device_id,
                &rows,
                &cfg,
                &prev_peers,
                &read.envelopes,
                &read.warnings,
                now,
                repair_mode,
            );
            let purged_creds = g
                .store
                .apply_sync_merge(&outcome.write)
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let fresh_data = g
                .store
                .load()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            g.data = fresh_data;
            let env = if outcome.should_publish {
                let post_rows = g
                    .store
                    .load_sync_rows()
                    .map_err(|e| ServiceError::Storage(e.to_string()))?;
                let post_cfg = g
                    .store
                    .sync_config()
                    .map_err(|e| ServiceError::Storage(e.to_string()))?;
                let pub_ts = publish_timestamp(&device_id, &post_rows, now);
                Some(crate::sync::merge::build_envelope(
                    &device_id, &post_rows, &post_cfg, pub_ts,
                ))
            } else {
                None
            };
            (outcome, env, purged_creds)
        };

        for cred_ref in purged_creds {
            let _ = credentials.delete(&cred_ref);
        }

        if let Some(ref env) = envelope
            && let Err(err) =
                crate::sync::folder::publish_envelope(std::path::Path::new(&folder_str), env, &key)
        {
            let msg = err.to_string();
            let _ = lock(&self.inner)
                .store
                .record_sync_status(None, Some(Some(&msg)), None);
            if outcome.applied_changes > 0 || outcome.new_conflicts > 0 {
                self.notify_current_revision();
            }
            return Err(ServiceError::Other(msg));
        }

        if outcome.applied_changes > 0 || outcome.new_conflicts > 0 {
            self.notify_current_revision();
        }
        let status = self.sync_status_with_has_key(true)?;
        Ok(protocol::SyncNowView {
            status,
            peers_read: outcome.peers_read,
            applied_changes: outcome.applied_changes,
            new_conflicts: outcome.new_conflicts,
            compacted_tombstones: outcome.compacted_tombstones,
            warnings: outcome.warnings,
        })
    }

    /// Run a best-effort sync round when sync is enabled; never panics or propagates.
    pub fn sync_now_best_effort(&self) {
        let enabled = lock(&self.inner)
            .store
            .sync_config()
            .map(|c| c.folder.is_some())
            .unwrap_or(false);
        if !enabled {
            return;
        }
        if let Err(err) = self.sync_now() {
            eprintln!("timetrack-service: background sync failed: {err}");
        }
    }

    pub fn sync_unpair(&self, delete_file: bool) -> Result<(), ServiceError> {
        let _sync_guard = self.lock_sync();
        let (folder_opt, credentials, device_id) = {
            let g = lock(&self.inner);
            let cfg = g
                .store
                .sync_config()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            (
                cfg.folder,
                g.credentials.clone(),
                g.store.device_id().to_string(),
            )
        };
        if delete_file
            && let Some(ref folder) = folder_opt
            && let Err(err) =
                crate::sync::folder::delete_device_file(std::path::Path::new(folder), &device_id)
        {
            return Err(ServiceError::Other(err.to_string()));
        }
        lock(&self.inner)
            .store
            .clear_sync_config()
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        let _ = crate::sync::key::delete_sync_key(&*credentials);
        self.notify_current_revision();
        Ok(())
    }

    pub fn sync_show_code(&self) -> Result<String, ServiceError> {
        let credentials = {
            let g = lock(&self.inner);
            let cfg = g
                .store
                .sync_config()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            if cfg.folder.is_none() {
                return Err(ServiceError::Other(
                    "sync is not enabled; run `timetrack sync enable <folder>` first".into(),
                ));
            }
            g.credentials.clone()
        };
        let key = crate::sync::key::load_sync_key(&*credentials)
            .map_err(|e| ServiceError::Other(e.to_string()))?
            .ok_or_else(|| {
                ServiceError::Other(
                    "sync key is missing from the OS credential store; unpair and re-pair this device"
                        .into(),
                )
            })?;
        Ok(key.to_pairing_code().to_string())
    }

    pub fn sync_rotate_key(&self) -> Result<String, ServiceError> {
        let _sync_guard = self.lock_sync();
        let (folder_str, credentials, device_id) = {
            let g = lock(&self.inner);
            let cfg = g
                .store
                .sync_config()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let Some(folder) = cfg.folder else {
                return Err(ServiceError::Other(
                    "sync is not enabled; run `timetrack sync enable <folder>` first".into(),
                ));
            };
            (
                folder,
                g.credentials.clone(),
                g.store.device_id().to_string(),
            )
        };
        let new_key = crate::sync::key::rotate_sync_key(&*credentials)
            .map_err(|e| ServiceError::Other(e.to_string()))?;
        let code = new_key.to_pairing_code().to_string();
        let (envelope, peer_ids) = {
            let g = lock(&self.inner);
            let rows = g
                .store
                .load_sync_rows()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let peer_ids: Vec<String> = g
                .store
                .sync_peers()
                .map_err(|e| ServiceError::Storage(e.to_string()))?
                .into_iter()
                .map(|p| p.device_id)
                .collect();
            let now = g.now_ms();
            let clear_write = timetrack_store::SyncMergeWrite {
                delete_peers: peer_ids.clone(),
                last_sync_at: Some(now),
                last_error: Some(None),
                ..Default::default()
            };
            g.store
                .apply_sync_merge(&clear_write)
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let fresh_cfg = g
                .store
                .sync_config()
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            let env = crate::sync::merge::build_envelope(&device_id, &rows, &fresh_cfg, now);
            (env, peer_ids)
        };
        let _ = peer_ids;
        crate::sync::folder::publish_envelope(
            std::path::Path::new(&folder_str),
            &envelope,
            &new_key,
        )
        .map_err(|e| ServiceError::Other(e.to_string()))?;
        self.notify_current_revision();
        Ok(code)
    }

    pub fn sync_conflicts(
        &self,
        include_restored: bool,
    ) -> Result<Vec<protocol::SyncConflictView>, ServiceError> {
        let g = lock(&self.inner);
        let rows = g
            .store
            .sync_conflicts(include_restored)
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        Ok(rows
            .into_iter()
            .map(|c| protocol::SyncConflictView {
                summary: crate::sync::merge::summarize_conflict_payload(&c.loser_payload),
                id: c.id,
                kind: c.kind,
                record_id: c.record_id,
                recorded_at: c.recorded_at,
                loser_updated_at: c.loser_updated_at,
                loser_device_id: c.loser_device_id,
                winner_updated_at: c.winner_updated_at,
                winner_device_id: c.winner_device_id,
                restored_at: c.restored_at,
            })
            .collect())
    }

    pub fn sync_restore_conflict(&self, id: &str) -> Result<(), ServiceError> {
        let mut g = lock(&self.inner);
        let unresolved = g
            .store
            .sync_conflicts(false)
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        let conflict = resolve_conflict_id_prefix(&g.store, &unresolved, id)?;
        let payload = crate::sync::merge::ConflictPayload::from_json(&conflict.loser_payload)
            .map_err(|e| ServiceError::Other(format!("corrupt conflict payload: {e}")))?;

        match &payload {
            crate::sync::merge::ConflictPayload::Project { .. } => {}
            crate::sync::merge::ConflictPayload::Entry { project_id, .. } => {
                if !g.data.projects.iter().any(|p| p.id == *project_id) {
                    return Err(ServiceError::Other(format!(
                        "cannot restore entry conflict: project '{project_id}' no longer exists (restore the project first)"
                    )));
                }
            }
            crate::sync::merge::ConflictPayload::Source {
                id: src_id,
                source_kind: kind,
                locator,
                ..
            } => {
                let collision = g
                    .store
                    .sources()
                    .map_err(|e| ServiceError::Storage(e.to_string()))?
                    .into_iter()
                    .any(|s| s.id != *src_id && s.kind == *kind && s.locator == *locator);
                if collision {
                    return Err(ServiceError::Other(format!(
                        "cannot restore source conflict: another {kind} source already uses '{locator}'"
                    )));
                }
            }
        }

        let cfg = g
            .store
            .sync_config()
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        let now = g.now_ms();
        let restore_ts = now
            .max(conflict.winner_updated_at + 1)
            .max(cfg.merged_through + 1);
        g.store
            .restore_sync_conflict(&conflict.id, restore_ts, &payload.to_restored_record())
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        g.data = g
            .store
            .load()
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        let rev = g.store.revision().unwrap_or(1);
        drop(g);
        self.notify_changed(rev);
        Ok(())
    }
}

fn publish_timestamp(device_id: &str, rows: &timetrack_store::SyncRows, now: i64) -> i64 {
    if rows
        .tombstones
        .iter()
        .any(|t| t.device_id == device_id && t.deleted_at == now)
    {
        now.saturating_add(1)
    } else {
        now
    }
}

fn is_untouched_seed(rows: &timetrack_store::SyncRows) -> bool {
    rows.projects.len() == 1
        && rows.projects[0].project.name == "General"
        && !rows.projects[0].project.archived
        && rows.projects[0].project.colour.is_none()
        && rows.entries.is_empty()
        && rows.sources.is_empty()
        && rows.tombstones.is_empty()
}

fn peer_to_view(p: timetrack_store::SyncPeerRow, now: i64) -> protocol::SyncPeerView {
    let stale = p.quarantined
        || now.saturating_sub(p.last_published_at) > crate::sync::merge::STALE_PEER_WARNING_MS;
    protocol::SyncPeerView {
        device_id: p.device_id,
        last_published_at: p.last_published_at,
        last_merged_through: p.last_merged_through,
        last_seen_at: p.last_seen_at,
        quarantined: p.quarantined,
        stale,
        last_warning: p.last_warning,
    }
}

fn resolve_conflict_id_prefix(
    store: &SqliteStore,
    unresolved: &[timetrack_store::SyncConflictRow],
    want: &str,
) -> Result<timetrack_store::SyncConflictRow, ServiceError> {
    let want = want.trim();
    if want.is_empty() {
        return Err(ServiceError::Other("conflict id must not be empty".into()));
    }
    if let Some(exact) = unresolved.iter().find(|c| c.id == want) {
        return Ok(exact.clone());
    }
    let matches: Vec<_> = unresolved
        .iter()
        .filter(|c| c.id.starts_with(want))
        .collect();
    match matches.len() {
        1 => Ok(matches[0].clone()),
        n if n > 1 => Err(ServiceError::Other(format!(
            "conflict id prefix '{want}' is ambiguous ({n} matches)"
        ))),
        _ => {
            let all = store
                .sync_conflicts(true)
                .map_err(|e| ServiceError::Storage(e.to_string()))?;
            if all.iter().any(|c| c.id == want || c.id.starts_with(want)) {
                Err(ServiceError::Other(format!(
                    "conflict '{want}' has already been restored"
                )))
            } else {
                Err(ServiceError::Other(format!("unknown conflict '{want}'")))
            }
        }
    }
}
