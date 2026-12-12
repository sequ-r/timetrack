/* gui/app/render/prompts_model.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Pure view-model builders for modal forms and confirmation banners.

use super::super::dialogs::entry::{DialogField, EntryDialog};
use super::super::dialogs::project::ProjectPrompt;
use super::super::dialogs::recolour::RecolourPrompt;
use super::super::dialogs::source::{
    SourceDialog, SourceField, SourceKind, masked_secret, masked_secret_with_caret,
};
use super::super::dialogs::split::SplitPrompt;
use super::super::dialogs::sync::{SyncCodeDialog, SyncDialog, SyncField, SyncMode};
use super::super::textline::{Caret, render_with_caret};

/// Render a textline value with its caret when focused, or sanitized plain
/// text when unfocused.
pub(crate) fn field_display(focused: bool, value: &str, caret: &Caret) -> String {
    if focused {
        render_with_caret(value, caret)
    } else {
        timetrack_core::sanitize_display(value)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct EntryDialogVm {
    pub(crate) title: String,
    pub(crate) description_text: String,
    pub(crate) project_choice: Option<(String, bool)>,
    pub(crate) start_text: String,
    pub(crate) start_hint: String,
    pub(crate) end_text: String,
    pub(crate) end_hint: String,
    pub(crate) error: Option<String>,
}

pub(crate) fn build_entry_dialog_vm(dlg: &EntryDialog, tz: &timetrack_core::Tz) -> EntryDialogVm {
    let title = match &dlg.edit_id {
        None => format!("NEW ENTRY → {}", dlg.project_name),
        Some(id) => format!("EDIT ENTRY {id} · {}", dlg.project_name),
    };
    let project_choice = dlg.edit_id.as_ref().map(|_| {
        let (_, chosen) = dlg.chosen_project();
        (chosen.to_string(), dlg.field == DialogField::Project)
    });
    EntryDialogVm {
        title,
        description_text: field_display(
            dlg.field == DialogField::Description,
            &dlg.description,
            &dlg.caret,
        ),
        project_choice,
        start_text: field_display(dlg.field == DialogField::Start, &dlg.start, &dlg.caret),
        start_hint: dlg.start_hint(tz),
        end_text: field_display(dlg.field == DialogField::End, &dlg.end, &dlg.caret),
        end_hint: dlg.end_hint(tz),
        error: dlg.error.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SplitPromptVm {
    pub(crate) title: String,
    pub(crate) value_text: String,
    pub(crate) error: Option<String>,
}

pub(crate) fn build_split_prompt_vm(prompt: &SplitPrompt) -> SplitPromptVm {
    SplitPromptVm {
        title: format!("SPLIT ENTRY {}", prompt.entry_id),
        value_text: render_with_caret(&prompt.at, &prompt.caret),
        error: prompt.error.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProjectPromptVm {
    pub(crate) title: &'static str,
    pub(crate) value_text: String,
    pub(crate) error: Option<String>,
}

pub(crate) fn build_project_prompt_vm(prompt: &ProjectPrompt) -> ProjectPromptVm {
    ProjectPromptVm {
        title: match &prompt.edit_id {
            None => "NEW PROJECT",
            Some(_) => "RENAME PROJECT",
        },
        value_text: render_with_caret(&prompt.name, &prompt.caret),
        error: prompt.error.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct RecolourPromptVm {
    pub(crate) title: String,
    pub(crate) project_name: String,
    pub(crate) preview_colour: Option<u32>,
    pub(crate) value_text: String,
    pub(crate) error: Option<String>,
}

pub(crate) fn build_recolour_prompt_vm(prompt: &RecolourPrompt) -> RecolourPromptVm {
    let preview_colour = if prompt.text.trim().is_empty() {
        None
    } else {
        timetrack_core::parse_colour(&prompt.text).ok()
    };
    RecolourPromptVm {
        title: format!("RECOLOUR {}", prompt.project_name),
        project_name: prompt.project_name.clone(),
        preview_colour,
        value_text: format!("{}_", prompt.text),
        error: prompt.error.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SourceDialogVm {
    pub(crate) title: String,
    pub(crate) kind_text: String,
    pub(crate) locator_text: String,
    pub(crate) label_text: String,
    pub(crate) project_text: String,
    pub(crate) is_caldav: bool,
    pub(crate) username_text: String,
    pub(crate) secret_text: String,
    pub(crate) secret_hint: &'static str,
    pub(crate) remove_credential: Option<&'static str>,
    pub(crate) error: Option<String>,
}

pub(crate) fn build_source_dialog_vm(dlg: &SourceDialog) -> SourceDialogVm {
    let title = match &dlg.edit_id {
        None => "NEW SOURCE".to_string(),
        Some(id) => format!("EDIT SOURCE {id}"),
    };
    let (_, chosen) = dlg.chosen_project();
    let secret_text = if dlg.field == SourceField::Secret {
        masked_secret_with_caret(&dlg.secret, &dlg.caret)
    } else {
        masked_secret(&dlg.secret)
    };
    let remove_credential =
        dlg.field_applies(SourceField::RemoveCredential)
            .then_some(if dlg.remove_credential {
                "remove on save"
            } else {
                "keep stored"
            });
    SourceDialogVm {
        title,
        kind_text: dlg.kind.as_str().to_string(),
        locator_text: field_display(dlg.field == SourceField::Locator, &dlg.locator, &dlg.caret),
        label_text: field_display(dlg.field == SourceField::Label, &dlg.label, &dlg.caret),
        project_text: format!("→ {chosen}"),
        is_caldav: dlg.kind == SourceKind::Caldav,
        username_text: field_display(
            dlg.field == SourceField::Username,
            &dlg.username,
            &dlg.caret,
        ),
        secret_text,
        secret_hint: if dlg.has_credential {
            "empty keeps the stored password"
        } else {
            "empty stores no credential"
        },
        remove_credential,
        error: dlg.error.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncDialogVm {
    pub(crate) title: &'static str,
    pub(crate) mode_text: &'static str,
    pub(crate) folder_text: String,
    pub(crate) pairing_code_text: Option<String>,
    pub(crate) confirm_label: &'static str,
    pub(crate) error: Option<String>,
}

pub(crate) fn build_sync_dialog_vm(dlg: &SyncDialog) -> SyncDialogVm {
    let pairing_code_text = (dlg.mode == SyncMode::Join).then(|| {
        field_display(
            dlg.field == SyncField::PairingCode,
            &dlg.pairing_code,
            &dlg.caret,
        )
    });
    SyncDialogVm {
        title: match dlg.mode {
            SyncMode::Create => "ENABLE FOLDER SYNC",
            SyncMode::Join => "JOIN SYNC FOLDER",
        },
        mode_text: dlg.mode.as_str(),
        folder_text: field_display(dlg.field == SyncField::Folder, &dlg.folder, &dlg.caret),
        pairing_code_text,
        confirm_label: if dlg.mode == SyncMode::Create {
            "Enable sync"
        } else {
            "Join folder"
        },
        error: dlg.error.clone(),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SyncCodeDialogVm {
    pub(crate) title: &'static str,
    pub(crate) code: String,
    pub(crate) copy_label: &'static str,
}

pub(crate) fn build_sync_code_dialog_vm(dlg: &SyncCodeDialog) -> SyncCodeDialogVm {
    SyncCodeDialogVm {
        title: if dlg.rotated {
            "NEW PAIRING CODE — RE-PAIR OTHER DEVICES"
        } else {
            "SYNC PAIRING CODE"
        },
        code: dlg.code.clone(),
        copy_label: if dlg.copied { "Copied" } else { "Copy code" },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn entry_dialog_vm_reflects_new_and_edit_modes() {
        let tz = timetrack_core::Tz::utc();
        let new_dlg = EntryDialog::new("p1".into(), "Work".into());
        let new_vm = build_entry_dialog_vm(&new_dlg, &tz);
        assert_eq!(new_vm.title, "NEW ENTRY → Work");
        assert!(new_vm.project_choice.is_none());

        let mut edit_dlg = EntryDialog::edit(
            "e1".into(),
            "p1".into(),
            vec![("p1".into(), "Work".into()), ("p2".into(), "Play".into())],
            "coding".into(),
            1_000,
            61_000,
        );
        edit_dlg.focus_field(DialogField::Project);
        let edit_vm = build_entry_dialog_vm(&edit_dlg, &tz);
        assert_eq!(edit_vm.title, "EDIT ENTRY e1 · Work");
        assert_eq!(edit_vm.project_choice, Some(("Work".into(), true)));
    }

    #[test]
    fn project_split_and_recolour_vms_format_titles_and_previews() {
        let proj = ProjectPrompt {
            edit_id: Some("p1".into()),
            name: "Work".into(),
            caret: Caret::at_end("Work"),
            error: None,
        };
        let proj_vm = build_project_prompt_vm(&proj);
        assert_eq!(proj_vm.title, "RENAME PROJECT");
        assert_eq!(proj_vm.value_text, render_with_caret("Work", &proj.caret));

        let split = SplitPrompt {
            entry_id: "e7".into(),
            started_at: 0,
            ended_at: 100,
            at: "-15".into(),
            caret: Caret::at_end("-15"),
            error: Some("bad".into()),
        };
        let split_vm = build_split_prompt_vm(&split);
        assert_eq!(split_vm.title, "SPLIT ENTRY e7");
        assert_eq!(split_vm.value_text, render_with_caret("-15", &split.caret));
        assert_eq!(split_vm.error.as_deref(), Some("bad"));

        let mut recolour = RecolourPrompt::new("p1".into(), "Work".into(), Some(0xff00aa));
        assert_eq!(
            build_recolour_prompt_vm(&recolour).preview_colour,
            Some(0xff00aa)
        );
        recolour.text = "   ".into();
        assert_eq!(build_recolour_prompt_vm(&recolour).preview_colour, None);
    }

    #[test]
    fn source_and_sync_vms_mask_secrets_and_toggle_join_fields() {
        let mut src = SourceDialog::edit(
            "s1".into(),
            SourceKind::Caldav,
            "https://cal.test/".into(),
            "Cal".into(),
            None,
            Some("alice".into()),
            true,
            vec![("p1".into(), "Work".into())],
        );
        src.focus_field(SourceField::Secret);
        src.type_text("abc");
        let src_vm = build_source_dialog_vm(&src);
        assert_eq!(src_vm.title, "EDIT SOURCE s1");
        assert!(src_vm.is_caldav);
        assert!(!src_vm.secret_text.contains("abc"));
        assert_eq!(src_vm.secret_hint, "empty keeps the stored password");
        assert_eq!(src_vm.remove_credential, Some("keep stored"));

        let create = SyncDialog::new(SyncMode::Create);
        let create_vm = build_sync_dialog_vm(&create);
        assert_eq!(create_vm.title, "ENABLE FOLDER SYNC");
        assert!(create_vm.pairing_code_text.is_none());
        assert_eq!(create_vm.confirm_label, "Enable sync");

        let join = SyncDialog::new(SyncMode::Join);
        let join_vm = build_sync_dialog_vm(&join);
        assert_eq!(join_vm.title, "JOIN SYNC FOLDER");
        assert!(join_vm.pairing_code_text.is_some());
        assert_eq!(join_vm.confirm_label, "Join folder");

        let code = SyncCodeDialog {
            code: "ABCD".into(),
            rotated: true,
            copied: true,
        };
        let code_vm = build_sync_code_dialog_vm(&code);
        assert_eq!(code_vm.title, "NEW PAIRING CODE — RE-PAIR OTHER DEVICES");
        assert_eq!(code_vm.copy_label, "Copied");
    }
}
