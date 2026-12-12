/* gui/app/render/badge.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! Shared colored project pill, hairline card container, and crisp icon button
//! helpers.

use super::super::TimetrackView;
use super::super::icons::{Icon, icon};
use super::super::theme::{Palette, ResolvedTheme, project_badge_style};
use gpui::prelude::*;
use gpui::{Div, ElementId, Entity, IntoElement, Rgba, Stateful, div, px, rgba};

/// Click callback bound to [`TimetrackView`].
pub(crate) type ViewAction = Box<dyn Fn(&mut TimetrackView) + 'static>;

/// Render a colored pill for a project with a tinted background, subtle border,
/// colour dot, and contrast-adapted project name.
pub(crate) fn project_pill(
    id: ElementId,
    name: String,
    colour: Option<u32>,
    theme: ResolvedTheme,
    palette: &Palette,
    entity: Option<Entity<TimetrackView>>,
    on_click: Option<ViewAction>,
) -> Stateful<Div> {
    let style = project_badge_style(colour, theme, palette);
    let hover = rgba(palette.hover_bg);
    let mut pill = div()
        .id(id)
        .flex()
        .items_center()
        .gap_1p5()
        .px_2p5()
        .py_0p5()
        .rounded_full()
        .border_1()
        .border_color(style.border)
        .bg(style.bg)
        .child(
            div()
                .flex_shrink_0()
                .w(px(8.))
                .h(px(8.))
                .rounded_full()
                .bg(style.dot),
        )
        .child(
            div()
                .text_sm()
                .text_color(style.text)
                .truncate()
                .child(name),
        );

    if let (Some(entity), Some(handler)) = (entity, on_click) {
        pill =
            pill.cursor_pointer()
                .hover(move |s| s.bg(hover))
                .on_click(move |_ev, _window, cx| {
                    entity.update(cx, |view, cx| {
                        handler(view);
                        cx.notify();
                    });
                });
    }
    pill
}

/// Render a Zed/Control-Plane hairline card (`card_bg`, 1px `border_subtle`,
/// generous internal spacing).
pub(crate) fn section_card(palette: &Palette) -> Div {
    div()
        .flex()
        .flex_col()
        .p_5()
        .gap_3p5()
        .rounded_xl()
        .bg(rgba(palette.card_bg))
        .border_1()
        .border_color(rgba(palette.border_subtle))
}

/// Render a filled compact icon button with an accessible clickable target.
pub(crate) fn icon_button(
    id: ElementId,
    kind: Icon,
    bg: Rgba,
    fg: Rgba,
    hover_bg: Rgba,
    entity: Option<Entity<TimetrackView>>,
    act: impl Fn(&mut TimetrackView) + 'static,
) -> impl IntoElement {
    render_icon_button(id, kind, 14.0, bg, fg, hover_bg, entity, act)
}

/// Render a calm ghost icon button (transparent at rest, subtle hover fill) so
/// table/list rows stay clean like Zed/Control Plane interfaces.
pub(crate) fn ghost_icon_button(
    id: ElementId,
    kind: Icon,
    size_px: f32,
    fg: Rgba,
    palette: &Palette,
    entity: Option<Entity<TimetrackView>>,
    act: impl Fn(&mut TimetrackView) + 'static,
) -> impl IntoElement {
    render_icon_button(
        id,
        kind,
        size_px,
        rgba(palette.transparent),
        fg,
        rgba(palette.hover_bg),
        entity,
        act,
    )
}

#[allow(clippy::too_many_arguments)]
fn render_icon_button(
    id: ElementId,
    kind: Icon,
    size_px: f32,
    bg: Rgba,
    fg: Rgba,
    hover_bg: Rgba,
    entity: Option<Entity<TimetrackView>>,
    act: impl Fn(&mut TimetrackView) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .p_1p5()
        .rounded_md()
        .bg(bg)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .child(icon(kind, size_px, fg))
        .when_some(entity, move |el, entity| {
            el.on_click(move |_ev, _window, cx| {
                entity.update(cx, |view, cx| {
                    act(view);
                    cx.notify();
                });
            })
        })
}
