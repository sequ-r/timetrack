/* gui/app/render/settings.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! App Settings page: Appearance (System / Light / Dark), Calendar Sources,
//! and Folder Sync. Keeping sources & sync here keeps Home calm and centered.

use super::super::TimetrackView;
use super::super::icons::{Icon, icon};
use super::super::service::Action;
use super::super::theme::{Palette, ResolvedTheme, ThemePreference};
use super::badge::{ghost_icon_button, project_pill, section_card};
use super::home_model::{SourceRowVm, build_home_model};
use gpui::prelude::*;
use gpui::{ElementId, IntoElement, div, px, rgba};

impl TimetrackView {
    /// Render the centered, spacious App Settings view toggled from the
    /// titlebar gear button (or `,`).
    pub(crate) fn render_settings(
        &self,
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        let vm = build_home_model(
            &self.cache,
            &self.entry_filter,
            self.project_cursor,
            self.selected,
        );

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_color(rgba(palette.strong_text))
                    .child(icon(Icon::Settings, 16.0, rgba(palette.accent)))
                    .child("Settings"),
            )
            .child(ghost_icon_button(
                ElementId::from("close-settings"),
                Icon::Close,
                14.0,
                rgba(palette.muted_text),
                palette,
                self.entity.clone(),
                |view| {
                    view.settings_open = false;
                },
            ));

        let inner = div()
            .w_full()
            .max_w(px(740.))
            .mx_auto()
            .flex()
            .flex_col()
            .gap_5()
            .px_6()
            .py_5()
            .child(header)
            .child(self.render_appearance_card(palette))
            .child(self.render_settings_sources_card(&vm.sources, resolved_theme, palette))
            .child(section_card(palette).child(self.render_sync(&vm.sync, palette)));

        div()
            .id("settings-scroll")
            .flex_1()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(inner)
            .into_any_element()
    }

    fn render_appearance_card(&self, palette: &Palette) -> impl IntoElement {
        let mut options = div().flex().items_center().gap_2p5();
        for (pref, kind, id) in [
            (ThemePreference::System, Icon::Monitor, "theme-system"),
            (ThemePreference::Light, Icon::Sun, "theme-light"),
            (ThemePreference::Dark, Icon::Moon, "theme-dark"),
        ] {
            let active = self.theme_pref == pref;
            let text_color = if active {
                rgba(palette.selected_text)
            } else {
                rgba(palette.row_text)
            };
            let hover_bg = rgba(palette.hover_bg);
            let entity = self.entity.clone();
            options = options.child(
                div()
                    .id(id)
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .rounded_lg()
                    .border_1()
                    .border_color(if active {
                        rgba(palette.focus_ring)
                    } else {
                        rgba(palette.border_subtle)
                    })
                    .bg(if active {
                        rgba(palette.raised_bg)
                    } else {
                        rgba(palette.transparent)
                    })
                    .text_color(text_color)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .child(icon(kind, 14.0, text_color))
                    .child(pref.label())
                    .when_some(entity, move |el, entity| {
                        el.on_click(move |_ev, _window, cx| {
                            entity.update(cx, |view, cx| {
                                view.set_theme_preference(pref);
                                cx.notify();
                            });
                        })
                    }),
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
                    .child(icon(Icon::Palette, 14.0, rgba(palette.muted_text)))
                    .child("APPEARANCE"),
            )
            .child(options)
    }

    fn render_settings_sources_card(
        &self,
        sources: &[SourceRowVm],
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_2();
        if sources.is_empty() {
            list = list.child(
                div()
                    .py_1()
                    .text_sm()
                    .text_color(rgba(palette.hint_text))
                    .child("No sources yet"),
            );
        }
        for src in sources {
            let edit_id = src.id.clone();
            let refresh_id = src.id.clone();
            let remove_id = src.id.clone();
            let credential = src.caldav_credential.map(|has_credential| {
                icon(
                    if has_credential {
                        Icon::Check
                    } else {
                        Icon::Alert
                    },
                    14.0,
                    rgba(if has_credential {
                        palette.action
                    } else {
                        palette.warning
                    }),
                )
            });
            let mapping_pill = match &src.project_name {
                Some(name) => project_pill(
                    Self::source_button_id("src-project", &src.id),
                    name.clone(),
                    src.project_colour,
                    resolved_theme,
                    palette,
                    None,
                    None,
                )
                .into_any_element(),
                None => div()
                    .text_sm()
                    .text_color(rgba(palette.hint_text))
                    .child("unmapped")
                    .into_any_element(),
            };

            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_3()
                    .py_2()
                    .rounded_lg()
                    .bg(rgba(palette.raised_bg))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_color(rgba(palette.strong_text))
                                            .child(src.label.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .text_color(rgba(palette.muted_text))
                                            .child(src.kind.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_sm()
                                    .text_color(rgba(palette.hint_text))
                                    .child(src.locator.clone()),
                            ),
                    )
                    .child(mapping_pill)
                    .when_some(credential, |el, badge| el.child(badge))
                    .child(ghost_icon_button(
                        Self::source_button_id("refresh-source", &src.id),
                        Icon::Refresh,
                        14.0,
                        rgba(palette.body_text),
                        palette,
                        self.entity.clone(),
                        move |view| {
                            view.send(Action::RefreshSources {
                                id: Some(refresh_id.clone()),
                            });
                        },
                    ))
                    .child(ghost_icon_button(
                        Self::source_button_id("edit-source", &src.id),
                        Icon::Edit,
                        14.0,
                        rgba(palette.body_text),
                        palette,
                        self.entity.clone(),
                        move |view| view.open_source_edit(&edit_id),
                    ))
                    .child(ghost_icon_button(
                        Self::source_button_id("remove-source", &src.id),
                        Icon::Trash,
                        14.0,
                        rgba(palette.danger),
                        palette,
                        self.entity.clone(),
                        move |view| view.open_source_remove_confirm(&remove_id),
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
                    .child("CALENDAR SOURCES"),
            )
            .child(ghost_icon_button(
                ElementId::from("add-source"),
                Icon::Plus,
                14.0,
                rgba(palette.accent),
                palette,
                self.entity.clone(),
                |view| view.open_source_dialog(),
            ));

        section_card(palette).child(header).child(list)
    }
}
