/* gui/app/state.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Cohesive view state groups and pure state helpers extracted from `app.rs`.

use super::status::StatusKind;
use timetrack_proto::{
    ProjectView, Snapshot, SourceView, SuggestionView, SyncConflictView, SyncStatusView,
};

/// Cached workspace data received from the background service thread.
#[derive(Debug, Default, Clone)]
pub(crate) struct ServiceCache {
    pub(crate) snapshot: Snapshot,
    /// Pending external suggestions (§19), forwarded by the service
    /// thread when they change. Empty against a bus-only service.
    pub(crate) suggestions: Vec<SuggestionView>,
    /// Registered external sources (#153), forwarded by the service
    /// thread when they change. Empty against a bus-only service.
    pub(crate) sources: Vec<SourceView>,
    /// Folder-sync state (#176), forwarded by the service thread when it changes.
    pub(crate) sync_status: Option<SyncStatusView>,
    /// Unresolved folder-sync conflicts (#176), forwarded when they change.
    pub(crate) sync_conflicts: Vec<SyncConflictView>,
    /// Whether any snapshot has arrived yet. Until it has, `snapshot`
    /// is the empty default and the tabs say "Connecting" rather than
    /// drawing it as an empty store (see `show_connecting`).
    pub(crate) snapshot_received: bool,
}

impl ServiceCache {
    /// Projects offered for new entries: archived ones are hidden, because
    /// archiving is about not choosing them, not about erasing their history
    /// (REQUIREMENTS §14).
    pub(crate) fn active_projects(&self) -> Vec<&ProjectView> {
        self.snapshot
            .projects
            .iter()
            .filter(|p| !p.archived)
            .collect()
    }
}

/// The Home entries text filter (#131): client-side over the snapshot the
/// view already holds, so totals, undo targets and exports are never
/// narrowed — only the entries list. `/` starts editing, typing narrows,
/// `enter` keeps the query, `escape` clears it entirely.
#[derive(Debug, Default, Clone)]
pub(crate) struct EntryFilter {
    pub(crate) query: String,
    pub(crate) editing: bool,
}

impl EntryFilter {
    /// Whether a query is narrowing the list (as opposed to merely editing).
    pub(crate) fn is_active(&self) -> bool {
        !self.query.is_empty()
    }

    /// Drop the query and leave editing mode.
    pub(crate) fn clear(&mut self) {
        self.query.clear();
        self.editing = false;
    }
}

/// Cycle a cursor across a list of length `len`, returning `0` when empty.
pub(crate) fn cycle_index(current: usize, len: usize, delta: i32) -> usize {
    if len == 0 {
        0
    } else {
        (current as isize + delta as isize).rem_euclid(len as isize) as usize
    }
}

/// The service's zone, from the snapshot's name, strictly (#102).
///
/// The GUI never reads its own `TZ`: the service is the zone authority.
/// Anything that turns typed local times into instants, or computes an
/// export from them, goes through here and surfaces the error inline
/// instead of parsing against a guessed zone.
pub(crate) fn snapshot_tz(snap: &Snapshot) -> Result<timetrack_core::Tz, timetrack_core::TzError> {
    timetrack_core::Tz::from_snapshot(&snap.tz)
}

/// The zone used only to *draw* times.
///
/// Before the first snapshot arrives the view holds the empty default
/// snapshot, which has no entries and no usable zone, yet a frame still
/// has to render. Drawing with UTC there is a placeholder, never a parse:
/// every action that could store an instant goes through
/// [`snapshot_tz`] and refuses on error.
pub(crate) fn display_tz(snap: &Snapshot) -> timetrack_core::Tz {
    snapshot_tz(snap).unwrap_or_else(|_| timetrack_core::Tz::utc())
}

/// The newest quick-add, which is what undo removes.
///
/// A free function over the snapshot rather than a method on the view, so the
/// rule is testable without constructing a GPUI view (which needs a live
/// service connection). Entries arrive newest first, so the first match is the
/// newest.
pub(crate) fn newest_quick_add(snap: &Snapshot) -> Option<String> {
    snap.entries
        .iter()
        .find(|e| e.source == timetrack_proto::EntrySource::QuickAdd)
        .map(|e| e.id.clone())
}

/// Whether the tabs should say "Connecting" instead of drawing data.
///
/// Before the first snapshot the view holds an empty default, and drawing
/// it would claim the store is empty ("Nothing tracked yet", "No projects
/// yet") when nothing has been heard at all. Any status ends it too: word
/// of a connection problem has arrived, and the footer is already telling
/// that story (with the start-service offer, when that is the problem).
pub(crate) fn show_connecting(snapshot_received: bool, status_kind: Option<StatusKind>) -> bool {
    !snapshot_received && status_kind.is_none()
}

/// A project's display name for a sentence: the sanitized name when the
/// snapshot knows it, the id when it does not (the same fallback the
/// entry rows use).
pub(crate) fn project_display(snapshot: &Snapshot, id: &str) -> String {
    snapshot
        .projects
        .iter()
        .find(|p| p.id == id)
        .map(|p| timetrack_core::sanitize_display(&p.name))
        .unwrap_or_else(|| id.to_string())
}

/// A source's display label for a sentence: the sanitized label when
/// the view knows it, the id when it does not.
pub(crate) fn source_display(sources: &[SourceView], id: &str) -> String {
    sources
        .iter()
        .find(|s| s.id == id)
        .map(|s| {
            let label = timetrack_core::sanitize_display(&s.label);
            if label.is_empty() {
                id.to_string()
            } else {
                label
            }
        })
        .unwrap_or_else(|| id.to_string())
}
