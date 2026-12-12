/* service/interface/mod.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The service interface implementation.
//!
//! All state lives behind a single `Mutex<Inner>`, and every mutating method
//! persists before it returns. That ordering matters: a client that is told
//! "added" must be able to rely on the entry surviving a crash. Since §17
//! the persisted form is one SQLite transaction holding the mutation's diff
//! (`timetrack-store`), not a rewrite of the whole store.
//!
//! # This layer holds no rules
//!
//! Every decision -- what a valid interval is, what merging does, when a day
//! is over 24h -- is made in `timetrack-core`. The service's only jobs are to
//! resolve the clock, resolve the timezone offset, call the right rule, and
//! persist. That split is what stops the GUI and the CLI from disagreeing.
//!
//! # The clock
//!
//! The core takes timestamps as parameters and reads no clock, so exactly one
//! function here reads the system clock. That makes every entry's `ended_at`
//! traceable to a single instant per call instead of being interpolated.

mod entries;
mod projects;
mod sources;
mod sync;

#[cfg(test)]
mod tests;

use std::sync::{Arc, Mutex, MutexGuard};

use timetrack_core as core;
use timetrack_core::Store;
use timetrack_proto::{
    self as protocol, ProjectView, ServiceError, Snapshot, TotalsView, WorkspaceStateView,
};
use timetrack_store::SqliteStore;

use crate::credentials::{CredentialStore, OsCredentialStore};

/// Take the state lock, recovering from poison (same pattern as the tray,
/// #100).
///
/// A poisoned lock still holds its data: the panic that poisoned it happened
/// elsewhere, and the state behind it is intact. `expect`-ing the poison
/// turned one panic into every later call failing, so recover and go on.
pub(super) fn lock(mutex: &Mutex<Inner>) -> MutexGuard<'_, Inner> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

/// UUID identities, minted here at the service boundary (ADR 0018).
///
/// The core stays randomness-free behind its [`core::Ids`] trait: this
/// is the production generator, while [`core::Counter`] keeps serving
/// as the deterministic test fake. Stateless — every mint is a fresh
/// UUIDv4, so unlike the old counter there is nothing to resume after
/// a restart and nothing two stores could collide on.
#[derive(Debug, Clone, Default)]
pub(super) struct UuidIds;

impl core::Ids for UuidIds {
    fn next(&mut self) -> String {
        uuid::Uuid::new_v4().to_string()
    }

    fn next_project(&mut self) -> String {
        uuid::Uuid::new_v4().to_string()
    }
}

/// The current time, in milliseconds since the Unix epoch.
pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        // Before 1970 is not reachable in practice, but a backwards clock
        // should not panic the service.
        .unwrap_or(0)
}

pub(super) struct Inner {
    pub(super) store: SqliteStore,
    pub(super) data: Store,
    pub(super) ids: UuidIds,
    /// Per-source secrets (#149): the OS store in production, the fake
    /// in tests. Behind an `Arc` so fetch paths can hold it without the
    /// state lock.
    pub(super) credentials: Arc<dyn CredentialStore>,
    /// The local zone (#102): resolved strictly at startup from `TZ` (or
    /// the system zone), then re-resolved before every snapshot, mutation
    /// and export so a system timezone change (travel) is picked up live
    /// instead of needing a restart. Offsets are resolved per instant
    /// from this, so DST transitions bucket correctly (REQUIREMENTS §9).
    pub(super) tz: core::Tz,
    /// Whether `tz` may be refreshed from the environment. Production
    /// builds it live; `new_with_tz` pins it so tests stay deterministic.
    tz_live: bool,
    /// The last refresh failure already logged, so a zone that becomes
    /// unusable mid-run is noted once instead of once per snapshot poll.
    /// The last good zone is kept in that case: startup already proved a
    /// usable zone exists, and failing every call would lose tracking.
    tz_refresh_error: Option<String>,
    /// Clock source (#173/#175): system wall clock in production, injectable in tests.
    clock: Arc<dyn Fn() -> i64 + Send + Sync>,
}

impl Inner {
    pub(super) fn now_ms(&self) -> i64 {
        (self.clock)()
    }
}

/// Re-resolve the zone from the environment (#102), adopting it when it
/// changed. `TZ` in the process environment cannot change after launch —
/// that genuinely needs a restart — but the *system* zone can (the user
/// travels, `timedatectl` runs), and that is the case this picks up.
pub(super) fn refresh_tz(inner: &mut Inner) {
    if !inner.tz_live {
        return;
    }
    match core::Tz::try_from_env() {
        Ok(fresh) => {
            inner.tz_refresh_error = None;
            if fresh.name() != inner.tz.name() {
                inner.tz = fresh;
            }
        }
        Err(e) => {
            let note = e.to_string();
            if inner.tz_refresh_error.as_deref() != Some(note.as_str()) {
                eprintln!(
                    "timetrack-service: keeping timezone {} ({note})",
                    inner.tz.name()
                );
                inner.tz_refresh_error = Some(note);
            }
        }
    }
}

/// Targeted pre-image rollback for in-place `Store` mutations (#100).
pub(super) enum Rollback {
    TruncateEntries(usize),
    RestoreEntry(usize, core::Entry),
    InsertEntry(usize, core::Entry),
    SplitEntry {
        prev_len: usize,
        idx: usize,
        prev: core::Entry,
    },
    MergeEntries {
        survivor_id: String,
        prev_entries: Vec<(usize, core::Entry)>,
    },
    TruncateProjects(usize),
    RestoreProject(usize, core::Project),
    InsertProject(usize, core::Project),
}

impl Rollback {
    fn apply(self, data: &mut Store) {
        match self {
            Rollback::TruncateEntries(prev_len) => data.entries.truncate(prev_len),
            Rollback::RestoreEntry(idx, prev) => data.entries[idx] = prev,
            Rollback::InsertEntry(idx, prev) => data.entries.insert(idx, prev),
            Rollback::SplitEntry {
                prev_len,
                idx,
                prev,
            } => {
                data.entries.truncate(prev_len);
                data.entries[idx] = prev;
            }
            Rollback::MergeEntries {
                survivor_id,
                prev_entries,
            } => {
                for (idx, orig) in prev_entries {
                    if orig.id == survivor_id {
                        data.entries[idx] = orig;
                    } else {
                        data.entries.insert(idx, orig);
                    }
                }
            }
            Rollback::TruncateProjects(prev_len) => data.projects.truncate(prev_len),
            Rollback::RestoreProject(idx, prev) => data.projects[idx] = prev,
            Rollback::InsertProject(idx, prev) => data.projects.insert(idx, prev),
        }
    }
}

/// Serialise access to the store.
pub struct EntryService {
    pub(super) inner: Mutex<Inner>,
    /// Serialises folder/keyring sync rounds off `self.inner` so sync I/O
    /// never blocks normal tracking mutations or snapshots (ADR 0020, #173).
    sync_lock: Mutex<()>,
    /// `Changed` subscribers on the socket transport (§16). Socket
    /// subscribers are notified here, in the mutation funnel, so every
    /// persisted mutation wakes connected clients with the new store
    /// revision. Dead receivers are dropped on the next notify.
    changed: Mutex<Vec<std::sync::mpsc::Sender<u64>>>,
}

impl EntryService {
    pub fn new(store: SqliteStore) -> anyhow::Result<Self> {
        // Strict (#102): an unusable `TZ` or system zone stops the service
        // here with an actionable message, instead of silently running in
        // UTC and bucketing every typed local time into the wrong day.
        let tz = core::Tz::try_from_env().map_err(anyhow::Error::new)?;
        Self::new_inner(
            store,
            tz,
            true,
            Arc::new(OsCredentialStore::new()),
            Arc::new(now_ms),
        )
    }

    /// Build with an explicit, pinned zone. The production path is
    /// [`EntryService::new`] (from the environment, refreshed live); this
    /// exists so tests can pin a named zone without mutating the
    /// process-global `TZ`, and pinning turns the live refresh off so the
    /// test's zone can never be replaced under it.
    #[cfg(test)]
    pub fn new_with_tz(store: SqliteStore, tz: core::Tz) -> anyhow::Result<Self> {
        Self::new_inner(
            store,
            tz,
            false,
            Arc::new(OsCredentialStore::new()),
            Arc::new(now_ms),
        )
    }

    /// Build with an injected credential backend (#149): the fake, so
    /// credential tests never touch a real OS store.
    #[cfg(test)]
    pub fn new_with_credentials(
        store: SqliteStore,
        credentials: Arc<dyn CredentialStore>,
    ) -> anyhow::Result<Self> {
        Self::new_inner(store, core::Tz::utc(), false, credentials, Arc::new(now_ms))
    }

    /// Build with injected credential backend and clock (#173, #175).
    #[cfg(test)]
    pub fn new_with_credentials_and_clock(
        store: SqliteStore,
        credentials: Arc<dyn CredentialStore>,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> anyhow::Result<Self> {
        Self::new_inner(store, core::Tz::utc(), false, credentials, clock)
    }

    /// Build with an explicit, pinned zone and an injectable clock.
    #[cfg(test)]
    pub fn new_with_tz_and_clock(
        store: SqliteStore,
        tz: core::Tz,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> anyhow::Result<Self> {
        Self::new_inner(store, tz, false, Arc::new(OsCredentialStore::new()), clock)
    }

    fn new_inner(
        store: SqliteStore,
        tz: core::Tz,
        tz_live: bool,
        credentials: Arc<dyn CredentialStore>,
        clock: Arc<dyn Fn() -> i64 + Send + Sync>,
    ) -> anyhow::Result<Self> {
        let mut data = store.load()?;
        // A brand-new store has no projects, and with no project there is
        // nothing to attribute time to -- which made the Home tab's quick-add
        // buttons do nothing at all on a fresh install. Seed one so the app
        // is usable the moment it opens. Only on a genuinely empty store: an
        // existing one is left exactly as it is, archived projects and all.
        let seeded = data.projects.is_empty();
        if seeded {
            data.projects.push(timetrack_core::Project {
                id: uuid::Uuid::new_v4().to_string(),
                name: "General".into(),
                colour: None,
                archived: false,
            });
        }
        let ids = UuidIds;
        let service = EntryService {
            inner: Mutex::new(Inner {
                store,
                data,
                ids,
                credentials,
                tz,
                tz_live,
                tz_refresh_error: None,
                clock,
            }),
            sync_lock: Mutex::new(()),
            changed: Mutex::new(Vec::new()),
        };
        // Persist the seed immediately, so a read-only store surfaces at
        // startup rather than on the user's first tap -- but only when there
        // was something to seed. Rewriting the file on every launch needlessly
        // dirties backups and turns a read-only store into a startup failure.
        if seeded {
            service.persist()?;
        }
        Ok(service)
    }

    /// Subscribe to persisted mutations (the socket transport's
    /// `Changed`, §16). Each successful mutation sends the resulting
    /// store revision here; coalescing by the reader is fine, as on the
    /// bus.
    pub fn subscribe_changed(&self) -> std::sync::mpsc::Receiver<u64> {
        let (tx, rx) = std::sync::mpsc::channel();
        self.changed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .push(tx);
        rx
    }

    pub(super) fn lock_sync(&self) -> MutexGuard<'_, ()> {
        self.sync_lock.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub(super) fn notify_changed(&self, rev: u64) {
        self.changed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .retain(|tx| tx.send(rev).is_ok());
    }

    pub(super) fn notify_current_revision(&self) {
        let rev = lock(&self.inner).store.revision().unwrap_or(1);
        self.notify_changed(rev);
    }

    /// Write the current state out. Used by startup so it goes through the
    /// same path.
    fn persist(&self) -> anyhow::Result<()> {
        let g = lock(&self.inner);
        let now = g.now_ms();
        g.store.save_all(&g.data, now).map_err(anyhow::Error::from)
    }

    /// A consistent view of everything a client needs for one frame.
    pub fn snapshot(&self) -> Snapshot {
        self.snapshot_with_limit(None)
    }

    /// A consistent view of everything a client needs for one frame,
    /// bounded to at least `limit` (or [`protocol::DEFAULT_SNAPSHOT_ENTRIES`])
    /// most-recent entries plus every entry starting in the current ISO week.
    pub fn snapshot_with_limit(&self, limit: Option<usize>) -> Snapshot {
        let mut g = lock(&self.inner);
        refresh_tz(&mut g);
        let now = g.now_ms();
        let today = g.tz.day_of(now);
        // One pass for all four aggregates: clients poll snapshots
        // continuously, so four full rescans per poll made every client's
        // idle refresh cost grow with the whole history, under the lock
        // mutations wait on.
        let totals = core::snapshot_totals(&g.data, today, &g.tz);
        let week_start_day = core::iso_week_of(today).start_day;
        let week_start_ms = g.tz.day_start(week_start_day);
        let cap = limit.unwrap_or(protocol::DEFAULT_SNAPSHOT_ENTRIES);
        let entries = g
            .data
            .recent()
            .into_iter()
            .enumerate()
            .filter(|(idx, e)| *idx < cap || e.started_at >= week_start_ms)
            .map(|(_, e)| protocol::entry_to_view(e))
            .collect();
        let revision = g.store.revision().unwrap_or(1);
        let total_entries = g.data.entries.len();

        Snapshot {
            projects: g
                .data
                .projects
                .iter()
                .map(protocol::project_to_view)
                .collect(),
            entries,
            week: to_totals_view(&totals.week),
            month: to_totals_view(&totals.month),
            all: to_totals_view(&totals.all),
            total_ms: totals.all.total_ms,
            over_24h_days: totals.over_24h_days,
            local_offset_ms: g.tz.offset_at_ms(now),
            tz: g.tz.name().to_string(),
            revision,
            total_entries,
        }
    }

    /// Composite GUI workspace state, returning `Ok(None)` when `since`
    /// already matches the persisted store revision.
    pub fn workspace_state(
        &self,
        since: Option<u64>,
        entry_limit: Option<usize>,
    ) -> Result<Option<WorkspaceStateView>, ServiceError> {
        let rev = lock(&self.inner)
            .store
            .revision()
            .map_err(|e| ServiceError::Storage(e.to_string()))?;
        if since == Some(rev) {
            return Ok(None);
        }
        Ok(Some(WorkspaceStateView {
            snapshot: self.snapshot_with_limit(entry_limit),
            sources: self.sources()?,
            suggestions: self.suggestions()?,
            sync_status: self.sync_status().ok(),
            sync_conflicts: self.sync_conflicts(false)?,
        }))
    }

    /// Apply a mutation in place, persist its targeted journal diff, and
    /// return the result.
    ///
    /// The single funnel every store-mutating method goes through, which is
    /// what guarantees persist-before-acknowledge ordering. Failures keep
    /// their type: rule refusals stay `Rule`, persist failures become
    /// `Storage`. If persisting fails, the targeted rollback restores `data`
    /// so memory always matches disk (#100) without cloning the whole store.
    pub(super) fn mutate_in_place<T>(
        &self,
        f: impl FnOnce(
            &mut Store,
            &mut dyn core::Ids,
            i64,
        ) -> core::RuleResult<(T, core::Journal, Rollback)>,
    ) -> Result<T, ServiceError> {
        let mut g = lock(&self.inner);
        refresh_tz(&mut g);
        let now = g.now_ms();
        // Destructure so `data` and `ids` are borrowed separately; borrowing
        // two fields of the same struct mutably in one call is rejected.
        let Inner {
            data, ids, store, ..
        } = &mut *g;
        match f(data, ids, now) {
            Ok((value, journal, rollback)) => {
                // Keep synced `updated_at`/`deleted_at` strictly ahead of
                // `sync_merged_through` so sequential edits after a peer pull
                // always advance even under slight clock skew (#173).
                let persist_ts = match monotonic_persist_ts(store, now) {
                    Ok(ts) => ts,
                    Err(err) => {
                        rollback.apply(data);
                        return Err(err);
                    }
                };
                // Persist before acknowledging -- and before the new
                // state becomes visible to snapshots. The persisted form
                // is one SQLite transaction holding this mutation's diff
                // (§17), so a tap stays proportional to the change.
                let rev = match store.apply(&journal, persist_ts) {
                    Ok(rev) => rev,
                    Err(e) => {
                        rollback.apply(data);
                        return Err(ServiceError::Storage(e.to_string()));
                    }
                };
                drop(g);
                self.notify_changed(rev);
                Ok(value)
            }
            Err(rule) => Err(ServiceError::from(rule)),
        }
    }

    pub(super) fn create_entry_in_place(
        &self,
        f: impl FnOnce(&mut Store, &mut dyn core::Ids, i64) -> core::RuleResult<core::Entry>,
    ) -> Result<core::Entry, ServiceError> {
        self.mutate_in_place(|data, ids, now| {
            let prev_len = data.entries.len();
            let entry = f(data, ids, now)?;
            let journal = core::Journal {
                entries: vec![entry.clone()],
                ..Default::default()
            };
            Ok((entry, journal, Rollback::TruncateEntries(prev_len)))
        })
    }

    pub(super) fn update_entry_in_place(
        &self,
        id: &str,
        f: impl FnOnce(&mut Store) -> core::RuleResult<core::Entry>,
    ) -> Result<protocol::EntryView, ServiceError> {
        let entry = self.mutate_in_place(|data, _ids, _| {
            let prev = snapshot_entry(data, id);
            let updated = f(data)?;
            let (idx, prev_entry) = prev.expect("resolved by entry update rule");
            let journal = core::Journal {
                entries: if prev_entry != updated {
                    vec![updated.clone()]
                } else {
                    Vec::new()
                },
                ..Default::default()
            };
            Ok((updated, journal, Rollback::RestoreEntry(idx, prev_entry)))
        })?;
        Ok(protocol::entry_to_view(&entry))
    }

    pub(super) fn update_project_in_place(
        &self,
        id: &str,
        f: impl FnOnce(&mut Store) -> core::RuleResult<core::Project>,
    ) -> Result<ProjectView, ServiceError> {
        let project = self.mutate_in_place(|data, _ids, _| {
            let prev = snapshot_project(data, id);
            let updated = f(data)?;
            let (idx, prev_project) = prev.expect("resolved by project update rule");
            let journal = core::Journal {
                projects: if prev_project != updated {
                    vec![updated.clone()]
                } else {
                    Vec::new()
                },
                ..Default::default()
            };
            Ok((
                updated,
                journal,
                Rollback::RestoreProject(idx, prev_project),
            ))
        })?;
        Ok(protocol::project_to_view(&project))
    }
}

pub(super) fn snapshot_entry(data: &Store, id: &str) -> Option<(usize, core::Entry)> {
    let resolved_id = core::resolve_entry_id(data, id).ok()?;
    data.entries
        .iter()
        .enumerate()
        .find(|(_, e)| e.id == resolved_id)
        .map(|(idx, e)| (idx, e.clone()))
}

pub(super) fn snapshot_project(data: &Store, id: &str) -> Option<(usize, core::Project)> {
    let resolved_id = core::resolve_project_id(data, id).ok()?;
    data.projects
        .iter()
        .enumerate()
        .find(|(_, p)| p.id == resolved_id)
        .map(|(idx, p)| (idx, p.clone()))
}

pub(super) fn monotonic_persist_ts(store: &SqliteStore, now: i64) -> Result<i64, ServiceError> {
    let cfg = store
        .sync_config()
        .map_err(|e| ServiceError::Storage(e.to_string()))?;
    Ok(if cfg.merged_through >= now {
        cfg.merged_through + 1
    } else {
        now
    })
}

fn to_totals_view(t: &core::Totals) -> TotalsView {
    TotalsView {
        total_ms: t.total_ms,
        per_project: t.per_project.clone(),
        entry_count: t.entry_count,
    }
}
