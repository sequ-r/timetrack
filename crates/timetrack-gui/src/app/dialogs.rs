/* gui/app/dialogs.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The modal prompts: entry dialog, project prompt, split, merge, delete.
//!
//! Each prompt is plain state over strings, so the whole interaction is
//! unit-testable without a window. At most one is open at a time inside
//! `TimetrackView::modal: Option<ActiveModal>`, so the key handler and the
//! renderer always agree on which prompt is active.

pub mod delete;
pub mod delete_project;
pub mod entry;
pub mod merge;
pub mod project;
pub mod recolour;
pub mod source;
pub mod split;
pub mod sync;

use super::textline::{Caret, ImeEdit};

/// The single active modal prompt or confirmation banner, if one is open.
#[derive(Debug, Clone)]
pub(super) enum ActiveModal {
    Entry(entry::EntryDialog),
    Project(project::ProjectPrompt),
    Split(split::SplitPrompt),
    Source(source::SourceDialog),
    Sync(sync::SyncDialog),
    Merge(merge::MergeConfirm),
    Delete(delete::DeleteConfirm),
    Recolour(recolour::RecolourPrompt),
    DeleteProject(delete_project::DeleteProjectConfirm),
    SourceRemove(source::SourceRemoveConfirm),
    SyncCode(sync::SyncCodeDialog),
    SyncUnpair(sync::SyncUnpairConfirm),
}

impl ActiveModal {
    /// Stable per-variant tag used to key mount animations without resetting
    /// on every keystroke inside the same modal.
    pub(super) fn kind(&self) -> &'static str {
        match self {
            Self::Entry(_) => "Entry",
            Self::Project(_) => "Project",
            Self::Split(_) => "Split",
            Self::Source(_) => "Source",
            Self::Sync(_) => "Sync",
            Self::Merge(_) => "Merge",
            Self::Delete(_) => "Delete",
            Self::Recolour(_) => "Recolour",
            Self::DeleteProject(_) => "DeleteProject",
            Self::SourceRemove(_) => "SourceRemove",
            Self::SyncCode(_) => "SyncCode",
            Self::SyncUnpair(_) => "SyncUnpair",
        }
    }

    /// Focused textline buffer and caret for IME/clipboard reads, if the
    /// active modal has a caret-bearing text field focused.
    pub(super) fn focused_text(&self) -> Option<(&str, &Caret)> {
        match self {
            Self::Entry(dlg) => dlg.focused_text(),
            Self::Project(prompt) => Some((&prompt.name, &prompt.caret)),
            Self::Split(prompt) => Some((&prompt.at, &prompt.caret)),
            Self::Source(dlg) => dlg.focused_text(),
            Self::Sync(dlg) => dlg.focused_text(),
            Self::Merge(_)
            | Self::Delete(_)
            | Self::Recolour(_)
            | Self::DeleteProject(_)
            | Self::SourceRemove(_)
            | Self::SyncCode(_)
            | Self::SyncUnpair(_) => None,
        }
    }

    /// Mutable focused textline buffer and caret for clipboard edits.
    pub(super) fn focused_text_mut(&mut self) -> Option<(&mut String, &mut Caret)> {
        match self {
            Self::Entry(dlg) => dlg.focused_text_mut(),
            Self::Project(prompt) => Some((&mut prompt.name, &mut prompt.caret)),
            Self::Split(prompt) => Some((&mut prompt.at, &mut prompt.caret)),
            Self::Source(dlg) => dlg.focused_text_mut(),
            Self::Sync(dlg) => dlg.focused_text_mut(),
            Self::Merge(_)
            | Self::Delete(_)
            | Self::Recolour(_)
            | Self::DeleteProject(_)
            | Self::SourceRemove(_)
            | Self::SyncCode(_)
            | Self::SyncUnpair(_) => None,
        }
    }

    /// Apply a platform IME edit to the active modal's focused text field.
    pub(super) fn apply_ime(&mut self, edit: ImeEdit) -> bool {
        match self {
            Self::Entry(dlg) => dlg.ime_edit(edit),
            Self::Project(prompt) => {
                prompt.ime_edit(edit);
                true
            }
            Self::Split(prompt) => {
                prompt.ime_edit(edit);
                true
            }
            Self::Source(dlg) => dlg.ime_edit(edit),
            Self::Sync(dlg) => dlg.ime_edit(edit),
            Self::Merge(_)
            | Self::Delete(_)
            | Self::Recolour(_)
            | Self::DeleteProject(_)
            | Self::SourceRemove(_)
            | Self::SyncCode(_)
            | Self::SyncUnpair(_) => false,
        }
    }

    /// Footer hint shown while this modal is open, when there is no status
    /// notice overriding the footer.
    pub(super) fn footer_hint(&self) -> Option<&'static str> {
        match self {
            Self::Entry(_) => Some("type to edit · tab next field · enter save · esc cancel"),
            Self::Split(_) => Some("type a moment · enter split · esc cancel"),
            Self::Merge(_) => Some("m to confirm the merge · esc to cancel"),
            Self::Delete(_) => Some("d to confirm the delete · esc to cancel"),
            Self::Project(_) => Some("type a name · enter save · esc cancel"),
            Self::Source(_) => Some(
                "type to edit · tab next field · h/l cycle kind and project · enter save · esc cancel",
            ),
            Self::SourceRemove(_) => Some("Confirm to remove the source · esc to cancel"),
            Self::Sync(_) => Some(
                "type to edit · tab next field · h/l switch mode · enter enable sync · esc cancel",
            ),
            Self::SyncCode(_) => Some("copy or note this pairing code · esc close"),
            Self::SyncUnpair(_) => {
                Some("choose whether to delete this device's sync file · esc to cancel")
            }
            Self::Recolour(_) | Self::DeleteProject(_) => None,
        }
    }
}
