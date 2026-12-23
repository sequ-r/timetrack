/* gui/app/outcomes.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Action builders from confirmations and footer outcome labels for in-flight actions.

use super::dialogs::delete::DeleteConfirm;
use super::dialogs::delete_project::DeleteProjectConfirm;
use super::dialogs::merge::MergeConfirm;
use super::dialogs::source::SourceRemoveConfirm;
use super::service::Action;
use super::state::{project_display, source_display};
use timetrack_proto::{RefreshView, Snapshot, SourceView};

/// How many skip reasons the footer shows inline (the CLI lists more).
const MAX_STATUS_SKIP_REASONS: usize = 3;

/// Longest one sanitized skip reason may be in the footer status.
const MAX_STATUS_REASON_CHARS: usize = 100;

/// The footer line for a completed source refresh (#211), built from the
/// returned `RefreshView` rather than a fixed "refreshed" label.
pub(super) fn refresh_summary(view: &RefreshView) -> String {
    let mut parts = vec![format!(
        "{} new suggestion{}",
        view.inserted,
        if view.inserted == 1 { "" } else { "s" }
    )];
    if view.updated > 0 {
        parts.push(format!("{} updated", view.updated));
    }
    if view.withdrawn > 0 {
        parts.push(format!("{} withdrawn", view.withdrawn));
    }
    if view.skipped > 0 {
        parts.push(format!("{} skipped", view.skipped));
    }
    let mut text = format!("refreshed: {}", parts.join(", "));
    if view.skipped > 0 && !view.skip_reasons.is_empty() {
        let reasons: Vec<String> = view
            .skip_reasons
            .iter()
            .filter_map(|r| clean_reason(r))
            .take(MAX_STATUS_SKIP_REASONS)
            .collect();
        if !reasons.is_empty() {
            let mut inner = reasons.join("; ");
            let remaining = view.skipped.saturating_sub(reasons.len());
            if remaining > 0 {
                inner.push_str(&format!("; and {remaining} more"));
            }
            text.push_str(&format!(" ({inner})"));
        }
    }
    text
}

/// One-line, control-free, bounded copy of a skip reason for the footer.
fn clean_reason(raw: &str) -> Option<String> {
    let clean = timetrack_core::sanitize_display(raw);
    let collapsed = clean.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(MAX_STATUS_REASON_CHARS).collect();
    Some(if chars.next().is_some() {
        format!("{head}…")
    } else {
        head
    })
}

/// The action a confirmed merge sends. Shared by the second `m` and the
/// banner's Confirm button.
pub(super) fn merge_action(confirm: &MergeConfirm) -> Action {
    Action::MergeEntries {
        ids: confirm.ids.clone(),
    }
}

/// The action a confirmed entry delete sends.
pub(super) fn delete_action(confirm: &DeleteConfirm) -> Action {
    Action::DeleteEntry(confirm.id.clone())
}

/// The action a confirmed project delete sends.
pub(super) fn delete_project_action(confirm: &DeleteProjectConfirm) -> Action {
    Action::DeleteProject(confirm.id.clone())
}

/// The action a confirmed source remove sends.
pub(super) fn remove_source_action(confirm: &SourceRemoveConfirm) -> Action {
    Action::RemoveSource(confirm.id.clone())
}

/// The outcome slot an action takes in the view's pending queue, and the
/// sentence its success will show in the footer.
pub(super) fn pending_outcome(
    action: &Action,
    snapshot: &Snapshot,
    sources: &[SourceView],
) -> Option<Option<String>> {
    let label = match action {
        Action::Refresh
        | Action::LoadMoreEntries
        | Action::ExportCsv(_)
        | Action::InstallUpdate { .. }
        | Action::PickSyncFolder => return None,
        Action::StartService | Action::SyncShowCode => None,
        // Reserves the outcome slot; the label is the RefreshView summary
        // that arrives right after ActionOk (#211).
        Action::RefreshSources { .. } => None,
        Action::QuickAdd { project, ms } => Some(format!(
            "added {} to {}",
            timetrack_core::format_compact(*ms),
            project_display(snapshot, project)
        )),
        Action::UndoQuickAdd(_) => Some("undid the quick add".to_string()),
        Action::DeleteEntry(_) => Some("entry deleted".to_string()),
        Action::ArchiveProject(id) => Some(format!("archived {}", project_display(snapshot, id))),
        Action::UnarchiveProject(id) => {
            Some(format!("unarchived {}", project_display(snapshot, id)))
        }
        Action::AddProject(name) => Some(format!(
            "created project {}",
            timetrack_core::sanitize_display(name)
        )),
        Action::UpdateProject { name, .. } => Some(format!(
            "renamed project to {}",
            timetrack_core::sanitize_display(name)
        )),
        Action::RecolourProject { id, .. } => {
            Some(format!("recoloured {}", project_display(snapshot, id)))
        }
        Action::DeleteProject(id) => {
            Some(format!("deleted project {}", project_display(snapshot, id)))
        }
        Action::SetProject { project, .. } => Some(format!(
            "moved entry to {}",
            project_display(snapshot, project)
        )),
        Action::AddEntry {
            project,
            started_at,
            ended_at,
            ..
        } => Some(format!(
            "added {} to {}",
            timetrack_core::format_compact(ended_at - started_at),
            project_display(snapshot, project)
        )),
        Action::SetTimes { .. } => Some("entry times updated".to_string()),
        Action::SetText { .. } => Some("entry text updated".to_string()),
        Action::SplitEntry { .. } => Some("entry split".to_string()),
        Action::MergeEntries { ids } => Some(format!("merged {} entries", ids.len())),
        Action::ConfirmSuggestion(_) => Some("suggestion added".to_string()),
        Action::DismissSuggestion(_) => Some("suggestion dismissed".to_string()),
        Action::AddSource { label, locator, .. } => Some(format!("created source {}", {
            let label = timetrack_core::sanitize_display(label);
            if label.is_empty() {
                locator.rsplit('/').next().unwrap_or(locator).to_string()
            } else {
                label
            }
        })),
        Action::UpdateSource { id, .. } => {
            Some(format!("updated source {}", source_display(sources, id)))
        }
        Action::RemoveSource(id) => Some(format!("removed source {}", source_display(sources, id))),
        Action::SyncEnable { folder, .. } => Some(format!(
            "folder sync enabled for {}",
            timetrack_core::sanitize_display(folder)
        )),
        Action::SyncNow => Some("sync completed".to_string()),
        Action::SyncRepair => Some("sync repaired".to_string()),
        Action::SyncUnpair { delete_file } => Some(if *delete_file {
            "sync unpaired and device file deleted".to_string()
        } else {
            "sync unpaired".to_string()
        }),
        Action::SyncRotateKey => Some("sync key rotated — re-pair other devices".to_string()),
        Action::SyncRestoreConflict(_) => Some("conflict restored — sync to propagate".to_string()),
    };
    Some(label)
}
