/* gui/app/service/types.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Messages and commands exchanged between the UI thread and the service thread.

use super::super::dialogs::source::CredentialSave;
use super::super::export::picker::export_period_label;
use super::super::export::save::{
    default_export_path, default_export_range_path, export_anchor_for_save, export_range_period_id,
    export_range_suggested_name, export_suggested_name,
};
use super::super::status::StatusMsg;

/// A message handed from the service thread to the UI thread.
///
/// Snapshots do not travel here: they have their own bounded channel (see
/// `spawn_service_thread`), because they are the one kind of message that
/// can be dropped without losing anything.
pub(in crate::app) enum Msg {
    Error(StatusMsg),
    /// A success worth showing (e.g. where an export was written). Snapshots
    /// never clear feedback, so this survives until the next action.
    Status(String),
    /// An export save completed: the footer status plus where the bytes went
    /// and whether the portal granted it, so the Export tab can label a
    /// chosen path differently from the direct fallback.
    ExportSaved {
        status: String,
        dest: String,
        via_portal: bool,
    },
    /// The full CSV for a preview request (#223), tagged with the request id
    /// so the view can drop replies for superseded scopes. Never touches the
    /// footer status queue: preview refreshes are background state updates.
    ExportPreview {
        request_id: u64,
        result: Result<String, String>,
    },
    /// An action succeeded. Snapshots never clear feedback (they follow
    /// every action and would make errors unreadable), so success arrives as
    /// its own message: the view speaks the sentence it queued when the
    /// action was sent, replacing the previous error.
    ActionOk,
    /// The update check found a newer release with this machine's AppImage
    /// asset. The view announces it; nothing downloads until the user
    /// presses `U` twice.
    UpdateAvailable {
        version: String,
        url: String,
    },
    /// The update check ran and found nothing newer.
    UpdateCurrent,
    /// The download renamed over the running AppImage. The user relaunches
    /// to run it; nothing restarts itself.
    UpdateInstalled {
        version: String,
    },
    /// The install failed after the user confirmed it. An offline launch is
    /// silence, never this: only a confirmed install reports failure.
    UpdateFailed {
        reason: String,
    },
    /// The pending external suggestions changed (§19). Sent only on
    /// change, beside the snapshot cadence; a bus-only service simply
    /// never produces it and the section stays hidden.
    Suggestions(Vec<timetrack_proto::SuggestionView>),
    /// The registered external sources changed (#153). Sent only on
    /// change, beside the snapshot cadence, like the suggestions.
    Sources(Vec<timetrack_proto::SourceView>),
    /// Current folder-sync status (#176), updated on change and sync ops.
    SyncStatus(timetrack_proto::SyncStatusView),
    /// Unresolved folder-sync conflicts (#176), updated on change.
    SyncConflicts(Vec<timetrack_proto::SyncConflictView>),
    /// Active or newly rotated pairing code to display in the code dialog.
    SyncCode {
        code: String,
        rotated: bool,
    },
    /// Folder chosen by the OS folder picker for the open sync dialog.
    SyncFolderPicked(String),
}

/// What an export save needs: the typed scope plus the paths and labels
/// derived from it. Bundles the five `ExportCsv` fields so the click site,
/// the action and the service thread pass one value instead of five loose
/// strings (the scope stays typed end to end — nothing re-parses it).
#[derive(Debug, Clone)]
pub(in crate::app) struct ExportRequest {
    pub(in crate::app) scope: timetrack_core::ExportScope,
    /// Direct-save fallback path when no portal answers.
    pub(in crate::app) path: String,
    /// `None` is the old scope-only call; `Some` the scope-plus-anchor call.
    pub(in crate::app) anchor_ms: Option<i64>,
    pub(in crate::app) period_id: String,
    /// Period-stamped name prefilled in the save dialog.
    pub(in crate::app) suggested_name: String,
}

/// Build the request for one export button, from one anchor and one zone.
pub(in crate::app) fn export_request(
    scope: timetrack_core::ExportScope,
    anchor_ms: i64,
    now: i64,
    tz: &timetrack_core::Tz,
) -> ExportRequest {
    ExportRequest {
        scope,
        path: default_export_path(scope, anchor_ms, tz),
        anchor_ms: export_anchor_for_save(scope, anchor_ms, now, tz),
        period_id: export_period_label(scope, anchor_ms, tz),
        suggested_name: export_suggested_name(scope, anchor_ms, tz),
    }
}

/// What an export fetch asks the service for (#133).
#[derive(Debug, Clone)]
pub(in crate::app) enum ExportCall {
    /// One of the fixed scopes, with the optional scope-plus-anchor call.
    Scoped(ExportRequest),
    /// A custom from/to day range: always the range call.
    Range(RangeExportRequest),
}

/// A custom from/to range export (#133): the two day instants plus the
/// paths and labels derived from them.
#[derive(Debug, Clone)]
pub(in crate::app) struct RangeExportRequest {
    pub(in crate::app) from_ms: i64,
    pub(in crate::app) to_ms: i64,
    /// Direct-save fallback path when no portal answers.
    pub(in crate::app) path: String,
    /// The `from..to` day pair the dialog name and the status line print.
    pub(in crate::app) period_id: String,
    /// Period-stamped name prefilled in the save dialog.
    pub(in crate::app) suggested_name: String,
}

/// Build the request for the range export button, from two day instants
/// and one zone.
pub(in crate::app) fn export_range_request(
    from_ms: i64,
    to_ms: i64,
    tz: &timetrack_core::Tz,
) -> RangeExportRequest {
    RangeExportRequest {
        from_ms,
        to_ms,
        path: default_export_range_path(from_ms, to_ms, tz),
        period_id: export_range_period_id(from_ms, to_ms, tz),
        suggested_name: export_range_suggested_name(from_ms, to_ms, tz),
    }
}

/// A command the UI wants performed. The service thread owns the local-socket
/// client, so the UI never blocks on IPC calls directly.
#[derive(Debug, Clone)]
pub(in crate::app) enum Action {
    /// The service announced a change (#103): fetch a fresh snapshot now
    /// instead of waiting for the fallback tick. Sent by the signal
    /// thread, never by the view.
    Refresh,
    /// Expand the bounded snapshot entry window by another page and force
    /// a full workspace refresh.
    LoadMoreEntries,
    /// Method 4: one of the fixed buckets, ending now.
    QuickAdd { project: String, ms: i64 },
    /// Remove the entry a quick add created.
    UndoQuickAdd(String),
    /// Explicit deletion.
    DeleteEntry(String),
    /// Archive a project, keeping its history in totals.
    ArchiveProject(String),
    /// Reverse an archive, making the project selectable again.
    UnarchiveProject(String),
    /// Create a project.
    AddProject(String),
    /// Rename a project. Colour is untouched (-1 keep); recolouring has
    /// its own action below (#104).
    UpdateProject { id: String, name: String },
    /// Recolour a project (#104): `Some` sets `0xRRGGBB`, `None` clears
    /// (the service's -2 sentinel). Name is untouched (empty keep).
    RecolourProject { id: String, colour: Option<u32> },
    /// Delete a project (#104).
    DeleteProject(String),
    /// Move an entry to another project (#104), from the edit dialog's
    /// project field.
    SetProject { id: String, project: String },
    /// Method 1: an explicit start and end (the manual-entry dialog).
    AddEntry {
        project: String,
        description: String,
        started_at: i64,
        ended_at: i64,
    },
    /// Move an entry's endpoints (the dialog's edit mode). Never deletes.
    SetTimes {
        id: String,
        started_at: i64,
        ended_at: i64,
    },
    /// Edit an entry's description (the dialog's edit mode).
    SetText { id: String, description: String },
    /// Split one entry in two at a moment (REQUIREMENTS §8).
    SplitEntry { id: String, at_ms: i64 },
    /// Merge entries into their union (REQUIREMENTS §8).
    MergeEntries { ids: Vec<String> },
    /// Export entries as CSV (REQUIREMENTS §10).
    ExportCsv(ExportCall),
    /// Fetch the current export scope's CSV once for the Export tab preview
    /// (#223). Page turns slice the cached result locally and send nothing.
    PreviewExport { request_id: u64, call: ExportCall },
    /// Launch the service: spawn the sibling `timetrack-service` binary.
    StartService,
    /// Download a confirmed update asset and rename it over the running
    /// AppImage.
    InstallUpdate { url: String, version: String },
    /// Fetch external sources now (§19).
    RefreshSources { id: Option<String> },
    /// Confirm a suggestion into an entry on its source's project.
    ConfirmSuggestion(String),
    /// Dismiss a suggestion for good.
    DismissSuggestion(String),
    /// Register an external source (#153).
    AddSource {
        kind: String,
        locator: String,
        project_id: Option<String>,
        label: String,
        credential: CredentialSave,
    },
    /// Rewrite a source (#153).
    UpdateSource {
        id: String,
        kind: String,
        locator: String,
        project_id: Option<String>,
        label: String,
        credential: CredentialSave,
    },
    /// Delete a source, its pending suggestions, and its stored secret.
    RemoveSource(String),
    /// Open the OS folder chooser for the sync setup dialog (#176).
    PickSyncFolder,
    /// Enable folder sync or join an existing sync folder (#176).
    SyncEnable {
        folder: String,
        pairing_code: Option<timetrack_proto::SecretString>,
    },
    /// Run a pull-merge-publish folder sync round now (#176).
    SyncNow,
    /// Pull-merge active peers ahead of publishing after falling behind (#176).
    SyncRepair,
    /// Stop folder sync and optionally delete this device's sync file (#176).
    SyncUnpair { delete_file: bool },
    /// Fetch the active pairing code to display to the user (#176).
    SyncShowCode,
    /// Rotate the 256-bit folder-sync key and show the new pairing code (#176).
    SyncRotateKey,
    /// Re-save a losing conflict record as a fresh local edit (#176).
    SyncRestoreConflict(String),
}
