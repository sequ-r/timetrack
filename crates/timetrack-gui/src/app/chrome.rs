/* gui/app/chrome.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The window's own chrome: the draggable titlebar regions and the window
//! controls.

use super::icons::{Icon, icon};
use super::theme::Palette;
use gpui::prelude::*;
use gpui::{
    CursorStyle, Div, ElementId, MouseButton, ResizeEdge, Window, WindowControlArea, div, px, rgba,
};

/// A region of the integrated titlebar that drags the undecorated window.
pub(super) fn titlebar_drag(
    id: &'static str,
    stretch: bool,
    label: &str,
    palette: &Palette,
) -> impl IntoElement {
    let mut region = div()
        .id(ElementId::from(id))
        .px_2()
        .py_1()
        .text_sm()
        .text_color(rgba(palette.muted_text))
        .window_control_area(WindowControlArea::Drag)
        .on_mouse_down(MouseButton::Left, |_, window, _| {
            window.start_window_move();
        })
        .on_mouse_down(MouseButton::Right, |ev, window, _| {
            window.show_window_menu(ev.position);
        })
        .on_click(|ev, window, _| {
            if ev.click_count() == 2 {
                window.zoom_window();
            }
        });
    if stretch {
        region = region.flex_1();
    }
    region.child(label.to_string())
}

/// The maximize button's icon: a square to expand, nested squares to restore.
pub(super) fn maximize_icon(is_maximized: bool) -> Icon {
    if is_maximized {
        Icon::Restore
    } else {
        Icon::Maximize
    }
}

/// One of the integrated window controls: minimize, maximize or close.
pub(super) fn window_button(
    id: &'static str,
    kind: Icon,
    area: WindowControlArea,
    danger: bool,
    palette: &Palette,
    on_click: impl Fn(&mut Window) + 'static,
) -> impl IntoElement {
    div()
        .id(ElementId::from(id))
        .flex()
        .items_center()
        .justify_center()
        .px_2p5()
        .py_1p5()
        .rounded_md()
        .cursor_pointer()
        .hover({
            let hover = rgba(palette.hover_bg);
            move |s| s.bg(hover)
        })
        .child(icon(
            kind,
            14.0,
            if danger {
                rgba(palette.danger)
            } else {
                rgba(palette.row_text)
            },
        ))
        .window_control_area(area)
        .on_click(move |_, window, _| on_click(window))
}

/// The invisible strips along the window's edges and corners that start an
/// interactive resize. The window draws its own decorations, so the
/// compositor provides no frame to grab; without these strips there is
/// nothing to drag. Edges are thin, corners are square and come last so they
/// win where they overlap an edge. The strips paint nothing: the cursor style
/// and the mouse listener alone give each one a hitbox.
pub(super) fn resize_handles() -> [Div; 8] {
    const EDGE_PX: f32 = 5.;
    const CORNER_PX: f32 = 12.;

    fn handle(edge: ResizeEdge, cursor: CursorStyle, place: impl FnOnce(Div) -> Div) -> Div {
        place(div().absolute().cursor(cursor).on_mouse_down(
            MouseButton::Left,
            move |_, window, _| {
                window.start_window_resize(edge);
            },
        ))
    }

    [
        handle(ResizeEdge::Top, CursorStyle::ResizeUpDown, |el| {
            el.top_0().left_0().right_0().h(px(EDGE_PX))
        }),
        handle(ResizeEdge::Bottom, CursorStyle::ResizeUpDown, |el| {
            el.bottom_0().left_0().right_0().h(px(EDGE_PX))
        }),
        handle(ResizeEdge::Left, CursorStyle::ResizeLeftRight, |el| {
            el.left_0().top_0().bottom_0().w(px(EDGE_PX))
        }),
        handle(ResizeEdge::Right, CursorStyle::ResizeLeftRight, |el| {
            el.right_0().top_0().bottom_0().w(px(EDGE_PX))
        }),
        handle(
            ResizeEdge::TopLeft,
            CursorStyle::ResizeUpLeftDownRight,
            |el| el.top_0().left_0().w(px(CORNER_PX)).h(px(CORNER_PX)),
        ),
        handle(
            ResizeEdge::TopRight,
            CursorStyle::ResizeUpRightDownLeft,
            |el| el.top_0().right_0().w(px(CORNER_PX)).h(px(CORNER_PX)),
        ),
        handle(
            ResizeEdge::BottomLeft,
            CursorStyle::ResizeUpRightDownLeft,
            |el| el.bottom_0().left_0().w(px(CORNER_PX)).h(px(CORNER_PX)),
        ),
        handle(
            ResizeEdge::BottomRight,
            CursorStyle::ResizeUpLeftDownRight,
            |el| el.bottom_0().right_0().w(px(CORNER_PX)).h(px(CORNER_PX)),
        ),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maximize_button_names_the_action_it_will_take() {
        assert_eq!(maximize_icon(false), Icon::Maximize);
        assert_eq!(maximize_icon(true), Icon::Restore);
    }
}
