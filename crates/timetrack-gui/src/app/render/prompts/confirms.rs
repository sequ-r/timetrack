/* gui/app/render/prompts/confirms.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Confirmation banners and the pairing-code modal.

use super::super::super::TimetrackView;
use super::super::super::dialogs::delete::DeleteConfirm;
use super::super::super::dialogs::delete_project::DeleteProjectConfirm;
use super::super::super::dialogs::merge::MergeConfirm;
use super::super::super::dialogs::source::SourceRemoveConfirm;
use super::super::super::dialogs::sync::{SyncCodeDialog, SyncUnpairConfirm};
use super::super::super::theme::Palette;
use super::super::prompts_model::build_sync_code_dialog_vm;
use super::prompt_panel;

use gpui::prelude::*;
use gpui::{Div, Entity, IntoElement, Rgba, div, rgba};

/// One confirmation banner: the summary line, then Confirm and Cancel buttons.
#[allow(clippy::too_many_arguments)]
fn confirm_banner(
    summary: String,
    confirm_id: &'static str,
    confirm_label: &'static str,
    confirm_bg: Rgba,
    cancel_id: &'static str,
    palette: &Palette,
    entity: Option<Entity<TimetrackView>>,
    on_confirm: fn(&mut TimetrackView),
    on_cancel: fn(&mut TimetrackView),
) -> Div {
    let confirm_entity = entity.clone();
    prompt_panel(palette)
        .child(div().text_color(rgba(palette.accent)).child(summary))
        .child(
            div()
                .flex()
                .gap_2()
                .pt_2()
                .child(
                    div()
                        .id(confirm_id)
                        .flex_shrink_0()
                        .px_3()
                        .py_1p5()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(confirm_bg)
                        .text_color(rgba(palette.on_action_text))
                        .child(confirm_label)
                        .when_some(confirm_entity, move |this, entity| {
                            this.on_click(move |_ev, _window, cx| {
                                entity.update(cx, |view, cx| {
                                    on_confirm(view);
                                    cx.notify();
                                });
                            })
                        }),
                )
                .child(
                    div()
                        .id(cancel_id)
                        .flex_shrink_0()
                        .px_3()
                        .py_1p5()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgba(palette.neutral_button_bg))
                        .text_color(rgba(palette.strong_text))
                        .child("Cancel")
                        .when_some(entity, move |this, entity| {
                            this.on_click(move |_ev, _window, cx| {
                                entity.update(cx, |view, cx| {
                                    on_cancel(view);
                                    cx.notify();
                                });
                            })
                        }),
                ),
        )
}

impl TimetrackView {
    pub(super) fn render_merge_confirm(
        &self,
        confirm: &MergeConfirm,
        palette: &Palette,
    ) -> impl IntoElement {
        confirm_banner(
            confirm.summary.clone(),
            "confirm-merge",
            "Merge",
            rgba(palette.action),
            "cancel-merge",
            palette,
            self.entity.clone(),
            TimetrackView::confirm_merge,
            TimetrackView::cancel_merge,
        )
    }

    pub(super) fn render_delete_confirm(
        &self,
        confirm: &DeleteConfirm,
        palette: &Palette,
    ) -> impl IntoElement {
        confirm_banner(
            confirm.summary.clone(),
            "confirm-delete-entry",
            "Delete",
            rgba(palette.danger),
            "cancel-delete-entry",
            palette,
            self.entity.clone(),
            TimetrackView::confirm_delete,
            TimetrackView::cancel_delete,
        )
    }

    pub(super) fn render_delete_project_confirm(
        &self,
        confirm: &DeleteProjectConfirm,
        palette: &Palette,
    ) -> impl IntoElement {
        confirm_banner(
            confirm.summary.clone(),
            "confirm-delete-project",
            "Delete project",
            rgba(palette.danger),
            "cancel-delete-project",
            palette,
            self.entity.clone(),
            TimetrackView::confirm_delete_project,
            TimetrackView::cancel_delete_project,
        )
    }

    pub(super) fn render_source_remove_confirm(
        &self,
        confirm: &SourceRemoveConfirm,
        palette: &Palette,
    ) -> impl IntoElement {
        confirm_banner(
            confirm.summary.clone(),
            "confirm-remove-source",
            "Remove source",
            rgba(palette.danger),
            "cancel-remove-source",
            palette,
            self.entity.clone(),
            TimetrackView::confirm_source_remove,
            TimetrackView::cancel_source_remove,
        )
    }

    /// Pairing-code modal (#176).
    pub(super) fn render_sync_code_dialog(
        &self,
        dlg: &SyncCodeDialog,
        palette: &Palette,
    ) -> impl IntoElement {
        let vm = build_sync_code_dialog_vm(dlg);
        let entity_copy = self.entity.clone();
        let entity_rotate = self.entity.clone();
        let entity_close = self.entity.clone();
        prompt_panel(palette)
            .child(div().text_color(rgba(palette.accent)).child(vm.title))
            .child(
                div()
                    .mt_1()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(rgba(palette.raised_bg))
                    .text_color(rgba(palette.selected_text))
                    .child(vm.code),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgba(palette.hint_text))
                    .child("Enter this code on another device joining the same sync folder."),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_1()
                    .child(
                        div()
                            .id("sync-code-copy")
                            .flex_shrink_0()
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(palette.neutral_button_bg))
                            .text_color(rgba(palette.accent))
                            .child(vm.copy_label)
                            .when_some(entity_copy, |this, entity| {
                                this.on_click(move |_ev, _window, cx| {
                                    entity.update(cx, |view, cx| {
                                        view.copy_sync_code(cx);
                                        cx.notify();
                                    });
                                })
                            }),
                    )
                    .child(
                        div()
                            .id("sync-code-rotate")
                            .flex_shrink_0()
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(palette.neutral_button_bg))
                            .text_color(rgba(palette.warning))
                            .child("Rotate key")
                            .when_some(entity_rotate, |this, entity| {
                                this.on_click(move |_ev, _window, cx| {
                                    entity.update(cx, |view, cx| {
                                        view.rotate_sync_key();
                                        cx.notify();
                                    });
                                })
                            }),
                    )
                    .child(
                        div()
                            .id("sync-code-close")
                            .flex_shrink_0()
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(palette.neutral_button_bg))
                            .text_color(rgba(palette.strong_text))
                            .child("Close")
                            .when_some(entity_close, |this, entity| {
                                this.on_click(move |_ev, _window, cx| {
                                    entity.update(cx, |view, cx| {
                                        view.close_sync_code_dialog();
                                        cx.notify();
                                    });
                                })
                            }),
                    ),
            )
    }

    /// Confirmation banner for unpairing folder sync (#176).
    pub(super) fn render_sync_unpair_confirm(
        &self,
        confirm: &SyncUnpairConfirm,
        palette: &Palette,
    ) -> impl IntoElement {
        let entity_keep = self.entity.clone();
        let entity_delete = self.entity.clone();
        let entity_cancel = self.entity.clone();
        prompt_panel(palette)
            .child(
                div()
                    .text_color(rgba(palette.accent))
                    .child(confirm.summary.clone()),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .id("confirm-unpair-keep")
                            .flex_shrink_0()
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(palette.neutral_button_bg))
                            .text_color(rgba(palette.strong_text))
                            .child("Keep file & unpair")
                            .when_some(entity_keep, |this, entity| {
                                this.on_click(move |_ev, _window, cx| {
                                    entity.update(cx, |view, cx| {
                                        view.confirm_sync_unpair(false);
                                        cx.notify();
                                    });
                                })
                            }),
                    )
                    .child(
                        div()
                            .id("confirm-unpair-delete")
                            .flex_shrink_0()
                            .px_3()
                            .py_1p5()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(palette.danger))
                            .text_color(rgba(palette.on_action_text))
                            .child("Delete device file & unpair")
                            .when_some(entity_delete, |this, entity| {
                                this.on_click(move |_ev, _window, cx| {
                                    entity.update(cx, |view, cx| {
                                        view.confirm_sync_unpair(true);
                                        cx.notify();
                                    });
                                })
                            }),
                    )
                    .child(
                        div()
                            .id("cancel-unpair")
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
                                        view.cancel_sync_unpair();
                                        cx.notify();
                                    });
                                })
                            }),
                    ),
            )
    }
}
