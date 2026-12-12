/* gui/app/render/prompts/mod.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The prompt panels, drawn above the tab content.
//!
//! They live here, in the shared wrapper, rather than inside `render_home`:
//! a prompt can be opened from any tab (the shortcuts are global), so
//! drawing it only on Home produced a modal that was never painted and that
//! took the keyboard anyway.

mod confirms;
mod forms;

use super::super::TimetrackView;
use super::super::dialogs::ActiveModal;
use super::super::theme;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{Animation, AnimationExt as _, Div, ElementId, IntoElement, div, ease_out_quint, rgba};

/// The shared prompt panel shell: one bordered panel above the tab content,
/// where the eye already is.
pub(super) fn prompt_panel() -> Div {
    div()
        .mx_6()
        .mt_3()
        .mb_1()
        .px_6()
        .py_3()
        .rounded_md()
        .border_1()
        .border_color(rgba(theme::BORDER_SUBTLE))
        .flex()
        .flex_col()
        .bg(rgba(theme::PANEL_BG))
}

impl TimetrackView {
    /// The prompt panels, drawn above the tab content.
    pub(crate) fn render_prompts(&self) -> impl IntoElement {
        let motion = theme::motion_enabled();
        let key = self.modal.as_ref().map(ActiveModal::kind);
        let key_str = format!("{key:?}");
        div()
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .flex()
            .flex_col()
            .when_some(self.modal.as_ref(), |el, modal| {
                el.child(match modal {
                    ActiveModal::Entry(dlg) => self.render_entry_dialog(dlg).into_any_element(),
                    ActiveModal::Project(prompt) => {
                        self.render_project_prompt(prompt).into_any_element()
                    }
                    ActiveModal::Split(prompt) => {
                        self.render_split_prompt(prompt).into_any_element()
                    }
                    ActiveModal::Merge(confirm) => {
                        self.render_merge_confirm(confirm).into_any_element()
                    }
                    ActiveModal::Delete(confirm) => {
                        self.render_delete_confirm(confirm).into_any_element()
                    }
                    ActiveModal::Recolour(prompt) => {
                        self.render_recolour_prompt(prompt).into_any_element()
                    }
                    ActiveModal::DeleteProject(confirm) => self
                        .render_delete_project_confirm(confirm)
                        .into_any_element(),
                    ActiveModal::Source(dlg) => self.render_source_dialog(dlg).into_any_element(),
                    ActiveModal::SourceRemove(confirm) => self
                        .render_source_remove_confirm(confirm)
                        .into_any_element(),
                    ActiveModal::Sync(dlg) => self.render_sync_dialog(dlg).into_any_element(),
                    ActiveModal::SyncCode(dlg) => {
                        self.render_sync_code_dialog(dlg).into_any_element()
                    }
                    ActiveModal::SyncUnpair(confirm) => {
                        self.render_sync_unpair_confirm(confirm).into_any_element()
                    }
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
