/* gui/app/render/home_sync.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Folder-sync card GPUI renderer (#176), hosted inside App Settings.

use super::super::TimetrackView;
use super::super::dialogs::sync::SyncMode;
use super::super::icons::{Icon, icon};
use super::super::theme::Palette;
use super::home_model::SyncBannerVm;
use gpui::prelude::*;
use gpui::{ElementId, IntoElement, div, rgba};

impl TimetrackView {
    /// Folder sync (#176): enable/join controls when off, or peer status,
    /// sync actions, and conflict review/restore when enabled.
    pub(super) fn render_sync(&self, sync: &SyncBannerVm, palette: &Palette) -> impl IntoElement {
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
            return self.render_sync_off(palette);
        };

        let mut actions = div()
            .flex()
            .items_center()
            .gap_2()
            .child(
                self.sync_button("sync-now", "Sync now", palette.body_text, palette, |view| {
                    view.sync_now()
                }),
            )
            .child(self.sync_button(
                "sync-show-code",
                "Code",
                palette.body_text,
                palette,
                |view| view.sync_show_code(),
            ));

        if *show_repair {
            actions = actions.child(self.sync_button(
                "sync-repair",
                "Repair",
                palette.warning,
                palette,
                |view| view.sync_repair(),
            ));
        }

        actions = actions.child(self.sync_button(
            "sync-unpair",
            "Unpair",
            palette.danger,
            palette,
            |view| view.open_sync_unpair_confirm(),
        ));

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(rgba(palette.muted_text))
                    .child(icon(Icon::Sync, 14.0, rgba(palette.muted_text)))
                    .child("FOLDER SYNC"),
            )
            .child(actions);

        let mut body = div().flex().flex_col().gap_1p5().child(
            div()
                .text_sm()
                .text_color(rgba(palette.row_text))
                .child(summary_text.clone()),
        );

        if *missing_key_warning {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(rgba(palette.warning))
                    .child("⚠ sync key missing in OS credential store — re-pair or rotate key"),
            );
        }
        if *needs_repair_warning {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(rgba(palette.warning))
                    .child("⚠ device fell behind (>90d or behind compaction) — click Repair"),
            );
        }
        if let Some(err) = error_text {
            body = body.child(
                div()
                    .text_sm()
                    .text_color(rgba(palette.danger))
                    .child(err.clone()),
            );
        }

        for peer in peers {
            let mut row = div()
                .flex()
                .items_center()
                .gap_3()
                .px_2p5()
                .py_1()
                .rounded_md()
                .bg(rgba(palette.raised_bg))
                .child(
                    div()
                        .flex_shrink_0()
                        .text_sm()
                        .text_color(rgba(palette.strong_text))
                        .child(format!("peer {}", peer.short_id)),
                )
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_sm()
                        .text_color(rgba(palette.muted_text))
                        .child(peer.detail.clone()),
                );
            if let Some((badge, quarantined)) = peer.badge {
                row = row.child(
                    div()
                        .flex_shrink_0()
                        .text_sm()
                        .text_color(rgba(if quarantined {
                            palette.danger
                        } else {
                            palette.warning
                        }))
                        .child(badge),
                );
            }
            body = body.child(row);
            if let Some(warn) = &peer.warning {
                body = body.child(
                    div()
                        .pl_3()
                        .text_sm()
                        .text_color(rgba(palette.warning))
                        .child(warn.clone()),
                );
            }
        }

        if !conflicts.is_empty() {
            body = body.child(
                div()
                    .pt_2()
                    .text_sm()
                    .text_color(rgba(palette.warning))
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
                        .px_2p5()
                        .py_1()
                        .rounded_md()
                        .bg(rgba(palette.raised_bg))
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_sm()
                                .text_color(rgba(palette.muted_text))
                                .child(conflict.kind.clone()),
                        )
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_sm()
                                .text_color(rgba(palette.body_text))
                                .child(conflict.description.clone()),
                        )
                        .child(
                            div()
                                .id(Self::source_button_id("restore-conflict", &conflict.id))
                                .px_2()
                                .py_1()
                                .rounded_md()
                                .text_sm()
                                .bg(rgba(palette.neutral_button_bg))
                                .text_color(rgba(palette.accent))
                                .cursor_pointer()
                                .child("Restore")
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

        div()
            .flex()
            .flex_col()
            .gap_3()
            .child(header)
            .child(body)
            .into_any_element()
    }

    fn render_sync_off(&self, palette: &Palette) -> gpui::AnyElement {
        let entity_enable = self.entity.clone();
        let entity_join = self.entity.clone();
        div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(rgba(palette.muted_text))
                    .child(icon(Icon::Sync, 14.0, rgba(palette.muted_text)))
                    .child("FOLDER SYNC · off"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .id("sync-enable")
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .bg(rgba(palette.neutral_button_bg))
                            .text_color(rgba(palette.accent))
                            .cursor_pointer()
                            .child("Enable")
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
                            .px_2p5()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .bg(rgba(palette.neutral_button_bg))
                            .text_color(rgba(palette.accent))
                            .cursor_pointer()
                            .child("Join")
                            .on_click(move |_ev, _window, cx| {
                                if let Some(entity) = entity_join.clone() {
                                    entity.update(cx, |view, cx| {
                                        view.open_sync_dialog(SyncMode::Join);
                                        cx.notify();
                                    });
                                }
                            }),
                    ),
            )
            .into_any_element()
    }

    fn sync_button(
        &self,
        id: &'static str,
        label: &'static str,
        color: u32,
        palette: &Palette,
        on_press: fn(&mut TimetrackView),
    ) -> impl IntoElement {
        let entity = self.entity.clone();
        div()
            .id(ElementId::from(id))
            .px_2p5()
            .py_1()
            .rounded_md()
            .text_sm()
            .bg(rgba(palette.neutral_button_bg))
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
