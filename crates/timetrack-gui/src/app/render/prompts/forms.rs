/* gui/app/render/prompts/forms.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Form prompt panels: entry, split, project, recolour, source, and sync.

use super::super::super::TimetrackView;
use super::super::super::dialogs::entry::{DialogField, EntryDialog};
use super::super::super::dialogs::project::ProjectPrompt;
use super::super::super::dialogs::recolour::RecolourPrompt;
use super::super::super::dialogs::source::{SourceDialog, SourceField};
use super::super::super::dialogs::split::SplitPrompt;
use super::super::super::dialogs::sync::{SyncDialog, SyncField};
use super::super::super::mouse::{FieldHit, MouseField, field_mouse};
use super::super::super::{display_tz, theme};
use super::super::prompts_model::{
    build_entry_dialog_vm, build_project_prompt_vm, build_recolour_prompt_vm,
    build_source_dialog_vm, build_split_prompt_vm, build_sync_dialog_vm,
};
use super::prompt_panel;

use gpui::prelude::*;
use gpui::{AnyElement, Div, Entity, IntoElement, div, px, rgba};

/// Shared editable text row with focus indicator, mouse hit-testing, and hint.
fn mouse_text_row(
    id: &'static str,
    label: &str,
    focused: bool,
    display_text: String,
    hint: String,
    mouse_field: MouseField,
    entity: Option<Entity<TimetrackView>>,
) -> impl IntoElement {
    let hit_entity = entity.clone();
    div()
        .id(id)
        .flex()
        .items_center()
        .gap_2()
        .py_1()
        .cursor_pointer()
        .child(
            div()
                .w(px(110.))
                .text_color(if focused {
                    rgba(theme::SELECTED_TEXT)
                } else {
                    rgba(theme::MUTED_TEXT)
                })
                .child(format!("{} {label}", if focused { ">" } else { " " })),
        )
        .child(
            div()
                .flex_1()
                .px_2()
                .py_1()
                .rounded_md()
                .border_1()
                .border_color(if focused {
                    rgba(theme::FOCUS_RING)
                } else {
                    rgba(theme::TRANSPARENT)
                })
                .bg(if focused {
                    rgba(theme::RAISED_BG)
                } else {
                    rgba(theme::TRANSPARENT)
                })
                .text_color(rgba(theme::BODY_TEXT))
                .child(FieldHit::wrap(mouse_field, hit_entity, display_text)),
        )
        .child(
            div()
                .text_sm()
                .text_color(rgba(theme::HINT_TEXT))
                .child(hint),
        )
        .when_some(entity, move |this, entity| {
            field_mouse(this, mouse_field, entity)
        })
}

/// Shared cycling selector row (`‹ value ›`) for non-text fields.
fn cycle_field_row(
    id: &'static str,
    label: &str,
    focused: bool,
    value: String,
    hint: &str,
    entity: Option<Entity<TimetrackView>>,
    on_click: impl Fn(&mut TimetrackView) + 'static,
) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_2()
        .py_1()
        .child(
            div()
                .w(px(110.))
                .text_color(if focused {
                    rgba(theme::SELECTED_TEXT)
                } else {
                    rgba(theme::MUTED_TEXT)
                })
                .child(format!("{} {label}", if focused { ">" } else { " " })),
        )
        .child(
            div()
                .id(id)
                .flex_1()
                .px_2()
                .py_1()
                .rounded_md()
                .cursor_pointer()
                .border_1()
                .border_color(if focused {
                    rgba(theme::FOCUS_RING)
                } else {
                    rgba(theme::TRANSPARENT)
                })
                .bg(if focused {
                    rgba(theme::RAISED_BG)
                } else {
                    rgba(theme::TRANSPARENT)
                })
                .text_color(rgba(theme::BODY_TEXT))
                .child(format!("‹ {value} ›"))
                .when_some(entity, move |this, entity| {
                    this.on_click(move |_ev, _window, cx| {
                        entity.update(cx, |view, cx| {
                            on_click(view);
                            cx.notify();
                        });
                    })
                }),
        )
        .child(
            div()
                .text_sm()
                .text_color(rgba(theme::HINT_TEXT))
                .child(hint.to_string()),
        )
}

fn with_optional_error(panel: Div, error: Option<String>) -> Div {
    match error {
        Some(err) => panel.child(div().pt_1().text_color(rgba(theme::WARNING)).child(err)),
        None => panel,
    }
}

impl TimetrackView {
    /// The manual-entry dialog (REQUIREMENTS §5 methods 1 and 2, one form).
    pub(super) fn render_entry_dialog(&self, dlg: &EntryDialog) -> impl IntoElement {
        let tz = display_tz(&self.cache.snapshot);
        let vm = build_entry_dialog_vm(dlg, &tz);
        let current_field = dlg.field;

        let mut panel = prompt_panel()
            .child(div().text_color(rgba(theme::ACCENT)).child(vm.title))
            .child(mouse_text_row(
                "dialog-field-description",
                "what",
                current_field == DialogField::Description,
                vm.description_text,
                "optional note".to_string(),
                MouseField::Entry(DialogField::Description),
                self.entity.clone(),
            ));

        if let Some((chosen, focused)) = vm.project_choice {
            panel = panel.child(cycle_field_row(
                "dialog-project-cycle",
                "project",
                focused,
                chosen,
                "h/l or click to move",
                self.entity.clone(),
                |view| {
                    view.focus_dialog_field(DialogField::Project);
                    view.cycle_dialog_project(1);
                },
            ));
        }

        let panel = panel
            .child(mouse_text_row(
                "dialog-field-start",
                "start",
                current_field == DialogField::Start,
                vm.start_text,
                vm.start_hint,
                MouseField::Entry(DialogField::Start),
                self.entity.clone(),
            ))
            .child(mouse_text_row(
                "dialog-field-end",
                "end",
                current_field == DialogField::End,
                vm.end_text,
                vm.end_hint,
                MouseField::Entry(DialogField::End),
                self.entity.clone(),
            ))
            .child(
                div()
                    .pt_2()
                    .text_sm()
                    .text_color(rgba(theme::HINT_TEXT))
                    .child("type to edit · tab next field · enter save · esc cancel"),
            );
        with_optional_error(panel, vm.error)
    }

    /// The split prompt: one moment field.
    pub(super) fn render_split_prompt(&self, prompt: &SplitPrompt) -> impl IntoElement {
        let vm = build_split_prompt_vm(prompt);
        let panel = prompt_panel()
            .child(div().text_color(rgba(theme::ACCENT)).child(vm.title))
            .child(mouse_text_row(
                "split-field-at",
                "at",
                true,
                vm.value_text,
                "(-90, 90, now, HH:MM)".to_string(),
                MouseField::Split,
                self.entity.clone(),
            ))
            .child(
                div()
                    .pt_2()
                    .text_sm()
                    .text_color(rgba(theme::HINT_TEXT))
                    .child("type a moment · enter split · esc cancel"),
            );
        with_optional_error(panel, vm.error)
    }

    /// The project prompt: one name field.
    pub(super) fn render_project_prompt(&self, prompt: &ProjectPrompt) -> impl IntoElement {
        let vm = build_project_prompt_vm(prompt);
        let panel = prompt_panel()
            .child(div().text_color(rgba(theme::ACCENT)).child(vm.title))
            .child(mouse_text_row(
                "project-field-name",
                "name",
                true,
                vm.value_text,
                "a short name, e.g. Work".to_string(),
                MouseField::Project,
                self.entity.clone(),
            ))
            .child(
                div()
                    .pt_2()
                    .text_sm()
                    .text_color(rgba(theme::HINT_TEXT))
                    .child("type a name · enter save · esc cancel"),
            );
        with_optional_error(panel, vm.error)
    }

    /// The recolour prompt (#104): one hex field with a live preview dot.
    pub(super) fn render_recolour_prompt(&self, prompt: &RecolourPrompt) -> impl IntoElement {
        let vm = build_recolour_prompt_vm(prompt);
        let preview = theme::project_colour(vm.preview_colour);
        let panel = prompt_panel()
            .child(div().text_color(rgba(theme::ACCENT)).child(vm.title))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .child(
                        div()
                            .w(px(110.))
                            .text_color(rgba(theme::SELECTED_TEXT))
                            .child("> colour"),
                    )
                    .child(div().w(px(12.)).h(px(12.)).rounded_md().bg(preview))
                    .child(
                        div()
                            .flex_1()
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .border_1()
                            .border_color(rgba(theme::FOCUS_RING))
                            .bg(rgba(theme::RAISED_BG))
                            .text_color(rgba(theme::BODY_TEXT))
                            .child(vm.value_text),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgba(theme::HINT_TEXT))
                            .child("RRGGBB hex · empty clears"),
                    ),
            )
            .child(
                div()
                    .pt_2()
                    .text_sm()
                    .text_color(rgba(theme::HINT_TEXT))
                    .child("type a colour · enter save · esc cancel"),
            );
        with_optional_error(panel, vm.error)
    }

    /// The source dialog (#153).
    pub(super) fn render_source_dialog(&self, dlg: &SourceDialog) -> impl IntoElement {
        let vm = build_source_dialog_vm(dlg);
        let current_field = dlg.field;
        let mut panel = prompt_panel()
            .child(div().text_color(rgba(theme::ACCENT)).child(vm.title))
            .child(cycle_field_row(
                "source-field-kind",
                "kind",
                current_field == SourceField::Kind,
                vm.kind_text,
                "h/l or click to change",
                self.entity.clone(),
                |view| {
                    view.focus_source_field(SourceField::Kind);
                    view.cycle_source_kind(1);
                },
            ))
            .child(mouse_text_row(
                "source-field-locator",
                "locator",
                current_field == SourceField::Locator,
                vm.locator_text,
                "file path or URL".to_string(),
                MouseField::Source(SourceField::Locator),
                self.entity.clone(),
            ))
            .child(mouse_text_row(
                "source-field-label",
                "label",
                current_field == SourceField::Label,
                vm.label_text,
                "empty takes the file or URL's last part".to_string(),
                MouseField::Source(SourceField::Label),
                self.entity.clone(),
            ))
            .child(cycle_field_row(
                "source-field-project",
                "project",
                current_field == SourceField::Project,
                vm.project_text,
                "h/l or click to map",
                self.entity.clone(),
                |view| {
                    view.focus_source_field(SourceField::Project);
                    view.cycle_source_project(1);
                },
            ));

        if vm.is_caldav {
            let secret_focused = current_field == SourceField::Secret;
            let secret_entity = self.entity.clone();
            panel = panel
                .child(mouse_text_row(
                    "source-field-username",
                    "user name",
                    current_field == SourceField::Username,
                    vm.username_text,
                    "empty takes user@ from the URL".to_string(),
                    MouseField::Source(SourceField::Username),
                    self.entity.clone(),
                ))
                .child(
                    div()
                        .id("source-field-secret")
                        .flex()
                        .items_center()
                        .gap_2()
                        .py_1()
                        .cursor_pointer()
                        .child(
                            div()
                                .w(px(110.))
                                .text_color(if secret_focused {
                                    rgba(theme::SELECTED_TEXT)
                                } else {
                                    rgba(theme::MUTED_TEXT)
                                })
                                .child(format!(
                                    "{} password",
                                    if secret_focused { ">" } else { " " }
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .border_1()
                                .border_color(if secret_focused {
                                    rgba(theme::FOCUS_RING)
                                } else {
                                    rgba(theme::TRANSPARENT)
                                })
                                .bg(if secret_focused {
                                    rgba(theme::RAISED_BG)
                                } else {
                                    rgba(theme::TRANSPARENT)
                                })
                                .text_color(rgba(theme::BODY_TEXT))
                                .child(vm.secret_text),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgba(theme::HINT_TEXT))
                                .child(vm.secret_hint),
                        )
                        .when_some(secret_entity, move |this, entity| {
                            this.on_click(move |_ev, _window, cx| {
                                entity.update(cx, |view, cx| {
                                    view.focus_source_field(SourceField::Secret);
                                    cx.notify();
                                });
                            })
                        }),
                );
            if let Some(cred_label) = vm.remove_credential {
                panel = panel.child(cycle_field_row(
                    "source-field-remove-credential",
                    "credential",
                    current_field == SourceField::RemoveCredential,
                    cred_label.to_string(),
                    "h/l or click to change",
                    self.entity.clone(),
                    |view| {
                        view.focus_source_field(SourceField::RemoveCredential);
                        view.toggle_source_remove_credential();
                    },
                ));
            }
            panel = panel.child(
                div()
                    .pt_1()
                    .text_sm()
                    .text_color(rgba(theme::HINT_TEXT))
                    .child(
                        "the password goes to the OS credential store — never into the app database",
                    ),
            );
        }

        let panel = panel.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgba(theme::HINT_TEXT))
                .child("type to edit · tab next field · h/l cycle · enter save · esc cancel"),
        );
        with_optional_error(panel, vm.error)
    }

    /// Folder-sync setup dialog (#176).
    pub(super) fn render_sync_dialog(&self, dlg: &SyncDialog) -> impl IntoElement {
        let vm = build_sync_dialog_vm(dlg);
        let current_field = dlg.field;
        let entity_browse = self.entity.clone();
        let entity_save = self.entity.clone();
        let entity_cancel = self.entity.clone();

        let sync_row = |id: &'static str,
                        field: SyncField,
                        label: &str,
                        display_text: String,
                        hint: &str,
                        extra: Option<AnyElement>| {
            let focused = current_field == field;
            let entity = self.entity.clone();
            let hit_entity = entity.clone();
            div()
                .id(id)
                .flex()
                .items_center()
                .gap_2()
                .py_1()
                .cursor_pointer()
                .child(
                    div()
                        .w(px(110.))
                        .text_color(if focused {
                            rgba(theme::SELECTED_TEXT)
                        } else {
                            rgba(theme::MUTED_TEXT)
                        })
                        .child(format!("{} {label}", if focused { ">" } else { " " })),
                )
                .child(
                    div()
                        .flex_1()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .border_1()
                        .border_color(if focused {
                            rgba(theme::FOCUS_RING)
                        } else {
                            rgba(theme::TRANSPARENT)
                        })
                        .bg(if focused {
                            rgba(theme::RAISED_BG)
                        } else {
                            rgba(theme::TRANSPARENT)
                        })
                        .text_color(rgba(theme::BODY_TEXT))
                        .child(FieldHit::wrap(
                            MouseField::Sync(field),
                            hit_entity,
                            display_text,
                        )),
                )
                .when_some(extra, |el, btn| el.child(btn))
                .child(
                    div()
                        .text_sm()
                        .text_color(rgba(theme::HINT_TEXT))
                        .child(hint.to_string()),
                )
                .when_some(entity, move |this, entity| {
                    field_mouse(this, MouseField::Sync(field), entity)
                })
        };

        let browse_btn = div()
            .id("sync-pick-folder")
            .flex_shrink_0()
            .px_2()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
            .text_color(rgba(theme::BODY_TEXT))
            .child("browse")
            .when_some(entity_browse, |this, entity| {
                this.on_click(move |_ev, _window, cx| {
                    entity.update(cx, |view, cx| {
                        view.focus_sync_field(SyncField::Folder);
                        view.pick_sync_folder();
                        cx.notify();
                    });
                })
            })
            .into_any_element();

        let mut panel = prompt_panel()
            .child(div().text_color(rgba(theme::ACCENT)).child(vm.title))
            .child(cycle_field_row(
                "sync-field-mode",
                "mode",
                current_field == SyncField::Mode,
                vm.mode_text.to_string(),
                "h/l or click to switch",
                self.entity.clone(),
                |view| {
                    view.focus_sync_field(SyncField::Mode);
                    view.cycle_sync_mode(1);
                },
            ))
            .child(sync_row(
                "sync-field-folder",
                SyncField::Folder,
                "folder",
                vm.folder_text,
                "shared folder path",
                Some(browse_btn),
            ));

        if let Some(code_text) = vm.pairing_code_text {
            panel = panel.child(sync_row(
                "sync-field-code",
                SyncField::PairingCode,
                "code",
                code_text,
                "code from first device",
                None,
            ));
        }

        let panel = panel
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .id("confirm-sync-enable")
                            .flex_shrink_0()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::ACCENT))
                            .child(vm.confirm_label)
                            .when_some(entity_save, |this, entity| {
                                this.on_click(move |_ev, _window, cx| {
                                    entity.update(cx, |view, cx| {
                                        view.sync_save();
                                        cx.notify();
                                    });
                                })
                            }),
                    )
                    .child(
                        div()
                            .id("cancel-sync-enable")
                            .flex_shrink_0()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::STRONG_TEXT))
                            .child("Cancel")
                            .when_some(entity_cancel, |this, entity| {
                                this.on_click(move |_ev, _window, cx| {
                                    entity.update(cx, |view, cx| {
                                        view.close_sync_dialog();
                                        cx.notify();
                                    });
                                })
                            }),
                    ),
            )
            .child(
                div()
                    .pt_1()
                    .text_sm()
                    .text_color(rgba(theme::HINT_TEXT))
                    .child("type or paste · tab next field · h/l mode · enter enable · esc cancel"),
            );

        with_optional_error(panel, vm.error)
    }
}
