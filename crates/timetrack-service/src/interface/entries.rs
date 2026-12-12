/* service/interface/entries.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Entry creation, editing, deletion, split/merge, and CSV export.

use std::collections::{HashMap, HashSet};

use timetrack_core as core;
use timetrack_core::{EntrySource, RuleError, Store};
use timetrack_proto::{self as protocol, EntriesPage, EntryView, ServiceError};

use super::{EntryService, Rollback, lock, refresh_tz, snapshot_entry};

impl EntryService {
    // --- the four v1 entry methods (REQUIREMENTS §5) ---

    /// Method 1: an explicit start and end.
    pub fn add(
        &self,
        project_id: &str,
        description: &str,
        started_at: i64,
        ended_at: i64,
    ) -> Result<EntryView, ServiceError> {
        let e = self.create_entry_in_place(|s, ids, _| {
            core::create_entry(s, ids, project_id, description, started_at, ended_at)
        })?;
        Ok(protocol::entry_to_view(&e))
    }

    /// Method 2: a duration ending now.
    pub fn add_duration(
        &self,
        project_id: &str,
        description: &str,
        duration_ms: i64,
    ) -> Result<EntryView, ServiceError> {
        let e = self.create_entry_in_place(|s, ids, now| {
            core::create_duration(s, ids, project_id, description, duration_ms, now)
        })?;
        Ok(protocol::entry_to_view(&e))
    }

    /// Method 3: a duration ending at a given instant.
    ///
    /// The start is computed in the core, checked (#98): this method used to
    /// subtract here, unchecked, so an extreme wire pair wrapped (release)
    /// or panicked (debug) before any rule saw it.
    pub fn add_duration_ending(
        &self,
        project_id: &str,
        description: &str,
        duration_ms: i64,
        ended_at: i64,
    ) -> Result<EntryView, ServiceError> {
        let e = self.create_entry_in_place(|s, ids, _| {
            core::create_duration_ending(s, ids, project_id, description, duration_ms, ended_at)
        })?;
        Ok(protocol::entry_to_view(&e))
    }

    /// Method 4: one of the quick-add buckets, ending now.
    pub fn quick_add(&self, project_id: &str, duration_ms: i64) -> Result<EntryView, ServiceError> {
        let e = self.create_entry_in_place(|s, ids, now| {
            core::quick_add(s, ids, project_id, duration_ms, now)
        })?;
        Ok(protocol::entry_to_view(&e))
    }

    // --- editing ---

    /// Shorten by moving an endpoint. Never deletes (REQUIREMENTS §5).
    pub fn set_times(
        &self,
        id: &str,
        started_at: i64,
        ended_at: i64,
    ) -> Result<EntryView, ServiceError> {
        self.update_entry_in_place(id, |s| core::set_times(s, id, started_at, ended_at))
    }

    /// Edit an entry's description (the manual-entry dialog's text field).
    pub fn set_text(&self, id: &str, description: &str) -> Result<EntryView, ServiceError> {
        self.update_entry_in_place(id, |s| core::set_text(s, id, Some(description), None))
    }

    /// Set (or clear) an entry's free-form note (socket-only surface).
    pub fn set_note(&self, id: &str, note: Option<&str>) -> Result<EntryView, ServiceError> {
        self.update_entry_in_place(id, |s| core::set_text(s, id, None, Some(note)))
    }

    /// Reassign an entry to another project.
    pub fn set_project(&self, id: &str, project_id: &str) -> Result<EntryView, ServiceError> {
        self.update_entry_in_place(id, |s| core::set_project(s, id, project_id))
    }

    /// Undo exactly the entry a quick-add created.
    ///
    /// Refuses anything not created by quick-add, so a client's "undo" can
    /// never delete hand-entered time by mistake.
    pub fn undo_quick_add(&self, id: &str) -> Result<(), ServiceError> {
        self.mutate_in_place(|data, _ids, _| {
            // The one lookup this layer does itself rather than through
            // a rule: resolve the same way, so prefixes work here too.
            let resolved_id = core::resolve_entry_id(data, id)?;
            let (idx, prev_entry) = data
                .entries
                .iter()
                .enumerate()
                .find(|(_, e)| e.id == resolved_id)
                .map(|(idx, e)| (idx, e.clone()))
                .expect("resolved above");
            if prev_entry.source != EntrySource::QuickAdd {
                return Err(RuleError::NotQuickAdd(resolved_id));
            }
            core::delete_entry(data, &resolved_id)?;
            let journal = core::Journal {
                removed_entries: vec![resolved_id],
                ..Default::default()
            };
            Ok(((), journal, Rollback::InsertEntry(idx, prev_entry)))
        })
    }

    /// Explicit deletion.
    pub fn delete_entry(&self, id: &str) -> Result<(), ServiceError> {
        self.mutate_in_place(|data, _ids, _| {
            let prev = snapshot_entry(data, id);
            let deleted = core::delete_entry(data, id)?;
            let (idx, prev_entry) = prev.expect("resolved by delete_entry");
            let journal = core::Journal {
                removed_entries: vec![deleted.id],
                ..Default::default()
            };
            Ok(((), journal, Rollback::InsertEntry(idx, prev_entry)))
        })
    }

    pub fn split(&self, id: &str, at_ms: i64) -> Result<(EntryView, EntryView), ServiceError> {
        let (a, b) = self.mutate_in_place(|data, ids, _| {
            let prev_len = data.entries.len();
            let prev = snapshot_entry(data, id);
            let (first, second) = core::split_entry(data, ids, id, at_ms)?;
            let (idx, prev_entry) = prev.expect("resolved by split_entry");
            let journal = core::Journal {
                entries: vec![first.clone(), second.clone()],
                ..Default::default()
            };
            let rollback = Rollback::SplitEntry {
                prev_len,
                idx,
                prev: prev_entry,
            };
            Ok(((first, second), journal, rollback))
        })?;
        Ok((protocol::entry_to_view(&a), protocol::entry_to_view(&b)))
    }

    /// Merge entries into one spanning the union of their intervals.
    pub fn merge(&self, ids: &[String]) -> Result<EntryView, ServiceError> {
        let e = self.mutate_in_place(|data, _ids, _| {
            let prev_entries = snapshot_entries_for_merge(data, ids);
            let merged = core::merge_entries(data, ids)?;
            let removed_entries = prev_entries
                .iter()
                .filter(|(_, e)| e.id != merged.id)
                .map(|(_, e)| e.id.clone())
                .collect();
            let survivor_changed = prev_entries
                .iter()
                .find(|(_, e)| e.id == merged.id)
                .is_some_and(|(_, e)| *e != merged);
            let journal = core::Journal {
                entries: if survivor_changed {
                    vec![merged.clone()]
                } else {
                    Vec::new()
                },
                removed_entries,
                ..Default::default()
            };
            let rollback = Rollback::MergeEntries {
                survivor_id: merged.id.clone(),
                prev_entries,
            };
            Ok((merged, journal, rollback))
        })?;
        Ok(protocol::entry_to_view(&e))
    }

    // --- CSV export ---

    /// CSV export anchored at `anchor_ms` (REQUIREMENTS §10): one row per
    /// entry in `scope` for the week or month containing the anchor, with a
    /// header, ISO 8601 local timestamps, `HH:MM:SS` + minutes, and `source`.
    /// All time ignores the anchor entirely. The anchor is already an instant
    /// (the client parsed the day to midday in the snapshot zone); the
    /// service buckets it with its own zone, so no new timezone logic lives
    /// here.
    pub fn export_csv_at(&self, scope: &str, anchor_ms: i64) -> Result<String, ServiceError> {
        let scope = core::ExportScope::parse(scope)
            .ok_or_else(|| ServiceError::UnknownExportScope(scope.to_string()))?;
        // The service edge of the supported range (#97): a week/month anchor
        // outside years 0001-9999 is refused typed instead of bucketing at a
        // clamped edge the caller never asked about. All time ignores the
        // anchor entirely, so it stays unexamined there.
        if scope != core::ExportScope::All && !core::instant_in_range(anchor_ms) {
            return Err(ServiceError::from(RuleError::InstantOutOfRange(anchor_ms)));
        }
        let mut g = lock(&self.inner);
        refresh_tz(&mut g);
        Ok(core::export_csv_at(&g.data, scope, anchor_ms, &g.tz))
    }

    /// CSV export (REQUIREMENTS §10): one row per entry in `scope`, with a
    /// header, ISO 8601 local timestamps, `HH:MM:SS` + minutes, and `source`.
    ///
    /// Backward-compat wrapper over [`EntryService::export_csv_at`],
    /// anchored at now: old clients keep current-period behaviour unchanged
    /// against a new service.
    pub fn export_csv(&self, scope: &str) -> Result<String, ServiceError> {
        let now = lock(&self.inner).now_ms();
        self.export_csv_at(scope, now)
    }

    /// CSV export between two local days, inclusive (#133). The days
    /// are bucketed here with the service zone, as every scoped export.
    pub fn export_csv_range(&self, from_ms: i64, to_ms: i64) -> Result<String, ServiceError> {
        for instant in [from_ms, to_ms] {
            if !core::instant_in_range(instant) {
                return Err(ServiceError::from(RuleError::InstantOutOfRange(instant)));
            }
        }
        let mut g = lock(&self.inner);
        refresh_tz(&mut g);
        if g.tz.day_of(from_ms) > g.tz.day_of(to_ms) {
            return Err(ServiceError::Other(
                "the range ends before it starts".into(),
            ));
        }
        Ok(core::export_csv_between(&g.data, from_ms, to_ms, &g.tz))
    }

    // --- paged / filtered listing ---

    /// Page and optionally filter entries (newest first) by description,
    /// project name, or note, matching case-insensitively on sanitized
    /// display text.
    pub fn list_entries(&self, search: Option<&str>, offset: usize, limit: usize) -> EntriesPage {
        let g = lock(&self.inner);
        let needle = search.map(str::to_lowercase);
        let project_names: HashMap<&str, String> = g
            .data
            .projects
            .iter()
            .map(|p| {
                (
                    p.id.as_str(),
                    core::sanitize_display(&p.name).to_lowercase(),
                )
            })
            .collect();
        let matched: Vec<&core::Entry> = g
            .data
            .recent()
            .into_iter()
            .filter(|e| match needle.as_deref() {
                None | Some("") => true,
                Some(q) => {
                    core::sanitize_display(&e.description)
                        .to_lowercase()
                        .contains(q)
                        || project_names
                            .get(e.project_id.as_str())
                            .is_some_and(|name| name.contains(q))
                        || e.note
                            .as_deref()
                            .is_some_and(|n| core::sanitize_display(n).to_lowercase().contains(q))
                }
            })
            .collect();
        let total = matched.len();
        let entries = matched
            .into_iter()
            .skip(offset)
            .take(limit)
            .map(protocol::entry_to_view)
            .collect();
        EntriesPage { entries, total }
    }
}

fn snapshot_entries_for_merge(data: &Store, ids: &[String]) -> Vec<(usize, core::Entry)> {
    if ids.len() < 2 {
        return Vec::new();
    }
    let mut resolved = Vec::with_capacity(ids.len());
    for raw in ids {
        let Ok(id) = core::resolve_entry_id(data, raw) else {
            return Vec::new();
        };
        resolved.push(id);
    }
    let id_set: HashSet<&str> = resolved.iter().map(String::as_str).collect();
    data.entries
        .iter()
        .enumerate()
        .filter(|(_, e)| id_set.contains(e.id.as_str()))
        .map(|(idx, e)| (idx, e.clone()))
        .collect()
}
