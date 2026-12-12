/* gui/app/source_sync.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Modal handlers and actions for external sources (#153) and folder sync (#176).

use gpui::Context;

use super::TimetrackView;
use super::dialogs::ActiveModal;
use super::dialogs::source::{
    SourceDialog, SourceField, SourceKind, SourceSave, resolve_source_dialog, source_remove_offer,
};
use super::dialogs::sync::{
    SyncDialog, SyncField, SyncMode, SyncSave, SyncUnpairConfirm, resolve_sync_dialog,
};
use super::keys::printable_char;
use super::outcomes::remove_source_action;
use super::service::Action;
use super::status::StatusMsg;

impl TimetrackView {
    /// Open the source dialog to register a new source (`o`).
    pub(crate) fn open_source_dialog(&mut self) {
        let choices: Vec<(String, String)> = self
            .active_projects()
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        self.status = None;
        self.modal = Some(ActiveModal::Source(SourceDialog::new(choices)));
    }

    /// Open the source dialog to edit a source, from its row's button.
    pub(crate) fn open_source_edit(&mut self, source_id: &str) {
        let found = self
            .cache
            .sources
            .iter()
            .find(|s| s.id == source_id)
            .cloned();
        match found {
            Some(src) => match SourceKind::parse(&src.kind) {
                Some(kind) => {
                    let choices: Vec<(String, String)> = self
                        .active_projects()
                        .iter()
                        .map(|p| (p.id.clone(), p.name.clone()))
                        .collect();
                    self.status = None;
                    self.modal = Some(ActiveModal::Source(SourceDialog::edit(
                        src.id,
                        kind,
                        src.locator,
                        src.label,
                        src.project_id,
                        src.username,
                        src.has_credential,
                        choices,
                    )));
                }
                None => {
                    self.status = Some(StatusMsg::local(format!(
                        "source kind '{}' is newer than this GUI; update to edit it",
                        src.kind
                    )));
                }
            },
            None => self.status = Some(StatusMsg::local("that source is gone; refresh")),
        }
    }

    /// Handle a key press while the source dialog is open.
    pub(super) fn on_source_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if let Some(ActiveModal::Source(dlg)) = self.modal.as_mut() {
            let m = &ev.keystroke.modifiers;
            if dlg.edit_key(&ev.keystroke.key, m.shift, m.control) {
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.close_source_dialog();
            }
            "enter" => self.source_save(),
            "tab" => {
                if let Some(ActiveModal::Source(dlg)) = self.modal.as_mut() {
                    if ev.keystroke.modifiers.shift {
                        dlg.prev_field();
                    } else {
                        dlg.next_field();
                    }
                }
            }
            "backspace" => {
                if let Some(ActiveModal::Source(dlg)) = self.modal.as_mut() {
                    dlg.backspace();
                }
            }
            _ => {
                let ime_live = self.ime.live;
                if let Some(ch) = printable_char(ev)
                    && let Some(ActiveModal::Source(dlg)) = self.modal.as_mut()
                {
                    match dlg.field {
                        SourceField::Kind => match ch {
                            "h" => dlg.cycle_kind(-1),
                            "l" => dlg.cycle_kind(1),
                            _ => {}
                        },
                        SourceField::Project => match ch {
                            "h" => dlg.cycle_project(-1),
                            "l" => dlg.cycle_project(1),
                            _ => {}
                        },
                        SourceField::RemoveCredential => match ch {
                            "h" | "l" => dlg.toggle_remove_credential(),
                            _ => {}
                        },
                        _ => {
                            if !ime_live {
                                dlg.type_text(ch);
                            }
                        }
                    }
                }
            }
        }
        true
    }

    /// Validate the source dialog and send it.
    fn source_save(&mut self) {
        let Some(ActiveModal::Source(dlg)) = self.modal.as_ref() else {
            return;
        };
        match resolve_source_dialog(dlg) {
            Err(msg) => {
                if let Some(ActiveModal::Source(open)) = self.modal.as_mut() {
                    open.error = Some(msg);
                }
            }
            Ok(SourceSave::Create {
                kind,
                locator,
                project_id,
                label,
                credential,
            }) => {
                self.send(Action::AddSource {
                    kind,
                    locator,
                    project_id,
                    label,
                    credential,
                });
                self.close_source_dialog();
            }
            Ok(SourceSave::Update {
                id,
                kind,
                locator,
                project_id,
                label,
                credential,
            }) => {
                self.send(Action::UpdateSource {
                    id,
                    kind,
                    locator,
                    project_id,
                    label,
                    credential,
                });
                self.close_source_dialog();
            }
        }
    }

    /// Close the source dialog after wiping any typed secret.
    fn close_source_dialog(&mut self) {
        if let Some(ActiveModal::Source(dlg)) = self.modal.as_mut() {
            dlg.clear_secret();
        }
        if matches!(self.modal, Some(ActiveModal::Source(_))) {
            self.modal = None;
        }
    }

    pub(crate) fn toggle_source_remove_credential(&mut self) {
        if let Some(ActiveModal::Source(dlg)) = self.modal.as_mut() {
            dlg.toggle_remove_credential();
        }
    }

    pub(crate) fn cycle_source_kind(&mut self, delta: i32) {
        if let Some(ActiveModal::Source(dlg)) = self.modal.as_mut() {
            dlg.cycle_kind(delta);
        }
    }

    pub(crate) fn cycle_source_project(&mut self, delta: i32) {
        if let Some(ActiveModal::Source(dlg)) = self.modal.as_mut() {
            dlg.cycle_project(delta);
        }
    }

    pub(crate) fn focus_source_field(&mut self, field: SourceField) {
        if let Some(ActiveModal::Source(dlg)) = self.modal.as_mut() {
            dlg.focus_field(field);
        }
    }

    /// Offer the source-removal confirmation for a source.
    pub(crate) fn open_source_remove_confirm(&mut self, source_id: &str) {
        match self
            .cache
            .sources
            .iter()
            .find(|s| s.id == source_id)
            .cloned()
        {
            Some(src) => {
                let pending = self
                    .cache
                    .suggestions
                    .iter()
                    .filter(|s| s.source_id == source_id)
                    .count();
                self.status = None;
                self.modal = Some(ActiveModal::SourceRemove(source_remove_offer(
                    &src.label, &src.id, pending,
                )));
            }
            None => self.status = Some(StatusMsg::local("that source is gone; refresh")),
        }
    }

    pub(crate) fn confirm_source_remove(&mut self) {
        if matches!(self.modal, Some(ActiveModal::SourceRemove(_)))
            && let Some(ActiveModal::SourceRemove(confirm)) = self.modal.take()
        {
            self.send(remove_source_action(&confirm));
        }
    }

    pub(crate) fn cancel_source_remove(&mut self) {
        if matches!(self.modal, Some(ActiveModal::SourceRemove(_))) {
            self.modal = None;
        }
    }

    pub(super) fn on_source_remove_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_source_remove();
            return true;
        }
        !matches!(ev.keystroke.key_char.as_deref(), Some("q"))
    }

    /// Open the folder-sync setup dialog in Create or Join mode (#176).
    pub(crate) fn open_sync_dialog(&mut self, mode: SyncMode) {
        self.status = None;
        self.modal = Some(ActiveModal::Sync(SyncDialog::new(mode)));
    }

    pub(crate) fn close_sync_dialog(&mut self) {
        if let Some(ActiveModal::Sync(dlg)) = self.modal.as_mut() {
            dlg.clear_code();
        }
        if matches!(self.modal, Some(ActiveModal::Sync(_))) {
            self.modal = None;
        }
    }

    pub(crate) fn cycle_sync_mode(&mut self, delta: i32) {
        if let Some(ActiveModal::Sync(dlg)) = self.modal.as_mut() {
            dlg.cycle_mode(delta);
        }
    }

    pub(crate) fn focus_sync_field(&mut self, field: SyncField) {
        if let Some(ActiveModal::Sync(dlg)) = self.modal.as_mut() {
            dlg.focus_field(field);
        }
    }

    pub(crate) fn pick_sync_folder(&mut self) {
        self.send(Action::PickSyncFolder);
    }

    pub(crate) fn sync_save(&mut self) {
        let Some(ActiveModal::Sync(dlg)) = self.modal.as_ref() else {
            return;
        };
        match resolve_sync_dialog(dlg) {
            Err(msg) => {
                if let Some(ActiveModal::Sync(open)) = self.modal.as_mut() {
                    open.error = Some(msg);
                }
            }
            Ok(SyncSave::Enable {
                folder,
                pairing_code,
            }) => {
                self.send(Action::SyncEnable {
                    folder,
                    pairing_code,
                });
                self.close_sync_dialog();
            }
        }
    }

    pub(super) fn on_sync_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if let Some(ActiveModal::Sync(dlg)) = self.modal.as_mut() {
            let m = &ev.keystroke.modifiers;
            if dlg.edit_key(&ev.keystroke.key, m.shift, m.control) {
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => self.close_sync_dialog(),
            "enter" => self.sync_save(),
            "tab" => {
                if let Some(ActiveModal::Sync(dlg)) = self.modal.as_mut() {
                    if ev.keystroke.modifiers.shift {
                        dlg.prev_field();
                    } else {
                        dlg.next_field();
                    }
                }
            }
            "backspace" => {
                if let Some(ActiveModal::Sync(dlg)) = self.modal.as_mut() {
                    dlg.backspace();
                }
            }
            _ => {
                let ime_live = self.ime.live;
                if let Some(ch) = printable_char(ev)
                    && let Some(ActiveModal::Sync(dlg)) = self.modal.as_mut()
                {
                    if dlg.field == SyncField::Mode {
                        match ch {
                            "h" => dlg.cycle_mode(-1),
                            "l" => dlg.cycle_mode(1),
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

    pub(crate) fn copy_sync_code(&mut self, cx: &mut Context<Self>) {
        if let Some(ActiveModal::SyncCode(dlg)) = self.modal.as_mut() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(dlg.code.clone()));
            dlg.copied = true;
        }
    }

    pub(crate) fn close_sync_code_dialog(&mut self) {
        if matches!(self.modal, Some(ActiveModal::SyncCode(_))) {
            self.modal = None;
        }
    }

    pub(crate) fn rotate_sync_key(&mut self) {
        self.send(Action::SyncRotateKey);
    }

    pub(super) fn on_sync_code_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        match ev.keystroke.key.as_str() {
            "escape" | "enter" => {
                self.close_sync_code_dialog();
                true
            }
            _ => !matches!(ev.keystroke.key_char.as_deref(), Some("q")),
        }
    }

    pub(crate) fn open_sync_unpair_confirm(&mut self) {
        let folder = self
            .cache
            .sync_status
            .as_ref()
            .and_then(|s| s.folder.as_deref())
            .map(timetrack_core::sanitize_display)
            .unwrap_or_else(|| "sync folder".to_string());
        self.status = None;
        self.modal = Some(ActiveModal::SyncUnpair(SyncUnpairConfirm {
            summary: format!(
                "Unpair from {folder}? Local tracked time stays intact; choose whether to remove this device's sync file from the folder."
            ),
        }));
    }

    pub(crate) fn confirm_sync_unpair(&mut self, delete_file: bool) {
        if matches!(self.modal, Some(ActiveModal::SyncUnpair(_))) && self.modal.take().is_some() {
            self.send(Action::SyncUnpair { delete_file });
        }
    }

    pub(crate) fn cancel_sync_unpair(&mut self) {
        if matches!(self.modal, Some(ActiveModal::SyncUnpair(_))) {
            self.modal = None;
        }
    }

    pub(super) fn on_sync_unpair_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_sync_unpair();
            return true;
        }
        !matches!(ev.keystroke.key_char.as_deref(), Some("q"))
    }

    pub(crate) fn sync_now(&mut self) {
        self.send(Action::SyncNow);
    }

    pub(crate) fn sync_repair(&mut self) {
        self.send(Action::SyncRepair);
    }

    pub(crate) fn sync_show_code(&mut self) {
        self.send(Action::SyncShowCode);
    }

    pub(crate) fn restore_sync_conflict(&mut self, id: &str) {
        self.send(Action::SyncRestoreConflict(id.to_string()));
    }
}
