/* gui/app/render/shell.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The window shell around the tab content: the integrated titlebar (drag
//! handle, icon tab strip, settings button and window controls) and a
//! Zed-style bottom status bar.

use super::super::TimetrackView;
use super::super::chrome::{maximize_icon, titlebar_drag, window_button};
use super::super::icons::{Icon, icon};
use super::super::tabs::Tab;
use super::super::theme::{Palette, ThemePreference};
use gpui::prelude::*;
use gpui::{ElementId, IntoElement, Window, WindowControlArea, div, px, rgba};

fn tab_icon(tab: Tab) -> Icon {
    match tab {
        Tab::Home => Icon::Clock,
        Tab::Projects => Icon::Projects,
        Tab::Export => Icon::Export,
    }
}

fn theme_icon(pref: ThemePreference) -> Icon {
    match pref {
        ThemePreference::System => Icon::Monitor,
        ThemePreference::Light => Icon::Sun,
        ThemePreference::Dark => Icon::Moon,
    }
}

impl TimetrackView {
    /// The pre-snapshot placeholder every tab shows instead of data.
    pub(crate) fn render_connecting(&self, palette: &Palette) -> impl IntoElement {
        div()
            .flex_1()
            .px_6()
            .pt_6()
            .text_color(rgba(palette.hint_text))
            .child("Connecting…")
    }

    /// The integrated titlebar: drag handle, tab strip, settings gear button,
    /// and minimize/maximize/close window controls.
    pub(crate) fn render_titlebar(&self, window: &Window, palette: &Palette) -> impl IntoElement {
        let mut row = div()
            .flex()
            .items_center()
            .gap_1p5()
            .px_3()
            .py_2()
            .bg(rgba(palette.panel_bg))
            .border_b_1()
            .border_color(rgba(palette.border_subtle))
            .when(!window.is_maximized(), |el| el.rounded_t_xl());
        row = row.child(titlebar_drag("titlebar-drag", false, "TimeTrack", palette));
        for tab in Tab::all() {
            let is_selected = !self.settings_open && tab == self.tab;
            let text_color = if is_selected {
                rgba(palette.selected_text)
            } else {
                rgba(palette.muted_text)
            };
            let hover_bg = rgba(palette.hover_bg);
            let entity = self.entity.clone();
            row = row.child(
                div()
                    .id(ElementId::from(tab.label()))
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_3()
                    .py_1()
                    .rounded_lg()
                    .cursor_pointer()
                    .bg(if is_selected {
                        rgba(palette.raised_bg)
                    } else {
                        rgba(palette.transparent)
                    })
                    .text_color(text_color)
                    .child(icon(tab_icon(tab), 14.0, text_color))
                    .child(tab.label())
                    .when(!is_selected, move |el| {
                        el.hover(move |s| s.bg(hover_bg))
                            .when_some(entity, move |el, entity| {
                                el.on_click(move |_ev, _window, cx| {
                                    entity.update(cx, |view, cx| {
                                        view.settings_open = false;
                                        view.tab = tab;
                                        if view.tab == Tab::Export {
                                            view.request_export_preview(true);
                                        }
                                        cx.notify();
                                    });
                                })
                            })
                    }),
            );
        }
        row = row.child(titlebar_drag("titlebar-spacer", true, "", palette));
        let settings_color = if self.settings_open {
            rgba(palette.selected_text)
        } else {
            rgba(palette.muted_text)
        };
        let settings_hover = rgba(palette.hover_bg);
        let settings_entity = self.entity.clone();
        row = row.child(
            div()
                .id("open-settings")
                .flex()
                .items_center()
                .justify_center()
                .px_2p5()
                .py_1p5()
                .rounded_lg()
                .cursor_pointer()
                .bg(if self.settings_open {
                    rgba(palette.raised_bg)
                } else {
                    rgba(palette.transparent)
                })
                .hover(move |s| s.bg(settings_hover))
                .child(icon(Icon::Settings, 15.0, settings_color))
                .when_some(settings_entity, |el, entity| {
                    el.on_click(move |_ev, _window, cx| {
                        entity.update(cx, |view, cx| {
                            view.toggle_settings();
                            cx.notify();
                        });
                    })
                }),
        );
        row = row
            .child(window_button(
                "window-min",
                Icon::Minimize,
                WindowControlArea::Min,
                false,
                palette,
                |window| window.minimize_window(),
            ))
            .child(window_button(
                "window-max",
                maximize_icon(window.is_maximized()),
                WindowControlArea::Max,
                false,
                palette,
                |window| window.zoom_window(),
            ))
            .child(window_button(
                "window-close",
                Icon::Close,
                WindowControlArea::Close,
                true,
                palette,
                |window| window.remove_window(),
            ));
        row
    }

    pub(crate) fn render_footer(&self, palette: &Palette) -> impl IntoElement {
        if self.service_missing() {
            let Some(this) = self.entity.clone() else {
                return div().into_any_element();
            };
            return div()
                .flex()
                .flex_col()
                .gap_2()
                .px_6()
                .py_3()
                .border_t_1()
                .border_color(rgba(palette.border_subtle))
                .child(
                    div().text_sm().text_color(rgba(palette.strong_text)).child(
                        self.status
                            .as_ref()
                            .map(|s| s.text.clone())
                            .unwrap_or_default(),
                    ),
                )
                .child(
                    div()
                        .id("start-service")
                        .px_3()
                        .py_1()
                        .rounded_md()
                        .cursor_pointer()
                        .bg(rgba(palette.action))
                        .text_color(rgba(palette.on_action_text))
                        .on_click(move |_ev, _window, cx| {
                            this.update(cx, |view, cx| {
                                view.try_start_service();
                                cx.notify();
                            });
                        })
                        .child("Start the service"),
                )
                .into_any_element();
        }
        let health_color = if !self.cache.snapshot_received {
            rgba(palette.warning)
        } else if self
            .status
            .as_ref()
            .is_some_and(|s| super::super::status::is_connection_notice(s.kind))
        {
            rgba(palette.danger)
        } else {
            rgba(palette.action)
        };
        let entity = self.entity.clone();
        let hover_bg = rgba(palette.hover_bg);
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .px_5()
            .py_1p5()
            .border_t_1()
            .border_color(rgba(palette.border_subtle))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(7.))
                            .h(px(7.))
                            .rounded_full()
                            .bg(health_color),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_sm()
                            .text_color(rgba(palette.hint_text))
                            .child(self.footer()),
                    ),
            )
            .child(
                div()
                    .id("footer-theme-toggle")
                    .flex()
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .py_0p5()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .text_sm()
                    .text_color(rgba(palette.muted_text))
                    .child(icon(
                        theme_icon(self.theme_pref),
                        13.0,
                        rgba(palette.muted_text),
                    ))
                    .child(self.theme_pref.label())
                    .when_some(entity, |el, entity| {
                        el.on_click(move |_ev, _window, cx| {
                            entity.update(cx, |view, cx| {
                                view.settings_open = true;
                                cx.notify();
                            });
                        })
                    }),
            )
            .into_any_element()
    }
}
