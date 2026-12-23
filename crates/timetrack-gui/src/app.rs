/* gui/app.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The main window. The bridge to the service -- the messages, the commands
//! and the thread that owns the local-socket service client -- is in `service/`.

use self::dialogs::ActiveModal;
use self::dialogs::sync::SyncCodeDialog;
use self::export::ExportState;
use self::export::picker::RangeEnd;
use self::export::preview::preview_page_key_delta;
pub(crate) use self::icons::EmbeddedIcons;
use self::ime::ImeState;
use self::keys::printable_char;
use self::mouse::MouseState;
use self::outcomes::pending_outcome;
use self::prefs::{GuiPrefs, load_prefs, save_prefs};
use self::service::{Action, Msg, now_ms, spawn_service_thread};
use self::state::{
    EntryFilter, ServiceCache, cycle_index, display_tz, newest_quick_add, show_connecting,
    snapshot_tz,
};
use self::status::{StatusKind, StatusMsg, is_connection_notice};
use self::tabs::{Tab, cycle_tab};
use self::theme::{Palette, ResolvedTheme, ThemePreference};
use self::update::{AvailableUpdate, UpdateChannel, UpdateKey, UpdateState};
use gpui::prelude::*;
use gpui::{
    AsyncApp, Context, Entity, FocusHandle, InteractiveElement, IntoElement, Render, Styled,
    Window, div, rgba,
};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::Duration;
use timetrack_core::QUICK_ADD_MS;
use timetrack_proto::{ProjectView, Snapshot};

/// The fallback snapshot cadence (#103).
const REFRESH: Duration = Duration::from_secs(30);

pub struct TimetrackView {
    /// Snapshots, on their own bounded channel: a stale one is worth
    /// nothing, so the queue never grows (see `spawn_service_thread`).
    snapshots: Receiver<Snapshot>,
    /// Errors, statuses and action results: never dropped.
    rx: Receiver<Msg>,
    actions: Sender<Action>,
    cache: ServiceCache,
    status: Option<StatusMsg>,
    /// The success sentences of actions sent but not yet answered, in send order.
    pending_outcomes: VecDeque<Option<String>>,
    /// Position within the *visible* (filtered) entries list (#131).
    selected: usize,
    tab: Tab,
    entry_filter: EntryFilter,
    /// Index into the active projects, for quick-add attribution.
    project_cursor: usize,
    /// Entity handle, used to attach click handlers from inside `render`.
    entity: Option<Entity<Self>>,
    /// Focus for the root element.
    focus: FocusHandle,
    /// Single active modal prompt or confirmation banner, if open.
    modal: Option<ActiveModal>,
    /// Export picker and last export destination.
    export: ExportState,
    /// Self-update channel and progress state.
    update: UpdateState,
    /// IME composition tracking (#126).
    ime: ImeState,
    /// Mouse caret placement and drag selection state (#127).
    mouse: MouseState,
    /// User-chosen appearance mode (System / Light / Dark).
    theme_pref: ThemePreference,
    /// Whether the Settings panel is currently displayed in place of the active tab.
    settings_open: bool,
}

impl TimetrackView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (snapshots, rx, actions) = spawn_service_thread();
        let prefs = load_prefs();
        let view = TimetrackView {
            snapshots,
            rx,
            actions,
            cache: ServiceCache::default(),
            status: None,
            pending_outcomes: VecDeque::new(),
            selected: 0,
            tab: Tab::Home,
            entry_filter: EntryFilter::default(),
            project_cursor: 0,
            entity: None,
            focus: cx.focus_handle(),
            modal: None,
            export: ExportState::new(now_ms()),
            update: UpdateState {
                channel: UpdateChannel::detect(),
                disabled: std::env::var_os(timetrack_update::NO_UPDATE_ENV).is_some(),
                ..Default::default()
            },
            ime: ImeState::default(),
            mouse: MouseState::default(),
            theme_pref: prefs.theme,
            settings_open: false,
        };
        view.schedule_poll(cx);
        view
    }

    pub(crate) fn resolved_theme(&self, window: &Window) -> ResolvedTheme {
        self.theme_pref.resolve(window.appearance())
    }

    pub(crate) fn set_theme_preference(&mut self, pref: ThemePreference) {
        if self.theme_pref != pref {
            self.theme_pref = pref;
            save_prefs(&GuiPrefs { theme: pref });
        }
    }

    pub(crate) fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
    }

    pub(crate) fn cycle_active_project(&mut self, delta: i32) {
        let count = self.active_projects().len();
        self.project_cursor = cycle_index(self.project_cursor, count, delta);
    }

    /// Re-render a few times a second so a queued service snapshot shows up
    /// promptly.
    fn schedule_poll(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                if this
                    .update(cx, |view, cx| {
                        if view.drain() {
                            cx.notify();
                        }
                    })
                    .is_err()
                {
                    return;
                }
            }
        })
        .detach();
    }

    /// Take a fresh snapshot. Returns whether anything visible changed.
    fn apply_snapshot(&mut self, s: Snapshot) -> bool {
        let mut changed = false;
        let first_snapshot = !self.cache.snapshot_received;
        if first_snapshot {
            self.cache.snapshot_received = true;
            changed = true;
        }
        let snapshot_changed = s != self.cache.snapshot;
        if snapshot_changed {
            self.cache.snapshot = s;
            changed = true;
        }
        // Test/diagnostic trace: a smoke check can prove the GUI received the
        // same revision and totals the CLI sees, rather than only that the
        // process stayed alive.
        if (first_snapshot || snapshot_changed) && std::env::var_os("TIMETRACK_GUI_TRACE").is_some()
        {
            let snap = &self.cache.snapshot;
            eprintln!(
                "timetrack-gui: snapshot revision={} entries={} total_entries={} week_total_ms={} total_ms={} projects={}",
                snap.revision,
                snap.entries.len(),
                snap.total_entries,
                snap.week.total_ms,
                snap.total_ms,
                snap.projects.len()
            );
        }
        let before = self.export.picker.anchor_text.clone();
        if let Ok(tz) = snapshot_tz(&self.cache.snapshot) {
            self.export.picker.refresh_from_snapshot(&tz);
        }
        if self.export.picker.anchor_text != before {
            changed = true;
        }
        if (first_snapshot || snapshot_changed) && self.tab == Tab::Export {
            self.request_export_preview(false);
        }
        if self
            .status
            .as_ref()
            .is_some_and(|s| is_connection_notice(s.kind))
        {
            self.status = None;
            changed = true;
        }
        let entries = self.visible_entry_indices().len();
        if self.selected >= entries {
            let clamped = entries.saturating_sub(1);
            if clamped != self.selected {
                self.selected = clamped;
                changed = true;
            }
        }
        let projects = self.active_projects().len();
        if self.project_cursor >= projects {
            let clamped = projects.saturating_sub(1);
            if clamped != self.project_cursor {
                self.project_cursor = clamped;
                changed = true;
            }
        }
        changed
    }

    /// Fold every queued message into one refresh.
    fn drain(&mut self) -> bool {
        let mut changed = false;
        let set_status = |status: &mut Option<StatusMsg>, note: StatusMsg, changed: &mut bool| {
            if status.as_ref() != Some(&note) {
                *status = Some(note);
                *changed = true;
            }
        };
        let mut newest: Option<Snapshot> = None;
        while let Ok(s) = self.snapshots.try_recv() {
            newest = Some(s);
        }
        if let Some(s) = newest {
            changed |= self.apply_snapshot(s);
        }

        loop {
            match self.rx.try_recv() {
                Ok(Msg::Error(note)) => {
                    self.pending_outcomes.pop_front();
                    set_status(&mut self.status, note, &mut changed)
                }
                Ok(Msg::Status(note)) => {
                    set_status(&mut self.status, StatusMsg::local(note), &mut changed)
                }
                Ok(Msg::ExportSaved {
                    status,
                    dest,
                    via_portal,
                }) => {
                    set_status(&mut self.status, StatusMsg::local(status), &mut changed);
                    if self.export.last_dest.as_deref() != Some(dest.as_str())
                        || self.export.last_via_portal != via_portal
                    {
                        self.export.last_dest = Some(dest);
                        self.export.last_via_portal = via_portal;
                        changed = true;
                    }
                }
                Ok(Msg::ExportPreview { request_id, result }) => {
                    if self.export.apply_preview_result(request_id, result) {
                        changed = true;
                    }
                }
                Ok(Msg::ActionOk) => match self.pending_outcomes.pop_front() {
                    Some(Some(label)) if !self.service_missing() => {
                        set_status(&mut self.status, StatusMsg::local(label), &mut changed)
                    }
                    _ => {
                        if !self.service_missing() && self.status.is_some() {
                            self.status = None;
                            changed = true;
                        }
                    }
                },
                Ok(Msg::UpdateAvailable { version, url }) => {
                    self.update.available = Some(AvailableUpdate {
                        version: version.clone(),
                        url,
                    });
                    self.update.confirmed = false;
                    set_status(
                        &mut self.status,
                        StatusMsg::local(format!("update available: v{version} — U installs it")),
                        &mut changed,
                    );
                }
                Ok(Msg::Suggestions(fresh)) => {
                    self.cache.suggestions = fresh;
                    changed = true;
                }
                Ok(Msg::Sources(fresh)) => {
                    self.cache.sources = fresh;
                    changed = true;
                }
                Ok(Msg::SyncStatus(fresh)) => {
                    if self.cache.sync_status.as_ref() != Some(&fresh) {
                        self.cache.sync_status = Some(fresh);
                        changed = true;
                    }
                }
                Ok(Msg::SyncConflicts(fresh)) => {
                    if self.cache.sync_conflicts != fresh {
                        self.cache.sync_conflicts = fresh;
                        changed = true;
                    }
                }
                Ok(Msg::SyncCode { code, rotated }) => {
                    self.modal = Some(ActiveModal::SyncCode(SyncCodeDialog {
                        code,
                        rotated,
                        copied: false,
                    }));
                    changed = true;
                }
                Ok(Msg::SyncFolderPicked(path)) => {
                    if let Some(ActiveModal::Sync(dlg)) = self.modal.as_mut() {
                        dlg.set_folder(path);
                        changed = true;
                    }
                }
                Ok(Msg::UpdateCurrent) => {
                    self.update.checked = true;
                }
                Ok(Msg::UpdateInstalled { version }) => {
                    self.update.installing = false;
                    self.update.confirmed = false;
                    self.update.available = None;
                    self.update.installed = Some(version.clone());
                    set_status(
                        &mut self.status,
                        StatusMsg::local(format!("v{version} installed — relaunch to run it")),
                        &mut changed,
                    );
                }
                Ok(Msg::UpdateFailed { reason }) => {
                    self.update.installing = false;
                    set_status(
                        &mut self.status,
                        StatusMsg::local(format!("update failed: {reason}")),
                        &mut changed,
                    );
                }
                Err(TryRecvError::Empty) => break,
                Err(TryRecvError::Disconnected) => {
                    set_status(
                        &mut self.status,
                        StatusMsg::local("the service thread stopped"),
                        &mut changed,
                    );
                    break;
                }
            }
        }
        changed
    }

    fn send(&mut self, a: Action) {
        if let Some(outcome) = pending_outcome(&a, &self.cache.snapshot, &self.cache.sources) {
            self.pending_outcomes.push_back(outcome);
        }
        let _ = self.actions.send(a);
    }

    /// Whether the tabs should say "Connecting" (see `show_connecting`).
    pub(crate) fn connecting(&self) -> bool {
        show_connecting(
            self.cache.snapshot_received,
            self.status.as_ref().map(|s| s.kind),
        )
    }

    fn active_projects(&self) -> Vec<&ProjectView> {
        self.cache.active_projects()
    }

    fn current_project(&self) -> Option<&ProjectView> {
        self.active_projects().get(self.project_cursor).copied()
    }

    fn selected_snapshot_index(&self) -> Option<usize> {
        self.visible_entry_indices().get(self.selected).copied()
    }

    fn on_filter_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.entry_filter.clear();
                self.selected = 0;
            }
            "enter" => {
                self.entry_filter.editing = false;
                self.selected = 0;
            }
            "backspace" => {
                self.entry_filter.query.pop();
                self.selected = 0;
            }
            _ => {
                if let Some(ch) = printable_char(ev) {
                    self.entry_filter.query.push_str(ch);
                    self.selected = 0;
                }
            }
        }
        true
    }

    fn focused_text_mut(&mut self) -> Option<(&mut String, &mut self::textline::Caret)> {
        if let Some(modal) = self.modal.as_mut()
            && matches!(
                modal,
                ActiveModal::Entry(_)
                    | ActiveModal::Project(_)
                    | ActiveModal::Split(_)
                    | ActiveModal::Source(_)
                    | ActiveModal::Sync(_)
            )
        {
            return modal.focused_text_mut();
        }
        if self.export.picker.editing {
            return Some((
                &mut self.export.picker.anchor_text,
                &mut self.export.picker.caret,
            ));
        }
        if let Some(end) = self.export.picker.range.editing {
            let range = &mut self.export.picker.range;
            return Some(match end {
                RangeEnd::From => (&mut range.from_text, &mut range.from_caret),
                RangeEnd::To => (&mut range.to_text, &mut range.to_caret),
            });
        }
        None
    }

    fn clipboard_key(&mut self, ev: &gpui::KeyDownEvent, cx: &mut Context<Self>) -> bool {
        let m = &ev.keystroke.modifiers;
        if !(m.control || m.platform) || m.alt {
            return false;
        }
        match ev.keystroke.key.as_str() {
            "c" | "x" => {
                let Some((text, caret)) = self.focused_text_mut() else {
                    return false;
                };
                let Some(selected) = self::textline::selected_text(text, caret) else {
                    return true;
                };
                let selected = selected.to_string();
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(selected));
                if ev.keystroke.key == "x"
                    && let Some((text, caret)) = self.focused_text_mut()
                {
                    self::textline::delete_selection(text, caret);
                }
                true
            }
            "v" => {
                let Some(item) = cx.read_from_clipboard() else {
                    return false;
                };
                let Some(pasted) = item.text() else {
                    return false;
                };
                let Some((text, caret)) = self.focused_text_mut() else {
                    return false;
                };
                self::textline::insert_text(text, caret, &pasted);
                true
            }
            _ => false,
        }
    }

    fn on_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        match self.modal.as_ref() {
            Some(ActiveModal::Entry(_)) => return self.on_dialog_key(ev),
            Some(ActiveModal::Project(_)) => return self.on_project_key(ev),
            Some(ActiveModal::Split(_)) => return self.on_split_key(ev),
            Some(ActiveModal::Source(_)) => return self.on_source_key(ev),
            Some(ActiveModal::Sync(_)) => return self.on_sync_key(ev),
            Some(ActiveModal::Recolour(_)) => return self.on_recolour_key(ev),
            _ => {}
        }
        if self.entry_filter.editing {
            return self.on_filter_key(ev);
        }
        if self.export.picker.editing {
            return self.on_anchor_key(ev);
        }
        if self.export.picker.range.editing.is_some() {
            return self.on_range_key(ev);
        }
        match self.modal.as_ref() {
            Some(ActiveModal::Merge(_)) => return self.on_merge_key(ev),
            Some(ActiveModal::Delete(_)) => return self.on_delete_key(ev),
            Some(ActiveModal::DeleteProject(_)) => return self.on_delete_project_key(ev),
            Some(ActiveModal::SourceRemove(_)) => return self.on_source_remove_key(ev),
            Some(ActiveModal::SyncCode(_)) => return self.on_sync_code_key(ev),
            Some(ActiveModal::SyncUnpair(_)) => return self.on_sync_unpair_key(ev),
            _ => {}
        }
        if ev.keystroke.key.as_str() == "tab" {
            self.settings_open = false;
            self.tab = cycle_tab(self.tab, ev.keystroke.modifiers.shift);
            if self.tab == Tab::Export {
                self.request_export_preview(true);
            }
            return true;
        }
        if ev.keystroke.key.as_str() == "escape" {
            if self.settings_open {
                self.settings_open = false;
                return true;
            }
            if self.entry_filter.is_active() {
                self.entry_filter.clear();
                self.selected = 0;
            }
            return true;
        }
        // Above here text fields and modals have already taken the key, so
        // Left/Right inside a day field move its caret rather than paging.
        if self.tab == Tab::Export
            && !self.settings_open
            && !self.export.picker.is_typing()
            && let Some(delta) = preview_page_key_delta(
                &ev.keystroke.key,
                ev.keystroke.modifiers.control,
                ev.keystroke.modifiers.alt,
                ev.keystroke.modifiers.platform,
            )
        {
            self.page_export_preview(delta);
            return true;
        }
        let Some(ch) = ev.keystroke.key_char.as_deref() else {
            return true;
        };
        match ch {
            "q" => return false,
            "," => self.toggle_settings(),
            "1" => self.quick_add(QUICK_ADD_MS[0]),
            "2" => self.quick_add(QUICK_ADD_MS[1]),
            "3" => self.quick_add(QUICK_ADD_MS[2]),
            "4" => self.quick_add(QUICK_ADD_MS[3]),
            "a" => self.open_new_dialog(),
            "e" => self.open_edit_dialog(),
            "n" => self.open_project_prompt(),
            "r" => self.open_rename_prompt(),
            "c" => self.open_recolour_prompt_for_current(),
            "D" => self.open_delete_project_confirm_for_current(),
            "u" => match newest_quick_add(&self.cache.snapshot) {
                Some(id) => self.send(Action::UndoQuickAdd(id)),
                None => self.status = Some(StatusMsg::local("nothing to undo")),
            },
            "d" => self.open_delete_confirm(),
            "s" => self.open_split_prompt(),
            "m" => self.open_merge_confirm(),
            "o" => self.open_source_dialog(),
            "U" => self.on_update_key(),
            "[" => {
                if self.tab == Tab::Export {
                    self.step_export_anchor(-1);
                }
            }
            "]" => {
                if self.tab == Tab::Export {
                    self.step_export_anchor(1);
                }
            }
            "t" => {
                if self.tab == Tab::Export {
                    if self.export.picker.is_range() {
                        self.export.picker.start_range_editing(RangeEnd::From);
                    } else {
                        self.export.picker.start_editing();
                    }
                }
            }
            "/" => {
                self.entry_filter.editing = true;
            }
            "h" => self.project_cursor = self.project_cursor.saturating_sub(1),
            "l" => {
                if self.project_cursor + 1 < self.active_projects().len() {
                    self.project_cursor += 1;
                }
            }
            "j" => {
                if self.selected + 1 < self.visible_entry_indices().len() {
                    self.selected += 1;
                }
            }
            "k" => self.selected = self.selected.saturating_sub(1),
            _ => {}
        }
        true
    }

    fn step_export_anchor(&mut self, delta: i32) {
        match snapshot_tz(&self.cache.snapshot) {
            Ok(tz) => {
                if self.export.picker.is_active() {
                    self.export.picker.step(delta, &tz);
                    self.request_export_preview(true);
                }
            }
            Err(e) => self.status = Some(StatusMsg::local(e.to_string())),
        }
    }

    fn on_anchor_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        let m = &ev.keystroke.modifiers;
        if self
            .export
            .picker
            .edit_key(&ev.keystroke.key, m.shift, m.control)
        {
            return true;
        }
        match ev.keystroke.key.as_str() {
            "escape" => match snapshot_tz(&self.cache.snapshot) {
                Ok(tz) => self.export.picker.cancel_editing(&tz),
                Err(e) => {
                    self.export.picker.editing = false;
                    self.status = Some(StatusMsg::local(e.to_string()));
                }
            },
            "enter" => match snapshot_tz(&self.cache.snapshot) {
                Ok(tz) => {
                    if self.export.picker.commit(&tz) {
                        self.request_export_preview(true);
                    }
                }
                Err(e) => self.export.picker.error = Some(e.to_string()),
            },
            "backspace" => self.export.picker.backspace(),
            "tab" => {}
            _ => {
                if let Some(ch) = printable_char(ev)
                    && !self.ime.live
                {
                    self.export.picker.type_text(ch);
                }
            }
        }
        true
    }

    fn on_range_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        let m = &ev.keystroke.modifiers;
        if self
            .export
            .picker
            .range
            .edit_key(&ev.keystroke.key, m.shift, m.control)
        {
            return true;
        }
        match ev.keystroke.key.as_str() {
            "escape" => match snapshot_tz(&self.cache.snapshot) {
                Ok(tz) => self.export.picker.range.cancel_editing(&tz),
                Err(e) => {
                    self.export.picker.range.editing = None;
                    self.status = Some(StatusMsg::local(e.to_string()));
                }
            },
            "enter" => match snapshot_tz(&self.cache.snapshot) {
                Ok(tz) => {
                    if self.export.picker.range.commit(&tz) {
                        self.request_export_preview(true);
                    }
                }
                Err(e) => self.export.picker.range.error = Some(e.to_string()),
            },
            "backspace" => self.export.picker.range.backspace(),
            "tab" => {}
            _ => {
                if let Some(ch) = printable_char(ev)
                    && !self.ime.live
                {
                    self.export.picker.range.type_text(ch);
                }
            }
        }
        true
    }

    fn quick_add(&mut self, duration_ms: i64) {
        match self.current_project() {
            Some(p) => {
                let project = p.id.clone();
                self.send(Action::QuickAdd {
                    project,
                    ms: duration_ms,
                });
            }
            None => {
                self.status = Some(StatusMsg::local(
                    "create a project on the Projects tab before adding time",
                ));
            }
        }
    }

    fn on_update_key(&mut self) {
        match self.update.on_u() {
            UpdateKey::Note(text) => self.status = Some(StatusMsg::local(text)),
            UpdateKey::Install { url, version } => {
                self.status = Some(StatusMsg::local(format!("downloading v{version}…")));
                self.send(Action::InstallUpdate { url, version });
            }
        }
    }

    fn service_missing(&self) -> bool {
        self.status
            .as_ref()
            .is_some_and(|s| s.kind == StatusKind::NoService)
    }

    fn try_start_service(&mut self) {
        self.send(Action::StartService);
    }

    fn footer(&self) -> String {
        self.status
            .as_ref()
            .map(|s| s.text.clone())
            .unwrap_or_else(|| {
                if let Some(hint) = self.modal.as_ref().and_then(ActiveModal::footer_hint) {
                    hint.to_string()
                } else if self.export.picker.is_typing() {
                    "type a day YYYY-MM-DD · enter set · esc cancel".to_string()
                } else {
                    let mut hints =
                        "1–4 quick add · a add · / filter · , settings · tab tabs · q quit"
                            .to_string();
                    if let Some(version) = self.update.offer_update() {
                        hints.push_str(&format!(" · U v{version}"));
                    }
                    hints
                }
            })
    }
}

static FIRST_FRAME_LOGGED: AtomicBool = AtomicBool::new(false);

impl Render for TimetrackView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.drain();

        if !self.focus.is_focused(window) {
            self.focus.focus(window, cx);
        }

        let this = cx.entity();
        self.entity = Some(this.clone());
        let ime_entity = this.clone();
        let maximized = window.is_maximized();
        let resolved_theme = self.resolved_theme(window);
        let palette = Palette::for_theme(resolved_theme);
        if !FIRST_FRAME_LOGGED.swap(true, Ordering::Relaxed) {
            eprintln!("timetrack-gui: first frame rendered");
            eprintln!(
                "timetrack-gui: theme preference={} resolved={}",
                self.theme_pref.as_str(),
                resolved_theme.as_str()
            );
        }

        let root = div()
            .id("root")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .text_color(rgba(palette.body_text))
            .on_key_down(move |ev, _window, cx| {
                this.update(cx, |view, cx| {
                    if view.clipboard_key(ev, cx) {
                        cx.notify();
                    } else if !view.on_key(ev) {
                        cx.quit();
                    } else {
                        cx.notify();
                    }
                });
            })
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .w_full()
                    .bg(rgba(palette.window_bg))
                    .border_1()
                    .border_color(rgba(palette.window_border))
                    .when(!maximized, |el| el.rounded_xl().overflow_hidden())
                    .child(self.render_titlebar(window, &palette))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(if self.settings_open {
                                self.render_settings(resolved_theme, &palette)
                                    .into_any_element()
                            } else {
                                match self.tab {
                                    Tab::Home => self
                                        .render_home(resolved_theme, &palette)
                                        .into_any_element(),
                                    Tab::Projects => self
                                        .render_projects(resolved_theme, &palette)
                                        .into_any_element(),
                                    Tab::Export => self
                                        .render_export(resolved_theme, &palette)
                                        .into_any_element(),
                                }
                            })
                            .child(self.render_prompts(resolved_theme, &palette)),
                    )
                    .child(self.render_footer(&palette)),
            );
        self::ime::ImeRoot::wrap(root.into_any_element(), ime_entity, self.focus.clone())
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod testsupport;

mod chrome;
mod dialogs;
mod export;
mod icons;
mod ime;
mod keys;
mod modals;
mod mouse;
mod outcomes;
mod prefs;
mod render;
mod service;
mod source_sync;
mod state;
mod status;
mod tabs;
mod textline;
mod theme;
mod update;
