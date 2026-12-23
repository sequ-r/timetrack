/* gui/app/service/mod.rs
 *
 * Copyright 2026 sequ
 *
 * SPDX-License-Identifier: GPL-3.0-or-later
 */

//! The bridge to the service: the messages the UI receives, the commands it
//! sends, and the thread that owns the service client.
//!
//! **This module must not import gpui.** Service calls run synchronously over
//! the local socket on a dedicated `std::thread`; `async_io::block_on` is
//! used only on short-lived portal threads for OS file/folder dialogs.

mod types;

pub(super) use self::types::{
    Action, ExportCall, ExportRequest, Msg, RangeExportRequest, export_range_request,
    export_request,
};

use super::REFRESH;
use super::dialogs::source::CredentialSave;
use super::export::save::{save_export, save_range_export};
use super::status::StatusMsg;
use std::ops::ControlFlow;
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender, TryRecvError};
use std::time::{Duration, Instant};
use timetrack_proto::{ClientError, Snapshot, WorkspaceStateView};

/// What happened to a snapshot offered to the view.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum Offered {
    /// It is queued.
    Queued,
    /// The view is behind, so the snapshot was dropped.
    Dropped,
    /// The window is gone.
    Gone,
}

/// How long the service thread may block waiting for a command before the
/// next refresh falls due.
pub(super) fn refresh_wait(last_refresh: Option<Instant>) -> Duration {
    match last_refresh {
        Some(at) => REFRESH.saturating_sub(at.elapsed()),
        None => Duration::ZERO,
    }
}

/// Offer a snapshot to the view.
pub(super) fn offer_snapshot(tx: &SyncSender<Snapshot>, s: Snapshot) -> Offered {
    match tx.try_send(s) {
        Ok(()) => Offered::Queued,
        Err(std::sync::mpsc::TrySendError::Full(_)) => Offered::Dropped,
        Err(std::sync::mpsc::TrySendError::Disconnected(_)) => Offered::Gone,
    }
}

