/* gui/app/render/prompts/forms.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Form prompt panels: entry, split, project, recolour (with basic swatch
//! selector), source, and sync.

use super::super::super::TimetrackView;
use super::super::super::dialogs::entry::{DialogField, EntryDialog};
use super::super::super::dialogs::project::ProjectPrompt;
use super::super::super::dialogs::recolour::{COLOR_PRESETS, RecolourPrompt};
use super::super::super::dialogs::source::{SourceDialog, SourceField};
use super::super::super::dialogs::split::SplitPrompt;
use super::super::super::dialogs::sync::{SyncDialog, SyncField};
use super::super::super::display_tz;
use super::super::super::icons::{Icon, icon};
use super::super::super::mouse::{FieldHit, MouseField, field_mouse};
use super::super::super::theme::{Palette, ResolvedTheme};
use super::super::badge::project_pill;
use super::super::prompts_model::{
    build_entry_dialog_vm, build_project_prompt_vm, build_recolour_prompt_vm,
    build_source_dialog_vm, build_split_prompt_vm, build_sync_dialog_vm,
};
use super::prompt_panel;

use gpui::prelude::*;
use gpui::{AnyElement, Div, ElementId, Entity, IntoElement, div, px, rgb, rgba};

/// Shared editable text row with focus indicator, mouse hit-testing, and hint.
#[allow(clippy::too_many_arguments)]
fn mouse_text_row(
    id: &'static str,
    label: &str,
    focused: bool,
    display_text: String,
    hint: String,
    mouse_field: MouseField,
    palette: &Palette,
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
                .w(px(100.))
                .text_color(if focused {
                    rgba(palette.selected_text)
                } else {
                    rgba(palette.muted_text)
                })
                .child(format!("{} {label}", if focused { ">" } else { " " })),
        )
        .child(
            div()
                .flex_1()
                .px_2p5()
                .py_1()
                .rounded_lg()
                .border_1()
                .border_color(if focused {
                    rgba(palette.focus_ring)
                } else {
                    rgba(palette.border_subtle)
                })
                .bg(if focused {
                    rgba(palette.raised_bg)
                } else {
                    rgba(palette.transparent)
                })
                .text_color(rgba(palette.body_text))
                .child(FieldHit::wrap(mouse_field, hit_entity, display_text)),
        )
        .child(
            div()
                .text_sm()
                .text_color(rgba(palette.hint_text))
                .child(hint),
        )
        .when_some(entity, move |this, entity| {
            field_mouse(this, mouse_field, entity)
        })
}

/// Shared cycling selector row (`‹ value ›`) for non-text fields.
#[allow(clippy::too_many_arguments)]
fn cycle_field_row(
    id: &'static str,
    label: &str,
    focused: bool,
    value: String,
    hint: &str,
    palette: &Palette,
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
                .w(px(100.))
                .text_color(if focused {
                    rgba(palette.selected_text)
                } else {
                    rgba(palette.muted_text)
                })
                .child(format!("{} {label}", if focused { ">" } else { " " })),
        )
        .child(
            div()
                .id(id)
                .flex_1()
                .px_2p5()
                .py_1()
                .rounded_lg()
                .cursor_pointer()
                .border_1()
                .border_color(if focused {
                    rgba(palette.focus_ring)
                } else {
                    rgba(palette.border_subtle)
                })
                .bg(if focused {
                    rgba(palette.raised_bg)
                } else {
                    rgba(palette.transparent)
                })
                .text_color(rgba(palette.body_text))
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
                .text_color(rgba(palette.hint_text))
                .child(hint.to_string()),
        )
}

fn with_optional_error(panel: Div, error: Option<String>, palette: &Palette) -> Div {
    match error {
        Some(err) => panel.child(div().pt_1().text_color(rgba(palette.warning)).child(err)),
        None => panel,
    }
}

impl TimetrackView {
    /// The manual-entry dialog (REQUIREMENTS §5 methods 1 and 2, one form).
    pub(super) fn render_entry_dialog(
        &self,
        dlg: &EntryDialog,
        palette: &Palette,
    ) -> impl IntoElement {
        let tz = display_tz(&self.cache.snapshot);
        let vm = build_entry_dialog_vm(dlg, &tz);
        let current_field = dlg.field;

        let mut panel = prompt_panel(palette)
            .child(div().text_color(rgba(palette.accent)).child(vm.title))
            .child(mouse_text_row(
                "dialog-field-description",
                "what",
                current_field == DialogField::Description,
                vm.description_text,
                "optional".to_string(),
                MouseField::Entry(DialogField::Description),
                palette,
                self.entity.clone(),
            ));

        if let Some((chosen, focused)) = vm.project_choice {
            panel = panel.child(cycle_field_row(
                "dialog-project-cycle",
                "project",
                focused,
                chosen,
                "h/l or click",
                palette,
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
                palette,
                self.entity.clone(),
            ))
            .child(mouse_text_row(
                "dialog-field-end",
                "end",
                current_field == DialogField::End,
                vm.end_text,
                vm.end_hint,
                MouseField::Entry(DialogField::End),
                palette,
                self.entity.clone(),
            ))
            .child(
                div()
                    .pt_1()
                    .text_sm()
                    .text_color(rgba(palette.hint_text))
                    .child("tab next · enter save · esc cancel"),
            );
        with_optional_error(panel, vm.error, palette)
    }

    /// The split prompt: one moment field.
    pub(super) fn render_split_prompt(
        &self,
        prompt: &SplitPrompt,
        palette: &Palette,
    ) -> impl IntoElement {
        let vm = build_split_prompt_vm(prompt);
        let panel = prompt_panel(palette)
            .child(div().text_color(rgba(palette.accent)).child(vm.title))
            .child(mouse_text_row(
                "split-field-at",
                "at",
                true,
                vm.value_text,
                "(-90, 90, now, HH:MM)".to_string(),
                MouseField::Split,
                palette,
                self.entity.clone(),
            ))
            .child(
                div()
                    .pt_1()
                    .text_sm()
                    .text_color(rgba(palette.hint_text))
                    .child("enter split · esc cancel"),
            );
        with_optional_error(panel, vm.error, palette)
    }

    /// The project prompt: one name field.
    pub(super) fn render_project_prompt(
        &self,
        prompt: &ProjectPrompt,
        palette: &Palette,
    ) -> impl IntoElement {
        let vm = build_project_prompt_vm(prompt);
        let panel = prompt_panel(palette)
            .child(div().text_color(rgba(palette.accent)).child(vm.title))
            .child(mouse_text_row(
                "project-field-name",
                "name",
                true,
                vm.value_text,
                "e.g. Work".to_string(),
                MouseField::Project,
                palette,
                self.entity.clone(),
            ))
            .child(
                div()
                    .pt_1()
                    .text_sm()
                    .text_color(rgba(palette.hint_text))
                    .child("enter save · esc cancel"),
            );
        with_optional_error(panel, vm.error, palette)
    }

    /// The recolour prompt (#104): live pill preview, 12 clickable preset
    /// swatches + clear button, and manual hex entry.
    pub(super) fn render_recolour_prompt(
        &self,
        prompt: &RecolourPrompt,
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        let vm = build_recolour_prompt_vm(prompt);
        let mut swatches = div().flex().items_center().flex_wrap().gap_2();
        for (i, (_name, preset)) in COLOR_PRESETS.iter().enumerate() {
            let selected = vm.preview_colour == Some(*preset);
            let entity = self.entity.clone();
            let chosen = *preset;
            swatches = swatches.child(
                div()
                    .id(ElementId::from(("recolour-swatch", i as u64)))
                    .w(px(24.))
                    .h(px(24.))
                    .rounded_full()
                    .bg(rgb(chosen))
                    .border_2()
                    .border_color(if selected {
                        rgba(palette.selected_text)
                    } else {
                        rgba(palette.transparent)
                    })
                    .cursor_pointer()
                    .when_some(entity, move |el, entity| {
                        el.on_click(move |_ev, _window, cx| {
                            entity.update(cx, |view, cx| {
                                view.select_recolour_preset(Some(chosen));
                                cx.notify();
                            });
                        })
                    }),
            );
        }

        let clear_selected = vm.preview_colour.is_none();
        swatches = swatches.child(
            div()
                .id("recolour-swatch-clear")
                .flex()
                .items_center()
                .justify_center()
                .w(px(24.))
                .h(px(24.))
                .rounded_full()
                .bg(rgba(palette.raised_bg))
                .border_2()
                .border_color(if clear_selected {
                    rgba(palette.selected_text)
                } else {
                    rgba(palette.border_subtle)
                })
                .cursor_pointer()
                .child(icon(Icon::Close, 12.0, rgba(palette.muted_text)))
                .when_some(self.entity.clone(), |el, entity| {
                    el.on_click(move |_ev, _window, cx| {
                        entity.update(cx, |view, cx| {
                            view.select_recolour_preset(None);
                            cx.notify();
                        });
                    })
                }),
        );

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .child(div().text_color(rgba(palette.accent)).child(vm.title))
            .child(project_pill(
                ElementId::from("recolour-preview-pill"),
                vm.project_name,
                vm.preview_colour,
                resolved_theme,
                palette,
                None,
                None,
            ));

        let actions = div()
            .flex()
            .items_center()
            .gap_2()
            .pt_1()
            .child(
                div()
                    .id("recolour-save")
                    .px_3()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgba(palette.action))
                    .text_color(rgba(palette.on_action_text))
                    .child("Save")
                    .when_some(self.entity.clone(), |el, entity| {
                        el.on_click(move |_ev, _window, cx| {
                            entity.update(cx, |view, cx| {
                                view.save_recolour_prompt();
                                cx.notify();
                            });
                        })
                    }),
            )
            .child(
                div()
                    .id("recolour-cancel")
                    .px_3()
                    .py_1p5()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgba(palette.neutral_button_bg))
                    .text_color(rgba(palette.strong_text))
                    .child("Cancel")
                    .when_some(self.entity.clone(), |el, entity| {
                        el.on_click(move |_ev, _window, cx| {
                            entity.update(cx, |view, cx| {
                                view.cancel_recolour_prompt();
                                cx.notify();
                            });
                        })
                    }),
            );

        let panel = prompt_panel(palette)
            .child(header)
            .child(swatches)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .child(
                        div()
                            .w(px(70.))
                            .text_color(rgba(palette.muted_text))
                            .child("hex"),
                    )
                    .child(
                        div()
                            .flex_1()
                            .px_2p5()
                            .py_1()
                            .rounded_lg()
                            .border_1()
                            .border_color(rgba(palette.focus_ring))
                            .bg(rgba(palette.raised_bg))
                            .text_color(rgba(palette.body_text))
                            .child(vm.value_text),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgba(palette.hint_text))
                            .child("RRGGBB · empty clears"),
                    ),
            )
            .child(actions);
        with_optional_error(panel, vm.error, palette)
    }

    /// The source dialog (#153).
    pub(super) fn render_source_dialog(
        &self,
        dlg: &SourceDialog,
        palette: &Palette,
    ) -> impl IntoElement {
        let vm = build_source_dialog_vm(dlg);
        let current_field = dlg.field;
        let mut panel = prompt_panel(palette)
            .child(div().text_color(rgba(palette.accent)).child(vm.title))
            .child(cycle_field_row(
                "source-field-kind",
                "kind",
                current_field == SourceField::Kind,
                vm.kind_text,
                "h/l or click",
                palette,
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
                palette,
                self.entity.clone(),
            ))
            .child(mouse_text_row(
                "source-field-label",
                "label",
                current_field == SourceField::Label,
                vm.label_text,
                "optional".to_string(),
                MouseField::Source(SourceField::Label),
                palette,
                self.entity.clone(),
            ))
            .child(cycle_field_row(
                "source-field-project",
                "project",
                current_field == SourceField::Project,
                vm.project_text,
                "h/l or click",
                palette,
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
                    "user",
                    current_field == SourceField::Username,
                    vm.username_text,
                    "or user@ in URL".to_string(),
                    MouseField::Source(SourceField::Username),
                    palette,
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
                                .w(px(100.))
                                .text_color(if secret_focused {
                                    rgba(palette.selected_text)
                                } else {
                                    rgba(palette.muted_text)
                                })
                                .child(format!(
                                    "{} password",
                                    if secret_focused { ">" } else { " " }
                                )),
                        )
                        .child(
                            div()
                                .flex_1()
                                .px_2p5()
                                .py_1()
                                .rounded_lg()
                                .border_1()
                                .border_color(if secret_focused {
                                    rgba(palette.focus_ring)
                                } else {
                                    rgba(palette.border_subtle)
                                })
                                .bg(if secret_focused {
                                    rgba(palette.raised_bg)
                                } else {
                                    rgba(palette.transparent)
                                })
                                .text_color(rgba(palette.body_text))
                                .child(vm.secret_text),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(rgba(palette.hint_text))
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
                    "h/l or click",
                    palette,
                    self.entity.clone(),
                    |view| {
                        view.focus_source_field(SourceField::RemoveCredential);
                        view.toggle_source_remove_credential();
                    },
                ));
            }
        }

        let panel = panel.child(
            div()
                .pt_1()
                .text_sm()
                .text_color(rgba(palette.hint_text))
                .child("tab next · enter save · esc cancel"),
        );
        with_optional_error(panel, vm.error, palette)
    }

    /// Folder-sync setup dialog (#176).
    pub(super) fn render_sync_dialog(
        &self,
        dlg: &SyncDialog,
        palette: &Palette,
    ) -> impl IntoElement {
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
                        .w(px(100.))
                        .text_color(if focused {
                            rgba(palette.selected_text)
                        } else {
                            rgba(palette.muted_text)
                        })
                        .child(format!("{} {label}", if focused { ">" } else { " " })),
                )
                .child(
                    div()
                        .flex_1()
                        .px_2p5()
                        .py_1()
                        .rounded_lg()
                        .border_1()
                        .border_color(if focused {
                            rgba(palette.focus_ring)
                        } else {
                            rgba(palette.border_subtle)
                        })
                        .bg(if focused {
                            rgba(palette.raised_bg)
                        } else {
                            rgba(palette.transparent)
                        })
                        .text_color(rgba(palette.body_text))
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
                        .text_color(rgba(palette.hint_text))
                        .child(hint.to_string()),
                )
                .when_some(entity, move |this, entity| {
                    field_mouse(this, MouseField::Sync(field), entity)
                })
        };

        let browse_btn = div()
            .id("sync-pick-folder")
            .flex_shrink_0()
            .px_2p5()
            .py_1()
            .rounded_md()
            .cursor_pointer()
            .bg(rgba(palette.neutral_button_bg))
            .text_color(rgba(palette.body_text))
            .child("Browse")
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

        let mut panel = prompt_panel(palette)
            .child(div().text_color(rgba(palette.accent)).child(vm.title))
            .child(cycle_field_row(
                "sync-field-mode",
                "mode",
                current_field == SyncField::Mode,
                vm.mode_text.to_string(),
                "h/l or click",
                palette,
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
                "shared folder",
                Some(browse_btn),
            ));

        if let Some(code_text) = vm.pairing_code_text {
            panel = panel.child(sync_row(
                "sync-field-code",
                SyncField::PairingCode,
                "code",
                code_text,
                "pairing code",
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
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(palette.action))
                            .text_color(rgba(palette.on_action_text))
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
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(palette.neutral_button_bg))
                            .text_color(rgba(palette.strong_text))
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
                    .text_color(rgba(palette.hint_text))
                    .child("tab next · enter enable · esc cancel"),
            );

        with_optional_error(panel, vm.error, palette)
    }
}
