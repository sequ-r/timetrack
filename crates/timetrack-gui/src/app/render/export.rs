/* gui/app/render/export.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The Export tab: spacious period/range cards, clean icon controls, four
//! green export buttons, and a coloured-pill row preview.

use super::super::TimetrackView;
use super::super::export::picker::RangeEnd;
use super::super::export::preview::{
    clamp_preview_page, preview_page_count, preview_page_slice, preview_position_label,
};
use super::super::export::save::export_location_text;
use super::super::icons::{Icon, icon};
use super::super::mouse::{FieldHit, MouseField, field_mouse};
use super::super::service::{Action, ExportCall, export_range_request, export_request, now_ms};
use super::super::status::StatusMsg;
use super::super::theme::{Palette, ResolvedTheme};
use super::super::{display_tz, snapshot_tz};
use super::badge::{project_pill, section_card};
use gpui::prelude::*;
use gpui::{ElementId, IntoElement, div, px, rgba};

#[derive(Debug, Clone, Copy)]
enum Choice {
    Scope(timetrack_core::ExportScope),
    Range,
}

impl TimetrackView {
    /// Export: centered control-plane layout with hairline cards, icon steppers,
    /// and coloured project pills in the preview.
    pub(crate) fn render_export(
        &self,
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        if self.connecting() {
            return self.render_connecting(palette).into_any_element();
        }
        let tz = display_tz(&self.cache.snapshot);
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
                    .child(icon(Icon::Export, 14.0, rgba(palette.muted_text)))
                    .child("EXPORT"),
            )
            .child(
                div()
                    .text_sm()
                    .text_color(rgba(palette.row_text))
                    .child(format!(
                        "{} entries · {} week · {} all",
                        self.cache.snapshot.entries.len(),
                        timetrack_core::format_duration(self.cache.snapshot.week.total_ms),
                        timetrack_core::format_duration(self.cache.snapshot.total_ms),
                    )),
            );

        let scope_card = section_card(palette)
            .child(self.render_export_scope(palette))
            .child(if self.export.picker.is_range() {
                self.render_export_range(&tz, palette).into_any_element()
            } else {
                self.render_export_anchor(&tz, palette).into_any_element()
            })
            .child(self.render_export_actions(palette));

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
            .child(scope_card)
            .child(self.render_export_preview(resolved_theme, palette));

        div()
            .id("export-scroll")
            .flex_1()
            .flex()
            .flex_col()
            .overflow_y_scroll()
            .child(inner)
            .into_any_element()
    }

    /// The scope pills row (#133).
    fn render_export_scope(&self, palette: &Palette) -> impl IntoElement {
        let mut row = div().flex().items_center().gap_2();
        for (scope, id, label) in [
            (timetrack_core::ExportScope::Week, "scope-week", "Week"),
            (timetrack_core::ExportScope::Month, "scope-month", "Month"),
            (timetrack_core::ExportScope::All, "scope-all", "All"),
        ] {
            row = row.child(self.render_scope_pill(scope, id, label, palette));
        }
        row.child(self.render_range_pill(palette))
    }

    /// The custom from..to range fields (#133).
    fn render_export_range(&self, tz: &timetrack_core::Tz, palette: &Palette) -> impl IntoElement {
        let mut section = div().flex().flex_col().gap_2();
        section = section.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_sm()
                        .text_color(rgba(palette.strong_text))
                        .child(self.export.picker.range.period_id(tz)),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(rgba(palette.hint_text))
                        .child("t edit · enter set"),
                ),
        );
        section = section.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(self.render_range_field(RangeEnd::From, "range-from-field", palette))
                .child(div().text_color(rgba(palette.muted_text)).child("–"))
                .child(self.render_range_field(RangeEnd::To, "range-to-field", palette)),
        );
        if let Some(err) = &self.export.picker.range.error {
            section = section.child(div().text_color(rgba(palette.warning)).child(err.clone()));
        }
        section
    }

    fn render_range_field(
        &self,
        end: RangeEnd,
        id: &'static str,
        palette: &Palette,
    ) -> impl IntoElement {
        let range = &self.export.picker.range;
        let editing = range.editing == Some(end);
        let (text, caret) = match end {
            RangeEnd::From => (&range.from_text, &range.from_caret),
            RangeEnd::To => (&range.to_text, &range.to_caret),
        };
        let field_text = if editing {
            super::super::textline::render_with_caret(text, caret)
        } else {
            text.clone()
        };
        let entity = self.entity.clone();
        div()
            .id(ElementId::from(id))
            .flex_1()
            .px_2p5()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(if editing {
                rgba(palette.focus_ring)
            } else {
                rgba(palette.border_subtle)
            })
            .bg(if editing {
                rgba(palette.raised_bg)
            } else {
                rgba(palette.transparent)
            })
            .text_color(rgba(palette.body_text))
            .child(FieldHit::wrap(
                MouseField::Range(end),
                entity.clone(),
                field_text,
            ))
            .cursor_pointer()
            .when_some(entity, move |el, entity| {
                field_mouse(el, MouseField::Range(end), entity)
            })
    }

    /// The period stepper and anchor day field.
    fn render_export_anchor(&self, tz: &timetrack_core::Tz, palette: &Palette) -> impl IntoElement {
        let picker_active = self.export.picker.is_active();
        let mut section = div().flex().flex_col().gap_2();

        let stepper = div()
            .flex()
            .items_center()
            .gap_2()
            .child(self.render_step_button("anchor-prev", Icon::ChevronLeft, -1, palette))
            .child(
                div()
                    .px_3()
                    .py_1()
                    .text_color(if picker_active {
                        rgba(palette.selected_text)
                    } else {
                        rgba(palette.hint_text)
                    })
                    .child(self.export.picker.period_label(tz)),
            )
            .child(self.render_step_button("anchor-next", Icon::ChevronRight, 1, palette));
        section = section.child(stepper);

        let field_text = if self.export.picker.editing {
            super::super::textline::render_with_caret(
                &self.export.picker.anchor_text,
                &self.export.picker.caret,
            )
        } else {
            self.export.picker.anchor_text.clone()
        };
        let entity = self.entity.clone();
        let mut field = div()
            .id(ElementId::from("anchor-field"))
            .flex_1()
            .px_2p5()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(if self.export.picker.editing {
                rgba(palette.focus_ring)
            } else {
                rgba(palette.border_subtle)
            })
            .bg(if self.export.picker.editing {
                rgba(palette.raised_bg)
            } else {
                rgba(palette.transparent)
            })
            .text_color(if picker_active {
                rgba(palette.body_text)
            } else {
                rgba(palette.hint_text)
            })
            .child(if picker_active {
                FieldHit::wrap(MouseField::Anchor, entity.clone(), field_text).into_any_element()
            } else {
                div().child(field_text).into_any_element()
            });
        if picker_active {
            field = field.cursor_pointer().when_some(entity, |el, entity| {
                field_mouse(el, MouseField::Anchor, entity)
            });
        } else {
            field = field.cursor_default();
        }

        section = section.child(
            div().flex().items_center().gap_3().child(field).child(
                div()
                    .text_sm()
                    .text_color(rgba(palette.hint_text))
                    .child(if picker_active {
                        "YYYY-MM-DD"
                    } else {
                        "ignored for All"
                    }),
            ),
        );

        if let Some(err) = &self.export.picker.error {
            section = section.child(div().text_color(rgba(palette.warning)).child(err.clone()));
        }
        section
    }

    /// Four green (`#2ea043`) export buttons (Week, Month, All, Range) + status
    /// location line.
    fn render_export_actions(&self, palette: &Palette) -> impl IntoElement {
        let mut row = div().flex().items_center().flex_wrap().gap_2p5().pt_1();
        for (i, (button_scope, label)) in [
            (timetrack_core::ExportScope::Week, "Week"),
            (timetrack_core::ExportScope::Month, "Month"),
            (timetrack_core::ExportScope::All, "All"),
        ]
        .into_iter()
        .enumerate()
        {
            let entity = self.entity.clone();
            row = row.child(
                div()
                    .id(ElementId::from(("export", i as u64)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .min_w(px(82.))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgba(palette.action))
                    .text_color(rgba(palette.on_action_text))
                    .child(icon(Icon::Download, 13.0, rgba(palette.on_action_text)))
                    .child(label)
                    .when_some(entity, move |el, entity| {
                        el.on_click(move |_ev, _window, cx| {
                            entity.update(cx, |view, cx| {
                                match snapshot_tz(&view.cache.snapshot) {
                                    Ok(tz) => {
                                        let request = export_request(
                                            button_scope,
                                            view.export.picker.anchor_ms,
                                            now_ms(),
                                            &tz,
                                        );
                                        view.send(Action::ExportCsv(ExportCall::Scoped(request)));
                                    }
                                    Err(e) => {
                                        view.status = Some(StatusMsg::local(e.to_string()));
                                    }
                                }
                                cx.notify();
                            });
                        })
                    }),
            );
        }
        {
            let entity = self.entity.clone();
            row = row.child(
                div()
                    .id(ElementId::from(("export", 3u64)))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .min_w(px(82.))
                    .px_3()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .bg(rgba(palette.action))
                    .text_color(rgba(palette.on_action_text))
                    .child(icon(Icon::Download, 13.0, rgba(palette.on_action_text)))
                    .child("Range")
                    .when_some(entity, move |el, entity| {
                        el.on_click(move |_ev, _window, cx| {
                            entity.update(cx, |view, cx| {
                                match snapshot_tz(&view.cache.snapshot) {
                                    Ok(tz) => {
                                        let range = &view.export.picker.range;
                                        let (from_ms, to_ms) = (range.from_ms, range.to_ms);
                                        if !range.is_ordered(&tz) {
                                            view.export.picker.range.error =
                                                Some("the range ends before it starts".to_string());
                                        } else {
                                            view.send(Action::ExportCsv(ExportCall::Range(
                                                export_range_request(from_ms, to_ms, &tz),
                                            )));
                                        }
                                    }
                                    Err(e) => {
                                        view.status = Some(StatusMsg::local(e.to_string()));
                                    }
                                }
                                cx.notify();
                            });
                        })
                    }),
            );
        }
        div().flex().flex_col().gap_1p5().child(row).child(
            div()
                .text_sm()
                .text_color(rgba(palette.hint_text))
                .child(export_location_text(
                    self.export
                        .last_dest
                        .as_deref()
                        .map(|dest| (dest, self.export.last_via_portal)),
                )),
        )
    }

    /// One page of the cached scoped export's entries (oldest first, as the
    /// file carries them), with coloured project pills and Previous/Next
    /// controls. Reads state only: never fetches and never sends per frame.
    fn render_export_preview(
        &self,
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        let total = self.export.preview_entries.len();
        let page = clamp_preview_page(self.export.preview_page, total);
        let page_count = preview_page_count(total);
        let mut list = div().flex().flex_col().gap_1p5();
        if let Some(err) = &self.export.preview_error {
            list = list.child(
                div()
                    .py_1()
                    .text_sm()
                    .text_color(rgba(palette.warning))
                    .child(err.clone()),
            );
        } else if total == 0 {
            let empty_text = if self.export.preview_loading {
                "Loading preview…"
            } else {
                "No entries in this scope"
            };
            list = list.child(
                div()
                    .py_1()
                    .text_sm()
                    .text_color(rgba(palette.hint_text))
                    .child(empty_text),
            );
        } else {
            for (i, e) in preview_page_slice(&self.export.preview_entries, page)
                .iter()
                .enumerate()
            {
                let project_colour = self
                    .cache
                    .snapshot
                    .projects
                    .iter()
                    .find(|p| p.name == e.project)
                    .and_then(|p| p.colour);
                let label = if e.description.is_empty() {
                    "(no description)"
                } else {
                    e.description.as_str()
                };
                list = list.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .py_0p5()
                        .child(
                            div()
                                .flex_shrink_0()
                                .w(px(82.))
                                .text_color(rgba(palette.accent))
                                .child(e.duration.clone()),
                        )
                        .child(project_pill(
                            ElementId::from(("export-proj", i as u64)),
                            timetrack_core::sanitize_display(&e.project),
                            project_colour,
                            resolved_theme,
                            palette,
                            None,
                            None,
                        ))
                        .child(
                            div()
                                .flex_1()
                                .truncate()
                                .text_color(rgba(palette.body_text))
                                .child(timetrack_core::sanitize_display(label)),
                        ),
                );
            }
            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .pt_2()
                    .child(
                        div()
                            .text_sm()
                            .text_color(rgba(palette.muted_text))
                            .child(preview_position_label(total, page)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(self.render_preview_page_button(
                                "export-preview-prev",
                                "Previous",
                                -1,
                                page > 0,
                                palette,
                            ))
                            .child(self.render_preview_page_button(
                                "export-preview-next",
                                "Next",
                                1,
                                page + 1 < page_count,
                                palette,
                            )),
                    ),
            );
        }
        section_card(palette)
            .child(
                div()
                    .text_sm()
                    .text_color(rgba(palette.muted_text))
                    .child(format!("PREVIEW ({total})")),
            )
            .child(list)
    }

    /// One clickable preview page button; on the first/last page it stays
    /// visibly disabled (hint text, default cursor, no click or hover), the
    /// same convention as the anchor stepper buttons.
    fn render_preview_page_button(
        &self,
        id: &'static str,
        label: &'static str,
        delta: isize,
        enabled: bool,
        palette: &Palette,
    ) -> impl IntoElement {
        let entity = self.entity.clone();
        let hover_bg = rgba(palette.hover_bg);
        let mut button = div()
            .id(ElementId::from(id))
            .px_2p5()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(rgba(palette.border_subtle))
            .text_sm()
            .bg(rgba(palette.neutral_button_bg))
            .text_color(if enabled {
                rgba(palette.strong_text)
            } else {
                rgba(palette.hint_text)
            })
            .child(label);
        if enabled {
            button = button
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .when_some(entity, move |el, entity| {
                    el.on_click(move |_ev, _window, cx| {
                        entity.update(cx, |view, cx| {
                            view.page_export_preview(delta);
                            cx.notify();
                        });
                    })
                });
        } else {
            button = button.cursor_default();
        }
        button
    }

    fn render_scope_pill(
        &self,
        scope: timetrack_core::ExportScope,
        id: &'static str,
        label: &'static str,
        palette: &Palette,
    ) -> impl IntoElement {
        let selected = !self.export.picker.is_range() && self.export.picker.scope == scope;
        self.render_choice_pill(id, label, selected, Choice::Scope(scope), palette)
    }

    fn render_range_pill(&self, palette: &Palette) -> impl IntoElement {
        self.render_choice_pill(
            "scope-range",
            "Range",
            self.export.picker.is_range(),
            Choice::Range,
            palette,
        )
    }

    fn render_choice_pill(
        &self,
        id: &'static str,
        label: &'static str,
        selected: bool,
        choice: Choice,
        palette: &Palette,
    ) -> impl IntoElement {
        let entity = self.entity.clone();
        let hover_bg = rgba(palette.hover_bg);
        div()
            .id(ElementId::from(id))
            .px_3()
            .py_1()
            .rounded_lg()
            .border_1()
            .border_color(if selected {
                rgba(palette.focus_ring)
            } else {
                rgba(palette.border_subtle)
            })
            .cursor_pointer()
            .bg(if selected {
                rgba(palette.raised_bg)
            } else {
                rgba(palette.transparent)
            })
            .text_color(if selected {
                rgba(palette.selected_text)
            } else {
                rgba(palette.muted_text)
            })
            .when(!selected, |el| el.hover(move |s| s.bg(hover_bg)))
            .child(label)
            .when_some(entity, move |el, entity| {
                el.on_click(move |_ev, _window, cx| {
                    entity.update(cx, |view, cx| {
                        match choice {
                            Choice::Scope(scope) => match snapshot_tz(&view.cache.snapshot) {
                                Ok(tz) => view.export.picker.set_scope(scope, &tz),
                                Err(e) => {
                                    view.status = Some(StatusMsg::local(e.to_string()));
                                }
                            },
                            Choice::Range => view.export.picker.select_range(),
                        }
                        view.request_export_preview(true);
                        cx.notify();
                    });
                })
            })
    }

    fn render_step_button(
        &self,
        id: &'static str,
        kind: Icon,
        delta: i32,
        palette: &Palette,
    ) -> impl IntoElement {
        let active = self.export.picker.is_active();
        let entity = self.entity.clone();
        let hover_bg = rgba(palette.hover_bg);
        let fg = if active {
            rgba(palette.strong_text)
        } else {
            rgba(palette.hint_text)
        };
        let mut button = div()
            .id(ElementId::from(id))
            .flex()
            .items_center()
            .justify_center()
            .p_1p5()
            .rounded_md()
            .bg(rgba(palette.neutral_button_bg))
            .child(icon(kind, 14.0, fg));
        if active {
            button = button
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .when_some(entity, move |el, entity| {
                    el.on_click(move |_ev, _window, cx| {
                        entity.update(cx, |view, cx| {
                            view.step_export_anchor(delta);
                            cx.notify();
                        });
                    })
                });
        } else {
            button = button.cursor_default();
        }
        button
    }
}
