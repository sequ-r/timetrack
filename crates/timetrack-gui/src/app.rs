/* gui/app.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The main window. The bridge to the service -- the messages, the commands
//! and the thread that owns the bus connection -- is in `service.rs`.
//!
//! GPUI is single-threaded and owns the UI, but zbus is async, so the two meet
//! across a thread boundary: a background thread owns an async-io runtime and
//! the bus connection and forwards snapshots over a channel, while the UI
//! drains that channel during `render`. The view holds no authoritative state
//! -- every pixel it draws comes from a `Snapshot` the service produced, which
//! is what keeps the GUI and the CLI consistent when both are open.
//!
//! # Home is the week total, and nothing is above it
//!
//! The largest element on the Home tab is the current ISO week's total, and it
//! is the first thing in the column. No clock, no greeting, no header
//! (REQUIREMENTS §7). The number is the answer the app exists to give, so it
//! gets the top of the screen and everything else is quieter.
//!
//! # Nothing is running
//!
//! There is no timer state here, because there is none in the model. The Home
//! tab's primary control is the 5/15/30/60 quick-add row.

use self::dialogs::delete::{DeleteConfirm, delete_offer};
use self::dialogs::delete_project::{DeleteProjectConfirm, delete_project_offer};
use self::dialogs::entry::{EntryDialog, SaveOutcome, resolve_save};
use self::dialogs::merge::{MergeConfirm, merge_offer};
use self::dialogs::project::{ProjectPrompt, ProjectSave, resolve_project_prompt};
use self::dialogs::recolour::{RecolourPrompt, RecolourSave, resolve_recolour};
#[cfg(test)]
use self::dialogs::source::CredentialSave;
use self::dialogs::source::{
    SourceDialog, SourceField, SourceKind, SourceRemoveConfirm, SourceSave, resolve_source_dialog,
    source_remove_offer,
};
use self::dialogs::split::{SplitPrompt, resolve_split};
use self::dialogs::sync::{
    SyncCodeDialog, SyncDialog, SyncField, SyncMode, SyncSave, SyncUnpairConfirm,
    resolve_sync_dialog,
};
use self::export::picker::{ExportPicker, RangeEnd};
use self::keys::printable_char;
use self::mouse::MouseField;
use self::service::{Action, Msg, now_ms, spawn_service_thread};
use self::status::{StatusKind, StatusMsg, is_connection_notice};
use self::tabs::{Tab, cycle_tab};
use self::update::{AvailableUpdate, UpdateKey, UpdateState};
use gpui::prelude::*;
use gpui::{
    AsyncApp, Bounds, Context, Entity, FocusHandle, InteractiveElement, IntoElement, Pixels,
    Render, Styled, Window, div, rgba,
};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError};
use std::time::Duration;
use timetrack_core::QUICK_ADD_MS;
use timetrack_proto::{ProjectView, Snapshot};

/// The fallback snapshot cadence (#103).
///
/// Freshness normally arrives as a `Changed` signal the moment a
/// mutation persists, so this slow poll only covers what a signal
/// cannot: a service too old to emit, a missed signal, and the
/// clock rolling into a new week while nothing was recorded.
const REFRESH: Duration = Duration::from_secs(30);

/// The service's zone, from the snapshot's name, strictly (#102).
///
/// The GUI never reads its own `TZ`: the service is the zone authority.
/// Anything that turns typed local times into instants, or computes an
/// export from them, goes through here and surfaces the error inline
/// instead of parsing against a guessed zone.
fn snapshot_tz(
    snap: &timetrack_proto::Snapshot,
) -> Result<timetrack_core::Tz, timetrack_core::TzError> {
    timetrack_core::Tz::from_snapshot(&snap.tz)
}

/// The zone used only to *draw* times.
///
/// Before the first snapshot arrives the view holds the empty default
/// snapshot, which has no entries and no usable zone, yet a frame still
/// has to render. Drawing with UTC there is a placeholder, never a parse:
/// every action that could store an instant goes through
/// [`snapshot_tz`] and refuses on error.
fn display_tz(snap: &timetrack_proto::Snapshot) -> timetrack_core::Tz {
    snapshot_tz(snap).unwrap_or_else(|_| timetrack_core::Tz::utc())
}

/// The newest quick-add, which is what undo removes.
///
/// A free function over the snapshot rather than a method on the view, so the
/// rule is testable without constructing a GPUI view (which needs a live
/// service connection). Entries arrive newest first, so the first match is the
/// newest.
fn newest_quick_add(snap: &Snapshot) -> Option<String> {
    snap.entries
        .iter()
        .find(|e| e.source == timetrack_proto::EntrySource::QuickAdd)
        .map(|e| e.id.clone())
}

/// Which prompt, if any, currently owns the keyboard.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum OpenPrompt {
    Entry,
    Project,
    Split,
    Source,
    Sync,
    Merge,
    Delete,
    Recolour,
    DeleteProject,
    SourceRemove,
    SyncCode,
    SyncUnpair,
}

/// Which prompt is open, if one is.
///
/// The key handler and the renderer ask this same question, so a prompt that
/// captures the keyboard is always one that is on screen.
///
/// They used to disagree. The key handler dispatched to the prompts on every
/// tab, while the renderer drew them inside `render_home` -- so opening one on
/// the Projects or Export tab produced a modal that was never drawn and that
/// swallowed every keystroke: the window looked frozen and only `Esc` got
/// out. One question, asked once, is what keeps the two in step.
///
/// At most one prompt is open at a time (each one swallows the keys that
/// would open another), so the order below is the priority the key handler
/// already used: the entry dialog first, then the project prompt, the split
/// prompt, the source dialog (#153), the sync dialog (#176), the merge
/// confirmation, the delete confirmation, the three housekeeping prompts
/// (#104, #153), and the sync code/unpair modals last.
// Twelve flags, one per prompt: a struct would only rename the call sites'
// positional bools without making them clearer.
#[allow(clippy::too_many_arguments, clippy::fn_params_excessive_bools)]
fn which_prompt(
    entry: bool,
    project: bool,
    split: bool,
    source: bool,
    sync: bool,
    merge: bool,
    delete: bool,
    recolour: bool,
    delete_project: bool,
    source_remove: bool,
    sync_code: bool,
    sync_unpair: bool,
) -> Option<OpenPrompt> {
    if entry {
        Some(OpenPrompt::Entry)
    } else if project {
        Some(OpenPrompt::Project)
    } else if split {
        Some(OpenPrompt::Split)
    } else if source {
        Some(OpenPrompt::Source)
    } else if sync {
        Some(OpenPrompt::Sync)
    } else if merge {
        Some(OpenPrompt::Merge)
    } else if delete {
        Some(OpenPrompt::Delete)
    } else if recolour {
        Some(OpenPrompt::Recolour)
    } else if delete_project {
        Some(OpenPrompt::DeleteProject)
    } else if source_remove {
        Some(OpenPrompt::SourceRemove)
    } else if sync_code {
        Some(OpenPrompt::SyncCode)
    } else if sync_unpair {
        Some(OpenPrompt::SyncUnpair)
    } else {
        None
    }
}

/// Whether the tabs should say "Connecting" instead of drawing data.
///
/// Before the first snapshot the view holds an empty default, and drawing
/// it would claim the store is empty ("Nothing tracked yet", "No projects
/// yet") when nothing has been heard at all. Any status ends it too: word
/// of a connection problem has arrived, and the footer is already telling
/// that story (with the start-service offer, when that is the problem).
fn show_connecting(snapshot_received: bool, status_kind: Option<StatusKind>) -> bool {
    !snapshot_received && status_kind.is_none()
}

/// The action a confirmed merge sends. Shared by the second `m` and the
/// banner's Confirm button, so a click can never send a different
/// payload than the keystroke the banner was opened for.
fn merge_action(confirm: &MergeConfirm) -> Action {
    Action::MergeEntries {
        ids: confirm.ids.clone(),
    }
}

/// The action a confirmed entry delete sends. Shared by the second `d`
/// and the banner's Confirm button, like `merge_action`.
fn delete_action(confirm: &DeleteConfirm) -> Action {
    Action::DeleteEntry(confirm.id.clone())
}

/// The action a confirmed project delete sends. Shared by the second
/// `D` and the banner's Confirm button, like `merge_action`.
fn delete_project_action(confirm: &DeleteProjectConfirm) -> Action {
    Action::DeleteProject(confirm.id.clone())
}

/// The action a confirmed source remove sends. The banner opens from a
/// row button only, so the Confirm button is the one route here.
fn remove_source_action(confirm: &SourceRemoveConfirm) -> Action {
    Action::RemoveSource(confirm.id.clone())
}

/// A project's display name for a sentence: the sanitized name when the
/// snapshot knows it, the id when it does not (the same fallback the
/// entry rows use).
fn project_display(snapshot: &Snapshot, id: &str) -> String {
    snapshot
        .projects
        .iter()
        .find(|p| p.id == id)
        .map(|p| timetrack_core::sanitize_display(&p.name))
        .unwrap_or_else(|| id.to_string())
}

/// A source's display label for a sentence: the sanitized label when
/// the view knows it, the id when it does not.
fn source_display(sources: &[timetrack_proto::SourceView], id: &str) -> String {
    sources
        .iter()
        .find(|s| s.id == id)
        .map(|s| {
            let label = timetrack_core::sanitize_display(&s.label);
            if label.is_empty() {
                id.to_string()
            } else {
                label
            }
        })
        .unwrap_or_else(|| id.to_string())
}

/// The outcome slot an action takes in the view's pending queue, and the
/// sentence its success will show in the footer.
///
/// `None` (outer) takes no slot: the action reports through its own
/// message, never `ActionOk`, so a slot would steal the next real
/// action's label. `Some(None)` takes a slot with no sentence: it does
/// report through `ActionOk`, but the arriving snapshot is its feedback
/// already. Everything else names what it did, in the user's words
/// (project names, never ids), because a bare cleared footer left the
/// user to spot the change in the list themselves.
fn pending_outcome(
    action: &Action,
    snapshot: &Snapshot,
    sources: &[timetrack_proto::SourceView],
) -> Option<Option<String>> {
    let label = match action {
        Action::Refresh
        | Action::ExportCsv(_)
        | Action::InstallUpdate { .. }
        | Action::PickSyncFolder => return None,
        Action::StartService | Action::SyncShowCode => None,
        Action::QuickAdd { project, ms } => Some(format!(
            "added {} to {}",
            timetrack_core::format_compact(*ms),
            project_display(snapshot, project)
        )),
        Action::UndoQuickAdd(_) => Some("undid the quick add".to_string()),
        Action::DeleteEntry(_) => Some("entry deleted".to_string()),
        Action::ArchiveProject(id) => Some(format!("archived {}", project_display(snapshot, id))),
        Action::UnarchiveProject(id) => {
            Some(format!("unarchived {}", project_display(snapshot, id)))
        }
        Action::AddProject(name) => Some(format!(
            "created project {}",
            timetrack_core::sanitize_display(name)
        )),
        Action::UpdateProject { name, .. } => Some(format!(
            "renamed project to {}",
            timetrack_core::sanitize_display(name)
        )),
        Action::RecolourProject { id, .. } => {
            Some(format!("recoloured {}", project_display(snapshot, id)))
        }
        Action::DeleteProject(id) => {
            Some(format!("deleted project {}", project_display(snapshot, id)))
        }
        Action::SetProject { project, .. } => Some(format!(
            "moved entry to {}",
            project_display(snapshot, project)
        )),
        Action::AddEntry {
            project,
            started_at,
            ended_at,
            ..
        } => Some(format!(
            "added {} to {}",
            timetrack_core::format_compact(ended_at - started_at),
            project_display(snapshot, project)
        )),
        Action::SetTimes { .. } => Some("entry times updated".to_string()),
        Action::SetText { .. } => Some("entry text updated".to_string()),
        Action::SplitEntry { .. } => Some("entry split".to_string()),
        Action::MergeEntries { ids } => Some(format!("merged {} entries", ids.len())),
        Action::RefreshSources { id } => Some(match id {
            None => "calendars refreshed".to_string(),
            Some(_) => "source refreshed".to_string(),
        }),
        Action::ConfirmSuggestion(_) => Some("suggestion added".to_string()),
        Action::DismissSuggestion(_) => Some("suggestion dismissed".to_string()),
        Action::AddSource { label, locator, .. } => Some(format!("created source {}", {
            let label = timetrack_core::sanitize_display(label);
            if label.is_empty() {
                locator.rsplit('/').next().unwrap_or(locator).to_string()
            } else {
                label
            }
        })),
        Action::UpdateSource { id, .. } => {
            Some(format!("updated source {}", source_display(sources, id)))
        }
        Action::RemoveSource(id) => Some(format!("removed source {}", source_display(sources, id))),
        Action::SyncEnable { folder, .. } => Some(format!(
            "folder sync enabled for {}",
            timetrack_core::sanitize_display(folder)
        )),
        Action::SyncNow => Some("sync completed".to_string()),
        Action::SyncRepair => Some("sync repaired".to_string()),
        Action::SyncUnpair { delete_file } => Some(if *delete_file {
            "sync unpaired and device file deleted".to_string()
        } else {
            "sync unpaired".to_string()
        }),
        Action::SyncRotateKey => Some("sync key rotated — re-pair other devices".to_string()),
        Action::SyncRestoreConflict(_) => Some("conflict restored — sync to propagate".to_string()),
    };
    Some(label)
}

/// The Home entries text filter (#131): client-side over the snapshot the
/// view already holds, so totals, undo targets and exports are never
/// narrowed — only the entries list. `/` starts editing, typing narrows,
/// `enter` keeps the query, `escape` clears it entirely.
#[derive(Debug, Default, Clone)]
pub(crate) struct EntryFilter {
    pub(crate) query: String,
    pub(crate) editing: bool,
}

impl EntryFilter {
    /// Whether a query is narrowing the list (as opposed to merely editing).
    pub(crate) fn is_active(&self) -> bool {
        !self.query.is_empty()
    }

    /// Drop the query and leave editing mode.
    pub(crate) fn clear(&mut self) {
        self.query.clear();
        self.editing = false;
    }
}

pub struct TimetrackView {
    /// Snapshots, on their own bounded channel: a stale one is worth
    /// nothing, so the queue never grows (see `spawn_service_thread`).
    snapshots: Receiver<Snapshot>,
    /// Errors, statuses and action results: never dropped.
    rx: Receiver<Msg>,
    actions: Sender<Action>,
    snapshot: Snapshot,
    /// Pending external suggestions (§19), forwarded by the service
    /// thread when they change. Empty against a bus-only service.
    suggestions: Vec<timetrack_proto::SuggestionView>,
    /// Registered external sources (#153), forwarded by the service
    /// thread when they change. Empty against a bus-only service.
    sources: Vec<timetrack_proto::SourceView>,
    /// Folder-sync state (#176), forwarded by the service thread when it changes.
    sync_status: Option<timetrack_proto::SyncStatusView>,
    /// Unresolved folder-sync conflicts (#176), forwarded when they change.
    sync_conflicts: Vec<timetrack_proto::SyncConflictView>,
    /// Whether any snapshot has arrived yet. Until it has, `snapshot`
    /// is the empty default and the tabs say "Connecting" rather than
    /// drawing it as an empty store (see `show_connecting`).
    snapshot_received: bool,
    status: Option<StatusMsg>,
    /// The success sentences of actions sent but not yet answered, in
    /// send order (see `pending_outcome`). The service thread answers
    /// in that same order, so each `ActionOk` or error consumes the
    /// front slot. A queue, not one slot: two quick-adds in flight
    /// must not let the first answer wear the second's label.
    pending_outcomes: VecDeque<Option<String>>,
    /// Position within the *visible* (filtered) entries list, not the
    /// snapshot's: `visible_entry_indices` translates it (#131).
    selected: usize,
    tab: Tab,
    entry_filter: EntryFilter,
    /// Index into the active projects, for quick-add attribution.
    project_cursor: usize,
    /// Entity handle, used to attach click handlers from inside `render`
    /// (which only has `&self`).
    entity: Option<Entity<Self>>,
    /// Focus for the root element.
    ///
    /// This is not optional polish. gpui dispatches a key event along the
    /// ancestor path of the *focused* node only, so without a focused element
    /// the root's `on_key_down` never runs and the whole keyboard is dead --
    /// the window looks alive, tabs respond to clicks, and nothing else
    /// responds to anything. The handle is focused on the first frame.
    focus: FocusHandle,
    /// Whether the one-time focus-on-render has happened. Re-focusing every
    /// frame would steal focus back from anything focusable the user reaches
    /// later, which would break Tab navigation.
    /// The manual-entry dialog, when open. Modal: while this is `Some` every
    /// keystroke goes to the dialog and the app shortcuts are suspended.
    dialog: Option<EntryDialog>,
    /// The project prompt, when open. Modal like the dialog: `None` creates,
    /// `Some` with an id renames.
    project_prompt: Option<ProjectPrompt>,
    /// The split prompt, when open. Modal like the dialog.
    split_prompt: Option<SplitPrompt>,
    /// A pending merge confirmation. Only `m` (confirm), escape (cancel)
    /// and `q` (quit) do anything on the keyboard while this is `Some`;
    /// the banner's buttons confirm and cancel with the mouse.
    merge_confirm: Option<MergeConfirm>,
    /// A pending delete confirmation. Only `d` (confirm), escape (cancel)
    /// and `q` (quit) do anything on the keyboard while this is `Some`;
    /// the banner's buttons confirm and cancel with the mouse.
    delete_confirm: Option<DeleteConfirm>,
    /// The recolour prompt, when open (#104). Modal like the project
    /// prompt: one typed field.
    recolour_prompt: Option<RecolourPrompt>,
    /// A pending delete-project confirmation (#104). Only `D` (confirm),
    /// escape (cancel) and `q` (quit) do anything on the keyboard while
    /// this is `Some`; the banner's buttons do it with the mouse.
    delete_project_confirm: Option<DeleteProjectConfirm>,
    /// The source dialog (#153), when open. Modal like the entry
    /// dialog: `None` registers, `Some` with an id edits.
    source_dialog: Option<SourceDialog>,
    /// A pending source-removal confirmation (#153). The banner opens
    /// from a row button only, so the keyboard only cancels it (escape)
    /// or quits (`q`); the Confirm button executes.
    source_remove_confirm: Option<SourceRemoveConfirm>,
    /// The folder-sync setup dialog (#176), when open.
    sync_dialog: Option<SyncDialog>,
    /// The pairing-code modal dialog (#176), when open.
    sync_code_dialog: Option<SyncCodeDialog>,
    /// Pending folder-sync unpair confirmation (#176), when open.
    sync_unpair_confirm: Option<SyncUnpairConfirm>,
    /// The Export tab's scope-plus-anchor picker (spec #19). The anchor
    /// defaults to now at view creation; all time ignores it.
    export_picker: ExportPicker,
    /// Where the last export save went, and whether the portal granted it.
    /// `None` before the first save. Drives the Export tab's location line:
    /// a portal grant names its chosen path, anything else (direct save or
    /// no save yet) keeps the home-directory wording.
    export_last_dest: Option<String>,
    export_last_via_portal: bool,
    /// The AppImage self-update state. The check runs once at startup on a
    /// background thread; `U` arms and then sends the install.
    update: UpdateState,
    /// Whether the last paint registered the text-input handler (#126).
    /// While set, the platform delivers field text through the handler —
    /// plain typing included — so the key handlers stand down from
    /// inserting it themselves. Decided and recorded in the same paint
    /// (see `ime::ImeRoot`), so the two paths can never double-insert
    /// or drop a key between them.
    ime_live: bool,
    /// The field a click-drag started in, while the button is held
    /// (#127). Moves over any other row are ignored until release.
    mouse_drag: Option<MouseField>,
    /// Where each mouse field's text painted last (#127): the text
    /// origin a click maps through. Entries go stale when their field
    /// unmounts, so readers check the field is live first.
    field_bounds: HashMap<MouseField, Bounds<Pixels>>,
}

impl TimetrackView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let (snapshots, rx, actions) = spawn_service_thread();
        let view = TimetrackView {
            snapshots,
            rx,
            actions,
            snapshot: Snapshot::default(),
            suggestions: Vec::new(),
            sources: Vec::new(),
            sync_status: None,
            sync_conflicts: Vec::new(),
            snapshot_received: false,
            status: None,
            pending_outcomes: VecDeque::new(),
            selected: 0,
            tab: Tab::Home,
            entry_filter: EntryFilter::default(),
            project_cursor: 0,
            entity: None,
            focus: cx.focus_handle(),
            dialog: None,
            project_prompt: None,
            split_prompt: None,
            merge_confirm: None,
            delete_confirm: None,
            recolour_prompt: None,
            delete_project_confirm: None,
            source_dialog: None,
            source_remove_confirm: None,
            sync_dialog: None,
            sync_code_dialog: None,
            sync_unpair_confirm: None,
            export_picker: ExportPicker::new(now_ms()),
            export_last_dest: None,
            export_last_via_portal: false,
            update: UpdateState {
                applies: timetrack_update::app_image_path().is_some(),
                disabled: std::env::var_os(timetrack_update::NO_UPDATE_ENV).is_some(),
                ..Default::default()
            },
            ime_live: false,
            mouse_drag: None,
            field_bounds: HashMap::new(),
        };
        view.schedule_poll(cx);
        view
    }

    /// Re-render a few times a second so a queued service snapshot shows up
    /// promptly.
    ///
    /// `cx.spawn` hands the future a `WeakEntity`, so the entity is not kept
    /// alive by its own timer task; if the window closes the upgrade fails and
    /// the loop ends.
    fn schedule_poll(&self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx: &mut AsyncApp| {
            loop {
                cx.background_executor()
                    .timer(Duration::from_millis(300))
                    .await;
                // `update` alone does not re-render: gpui only paints after
                // `notify`, so a drained snapshot with no notify would sit in
                // state until the next pointer motion happened to repaint.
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

    // NOTE: the service connection deliberately does NOT happen inside a
    // `cx.spawn` future. gpui drives those on its own executor threads, and
    // zbus' blocking/async-io backend is fine there but its tokio backend is
    // not. Everything bus-related is confined to the dedicated std::thread in
    // `spawn_service_thread`, which owns an async-io runtime of its own.

    /// Take a fresh snapshot. Returns whether anything visible changed.
    fn apply_snapshot(&mut self, s: Snapshot) -> bool {
        let mut changed = false;
        // The first snapshot ends "Connecting" even when it equals the
        // empty default (a genuinely empty store): hearing that the
        // store is empty is itself visible change.
        if !self.snapshot_received {
            self.snapshot_received = true;
            changed = true;
        }
        if s != self.snapshot {
            self.snapshot = s;
            changed = true;
        }
        // The typed day mirrors the anchor's local day: re-mirror
        // it from the snapshot zone now that a real zone exists.
        // User edits stay intact — only the just-opened value is
        // fixed (see `refresh_from_snapshot`).
        // An unusable zone leaves the picker as it is; the first action
        // that needs the zone surfaces the error inline (#102).
        let before = self.export_picker.anchor_text.clone();
        if let Ok(tz) = snapshot_tz(&self.snapshot) {
            self.export_picker.refresh_from_snapshot(&tz);
        }
        if self.export_picker.anchor_text != before {
            changed = true;
        }
        // A routine snapshot must not wipe feedback from the last
        // action: snapshots follow actions, so clearing here
        // made error reports from the service thread unreadable.
        //
        // Two notices are the exception, because a snapshot is
        // what proves them over: the service is there again
        // ("service is not running"), and it is speaking the
        // interface this client speaks ("different versions" --
        // the user reinstalled whichever side was older). An
        // ordinary action error survives until the next one.
        if self
            .status
            .as_ref()
            .is_some_and(|s| is_connection_notice(s.kind))
        {
            self.status = None;
            changed = true;
        }
        // The lists can shrink under the cursor when something is
        // removed, which would otherwise index out of bounds. The
        // entries cursor lives in filtered space (#131), so it clamps
        // against the visible count, not the snapshot's.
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

    /// Fold every queued message into one refresh. Several may be pending and
    /// only the newest snapshot matters.
    ///
    /// Returns whether anything visible changed, so the background poll can
    /// skip the re-render when the service had nothing new to say instead of
    /// repainting several times a second forever.
    fn drain(&mut self) -> bool {
        let mut changed = false;
        // Set the status only when it differs: the service thread resends
        // nothing, but snapshots arrive routinely and must not count as
        // change on their own.
        let set_status = |status: &mut Option<StatusMsg>, note: StatusMsg, changed: &mut bool| {
            if status.as_ref() != Some(&note) {
                *status = Some(note);
                *changed = true;
            }
        };
        // The snapshot channel is bounded, so it holds at most one. Take the
        // newest one waiting and leave the rest: a snapshot a second old is
        // worth nothing, and the next tick's arrives.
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
                    // The failed action's success sentence will never be
                    // spoken; drop its slot so the next action's answer
                    // is not labelled with it.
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
                    if self.export_last_dest.as_deref() != Some(dest.as_str())
                        || self.export_last_via_portal != via_portal
                    {
                        self.export_last_dest = Some(dest);
                        self.export_last_via_portal = via_portal;
                        changed = true;
                    }
                }
                Ok(Msg::ActionOk) => {
                    // A success speaks: the sentence queued when the
                    // action was sent replaces whatever error stood
                    // there, and stays until the next note (the same
                    // lifetime an export's saved line already had). A
                    // slot with no sentence, or no slot at all, keeps
                    // the old behaviour of just dismissing the previous
                    // error -- but only one the actions own. The
                    // "service is not running" notice belongs to the
                    // connection, not to any action.
                    match self.pending_outcomes.pop_front() {
                        Some(Some(label)) if !self.service_missing() => {
                            set_status(&mut self.status, StatusMsg::local(label), &mut changed)
                        }
                        _ => {
                            if !self.service_missing() && self.status.is_some() {
                                self.status = None;
                                changed = true;
                            }
                        }
                    }
                }
                Ok(Msg::UpdateAvailable { version, url }) => {
                    // The check found a newer release. The footer announces
                    // it; nothing downloads until the user presses `U` twice.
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
                    self.suggestions = fresh;
                    changed = true;
                }
                Ok(Msg::Sources(fresh)) => {
                    self.sources = fresh;
                    changed = true;
                }
                Ok(Msg::SyncStatus(fresh)) => {
                    if self.sync_status.as_ref() != Some(&fresh) {
                        self.sync_status = Some(fresh);
                        changed = true;
                    }
                }
                Ok(Msg::SyncConflicts(fresh)) => {
                    if self.sync_conflicts != fresh {
                        self.sync_conflicts = fresh;
                        changed = true;
                    }
                }
                Ok(Msg::SyncCode { code, rotated }) => {
                    self.sync_code_dialog = Some(SyncCodeDialog {
                        code,
                        rotated,
                        copied: false,
                    });
                    changed = true;
                }
                Ok(Msg::SyncFolderPicked(path)) => {
                    if let Some(dlg) = self.sync_dialog.as_mut() {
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
        // Queue the success sentence before the action can be answered:
        // the service thread answers in send order, so the queue and
        // the answers stay in step (see `pending_outcome`).
        if let Some(outcome) = pending_outcome(&a, &self.snapshot, &self.sources) {
            self.pending_outcomes.push_back(outcome);
        }
        let _ = self.actions.send(a);
    }

    /// Whether the tabs should say "Connecting" (see `show_connecting`).
    pub(crate) fn connecting(&self) -> bool {
        show_connecting(self.snapshot_received, self.status.as_ref().map(|s| s.kind))
    }

    /// Projects offered for new entries: archived ones are hidden, because
    /// archiving is about not choosing them, not about erasing their history
    /// (REQUIREMENTS §14).
    fn active_projects(&self) -> Vec<&ProjectView> {
        self.snapshot
            .projects
            .iter()
            .filter(|p| !p.archived)
            .collect()
    }

    fn current_project(&self) -> Option<&ProjectView> {
        self.active_projects().get(self.project_cursor).copied()
    }

    /// The snapshot index under the cursor: the cursor is a position in
    /// the filtered list, and every entry action (edit, split, merge,
    /// delete) names a snapshot entry (#131).
    fn selected_snapshot_index(&self) -> Option<usize> {
        self.visible_entry_indices().get(self.selected).copied()
    }

    /// Handle a key press while the entries filter is being typed. Always
    /// returns true: `q` types a "q" here rather than quitting, and
    /// `escape` clears the filter.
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
                // Printable text, and only that: same gate as the other
                // prompts, so shortcuts never leak into the query.
                if let Some(ch) = printable_char(ev) {
                    self.entry_filter.query.push_str(ch);
                    self.selected = 0;
                }
            }
        }
        true
    }

    /// Which prompt is open, if one is.
    ///
    /// The key handler and the renderer both ask this, so a prompt that
    /// captures the keyboard is always one that is drawn -- on whichever tab
    /// is showing.
    fn open_prompt(&self) -> Option<OpenPrompt> {
        which_prompt(
            self.dialog.is_some(),
            self.project_prompt.is_some(),
            self.split_prompt.is_some(),
            self.source_dialog.is_some(),
            self.sync_dialog.is_some(),
            self.merge_confirm.is_some(),
            self.delete_confirm.is_some(),
            self.recolour_prompt.is_some(),
            self.delete_project_confirm.is_some(),
            self.source_remove_confirm.is_some(),
            self.sync_code_dialog.is_some(),
            self.sync_unpair_confirm.is_some(),
        )
    }

    /// Handle a key press. Returns false when the app should quit.
    /// The text field a clipboard chord would act on, if any prompt with
    /// one is open (#109). Mirrors the routing priority of `on_key`:
    /// the entry dialog, then the project, split and source prompts,
    /// then the export anchor while it is being edited.
    fn focused_text_mut(&mut self) -> Option<(&mut String, &mut self::textline::Caret)> {
        if let Some(dlg) = self.dialog.as_mut() {
            return dlg.focused_text_mut();
        }
        if let Some(prompt) = self.project_prompt.as_mut() {
            return Some((&mut prompt.name, &mut prompt.caret));
        }
        if let Some(prompt) = self.split_prompt.as_mut() {
            return Some((&mut prompt.at, &mut prompt.caret));
        }
        if let Some(dlg) = self.source_dialog.as_mut() {
            return dlg.focused_text_mut();
        }
        if let Some(dlg) = self.sync_dialog.as_mut() {
            return dlg.focused_text_mut();
        }
        if self.export_picker.editing {
            return Some((
                &mut self.export_picker.anchor_text,
                &mut self.export_picker.caret,
            ));
        }
        // The range's open day field, if either (#133). The end copies
        // out first: the mutable borrow below cannot go through the
        // field it matches on.
        if let Some(end) = self.export_picker.range.editing {
            let range = &mut self.export_picker.range;
            return Some(match end {
                RangeEnd::From => (&mut range.from_text, &mut range.from_caret),
                RangeEnd::To => (&mut range.to_text, &mut range.to_caret),
            });
        }
        None
    }

    /// Ctrl+C / Ctrl+X / Ctrl+V against the focused field (#109).
    /// Handled here, ahead of `on_key`, because the clipboard lives on
    /// the gpui context the pure per-dialog handlers never see. Returns
    /// whether the key was a clipboard chord with a field to act on;
    /// outside a field the chords keep their normal fates (Ctrl+C in
    /// particular is not intercepted anywhere else).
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
        // A prompt that is open owns the keyboard, including the letters the
        // app shortcuts are bound to. Which prompt is open is one question
        // (`open_prompt`), and the renderer asks the same one -- so a prompt
        // that takes the keyboard is always one that is on screen.
        match self.open_prompt() {
            Some(OpenPrompt::Entry) => return self.on_dialog_key(ev),
            Some(OpenPrompt::Project) => return self.on_project_key(ev),
            Some(OpenPrompt::Split) => return self.on_split_key(ev),
            Some(OpenPrompt::Source) => return self.on_source_key(ev),
            Some(OpenPrompt::Sync) => return self.on_sync_key(ev),
            Some(OpenPrompt::Recolour) => return self.on_recolour_key(ev),
            // A merge or a delete waits its turn: the anchor field is typed
            // into first, and each is answered by its own key handler below.
            _ => {}
        }
        // The filter field owns the keyboard while it is being typed
        // in, like the modal prompts do.
        if self.entry_filter.editing {
            return self.on_filter_key(ev);
        }
        // The anchor day field owns the keyboard while it is being typed
        // in, like the modal prompts do.
        if self.export_picker.editing {
            return self.on_anchor_key(ev);
        }
        // The range's open day field, if either (#133). Anchor and range
        // never edit together: selecting one choice closes the other's
        // fields.
        if self.export_picker.range.editing.is_some() {
            return self.on_range_key(ev);
        }
        // A pending merge or delete only listens for its own answer.
        match self.open_prompt() {
            Some(OpenPrompt::Merge) => return self.on_merge_key(ev),
            Some(OpenPrompt::Delete) => return self.on_delete_key(ev),
            Some(OpenPrompt::DeleteProject) => return self.on_delete_project_key(ev),
            Some(OpenPrompt::SourceRemove) => return self.on_source_remove_key(ev),
            Some(OpenPrompt::SyncCode) => return self.on_sync_code_key(ev),
            Some(OpenPrompt::SyncUnpair) => return self.on_sync_unpair_key(ev),
            _ => {}
        }
        // Tab cycles the three tabs (§11); shift goes backward. The Tab key
        // carries no printable char, so this keys on the key name, like the
        // dialog's field cycling does.
        if ev.keystroke.key.as_str() == "tab" {
            self.tab = cycle_tab(self.tab, ev.keystroke.modifiers.shift);
            return true;
        }
        // Escape clears an active filter (#131); with no filter it is
        // swallowed like any other unbound key.
        if ev.keystroke.key.as_str() == "escape" {
            if self.entry_filter.is_active() {
                self.entry_filter.clear();
                self.selected = 0;
            }
            return true;
        }
        let Some(ch) = ev.keystroke.key_char.as_deref() else {
            return true;
        };
        match ch {
            "q" => return false,

            // 1-4 map to the quick-add buckets (REQUIREMENTS §6).
            "1" => self.quick_add(QUICK_ADD_MS[0]),
            "2" => self.quick_add(QUICK_ADD_MS[1]),
            "3" => self.quick_add(QUICK_ADD_MS[2]),
            "4" => self.quick_add(QUICK_ADD_MS[3]),

            // The manual-entry dialog (REQUIREMENTS §5): `a` for a new
            // interval, `e` to adjust the selected entry.
            "a" => self.open_new_dialog(),
            "e" => self.open_edit_dialog(),

            // Projects (§11): `n` names a new one, `r` renames the current
            // one. No numbered placeholders anywhere: every name is typed.
            "n" => self.open_project_prompt(),
            "r" => self.open_rename_prompt(),

            // Project housekeeping (#104): `c` recolours the current
            // project, `D` offers to delete it (the second `D` executes,
            // like `d` twice for an entry).
            "c" => self.open_recolour_prompt_for_current(),
            "D" => self.open_delete_project_confirm_for_current(),

            // Undo removes only the quick-added entry; delete is explicit.
            "u" => match newest_quick_add(&self.snapshot) {
                Some(id) => self.send(Action::UndoQuickAdd(id)),
                None => self.status = Some(StatusMsg::local("nothing to undo")),
            },
            "d" => self.open_delete_confirm(),

            // Split and merge (REQUIREMENTS §8).
            "s" => self.open_split_prompt(),
            "m" => self.open_merge_confirm(),

            // External sources (#153): `o` registers a new one; the
            // SOURCES section's rows edit, refresh and remove.
            "o" => self.open_source_dialog(),

            // Self-update (AppImage only): the first press arms the
            // install, the second one downloads it.
            "U" => self.on_update_key(),

            // Export anchor picker (spec #19): one press moves one period,
            // and `t` opens the typed day. Only on the Export tab; elsewhere
            // these keys stay unbound.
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
                    // Under the range choice `t` opens the from day; the
                    // to day opens by clicking it.
                    if self.export_picker.is_range() {
                        self.export_picker.start_range_editing(RangeEnd::From);
                    } else {
                        self.export_picker.start_editing();
                    }
                }
            }

            // The entries filter (#131): `/` types a query over the
            // snapshot, narrowing only the list — totals stay whole.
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

    /// Handle a key press while the entry dialog is open. Always returns true:
    /// `q` types a "q" here rather than quitting, and `escape` cancels.
    fn on_dialog_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        // Caret and selection keys (#109) edit the focused field; the
        // project field reports false and keeps its cycling keys below.
        if let Some(dlg) = self.dialog.as_mut() {
            let m = &ev.keystroke.modifiers;
            if dlg.edit_key(&ev.keystroke.key, m.shift, m.control) {
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.dialog = None;
            }
            "enter" => self.dialog_save(),
            "tab" => {
                if let Some(dlg) = self.dialog.as_mut() {
                    if ev.keystroke.modifiers.shift {
                        dlg.prev_field();
                    } else {
                        dlg.next_field();
                    }
                }
            }
            "backspace" => {
                if let Some(dlg) = self.dialog.as_mut() {
                    dlg.backspace();
                }
            }
            _ => {
                // Printable text, and only that: with control, alt or the
                // platform modifier held the keystroke is a shortcut, not
                // input, and key_char of a special key must not leak in.
                if let Some(ch) = printable_char(ev)
                    && let Some(dlg) = self.dialog.as_mut()
                {
                    // The project field cycles instead of taking text:
                    // `h`/`l`, the project keys everywhere else (#104).
                    if dlg.field == self::dialogs::entry::DialogField::Project {
                        match ch {
                            "h" => dlg.cycle_project(-1),
                            "l" => dlg.cycle_project(1),
                            _ => {}
                        }
                    // While the input handler is live the platform
                    // delivers the key through it (#126) — inserting
                    // here too would double every character.
                    } else if !self.ime_live {
                        dlg.type_text(ch);
                    }
                }
            }
        }
        true
    }

    /// Open a new-entry dialog for the current project.
    fn open_new_dialog(&mut self) {
        let current = self
            .current_project()
            .map(|p| (p.id.clone(), p.name.clone()));
        match current {
            Some((id, name)) => {
                self.status = None;
                self.dialog = Some(EntryDialog::new(id, name));
            }
            None => {
                self.status = Some(StatusMsg::local(
                    "create a project on the Projects tab before adding time",
                ));
            }
        }
    }

    /// Open an edit dialog for the selected entry: new endpoints, or new
    /// text, or a new project, or any of them. Empty times keep the
    /// current endpoints.
    fn open_edit_dialog(&mut self) {
        // The cursor is filtered (#131): the dialog edits the snapshot
        // entry under the visible position.
        let picked = self
            .selected_snapshot_index()
            .and_then(|i| self.snapshot.entries.get(i).cloned());
        match picked {
            Some(e) => {
                // The move targets are the active projects; the dialog
                // itself keeps the entry's current project representable
                // when it is archived (#104).
                let choices: Vec<(String, String)> = self
                    .active_projects()
                    .iter()
                    .map(|p| (p.id.clone(), p.name.clone()))
                    .collect();
                self.status = None;
                self.dialog = Some(EntryDialog::edit(
                    e.id,
                    e.project_id,
                    choices,
                    e.description,
                    e.started_at,
                    e.ended_at,
                ));
            }
            None => self.status = Some(StatusMsg::local("nothing to edit")),
        }
    }

    /// Cycle the edit dialog's project choice from a mouse click (#104):
    /// the keyboard path is `h`/`l` in the field, the click steps forward.
    pub(crate) fn cycle_dialog_project(&mut self, delta: i32) {
        if let Some(dlg) = self.dialog.as_mut() {
            dlg.cycle_project(delta);
        }
    }

    /// Focus one entry-dialog field from a mouse click on its row: the
    /// click route to the same focus Tab moves, so a mouse user can
    /// start typing in Start or End without tabbing through the form.
    pub(crate) fn focus_dialog_field(&mut self, field: self::dialogs::entry::DialogField) {
        if let Some(dlg) = self.dialog.as_mut() {
            dlg.focus_field(field);
        }
    }

    /// Open the project prompt for a new, typed name.
    fn open_project_prompt(&mut self) {
        self.status = None;
        self.project_prompt = Some(ProjectPrompt {
            edit_id: None,
            name: String::new(),
            caret: Default::default(),
            error: None,
        });
    }

    /// Open the project prompt to rename the current project, prefilled so
    /// small fixes keep most of the name.
    fn open_rename_prompt(&mut self) {
        let current = self
            .current_project()
            .map(|p| (p.id.clone(), p.name.clone()));
        match current {
            Some((id, name)) => {
                self.status = None;
                let caret = self::textline::Caret::at_end(&name);
                self.project_prompt = Some(ProjectPrompt {
                    edit_id: Some(id),
                    caret,
                    name,
                    error: None,
                });
            }
            None => self.status = Some(StatusMsg::local("nothing to rename")),
        }
    }

    /// Handle a key press while the project prompt is open. Always returns
    /// true: `q` types a "q" here rather than quitting, and `escape` cancels.
    fn on_project_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if let Some(prompt) = self.project_prompt.as_mut() {
            let m = &ev.keystroke.modifiers;
            if self::textline::handle_edit_key(
                &mut prompt.name,
                &mut prompt.caret,
                &ev.keystroke.key,
                m.shift,
                m.control,
            ) {
                prompt.error = None;
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.project_prompt = None;
            }
            "enter" => self.project_save(),
            "backspace" => {
                if let Some(prompt) = self.project_prompt.as_mut() {
                    self::textline::backspace(&mut prompt.name, &mut prompt.caret);
                    prompt.error = None;
                }
            }
            _ => {
                // Printable text, and only that: same gate as the other
                // prompts, so shortcuts never leak into the name. While
                // the input handler is live the platform delivers the
                // key through it (#126) — inserting here too would
                // double every character.
                if let Some(ch) = printable_char(ev)
                    && let Some(prompt) = self.project_prompt.as_mut()
                    && !self.ime_live
                {
                    self::textline::insert_text(&mut prompt.name, &mut prompt.caret, ch);
                    prompt.error = None;
                }
            }
        }
        true
    }

    /// Validate the project prompt and send it. Stays open with an error on
    /// empty input; closes on success. Duplicate names travel to the service,
    /// which owns uniqueness and reports them typed.
    fn project_save(&mut self) {
        let Some(prompt) = self.project_prompt.clone() else {
            return;
        };
        match resolve_project_prompt(&prompt) {
            Err(error) => {
                if let Some(open) = self.project_prompt.as_mut() {
                    open.error = Some(error.to_string());
                }
            }
            Ok(ProjectSave::Create { name }) => {
                self.send(Action::AddProject(name));
                self.project_prompt = None;
            }
            Ok(ProjectSave::Update { id, name }) => {
                self.send(Action::UpdateProject { id, name });
                self.project_prompt = None;
            }
        }
    }

    /// Open the recolour prompt for the current project (`c`).
    fn open_recolour_prompt_for_current(&mut self) {
        match self.current_project() {
            Some(p) => {
                let id = p.id.clone();
                self.open_recolour_prompt(&id);
            }
            None => self.status = Some(StatusMsg::local("nothing to recolour")),
        }
    }

    /// Open the recolour prompt for a project, prefilled with its current
    /// colour. Shared by the `c` key and the Projects rows' buttons, so
    /// both land on the same prompt (#104).
    pub(crate) fn open_recolour_prompt(&mut self, project_id: &str) {
        if let Some(p) = self
            .snapshot
            .projects
            .iter()
            .find(|p| p.id == project_id)
            .cloned()
        {
            self.status = None;
            self.recolour_prompt = Some(RecolourPrompt::new(p.id, p.name, p.colour));
        }
    }

    /// Handle a key press while the recolour prompt is open. Always returns
    /// true: `q` types a "q" here rather than quitting, and `escape` cancels.
    fn on_recolour_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.recolour_prompt = None;
            }
            "enter" => self.recolour_save(),
            "backspace" => {
                if let Some(prompt) = self.recolour_prompt.as_mut() {
                    prompt.text.pop();
                    prompt.error = None;
                }
            }
            _ => {
                if let Some(ch) = printable_char(ev)
                    && let Some(prompt) = self.recolour_prompt.as_mut()
                {
                    prompt.text.push_str(ch);
                    prompt.error = None;
                }
            }
        }
        true
    }

    /// Validate the recolour prompt and send it. Stays open with an error
    /// on bad hex; closes on success or when nothing changed.
    fn recolour_save(&mut self) {
        let Some(prompt) = self.recolour_prompt.clone() else {
            return;
        };
        match resolve_recolour(&prompt) {
            Err(error) => {
                if let Some(open) = self.recolour_prompt.as_mut() {
                    open.error = Some(error.to_string());
                }
            }
            Ok(RecolourSave::NoChange) => {
                self.recolour_prompt = None;
            }
            Ok(RecolourSave::Apply(colour)) => {
                self.send(Action::RecolourProject {
                    id: prompt.project_id,
                    colour,
                });
                self.recolour_prompt = None;
            }
        }
    }

    /// Offer the delete-project confirmation for the current project (`D`).
    fn open_delete_project_confirm_for_current(&mut self) {
        match self.current_project() {
            Some(p) => {
                let id = p.id.clone();
                self.open_delete_project_confirm(&id);
            }
            None => self.status = Some(StatusMsg::local("nothing to delete")),
        }
    }

    /// Offer the delete-project confirmation for a project, or say in the
    /// footer why it cannot go (last project, still has entries) — the
    /// core's own wording via the offer, and the service re-validates.
    /// Shared by the `D` key and the Projects rows' buttons (#104).
    pub(crate) fn open_delete_project_confirm(&mut self, project_id: &str) {
        match delete_project_offer(&self.snapshot, project_id) {
            Ok(confirm) => {
                self.status = None;
                self.delete_project_confirm = Some(confirm);
            }
            Err(msg) => self.status = Some(StatusMsg::local(msg)),
        }
    }

    /// Execute the pending delete-project confirmation: the second `D`
    /// and the banner's Confirm button both land here, so the mouse
    /// path sends exactly what the keyboard path sends.
    pub(crate) fn confirm_delete_project(&mut self) {
        if let Some(confirm) = self.delete_project_confirm.take() {
            self.send(delete_project_action(&confirm));
        }
    }

    /// Dismiss the pending delete-project confirmation without deleting:
    /// Escape and the banner's Cancel button both land here.
    pub(crate) fn cancel_delete_project(&mut self) {
        self.delete_project_confirm = None;
    }

    /// Handle a key press while a delete-project confirmation is pending.
    /// Only the confirmation's own answers do anything.
    fn on_delete_project_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_delete_project();
            return true;
        }
        match ev.keystroke.key_char.as_deref() {
            Some("D") => {
                self.confirm_delete_project();
                true
            }
            Some("q") => false,
            _ => true,
        }
    }

    /// Open the split prompt for the selected entry, if there is one.
    fn open_split_prompt(&mut self) {
        // The cursor is filtered (#131): the split names the snapshot
        // entry under the visible position.
        let picked = self
            .selected_snapshot_index()
            .and_then(|i| self.snapshot.entries.get(i).cloned());
        match picked {
            Some(e) => {
                self.status = None;
                self.split_prompt = Some(SplitPrompt {
                    entry_id: e.id,
                    started_at: e.started_at,
                    ended_at: e.ended_at,
                    at: String::new(),
                    caret: Default::default(),
                    error: None,
                });
            }
            None => self.status = Some(StatusMsg::local("nothing to split")),
        }
    }

    /// Handle a key press while the split prompt is open. Always returns
    /// true: `q` types a "q" here rather than quitting, and `escape` cancels.
    fn on_split_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if let Some(prompt) = self.split_prompt.as_mut() {
            let m = &ev.keystroke.modifiers;
            if self::textline::handle_edit_key(
                &mut prompt.at,
                &mut prompt.caret,
                &ev.keystroke.key,
                m.shift,
                m.control,
            ) {
                prompt.error = None;
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                self.split_prompt = None;
            }
            "enter" => self.split_save(),
            "backspace" => {
                if let Some(prompt) = self.split_prompt.as_mut() {
                    self::textline::backspace(&mut prompt.at, &mut prompt.caret);
                    prompt.error = None;
                }
            }
            _ => {
                // Printable text, and only that: same gate as the dialog, so
                // shortcuts and special keys never leak into the moment.
                // While the input handler is live the platform delivers
                // the key through it (#126) — inserting here too would
                // double every character.
                if let Some(ch) = printable_char(ev)
                    && let Some(prompt) = self.split_prompt.as_mut()
                    && !self.ime_live
                {
                    self::textline::insert_text(&mut prompt.at, &mut prompt.caret, ch);
                    prompt.error = None;
                }
            }
        }
        true
    }

    /// Validate the split prompt and send it. Stays open with an error on
    /// invalid input; closes on success.
    fn split_save(&mut self) {
        let Some(prompt) = self.split_prompt.clone() else {
            return;
        };
        let tz = match snapshot_tz(&self.snapshot) {
            Ok(tz) => tz,
            Err(e) => {
                if let Some(open) = self.split_prompt.as_mut() {
                    open.error = Some(e.to_string());
                }
                return;
            }
        };
        match resolve_split(&prompt, now_ms(), &tz) {
            Err(msg) => {
                if let Some(open) = self.split_prompt.as_mut() {
                    open.error = Some(msg);
                }
            }
            Ok(at_ms) => {
                self.send(Action::SplitEntry {
                    id: prompt.entry_id,
                    at_ms,
                });
                self.split_prompt = None;
            }
        }
    }

    /// Open the source dialog to register a new source (`o`).
    fn open_source_dialog(&mut self) {
        let choices: Vec<(String, String)> = self
            .active_projects()
            .iter()
            .map(|p| (p.id.clone(), p.name.clone()))
            .collect();
        self.status = None;
        self.source_dialog = Some(SourceDialog::new(choices));
    }

    /// Open the source dialog to edit a source, from its row's button.
    /// A kind this GUI does not know refuses in the footer rather than
    /// opening a dialog that would re-save it as something else.
    pub(crate) fn open_source_edit(&mut self, source_id: &str) {
        let found = self.sources.iter().find(|s| s.id == source_id).cloned();
        match found {
            Some(src) => match SourceKind::parse(&src.kind) {
                Some(kind) => {
                    let choices: Vec<(String, String)> = self
                        .active_projects()
                        .iter()
                        .map(|p| (p.id.clone(), p.name.clone()))
                        .collect();
                    self.status = None;
                    self.source_dialog = Some(SourceDialog::edit(
                        src.id,
                        kind,
                        src.locator,
                        src.label,
                        src.project_id,
                        src.username,
                        src.has_credential,
                        choices,
                    ));
                }
                None => {
                    self.status = Some(StatusMsg::local(format!(
                        "source kind '{}' is newer than this GUI; update to edit it",
                        src.kind
                    )));
                }
            },
            None => self.status = Some(StatusMsg::local("that source is gone; refresh")),
        }
    }

    /// Handle a key press while the source dialog is open. Always returns
    /// true: `q` types a "q" here rather than quitting, and `escape` cancels.
    fn on_source_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        // Caret and selection keys (#109) edit the focused field; the
        // cycling fields report false and keep their keys below.
        if let Some(dlg) = self.source_dialog.as_mut() {
            let m = &ev.keystroke.modifiers;
            if dlg.edit_key(&ev.keystroke.key, m.shift, m.control) {
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => {
                if let Some(dlg) = self.source_dialog.as_mut() {
                    dlg.clear_secret();
                }
                self.source_dialog = None;
            }
            "enter" => self.source_save(),
            "tab" => {
                if let Some(dlg) = self.source_dialog.as_mut() {
                    if ev.keystroke.modifiers.shift {
                        dlg.prev_field();
                    } else {
                        dlg.next_field();
                    }
                }
            }
            "backspace" => {
                if let Some(dlg) = self.source_dialog.as_mut() {
                    dlg.backspace();
                }
            }
            _ => {
                // Printable text, and only that: with control, alt or the
                // platform modifier held the keystroke is a shortcut, not
                // input, and key_char of a special key must not leak in.
                if let Some(ch) = printable_char(ev)
                    && let Some(dlg) = self.source_dialog.as_mut()
                {
                    // The cycling fields step instead of taking text:
                    // `h`/`l`, the project keys everywhere else (#104).
                    match dlg.field {
                        SourceField::Kind => match ch {
                            "h" => dlg.cycle_kind(-1),
                            "l" => dlg.cycle_kind(1),
                            _ => {}
                        },
                        SourceField::Project => match ch {
                            "h" => dlg.cycle_project(-1),
                            "l" => dlg.cycle_project(1),
                            _ => {}
                        },
                        SourceField::RemoveCredential => match ch {
                            "h" | "l" => dlg.toggle_remove_credential(),
                            _ => {}
                        },
                        // While the input handler is live the platform
                        // delivers the key through it (#126) — inserting
                        // here too would double every character.
                        _ => {
                            if !self.ime_live {
                                dlg.type_text(ch);
                            }
                        }
                    }
                }
            }
        }
        true
    }

    /// Validate the source dialog and send it. Stays open with an error
    /// on a blank locator; closes on success. Duplicates and the harder
    /// refusals travel to the service, which owns source validity and
    /// reports them typed into the footer.
    fn source_save(&mut self) {
        let Some(dlg) = self.source_dialog.as_ref() else {
            return;
        };
        match resolve_source_dialog(dlg) {
            Err(msg) => {
                if let Some(open) = self.source_dialog.as_mut() {
                    open.error = Some(msg);
                }
            }
            Ok(SourceSave::Create {
                kind,
                locator,
                project_id,
                label,
                credential,
            }) => {
                self.send(Action::AddSource {
                    kind,
                    locator,
                    project_id,
                    label,
                    credential,
                });
                self.close_source_dialog();
            }
            Ok(SourceSave::Update {
                id,
                kind,
                locator,
                project_id,
                label,
                credential,
            }) => {
                self.send(Action::UpdateSource {
                    id,
                    kind,
                    locator,
                    project_id,
                    label,
                    credential,
                });
                self.close_source_dialog();
            }
        }
    }

    /// Close the source dialog after a save is sent: the typed secret
    /// is wiped first, so it never lingers in dialog state past the
    /// action that carries it (redacted) to the service thread.
    fn close_source_dialog(&mut self) {
        if let Some(dlg) = self.source_dialog.as_mut() {
            dlg.clear_secret();
        }
        self.source_dialog = None;
    }

    /// Toggle forgetting the stored credential, from the dialog's
    /// remove row click: the keyboard path is `h`/`l` in the field.
    pub(crate) fn toggle_source_remove_credential(&mut self) {
        if let Some(dlg) = self.source_dialog.as_mut() {
            dlg.toggle_remove_credential();
        }
    }

    /// Cycle the source dialog's kind from a mouse click: the keyboard
    /// path is `h`/`l` in the field, the click steps forward.
    pub(crate) fn cycle_source_kind(&mut self, delta: i32) {
        if let Some(dlg) = self.source_dialog.as_mut() {
            dlg.cycle_kind(delta);
        }
    }

    /// Cycle the source dialog's mapping from a mouse click, like the kind.
    pub(crate) fn cycle_source_project(&mut self, delta: i32) {
        if let Some(dlg) = self.source_dialog.as_mut() {
            dlg.cycle_project(delta);
        }
    }

    /// Focus one source-dialog field from a mouse click on its row: the
    /// click route to the same focus Tab moves.
    pub(crate) fn focus_source_field(&mut self, field: SourceField) {
        if let Some(dlg) = self.source_dialog.as_mut() {
            dlg.focus_field(field);
        }
    }

    /// Offer the source-removal confirmation for a source, from its row's
    /// button. The banner names what goes with it; the service
    /// re-validates on execute.
    pub(crate) fn open_source_remove_confirm(&mut self, source_id: &str) {
        match self.sources.iter().find(|s| s.id == source_id).cloned() {
            Some(src) => {
                let pending = self
                    .suggestions
                    .iter()
                    .filter(|s| s.source_id == source_id)
                    .count();
                self.status = None;
                self.source_remove_confirm =
                    Some(source_remove_offer(&src.label, &src.id, pending));
            }
            None => self.status = Some(StatusMsg::local("that source is gone; refresh")),
        }
    }

    /// Execute the pending source removal: the banner's Confirm button
    /// lands here.
    pub(crate) fn confirm_source_remove(&mut self) {
        if let Some(confirm) = self.source_remove_confirm.take() {
            self.send(remove_source_action(&confirm));
        }
    }

    /// Dismiss the pending source removal without removing: Escape and
    /// the banner's Cancel button both land here.
    pub(crate) fn cancel_source_remove(&mut self) {
        self.source_remove_confirm = None;
    }

    /// Handle a key press while a source-removal confirmation is pending.
    /// The banner opens from a row button only, so the keyboard only
    /// cancels it; anything else is swallowed.
    fn on_source_remove_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_source_remove();
            return true;
        }
        !matches!(ev.keystroke.key_char.as_deref(), Some("q"))
    }

    /// Open the folder-sync setup dialog in Create or Join mode (#176).
    pub(crate) fn open_sync_dialog(&mut self, mode: SyncMode) {
        self.status = None;
        self.sync_dialog = Some(SyncDialog::new(mode));
    }

    pub(crate) fn close_sync_dialog(&mut self) {
        if let Some(dlg) = self.sync_dialog.as_mut() {
            dlg.clear_code();
        }
        self.sync_dialog = None;
    }

    pub(crate) fn cycle_sync_mode(&mut self, delta: i32) {
        if let Some(dlg) = self.sync_dialog.as_mut() {
            dlg.cycle_mode(delta);
        }
    }

    pub(crate) fn focus_sync_field(&mut self, field: SyncField) {
        if let Some(dlg) = self.sync_dialog.as_mut() {
            dlg.focus_field(field);
        }
    }

    pub(crate) fn pick_sync_folder(&mut self) {
        self.send(Action::PickSyncFolder);
    }

    pub(crate) fn sync_save(&mut self) {
        let Some(dlg) = self.sync_dialog.as_ref() else {
            return;
        };
        match resolve_sync_dialog(dlg) {
            Err(msg) => {
                if let Some(open) = self.sync_dialog.as_mut() {
                    open.error = Some(msg);
                }
            }
            Ok(SyncSave::Enable {
                folder,
                pairing_code,
            }) => {
                self.send(Action::SyncEnable {
                    folder,
                    pairing_code,
                });
                self.close_sync_dialog();
            }
        }
    }

    fn on_sync_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if let Some(dlg) = self.sync_dialog.as_mut() {
            let m = &ev.keystroke.modifiers;
            if dlg.edit_key(&ev.keystroke.key, m.shift, m.control) {
                return true;
            }
        }
        match ev.keystroke.key.as_str() {
            "escape" => self.close_sync_dialog(),
            "enter" => self.sync_save(),
            "tab" => {
                if let Some(dlg) = self.sync_dialog.as_mut() {
                    if ev.keystroke.modifiers.shift {
                        dlg.prev_field();
                    } else {
                        dlg.next_field();
                    }
                }
            }
            "backspace" => {
                if let Some(dlg) = self.sync_dialog.as_mut() {
                    dlg.backspace();
                }
            }
            _ => {
                if let Some(ch) = printable_char(ev)
                    && let Some(dlg) = self.sync_dialog.as_mut()
                {
                    if dlg.field == SyncField::Mode {
                        match ch {
                            "h" => dlg.cycle_mode(-1),
                            "l" => dlg.cycle_mode(1),
                            _ => {}
                        }
                    } else if !self.ime_live {
                        dlg.type_text(ch);
                    }
                }
            }
        }
        true
    }

    pub(crate) fn copy_sync_code(&mut self, cx: &mut Context<Self>) {
        if let Some(dlg) = self.sync_code_dialog.as_mut() {
            cx.write_to_clipboard(gpui::ClipboardItem::new_string(dlg.code.clone()));
            dlg.copied = true;
        }
    }

    pub(crate) fn close_sync_code_dialog(&mut self) {
        self.sync_code_dialog = None;
    }

    pub(crate) fn rotate_sync_key(&mut self) {
        self.send(Action::SyncRotateKey);
    }

    fn on_sync_code_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        match ev.keystroke.key.as_str() {
            "escape" | "enter" => {
                self.close_sync_code_dialog();
                true
            }
            _ => !matches!(ev.keystroke.key_char.as_deref(), Some("q")),
        }
    }

    pub(crate) fn open_sync_unpair_confirm(&mut self) {
        let folder = self
            .sync_status
            .as_ref()
            .and_then(|s| s.folder.as_deref())
            .map(timetrack_core::sanitize_display)
            .unwrap_or_else(|| "sync folder".to_string());
        self.status = None;
        self.sync_unpair_confirm = Some(SyncUnpairConfirm {
            summary: format!(
                "Unpair from {folder}? Local tracked time stays intact; choose whether to remove this device's sync file from the folder."
            ),
        });
    }

    pub(crate) fn confirm_sync_unpair(&mut self, delete_file: bool) {
        if self.sync_unpair_confirm.take().is_some() {
            self.send(Action::SyncUnpair { delete_file });
        }
    }

    pub(crate) fn cancel_sync_unpair(&mut self) {
        self.sync_unpair_confirm = None;
    }

    fn on_sync_unpair_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_sync_unpair();
            return true;
        }
        !matches!(ev.keystroke.key_char.as_deref(), Some("q"))
    }

    pub(crate) fn sync_now(&mut self) {
        self.send(Action::SyncNow);
    }

    pub(crate) fn sync_repair(&mut self) {
        self.send(Action::SyncRepair);
    }

    pub(crate) fn sync_show_code(&mut self) {
        self.send(Action::SyncShowCode);
    }

    pub(crate) fn restore_sync_conflict(&mut self, id: &str) {
        self.send(Action::SyncRestoreConflict(id.to_string()));
    }

    /// Offer the merge confirmation for the selection, if the selected entry
    /// overlaps or touches anything on its project.
    fn open_merge_confirm(&mut self) {
        // The cursor is filtered (#131): merge names snapshot entries,
        // so the visible position is translated first. The merge itself
        // still scans the whole snapshot — touching entries outside the
        // filter join too.
        let offered = self
            .selected_snapshot_index()
            .and_then(|index| merge_offer(&self.snapshot, index));
        match offered {
            Some(confirm) => {
                self.status = None;
                self.merge_confirm = Some(confirm);
            }
            None => {
                self.status = Some(StatusMsg::local("nothing to merge with it"));
            }
        }
    }

    /// Handle a key press while a merge confirmation is pending. Only the
    /// confirmation's own answers do anything; anything else is swallowed so
    /// no other action can sneak in mid-confirmation.
    fn on_merge_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_merge();
            return true;
        }
        match ev.keystroke.key_char.as_deref() {
            Some("m") => {
                self.confirm_merge();
                true
            }
            Some("q") => false,
            _ => true,
        }
    }

    /// Execute the pending merge confirmation: the second `m` and the
    /// banner's Confirm button both land here, so the mouse path sends
    /// exactly what the keyboard path sends.
    pub(crate) fn confirm_merge(&mut self) {
        if let Some(confirm) = self.merge_confirm.take() {
            self.send(merge_action(&confirm));
        }
    }

    /// Dismiss the pending merge confirmation without merging: Escape
    /// and the banner's Cancel button both land here.
    pub(crate) fn cancel_merge(&mut self) {
        self.merge_confirm = None;
    }

    /// Offer the delete confirmation for the selection, if there is one.
    /// The first `d` only opens the banner; a second `d` executes it.
    fn open_delete_confirm(&mut self) {
        // The cursor is filtered (#131): delete names the snapshot entry
        // under the visible position.
        let offered = self
            .selected_snapshot_index()
            .and_then(|index| delete_offer(&self.snapshot, index));
        match offered {
            Some(confirm) => {
                self.status = None;
                self.delete_confirm = Some(confirm);
            }
            None => {
                self.status = Some(StatusMsg::local("nothing to delete"));
            }
        }
    }

    /// Handle a key press while a delete confirmation is pending. Only the
    /// confirmation's own answers do anything; anything else is swallowed so
    /// no other action can sneak in mid-confirmation.
    fn on_delete_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        if ev.keystroke.key.as_str() == "escape" {
            self.cancel_delete();
            return true;
        }
        match ev.keystroke.key_char.as_deref() {
            Some("d") => {
                self.confirm_delete();
                true
            }
            Some("q") => false,
            _ => true,
        }
    }

    /// Execute the pending delete confirmation: the second `d` and the
    /// banner's Confirm button both land here, so the mouse path sends
    /// exactly what the keyboard path sends.
    pub(crate) fn confirm_delete(&mut self) {
        if let Some(confirm) = self.delete_confirm.take() {
            self.send(delete_action(&confirm));
        }
    }

    /// Dismiss the pending delete confirmation without deleting: Escape
    /// and the banner's Cancel button both land here.
    pub(crate) fn cancel_delete(&mut self) {
        self.delete_confirm = None;
    }

    /// Validate the dialog and send the action(s). Stays open with an error
    /// on invalid input; closes on success or when nothing changed.
    fn dialog_save(&mut self) {
        let Some((orig_start, orig_end)) = self.dialog.as_ref().map(|d| (d.orig_start, d.orig_end))
        else {
            return;
        };
        let tz = match snapshot_tz(&self.snapshot) {
            Ok(tz) => tz,
            Err(e) => {
                if let Some(dlg) = self.dialog.as_mut() {
                    dlg.error = Some(e.to_string());
                }
                return;
            }
        };
        let Some(dlg) = self.dialog.as_ref() else {
            return;
        };
        match resolve_save(dlg, now_ms(), &tz) {
            SaveOutcome::Invalid(msg) => {
                if let Some(dlg) = self.dialog.as_mut() {
                    dlg.error = Some(msg);
                }
            }
            SaveOutcome::NoChange => {
                self.dialog = None;
            }
            SaveOutcome::Create {
                project_id,
                description,
                started_at,
                ended_at,
            } => {
                self.send(Action::AddEntry {
                    project: project_id,
                    description,
                    started_at,
                    ended_at,
                });
                self.dialog = None;
            }
            SaveOutcome::Update {
                id,
                started_at,
                ended_at,
                description,
                project_id,
            } => {
                // Only call for what actually changed: an identical SetTimes
                // would persist and acknowledge a no-op write.
                if started_at != orig_start || ended_at != orig_end {
                    self.send(Action::SetTimes {
                        id: id.clone(),
                        started_at,
                        ended_at,
                    });
                }
                if let Some(description) = description {
                    self.send(Action::SetText {
                        id: id.clone(),
                        description,
                    });
                }
                if let Some(project) = project_id {
                    self.send(Action::SetProject { id, project });
                }
                self.dialog = None;
            }
        }
    }

    /// Move the export anchor one period in `delta` (±1 per press).
    fn step_export_anchor(&mut self, delta: i32) {
        match snapshot_tz(&self.snapshot) {
            Ok(tz) => self.export_picker.step(delta, &tz),
            Err(e) => self.status = Some(StatusMsg::local(e.to_string())),
        }
    }

    /// Handle a key press while the anchor day field is open. Always returns
    /// true: `q` types a "q" here rather than quitting, and `escape` cancels.
    fn on_anchor_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        let m = &ev.keystroke.modifiers;
        if self
            .export_picker
            .edit_key(&ev.keystroke.key, m.shift, m.control)
        {
            return true;
        }
        match ev.keystroke.key.as_str() {
            "escape" => match snapshot_tz(&self.snapshot) {
                Ok(tz) => self.export_picker.cancel_editing(&tz),
                // No usable zone to re-mirror the day from (#102): close
                // the field anyway and say why in the footer.
                Err(e) => {
                    self.export_picker.editing = false;
                    self.status = Some(StatusMsg::local(e.to_string()));
                }
            },
            "enter" => match snapshot_tz(&self.snapshot) {
                Ok(tz) => {
                    self.export_picker.commit(&tz);
                }
                Err(e) => self.export_picker.error = Some(e.to_string()),
            },
            "backspace" => self.export_picker.backspace(),
            // Tab stays in the field: enter sets the day, escape cancels.
            "tab" => {}
            _ => {
                // Printable text, and only that: same gate as the dialogs, so
                // shortcuts and special keys never leak into the day. While
                // the input handler is live the platform delivers the key
                // through it (#126) — inserting here too would double
                // every character.
                if let Some(ch) = printable_char(ev)
                    && !self.ime_live
                {
                    self.export_picker.type_text(ch);
                }
            }
        }
        true
    }

    /// Handle a key press while one of the range's day fields is open
    /// (#133). Always returns true, like the anchor field: `q` types a
    /// "q" here rather than quitting, and `escape` cancels.
    fn on_range_key(&mut self, ev: &gpui::KeyDownEvent) -> bool {
        let m = &ev.keystroke.modifiers;
        if self
            .export_picker
            .range
            .edit_key(&ev.keystroke.key, m.shift, m.control)
        {
            return true;
        }
        match ev.keystroke.key.as_str() {
            "escape" => match snapshot_tz(&self.snapshot) {
                Ok(tz) => self.export_picker.range.cancel_editing(&tz),
                // No usable zone to re-mirror the days from (#102): close
                // the field anyway and say why in the footer.
                Err(e) => {
                    self.export_picker.range.editing = None;
                    self.status = Some(StatusMsg::local(e.to_string()));
                }
            },
            "enter" => match snapshot_tz(&self.snapshot) {
                Ok(tz) => {
                    self.export_picker.range.commit(&tz);
                }
                Err(e) => self.export_picker.range.error = Some(e.to_string()),
            },
            "backspace" => self.export_picker.range.backspace(),
            // Tab stays in the field: enter sets the day, escape cancels.
            "tab" => {}
            _ => {
                // Printable text, and only that: same gate as the dialogs, so
                // shortcuts and special keys never leak into the day. While
                // the input handler is live the platform delivers the key
                // through it (#126) — inserting here too would double
                // every character.
                if let Some(ch) = printable_char(ev)
                    && !self.ime_live
                {
                    self.export_picker.range.type_text(ch);
                }
            }
        }
        true
    }

    /// Add one of the quick-add buckets to the selected project.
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

    /// Handle a `U` press: arm the install on the first press, send it on
    /// the second. The state machine is pure (`UpdateState::on_u`); this
    /// only turns its answer into a status line or an action.
    fn on_update_key(&mut self) {
        match self.update.on_u() {
            UpdateKey::Note(text) => self.status = Some(StatusMsg::local(text)),
            UpdateKey::Install { url, version } => {
                self.status = Some(StatusMsg::local(format!("downloading v{version}…")));
                self.send(Action::InstallUpdate { url, version });
            }
        }
    }

    /// Whether the service has not been seen yet, in which case the window
    /// offers to start it instead of just complaining. Keys on the status
    /// kind, never on its wording.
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
            if self.dialog.is_some() {
                "type to edit · tab next field · enter save · esc cancel".to_string()
            } else if self.split_prompt.is_some() {
                "type a moment · enter split · esc cancel".to_string()
            } else if self.merge_confirm.is_some() {
                "m to confirm the merge · esc to cancel".to_string()
            } else if self.delete_confirm.is_some() {
                "d to confirm the delete · esc to cancel".to_string()
            } else if self.project_prompt.is_some() {
                "type a name · enter save · esc cancel".to_string()
            } else if self.source_dialog.is_some() {
                "type to edit · tab next field · h/l cycle kind and project · enter save · esc cancel"
                    .to_string()
            } else if self.source_remove_confirm.is_some() {
                "Confirm to remove the source · esc to cancel".to_string()
            } else if self.sync_dialog.is_some() {
                "type to edit · tab next field · h/l switch mode · enter enable sync · esc cancel"
                    .to_string()
            } else if self.sync_code_dialog.is_some() {
                "copy or note this pairing code · esc close".to_string()
            } else if self.sync_unpair_confirm.is_some() {
                "choose whether to delete this device's sync file · esc to cancel".to_string()
            } else if self.export_picker.is_typing() {
                "type a day YYYY-MM-DD · enter set · esc cancel".to_string()
            } else {
                let mut hints =
                    "1-4 quick add · a add · e edit · s split · m merge · n project · r rename · u undo · d delete · o source · / filter · tab tabs · j/k move · h/l project · q quit"
                        .to_string();
                // Offer the update exactly while there is one to install:
                // armed, installed and downloading states speak through the
                // status line above instead.
                if let Some(version) = self.update.offer_update() {
                    hints.push_str(&format!(" · U update to v{version}"));
                }
                hints
            }
        })
    }
}

/// Whether the first-frame launch marker has been logged (#157).
///
/// A static, not a view field: the unit tests construct views without
/// ever rendering, so a field would churn every fixture for a line only
/// the native launch smoke check reads.
static FIRST_FRAME_LOGGED: AtomicBool = AtomicBool::new(false);

impl Render for TimetrackView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The launch smoke check (`scripts/gui-launch-smoke.sh`) asserts on
        // this line plus process liveness: it proves gpui built a frame on
        // this platform. Pixel truth stays with the Linux gui-smoke job.
        if !FIRST_FRAME_LOGGED.swap(true, Ordering::Relaxed) {
            eprintln!("timetrack-gui: first frame rendered");
        }
        // Drain here as well as in the poll loop: a frame already being built
        // for an event should pick up any snapshot waiting in the channel
        // rather than painting one frame stale.
        self.drain();

        // The root holds the focus. `FocusHandle::focus` needs a
        // `&mut Window`, which `new` does not have, so it happens here:
        // gpui cannot dispatch a key event until a frame exists to dispatch
        // it against, and the first render is that frame. Without this the
        // keyboard is dead until the user clicks something focusable.
        //
        // It is re-asserted on every frame after that, not just the first.
        // The root is the only focusable node in this window, so re-asserting
        // cannot take the focus from anything else, and a focus lost to a
        // platform event would otherwise leave the keyboard dead with no way
        // back -- gpui dispatches key events along the ancestor path of the
        // focused node only, and there is no other node to fall back to.
        if !self.focus.is_focused(window) {
            self.focus.focus(window, cx);
        }

        let this = cx.entity();
        self.entity = Some(this.clone());
        let ime_entity = this.clone();
        let maximized = window.is_maximized();

        // The titlebar is the only chrome above the content, and it is chrome
        // rather than data -- the week total is still the first *number* on
        // screen and nothing of substance sits above it.
        //
        // The `.id()` and `.track_focus()` are load-bearing, not decoration:
        // gpui dispatches key events along the ancestor path of the focused
        // node, and an element with no id is not in the dispatch tree at all.
        //
        // The window itself is transparent (see `main.rs`). When floating,
        // the panel below rounds all four corners; the titlebar rounds
        // its own top because the panel clip does not round children. A
        // maximized window stays square and full-bleed: rounded corners
        // would leave gaps at the screen edges. The 1px client border
        // follows the same shape (rounded when floating, square when
        // maximized): with client decorations the compositor may drop its
        // own shadow/frame during an interactive move on Wayland (#163),
        // and this edge is what stays visible through it.
        let root = div()
            .id("root")
            .track_focus(&self.focus)
            .flex()
            .flex_col()
            .size_full()
            .text_color(rgba(theme::BODY_TEXT))
            .on_key_down(move |ev, _window, cx| {
                // `update` alone never repaints: it only runs the closure,
                // and a frame is scheduled solely by `notify`. Without it a
                // keystroke changes state that no frame ever shows.
                this.update(cx, |view, cx| {
                    // Clipboard chords run first (#109): they need the
                    // context, which the pure key handlers never see.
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
                    .bg(rgba(theme::WINDOW_BG))
                    .border_1()
                    .border_color(rgba(theme::WINDOW_BORDER))
                    .when(!maximized, |el| el.rounded_xl().overflow_hidden())
                    .child(self.render_titlebar(window))
                    // The tab content and the prompts share one relative
                    // stage: the prompts are absolutely positioned over
                    // its top (see `render_prompts`), so opening one
                    // covers the content's first rows instead of shoving
                    // every row down and back up on close. They are drawn
                    // here rather than inside the tab because the
                    // shortcuts that open them are global: a prompt opened
                    // on any tab is on screen.
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(match self.tab {
                                Tab::Home => self.render_home().into_any_element(),
                                Tab::Projects => self.render_projects().into_any_element(),
                                Tab::Export => self.render_export().into_any_element(),
                            })
                            .child(self.render_prompts()),
                    )
                    .child(self.render_footer()),
            );
        // The input-handler wrapper (#126) is paint-phase only: it
        // registers the view's text-input handler while a field is
        // focused and otherwise passes the root straight through.
        self::ime::ImeRoot::wrap(root.into_any_element(), ime_entity, self.focus.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::service::{ExportCall, export_request};
    use super::testsupport::*;
    use super::*;
    use timetrack_proto::EntrySource;

    #[test]
    fn quick_add_buckets_are_5_15_30_60() {
        // The Home row and the number keys are hardcoded to these, so a change
        // to the core constant must break this test rather than the UI.
        let mins: Vec<i64> = QUICK_ADD_MS.iter().map(|m| m / 60_000).collect();
        assert_eq!(mins, [5, 15, 30, 60]);
    }

    #[test]
    fn no_running_state_survives_anywhere() {
        // A regression guard: the stopwatch's running entry must not creep
        // back in, because there is no such thing any more (REQUIREMENTS §7).
        // The snapshot has no `running` field, so there is nothing that could
        // resurrect one: every entry is closed (REQUIREMENTS §7).
        let snap = Snapshot::default();
        assert!(snap.entries.is_empty());
        for e in &snap.entries {
            // Every entry carries a real end, never an Option.
            let _: i64 = e.ended_at;
        }
    }

    #[test]
    fn undo_targets_the_newest_quick_add() {
        let snap = Snapshot {
            // Newest first, as the service sends them.
            entries: vec![
                entry("e3", EntrySource::QuickAdd, 2_000),
                entry("e2", EntrySource::Manual, 1_000),
                entry("e1", EntrySource::QuickAdd, 0),
            ],
            ..Default::default()
        };
        assert_eq!(newest_quick_add(&snap).as_deref(), Some("e3"));
    }

    #[test]
    fn there_is_nothing_to_undo_without_a_quick_add() {
        let snap = Snapshot {
            entries: vec![entry("e1", EntrySource::Manual, 0)],
            ..Default::default()
        };
        assert_eq!(newest_quick_add(&snap), None);
    }

    #[test]
    fn undo_still_targets_the_newest_quick_add_under_an_active_filter() {
        // #131 acceptance: an active filter narrows only the entries
        // list. The `u` handler calls `newest_quick_add(&self.snapshot)`
        // on the unfiltered snapshot, so hiding the newest quick-add
        // behind a query must not move the undo target to a visible
        // entry, an older quick-add, or nothing.
        use super::render::home::filtered_entry_indices;
        let mut hidden_quick = entry("e3", EntrySource::QuickAdd, 2_000);
        hidden_quick.description = "groceries".into();
        let mut shown = entry("e2", EntrySource::Manual, 1_000);
        shown.description = "Review PR".into();
        let mut older_quick = entry("e1", EntrySource::QuickAdd, 0);
        older_quick.description = "groceries".into();
        let snap = Snapshot {
            // Newest first, as the service sends them.
            entries: vec![hidden_quick, shown, older_quick],
            projects: vec![project("p1", "Work")],
            ..Default::default()
        };
        let filter = EntryFilter {
            query: "review".into(),
            editing: false,
        };
        assert!(filter.is_active());
        // Precondition: the filter really does hide the newest
        // quick-add (index 0) and keep only the manual entry.
        assert_eq!(filtered_entry_indices(&snap, &filter.query), vec![1]);
        assert_eq!(
            newest_quick_add(&snap).as_deref(),
            Some("e3"),
            "undo reads the unfiltered snapshot, never the visible rows"
        );
        // Edge: a query matching nothing at all leaves the target alone.
        assert!(filtered_entry_indices(&snap, "absent").is_empty());
        assert_eq!(newest_quick_add(&snap).as_deref(), Some("e3"));
    }

    // --- typed status kinds (no string parsing) ---

    #[test]
    fn only_connection_notices_are_cleared_by_a_snapshot() {
        // A snapshot proves the service is back, and that it is speaking this
        // client's interface -- so those two notices go. An action error
        // survives, because snapshots follow every change.
        assert!(is_connection_notice(StatusKind::NoService));
        assert!(is_connection_notice(StatusKind::VersionMismatch));
        assert!(!is_connection_notice(StatusKind::Service));
        assert!(!is_connection_notice(StatusKind::Local));
    }

    // --- which prompt is open ---

    #[test]
    fn no_open_prompt_means_no_prompt() {
        assert_eq!(
            which_prompt(
                false, false, false, false, false, false, false, false, false, false, false, false
            ),
            None
        );
    }

    #[test]
    fn each_open_prompt_is_the_one_that_owns_the_keyboard() {
        assert_eq!(
            which_prompt(
                true, false, false, false, false, false, false, false, false, false, false, false
            ),
            Some(OpenPrompt::Entry)
        );
        assert_eq!(
            which_prompt(
                false, true, false, false, false, false, false, false, false, false, false, false
            ),
            Some(OpenPrompt::Project)
        );
        assert_eq!(
            which_prompt(
                false, false, true, false, false, false, false, false, false, false, false, false
            ),
            Some(OpenPrompt::Split)
        );
        assert_eq!(
            which_prompt(
                false, false, false, true, false, false, false, false, false, false, false, false
            ),
            Some(OpenPrompt::Source)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, true, false, false, false, false, false, false, false
            ),
            Some(OpenPrompt::Sync)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, false, true, false, false, false, false, false, false
            ),
            Some(OpenPrompt::Merge)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, false, false, true, false, false, false, false, false
            ),
            Some(OpenPrompt::Delete)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, false, false, false, true, false, false, false, false
            ),
            Some(OpenPrompt::Recolour)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, false, false, false, false, true, false, false, false
            ),
            Some(OpenPrompt::DeleteProject)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, false, false, false, false, false, true, false, false
            ),
            Some(OpenPrompt::SourceRemove)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, false, false, false, false, false, false, true, false
            ),
            Some(OpenPrompt::SyncCode)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, false, false, false, false, false, false, false, true
            ),
            Some(OpenPrompt::SyncUnpair)
        );
    }

    #[test]
    fn the_entry_dialog_wins_over_every_other_prompt() {
        // The key handler used to check the prompts one by one, in this
        // order; the shared question has to keep it.
        assert_eq!(
            which_prompt(
                true, true, true, true, true, true, true, true, true, true, true, true
            ),
            Some(OpenPrompt::Entry)
        );
        assert_eq!(
            which_prompt(
                false, true, true, true, true, true, true, true, true, true, true, true
            ),
            Some(OpenPrompt::Project)
        );
        assert_eq!(
            which_prompt(
                false, false, true, true, true, true, true, true, true, true, true, true
            ),
            Some(OpenPrompt::Split)
        );
        assert_eq!(
            which_prompt(
                false, false, false, true, true, true, true, true, true, true, true, true
            ),
            Some(OpenPrompt::Source)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, true, true, true, true, true, true, true, true
            ),
            Some(OpenPrompt::Sync)
        );
        assert_eq!(
            which_prompt(
                false, false, false, false, false, true, true, true, true, true, true, true
            ),
            Some(OpenPrompt::Merge)
        );
    }

    #[test]
    fn the_entries_filter_clears_query_and_editing_together() {
        // #131: Esc leaves no residue — the list is whole again and `/`
        // restarts from a blank field.
        let mut filter = EntryFilter {
            query: "review".into(),
            editing: true,
        };
        assert!(filter.is_active());
        filter.clear();
        assert!(!filter.is_active());
        assert!(!filter.editing);
        assert!(!EntryFilter::default().is_active());
    }

    // --- connecting, confirmations and success feedback ---

    #[test]
    fn connecting_shows_until_the_first_snapshot_or_status() {
        // Before the first snapshot the view holds an empty default, and
        // drawing it would claim the store is empty ("Nothing tracked
        // yet", "No projects yet") when nothing has been heard at all.
        // Any status ends it too: a connection error has arrived, and
        // the footer is already telling that story.
        assert!(show_connecting(false, None));
        assert!(!show_connecting(true, None));
        assert!(!show_connecting(false, Some(StatusKind::NoService)));
        assert!(!show_connecting(false, Some(StatusKind::Local)));
        assert!(!show_connecting(true, Some(StatusKind::Local)));
    }

    #[test]
    fn confirm_actions_carry_exactly_the_confirmed_ids() {
        // The Confirm buttons and the confirm keys share these builders,
        // so a click can never send a different payload than the second
        // keystroke the banner was opened for.
        let merge = MergeConfirm {
            ids: vec!["e1".into(), "e2".into()],
            summary: String::new(),
        };
        match merge_action(&merge) {
            Action::MergeEntries { ids } => assert_eq!(ids, ["e1", "e2"]),
            other => panic!("expected MergeEntries, got {other:?}"),
        }
        let delete = DeleteConfirm {
            id: "e9".into(),
            summary: String::new(),
        };
        match delete_action(&delete) {
            Action::DeleteEntry(id) => assert_eq!(id, "e9"),
            other => panic!("expected DeleteEntry, got {other:?}"),
        }
        let delete_project = DeleteProjectConfirm {
            id: "p9".into(),
            summary: String::new(),
        };
        match delete_project_action(&delete_project) {
            Action::DeleteProject(id) => assert_eq!(id, "p9"),
            other => panic!("expected DeleteProject, got {other:?}"),
        }
    }

    #[test]
    fn success_labels_name_the_project_not_its_id() {
        // The footer is for the user: a quick-add reports the project by
        // the name they typed, never the `p1` the action carries.
        let snap = merge_snapshot();
        assert_eq!(
            pending_outcome(
                &Action::QuickAdd {
                    project: "p1".into(),
                    ms: 3_600_000
                },
                &snap,
                &[]
            ),
            Some(Some("added 1h to Work".to_string()))
        );
        // StartService reports through `ActionOk` like the rest, so it
        // is tracked (its outcome must consume a queue slot) but has no
        // success sentence of its own: the arriving snapshot is the
        // feedback.
        assert_eq!(
            pending_outcome(&Action::StartService, &snap, &[]),
            Some(None)
        );
        // Exports, updates and refreshes report through their own
        // messages, never `ActionOk`, so they take no slot: a slot here
        // would steal the next real action's label.
        assert_eq!(pending_outcome(&Action::Refresh, &snap, &[]), None);
        assert_eq!(
            pending_outcome(
                &Action::ExportCsv(ExportCall::Scoped(export_request(
                    timetrack_core::ExportScope::All,
                    0,
                    0,
                    &utc_tz()
                ))),
                &snap,
                &[]
            ),
            None
        );
        assert_eq!(
            pending_outcome(
                &Action::InstallUpdate {
                    url: "https://example.invalid/x".into(),
                    version: "9.9".into()
                },
                &snap,
                &[]
            ),
            None
        );
    }

    #[test]
    fn source_outcomes_name_the_label_not_the_id() {
        // #153: source actions report the label the user reads in the
        // SOURCES section, falling back to the id only when the view
        // does not know the source.
        let snap = merge_snapshot();
        let sources = vec![source_view("src-1", "Cal")];
        assert_eq!(
            pending_outcome(
                &Action::AddSource {
                    kind: "ics_file".into(),
                    locator: "/tmp/cal.ics".into(),
                    project_id: None,
                    label: "Cal".into(),
                    credential: CredentialSave::Keep,
                },
                &snap,
                &sources
            ),
            Some(Some("created source Cal".to_string()))
        );
        assert_eq!(
            pending_outcome(
                &Action::AddSource {
                    kind: "ics_file".into(),
                    locator: "/tmp/other.ics".into(),
                    project_id: None,
                    label: String::new(),
                    credential: CredentialSave::Keep,
                },
                &snap,
                &sources
            ),
            Some(Some("created source other.ics".to_string())),
            "an empty label derives like the service does"
        );
        assert_eq!(
            pending_outcome(
                &Action::UpdateSource {
                    id: "src-1".into(),
                    kind: "ics_file".into(),
                    locator: "/tmp/cal.ics".into(),
                    project_id: None,
                    label: "Cal".into(),
                    credential: CredentialSave::Keep,
                },
                &snap,
                &sources
            ),
            Some(Some("updated source Cal".to_string()))
        );
        assert_eq!(
            pending_outcome(&Action::RemoveSource("src-1".into()), &snap, &sources),
            Some(Some("removed source Cal".to_string()))
        );
        assert_eq!(
            pending_outcome(&Action::RemoveSource("src-gone".into()), &snap, &sources),
            Some(Some("removed source src-gone".to_string())),
            "an unknown source falls back to its id"
        );
        assert_eq!(
            pending_outcome(&Action::RefreshSources { id: None }, &snap, &sources),
            Some(Some("calendars refreshed".to_string())),
            "the all-sources refresh keeps its sentence"
        );
        assert_eq!(
            pending_outcome(
                &Action::RefreshSources {
                    id: Some("src-1".into()),
                },
                &snap,
                &sources
            ),
            Some(Some("source refreshed".to_string()))
        );
        let remove = SourceRemoveConfirm {
            id: "src-1".into(),
            summary: String::new(),
        };
        match remove_source_action(&remove) {
            Action::RemoveSource(id) => assert_eq!(id, "src-1"),
            other => panic!("expected RemoveSource, got {other:?}"),
        }
        assert_eq!(
            pending_outcome(&Action::PickSyncFolder, &snap, &sources),
            None
        );
        assert_eq!(
            pending_outcome(&Action::SyncShowCode, &snap, &sources),
            Some(None)
        );
        assert_eq!(
            pending_outcome(
                &Action::SyncEnable {
                    folder: "/tmp/sync".into(),
                    pairing_code: None,
                },
                &snap,
                &sources
            ),
            Some(Some("folder sync enabled for /tmp/sync".to_string()))
        );
        assert_eq!(
            pending_outcome(&Action::SyncNow, &snap, &sources),
            Some(Some("sync completed".to_string()))
        );
        assert_eq!(
            pending_outcome(&Action::SyncRepair, &snap, &sources),
            Some(Some("sync repaired".to_string()))
        );
        assert_eq!(
            pending_outcome(&Action::SyncUnpair { delete_file: false }, &snap, &sources),
            Some(Some("sync unpaired".to_string()))
        );
        assert_eq!(
            pending_outcome(&Action::SyncUnpair { delete_file: true }, &snap, &sources),
            Some(Some("sync unpaired and device file deleted".to_string()))
        );
        assert_eq!(
            pending_outcome(&Action::SyncRotateKey, &snap, &sources),
            Some(Some("sync key rotated — re-pair other devices".to_string()))
        );
        assert_eq!(
            pending_outcome(&Action::SyncRestoreConflict("c1".into()), &snap, &sources),
            Some(Some("conflict restored — sync to propagate".to_string()))
        );
    }

    // --- tabs and bars (§11) ---

    #[test]
    fn the_snapshot_zone_is_strict_for_parsing_and_placeholder_for_drawing() {
        // #102: the empty default snapshot (and an old service's) has no
        // usable zone. Parsing must refuse with that error; drawing the
        // still-empty first frame gets the documented UTC placeholder.
        let mut snap = Snapshot::default();
        assert_eq!(
            snapshot_tz(&snap),
            Err(timetrack_core::TzError::MissingSnapshotZone)
        );
        assert_eq!(display_tz(&snap), timetrack_core::Tz::utc());
        snap.tz = "Europe/Rome".into();
        assert_eq!(snapshot_tz(&snap).unwrap().name(), "Europe/Rome");
        assert_eq!(display_tz(&snap).name(), "Europe/Rome");
    }

    #[test]
    fn an_export_request_names_one_period_everywhere() {
        // The destination used to be computed at render time and captured in
        // the click closure, so it could come from a different snapshot than
        // the period the request names. Everything is derived together now.
        let scope = timetrack_core::ExportScope::Week;
        let anchor = day_anchor("2026-10-08");
        // `now` in a different week, so the request names a *chosen* period
        // and takes the anchored call rather than the current-period one.
        let now = day_anchor("2026-11-05");
        let request = export_request(scope, anchor, now, &utc_tz());
        assert_eq!(request.period_id, "2026-W41");
        assert_eq!(request.suggested_name, "timetrack-export-week-2026-W41.csv");
        assert!(
            request.path.ends_with("timetrack-export-week-2026-W41.csv"),
            "the fallback path names the same week: {}",
            request.path
        );
        assert_eq!(
            request.anchor_ms,
            Some(anchor),
            "a chosen period uses the anchored call"
        );
    }

    #[test]
    fn an_export_request_for_all_time_ignores_the_anchor() {
        let anchor = day_anchor("2026-10-08");
        let request = export_request(timetrack_core::ExportScope::All, anchor, anchor, &utc_tz());
        assert_eq!(request.period_id, "all time");
        assert_eq!(request.suggested_name, "timetrack-export-all.csv");
        assert_eq!(request.anchor_ms, None, "all time uses the old call");
    }

    #[test]
    fn a_range_request_names_both_days_everywhere() {
        // #133: like the scoped request, everything is derived together
        // from one zone at the click site — and the range travels as its
        // own call, never as an `ExportScope`.
        use super::service::export_range_request;
        let from = day_anchor("2026-10-01");
        let to = day_anchor("2026-10-15");
        let request = export_range_request(from, to, &utc_tz());
        assert_eq!(request.from_ms, from);
        assert_eq!(request.to_ms, to);
        assert_eq!(request.period_id, "2026-10-01..2026-10-15");
        assert_eq!(
            request.suggested_name,
            "timetrack-export-range-2026-10-01..2026-10-15.csv"
        );
        assert!(
            request
                .path
                .ends_with("timetrack-export-range-2026-10-01..2026-10-15.csv"),
            "the fallback path names the same range: {}",
            request.path
        );
        // The range reports through its own message like every export, so
        // it takes no outcome slot either.
        let snap = merge_snapshot();
        assert_eq!(
            pending_outcome(&Action::ExportCsv(ExportCall::Range(request)), &snap, &[]),
            None
        );
    }

    #[test]
    fn an_export_issued_under_an_active_filter_holds_the_full_scoped_rows() {
        // #131 acceptance: search is a view, not a scope. The Export
        // click builds its request from scope plus anchor only
        // (`export_request` takes no query), and the preview rows --
        // documented as exactly what the CSV will hold, via the shared
        // core scope predicate over the unfiltered snapshot -- must
        // keep every in-scope row even while a Home filter hides some.
        use super::render::home::filtered_entry_indices;
        let mut snap = preview_snapshot();
        snap.projects = vec![project("p1", "Work")];
        // Newest first: e3 (2026-10-07), e2 (2026-10-06), e1 (2026-09-30).
        snap.entries[0].description = "groceries".into();
        snap.entries[1].description = "Review PR".into();
        snap.entries[2].description = "groceries".into();
        let filter = EntryFilter {
            query: "review".into(),
            editing: false,
        };
        assert!(filter.is_active());
        // Precondition: the filter keeps only e2 (snapshot index 1).
        assert_eq!(filtered_entry_indices(&snap, &filter.query), vec![1]);

        let anchor = day_anchor("2026-10-08");
        // The week export still holds both W41 rows, oldest first --
        // including the hidden e3 -- while the scope itself still
        // excludes the W40 row e1: scope narrows, the filter does not.
        assert_eq!(
            preview_ids(&snap, timetrack_core::ExportScope::Week, anchor),
            vec!["e2".to_string(), "e3".to_string()]
        );
        assert_eq!(
            preview_ids(&snap, timetrack_core::ExportScope::All, anchor),
            vec!["e1".to_string(), "e2".to_string(), "e3".to_string()]
        );
        assert_eq!(
            preview_range_ids(&snap, day_anchor("2026-10-01"), day_anchor("2026-10-15")),
            vec!["e2".to_string(), "e3".to_string()],
            "the range export preview is unfiltered too"
        );
        // Edge: a query matching nothing empties the list, not the export.
        assert!(filtered_entry_indices(&snap, "absent").is_empty());
        assert_eq!(
            preview_ids(&snap, timetrack_core::ExportScope::Week, anchor),
            vec!["e2".to_string(), "e3".to_string()]
        );

        // The request the click sends names the same period it would
        // with no filter active: scope plus anchor, nothing else.
        let now = day_anchor("2026-11-05");
        let request = export_request(timetrack_core::ExportScope::Week, anchor, now, &utc_tz());
        assert_eq!(request.scope, timetrack_core::ExportScope::Week);
        assert_eq!(request.anchor_ms, Some(anchor));
        assert_eq!(request.period_id, "2026-W41");
    }
}

#[cfg(test)]
mod testsupport;

mod status;

mod tabs;

mod update;

mod chrome;

mod keys;

mod ime;

mod mouse;

mod service;

mod theme;

mod dialogs;

mod export;

mod render;

mod textline;
