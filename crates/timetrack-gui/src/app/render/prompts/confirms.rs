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
use super::super::super::theme;
use super::super::prompts_model::build_sync_code_dialog_vm;
use super::prompt_panel;

use gpui::prelude::*;
use gpui::{Div, Entity, IntoElement, Rgba, div, rgba};

/// One confirmation banner: the summary line, then Confirm and Cancel
/// buttons under it.
#[allow(clippy::too_many_arguments)]
fn confirm_banner(
    summary: String,
    confirm_id: &'static str,
    confirm_label: &'static str,
    confirm_bg: Rgba,
    cancel_id: &'static str,
    entity: Option<Entity<TimetrackView>>,
    on_confirm: fn(&mut TimetrackView),
    on_cancel: fn(&mut TimetrackView),
) -> Div {
    let confirm_entity = entity.clone();
    prompt_panel()
        .child(div().text_color(rgba(theme::ACCENT)).child(summary))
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
                        .py_2()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(confirm_bg)
                        .text_color(rgba(theme::SELECTED_TEXT))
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
                        .py_2()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                        .text_color(rgba(theme::STRONG_TEXT))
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
    pub(super) fn render_merge_confirm(&self, confirm: &MergeConfirm) -> impl IntoElement {
        confirm_banner(
            confirm.summary.clone(),
            "confirm-merge",
            "Merge",
            rgba(theme::ACTION),
            "cancel-merge",
            self.entity.clone(),
            TimetrackView::confirm_merge,
            TimetrackView::cancel_merge,
        )
    }

    pub(super) fn render_delete_confirm(&self, confirm: &DeleteConfirm) -> impl IntoElement {
        confirm_banner(
            confirm.summary.clone(),
            "confirm-delete-entry",
            "Delete",
            rgba(theme::DANGER),
            "cancel-delete-entry",
            self.entity.clone(),
            TimetrackView::confirm_delete,
            TimetrackView::cancel_delete,
        )
    }

    pub(super) fn render_delete_project_confirm(
        &self,
        confirm: &DeleteProjectConfirm,
    ) -> impl IntoElement {
        confirm_banner(
            confirm.summary.clone(),
            "confirm-delete-project",
            "Delete project",
            rgba(theme::DANGER),
            "cancel-delete-project",
            self.entity.clone(),
            TimetrackView::confirm_delete_project,
            TimetrackView::cancel_delete_project,
        )
    }

    pub(super) fn render_source_remove_confirm(
        &self,
        confirm: &SourceRemoveConfirm,
    ) -> impl IntoElement {
        confirm_banner(
            confirm.summary.clone(),
            "confirm-remove-source",
            "Remove source",
            rgba(theme::DANGER),
            "cancel-remove-source",
            self.entity.clone(),
            TimetrackView::confirm_source_remove,
            TimetrackView::cancel_source_remove,
        )
    }

    /// Pairing-code modal (#176): displays the active key for pairing a new
    /// device and offers clipboard copy and key rotation.
    pub(super) fn render_sync_code_dialog(&self, dlg: &SyncCodeDialog) -> impl IntoElement {
        let vm = build_sync_code_dialog_vm(dlg);
        let entity_copy = self.entity.clone();
        let entity_rotate = self.entity.clone();
        let entity_close = self.entity.clone();
        prompt_panel()
            .child(div().text_color(rgba(theme::ACCENT)).child(vm.title))
            .child(
                div()
                    .mt_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .bg(rgba(theme::RAISED_BG))
                    .text_color(rgba(theme::SELECTED_TEXT))
                    .child(vm.code),
            )
            .child(
                div()
                    .pt_1()
                    .text_sm()
                    .text_color(rgba(theme::HINT_TEXT))
                    .child("Enter this code on another device joining the same sync folder."),
            )
            .child(
                div()
                    .flex()
                    .gap_2()
                    .pt_2()
                    .child(
                        div()
                            .id("sync-code-copy")
                            .flex_shrink_0()
                            .px_3()
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::ACCENT))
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
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::WARNING))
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
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::STRONG_TEXT))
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
    ) -> impl IntoElement {
        let entity_keep = self.entity.clone();
        let entity_delete = self.entity.clone();
        let entity_cancel = self.entity.clone();
        prompt_panel()
            .child(
                div()
                    .text_color(rgba(theme::ACCENT))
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
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::STRONG_TEXT))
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
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(theme::DANGER))
                            .text_color(rgba(theme::SELECTED_TEXT))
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
                            .py_2()
                            .rounded_md()
                            .cursor_pointer()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::STRONG_TEXT))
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
