/* gui/app/render/projects.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The Projects tab: spacious project cards with clickable colored pills,
//! week & all-time totals, and crisp ghost icon actions. Archived projects
//! stay listed because their history still counts (REQUIREMENTS §14).

use super::super::TimetrackView;
use super::super::icons::{Icon, icon};
use super::super::service::Action;
use super::super::theme::{Palette, ResolvedTheme};
use super::badge::{ghost_icon_button, project_pill};
use gpui::prelude::*;
use gpui::{ElementId, IntoElement, div, px, rgba};

/// The element id of one of a project's row buttons.
fn project_button_id(kind: &'static str, project_id: &str) -> ElementId {
    ElementId::from((ElementId::from(kind), project_id.to_string()))
}

impl TimetrackView {
    /// Projects: every project with its week and all-time totals, clickable
    /// colored pill, and crisp icon actions.
    pub(crate) fn render_projects(
        &self,
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        if self.connecting() {
            return self.render_connecting(palette).into_any_element();
        }
        let new_project = {
            let entity = self.entity.clone();
            div()
                .id("new-project")
                .flex()
                .items_center()
                .gap_1p5()
                .px_3()
                .py_1p5()
                .rounded_lg()
                .cursor_pointer()
                .bg(rgba(palette.action))
                .text_color(rgba(palette.on_action_text))
                .child(icon(Icon::Plus, 14.0, rgba(palette.on_action_text)))
                .child("New")
                .when_some(entity, |this, entity| {
                    this.on_click(move |_ev, _window, cx| {
                        entity.update(cx, |view, cx| {
                            view.open_project_prompt();
                            cx.notify();
                        });
                    })
                })
        };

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
                    .child(icon(Icon::Projects, 14.0, rgba(palette.muted_text)))
                    .child("PROJECTS"),
            )
            .child(new_project);

        if self.cache.snapshot.projects.is_empty() {
            let inner = div()
                .w_full()
                .max_w(px(740.))
                .mx_auto()
                .flex()
                .flex_col()
                .gap_4()
                .px_6()
                .py_5()
                .child(header)
                .child(
                    div()
                        .p_5()
                        .rounded_xl()
                        .bg(rgba(palette.card_bg))
                        .border_1()
                        .border_color(rgba(palette.border_subtle))
                        .text_sm()
                        .text_color(rgba(palette.hint_text))
                        .child("No projects yet"),
                );
            return div()
                .id("projects-scroll")
                .flex_1()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .child(inner)
                .into_any_element();
        }

        let hover_bg = rgba(palette.hover_bg);
        let rows = self.cache.snapshot.projects.iter().map(|p| {
            // Both columns come from the service's aggregates, never re-summed
            // here: the snapshot may carry only recent entries while the
            // aggregates cover the whole store.
            let (week, all) = self.cache.snapshot.project_totals(&p.id);
            let id_recolour = p.id.clone();
            let id_recolour_btn = p.id.clone();
            let id_rename = p.id.clone();
            let id_archive = p.id.clone();
            let id_delete = p.id.clone();
            let name = timetrack_core::sanitize_display(&p.name);

            let mut row = div()
                .flex()
                .items_center()
                .gap_3()
                .px_4()
                .py_3()
                .rounded_xl()
                .bg(rgba(palette.card_bg))
                .border_1()
                .border_color(rgba(palette.border_subtle))
                .hover(move |s| s.bg(hover_bg))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .flex_1()
                        .min_w_0()
                        .child(project_pill(
                            project_button_id("pill-project", &p.id),
                            name,
                            p.colour,
                            resolved_theme,
                            palette,
                            self.entity.clone(),
                            Some(Box::new(move |view| {
                                view.open_recolour_prompt(&id_recolour)
                            })),
                        ))
                        .when(p.archived, |el| {
                            el.child(
                                div()
                                    .px_2()
                                    .py_0p5()
                                    .rounded_full()
                                    .bg(rgba(palette.raised_bg))
                                    .text_sm()
                                    .text_color(rgba(palette.hint_text))
                                    .child("archived"),
                            )
                        }),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(90.))
                        .text_color(rgba(palette.accent))
                        .child(timetrack_core::format_duration(week)),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(90.))
                        .text_sm()
                        .text_color(rgba(palette.muted_text))
                        .child(timetrack_core::format_duration(all)),
                )
                .child(ghost_icon_button(
                    project_button_id("recolour-project", &p.id),
                    Icon::Palette,
                    14.0,
                    rgba(palette.body_text),
                    palette,
                    self.entity.clone(),
                    move |view| view.open_recolour_prompt(&id_recolour_btn),
                ))
                .child(ghost_icon_button(
                    project_button_id("edit-project", &p.id),
                    Icon::Edit,
                    14.0,
                    rgba(palette.body_text),
                    palette,
                    self.entity.clone(),
                    move |view| view.open_rename_prompt_for(&id_rename),
                ));

            if p.archived {
                row = row.child(ghost_icon_button(
                    project_button_id("unarchive", &p.id),
                    Icon::Unarchive,
                    14.0,
                    rgba(palette.action),
                    palette,
                    self.entity.clone(),
                    move |view| view.send(Action::UnarchiveProject(id_archive.clone())),
                ));
            } else {
                row = row.child(ghost_icon_button(
                    project_button_id("archive", &p.id),
                    Icon::Archive,
                    14.0,
                    rgba(palette.muted_text),
                    palette,
                    self.entity.clone(),
                    move |view| view.send(Action::ArchiveProject(id_archive.clone())),
                ));
            }

            row.child(ghost_icon_button(
                project_button_id("delete-project", &p.id),
                Icon::Trash,
                14.0,
                rgba(palette.danger),
                palette,
                self.entity.clone(),
                move |view| view.open_delete_project_confirm(&id_delete),
            ))
        });

        let inner = div()
            .w_full()
            .max_w(px(740.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap_4()
            .px_6()
            .py_5()
            .child(header)
            .child(div().flex().flex_col().gap_2p5().children(rows));

        div()
            .id("projects-scroll")
            .flex_1()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(inner)
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn two_projects_never_share_a_button_element_id() {
        assert_ne!(
            project_button_id("archive", "p1"),
            project_button_id("archive", "p2")
        );
        assert_ne!(
            project_button_id("archive", "imported"),
            project_button_id("archive", "other")
        );
        assert_ne!(
            project_button_id("archive", "imported"),
            project_button_id("unarchive", "imported"),
            "the two buttons of one project must differ too"
        );
        for kind in ["recolour-project", "delete-project", "edit-project"] {
            assert_ne!(
                project_button_id(kind, "p1"),
                project_button_id("archive", "p1")
            );
            assert_ne!(
                project_button_id(kind, "p1"),
                project_button_id("archive", "p2")
            );
        }
        assert_ne!(
            project_button_id("recolour-project", "p1"),
            project_button_id("delete-project", "p1")
        );
    }

    #[test]
    fn one_project_always_gets_the_same_button_element_id() {
        assert_eq!(
            project_button_id("archive", "p7"),
            project_button_id("archive", "p7")
        );
    }
}
