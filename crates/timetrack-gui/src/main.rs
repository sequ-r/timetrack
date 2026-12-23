/* gui/main.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The TimeTrack desktop client, built on gpui.
//!
//! The entry point is `gpui_platform::application()`, which picks the
//! backend for the target and the compositor it finds. gpui 0.3.0's core no
//! longer carries a platform, so `gpui::Application::with_platform` needs the
//! selector crate to construct one. See the workspace manifest for the
//! version pairing.
//!
//! The service bridge lives on a dedicated thread (`app/service/`)
//! running synchronous `timetrack_proto::socket::Client` calls so gpui's
//! executor never blocks on socket I/O and no tokio runtime is brought in.

mod app;
mod session;

use app::TimetrackView;
use gpui::{
    App, AppContext, AsyncApp, Bounds, WindowBackgroundAppearance, WindowBounds, WindowDecorations,
    WindowOptions, px, size,
};

fn main() {
    // Wayland session check first (see the `wayland` skill): which backend
    // gpui is about to pick and whether the environment supports it. Logging
    // only — the backend choice itself stays inside gpui_platform_linux's
    // `select_backend` (non-empty WAYLAND_DISPLAY wins, then DISPLAY, else
    // headless; `GPUI_HEADLESS` also forces headless).
    session::log_startup();
    gpui_platform::application()
        .with_assets(app::EmbeddedIcons)
        .run(|cx: &mut App| {
            // Tall enough for the 72px week total plus the quick-add row, the
            // per-project list and a few recent entries, without scrolling to
            // reach the buttons.
            let bounds = Bounds::centered(None, size(px(760.), px(720.)), cx);
            // Opening is async in 0.3.0; await the task explicitly instead of
            // `detach_and_log_err`, which logs via `log::error!` (a no-op because
            // this binary installs no `log` backend).
            let open_task = cx.open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    // No system title bar: the minimize, maximize and close
                    // buttons live in the app's own header (see
                    // `TimetrackView::render_titlebar`). Client decorations ask
                    // the compositor to skip its frame; `titlebar: None` drops
                    // the native title everywhere else.
                    titlebar: None,
                    window_decorations: Some(WindowDecorations::Client),
                    // `Transparent` gives the window an alpha channel, so the
                    // rounded content below actually cuts the corners out.
                    // Without it the corners would paint black.
                    window_background: WindowBackgroundAppearance::Transparent,
                    // Resizing happens through the app's own edge strips
                    // (`app::chrome::resize_handles`): client decorations give
                    // the compositor no frame to grab. The minimum keeps the
                    // titlebar and footer from collapsing into each other.
                    is_resizable: true,
                    window_min_size: Some(size(px(640.), px(400.))),
                    ..Default::default()
                },
                |window, cx| {
                    // Still names the window for the taskbar and pager, which
                    // read this even with no frame drawn around it.
                    window.set_window_title("TimeTrack");
                    let view = cx.new(TimetrackView::new);
                    let observed = view.clone();
                    window
                        .observe_window_appearance(move |_window, cx| {
                            observed.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    view
                },
            );
            cx.spawn(async move |cx: &mut AsyncApp| {
                if let Err(err) = open_task.await {
                    eprintln!("timetrack-gui: failed to open window: {err:#}");
                    cx.update(|cx| cx.quit());
                }
            })
            .detach();
        });
}
