/* gui/app/render/home_sync.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The Home tab's SYNC section GPUI renderer (#176).

use super::super::TimetrackView;
use super::super::dialogs::sync::SyncMode;
use super::super::theme;
use super::home_model::SyncBannerVm;
use gpui::prelude::*;
use gpui::{ElementId, IntoElement, div, rgba};

impl TimetrackView {
    /// Folder sync (#176): compact enable/join links when off, and when on,
    /// per-device peer state, last-merge/repair honesty, and unresolved conflict
    /// review + restore.
    pub(super) fn render_sync(&self, sync: &SyncBannerVm) -> impl IntoElement {
        let SyncBannerVm::Enabled {
            show_repair,
            summary_text,
            missing_key_warning,
            needs_repair_warning,
            error_text,
            peers,
            conflicts,
        } = sync
        else {
            return self.render_sync_off();
        };

        let mut header = div()
            .flex()
            .items_center()
            .gap_3()
            .px_6()
            .pt_2()
            .child(
                div()
                    .text_sm()
                    .text_color(rgba(theme::MUTED_TEXT))
                    .child("SYNC"),
            )
            .child(
                self.sync_button("sync-now", "sync now", theme::BODY_TEXT, |view| {
                    view.sync_now();
                }),
            )
            .child(
                self.sync_button("sync-show-code", "show code", theme::BODY_TEXT, |view| {
                    view.sync_show_code();
                }),
            );

        if *show_repair {
            header = header.child(self.sync_button(
                "sync-repair",
                "repair",
                theme::WARNING,
                |view| view.sync_repair(),
            ));
        }

        header = header.child(
            self.sync_button("sync-unpair", "unpair", theme::DANGER, |view| {
                view.open_sync_unpair_confirm()
            }),
        );

        let mut body = div().flex().flex_col().px_6().child(
            div()
                .py_1()
                .text_sm()
                .text_color(rgba(theme::ROW_TEXT))
                .child(summary_text.clone()),
        );

        if *missing_key_warning {
            body = body.child(
                div()
                    .py_1()
                    .text_sm()
                    .text_color(rgba(theme::WARNING))
                    .child("⚠ sync key missing in OS credential store — re-pair or rotate key"),
            );
        }
        if *needs_repair_warning {
            body = body.child(
                div()
                    .py_1()
                    .text_sm()
                    .text_color(rgba(theme::WARNING))
                    .child("⚠ device fell behind (>90d or behind compaction) — click repair to pull-merge before publishing"),
            );
        }
        if let Some(err) = error_text {
            body = body.child(
                div()
                    .py_1()
                    .text_sm()
                    .text_color(rgba(theme::DANGER))
                    .child(err.clone()),
            );
        }

        for peer in peers {
            let mut row = div()
                .flex()
                .items_center()
                .gap_3()
                .py_1()
                .child(
                    div()
                        .flex_shrink_0()
                        .text_sm()
                        .text_color(rgba(theme::STRONG_TEXT))
                        .child(format!("peer {}", peer.short_id)),
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_sm()
                        .text_color(rgba(theme::MUTED_TEXT))
                        .child(peer.detail.clone()),
                );
            if let Some((badge, quarantined)) = peer.badge {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .text_sm()
                        .text_color(rgba(if quarantined {
                            theme::DANGER
                        } else {
                            theme::WARNING
                        }))
                        .child(badge),
                );
            }
            body = body.child(row);
            if let Some(warn) = &peer.warning {
                body = body.child(
                    div()
                        .pl_4()
                        .pb_1()
                        .text_sm()
                        .text_color(rgba(theme::WARNING))
                        .child(warn.clone()),
                );
            }
        }

        if !conflicts.is_empty() {
            body = body.child(
                div()
                    .pt_2()
                    .text_sm()
                    .text_color(rgba(theme::WARNING))
                    .child(format!("CONFLICTS ({})", conflicts.len())),
            );
            for conflict in conflicts {
                let conflict_id = conflict.id.clone();
                let entity_restore = self.entity.clone();
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .py_1()
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_sm()
                                .text_color(rgba(theme::MUTED_TEXT))
                                .child(conflict.kind.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_sm()
                                .text_color(rgba(theme::BODY_TEXT))
                                .child(conflict.description.clone()),
                        )
                        .child(
                            div()
                                .id(Self::source_button_id("restore-conflict", &conflict.id))
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_sm()
                                .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                                .text_color(rgba(theme::ACCENT))
                                .cursor_pointer()
                                .child("restore")
                                .on_click(move |_ev, _window, cx| {
                                    if let Some(entity) = entity_restore.clone() {
                                        let id = conflict_id.clone();
                                        entity.update(cx, |view, cx| {
                                            view.restore_sync_conflict(&id);
                                            cx.notify();
                                        });
                                    }
                                }),
                        ),
                );
            }
        }

        div().child(header).child(body).into_any_element()
    }

    fn render_sync_off(&self) -> gpui::AnyElement {
        let entity_enable = self.entity.clone();
        let entity_join = self.entity.clone();
        div()
            .flex()
            .items_center()
            .gap_3()
            .px_6()
            .pt_2()
            .child(
                div()
                    .text_sm()
                    .text_color(rgba(theme::MUTED_TEXT))
                    .child("SYNC"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgba(theme::HINT_TEXT))
                    .child("off"),
            )
            .child(
                div()
                    .id("sync-enable")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .text_color(rgba(theme::ACCENT))
                    .cursor_pointer()
                    .child("enable sync")
                    .on_click(move |_ev, _window, cx| {
                        if let Some(entity) = entity_enable.clone() {
                            entity.update(cx, |view, cx| {
                                view.open_sync_dialog(SyncMode::Create);
                                cx.notify();
                            });
                        }
                    }),
            )
            .child(
                div()
                    .id("sync-join")
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .text_sm()
                    .text_color(rgba(theme::ACCENT))
                    .cursor_pointer()
                    .child("join folder")
                    .on_click(move |_ev, _window, cx| {
                        if let Some(entity) = entity_join.clone() {
                            entity.update(cx, |view, cx| {
                                view.open_sync_dialog(SyncMode::Join);
                                cx.notify();
                            });
                        }
                    }),
            )
            .into_any_element()
    }

    fn sync_button(
        &self,
        id: &'static str,
        label: &'static str,
        color: u32,
        on_press: fn(&mut TimetrackView),
    ) -> impl IntoElement {
        let entity = self.entity.clone();
        div()
            .id(ElementId::from(id))
            .px_2()
            .py_1()
            .rounded_md()
            .text_sm()
            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
            .text_color(rgba(color))
            .cursor_pointer()
            .child(label)
            .on_click(move |_ev, _window, cx| {
                if let Some(entity) = entity.clone() {
                    entity.update(cx, |view, cx| {
                        on_press(view);
                        cx.notify();
                    });
                }
            })
    }
}
