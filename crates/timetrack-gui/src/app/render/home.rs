/* gui/app/render/home.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The Home tab: the week total first, then quick add, then projects, then
//! recent entries. Everything below the total is deliberately quieter.

use std::time::Duration;

use super::super::TimetrackView;
use super::super::{service::Action, theme};
use super::home_model::{
    EntryRowVm, HomeViewModel, PROJECT_BAR_TRACK_PX, ProjectRowVm, SourceRowVm, SuggestionRowVm,
    build_home_model,
};
use gpui::prelude::*;
use gpui::{Animation, AnimationExt as _, ElementId, IntoElement, div, ease_out_quint, px, rgba};
use timetrack_core::QUICK_ADD_MS;

#[cfg(test)]
pub(crate) use super::home_model::filtered_entry_indices;

impl TimetrackView {
    /// Snapshot indices of the entries the active filter keeps, in
    /// snapshot order. The cursor (`selected`) is a position in this
    /// list, and every entry action translates it first (#131).
    pub(crate) fn visible_entry_indices(&self) -> Vec<usize> {
        super::home_model::filtered_entry_indices(&self.cache.snapshot, &self.entry_filter.query)
    }

    /// Home: the week total first, then quick add, then projects, then recent
    /// entries. Everything below the total is deliberately quieter.
    pub(crate) fn render_home(&self) -> impl IntoElement {
        if self.connecting() {
            return self.render_connecting().into_any_element();
        }
        let vm = build_home_model(
            &self.cache,
            &self.entry_filter,
            self.project_cursor,
            self.selected,
        );
        let motion = theme::motion_enabled();

        let hero = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1()
            .px_6()
            .pt_6()
            .pb_4()
            .child(
                div()
                    .text_size(px(72.))
                    .text_color(rgba(theme::SELECTED_TEXT))
                    .child(vm.week_total_text.clone())
                    .with_animation(
                        ElementId::from(("hero-total", vm.week_total_ms as u64)),
                        Animation::new(Duration::from_millis(theme::HERO_PULSE_MS))
                            .with_easing(ease_out_quint()),
                        move |el, delta| {
                            el.opacity(if motion {
                                theme::hero_opacity(delta)
                            } else {
                                1.0
                            })
                        },
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgba(theme::MUTED_TEXT))
                    .child(vm.week_subtitle.clone()),
            );

        let warning = div()
            .px_6()
            .pb_1()
            .text_sm()
            .text_color(rgba(theme::WARNING))
            .child(vm.over_24h_warning.clone().unwrap_or_default());

        div()
            .id("home-scroll")
            .flex_1()
            .flex_col()
            .overflow_y_scroll()
            .child(hero)
            .child(warning)
            .child(self.render_quick_add(&vm))
            .child(self.render_suggestions(&vm.suggestions))
            .child(self.render_sources(&vm.sources))
            .child(self.render_sync(&vm.sync))
            .child(render_week_by_project(&vm.projects))
            .child(render_filter(vm.filter_line.as_deref()))
            .child(self.render_entries(&vm))
            .into_any_element()
    }

    /// The 5/15/30/60 row, naming the project it will go to.
    fn render_quick_add(&self, vm: &HomeViewModel) -> impl IntoElement {
        let mut row = div().flex().items_center().gap_2().px_6().py_3();
        row = row.child(
            div()
                .text_sm()
                .text_color(rgba(theme::MUTED_TEXT))
                .child("add time"),
        );
        for ms in QUICK_ADD_MS {
            let target = vm.quick_add_project_id.clone();
            row = row.child(
                div()
                    .id(ElementId::from(("quick", ms as u64)))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgba(theme::ACTION))
                    .text_color(rgba(theme::SELECTED_TEXT))
                    .when(target.is_none(), |this| this.cursor_default())
                    .when(target.is_some(), |this| this.cursor_pointer())
                    .child(format!("{}m", ms / 60_000))
                    .when(target.is_some(), move |el| {
                        let entity = self.entity.clone();
                        el.on_click(move |_ev, _window, cx| {
                            let project = target.clone().expect("checked above");
                            if let Some(entity) = entity.clone() {
                                entity.update(cx, |view, cx| {
                                    view.send(Action::QuickAdd { project, ms });
                                    cx.notify();
                                });
                            }
                        })
                    }),
            );
        }
        row.child(
            div()
                .text_sm()
                .text_color(rgba(theme::ROW_TEXT))
                .child(format!("→ {}", vm.quick_add_project_name)),
        )
    }

    /// Pending external suggestions (§19).
    fn render_suggestions(&self, suggestions: &[SuggestionRowVm]) -> impl IntoElement {
        if suggestions.is_empty() {
            return div().into_any_element();
        }
        let mut list = div().flex().flex_col();
        for (i, s) in suggestions.iter().enumerate() {
            let add_id = s.id.clone();
            let skip_id = s.id.clone();
            let entity_add = self.entity.clone();
            let entity_skip = self.entity.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(150.))
                            .text_sm()
                            .text_color(rgba(theme::ROW_TEXT))
                            .child(s.started_text.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(90.))
                            .text_color(rgba(theme::ACCENT))
                            .child(s.duration_text.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(rgba(theme::BODY_TEXT))
                            .child(s.title.clone()),
                    )
                    .child(
                        div()
                            .id(ElementId::from(("suggest-add", i as u64)))
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgba(theme::ACTION))
                            .text_color(rgba(theme::SELECTED_TEXT))
                            .cursor_pointer()
                            .child("add")
                            .on_click(move |_ev, _window, cx| {
                                if let Some(entity) = entity_add.clone() {
                                    let id = add_id.clone();
                                    entity.update(cx, |view, cx| {
                                        view.send(Action::ConfirmSuggestion(id));
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .child(
                        div()
                            .id(ElementId::from(("suggest-skip", i as u64)))
                            .px_3()
                            .py_1()
                            .rounded_md()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::BODY_TEXT))
                            .cursor_pointer()
                            .child("skip")
                            .on_click(move |_ev, _window, cx| {
                                if let Some(entity) = entity_skip.clone() {
                                    let id = skip_id.clone();
                                    entity.update(cx, |view, cx| {
                                        view.send(Action::DismissSuggestion(id));
                                        cx.notify();
                                    });
                                }
                            }),
                    ),
            );
        }
        let entity = self.entity.clone();
        div()
            .child(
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
                            .child("FROM YOUR CALENDARS"),
                    )
                    .child(
                        div()
                            .id("suggestions-refresh")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgba(theme::ACCENT))
                            .cursor_pointer()
                            .child("refresh")
                            .on_click(move |_ev, _window, cx| {
                                if let Some(entity) = entity.clone() {
                                    entity.update(cx, |view, cx| {
                                        view.send(Action::RefreshSources { id: None });
                                        cx.notify();
                                    });
                                }
                            }),
                    ),
            )
            .child(div().px_6().child(list))
            .into_any_element()
    }

    pub(super) fn source_button_id(kind: &'static str, source_id: &str) -> ElementId {
        ElementId::from((ElementId::from(kind), source_id.to_string()))
    }

    /// Registered external sources (#153).
    fn render_sources(&self, sources: &[SourceRowVm]) -> impl IntoElement {
        let mut list = div().flex().flex_col();
        if sources.is_empty() {
            list = list.child(
                div()
                    .py_2()
                    .text_color(rgba(theme::HINT_TEXT))
                    .child("No sources yet — add one to suggest calendar events."),
            );
        }
        for src in sources {
            let edit_id = src.id.clone();
            let refresh_id = src.id.clone();
            let remove_id = src.id.clone();
            let entity_edit = self.entity.clone();
            let entity_refresh = self.entity.clone();
            let entity_remove = self.entity.clone();
            let credential = src.caldav_credential.map(|has_credential| {
                div()
                    .flex_shrink_0()
                    .text_sm()
                    .text_color(rgba(if has_credential {
                        theme::MUTED_TEXT
                    } else {
                        theme::WARNING
                    }))
                    .child(if has_credential {
                        "credential set"
                    } else {
                        "no credential"
                    })
            });
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_1()
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(130.))
                            .truncate()
                            .text_color(rgba(theme::STRONG_TEXT))
                            .child(src.label.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(70.))
                            .text_sm()
                            .text_color(rgba(theme::MUTED_TEXT))
                            .child(src.kind.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .text_color(rgba(theme::ROW_TEXT))
                            .child(src.locator.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(130.))
                            .truncate()
                            .text_sm()
                            .text_color(rgba(theme::MUTED_TEXT))
                            .child(src.mapping.clone()),
                    )
                    .when_some(credential, |el, badge| el.child(badge))
                    .child(
                        div()
                            .id(Self::source_button_id("edit-source", &src.id))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::BODY_TEXT))
                            .cursor_pointer()
                            .child("edit")
                            .on_click(move |_ev, _window, cx| {
                                if let Some(entity) = entity_edit.clone() {
                                    let id = edit_id.clone();
                                    entity.update(cx, |view, cx| {
                                        view.open_source_edit(&id);
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .child(
                        div()
                            .id(Self::source_button_id("refresh-source", &src.id))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::BODY_TEXT))
                            .cursor_pointer()
                            .child("refresh")
                            .on_click(move |_ev, _window, cx| {
                                if let Some(entity) = entity_refresh.clone() {
                                    let id = refresh_id.clone();
                                    entity.update(cx, |view, cx| {
                                        view.send(Action::RefreshSources { id: Some(id) });
                                        cx.notify();
                                    });
                                }
                            }),
                    )
                    .child(
                        div()
                            .id(Self::source_button_id("remove-source", &src.id))
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .bg(rgba(theme::NEUTRAL_BUTTON_BG))
                            .text_color(rgba(theme::DANGER))
                            .cursor_pointer()
                            .child("remove")
                            .on_click(move |_ev, _window, cx| {
                                if let Some(entity) = entity_remove.clone() {
                                    let id = remove_id.clone();
                                    entity.update(cx, |view, cx| {
                                        view.open_source_remove_confirm(&id);
                                        cx.notify();
                                    });
                                }
                            }),
                    ),
            );
        }
        let entity = self.entity.clone();
        div()
            .child(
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
                            .child("SOURCES"),
                    )
                    .child(
                        div()
                            .id("add-source")
                            .px_2()
                            .py_1()
                            .rounded_md()
                            .text_sm()
                            .text_color(rgba(theme::ACCENT))
                            .cursor_pointer()
                            .child("add source")
                            .on_click(move |_ev, _window, cx| {
                                if let Some(entity) = entity.clone() {
                                    entity.update(cx, |view, cx| {
                                        view.open_source_dialog();
                                        cx.notify();
                                    });
                                }
                            }),
                    ),
            )
            .child(div().px_6().child(list))
            .into_any_element()
    }

    /// Recent entries.
    fn render_entries(&self, vm: &HomeViewModel) -> impl IntoElement {
        let load_more = vm.load_more_label.as_ref().map(|label| {
            let entity = self.entity.clone();
            div()
                .id("load-more-entries")
                .px_6()
                .py_2()
                .text_sm()
                .text_color(rgba(theme::ACCENT))
                .cursor_pointer()
                .child(label.clone())
                .on_click(move |_ev, _window, cx| {
                    if let Some(entity) = entity.clone() {
                        entity.update(cx, |view, cx| {
                            view.send(Action::LoadMoreEntries);
                            cx.notify();
                        });
                    }
                })
        });

        if vm.entries.is_empty() {
            return div()
                .flex()
                .flex_col()
                .child(
                    div()
                        .px_6()
                        .py_3()
                        .text_color(rgba(theme::HINT_TEXT))
                        .child(vm.empty_entries_message),
                )
                .when_some(load_more, |el, btn| el.child(btn))
                .into_any_element();
        }

        let rows = vm.entries.iter().map(render_entry_row);

        div()
            .px_6()
            .pt_2()
            .pb_1()
            .text_sm()
            .text_color(rgba(theme::MUTED_TEXT))
            .child("RECENT ENTRIES  (+ = QUICK ADD)")
            .child(div().flex().flex_col().children(rows))
            .when_some(load_more, |el, btn| el.child(btn))
            .into_any_element()
    }
}

fn render_week_by_project(projects: &[ProjectRowVm]) -> impl IntoElement {
    let mut list = div().flex().flex_col();
    if projects.is_empty() {
        list = list.child(
            div()
                .py_2()
                .text_color(rgba(theme::HINT_TEXT))
                .child("No projects yet — add one on the Projects tab."),
        );
    }
    for row in projects {
        list = list.child(
            div()
                .flex()
                .items_center()
                .gap_3()
                .py_1()
                .child(
                    div()
                        .flex_1()
                        .truncate()
                        .text_color(rgba(theme::STRONG_TEXT))
                        .child(row.name.clone()),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(PROJECT_BAR_TRACK_PX))
                        .h(px(8.))
                        .rounded_md()
                        .bg(rgba(theme::RAISED_BG))
                        .child(
                            div()
                                .w(px(row.bar_width_px))
                                .h_full()
                                .rounded_md()
                                .bg(rgba(theme::ACCENT)),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(110.))
                        .text_color(rgba(theme::ACCENT))
                        .child(row.duration_text.clone()),
                ),
        );
    }

    div()
        .child(
            div()
                .px_6()
                .pt_2()
                .text_sm()
                .text_color(rgba(theme::MUTED_TEXT))
                .child("THIS WEEK BY PROJECT"),
        )
        .child(div().px_6().child(list))
}

fn render_filter(filter_line: Option<&str>) -> impl IntoElement {
    let Some(text) = filter_line else {
        return div().into_any_element();
    };
    div()
        .px_6()
        .py_1()
        .text_sm()
        .text_color(rgba(theme::MUTED_TEXT))
        .child(text.to_string())
        .into_any_element()
}

fn render_entry_row(row: &EntryRowVm) -> impl IntoElement {
    div()
        .flex()
        .items_center()
        .gap_3()
        .px_6()
        .py_1()
        .bg(if row.selected {
            rgba(theme::RAISED_BG)
        } else {
            rgba(theme::TRANSPARENT)
        })
        .child(
            div()
                .flex_shrink_0()
                .w_4()
                .text_color(rgba(theme::ACTION))
                .child(if row.is_quick_add { "+" } else { " " }),
        )
        .child(
            div()
                .flex_shrink_0()
                .w(px(110.))
                .text_color(rgba(theme::ACCENT))
                .child(row.duration_text.clone()),
        )
        .child(
            div()
                .flex_shrink_0()
                .w(px(160.))
                .truncate()
                .text_color(rgba(theme::ROW_TEXT))
                .child(row.project_name.clone()),
        )
        .child(
            div()
                .flex_1()
                .truncate()
                .text_color(rgba(theme::BODY_TEXT))
                .child(row.label.clone()),
        )
}
