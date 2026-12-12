/* gui/app/modals.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Modal key, save, confirm, and cancel handlers for entry, project, split,
//! merge, delete, recolour, and delete-project modals.

use super::TimetrackView;
use super::dialogs::ActiveModal;
use super::dialogs::delete::delete_offer;
use super::dialogs::delete_project::delete_project_offer;
use super::dialogs::entry::{DialogField, EntryDialog, SaveOutcome, resolve_save};
use super::dialogs::merge::merge_offer;
use super::dialogs::project::{ProjectPrompt, ProjectSave, resolve_project_prompt};
use super::dialogs::recolour::{RecolourPrompt, RecolourSave, resolve_recolour};
use super::dialogs::split::{SplitPrompt, resolve_split};
use super::keys::printable_char;
use super::outcomes::{delete_action, delete_project_action, merge_action};
use super::service::{Action, now_ms};
use super::state::snapshot_tz;
use super::status::StatusMsg;

impl TimetrackView {
    /// Handle a key press while the entry dialog is open.
    pub(super) fn on_dialog_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if let Some(ActiveModal::Entry(dlg)) = self.modal.as_mut() {
            let m = &ev.keystroke.modifiers;
            if dlg.edit_key(&ev.keystroke.key, m.shift, m.control) {
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.modal = None;
            }
            "enter" => self.dialog_save(),
            "tab" => {
                if let Some(ActiveModal::Entry(dlg)) = self.modal.as_mut() {
                    if ev.keystroke.modifiers.shift {
                        dlg.prev_field();
                    } else {
                        dlg.next_field();
                    }
                }
            }
            "backspace" => {
                if let Some(ActiveModal::Entry(dlg)) = self.modal.as_mut() {
                    dlg.backspace();
                }
            }
            _ => {
                let ime_live = self.ime.live;
                if let Some(ch) = printable_char(ev)
                    && let Some(ActiveModal::Entry(dlg)) = self.modal.as_mut()
                {
                    if dlg.field == DialogField::Project {
                        match ch {
                            "h" => dlg.cycle_project(-1),
                            "l" => dlg.cycle_project(1),
                            _ => {}
                        }
                    } else if !ime_live {
                        dlg.type_text(ch);
                    }
                }
            }
        }
        true
    }

    /// Open a new-entry dialog for the current project.
    pub(super) fn open_new_dialog(&mut self) {
        let current = self
            .current_project()
            .map(|p| (p.id.clone(), p.name.clone()));
        match current {
            Some((id, name)) => {
                self.status = None;
                self.modal = Some(ActiveModal::Entry(EntryDialog::new(id, name)));
            }
            None => {
                self.status = Some(StatusMsg::local(
                    "create a project on the Projects tab before adding time",
                ));
            }
        }
    }

    /// Open an edit dialog for the selected entry.
    pub(super) fn open_edit_dialog(&mut self) {
        let picked = self
            .selected_snapshot_index()
            .and_then(|i| self.cache.snapshot.entries.get(i).cloned());
        match picked {
            Some(e) => {
                let choices: Vec<(String, String)> = self
                    .active_projects()
                    .iter()
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect();
                self.status = None;
                self.modal = Some(ActiveModal::Entry(EntryDialog::edit(
                    e.id,
                    e.project_id,
                    choices,
                    e.description,
                    e.started_at,
                    e.ended_at,
                )));
            }
            None => self.status = Some(StatusMsg::local("nothing to edit")),
        }
    }

    /// Cycle the edit dialog's project choice from a mouse click (#104).
    pub(crate) fn cycle_dialog_project(&mut self, delta: i32) {
        if let Some(ActiveModal::Entry(dlg)) = self.modal.as_mut() {
            dlg.cycle_project(delta);
        }
    }

    /// Focus one entry-dialog field from a mouse click on its row.
    pub(crate) fn focus_dialog_field(&mut self, field: DialogField) {
        if let Some(ActiveModal::Entry(dlg)) = self.modal.as_mut() {
            dlg.focus_field(field);
        }
    }

    /// Validate the entry dialog and send the action(s).
    pub(super) fn dialog_save(&mut self) {
        let Some(ActiveModal::Entry(dlg)) = self.modal.as_ref() else {
            return;
        };
        let (orig_start, orig_end) = (dlg.orig_start, dlg.orig_end);
        let tz = match snapshot_tz(&self.cache.snapshot) {
            Ok(tz) => tz,
            Err(e) => {
                if let Some(ActiveModal::Entry(dlg)) = self.modal.as_mut() {
                    dlg.error = Some(e.to_string());
                }
                return;
            }
        };
        let Some(ActiveModal::Entry(dlg)) = self.modal.as_ref() else {
            return;
        };
        match resolve_save(dlg, now_ms(), &tz) {
            SaveOutcome::Invalid(msg) => {
                if let Some(ActiveModal::Entry(dlg)) = self.modal.as_mut() {
                    dlg.error = Some(msg);
                }
            }
            SaveOutcome::NoChange => {
                self.modal = None;
            }
            SaveOutcome::Create {
                project_id,
                description,
                started_at,
                ended_at,
            } => {
                self.send(Action::AddEntry {
                    project: project_id,
                    description,
                    started_at,
                    ended_at,
                });
                self.modal = None;
            }
            SaveOutcome::Update {
                id,
                started_at,
                ended_at,
                description,
                project_id,
            } => {
                if started_at != orig_start || ended_at != orig_end {
                    self.send(Action::SetTimes {
                        id: id.clone(),
                        started_at,
                        ended_at,
                    });
                }
                if let Some(description) = description {
                    self.send(Action::SetText {
                        id: id.clone(),
                        description,
                    });
                }
                if let Some(project) = project_id {
                    self.send(Action::SetProject { id, project });
                }
                self.modal = None;
            }
        }
    }

    /// Open the project prompt for a new, typed name.
    pub(crate) fn open_project_prompt(&mut self) {
        self.status = None;
        self.modal = Some(ActiveModal::Project(ProjectPrompt {
            edit_id: None,
            name: String::new(),
            caret: Default::default(),
            error: None,
        }));
    }

    /// Open the project prompt to rename the current project.
    pub(super) fn open_rename_prompt(&mut self) {
        let current = self.current_project().map(|p| p.id.clone());
        match current {
            Some(id) => self.open_rename_prompt_for(&id),
            None => self.status = Some(StatusMsg::local("nothing to rename")),
        }
    }

    /// Open the project prompt to rename an explicit project.
    pub(crate) fn open_rename_prompt_for(&mut self, project_id: &str) {
        if let Some(p) = self
            .cache
            .snapshot
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
        {
            self.status = None;
            let caret = super::textline::Caret::at_end(&p.name);
            self.modal = Some(ActiveModal::Project(ProjectPrompt {
                edit_id: Some(p.id),
                caret,
                name: p.name,
                error: None,
            }));
        }
    }

    /// Handle a key press while the project prompt is open.
    pub(super) fn on_project_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if let Some(ActiveModal::Project(prompt)) = self.modal.as_mut() {
            let m = &ev.keystroke.modifiers;
            if super::textline::handle_edit_key(
                &mut prompt.name,
                &mut prompt.caret,
                &ev.keystroke.key,
                m.shift,
                m.control,
            ) {
                prompt.error = None;
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.modal = None;
            }
            "enter" => self.project_save(),
            "backspace" => {
                if let Some(ActiveModal::Project(prompt)) = self.modal.as_mut() {
                    super::textline::backspace(&mut prompt.name, &mut prompt.caret);
                    prompt.error = None;
                }
            }
            _ => {
                let ime_live = self.ime.live;
                if let Some(ch) = printable_char(ev)
                    && let Some(ActiveModal::Project(prompt)) = self.modal.as_mut()
                    && !ime_live
                {
                    super::textline::insert_text(&mut prompt.name, &mut prompt.caret, ch);
                    prompt.error = None;
                }
            }
        }
        true
    }

    /// Validate the project prompt and send it.
    fn project_save(&mut self) {
        let Some(ActiveModal::Project(prompt)) = self.modal.clone() else {
            return;
        };
        match resolve_project_prompt(&prompt) {
            Err(error) => {
                if let Some(ActiveModal::Project(open)) = self.modal.as_mut() {
                    open.error = Some(error.to_string());
                }
            }
            Ok(ProjectSave::Create { name }) => {
                self.send(Action::AddProject(name));
                self.modal = None;
            }
            Ok(ProjectSave::Update { id, name }) => {
                self.send(Action::UpdateProject { id, name });
                self.modal = None;
            }
        }
    }

    /// Open the recolour prompt for the current project (`c`).
    pub(super) fn open_recolour_prompt_for_current(&mut self) {
        match self.current_project() {
            Some(p) => {
                let id = p.id.clone();
                self.open_recolour_prompt(&id);
            }
            None => self.status = Some(StatusMsg::local("nothing to recolour")),
        }
    }

    /// Open the recolour prompt for a project, prefilled with its current colour.
    pub(crate) fn open_recolour_prompt(&mut self, project_id: &str) {
        if let Some(p) = self
            .cache
            .snapshot
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
        {
            self.status = None;
            self.modal = Some(ActiveModal::Recolour(RecolourPrompt::new(
                p.id, p.name, p.colour,
            )));
        }
    }

    /// Handle a key press while the recolour prompt is open.
    pub(super) fn on_recolour_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.modal = None;
            }
            "enter" => self.recolour_save(),
            "backspace" => {
                if let Some(ActiveModal::Recolour(prompt)) = self.modal.as_mut() {
                    prompt.text.pop();
                    prompt.error = None;
                }
            }
            _ => {
                if let Some(ch) = printable_char(ev)
                    && let Some(ActiveModal::Recolour(prompt)) = self.modal.as_mut()
                {
                    prompt.text.push_str(ch);
                    prompt.error = None;
                }
            }
        }
        true
    }

    /// Select a preset colour (or `None` to clear) in the open recolour prompt.
    pub(crate) fn select_recolour_preset(&mut self, colour: Option<u32>) {
        if let Some(ActiveModal::Recolour(prompt)) = self.modal.as_mut() {
            prompt.select_colour(colour);
        }
    }

    /// Save the open recolour prompt from a mouse click on the Save button.
    pub(crate) fn save_recolour_prompt(&mut self) {
        self.recolour_save();
    }

    /// Cancel the open recolour prompt without saving.
    pub(crate) fn cancel_recolour_prompt(&mut self) {
        if matches!(self.modal, Some(ActiveModal::Recolour(_))) {
            self.modal = None;
        }
    }

    /// Validate the recolour prompt and send it.
    fn recolour_save(&mut self) {
        let Some(ActiveModal::Recolour(prompt)) = self.modal.clone() else {
            return;
        };
        match resolve_recolour(&prompt) {
            Err(error) => {
                if let Some(ActiveModal::Recolour(open)) = self.modal.as_mut() {
                    open.error = Some(error.to_string());
                }
            }
            Ok(RecolourSave::NoChange) => {
                self.modal = None;
            }
            Ok(RecolourSave::Apply(colour)) => {
                self.send(Action::RecolourProject {
                    id: prompt.project_id,
                    colour,
                });
                self.modal = None;
            }
        }
    }

    /// Offer the delete-project confirmation for the current project (`D`).
    pub(super) fn open_delete_project_confirm_for_current(&mut self) {
        match self.current_project() {
            Some(p) => {
                let id = p.id.clone();
                self.open_delete_project_confirm(&id);
            }
            None => self.status = Some(StatusMsg::local("nothing to delete")),
        }
    }

    /// Offer the delete-project confirmation for a project.
    pub(crate) fn open_delete_project_confirm(&mut self, project_id: &str) {
        match delete_project_offer(&self.cache.snapshot, project_id) {
            Ok(confirm) => {
                self.status = None;
                self.modal = Some(ActiveModal::DeleteProject(confirm));
            }
            Err(msg) => self.status = Some(StatusMsg::local(msg)),
        }
    }

    /// Execute the pending delete-project confirmation.
    pub(crate) fn confirm_delete_project(&mut self) {
        if matches!(self.modal, Some(ActiveModal::DeleteProject(_)))
            && let Some(ActiveModal::DeleteProject(confirm)) = self.modal.take()
        {
            self.send(delete_project_action(&confirm));
        }
    }

    /// Dismiss the pending delete-project confirmation without deleting.
    pub(crate) fn cancel_delete_project(&mut self) {
        if matches!(self.modal, Some(ActiveModal::DeleteProject(_))) {
            self.modal = None;
        }
    }

    /// Handle a key press while a delete-project confirmation is pending.
    pub(super) fn on_delete_project_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_delete_project();
            return true;
        }
        match ev.keystroke.key_char.as_deref() {
            Some("D") => {
                self.confirm_delete_project();
                true
            }
            Some("q") => false,
            _ => true,
        }
    }

    /// Open the split prompt for the selected entry, if there is one.
    pub(super) fn open_split_prompt(&mut self) {
        let picked = self
            .selected_snapshot_index()
            .and_then(|i| self.cache.snapshot.entries.get(i).cloned());
        match picked {
            Some(e) => {
                self.status = None;
                self.modal = Some(ActiveModal::Split(SplitPrompt {
                    entry_id: e.id,
                    started_at: e.started_at,
                    ended_at: e.ended_at,
                    at: String::new(),
                    caret: Default::default(),
                    error: None,
                }));
            }
            None => self.status = Some(StatusMsg::local("nothing to split")),
        }
    }

    /// Handle a key press while the split prompt is open.
    pub(super) fn on_split_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if let Some(ActiveModal::Split(prompt)) = self.modal.as_mut() {
            let m = &ev.keystroke.modifiers;
            if super::textline::handle_edit_key(
                &mut prompt.at,
                &mut prompt.caret,
                &ev.keystroke.key,
                m.shift,
                m.control,
            ) {
                prompt.error = None;
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.modal = None;
            }
            "enter" => self.split_save(),
            "backspace" => {
                if let Some(ActiveModal::Split(prompt)) = self.modal.as_mut() {
                    super::textline::backspace(&mut prompt.at, &mut prompt.caret);
                    prompt.error = None;
                }
            }
            _ => {
                let ime_live = self.ime.live;
                if let Some(ch) = printable_char(ev)
                    && let Some(ActiveModal::Split(prompt)) = self.modal.as_mut()
                    && !ime_live
                {
                    super::textline::insert_text(&mut prompt.at, &mut prompt.caret, ch);
                    prompt.error = None;
                }
            }
        }
        true
    }

    /// Validate the split prompt and send it.
    fn split_save(&mut self) {
        let Some(ActiveModal::Split(prompt)) = self.modal.clone() else {
            return;
        };
        let tz = match snapshot_tz(&self.cache.snapshot) {
            Ok(tz) => tz,
            Err(e) => {
                if let Some(ActiveModal::Split(open)) = self.modal.as_mut() {
                    open.error = Some(e.to_string());
                }
                return;
            }
        };
        match resolve_split(&prompt, now_ms(), &tz) {
            Err(msg) => {
                if let Some(ActiveModal::Split(open)) = self.modal.as_mut() {
                    open.error = Some(msg);
                }
            }
            Ok(at_ms) => {
                self.send(Action::SplitEntry {
                    id: prompt.entry_id,
                    at_ms,
                });
                self.modal = None;
            }
        }
    }

    /// Offer the merge confirmation for the selection.
    pub(super) fn open_merge_confirm(&mut self) {
        let offered = self
            .selected_snapshot_index()
            .and_then(|index| merge_offer(&self.cache.snapshot, index));
        match offered {
            Some(confirm) => {
                self.status = None;
                self.modal = Some(ActiveModal::Merge(confirm));
            }
            None => {
                self.status = Some(StatusMsg::local("nothing to merge with it"));
            }
        }
    }

    /// Handle a key press while a merge confirmation is pending.
    pub(super) fn on_merge_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_merge();
            return true;
        }
        match ev.keystroke.key_char.as_deref() {
            Some("m") => {
                self.confirm_merge();
                true
            }
            Some("q") => false,
            _ => true,
        }
    }

    /// Execute the pending merge confirmation.
    pub(crate) fn confirm_merge(&mut self) {
        if matches!(self.modal, Some(ActiveModal::Merge(_)))
            && let Some(ActiveModal::Merge(confirm)) = self.modal.take()
        {
            self.send(merge_action(&confirm));
        }
    }

    /// Dismiss the pending merge confirmation without merging.
    pub(crate) fn cancel_merge(&mut self) {
        if matches!(self.modal, Some(ActiveModal::Merge(_))) {
            self.modal = None;
        }
    }

    /// Offer the delete confirmation for the selection.
    pub(super) fn open_delete_confirm(&mut self) {
        let offered = self
            .selected_snapshot_index()
            .and_then(|index| delete_offer(&self.cache.snapshot, index));
        match offered {
            Some(confirm) => {
                self.status = None;
                self.modal = Some(ActiveModal::Delete(confirm));
            }
            None => {
                self.status = Some(StatusMsg::local("nothing to delete"));
            }
        }
    }

    /// Handle a key press while a delete confirmation is pending.
    pub(super) fn on_delete_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_delete();
            return true;
        }
        match ev.keystroke.key_char.as_deref() {
            Some("d") => {
                self.confirm_delete();
                true
            }
            Some("q") => false,
            _ => true,
        }
    }

    /// Execute the pending delete confirmation.
    pub(crate) fn confirm_delete(&mut self) {
        if matches!(self.modal, Some(ActiveModal::Delete(_)))
            && let Some(ActiveModal::Delete(confirm)) = self.modal.take()
        {
            self.send(delete_action(&confirm));
        }
    }

    /// Dismiss the pending delete confirmation without deleting.
    pub(crate) fn cancel_delete(&mut self) {
        if matches!(self.modal, Some(ActiveModal::Delete(_))) {
            self.modal = None;
        }
    }
}
