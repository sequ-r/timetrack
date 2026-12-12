/* gui/app/render/home.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The Home tab: centered big-clock week total first, then calm control-plane
//! quick-add dock + colored project pill, optional pending suggestions,
//! colored weekly project breakdown, and recent entries.

use std::time::Duration;

use super::super::TimetrackView;
use super::super::icons::{Icon, icon};
use super::super::state::newest_quick_add;
use super::super::theme::{
    Palette, ResolvedTheme, hero_opacity, motion_enabled, project_badge_style,
};
use super::super::{service::Action, theme};
use super::badge::{ghost_icon_button, icon_button, project_pill, section_card};
use super::home_model::{
    EntryRowVm, HomeViewModel, PROJECT_BAR_TRACK_PX, ProjectRowVm, SuggestionRowVm,
    build_home_model,
};
use gpui::prelude::*;
use gpui::{Animation, AnimationExt as _, ElementId, IntoElement, div, ease_out_quint, px, rgba};
use timetrack_core::QUICK_ADD_MS;

#[cfg(test)]
pub(crate) use super::home_model::filtered_entry_indices;

impl TimetrackView {
    /// Snapshot indices of the entries the active filter keeps, in snapshot order (#131).
    pub(crate) fn visible_entry_indices(&self) -> Vec<usize> {
        super::home_model::filtered_entry_indices(&self.cache.snapshot, &self.entry_filter.query)
    }

    /// Home: centered big-clock tracker hero, compact icon dock, and spacious
    /// hairline cards below.
    pub(crate) fn render_home(
        &self,
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        if self.connecting() {
            return self.render_connecting(palette).into_any_element();
        }
        let vm = build_home_model(
            &self.cache,
            &self.entry_filter,
            self.project_cursor,
            self.selected,
        );
        let motion = motion_enabled();

        let mut hero = div()
            .flex()
            .flex_col()
            .items_center()
            .gap_1p5()
            .px_6()
            .pt_6()
            .pb_3()
            .child(
                div()
                    .text_size(px(72.))
                    .text_color(rgba(palette.selected_text))
                    .child(vm.week_total_text.clone())
                    .with_animation(
                        ElementId::from(("hero-total", vm.week_total_ms as u64)),
                        Animation::new(Duration::from_millis(theme::HERO_PULSE_MS))
                            .with_easing(ease_out_quint()),
                        move |el, delta| el.opacity(if motion { hero_opacity(delta) } else { 1.0 }),
                    ),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgba(palette.muted_text))
                    .child(vm.week_subtitle.clone()),
            );

        if let Some(alert) = vm.over_24h_warning.as_ref().or(vm.sync_alert.as_ref()) {
            let entity = self.entity.clone();
            let open_settings_on_click = vm.over_24h_warning.is_none();
            let hover_bg = rgba(palette.hover_bg);
            hero = hero.child(
                div()
                    .id("home-alert-pill")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_2p5()
                    .py_0p5()
                    .rounded_full()
                    .border_1()
                    .border_color(rgba(palette.border_subtle))
                    .bg(rgba(palette.card_bg))
                    .text_sm()
                    .text_color(rgba(palette.warning))
                    .child(icon(Icon::Alert, 13.0, rgba(palette.warning)))
                    .child(alert.clone())
                    .when(open_settings_on_click, |el| {
                        el.cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .when_some(entity, |el, entity| {
                                el.on_click(move |_ev, _window, cx| {
                                    entity.update(cx, |view, cx| {
                                        view.settings_open = true;
                                        cx.notify();
                                    });
                                })
                            })
                    }),
            );
        }

        let inner = div()
            .w_full()
            .max_w(px(740.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap_5()
            .px_6()
            .pb_6()
            .child(hero)
            .child(self.render_quick_add(&vm, resolved_theme, palette))
            .child(self.render_suggestions(&vm.suggestions, palette))
            .child(self.render_week_by_project(&vm.projects, resolved_theme, palette))
            .child(self.render_entries(&vm, resolved_theme, palette));

        div()
            .id("home-scroll")
            .flex_1()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(inner)
            .into_any_element()
    }

    /// Centered 5/15/30/60 quick-add dock, hairline dividers, +/undo icons,
    /// and clickable colored active project selector.
    fn render_quick_add(
        &self,
        vm: &HomeViewModel,
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        let mut row = div()
            .flex()
            .items_center()
            .justify_center()
            .flex_wrap()
            .gap_2()
            .py_1();

        for ms in QUICK_ADD_MS {
            let target = vm.quick_add_project_id.clone();
            row = row.child(
                div()
                    .id(ElementId::from(("quick", ms as u64)))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .bg(rgba(palette.action))
                    .text_color(rgba(palette.on_action_text))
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

        let hairline = || {
            div()
                .w(px(1.))
                .h(px(18.))
                .mx_1()
                .bg(rgba(palette.border_subtle))
        };

        row = row
            .child(hairline())
            .child(ghost_icon_button(
                ElementId::from("home-add-entry"),
                Icon::Plus,
                14.0,
                rgba(palette.body_text),
                palette,
                self.entity.clone(),
                |view| view.open_new_dialog(),
            ))
            .when(vm.has_quick_add_to_undo, |el| {
                el.child(ghost_icon_button(
                    ElementId::from("home-undo-quick"),
                    Icon::Undo,
                    14.0,
                    rgba(palette.body_text),
                    palette,
                    self.entity.clone(),
                    |view| {
                        if let Some(id) = newest_quick_add(&view.cache.snapshot) {
                            view.send(Action::UndoQuickAdd(id));
                        }
                    },
                ))
            })
            .child(hairline());

        let project_selector = div()
            .flex()
            .items_center()
            .gap_1()
            .child(ghost_icon_button(
                ElementId::from("home-prev-project"),
                Icon::ChevronLeft,
                13.0,
                rgba(palette.muted_text),
                palette,
                self.entity.clone(),
                |view| view.cycle_active_project(-1),
            ))
            .child(project_pill(
                ElementId::from("home-active-project"),
                vm.quick_add_project_name.clone(),
                vm.quick_add_project_colour,
                resolved_theme,
                palette,
                self.entity.clone(),
                vm.quick_add_project_id.clone().map(|id| {
                    let b: Box<dyn Fn(&mut TimetrackView)> =
                        Box::new(move |view| view.open_recolour_prompt(&id));
                    b
                }),
            ))
            .child(ghost_icon_button(
                ElementId::from("home-next-project"),
                Icon::ChevronRight,
                13.0,
                rgba(palette.muted_text),
                palette,
                self.entity.clone(),
                |view| view.cycle_active_project(1),
            ));

        row.child(project_selector)
    }

    /// Pending external suggestions (§19) — only shown when items exist.
    fn render_suggestions(
        &self,
        suggestions: &[SuggestionRowVm],
        palette: &Palette,
    ) -> impl IntoElement {
        if suggestions.is_empty() {
            return div().into_any_element();
        }
        let mut list = div().flex().flex_col().gap_2();
        for (i, s) in suggestions.iter().enumerate() {
            let add_id = s.id.clone();
            let skip_id = s.id.clone();
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_2p5()
                    .py_1p5()
                    .rounded_lg()
                    .bg(rgba(palette.raised_bg))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_sm()
                            .text_color(rgba(palette.row_text))
                            .child(s.started_text.clone()),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(80.))
                            .text_color(rgba(palette.accent))
                            .child(s.duration_text.clone()),
                    )
                    .child(
                        div()
                            .flex_1()
                            .truncate()
                            .text_color(rgba(palette.body_text))
                            .child(s.title.clone()),
                    )
                    .child(icon_button(
                        ElementId::from(("suggest-add", i as u64)),
                        Icon::Check,
                        rgba(palette.action),
                        rgba(palette.on_action_text),
                        rgba(palette.action),
                        self.entity.clone(),
                        move |view| view.send(Action::ConfirmSuggestion(add_id.clone())),
                    ))
                    .child(ghost_icon_button(
                        ElementId::from(("suggest-skip", i as u64)),
                        Icon::Close,
                        14.0,
                        rgba(palette.muted_text),
                        palette,
                        self.entity.clone(),
                        move |view| view.send(Action::DismissSuggestion(skip_id.clone())),
                    )),
            );
        }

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
                    .child(icon(Icon::Calendar, 14.0, rgba(palette.muted_text)))
                    .child("CALENDAR"),
            )
            .child(ghost_icon_button(
                ElementId::from("suggestions-refresh"),
                Icon::Refresh,
                14.0,
                rgba(palette.accent),
                palette,
                self.entity.clone(),
                |view| view.send(Action::RefreshSources { id: None }),
            ));

        section_card(palette)
            .child(header)
            .child(list)
            .into_any_element()
    }

    pub(super) fn source_button_id(kind: &'static str, source_id: &str) -> ElementId {
        ElementId::from((ElementId::from(kind), source_id.to_string()))
    }

    fn render_week_by_project(
        &self,
        projects: &[ProjectRowVm],
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_2p5();
        if projects.is_empty() {
            list = list.child(
                div()
                    .py_1()
                    .text_sm()
                    .text_color(rgba(palette.hint_text))
                    .child("No projects yet"),
            );
        }
        for row in projects {
            let pid = row.id.clone();
            let style = project_badge_style(row.colour, resolved_theme, palette);
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .py_0p5()
                    .child(div().flex_1().min_w_0().child(project_pill(
                        Self::source_button_id("home-project", &row.id),
                        row.name.clone(),
                        row.colour,
                        resolved_theme,
                        palette,
                        self.entity.clone(),
                        Some(Box::new(move |view| view.open_recolour_prompt(&pid))),
                    )))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(PROJECT_BAR_TRACK_PX))
                            .h(px(6.))
                            .rounded_full()
                            .bg(rgba(palette.raised_bg))
                            .child(
                                div()
                                    .w(px(row.bar_width_px))
                                    .h_full()
                                    .rounded_full()
                                    .bg(style.bar),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(86.))
                            .text_color(rgba(palette.strong_text))
                            .child(row.duration_text.clone()),
                    ),
            );
        }

        section_card(palette)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_sm()
                    .text_color(rgba(palette.muted_text))
                    .child(icon(Icon::Projects, 14.0, rgba(palette.muted_text)))
                    .child("THIS WEEK"),
            )
            .child(list)
    }

    /// Recent entries card.
    fn render_entries(
        &self,
        vm: &HomeViewModel,
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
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
                    .child(icon(Icon::Clock, 14.0, rgba(palette.muted_text)))
                    .child("RECENT"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(ghost_icon_button(
                        ElementId::from("home-search-entries"),
                        Icon::Search,
                        14.0,
                        rgba(palette.muted_text),
                        palette,
                        self.entity.clone(),
                        |view| view.entry_filter.editing = true,
                    ))
                    .child(ghost_icon_button(
                        ElementId::from("home-header-add"),
                        Icon::Plus,
                        14.0,
                        rgba(palette.accent),
                        palette,
                        self.entity.clone(),
                        |view| view.open_new_dialog(),
                    )),
            );

        let load_more = vm.load_more_label.as_ref().map(|label| {
            let entity = self.entity.clone();
            div()
                .id("load-more-entries")
                .pt_2()
                .text_sm()
                .text_color(rgba(palette.accent))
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

        let mut card = section_card(palette).child(header);
        if let Some(filter) = vm.filter_line.as_deref() {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_2p5()
                    .py_1()
                    .rounded_md()
                    .bg(rgba(palette.raised_bg))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(rgba(palette.muted_text))
                            .child(filter.to_string()),
                    )
                    .child(ghost_icon_button(
                        ElementId::from("clear-entry-filter"),
                        Icon::Close,
                        13.0,
                        rgba(palette.muted_text),
                        palette,
                        self.entity.clone(),
                        |view| {
                            view.entry_filter.clear();
                            view.selected = 0;
                        },
                    )),
            );
        }

        if vm.entries.is_empty() {
            return card
                .child(
                    div()
                        .py_2()
                        .text_sm()
                        .text_color(rgba(palette.hint_text))
                        .child(vm.empty_entries_message),
                )
                .when_some(load_more, |el, btn| el.child(btn))
                .into_any_element();
        }

        let rows = vm.entries.iter().enumerate().map(|(idx, row)| {
            render_entry_row(idx, row, resolved_theme, palette, self.entity.clone())
        });

        card.child(div().flex().flex_col().gap_1().children(rows))
            .when_some(load_more, |el, btn| el.child(btn))
            .into_any_element()
    }
}

fn render_entry_row(
    idx: usize,
    row: &EntryRowVm,
    resolved_theme: ResolvedTheme,
    palette: &Palette,
    entity: Option<gpui::Entity<TimetrackView>>,
) -> impl IntoElement {
    let hover_bg = rgba(palette.hover_bg);
    let click_entity = entity.clone();
    let edit_entity = entity.clone();
    let delete_entity = entity;
    div()
        .id(ElementId::from(("entry-row", idx as u64)))
        .flex()
        .items_center()
        .gap_3()
        .px_2p5()
        .py_1p5()
        .rounded_lg()
        .cursor_pointer()
        .bg(if row.selected {
            rgba(palette.raised_bg)
        } else {
            rgba(palette.transparent)
        })
        .hover(move |s| s.bg(hover_bg))
        .when_some(click_entity, |el, entity| {
            el.on_click(move |ev, _window, cx| {
                entity.update(cx, |view, cx| {
                    view.selected = idx;
                    if ev.click_count() == 2 {
                        view.open_edit_dialog();
                    }
                    cx.notify();
                });
            })
        })
        .child(
            div()
                .flex_shrink_0()
                .w_3()
                .text_color(rgba(palette.action))
                .child(if row.is_quick_add { "+" } else { " " }),
        )
        .child(
            div()
                .flex_shrink_0()
                .w(px(82.))
                .text_color(rgba(palette.accent))
                .child(row.duration_text.clone()),
        )
        .child(project_pill(
            ElementId::from(("entry-proj", idx as u64)),
            row.project_name.clone(),
            row.project_colour,
            resolved_theme,
            palette,
            None,
            None,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_color(rgba(palette.body_text))
                .child(row.label.clone()),
        )
        .when(row.selected, |el| {
            el.child(ghost_icon_button(
                ElementId::from(("entry-edit", idx as u64)),
                Icon::Edit,
                13.0,
                rgba(palette.muted_text),
                palette,
                edit_entity,
                move |view| {
                    view.selected = idx;
                    view.open_edit_dialog();
                },
            ))
            .child(ghost_icon_button(
                ElementId::from(("entry-delete", idx as u64)),
                Icon::Trash,
                13.0,
                rgba(palette.danger),
                palette,
                delete_entity,
                move |view| {
                    view.selected = idx;
                    view.open_delete_confirm();
                },
            ))
        })
}