/// Spawn the service thread.
///
/// Returns `(snapshots_rx, messages_rx, actions_tx)`.
pub(super) fn spawn_service_thread() -> (Receiver<Snapshot>, Receiver<Msg>, Sender<Action>) {
    let (snapshot_tx, snapshot_rx) = std::sync::mpsc::sync_channel(1);
    let (tx, rx) = std::sync::mpsc::channel();
    let (action_tx, action_rx) = std::sync::mpsc::channel();
    // The `Changed` listener (#103): its own socket subscription on its own
    // thread, forwarding each announcement to the service thread as a
    // `Refresh` action.
    {
        let action_tx = action_tx.clone();
        std::thread::spawn(move || {
            let Ok(client) = timetrack_proto::Client::connect() else {
                return;
            };
            let mut had_stream = false;
            loop {
                match client.changed_stream() {
                    Ok(stream) => {
                        if had_stream && action_tx.send(Action::Refresh).is_err() {
                            return;
                        }
                        had_stream = true;
                        for _rev in stream {
                            if action_tx.send(Action::Refresh).is_err() {
                                return;
                            }
                        }
                    }
                    Err(ClientError::NoService | ClientError::VersionMismatch { .. }) => {}
                    Err(_) => return,
                }
                std::thread::sleep(Duration::from_millis(500));
            }
        });
    }
    // The self-update check: one blocking HTTPS call on its own thread, at
    // startup only.
    {
        let tx = tx.clone();
        std::thread::spawn(move || {
            if !timetrack_update::updates_enabled() {
                return;
            }
            let current = timetrack_update::Version::current();
            match timetrack_update::check_for_update(&current) {
                Ok(Some(release)) => {
                    if let Some(asset) = release.asset_for(timetrack_update::current_arch()) {
                        let _ = tx.send(Msg::UpdateAvailable {
                            version: release.version.as_str().to_string(),
                            url: asset.url.clone(),
                        });
                    }
                }
                Ok(None) => {
                    let _ = tx.send(Msg::UpdateCurrent);
                }
                Err(_) => {}
            }
        });
    }
    std::thread::spawn(move || {
        let mut last_error: Option<StatusMsg> = None;
        let client = loop {
            let client = match timetrack_proto::Client::connect() {
                Ok(c) => c,
                Err(e) => {
                    let note = StatusMsg::from(&e);
                    if last_error.as_ref() != Some(&note) {
                        last_error = Some(note.clone());
                        if tx.send(Msg::Error(note)).is_err() {
                            return;
                        }
                    }
                    std::thread::sleep(Duration::from_millis(500));
                    continue;
                }
            };
            match client.verify_version() {
                Ok(()) => break client,
                Err(e) => {
                    let note = StatusMsg::from(&e);
                    if last_error.as_ref() != Some(&note) {
                        last_error = Some(note.clone());
                        if tx.send(Msg::Error(note)).is_err() {
                            return;
                        }
                    }
                }
            }
            match action_rx.recv_timeout(Duration::from_millis(500)) {
                Ok(Action::StartService) => {
                    timetrack_proto::socket::try_spawn_service();
                }
                Ok(Action::Refresh | Action::LoadMoreEntries) => {}
                Ok(_) => {
                    if let Some(note) = last_error.clone()
                        && tx.send(Msg::Error(note)).is_err()
                    {
                        return;
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        };

        let mut last_refresh: Option<Instant> = None;
        let mut connected_logged = false;
        let mut refresh = RefreshState::new();
        loop {
            let mut pending = match action_rx.recv_timeout(refresh_wait(last_refresh)) {
                Ok(action) => Ok(action),
                Err(RecvTimeoutError::Timeout) => Err(TryRecvError::Empty),
                Err(RecvTimeoutError::Disconnected) => return,
            };
            loop {
                match pending {
                    Ok(Action::Refresh) => {}
                    Ok(Action::LoadMoreEntries) => {
                        refresh.load_more();
                    }
                    Ok(Action::QuickAdd { project, ms }) => {
                        report(&tx, client.quick_add(&project, ms).map(|_| ()));
                    }
                    Ok(Action::UndoQuickAdd(id)) => {
                        report(&tx, client.undo_quick_add(&id));
                    }
                    Ok(Action::DeleteEntry(id)) => {
                        report(&tx, client.delete_entry(&id));
                    }
                    Ok(Action::ArchiveProject(id)) => {
                        report(&tx, client.set_archived(&id, true).map(|_| ()));
                    }
                    Ok(Action::UnarchiveProject(id)) => {
                        report(&tx, client.set_archived(&id, false).map(|_| ()));
                    }
                    Ok(Action::AddProject(name)) => {
                        report(&tx, client.add_project(&name).map(|_| ()));
                    }
                    Ok(Action::UpdateProject { id, name }) => {
                        report(&tx, client.update_project(&id, &name, -1).map(|_| ()));
                    }
                    Ok(Action::RecolourProject { id, colour }) => {
                        let wire = colour.map(i64::from).unwrap_or(-2);
                        report(&tx, client.update_project(&id, "", wire).map(|_| ()));
                    }
                    Ok(Action::DeleteProject(id)) => {
                        report(&tx, client.delete_project(&id));
                    }
                    Ok(Action::SetProject { id, project }) => {
                        report(&tx, client.set_project(&id, &project).map(|_| ()));
                    }
                    Ok(Action::AddEntry {
                        project,
                        description,
                        started_at,
                        ended_at,
                    }) => {
                        report(
                            &tx,
                            client
                                .add(&project, &description, started_at, ended_at)
                                .map(|_| ()),
                        );
                    }
                    Ok(Action::SetTimes {
                        id,
                        started_at,
                        ended_at,
                    }) => {
                        report(&tx, client.set_times(&id, started_at, ended_at).map(|_| ()));
                    }
                    Ok(Action::SetText { id, description }) => {
                        report(&tx, client.set_text(&id, &description).map(|_| ()));
                    }
                    Ok(Action::SplitEntry { id, at_ms }) => {
                        report(&tx, client.split(&id, at_ms).map(|_| ()));
                    }
                    Ok(Action::MergeEntries { ids }) => {
                        report(&tx, client.merge(&ids).map(|_| ()));
                    }
                    Ok(Action::ExportCsv(call)) => {
                        let fetched = match &call {
                            ExportCall::Scoped(req) => {
                                let scope_str = req.scope.as_str().to_string();
                                match req.anchor_ms {
                                    Some(at) => client.export_csv_at(&scope_str, at),
                                    None => client.export_csv(&scope_str),
                                }
                            }
                            ExportCall::Range(req) => {
                                client.export_csv_range(req.from_ms, req.to_ms)
                            }
                        };
                        match fetched {
                            Ok(csv) => {
                                let tx = tx.clone();
                                std::thread::spawn(move || {
                                    async_io::block_on(async move {
                                        match call {
                                            ExportCall::Scoped(req) => {
                                                save_export(tx, csv, req).await;
                                            }
                                            ExportCall::Range(req) => {
                                                save_range_export(tx, csv, req).await;
                                            }
                                        }
                                    });
                                });
                            }
                            Err(e) => {
                                let _ = tx.send(Msg::Error(StatusMsg::from(&e)));
                            }
                        }
                    }
                    Ok(Action::RefreshSources { id }) => {
                        match client.refresh_source(id.as_deref()) {
                            Ok(view) => {
                                // Pops the reserved slot first, then sets
                                // the summary: both fold in one drain(), so
                                // only the summary reaches the footer (#211).
                                let _ = tx.send(Msg::ActionOk);
                                let _ =
                                    tx.send(Msg::Status(super::outcomes::refresh_summary(&view)));
                            }
                            Err(e) => report(&tx, Err(e)),
                        }
                    }
                    Ok(Action::ConfirmSuggestion(id)) => {
                        report(&tx, client.confirm_suggestion(&id, None).map(|_| ()));
                    }
                    Ok(Action::DismissSuggestion(id)) => {
                        report(&tx, client.dismiss_suggestion(&id));
                    }
                    Ok(Action::AddSource {
                        kind,
                        locator,
                        project_id,
                        label,
                        credential,
                    }) => {
                        let outcome =
                            match client.add_source(&kind, &locator, project_id.as_deref(), &label)
                            {
                                Ok(created) => apply_credential(&client, &created.id, &credential),
                                Err(e) => Err(e),
                            };
                        report(&tx, outcome);
                    }
                    Ok(Action::UpdateSource {
                        id,
                        kind,
                        locator,
                        project_id,
                        label,
                        credential,
                    }) => {
                        let outcome = match client.update_source(
                            &id,
                            &kind,
                            &locator,
                            project_id.as_deref(),
                            &label,
                        ) {
                            Ok(_) => apply_credential(&client, &id, &credential),
                            Err(e) => Err(e),
                        };
                        report(&tx, outcome);
                    }
                    Ok(Action::RemoveSource(id)) => {
                        report(&tx, client.remove_source(&id));
                    }
                    Ok(Action::PickSyncFolder) => {
                        let tx = tx.clone();
                        std::thread::spawn(move || {
                            async_io::block_on(async move {
                                match super::export::save::portal_pick_folder().await {
                                    super::export::save::PortalOutcome::Granted(path) => {
                                        let _ = tx.send(Msg::SyncFolderPicked(path));
                                    }
                                    super::export::save::PortalOutcome::Cancelled => {}
                                    super::export::save::PortalOutcome::Unavailable => {
                                        let _ = tx.send(Msg::Status(
                                            "folder picker unavailable — type the folder path"
                                                .to_string(),
                                        ));
                                    }
                                }
                            });
                        });
                    }
                    Ok(Action::SyncEnable {
                        folder,
                        pairing_code,
                    }) => {
                        match client.sync_enable(&folder, pairing_code.as_ref().map(|s| s.expose()))
                        {
                            Ok(res) => {
                                if let Some(code) = res.pairing_code {
                                    let _ = tx.send(Msg::SyncCode {
                                        code,
                                        rotated: false,
                                    });
                                }
                                refresh.last_sync_status = Some(res.status.clone());
                                let _ = tx.send(Msg::SyncStatus(res.status));
                                let _ = tx.send(Msg::ActionOk);
                                if !res.warnings.is_empty() {
                                    let cleaned: Vec<String> = res
                                        .warnings
                                        .iter()
                                        .map(|w| timetrack_core::sanitize_display(w))
                                        .collect();
                                    let _ = tx.send(Msg::Status(format!(
                                        "sync enabled ({})",
                                        cleaned.join("; ")
                                    )));
                                }
                            }
                            Err(e) => {
                                let _ = tx.send(Msg::Error(StatusMsg::from(&e)));
                            }
                        }
                    }
                    Ok(Action::SyncNow) => {
                        apply_sync_round(&client, &tx, &mut refresh.last_sync_status, false);
                    }
                    Ok(Action::SyncRepair) => {
                        apply_sync_round(&client, &tx, &mut refresh.last_sync_status, true);
                    }
                    Ok(Action::SyncUnpair { delete_file }) => {
                        report(&tx, client.sync_unpair(delete_file));
                    }
                    Ok(Action::SyncShowCode) => match client.sync_show_code() {
                        Ok(code) => {
                            let _ = tx.send(Msg::SyncCode {
                                code,
                                rotated: false,
                            });
                            report(&tx, Ok(()));
                        }
                        Err(e) => report(&tx, Err(e)),
                    },
                    Ok(Action::SyncRotateKey) => match client.sync_rotate_key() {
                        Ok(code) => {
                            let _ = tx.send(Msg::SyncCode {
                                code,
                                rotated: true,
                            });
                            report(&tx, Ok(()));
                        }
                        Err(e) => report(&tx, Err(e)),
                    },
                    Ok(Action::SyncRestoreConflict(id)) => {
                        report(&tx, client.sync_restore_conflict(&id));
                    }
                    Ok(Action::StartService) => {
                        timetrack_proto::socket::try_spawn_service();
                        let res = client.verify_version();
                        match &res {
                            Ok(()) => refresh.needs_version_check = false,
                            Err(e) => refresh.on_error(e),
                        }
                        report(&tx, res);
                    }
                    Ok(Action::InstallUpdate { url, version }) => {
                        let tx = tx.clone();
                        std::thread::spawn(move || {
                            let outcome = match timetrack_update::app_image_path() {
                                Some(path) => timetrack_update::install_with(&url, &path)
                                    .map(|_| Msg::UpdateInstalled {
                                        version: version.clone(),
                                    })
                                    .unwrap_or_else(|e| Msg::UpdateFailed {
                                        reason: e.to_string(),
                                    }),
                                None => Msg::UpdateFailed {
                                    reason: timetrack_update::UpdateError::NotAppImage.to_string(),
                                },
                            };
                            let _ = tx.send(outcome);
                        });
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return,
                }
                pending = action_rx.try_recv();
            }
            if refresh.needs_version_check {
                match client.verify_version() {
                    Ok(()) => refresh.needs_version_check = false,
                    Err(e) => {
                        refresh.on_error(&e);
                        if tx.send(Msg::Error(StatusMsg::from(&e))).is_err() {
                            return;
                        }
                        last_refresh = Some(Instant::now());
                        continue;
                    }
                }
            }
            match client.workspace_state(refresh.last_revision, Some(refresh.entry_limit)) {
                Ok(Some(state)) => {
                    if !connected_logged {
                        connected_logged = true;
                        eprintln!("timetrack-gui: connected to the service");
                    }
                    if refresh.apply(&tx, &snapshot_tx, state).is_break() {
                        return;
                    }
                }
                Ok(None) => {}
                Err(e) => {
                    refresh.on_error(&e);
                    if tx.send(Msg::Error(StatusMsg::from(&e))).is_err() {
                        return;
                    }
                }
            }
            last_refresh = Some(Instant::now());
        }
    });
    (snapshot_rx, rx, action_tx)
}

/// Service-thread refresh state: revision cursor, bounded entry window, and
/// last-forwarded auxiliary lists so unchanged fields are never re-sent.
struct RefreshState {
    last_revision: Option<u64>,
    entry_limit: usize,
    needs_version_check: bool,
    last_suggestions: Vec<timetrack_proto::SuggestionView>,
    last_sources: Vec<timetrack_proto::SourceView>,
    last_sync_status: Option<timetrack_proto::SyncStatusView>,
    last_sync_conflicts: Vec<timetrack_proto::SyncConflictView>,
}

impl RefreshState {
    fn new() -> Self {
        Self {
            last_revision: None,
            entry_limit: timetrack_proto::DEFAULT_SNAPSHOT_ENTRIES,
            needs_version_check: false,
            last_suggestions: Vec::new(),
            last_sources: Vec::new(),
            last_sync_status: None,
            last_sync_conflicts: Vec::new(),
        }
    }

    fn load_more(&mut self) {
        self.entry_limit = self
            .entry_limit
            .saturating_add(timetrack_proto::DEFAULT_SNAPSHOT_ENTRIES);
        self.last_revision = None;
    }

    fn on_error(&mut self, error: &ClientError) {
        if matches!(
            error,
            ClientError::NoService | ClientError::VersionMismatch { .. }
        ) {
            self.last_revision = None;
            self.needs_version_check = true;
        }
    }

    fn apply(
        &mut self,
        tx: &Sender<Msg>,
        snapshot_tx: &SyncSender<Snapshot>,
        state: WorkspaceStateView,
    ) -> ControlFlow<()> {
        let rev = state.snapshot.revision;
        if state.suggestions != self.last_suggestions {
            self.last_suggestions = state.suggestions.clone();
            let _ = tx.send(Msg::Suggestions(state.suggestions));
        }
        if state.sources != self.last_sources {
            self.last_sources = state.sources.clone();
            let _ = tx.send(Msg::Sources(state.sources));
        }
        if let Some(fresh) = state.sync_status
            && self.last_sync_status.as_ref() != Some(&fresh)
        {
            self.last_sync_status = Some(fresh.clone());
            let _ = tx.send(Msg::SyncStatus(fresh));
        }
        if state.sync_conflicts != self.last_sync_conflicts {
            self.last_sync_conflicts = state.sync_conflicts.clone();
            let _ = tx.send(Msg::SyncConflicts(state.sync_conflicts));
        }
        match offer_snapshot(snapshot_tx, state.snapshot) {
            Offered::Queued => {
                self.last_revision = Some(rev);
                ControlFlow::Continue(())
            }
            Offered::Dropped => ControlFlow::Continue(()),
            Offered::Gone => ControlFlow::Break(()),
        }
    }
}

/// Format one completed sync or repair round for the footer status line (#176).
pub(super) fn sync_round_summary(verb: &str, res: &timetrack_proto::SyncNowView) -> String {
    let mut base = format!(
        "{verb}: {} peer{}, {} change{}",
        res.peers_read,
        if res.peers_read == 1 { "" } else { "s" },
        res.applied_changes,
        if res.applied_changes == 1 { "" } else { "s" },
    );
    if res.new_conflicts > 0 {
        base.push_str(&format!(
            ", {} conflict{}",
            res.new_conflicts,
            if res.new_conflicts == 1 { "" } else { "s" },
        ));
    }
    if !res.warnings.is_empty() {
        let cleaned: Vec<String> = res
            .warnings
            .iter()
            .map(|w| timetrack_core::sanitize_display(w))
            .collect();
        base.push_str(&format!(" ({})", cleaned.join("; ")));
    }
    base
}

fn apply_sync_round(
    client: &timetrack_proto::Client,
    tx: &Sender<Msg>,
    last_sync_status: &mut Option<timetrack_proto::SyncStatusView>,
    repair: bool,
) {
    let (verb, outcome) = if repair {
        ("sync repaired", client.sync_repair())
    } else {
        ("synced", client.sync_now())
    };
    match outcome {
        Ok(res) => {
            *last_sync_status = Some(res.status.clone());
            let _ = tx.send(Msg::SyncStatus(res.status.clone()));
            let _ = tx.send(Msg::ActionOk);
            let _ = tx.send(Msg::Status(sync_round_summary(verb, &res)));
        }
        Err(e) => {
            let _ = tx.send(Msg::Error(StatusMsg::from(&e)));
        }
    }
}

/// Apply a source save's credential half (#153): the secret travels
/// as a redacted `SecretString` on the socket and lands in the OS
/// credential store service-side (#149) — SQLite never sees it.
fn apply_credential(
    client: &timetrack_proto::Client,
    id: &str,
    credential: &CredentialSave,
) -> std::result::Result<(), ClientError> {
    match credential {
        CredentialSave::Keep => Ok(()),
        CredentialSave::Set { username, secret } => client
            .set_source_credential(id, username, secret.expose())
            .map(|_| ()),
        CredentialSave::Remove => client.remove_source_credential(id).map(|_| ()),
    }
}

/// Forward a command outcome to the UI, keeping the error typed.
fn report(tx: &Sender<Msg>, outcome: std::result::Result<(), ClientError>) {
    match outcome {
        Ok(()) => {
            let _ = tx.send(Msg::ActionOk);
        }
        Err(e) => {
            let _ = tx.send(Msg::Error(StatusMsg::from(&e)));
        }
    }
}

/// The current time, in milliseconds since the epoch.
pub(super) fn now_ms() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_snapshot_is_dropped_rather_than_queued_behind_a_stale_one() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        assert_eq!(offer_snapshot(&tx, Snapshot::default()), Offered::Queued);
        assert_eq!(offer_snapshot(&tx, Snapshot::default()), Offered::Dropped);
        assert!(
            rx.try_recv().is_ok(),
            "the one that got there is still there"
        );
        assert!(rx.try_recv().is_err(), "and it is the only one");
    }

    #[test]
    fn the_refresh_wait_is_what_is_left_of_the_tick() {
        assert_eq!(refresh_wait(None), Duration::ZERO);
        let fresh = refresh_wait(Some(std::time::Instant::now()));
        assert!(
            fresh <= REFRESH && fresh > REFRESH / 2,
            "just refreshed, so nearly a whole tick remains: {fresh:?}"
        );
        let stale = refresh_wait(Some(std::time::Instant::now() - REFRESH * 2));
        assert_eq!(stale, Duration::ZERO, "overdue refreshes do not wait");
    }

    #[test]
    fn a_source_action_never_debug_prints_its_secret() {
        let action = Action::AddSource {
            kind: "caldav".into(),
            locator: "https://cal.test/u/".into(),
            project_id: None,
            label: String::new(),
            credential: CredentialSave::Set {
                username: "alice".into(),
                secret: timetrack_proto::SecretString::new("s3cr3t-153"),
            },
        };
        let debug = format!("{action:?}");
        assert!(!debug.contains("s3cr3t-153"), "{debug}");
        assert!(debug.contains("alice"), "{debug}");
    }

    #[test]
    fn a_sync_enable_action_never_debug_prints_its_pairing_code() {
        let action = Action::SyncEnable {
            folder: "/tmp/shared".into(),
            pairing_code: Some(timetrack_proto::SecretString::new("SECRET-CODE-999")),
        };
        let debug = format!("{action:?}");
        assert!(!debug.contains("SECRET-CODE-999"), "{debug}");
        assert!(debug.contains("/tmp/shared"), "{debug}");
    }

    #[test]
    fn sync_round_summary_formats_changes_conflicts_and_warnings() {
        let status = timetrack_proto::SyncStatusView {
            enabled: true,
            device_id: "0123456789abcdef".into(),
            folder: Some("/tmp/sync".into()),
            has_key: true,
            merged_through: 1_000,
            compacted_through: 0,
            last_sync_at: Some(1_000),
            last_error: None,
            needs_repair: false,
            unresolved_conflicts: 0,
            peers: Vec::new(),
        };
        let clean = timetrack_proto::SyncNowView {
            status: status.clone(),
            peers_read: 1,
            applied_changes: 0,
            new_conflicts: 0,
            compacted_tombstones: 0,
            warnings: Vec::new(),
        };
        assert_eq!(
            sync_round_summary("synced", &clean),
            "synced: 1 peer, 0 changes"
        );
        let busy = timetrack_proto::SyncNowView {
            status,
            peers_read: 2,
            applied_changes: 1,
            new_conflicts: 1,
            compacted_tombstones: 0,
            warnings: vec!["peer stale".into()],
        };
        assert_eq!(
            sync_round_summary("sync repaired", &busy),
            "sync repaired: 2 peers, 1 change, 1 conflict (peer stale)"
        );
    }

    #[test]
    fn a_closed_view_is_told_the_window_is_gone() {
        let (tx, rx) = std::sync::mpsc::sync_channel(1);
        drop(rx);
        assert_eq!(offer_snapshot(&tx, Snapshot::default()), Offered::Gone);
    }

    #[test]
    fn refresh_state_tracks_revision_diffing_and_load_more() {
        let (tx, rx) = std::sync::mpsc::channel();
        let (snap_tx, snap_rx) = std::sync::mpsc::sync_channel(1);
        let mut state = RefreshState::new();
        assert_eq!(state.last_revision, None);
        assert_eq!(state.entry_limit, timetrack_proto::DEFAULT_SNAPSHOT_ENTRIES);

        let src = timetrack_proto::SourceView {
            id: "s1".into(),
            kind: "ics_file".into(),
            locator: "/tmp/a.ics".into(),
            project_id: None,
            label: "Cal".into(),
            has_credential: false,
            username: None,
        };
        let first = WorkspaceStateView {
            snapshot: Snapshot {
                revision: 7,
                total_entries: 500,
                ..Default::default()
            },
            sources: vec![src.clone()],
            suggestions: Vec::new(),
            sync_status: None,
            sync_conflicts: Vec::new(),
        };
        assert!(state.apply(&tx, &snap_tx, first).is_continue());
        assert_eq!(state.last_revision, Some(7));
        assert_eq!(snap_rx.try_recv().unwrap().revision, 7);
        assert!(matches!(rx.try_recv(), Ok(Msg::Sources(v)) if v == vec![src.clone()]));
        assert!(rx.try_recv().is_err(), "empty lists are not re-sent");

        let second = WorkspaceStateView {
            snapshot: Snapshot {
                revision: 8,
                total_entries: 500,
                ..Default::default()
            },
            sources: vec![src],
            suggestions: Vec::new(),
            sync_status: None,
            sync_conflicts: Vec::new(),
        };
        assert!(state.apply(&tx, &snap_tx, second).is_continue());
        assert_eq!(state.last_revision, Some(8));
        assert_eq!(snap_rx.try_recv().unwrap().revision, 8);
        assert!(rx.try_recv().is_err(), "unchanged sources are not re-sent");

        state.load_more();
        assert_eq!(state.last_revision, None);
        assert_eq!(
            state.entry_limit,
            timetrack_proto::DEFAULT_SNAPSHOT_ENTRIES * 2
        );

        state.last_revision = Some(9);
        state.on_error(&ClientError::NoService);
        assert_eq!(state.last_revision, None);
        assert!(state.needs_version_check);

        state.last_revision = Some(10);
        state.needs_version_check = false;
        state.on_error(&ClientError::VersionMismatch {
            name: "socket-v1".into(),
        });
        assert_eq!(state.last_revision, None);
        assert!(state.needs_version_check);
    }
}
