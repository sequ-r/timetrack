/* gui/app/render/prompts/mod.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The prompt panels, drawn above the tab content.
//!
//! Keeping them in the shared wrapper ensures global shortcuts render above
//! whichever tab is open and keeps `panel_bg` (`#1a1a26` in dark mode) scoped to
//! modal panels and the titlebar.

mod confirms;
mod forms;

use super::super::TimetrackView;
use super::super::dialogs::ActiveModal;
use super::super::theme::{self, Palette, ResolvedTheme};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{Animation, AnimationExt as _, Div, ElementId, IntoElement, div, ease_out_quint, rgba};

/// The shared prompt panel shell: one hairline-bordered panel floating above
/// the tab content.
pub(super) fn prompt_panel(palette: &Palette) -> Div {
    div()
        .mx_6()
        .mt_3()
        .mb_1()
        .px_6()
        .py_4()
        .gap_2()
        .rounded_xl()
        .border_1()
        .border_color(rgba(palette.border_subtle))
        .flex()
        .flex_col()
        .bg(rgba(palette.panel_bg))
}

impl TimetrackView {
    /// The prompt panels, drawn above the tab content.
    pub(crate) fn render_prompts(
        &self,
        resolved_theme: ResolvedTheme,
        palette: &Palette,
    ) -> impl IntoElement {
        let motion = theme::motion_enabled();
        let key = self.modal.as_ref().map(ActiveModal::kind);
        let key_str = format!("{key:?}");
        div()
            .id("prompt-scroll")
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            // A dialog taller than the content area scrolls instead of being
            // clipped. Capping the height (rather than pinning the bottom)
            // keeps a short panel exactly as tall as it is today, so clicks
            // around it still reach the tab behind.
            .max_h_full()
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .when_some(self.modal.as_ref(), |el, modal| {
                el.child(match modal {
                    ActiveModal::Entry(dlg) => {
                        self.render_entry_dialog(dlg, palette).into_any_element()
                    }
                    ActiveModal::Project(prompt) => self
                        .render_project_prompt(prompt, palette)
                        .into_any_element(),
                    ActiveModal::Split(prompt) => {
                        self.render_split_prompt(prompt, palette).into_any_element()
                    }
                    ActiveModal::Merge(confirm) => self
                        .render_merge_confirm(confirm, palette)
                        .into_any_element(),
                    ActiveModal::Delete(confirm) => self
                        .render_delete_confirm(confirm, palette)
                        .into_any_element(),
                    ActiveModal::Recolour(prompt) => self
                        .render_recolour_prompt(prompt, resolved_theme, palette)
                        .into_any_element(),
                    ActiveModal::DeleteProject(confirm) => self
                        .render_delete_project_confirm(confirm, palette)
                        .into_any_element(),
                    ActiveModal::Source(dlg) => {
                        self.render_source_dialog(dlg, palette).into_any_element()
                    }
                    ActiveModal::SourceRemove(confirm) => self
                        .render_source_remove_confirm(confirm, palette)
                        .into_any_element(),
                    ActiveModal::Sync(dlg) => {
                        self.render_sync_dialog(dlg, palette).into_any_element()
                    }
                    ActiveModal::SyncCode(dlg) => self
                        .render_sync_code_dialog(dlg, palette)
                        .into_any_element(),
                    ActiveModal::SyncUnpair(confirm) => self
                        .render_sync_unpair_confirm(confirm, palette)
                        .into_any_element(),
                })
            })
            .with_animation(
                ElementId::from((ElementId::from("prompt-fade"), key_str)),
                Animation::new(Duration::from_millis(theme::PROMPT_FADE_MS))
                    .with_easing(ease_out_quint()),
                move |el, delta| el.opacity(if motion { delta } else { 1.0 }),
            )
    }
}
